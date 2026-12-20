//! Static tick-level redstone compiler & event-driven flat-CSR simulator.
//!
//! Compiles any static-topology redstone circuit (repeaters with data-dependent
//! locks, comparators, barrel/container ROMs, torches, lamps, target blocks,
//! top slabs, levers, buttons — zero pistons/observers/entities) by eliminating
//! all `redstone_wire` networks at compile time into flat CSR fan-in/fan-out
//! edges over only the stateful gates.
//!
//! Unlike [`crate::Circuit`] (settled combinational) or [`crate::Clocked`]
//! (single external clock), [`TickGraph`] preserves full tick-by-tick timing,
//! internal clock oscillators, pipelined stages, and data-dependent register
//! write-enable locks — making it suitable for full Minecraft CPUs (e.g.
//! 930k-block pipelined RISC-V processors).

use std::collections::VecDeque;

use mc_tick::behaviour::ComparatorOutputs;
use mc_tick::{
    Descriptor, Dir, PowerSource, Simulation, StateId, StateRegistry, VanillaRules, World, ALL_DIRS,
};
use Dir::*;

use crate::{CompileError, FxBuildHasher, FxHashMap, FxHashSet, Pos};

const FLAT: [Dir; 4] = [North, South, West, East];
const WHEEL_SIZE: usize = 32;
const WHEEL_MASK: usize = WHEEL_SIZE - 1;

const PRIO_EXTREMELY_HIGH: usize = 0;
const PRIO_VERY_HIGH: usize = 1;
const PRIO_HIGH: usize = 2;
const PRIO_NORMAL: usize = 3;

/// Compact node kind inside a compiled [`TickGraph`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TickNodeKind {
    Repeater {
        /// Delay in game ticks (`2`, `4`, `6`, or `8`).
        delay: u8,
        /// `true` if the block on the repeater's output side is a diode
        /// (`TickPriority::ExtremelyHigh` in vanilla).
        prioritize: bool,
    },
    Comparator {
        subtract: bool,
        prioritize: bool,
        /// Static container signal directly behind the comparator (overrides rear redstone).
        container_direct: Option<u8>,
        /// Static container signal behind a rear solid conductor (used when rear redstone < 15).
        container_through: Option<u8>,
    },
    Torch,
    Lamp,
    Lever,
    Button {
        /// 20 game ticks for stone, 30 for wood.
        duration: u8,
    },
}

/// Weighted fan-in edge from another dynamic node (`src`), attenuating by `loss` (0..=14).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TickEdge {
    pub src: u32,
    pub loss: u8,
}

/// Static compiled metadata for one stateful redstone gate.
#[derive(Debug, Clone, Copy)]
pub struct TickNode {
    pub pos: Pos,
    pub kind: TickNodeKind,
    pub rear_const: u8,
    pub rear_start: u32,
    pub rear_len: u16,
    pub side_const: u8,
    pub side_start: u32,
    pub side_len: u16,
    pub fanout_start: u32,
    pub fanout_len: u32,
}

/// Compiled static redstone tick-graph with an event-driven O(active_gates)
/// timing-wheel CPU runtime.
#[derive(Clone)]
pub struct TickGraph {
    nodes: Vec<TickNode>,
    pos_to_id: FxHashMap<Pos, u32>,
    rear_edges: Vec<TickEdge>,
    side_edges: Vec<TickEdge>,
    fanout: Vec<u32>,
    initial_output: Vec<u8>,
    initial_locked: Vec<u8>,

    // Live runtime state
    tick: u64,
    output: Vec<u8>,
    locked: Vec<u8>,
    scheduled_tick: Vec<u64>,
    wheel: Vec<[Vec<u32>; 4]>,
    pending_count: usize,
    dirty_buf: Vec<u32>,
    dirty_stamp: Vec<u32>,
    stamp: u32,
    total_updates: u64,
}

impl TickGraph {
    /// Extract and compile a [`TickGraph`] from any static-topology [`Simulation`].
    ///
    /// All dynamic gates (`repeater`, `comparator`, `redstone_torch`,
    /// `redstone_wall_torch`, `redstone_lamp`, `lever`, `*_button`) become nodes;
    /// all `redstone_wire` networks and constant sources (`redstone_block`,
    /// `barrel`, `composter`, etc.) are folded away at compile time.
    pub fn compile(sim: &Simulation) -> Result<Self, CompileError> {
        if !sim.minecarts().is_empty()
            || !sim.entity_bodies().is_empty()
            || !sim.item_entities().is_empty()
        {
            return Err(CompileError::DynamicEntities);
        }
        extract_tick_graph(sim)
    }

    /// Number of dynamic stateful gates in the compiled graph (all wires folded away).
    pub fn node_count(&self) -> usize {
        self.nodes.len()
    }

    /// Total number of rear + side fan-in edges in the compiled CSR graph.
    pub fn edge_count(&self) -> usize {
        self.rear_edges.len() + self.side_edges.len()
    }

    /// Read-only access to the compiled node table (also consumed by `GpuTickGraph`).
    pub fn nodes(&self) -> &[TickNode] {
        &self.nodes
    }

    /// Read-only rear fan-in CSR edges.
    pub fn rear_edges(&self) -> &[TickEdge] {
        &self.rear_edges
    }

    /// Read-only side fan-in CSR edges.
    pub fn side_edges(&self) -> &[TickEdge] {
        &self.side_edges
    }

    /// Current simulated game tick.
    pub fn tick_count(&self) -> u64 {
        self.tick
    }

    /// Cumulative number of node output changes since compilation/reset.
    pub fn total_updates(&self) -> u64 {
        self.total_updates
    }

    /// True when no scheduled ticks are pending in the timing wheel.
    pub fn is_quiescent(&self) -> bool {
        self.pending_count == 0
    }

    /// Look up the compiled node ID at world-local `pos`.
    pub fn node_at(&self, pos: Pos) -> Option<u32> {
        self.pos_to_id.get(&pos).copied()
    }

    /// Read the current output signal strength (`0..=15`) of node `id` (or `0/1` for lamps).
    #[inline]
    pub fn output_of(&self, id: u32) -> u8 {
        self.output[id as usize]
    }

    /// Current output slice across all nodes.
    pub fn outputs(&self) -> &[u8] {
        &self.output
    }

    /// Current locked flags (`0` or `1`) across all nodes.
    pub fn locked_flags(&self) -> &[u8] {
        &self.locked
    }

    /// Read the current output signal (`0..=15`) at a gate position.
    pub fn read_pos(&self, pos: Pos) -> Option<u8> {
        self.pos_to_id.get(&pos).map(|&id| self.output[id as usize])
    }

    /// Restore all nodes to their compiled initial state at tick 0.
    pub fn reset(&mut self) {
        self.tick = 0;
        self.output.copy_from_slice(&self.initial_output);
        self.locked.copy_from_slice(&self.initial_locked);
        self.scheduled_tick.fill(u64::MAX);
        for slot in &mut self.wheel {
            for bucket in slot.iter_mut() {
                bucket.clear();
            }
        }
        self.pending_count = 0;
        self.total_updates = 0;
    }

    /// Toggle a lever or press a button at `pos`, immediately notifying downstream gates
    /// just like `Simulation::use_block(pos)`.
    pub fn use_block(&mut self, pos: Pos) -> Result<(), CompileError> {
        let Some(&id) = self.pos_to_id.get(&pos) else {
            return Err(CompileError::InvalidPin(format!(
                "no interactive lever or button at {pos:?}"
            )));
        };
        let idx = id as usize;
        match self.nodes[idx].kind {
            TickNodeKind::Lever => {
                self.output[idx] = if self.output[idx] == 0 { 15 } else { 0 };
                self.total_updates += 1;
                self.notify_fanout(id);
                Ok(())
            }
            TickNodeKind::Button { duration } => {
                if self.output[idx] == 0 {
                    self.output[idx] = 15;
                    self.total_updates += 1;
                    self.schedule(id, u64::from(duration), PRIO_NORMAL);
                    self.notify_fanout(id);
                }
                Ok(())
            }
            other => Err(CompileError::InvalidPin(format!(
                "block at {pos:?} is {other:?}, not a lever or button"
            ))),
        }
    }

    #[inline]
    fn eval_rear(&self, n: &TickNode) -> u8 {
        let mut v = n.rear_const;
        if v == 15 || n.rear_len == 0 {
            return v;
        }
        let start = n.rear_start as usize;
        let end = start + n.rear_len as usize;
        for e in &self.rear_edges[start..end] {
            let s = self.output[e.src as usize].saturating_sub(e.loss);
            if s > v {
                v = s;
                if v == 15 {
                    break;
                }
            }
        }
        v
    }

    #[inline]
    fn eval_side(&self, n: &TickNode) -> u8 {
        let mut v = n.side_const;
        if v == 15 || n.side_len == 0 {
            return v;
        }
        let start = n.side_start as usize;
        let end = start + n.side_len as usize;
        for e in &self.side_edges[start..end] {
            let s = self.output[e.src as usize].saturating_sub(e.loss);
            if s > v {
                v = s;
                if v == 15 {
                    break;
                }
            }
        }
        v
    }

    #[inline]
    fn comparator_target(&self, n: &TickNode, subtract: bool, c_dir: Option<u8>, c_thr: Option<u8>) -> u8 {
        let mut rear = if let Some(a) = c_dir {
            a
        } else {
            let r = self.eval_rear(n);
            if r < 15 {
                if let Some(a) = c_thr {
                    a
                } else {
                    r
                }
            } else {
                r
            }
        };
        if rear == 0 {
            return 0;
        }
        let side = self.eval_side(n);
        if subtract {
            rear = rear.saturating_sub(side);
        } else if side > rear {
            rear = 0;
        }
        rear
    }

    #[inline]
    fn schedule(&mut self, id: u32, delay: u64, prio: usize) {
        let idx = id as usize;
        if self.scheduled_tick[idx] != u64::MAX {
            return;
        }
        let due = self.tick + delay;
        self.scheduled_tick[idx] = due;
        self.wheel[(due as usize) & WHEEL_MASK][prio].push(id);
        self.pending_count += 1;
    }

    fn notify_fanout(&mut self, src: u32) {
        let n = self.nodes[src as usize];
        let start = n.fanout_start as usize;
        let end = start + n.fanout_len as usize;
        if start == end {
            return;
        }
        self.stamp = self.stamp.wrapping_add(1);
        if self.stamp == 0 {
            self.dirty_stamp.fill(0);
            self.stamp = 1;
        }
        let st = self.stamp;
        self.dirty_buf.clear();
        for &dst in &self.fanout[start..end] {
            let d_idx = dst as usize;
            if self.dirty_stamp[d_idx] != st {
                self.dirty_stamp[d_idx] = st;
                self.dirty_buf.push(dst);
            }
        }
        // Check each notified downstream node immediately (vanilla neighborChanged).
        for i in 0..self.dirty_buf.len() {
            let dst = self.dirty_buf[i];
            self.on_neighbor_changed(dst);
        }
    }

    fn on_neighbor_changed(&mut self, id: u32) {
        let idx = id as usize;
        let node = self.nodes[idx];
        match node.kind {
            TickNodeKind::Repeater { delay, prioritize } => {
                let locked = self.eval_side(&node) > 0;
                self.locked[idx] = u8::from(locked);
                if locked {
                    return;
                }
                let powered = self.output[idx] != 0;
                let should_power = self.eval_rear(&node) > 0;
                if should_power != powered && self.scheduled_tick[idx] == u64::MAX {
                    let prio = if prioritize {
                        PRIO_EXTREMELY_HIGH
                    } else if powered {
                        PRIO_VERY_HIGH
                    } else {
                        PRIO_HIGH
                    };
                    self.schedule(id, u64::from(delay), prio);
                }
            }
            TickNodeKind::Comparator {
                subtract,
                prioritize,
                container_direct,
                container_through,
            } => {
                if self.scheduled_tick[idx] != u64::MAX {
                    return;
                }
                let want = self.comparator_target(&node, subtract, container_direct, container_through);
                if want != self.output[idx] {
                    let prio = if prioritize {
                        PRIO_HIGH
                    } else {
                        PRIO_NORMAL
                    };
                    self.schedule(id, 2, prio);
                }
            }
            TickNodeKind::Torch => {
                let lit = self.output[idx] != 0;
                let powered = self.eval_rear(&node) > 0;
                if lit == powered && self.scheduled_tick[idx] == u64::MAX {
                    self.schedule(id, 2, PRIO_NORMAL);
                }
            }
            TickNodeKind::Lamp => {
                let lit = self.output[idx] != 0;
                let sig = self.eval_rear(&node) > 0;
                if sig && !lit {
                    // Vanilla lamp turns on immediately (0 ticks)!
                    self.output[idx] = 15;
                    self.total_updates += 1;
                } else if !sig && lit && self.scheduled_tick[idx] == u64::MAX {
                    self.schedule(id, 4, PRIO_NORMAL);
                }
            }
            TickNodeKind::Lever | TickNodeKind::Button { .. } => {}
        }
    }

    /// Advance the compiled circuit by exactly one Minecraft game tick.
    pub fn step(&mut self) {
        self.tick += 1;
        if self.pending_count == 0 {
            return;
        }
        let slot_idx = (self.tick as usize) & WHEEL_MASK;
        for prio in 0..4 {
            if self.wheel[slot_idx][prio].is_empty() {
                continue;
            }
            let due_list = std::mem::take(&mut self.wheel[slot_idx][prio]);
            for id in due_list {
                let idx = id as usize;
                // Only fire entries actually scheduled for this tick (handles wraparound > 32 if any).
                if self.scheduled_tick[idx] != self.tick {
                    continue;
                }
                self.scheduled_tick[idx] = u64::MAX;
                self.pending_count -= 1;

                let node = self.nodes[idx];
                match node.kind {
                    TickNodeKind::Repeater { delay, .. } => {
                        if self.locked[idx] != 0 {
                            continue;
                        }
                        let powered = self.output[idx] != 0;
                        let should_on = self.eval_rear(&node) > 0;
                        if powered && !should_on {
                            self.output[idx] = 0;
                            self.total_updates += 1;
                            self.notify_fanout(id);
                        } else if !powered {
                            // Vanilla pulse stretching: turning on always happens; if input
                            // already went away, schedule turn-off after `delay`.
                            self.output[idx] = 15;
                            self.total_updates += 1;
                            if !should_on {
                                self.schedule(id, u64::from(delay), PRIO_VERY_HIGH);
                            }
                            self.notify_fanout(id);
                        }
                    }
                    TickNodeKind::Comparator {
                        subtract,
                        container_direct,
                        container_through,
                        ..
                    } => {
                        let want = self.comparator_target(
                            &node,
                            subtract,
                            container_direct,
                            container_through,
                        );
                        if want != self.output[idx] {
                            self.output[idx] = want;
                            self.total_updates += 1;
                            self.notify_fanout(id);
                        }
                    }
                    TickNodeKind::Torch => {
                        let lit = self.output[idx] != 0;
                        let powered = self.eval_rear(&node) > 0;
                        if lit == powered {
                            self.output[idx] = if powered { 0 } else { 15 };
                            self.total_updates += 1;
                            self.notify_fanout(id);
                        }
                    }
                    TickNodeKind::Lamp => {
                        if self.output[idx] != 0 && self.eval_rear(&node) == 0 {
                            self.output[idx] = 0;
                            self.total_updates += 1;
                        }
                    }
                    TickNodeKind::Button { .. } => {
                        if self.output[idx] != 0 {
                            self.output[idx] = 0;
                            self.total_updates += 1;
                            self.notify_fanout(id);
                        }
                    }
                    TickNodeKind::Lever => {}
                }
            }
        }
    }

    /// Advance `ticks` Minecraft game ticks.
    pub fn run(&mut self, ticks: u64) {
        let target = self.tick + ticks;
        for _ in 0..ticks {
            if self.pending_count == 0 {
                self.tick = target;
                break;
            }
            self.step();
        }
    }

    /// Run until quiescent or `max_ticks` elapsed. Returns ticks actually executed.
    pub fn run_until_quiescent(&mut self, max_ticks: u64) -> u64 {
        let start = self.tick;
        for _ in 0..max_ticks {
            if self.pending_count == 0 {
                break;
            }
            self.step();
        }
        self.tick - start
    }
}

// ---------------------------------------------------------------------------
// Extraction using mc-tick's own VanillaRules directional power queries
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug)]
enum BlockKind {
    Passive,
    Wire,
    Lever,
    Button(u8),
    Torch(Dir),
    Repeater(Dir, u8),
    Comparator(Dir, bool),
    Lamp,
    RedstoneBlock,
    Container,
}

#[derive(Clone, Copy)]
struct Part {
    kind: BlockKind,
    off: StateId,
    on: StateId,
}

fn classify_block(id: StateId, reg: &mut StateRegistry) -> Result<Part, CompileError> {
    let desc_str = reg
        .descriptor(id)
        .ok_or_else(|| CompileError::Other("unknown StateId".into()))?
        .to_string();
    let desc = Descriptor::parse(&desc_str);
    let face = || -> Result<Dir, CompileError> {
        desc.facing()
            .filter(|d| matches!(d, North | South | East | West))
            .ok_or_else(|| CompileError::InvalidPin(format!("expected horizontal facing in {desc_str}")))
    };
    let name = desc.name.strip_prefix("minecraft:").unwrap_or(&desc.name);

    let (kind, prop) = match name {
        "redstone_wire" => (BlockKind::Wire, "power"),
        "lever" => (BlockKind::Lever, "powered"),
        "stone_button" | "polished_blackstone_button" => (BlockKind::Button(20), "powered"),
        n if n.ends_with("_button") => (BlockKind::Button(30), "powered"),
        "redstone_torch" => (BlockKind::Torch(Down), "lit"),
        "redstone_wall_torch" => (BlockKind::Torch(face()?.opposite()), "lit"),
        "repeater" => {
            let delay = desc
                .get("delay")
                .and_then(|s| s.parse::<u8>().ok())
                .unwrap_or(1)
                .clamp(1, 4)
                * 2;
            (BlockKind::Repeater(face()?, delay), "powered")
        }
        "comparator" => (
            BlockKind::Comparator(face()?, desc.get("mode") == Some("subtract")),
            "powered",
        ),
        "redstone_lamp" => (BlockKind::Lamp, ""),
        "redstone_block" => (BlockKind::RedstoneBlock, ""),
        "barrel" | "chest" | "trapped_chest" | "hopper" | "dropper" | "dispenser"
        | "furnace" | "blast_furnace" | "smoker" | "brewing_stand" | "shulker_box"
        | "composter" | "lectern" | "cauldron" | "jukebox" | "chiseled_bookshelf"
        | "crafter" => (BlockKind::Container, ""),
        n if n.ends_with("_shulker_box") => (BlockKind::Container, ""),
        // Reject moving / dynamic-topology blocks that cannot run on a static tick graph.
        "piston" | "sticky_piston" | "piston_head" | "moving_piston" | "observer"
        | "scaffolding" | "slime_block" | "honey_block" | "tnt" | "sand" | "red_sand"
        | "gravel" => {
            return Err(CompileError::UnsupportedComponent(format!(
                "dynamic block {name} requires full mc-tick simulation"
            )));
        }
        // All remaining static structural, transparent, slab, target, terracotta,
        // concrete, wool, glass, sign, banner, skull, and decorative blocks are passive.
        _ => (BlockKind::Passive, ""),
    };

    let (low, high) = if prop == "power" {
        ("0", "15")
    } else {
        ("false", "true")
    };
    let mut intern = |v: &str| -> Result<StateId, CompileError> {
        if prop.is_empty() {
            Ok(id)
        } else {
            reg.intern(&desc.with(prop, v))
                .map_err(|e| CompileError::Other(e.to_string()))
        }
    };
    Ok(Part {
        kind,
        off: intern(low)?,
        on: intern(high)?,
    })
}

fn sides(d: Dir) -> [Dir; 2] {
    if d == North || d == South {
        [West, East]
    } else {
        [North, South]
    }
}

#[derive(Default, Clone)]
struct Terms {
    floor: u8,
    edges: Vec<(u32, u8)>,
}

impl Terms {
    fn add_edge(&mut self, src: u32, loss: u8) {
        if loss >= 15 {
            return;
        }
        for (s, l) in &mut self.edges {
            if *s == src {
                if loss < *l {
                    *l = loss;
                }
                return;
            }
        }
        self.edges.push((src, loss));
    }
}

struct Extractor {
    world: World,
    parts: Vec<Option<Part>>,
    rules: VanillaRules,
    outputs: ComparatorOutputs,
    pos_to_id: FxHashMap<Pos, u32>,
    feeds: FxHashMap<Pos, Terms>,
    paths: FxHashMap<Pos, Terms>,
    dust_visited: FxHashSet<Pos>,
    dust_q: VecDeque<(Pos, u8)>,
}

impl Extractor {
    #[inline]
    fn part(&self, p: Pos) -> Part {
        self.parts[self.world.get(p).raw() as usize].unwrap()
    }
    #[inline]
    fn kind(&self, p: Pos) -> BlockKind {
        self.part(p).kind
    }
    #[inline]
    fn solid(&self, p: Pos) -> bool {
        self.rules.is_conductor(&self.world, p)
    }
    #[inline]
    fn power(&self, p: Pos, dir: Dir, side: bool) -> u8 {
        if side {
            self.rules
                .control_input_signal(&self.world, &self.outputs, p, dir)
        } else {
            self.rules
                .signal_strength(&self.world, &self.outputs, p, dir)
        }
    }

    fn sense(&mut self, p: Pos, toward: Dir, side: bool, wires: bool, terms: &mut Terms) {
        terms.floor = terms.floor.max(self.power(p, toward, side));
        if terms.floor == 15 {
            terms.edges.clear();
            return;
        }
        let through = !side && self.solid(p);
        let probe_one = |ex: &mut Self, s: Pos, part: Part, terms: &mut Terms| {
            let Some(&src_id) = ex.pos_to_id.get(&s) else {
                return;
            };
            let cmp = matches!(part.kind, BlockKind::Comparator(..));
            ex.world.set(s, part.on);
            if cmp {
                ex.outputs.insert(s, 15);
            }
            let val = ex.power(p, toward, side);
            ex.world.set(s, part.off);
            if cmp {
                ex.outputs.remove(&s);
            }
            if val == 15 {
                terms.add_edge(src_id, 0);
            }
        };

        let p_part = self.part(p);
        let direct_possible = match p_part.kind {
            BlockKind::Lever | BlockKind::Button(_) => true,
            BlockKind::Torch(att) => att != toward,
            BlockKind::Repeater(f, _) | BlockKind::Comparator(f, _) => f.opposite() == toward,
            BlockKind::Wire if wires => true,
            _ => false,
        };
        if direct_possible {
            if matches!(p_part.kind, BlockKind::Wire) {
                // Wire handled via dust() caller
            } else {
                probe_one(self, p, p_part, terms);
            }
        }
        if through {
            for d in ALL_DIRS {
                let s = p.offset(d);
                let part = self.part(s);
                let strong_possible = match part.kind {
                    BlockKind::Lever | BlockKind::Button(_) => true,
                    BlockKind::Torch(_) => d == Down,
                    BlockKind::Repeater(f, _) | BlockKind::Comparator(f, _) => f == d,
                    _ => false,
                };
                if strong_possible {
                    probe_one(self, s, part, terms);
                }
            }
        }
    }

    /// Direct non-wire sources powering a wire cell `p`.
    fn wire_sources(&mut self, p: Pos) -> Terms {
        if let Some(t) = self.feeds.get(&p) {
            return t.clone();
        }
        let mut t = Terms::default();
        for d in ALL_DIRS {
            self.sense(p.offset(d), d.opposite(), false, false, &mut t);
        }
        self.feeds.insert(p, t.clone());
        t
    }

    /// Backward 14-step BFS over `redstone_wire` (handles one-way glass/top-slab rises).
    fn dust(&mut self, p: Pos) -> Terms {
        if let Some(t) = self.paths.get(&p) {
            return t.clone();
        }
        let mut result = Terms::default();
        self.dust_visited.clear();
        self.dust_visited.insert(p);
        self.dust_q.clear();
        self.dust_q.push_back((p, 0u8));
        while let Some((v, d)) = self.dust_q.pop_front() {
            let t = self.wire_sources(v);
            result.floor = result.floor.max(t.floor.saturating_sub(d));
            for &(src, loss) in &t.edges {
                let total = loss.saturating_add(d);
                if total < 15 {
                    result.add_edge(src, total);
                }
            }
            if d == 14 {
                continue;
            }
            let covered = self.solid(v.offset(Up));
            for dir in FLAT {
                let adj = v.offset(dir);
                let stair = if !self.solid(adj) {
                    Some(adj.offset(Down))
                } else if !covered {
                    Some(adj.offset(Up))
                } else {
                    None
                };
                for q in std::iter::once(adj).chain(stair) {
                    if matches!(self.kind(q), BlockKind::Wire) && self.dust_visited.insert(q) {
                        self.dust_q.push_back((q, d + 1));
                    }
                }
            }
        }
        if result.floor == 15 {
            result.edges.clear();
        } else if result.floor > 0 {
            result.edges.retain(|&(_, loss)| 15u8.saturating_sub(loss) > result.floor);
        }
        self.paths.insert(p, result.clone());
        result
    }

    fn sense_with_wires(&mut self, p: Pos, toward: Dir, side: bool, terms: &mut Terms) {
        self.sense(p, toward, side, false, terms);
        if terms.floor == 15 {
            return;
        }
        // Direct wire at `p` feeding into `p.offset(toward)` (checked via VanillaRules with wire at power=15!)
        if matches!(self.kind(p), BlockKind::Wire) {
            let w_part = self.part(p);
            self.world.set(p, w_part.on);
            let val = self.power(p, toward, side);
            self.world.set(p, w_part.off);
            if val == 15 {
                let dt = self.dust(p);
                terms.floor = terms.floor.max(dt.floor);
                for (src, loss) in dt.edges {
                    terms.add_edge(src, loss);
                }
            }
        } else if !side && self.solid(p) {
            // Wire weakly powering solid block `p`! (e.g. wire on top or pointing into solid block `p`,
            // which feeds diodes/torches/lamps on the other side of `p`!)
            for d in ALL_DIRS {
                let w = p.offset(d);
                if matches!(self.kind(w), BlockKind::Wire) {
                    let w_part = self.part(w);
                    self.world.set(w, w_part.on);
                    let val = self.power(p, toward, false);
                    self.world.set(w, w_part.off);
                    if val == 15 {
                        let dt = self.dust(w);
                        terms.floor = terms.floor.max(dt.floor);
                        for (src, loss) in dt.edges {
                            terms.add_edge(src, loss);
                        }
                    }
                }
            }
        }
    }
}

fn container_signal_at(sim: &Simulation, pos: Pos) -> Option<u8> {
    if let Some(inv) = sim.inventory(pos) {
        return Some(inv.analog_signal());
    }
    let sid = sim.world().get(pos);
    let desc_str = sim.registry().descriptor(sid)?;
    let desc = Descriptor::parse(desc_str);
    let name = desc.name.strip_prefix("minecraft:").unwrap_or(&desc.name);
    if name == "composter" {
        return desc.get("level").and_then(|s| s.parse::<u8>().ok());
    }
    None
}

fn extract_tick_graph(sim: &Simulation) -> Result<TickGraph, CompileError> {
    let mut world = sim.world().clone();
    let mut reg = sim.registry().clone();

    // 1. Classify every StateId present in the world (and intern off/on companion states).
    let mut raw_parts: Vec<Option<Part>> = vec![None; reg.len()];
    let mut node_positions: Vec<(Pos, BlockKind)> = Vec::new();
    let mut pos_to_id: FxHashMap<Pos, u32> = FxHashMap::with_hasher(FxBuildHasher);
    let mut initial_output: Vec<u8> = Vec::new();
    let mut initial_locked: Vec<u8> = Vec::new();

    for (pos, sid) in sim.world().iter_non_air() {
        let sidx = sid.raw() as usize;
        if raw_parts.len() <= sidx {
            raw_parts.resize(sidx + 1, None);
        }
        if raw_parts[sidx].is_none() {
            raw_parts[sidx] = Some(classify_block(sid, &mut reg)?);
        }
        let part = raw_parts[sidx].unwrap();
        let desc = sim.registry().descriptor(sid).unwrap_or("");
        match part.kind {
            BlockKind::Repeater(..) => {
                let id = node_positions.len() as u32;
                pos_to_id.insert(pos, id);
                node_positions.push((pos, part.kind));
                initial_output.push(if desc.contains("powered=true") { 15 } else { 0 });
                initial_locked.push(if desc.contains("locked=true") { 1 } else { 0 });
                world.set(pos, part.off);
            }
            BlockKind::Comparator(..) => {
                let id = node_positions.len() as u32;
                pos_to_id.insert(pos, id);
                node_positions.push((pos, part.kind));
                let out = sim
                    .comparator_outputs()
                    .get(&pos)
                    .copied()
                    .unwrap_or_else(|| if desc.contains("powered=true") { 15 } else { 0 });
                initial_output.push(out);
                initial_locked.push(0);
                world.set(pos, part.off);
            }
            BlockKind::Torch(_) => {
                let id = node_positions.len() as u32;
                pos_to_id.insert(pos, id);
                node_positions.push((pos, part.kind));
                initial_output.push(if desc.contains("lit=true") { 15 } else { 0 });
                initial_locked.push(0);
                world.set(pos, part.off);
            }
            BlockKind::Lamp => {
                let id = node_positions.len() as u32;
                pos_to_id.insert(pos, id);
                node_positions.push((pos, part.kind));
                initial_output.push(if desc.contains("lit=true") { 15 } else { 0 });
                initial_locked.push(0);
            }
            BlockKind::Lever | BlockKind::Button(_) => {
                let id = node_positions.len() as u32;
                pos_to_id.insert(pos, id);
                node_positions.push((pos, part.kind));
                initial_output.push(if desc.contains("powered=true") { 15 } else { 0 });
                initial_locked.push(0);
                world.set(pos, part.off);
            }
            BlockKind::Wire => {
                world.set(pos, part.off);
            }
            BlockKind::Passive | BlockKind::RedstoneBlock | BlockKind::Container => {}
        }
    }

    let rules = mc_tick::register_all(&mut reg, &mut Default::default());
    let mut parts: Vec<Option<Part>> = vec![
        Some(Part {
            kind: BlockKind::Passive,
            off: StateId::AIR,
            on: StateId::AIR,
        });
        reg.len()
    ];
    for p in raw_parts.into_iter().flatten() {
        parts[p.off.raw() as usize] = Some(p);
        parts[p.on.raw() as usize] = Some(p);
    }

    let mut ex = Extractor {
        world,
        parts,
        rules,
        outputs: ComparatorOutputs::default(),
        pos_to_id,
        feeds: FxHashMap::with_hasher(FxBuildHasher),
        paths: FxHashMap::with_hasher(FxBuildHasher),
        dust_visited: FxHashSet::with_hasher(FxBuildHasher),
        dust_q: VecDeque::new(),
    };

    // 3. Extract rear & side fan-in edges for every dynamic node!
    let n_nodes = node_positions.len();
    let mut nodes: Vec<TickNode> = Vec::with_capacity(n_nodes);
    let mut rear_edges: Vec<TickEdge> = Vec::new();
    let mut side_edges: Vec<TickEdge> = Vec::new();
    let mut fanout_lists: Vec<Vec<u32>> = vec![Vec::new(); n_nodes];

    for (id_usize, &(pos, kind)) in node_positions.iter().enumerate() {
        let id = id_usize as u32;
        let mut rear = Terms::default();
        let mut side = Terms::default();

        let node_kind = match kind {
            BlockKind::Repeater(facing, delay) => {
                let rear_pos = pos.offset(facing);
                ex.sense_with_wires(rear_pos, facing.opposite(), false, &mut rear);

                // Repeater locking: ONLY side diodes (Repeaters/Comparators pointing into the side!).
                for sd in sides(facing) {
                    let sp = pos.offset(sd);
                    match ex.kind(sp) {
                        BlockKind::Repeater(f, _) | BlockKind::Comparator(f, _)
                            if f == sd =>
                        {
                            if let Some(&src_id) = ex.pos_to_id.get(&sp) {
                                side.add_edge(src_id, 0);
                            }
                        }
                        _ => {}
                    }
                }

                // Vanilla `should_prioritize`: output neighbor is a diode facing away or sideways.
                let front = pos.offset(facing.opposite());
                let prioritize = match ex.kind(front) {
                    BlockKind::Repeater(f, _) | BlockKind::Comparator(f, _) => {
                        f != facing.opposite()
                    }
                    _ => false,
                };
                TickNodeKind::Repeater { delay, prioritize }
            }
            BlockKind::Comparator(facing, subtract) => {
                let rear_pos = pos.offset(facing);
                let container_direct = container_signal_at(sim, rear_pos);
                let container_through = if container_direct.is_none() && ex.solid(rear_pos) {
                    container_signal_at(sim, rear_pos.offset(facing))
                } else {
                    None
                };
                if container_direct.is_none() {
                    ex.sense_with_wires(rear_pos, facing.opposite(), false, &mut rear);
                }
                for sd in sides(facing) {
                    ex.sense_with_wires(pos.offset(sd), sd.opposite(), true, &mut side);
                }
                let front = pos.offset(facing.opposite());
                let prioritize = match ex.kind(front) {
                    BlockKind::Repeater(f, _) | BlockKind::Comparator(f, _) => {
                        f != facing.opposite()
                    }
                    _ => false,
                };
                TickNodeKind::Comparator {
                    subtract,
                    prioritize,
                    container_direct,
                    container_through,
                }
            }
            BlockKind::Torch(att) => {
                let support = pos.offset(att);
                ex.sense_with_wires(support, att.opposite(), false, &mut rear);
                TickNodeKind::Torch
            }
            BlockKind::Lamp => {
                for d in ALL_DIRS {
                    ex.sense_with_wires(pos.offset(d), d.opposite(), false, &mut rear);
                }
                TickNodeKind::Lamp
            }
            BlockKind::Lever => TickNodeKind::Lever,
            BlockKind::Button(duration) => TickNodeKind::Button { duration },
            _ => unreachable!(),
        };

        let rear_start = rear_edges.len() as u32;
        for (src, loss) in rear.edges {
            rear_edges.push(TickEdge { src, loss });
            fanout_lists[src as usize].push(id);
        }
        let rear_len = (rear_edges.len() as u32 - rear_start) as u16;

        let side_start = side_edges.len() as u32;
        for (src, loss) in side.edges {
            side_edges.push(TickEdge { src, loss });
            fanout_lists[src as usize].push(id);
        }
        let side_len = (side_edges.len() as u32 - side_start) as u16;

        nodes.push(TickNode {
            pos,
            kind: node_kind,
            rear_const: rear.floor,
            rear_start,
            rear_len,
            side_const: side.floor,
            side_start,
            side_len,
            fanout_start: 0,
            fanout_len: 0,
        });
    }

    // 4. Flatten deduplicated fanout CSR.
    let mut fanout: Vec<u32> = Vec::new();
    for (idx, mut list) in fanout_lists.into_iter().enumerate() {
        list.sort_unstable();
        list.dedup();
        nodes[idx].fanout_start = fanout.len() as u32;
        nodes[idx].fanout_len = list.len() as u32;
        fanout.extend_from_slice(&list);
    }

    let output = initial_output.clone();
    let locked = initial_locked.clone();

    Ok(TickGraph {
        nodes,
        pos_to_id: ex.pos_to_id,
        rear_edges,
        side_edges,
        fanout,
        initial_output,
        initial_locked,
        tick: 0,
        output,
        locked,
        scheduled_tick: vec![u64::MAX; n_nodes],
        wheel: (0..WHEEL_SIZE)
            .map(|_| [Vec::new(), Vec::new(), Vec::new(), Vec::new()])
            .collect(),
        pending_count: 0,
        dirty_buf: Vec::new(),
        dirty_stamp: vec![0u32; n_nodes],
        stamp: 0,
        total_updates: 0,
    })
}
