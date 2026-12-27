//! Live compiled tick-accurate redstone engine.
//!
//! Compiles a static redstone region (repeaters, comparators, torches, lamps,
//! levers, buttons, constant sources, containers, and dust networks) into a
//! flat, index-addressed event-driven tick machine.
//!
//! Unlike `mc-tick-jit` (which skips ticks for settled combinational queries),
//! this engine executes **every game tick** with exact vanilla delays,
//! priorities (`ExtremelyHigh` / `VeryHigh` / `High` / `Normal`), pulse
//! stretching, repeater locking, comparator compare/subtract/priming/analog,
//! and torch burnout — while collapsing dust networks into direct weighted
//! edges so zero dust voxels are touched during `run()` / `run_until_quiescent()`.
//!
//! Any non-logic block (piston, hopper, observer, trapdoor, etc.) is represented
//! as a `Boundary` sentinel: if a signal change ever reaches one, dirty state
//! flushes cleanly back to `Simulation` so full `mc-tick` handles it natively.

use crate::behaviour::{BehaviourTable, CompiledCellKind, FLAG_INERT};
use crate::components::{
    StatePair, COMPARATOR_DELAY, LAMP_OFF_DELAY, MAX_RECENT_TOGGLES, TORCH_BURNOUT_WINDOW,
    TORCH_RESTART_DELAY,
    TORCH_DELAY,
};
use crate::pos::{Dir, Pos, PosBuildHasher, ALL_DIRS, UPDATE_ORDER};
use crate::schedule::{ScheduledTick, TickPriority, TickQueue};
use crate::state::StateId;
use crate::vanilla::{
    VanillaRules, INFO_COMPARATOR, INFO_CONDUCTOR, INFO_FULL_CUBE, INFO_POWERED,
    INFO_REDSTONE_BLOCK, INFO_SIGNAL_SOURCE, INFO_STURDY_UP, INFO_WIRE, INFO_WIRE_CONNECTED,
    SHIFT_LEVEL,
};
use crate::wire::BentWire;
use crate::world::World;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::sync::Arc;

const MAX_WORLD_CELLS: usize = 36 * 1024 * 1024;
const RING_SLOTS: usize = 64;
const RING_MASK_BITS: u64 = (RING_SLOTS as u64) - 1;
const NO_NODE: u32 = u32::MAX;

/// Compact input edge from a dynamic driver node with wire-distance attenuation.
#[derive(Clone, Copy, Debug)]
struct InEdge {
    src: u32,
    loss: u8,
}

/// Outgoing notification edge kind.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
enum OutKind {
    Notify = 0,
    Lock = 1,
    Boundary = 2,
    ThawCell = 3,
    WatchDust = 4,
    WatchDustObserver = 5,
    BoundaryLock = 6,
    /// An update that changes nothing a lamp reads. See [`LampDust`].
    LampWake = 7,
    /// The same from dust: `dst` indexes `lamp_dust`.
    LampDustWake = 8,
    /// Last: `Node::out_len` stops short of these.
    ShapeWatch = 9,
    /// A shape update for bent dust: `dst` indexes `bent_links`.
    BentDust = 10,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct BoundaryHit {
    pub pos: Pos,
    pub from: Dir,
    pub kind: crate::behaviour::UpdateKind,
    pub own_shapes: bool,
    /// Where what this queues goes in line: ahead of whatever the engine queued since.
    pub seq: u64,
}

/// Places in line held for what one [`BoundaryHit`] queues.
const HIT_ROOM: u64 = 1 << 20;

#[derive(Clone, Copy, Debug)]
struct OutEdge {
    dst: u32,
    kind: OutKind,
}

#[derive(Clone, Copy, Debug)]
enum NodeKind {
    Repeater {
        facing: Dir,
        delay: u8,
        prioritize: bool,
        unlocked: StatePair,
        locked_states: StatePair,
    },
    Comparator {
        facing: Dir,
        subtract: bool,
        prioritize: bool,
        analog_rear: Option<u8>,
        analog_through: Option<u8>,
        states: StatePair,
    },
    Torch {
        attached: Dir,
        states: StatePair,
    },
    Lamp {
        states: StatePair,
    },
    Lever {
        attached: Dir,
        states: StatePair,
    },
    Button {
        attached: Dir,
        duration: u8,
        states: StatePair,
    },
    Observer {
        facing: Dir,
        states: StatePair,
    },
    ExternalSource {
        current: StateId,
        ext_id: u32,
    },
    WireProxy {
        frozen_id: u32,
    },
    /// Static gate sitting on the `D → C` dynamic-zone seam (executed natively
    /// in vanilla `mc-tick`, emitting live `power` and shape updates into `C`
    /// while receiving `Boundary`/`BoundaryLock`/`ShapeWatch` wakeups from `C`).
    DynamicEmitter {
        observer_facing: Option<Dir>,
    },
    Boundary,
}

struct FrozenCellInfo {
    net_id: u32,
    proxy_nid: u32,
    frozen: bool,
    chain_cells: Vec<u32>,
    stray_nodes: Vec<u32>,
}

/// Non-frozen dust cell watched by one or more frozen cells within distance 2.
/// Only wakes its frozen targets when its own power actually changes.
struct DustWatch {
    didx: u32,
    last_power: u8,
    targets: Vec<u32>,
}

/// Dust cell watched directly by one or more compiled `Observer` nodes.
/// The dust within two cells of a lamp, which updates it whenever its level changes.
///
/// A lamp checks again when any update reaches it, and it cannot be queued twice. So an update it
/// learns nothing from is of no consequence, except in the one moment between the lamp's turn-off
/// check coming due and that check running: then it queues a second check, which can catch the
/// lamp after it was relit.
struct LampDust {
    lamp: u32,
    /// Dust cells and their levels when the lamp's check came due.
    cells: Vec<(u32, u8)>,
}

/// A dust cell whose level something looks at.
struct DustObserverWatch {
    didx: u32,
    last_power: u8,
    /// Observers, and lamps that were out of step when the board was compiled.
    observers: Vec<u32>,
    /// Bent dust beside it, by index into `bent_links`.
    bent: Vec<u32>,
}

/// Dust with arms that do not fit its surroundings. See [`BentWire`].
struct BentDust {
    didx: u32,
    wire: BentWire,
    /// What looks at this dust, by index into `dust_obs_watches`.
    watch: u32,
}

/// The way a shape update takes to bent dust.
#[derive(Clone, Copy)]
struct BentLink {
    bent: u32,
    /// The face of the bent dust it arrives at.
    from: Dir,
    /// `updateIndirectNeighbourShapes`: dust a step up or down passes it on only
    /// with an arm, here `(dust, arm)`, toward the block between them.
    arm: Option<(u32, usize)>,
}

struct Node {
    pos: Pos,
    world_idx: usize,
    kind: NodeKind,
    main_floor: u8,
    side_floor: u8,
    main_start: u32,
    main_len: u16,
    side_start: u32,
    side_len: u16,
    out_start: u32,
    out_len: u32,
    /// Trailing contiguous `ShapeWatch` and `BentDust` edges starting at `out_start + out_len`.
    shape_len: u16,
    /// Dust nets driven by this node (for lazy world sync).
    net_start: u32,
    net_len: u16,
}

struct DustCellRef {
    world_idx: usize,
    shape_code: u8,
    const_floor: u8,
    /// Range into `CompiledTickEngine::dust_cell_drivers`.
    drv_start: u32,
    drv_len: u16,
    /// Index into `CompiledTickEngine::frozen_cells`, or `NO_NODE` if normal.
    frozen_id: u32,
}

struct DustNetSync {
    cell_start: u32,
    cell_len: u32,
}

#[derive(Clone, Copy, Debug)]
struct CompiledTick {
    node: u32,
    target: u64,
    priority: TickPriority,
    seq: u64,
}

/// Result of attempting to compile a `Simulation` into `CompiledTickEngine`.
pub(crate) enum TryCompileOutcome {
    /// Successfully compiled into a live tick-accurate engine.
    Compiled(Box<CompiledTickEngine>),
    /// Temporarily ineligible (e.g. a pending tick is currently scheduled on a
    /// dynamic boundary block like a dropper/piston); retry after cooldown.
    RetryLater,
    /// Structurally ineligible (custom behaviours, unregistered blocks, too
    /// few logic nodes, piston-dominated door); avoid retrying until edits.
    Ineligible,
    /// Only the interpreter can tell which of these gates goes first: compile
    /// again with them in the dynamic zone.
    Racing(Vec<Pos>),
}

/// Gates that one event queues for the same tick at the same priority, where one of the two
/// feeds the other. Which goes first then shows, and it hangs on the order in which the dust
/// between them settles, cell by cell, which this engine does not follow.
fn racing_gates<'a>(
    nodes: &[Node],
    raw_nodes: &[(Pos, usize, CompiledCellKind)],
    in_edges: &[InEdge],
    out_lists: &[Vec<OutEdge>],
    dust_watch: &dyn Fn(u32) -> (&'a [u32], &'a [InEdge]),
) -> Vec<Pos> {
    use crate::components::{COMPARATOR_DELAY, TORCH_DELAY};
    use crate::observer::OBSERVER_PULSE_TICKS;
    use TickPriority::{ExtremelyHigh, High, Normal, VeryHigh};
    let turns = |nid: u32| -> (u64, &'static [TickPriority]) {
        // Not known for what the interpreter runs.
        let prioritize = match nodes[nid as usize].kind {
            NodeKind::Repeater { prioritize, .. } | NodeKind::Comparator { prioritize, .. } => {
                Some(prioritize)
            }
            _ => None,
        };
        match raw_nodes.get(nid as usize).map(|n| n.2) {
            Some(CompiledCellKind::Repeater { delay, .. }) => {
                let priorities: &[_] = match prioritize {
                    Some(true) => &[ExtremelyHigh],
                    Some(false) => &[High, VeryHigh],
                    None => &[ExtremelyHigh, High, VeryHigh],
                };
                (u64::from(delay), priorities)
            }
            Some(CompiledCellKind::Comparator { .. }) => {
                let priorities: &[_] = match prioritize {
                    Some(true) => &[High],
                    Some(false) => &[Normal],
                    None => &[High, Normal],
                };
                (COMPARATOR_DELAY, priorities)
            }
            Some(CompiledCellKind::Torch { .. }) => (TORCH_DELAY, &[Normal]),
            Some(CompiledCellKind::Observer { .. }) => (OBSERVER_PULSE_TICKS, &[Normal]),
            _ => (0, &[]),
        }
    };
    let inputs = |nid: u32| {
        let node = &nodes[nid as usize];
        let main = node.main_start as usize..node.main_start as usize + node.main_len as usize;
        let side = node.side_start as usize..node.side_start as usize + node.side_len as usize;
        in_edges[main].iter().chain(&in_edges[side]).map(|e| e.src)
    };
    // What an observer sees change is not among its inputs.
    let mut seen: HashMap<u32, Vec<u32>, PosBuildHasher> = HashMap::with_hasher(PosBuildHasher);
    for (src, list) in out_lists.iter().enumerate() {
        for edge in list {
            if edge.kind == OutKind::ShapeWatch {
                seen.entry(edge.dst).or_default().push(src as u32);
            } else if edge.kind == OutKind::WatchDustObserver {
                let (observers, drivers) = dust_watch(edge.dst);
                for &observer in observers {
                    seen.entry(observer).or_default().extend(drivers.iter().map(|e| e.src));
                }
            }
        }
    }
    let wakes = |src: u32, nid: u32| {
        inputs(nid).any(|e| e == src) || seen.get(&nid).is_some_and(|s| s.contains(&src))
    };
    let mut racing = Vec::new();
    for second in 0..raw_nodes.len() as u32 {
        let (delay, priorities) = turns(second);
        if priorities.is_empty() {
            continue;
        }
        for first in inputs(second) {
            let (first_delay, first_priorities) = turns(first);
            if first == second
                || first_delay != delay
                || !first_priorities.iter().any(|p| priorities.contains(p))
            {
                continue;
            }
            let shared = inputs(first)
                .chain(seen.get(&first).into_iter().flatten().copied())
                .any(|src| wakes(src, second));
            if shared {
                racing.extend([nodes[first as usize].pos, nodes[second as usize].pos]);
            }
        }
    }
    racing.sort_unstable();
    racing.dedup();
    racing
}

/// Event-driven compiled tick machine attached to a `Simulation`.
pub(crate) struct CompiledTickEngine {
    rules: Arc<VanillaRules>,
    nodes: Vec<Node>,
    pos_to_node: HashMap<Pos, u32, PosBuildHasher>,
    in_edges: Vec<InEdge>,
    out_edges: Vec<OutEdge>,
    node_nets: Vec<u32>,
    dust_nets: Vec<DustNetSync>,
    dust_cells: Vec<DustCellRef>,
    dust_cell_drivers: Vec<InEdge>,

    // Hot per-node mutable simulation state (compact 1-byte arrays).
    power: Vec<u8>,
    powered: Vec<u8>,
    locked: Vec<u8>,
    pending: Vec<u8>,
    running: Vec<u8>,

    // Timing wheel scheduler.
    ring: Box<[(u64, Vec<CompiledTick>); RING_SLOTS]>,
    ring_mask: u64,
    last_collected_tick: u64,
    overflow: BTreeMap<u64, Vec<CompiledTick>>,
    next_seq: u64,
    pending_count: usize,
    due_buf: Vec<CompiledTick>,

    // Torch burnout history: `(node_id, tick)`.
    toggles: Vec<(u32, u64)>,

    // Dirty tracking for minimal O(dirty) world synchronization.
    dirty_nodes: Vec<u32>,
    dirty_node_mark: Vec<u8>,
    dirty_nets: Vec<u32>,
    dirty_net_mark: Vec<u8>,
    // Seam-only dirty tracking so dynamic pockets sync only D-readable cells
    // mid-run without materializing interior C dust nets every tick.
    node_is_seam: Vec<u8>,
    net_is_seam: Vec<u8>,
    dirty_seam_nodes: Vec<u32>,
    dirty_seam_node_mark: Vec<u8>,
    dirty_seam_nets: Vec<u32>,
    dirty_seam_net_mark: Vec<u8>,

    // Boundary positions triggered during the current tick.
    boundary_hits: Vec<BoundaryHit>,
    boundary_hit_mark: Vec<u8>,
    /// Initial compiled-owned cell bitset transferred to `World` on activation.
    compiled_owned_init: Vec<u64>,
    /// Compact bitset of `D_CORE` cells provably isolated from `C` by Pass 2 + 2.5.
    d_core_bits: Vec<u64>,

    // Stale/BUDded dust cells from `InWorld` schematics: each frozen cell holds
    // its saved world power until one of its own drivers or a distance-2 neighbor wakes it.
    frozen_cells: Vec<FrozenCellInfo>,
    dust_watches: Vec<DustWatch>,
    dust_obs_watches: Vec<DustObserverWatch>,

    // Live-attach metadata for wire-adjacent ExternalSource toggling.
    dust_idx_by_world: HashMap<usize, u32, PosBuildHasher>,
    dust_cell_net: Vec<u32>,
    ext_wire_shapes: Vec<Vec<(u32, u8, u8)>>,
    ext_shape_owners: HashSet<u32, PosBuildHasher>,
    is_metastable: Vec<bool>,
    any_metastable: bool,
    lamp_dust: Vec<LampDust>,
    /// Lamps the interpreter runs.
    seam_lamps: HashSet<Pos, PosBuildHasher>,

    bent_dust: Vec<BentDust>,
    /// Bent dust the interpreter runs. A [`BentLink`] numbers it on from `bent_dust`.
    bent_seams: Vec<u32>,
    bent_links: Vec<BentLink>,
    bent_by_pos: HashMap<Pos, u32, PosBuildHasher>,
}

#[inline]
fn dust_in_mask(
    states: &[StateId],
    info: &[u32],
    faces: &[isize; 6],
    dust_offsets: &[isize; 12],
    base: usize,
) -> u16 {
    let bits = |d: isize| info[states[base.wrapping_add_signed(d)].raw() as usize];
    let covered = bits(faces[1]) & INFO_CONDUCTOR != 0;
    let mut m = 0u16;
    for (i, &face) in faces.iter().enumerate().skip(2) {
        let side = bits(face);
        let solid = side & INFO_CONDUCTOR != 0;
        if side & INFO_WIRE != 0 {
            m |= 1 << (i - 2);
        }
        if !solid || !covered {
            let j = i - 2 + if solid { 4 } else { 8 };
            if bits(dust_offsets[j]) & INFO_WIRE != 0 {
                m |= 1 << j;
            }
        }
    }
    m
}

impl std::fmt::Debug for CompiledTickEngine {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CompiledTickEngine")
            .field("nodes", &self.nodes.len())
            .field("pending_count", &self.pending_count)
            .finish()
    }
}

fn perp_dirs(facing: Dir) -> [Dir; 2] {
    match facing {
        Dir::North | Dir::South => [Dir::East, Dir::West],
        Dir::East | Dir::West => [Dir::North, Dir::South],
        Dir::Up | Dir::Down => [Dir::North, Dir::South],
    }
}

/// What a board gives the compiled engine to do, dust aside.
#[derive(Default)]
struct Work {
    gates: usize,
    inputs: usize,
}

impl Work {
    fn add(&mut self, kind: CompiledCellKind) {
        match kind {
            CompiledCellKind::Repeater { .. }
            | CompiledCellKind::Comparator { .. }
            | CompiledCellKind::Torch { .. }
            | CompiledCellKind::Lamp { .. }
            | CompiledCellKind::Observer { .. } => self.gates += 1,
            _ => self.inputs += 1,
        }
    }

    /// A lone lever or button drives nothing here, so compiling it would be all cost.
    fn is_enough(&self) -> bool {
        self.gates > 0 || self.inputs >= 4
    }
}

/// Whether `kind` emits weak signal toward `toward` when powered.
#[inline]
fn node_emits_weak(kind: CompiledCellKind, toward: Dir) -> bool {
    match kind {
        CompiledCellKind::Repeater { facing, .. }
        | CompiledCellKind::Comparator { facing, .. }
        | CompiledCellKind::Observer { facing, .. } => facing.opposite() == toward,
        CompiledCellKind::Torch { attached, .. } => toward != attached,
        CompiledCellKind::Lever { .. }
        | CompiledCellKind::Button { .. }
        | CompiledCellKind::Target { .. }
        | CompiledCellKind::ExternalSource { .. } => true,
        _ => false,
    }
}

/// Whether `kind` emits strong signal into a conductor in direction `toward` when powered.
#[inline]
fn node_emits_strong(kind: CompiledCellKind, toward: Dir) -> bool {
    match kind {
        CompiledCellKind::Repeater { facing, .. }
        | CompiledCellKind::Comparator { facing, .. }
        | CompiledCellKind::Observer { facing, .. } => facing.opposite() == toward,
        CompiledCellKind::Torch { .. } => toward == Dir::Up,
        CompiledCellKind::Lever { attached, .. } | CompiledCellKind::Button { attached, .. } => {
            toward == attached
        }
        _ => false,
    }
}

/// Whether `kind` at `q` sends a neighbour update to `pos`, up to two cells away, when it switches.
/// Diodes update the block in front of them and what is around it, but not their own neighbours. A
/// lamp updates nobody.
fn updates_reach(kind: CompiledCellKind, q: Pos, pos: Pos) -> bool {
    let next_to =
        |p: Pos| (p.x - pos.x).abs() + (p.y - pos.y).abs() + (p.z - pos.z).abs() <= 1;
    match kind {
        CompiledCellKind::Repeater { facing, .. }
        | CompiledCellKind::Comparator { facing, .. }
        | CompiledCellKind::Observer { facing, .. } => next_to(q.offset(facing.opposite())),
        CompiledCellKind::Torch { .. } => true,
        CompiledCellKind::Lever { attached, .. } | CompiledCellKind::Button { attached, .. } => {
            next_to(q) || next_to(q.offset(attached))
        }
        CompiledCellKind::ExternalSource { .. } => next_to(q),
        _ => false,
    }
}

/// The offsets of the 24 cells an update sent from two cells away can come from.
fn within_two() -> impl Iterator<Item = (i32, i32, i32)> {
    let side = -2..=2;
    side.clone()
        .flat_map(move |x| side.clone().map(move |y| (x, y)))
        .flat_map(|(x, y)| (-2..=2).map(move |z| (x, y, z)))
        .filter(|&(x, y, z): &(i32, i32, i32)| (1..=2).contains(&(x.abs() + y.abs() + z.abs())))
}

impl CompiledTickEngine {
    /// Attempt to compile `world` + `behaviours` into a live tick-accurate graph.
    /// Returns `None` for worlds with unsupported blocks, too many pistons/
    /// boundaries (doors/flyers), boundary-adjacent logic, or too few nodes.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn try_compile(
        world: &World,
        behaviours: &BehaviourTable,
        comparator_out: &crate::behaviour::ComparatorOutputs,
        inventories: &crate::inventory::InventoryMap,
        minecarts: &[crate::minecart::MinecartState],
        ticks: &TickQueue,
        toggles: &[(Pos, u64)],
        dynamic_sources: &HashMap<Pos, (StateId, StateId), PosBuildHasher>,
        dynamic_zone_cells: &HashSet<Pos, PosBuildHasher>,
        has_projectiles: bool,
    ) -> TryCompileOutcome {
        if behaviours.has_custom {
            return TryCompileOutcome::Ineligible;
        }
        let Some(rules) = behaviours.vanilla_rules() else {
            return TryCompileOutcome::Ineligible;
        };
        if !rules.has_power_info() {
            return TryCompileOutcome::Ineligible;
        }
        let states = world.raw_states();
        let vol = states.len();
        if vol == 0 || vol > MAX_WORLD_CELLS {
            return TryCompileOutcome::Ineligible;
        }
        let bounds = world.bounds();
        let (sx, sy, sz) = bounds.size();
        let row = sx as isize;
        let layer = (sx as usize * sz as usize) as isize;
        let faces = [-layer, layer, -row, row, -1, 1];
        let dust_offsets: [isize; 12] =
            std::array::from_fn(|i| faces[2 + i % 4] + [0, layer, -layer][i / 4]);
        let info = rules.power_info_arc();

        // Pre-classify every registered StateId once.
        let max_state = info.len();
        let state_kinds: Vec<CompiledCellKind> = (0..max_state)
            .map(|raw| behaviours.classify_for_compiled(StateId(raw as u16)))
            .collect();

        // Snapshot pending ticks; compiled-node ticks move into the compiled
        // timing wheel while Boundary ticks stay in `Simulation::ticks` for
        // hybrid co-execution. Only reject if a pending tick targets an
        // unrecognized/wire/inert cell.
        let existing_pending = ticks.snapshot_scheduled();
        for entry in &existing_pending {
            let s = world.get(entry.pos);
            let k = state_kinds
                .get(s.raw() as usize)
                .copied()
                .unwrap_or(CompiledCellKind::Unregistered);
            if matches!(
                k,
                CompiledCellKind::Inert
                    | CompiledCellKind::Wire
                    | CompiledCellKind::Unregistered
            ) {
                return TryCompileOutcome::RetryLater;
            }
        }

        // Zero-allocation branchless ratio-aware logic/piston/boundary pre-check
        // before allocating world-sized scratch arrays: uses `non_air_pages` to
        // skip empty air pages so piston-dominated worlds reject in microseconds.
        let pre_wires;
        let pre_nodes;
        {
            // Category per StateId:
            // 0 = Inert / Air, 1 = Wire, 2 = Logic, 3 = Piston, 4 = OtherBoundary, 5 = Unregistered
            let state_cat: Vec<u8> = state_kinds
                .iter()
                .map(|&kind| match kind {
                    CompiledCellKind::Inert => 0,
                    CompiledCellKind::Target { power: 0 } if !has_projectiles => 0,
                    CompiledCellKind::Wire => 1,
                    CompiledCellKind::Boundary {
                        is_piston: true, ..
                    } => 3,
                    CompiledCellKind::Boundary { .. } | CompiledCellKind::Target { .. } => 4,
                    CompiledCellKind::Unregistered => 5,
                    _ => 2,
                })
                .collect();
            let cat_len = state_cat.len();
            let mut counts = [0usize; 6];
            #[inline(always)]
            fn cat_of(state_cat: &[u8], cat_len: usize, sid: StateId) -> u8 {
                let raw = sid.raw() as usize;
                if raw < cat_len { state_cat[raw] } else { 5 }
            }
            world.for_each_non_air_page(|_, page| {
                // Branchless 4-wide fast skip: >90% of cells are Air/Inert (cat 0),
                // avoiding store-to-load forwarding stalls on `counts[0]`.
                let mut i = 0usize;
                let n = page.len();
                while i + 4 <= n {
                    let s0 = page[i];
                    let s1 = page[i + 1];
                    let s2 = page[i + 2];
                    let s3 = page[i + 3];
                    if (s0.raw() | s1.raw() | s2.raw() | s3.raw()) == 0 {
                        i += 4;
                        continue;
                    }
                    let c0 = cat_of(&state_cat, cat_len, s0);
                    let c1 = cat_of(&state_cat, cat_len, s1);
                    let c2 = cat_of(&state_cat, cat_len, s2);
                    let c3 = cat_of(&state_cat, cat_len, s3);
                    if (c0 | c1 | c2 | c3) != 0 {
                        if c0 != 0 { counts[c0 as usize] += 1; }
                        if c1 != 0 { counts[c1 as usize] += 1; }
                        if c2 != 0 { counts[c2 as usize] += 1; }
                        if c3 != 0 { counts[c3 as usize] += 1; }
                    }
                    i += 4;
                }
                while i < n {
                    let c = cat_of(&state_cat, cat_len, page[i]);
                    if c != 0 {
                        counts[c as usize] += 1;
                    }
                    i += 1;
                }
            });
            if counts[5] > 0 {
                return TryCompileOutcome::Ineligible;
            }
            let pre_logic = counts[2];
            let pre_pistons = counts[3];
            let pre_boundaries = counts[3] + counts[4];
            pre_wires = counts[1];
            if pre_logic == 0 {
                return TryCompileOutcome::Ineligible;
            }
            // Allow large mega-machines (e.g. full Sudoku generator + piston map
            // display bound in one region) when pure logic dominates at scale.
            if pre_logic < 50_000 {
                if pre_pistons > 4 && pre_logic < pre_pistons * 8 {
                    return TryCompileOutcome::Ineligible;
                }
                if pre_boundaries > 512 && pre_logic < pre_boundaries * 2 {
                    return TryCompileOutcome::Ineligible;
                }
            }
            pre_nodes = pre_logic + pre_boundaries;
        }

        // Pass 1: discover all active nodes, boundary sentinels, and dust cells
        // using nested (y, z, x) loops (zero integer divisions per block!).
        let mut cell_to_node = vec![NO_NODE; vol];
        let mut raw_nodes: Vec<(Pos, usize, CompiledCellKind)> = Vec::with_capacity(pre_nodes);
        let mut wire_indices: Vec<(Pos, usize)> = Vec::with_capacity(pre_wires);
        let mut halo_active_indices: Vec<usize> = Vec::new();
        let mut work = Work::default();

        let min_x = bounds.min.x;
        let min_y = bounds.min.y;
        let min_z = bounds.min.z;
        let sx_u = sx as usize;
        let sy_u = sy as usize;
        let sz_u = sz as usize;
        let interior_x_hi = sx_u.saturating_sub(2);
        let interior_y_hi = sy_u.saturating_sub(2);
        let interior_z_hi = sz_u.saturating_sub(2);
        let mut idx = 0usize;
        for dy in 0..sy_u {
            let y_ok = dy >= 2 && dy < interior_y_hi;
            let wy = min_y + dy as i32;
            for dz in 0..sz_u {
                let yz_ok = y_ok && dz >= 2 && dz < interior_z_hi;
                let wz = min_z + dz as i32;
                let row_slice = &states[idx..idx + sx_u];
                for (dx, &sid) in row_slice.iter().enumerate() {
                    if sid == StateId::AIR {
                        continue;
                    }
                    let pos = Pos::new(min_x + dx as i32, wy, wz);
                    let kind = state_kinds
                        .get(sid.raw() as usize)
                        .copied()
                        .unwrap_or(CompiledCellKind::Unregistered);
                    if !world.in_sim_bounds(pos) {
                        if !matches!(kind, CompiledCellKind::Inert) {
                            halo_active_indices.push(idx + dx);
                        }
                        continue;
                    }
                    match kind {
                        CompiledCellKind::Inert => continue,
                        CompiledCellKind::Target { power: 0 } if !has_projectiles => continue,
                        CompiledCellKind::Unregistered => return TryCompileOutcome::Ineligible,
                        CompiledCellKind::Wire => {
                            if !yz_ok || dx < 2 || dx >= interior_x_hi {
                                return TryCompileOutcome::Ineligible;
                            }
                            let code = rules.wire_shape_code_of(sid);
                            if code >= 81 || !rules.has_all_wire_powers(code) {
                                return TryCompileOutcome::Ineligible;
                            }
                            wire_indices.push((pos, idx + dx));
                        }
                        CompiledCellKind::Boundary { .. } | CompiledCellKind::Target { .. } => {
                            if !yz_ok || dx < 2 || dx >= interior_x_hi {
                                return TryCompileOutcome::Ineligible;
                            }
                            let nid = raw_nodes.len() as u32;
                            cell_to_node[idx + dx] = nid;
                            raw_nodes.push((pos, idx + dx, kind));
                        }
                        _ => {
                            if !yz_ok || dx < 2 || dx >= interior_x_hi {
                                return TryCompileOutcome::Ineligible;
                            }
                            work.add(kind);
                            let nid = raw_nodes.len() as u32;
                            cell_to_node[idx + dx] = nid;
                            raw_nodes.push((pos, idx + dx, kind));
                        }
                    }
                }
                idx += sx_u;
            }
        }

        if wire_indices.is_empty() && !work.is_enough() {
            return TryCompileOutcome::Ineligible;
        }

        // Promote previously toggled redstone_block/inert positions into dynamic
        // ExternalSource nodes when locally safe (including horizontal adjacent
        // wires with reversible single-side shape toggles).
        #[allow(clippy::type_complexity)]
        let mut pending_ext_wire_shapes: Vec<(u32, Vec<(usize, u8, u8)>)> = Vec::new();
        let mut claimed_wire_widx: HashSet<usize, PosBuildHasher> =
            HashSet::with_hasher(PosBuildHasher);
        if !dynamic_sources.is_empty() {
            let mut sorted_dyn: Vec<(Pos, StateId, StateId)> = dynamic_sources
                .iter()
                .map(|(&p, &(off, on))| (p, off, on))
                .collect();
            sorted_dyn.sort_unstable_by_key(|&(p, _, _)| p);
            for (pos, off_state, on_state) in sorted_dyn {
                let Some(widx) = bounds.index(pos) else {
                    continue;
                };
                if world.local_reader(pos).is_none() || cell_to_node[widx] != NO_NODE {
                    continue;
                }
                let sid = states[widx];
                if sid != off_state && sid != on_state {
                    continue;
                }
                if behaviours.flags_of(off_state) & FLAG_INERT == 0
                    || behaviours.flags_of(on_state) & FLAG_INERT == 0
                {
                    continue;
                }
                let Some(&off_info) = info.get(off_state.raw() as usize) else {
                    continue;
                };
                let Some(&on_info) = info.get(on_state.raw() as usize) else {
                    continue;
                };
                if (on_info & INFO_REDSTONE_BLOCK) == 0 || (off_info & INFO_REDSTONE_BLOCK) != 0 {
                    continue;
                }
                if (off_info | on_info) & INFO_WIRE != 0 {
                    continue;
                }
                if off_info & (INFO_POWERED | INFO_SIGNAL_SOURCE | INFO_COMPARATOR) != 0 {
                    continue;
                }
                if (off_info & (INFO_FULL_CUBE | INFO_STURDY_UP))
                    != (on_info & (INFO_FULL_CUBE | INFO_STURDY_UP))
                {
                    continue;
                }
                let is_rb = sid == on_state;
                let mut safe = true;
                let mut wire_shapes: Vec<(usize, u8, u8)> = Vec::new();
                let mut any_wire_off_connected = false;
                let mut non_inert_neighbors = 0usize;
                for (fi, &step) in faces.iter().enumerate() {
                    let dir = ALL_DIRS[fi];
                    let npos = pos.offset(dir);
                    let nidx = widx.wrapping_add_signed(step);
                    let ns = states[nidx];
                    let ninfo = info[ns.raw() as usize];
                    if ninfo & INFO_WIRE != 0 {
                        if matches!(dir, Dir::Up | Dir::Down) || claimed_wire_widx.contains(&nidx) {
                            safe = false;
                            break;
                        }
                        // Ensure no boundary (e.g. observer) watches this wire, and
                        // that its shape will not change for another reason.
                        let code = rules.wire_shape_code_of(ns);
                        let mut wire_ok =
                            BentWire::find(&rules, world, npos, code).is_none();
                        for &wstep in &faces {
                            let wnid = cell_to_node[nidx.wrapping_add_signed(wstep)];
                            if wnid != NO_NODE
                                && matches!(raw_nodes[wnid as usize].2, CompiledCellKind::Boundary { .. })
                            {
                                wire_ok = false;
                                break;
                            }
                        }
                        if !wire_ok {
                            safe = false;
                            break;
                        }
                        let Some((code_off, code_on, off_conn)) =
                            crate::wire::preview_wire_shape_toggle(
                                rules.as_ref(),
                                world,
                                npos,
                                dir.opposite(),
                                off_state,
                                on_state,
                                is_rb,
                            )
                        else {
                            safe = false;
                            break;
                        };
                        if off_conn {
                            any_wire_off_connected = true;
                        }
                        non_inert_neighbors += 1;
                        wire_shapes.push((nidx, code_off, code_on));
                        continue;
                    }
                    let nnid = cell_to_node[nidx];
                    if nnid != NO_NODE {
                        non_inert_neighbors += 1;
                        let nk = raw_nodes[nnid as usize].2;
                        if matches!(nk, CompiledCellKind::Boundary { .. })
                            || node_emits_strong(nk, dir.opposite())
                        {
                            safe = false;
                            break;
                        }
                        if let CompiledCellKind::Comparator { facing, .. } = nk {
                            if facing == dir.opposite()
                                && crate::components::PowerSource::analog_signal(
                                    rules.as_ref(),
                                    world,
                                    inventories,
                                    minecarts,
                                    pos.offset(facing),
                                )
                                .is_some()
                            {
                                safe = false;
                                break;
                            }
                        }
                    } else if behaviours.flags_of(ns) & FLAG_INERT == 0
                        || (ninfo & INFO_REDSTONE_BLOCK == 0
                            && ninfo & (INFO_POWERED | INFO_SIGNAL_SOURCE | INFO_COMPARATOR) != 0)
                    {
                        safe = false;
                        break;
                    }
                }
                if any_wire_off_connected && non_inert_neighbors > 1 {
                    safe = false;
                }
                if safe {
                    let nid = raw_nodes.len() as u32;
                    cell_to_node[widx] = nid;
                    raw_nodes.push((
                        pos,
                        widx,
                        CompiledCellKind::ExternalSource {
                            powered: is_rb,
                            current: sid,
                        },
                    ));
                    if !wire_shapes.is_empty() {
                        for &(wi, _, _) in &wire_shapes {
                            claimed_wire_widx.insert(wi);
                        }
                        pending_ext_wire_shapes.push((nid, wire_shapes));
                    }
                }
            }
        }

        let mut pos_to_node: HashMap<Pos, u32, PosBuildHasher> =
            HashMap::with_capacity_and_hasher(raw_nodes.len(), PosBuildHasher);
        for (i, &(pos, _, _)) in raw_nodes.iter().enumerate() {
            pos_to_node.insert(pos, i as u32);
        }

        // Verify all currently pending ticks target known nodes (logic or boundary).
        for entry in &existing_pending {
            if !pos_to_node.contains_key(&entry.pos) {
                return TryCompileOutcome::RetryLater;
            }
        }

        // Pass 1.5: seed Dynamic Zone cores (`D_CORE`) around pistons,
        // dispensers, and any previously escaped dynamic cells so mechanical
        // pockets co-execute cleanly in vanilla `mc-tick` without bailing the
        // surrounding static compiled logic graph.
        let has_stacked_boundaries = raw_nodes.iter().any(|&(pos, _, k)| {
            matches!(k, CompiledCellKind::Boundary { is_piston: false, .. })
                && bounds.index(pos.offset(Dir::Up)).is_some_and(|up_idx| {
                    let up_nid = cell_to_node[up_idx];
                    up_nid != NO_NODE
                        && matches!(
                            raw_nodes[up_nid as usize].2,
                            CompiledCellKind::Boundary { is_piston: false, .. }
                        )
                })
        });
        // A plate, detector rail, tripwire hook or the like: what it emits is known to the
        // interpreter alone, so whatever reads it has to stay there too.
        let emits = |widx: usize, kind: CompiledCellKind| {
            matches!(kind, CompiledCellKind::Boundary { .. })
                && info[states[widx].raw() as usize] & (INFO_POWERED | INFO_SIGNAL_SOURCE) != 0
        };
        let has_dynamic_zones = has_projectiles
            || has_stacked_boundaries
            || !dynamic_zone_cells.is_empty()
            || !halo_active_indices.is_empty()
            || raw_nodes.iter().any(|&(_, widx, k)| {
                matches!(
                    k,
                    CompiledCellKind::Boundary {
                        push_dir: Some(_),
                        ..
                    } | CompiledCellKind::Target { .. }
                ) || emits(widx, k)
            });
        let mut is_d_core: Vec<u8> = if has_dynamic_zones {
            vec![0u8; vol]
        } else {
            Vec::new()
        };
        let mut is_d_wire: Vec<u8> = if has_dynamic_zones {
            vec![0u8; vol]
        } else {
            Vec::new()
        };
        if has_dynamic_zones {
            let mut mark_core = |p: Pos| {
                if let Some(idx) = bounds.index(p) {
                    is_d_core[idx] = 1;
                }
            };
            for &(pos, widx, kind) in &raw_nodes {
                if emits(widx, kind) {
                    mark_core(pos);
                }
                if let CompiledCellKind::Boundary {
                    is_piston,
                    push_dir: Some(dir),
                    ..
                } = kind
                {
                    mark_core(pos);
                    let p1 = pos.offset(dir);
                    mark_core(p1);
                    if is_piston {
                        let p2 = pos.offset_by(dir, 2);
                        mark_core(p2);
                        if let Some(idx1) = bounds.index(p1) {
                            if rules.is_sticky_state(states[idx1]) {
                                for sdir in ALL_DIRS {
                                    mark_core(p1.offset(sdir));
                                    mark_core(p2.offset(sdir));
                                }
                            }
                        }
                    }
                } else if matches!(kind, CompiledCellKind::Boundary { is_piston: false, .. }) {
                    if let Some(up_idx) = bounds.index(pos.offset(Dir::Up)) {
                        let up_nid = cell_to_node[up_idx];
                        if up_nid != NO_NODE
                            && matches!(
                                raw_nodes[up_nid as usize].2,
                                CompiledCellKind::Boundary { is_piston: false, .. }
                            )
                        {
                            // Stacked QC-coupled boundaries (e.g. vertical dropper
                            // towers) depend on exact intra-tick observer/driver
                            // ordering across adjacent layers.
                            mark_core(pos);
                            mark_core(pos.offset(Dir::Up));
                            for sdir in ALL_DIRS {
                                mark_core(pos.offset(sdir));
                                mark_core(pos.offset(Dir::Up).offset(sdir));
                            }
                        }
                    }
                }
            }
            for &dpos in dynamic_zone_cells {
                mark_core(dpos);
            }
            for &hidx in &halo_active_indices {
                is_d_core[hidx] = 1;
            }
        }

        // From here on `raw_nodes` gains the dust that stays with the interpreter.
        let num_logic = raw_nodes.len();

        // Pass 2: partition dust cells into connected DustNets and compute
        // exact shortest attenuation distances from every driver node.
        let mut cell_to_dust_idx = vec![NO_NODE; vol];
        let mut dust_cell_net = vec![0u32; wire_indices.len()];
        let mut dust_nets: Vec<DustNetSync> = Vec::new();
        let mut dust_cells: Vec<DustCellRef> = Vec::with_capacity(wire_indices.len());
        let mut dust_cell_drivers: Vec<InEdge> = Vec::new();
        let mut node_to_nets: Vec<Vec<u32>> = vec![Vec::new(); raw_nodes.len()];

        let dust_in = |base: usize| -> u16 {
            dust_in_mask(states, &info, &faces, &dust_offsets, base)
        };

        let mut wire_visited = vec![0u8; vol];
        let mut bfs_q: VecDeque<usize> = VecDeque::new();
        let mut comp_cells: Vec<(usize, u16)> = Vec::new();
        let mut comp_map: HashMap<usize, u32, PosBuildHasher> =
            HashMap::with_hasher(PosBuildHasher);
        // Reusable scratch buffers hoisted outside the per-net loop to eliminate
        // tens of thousands of temporary Vec/HashMap allocations on large circuits.
        let mut out_adj: Vec<Vec<u32>> = Vec::new();
        let mut const_seeds: Vec<u32> = Vec::new();
        let mut driver_seeds: HashMap<u32, Vec<u32>, PosBuildHasher> =
            HashMap::with_hasher(PosBuildHasher);
        let mut const_floor: Vec<u8> = Vec::new();
        let mut per_cell_drivers: Vec<Vec<InEdge>> = Vec::new();
        let mut dist: Vec<u8> = Vec::new();
        let mut touched: Vec<u32> = Vec::new();
        let mut dq: VecDeque<u32> = VecDeque::new();
        let mut sorted_drivers: Vec<u32> = Vec::new();

        for &(_, start_widx) in &wire_indices {
            if wire_visited[start_widx] != 0 {
                continue;
            }
            comp_cells.clear();
            comp_map.clear();
            wire_visited[start_widx] = 1;
            comp_map.insert(start_widx, 0);
            comp_cells.push((start_widx, dust_in(start_widx)));
            bfs_q.push_back(start_widx);

            while let Some(u_widx) = bfs_q.pop_front() {
                let in_u = comp_cells[comp_map[&u_widx] as usize].1;
                for (k, &step) in dust_offsets.iter().enumerate() {
                    let v_widx = u_widx.wrapping_add_signed(step);
                    if wire_visited[v_widx] != 0 {
                        continue;
                    }
                    if info[states[v_widx].raw() as usize] & INFO_WIRE == 0 {
                        continue;
                    }
                    if !world.in_sim_bounds(world.pos_of_flat_index(v_widx)) {
                        continue;
                    }
                    let in_v = dust_in(v_widx);
                    let u_reads_v = (in_u & (1 << k)) != 0;
                    let rev_k = match k {
                        0 => 1, 1 => 0, 2 => 3, 3 => 2,
                        4 => 9, 5 => 8, 6 => 11, 7 => 10,
                        8 => 5, 9 => 4, 10 => 7, 11 => 6,
                        _ => unreachable!(),
                    };
                    if !u_reads_v && (in_v & (1 << rev_k)) == 0 {
                        continue;
                    }
                    wire_visited[v_widx] = 1;
                    let cid = comp_cells.len() as u32;
                    comp_map.insert(v_widx, cid);
                    comp_cells.push((v_widx, in_v));
                    bfs_q.push_back(v_widx);
                }
            }

            let cn = comp_cells.len();
            // If any cell in this connected dust network touches a `D_CORE`
            // cell (orthogonally, diagonally, or through a conductor), keep the
            // entire dust network in Dynamic Zone `D` so zero wire nets ever
            // split across the `C <-> D` seam.
            if has_dynamic_zones {
                let mut touches_core = false;
                'core_check: for &(widx, _) in &comp_cells {
                    if is_d_core[widx] != 0 {
                        touches_core = true;
                        break;
                    }
                    for &step in &faces {
                        let sidx = widx.wrapping_add_signed(step);
                        if is_d_core[sidx] != 0 {
                            touches_core = true;
                            break 'core_check;
                        }
                        if info[states[sidx].raw() as usize] & INFO_CONDUCTOR != 0 {
                            for &sstep in &faces {
                                if is_d_core
                                    .get(sidx.wrapping_add_signed(sstep))
                                    .copied()
                                    .unwrap_or(0)
                                    != 0
                                {
                                    touches_core = true;
                                    break 'core_check;
                                }
                            }
                        }
                    }
                    for &dstep in &dust_offsets[4..12] {
                        if is_d_core[widx.wrapping_add_signed(dstep)] != 0 {
                            touches_core = true;
                            break 'core_check;
                        }
                    }
                }
                if touches_core {
                    for &(widx, _) in &comp_cells {
                        is_d_wire[widx] = 1;
                        if let Some(wpos) = bounds.position_of(widx) {
                            let nid = raw_nodes.len() as u32;
                            cell_to_node[widx] = nid;
                            pos_to_node.insert(wpos, nid);
                            raw_nodes.push((
                                wpos,
                                widx,
                                CompiledCellKind::Boundary {
                                    is_piston: false,
                                    push_dir: None,
                                },
                            ));
                            node_to_nets.push(Vec::new());
                        }
                    }
                    continue;
                }
            }
            // Build directed outgoing adjacency within this component.
            if out_adj.len() < cn {
                out_adj.resize_with(cn, Vec::new);
            }
            for list in &mut out_adj[..cn] {
                list.clear();
            }
            for (vi, &(v_widx, in_m)) in comp_cells.iter().enumerate() {
                let mut m = in_m;
                while m != 0 {
                    let k = m.trailing_zeros() as usize;
                    m &= m - 1;
                    let u_widx = v_widx.wrapping_add_signed(dust_offsets[k]);
                    if let Some(&ui) = comp_map.get(&u_widx) {
                        out_adj[ui as usize].push(vi as u32);
                    }
                }
            }

            // Collect external drivers (constant redstone blocks + dynamic nodes).
            const_seeds.clear();
            driver_seeds.clear();

            for (ci, &(widx, _)) in comp_cells.iter().enumerate() {
                for (fi, &step) in faces.iter().enumerate() {
                    let dir = ALL_DIRS[fi];
                    let side_idx = widx.wrapping_add_signed(step);
                    let side_s = states[side_idx];
                    let side_info = info[side_s.raw() as usize];
                    let toward = dir.opposite();
                    let snid = cell_to_node[side_idx];
                    if snid != NO_NODE {
                        if node_emits_weak(raw_nodes[snid as usize].2, toward) {
                            driver_seeds.entry(snid).or_default().push(ci as u32);
                        }
                    } else if side_info & INFO_REDSTONE_BLOCK != 0 {
                        const_seeds.push(ci as u32);
                    }
                    if side_info & INFO_CONDUCTOR != 0 {
                        for (sfi, &sstep) in faces.iter().enumerate() {
                            let sdir = ALL_DIRS[sfi];
                            let src_idx = side_idx.wrapping_add_signed(sstep);
                            let snid = cell_to_node[src_idx];
                            if snid != NO_NODE
                                && node_emits_strong(raw_nodes[snid as usize].2, sdir.opposite())
                            {
                                driver_seeds.entry(snid).or_default().push(ci as u32);
                            }
                        }
                    }
                }
            }

            // Compute const_floor per cell via multi-source BFS from const_seeds.
            const_floor.clear();
            const_floor.resize(cn, 0);
            if !const_seeds.is_empty() {
                dq.clear();
                for &s in &const_seeds {
                    if const_floor[s as usize] < 15 {
                        const_floor[s as usize] = 15;
                        dq.push_back(s);
                    }
                }
                while let Some(u) = dq.pop_front() {
                    let next = const_floor[u as usize].saturating_sub(1);
                    if next == 0 {
                        continue;
                    }
                    for &v in &out_adj[u as usize] {
                        if next > const_floor[v as usize] {
                            const_floor[v as usize] = next;
                            if next > 1 {
                                dq.push_back(v);
                            }
                        }
                    }
                }
            }

            // For each dynamic driver node, run bounded BFS (depth <= 14) to find
            // shortest attenuation distance to every reachable cell in this net.
            if per_cell_drivers.len() < cn {
                per_cell_drivers.resize_with(cn, Vec::new);
            }
            for list in &mut per_cell_drivers[..cn] {
                list.clear();
            }
            let net_id = dust_nets.len() as u32;
            if dist.len() < cn {
                dist.resize(cn, 16);
            }

            // Sort driver keys for deterministic edge ordering.
            sorted_drivers.clear();
            sorted_drivers.extend(driver_seeds.keys().copied());
            sorted_drivers.sort_unstable();
            for &drv in &sorted_drivers {
                node_to_nets[drv as usize].push(net_id);
                touched.clear();
                dq.clear();
                for &seed in &driver_seeds[&drv] {
                    if dist[seed as usize] > 0 {
                        dist[seed as usize] = 0;
                        touched.push(seed);
                        dq.push_back(seed);
                    }
                }
                while let Some(u) = dq.pop_front() {
                    let d = dist[u as usize];
                    if d >= 14 {
                        continue;
                    }
                    for &v in &out_adj[u as usize] {
                        if d + 1 < dist[v as usize] {
                            if dist[v as usize] == 16 {
                                touched.push(v);
                            }
                            dist[v as usize] = d + 1;
                            dq.push_back(v);
                        }
                    }
                }
                for &ci in &touched {
                    let d = dist[ci as usize];
                    if 15 - d > const_floor[ci as usize] {
                        per_cell_drivers[ci as usize].push(InEdge { src: drv, loss: d });
                    }
                    dist[ci as usize] = 16;
                }
            }

            let cell_start = dust_cells.len() as u32;
            for (ci, &(widx, _)) in comp_cells.iter().enumerate() {
                let d_idx = dust_cells.len() as u32;
                cell_to_dust_idx[widx] = d_idx;
                dust_cell_net[d_idx as usize] = net_id;
                let drv_start = dust_cell_drivers.len() as u32;
                let drvs = &per_cell_drivers[ci];
                dust_cell_drivers.extend_from_slice(drvs);
                dust_cells.push(DustCellRef {
                    world_idx: widx,
                    shape_code: rules.wire_shape_code_of(states[widx]),
                    const_floor: const_floor[ci],
                    drv_start,
                    drv_len: drvs.len() as u16,
                    frozen_id: NO_NODE,
                });
            }
            dust_nets.push(DustNetSync {
                cell_start,
                cell_len: cn as u32,
            });
        }

        let num_nodes = raw_nodes.len();
        // Pass 2.5: identify `D_SEAM` logic gates (any logic gate on `D_CORE`,
        // orthogonally adjacent to `D_CORE`, or reading/watching `D_CORE` or
        // `D_WIRES`). `D_SEAM` gates execute natively in vanilla `mc-tick` and
        // appear in `C` as `NodeKind::DynamicEmitter` nodes.
        let mut is_d_seam = vec![false; num_nodes];
        if has_dynamic_zones {
            let is_dyn_cell = |idx: usize| -> bool {
                is_d_core.get(idx).copied().unwrap_or(0) != 0
                    || is_d_wire.get(idx).copied().unwrap_or(0) != 0
            };
            let cell_reads_dyn = |idx: usize| -> bool {
                if is_dyn_cell(idx) {
                    return true;
                }
                if states
                    .get(idx)
                    .is_some_and(|&s| info[s.raw() as usize] & INFO_CONDUCTOR != 0)
                {
                    for &step in &faces {
                        if is_dyn_cell(idx.wrapping_add_signed(step)) {
                            return true;
                        }
                    }
                }
                false
            };
            let dir_step_p25 = |d: Dir| -> isize { faces[d as usize] };
            for (nid_usize, &(_, widx, rk)) in raw_nodes.iter().enumerate() {
                if matches!(
                    rk,
                    CompiledCellKind::Boundary { .. } | CompiledCellKind::ExternalSource { .. }
                ) {
                    continue;
                }
                if matches!(rk, CompiledCellKind::Target { .. })
                    || (has_projectiles
                        && matches!(
                            rk,
                            CompiledCellKind::Button { .. } | CompiledCellKind::Lever { .. }
                        ))
                {
                    is_d_seam[nid_usize] = true;
                    continue;
                }
                if is_d_core[widx] != 0
                    || faces.iter().any(|&s| is_d_core[widx.wrapping_add_signed(s)] != 0)
                {
                    is_d_seam[nid_usize] = true;
                    continue;
                }
                let reads = match rk {
                    CompiledCellKind::Repeater { facing, .. } => {
                        cell_reads_dyn(widx.wrapping_add_signed(dir_step_p25(facing)))
                            || perp_dirs(facing).into_iter().any(|d| {
                                is_dyn_cell(widx.wrapping_add_signed(dir_step_p25(d)))
                            })
                    }
                    CompiledCellKind::Comparator { facing, .. } => {
                        let r = widx.wrapping_add_signed(dir_step_p25(facing));
                        cell_reads_dyn(r)
                            || is_dyn_cell(r.wrapping_add_signed(dir_step_p25(facing)))
                            || perp_dirs(facing).into_iter().any(|d| {
                                is_dyn_cell(widx.wrapping_add_signed(dir_step_p25(d)))
                            })
                    }
                    CompiledCellKind::Torch { attached, .. } => {
                        cell_reads_dyn(widx.wrapping_add_signed(dir_step_p25(attached)))
                    }
                    CompiledCellKind::Lamp { .. } => faces
                        .iter()
                        .any(|&s| cell_reads_dyn(widx.wrapping_add_signed(s))),
                    CompiledCellKind::Observer { facing, .. } => {
                        is_dyn_cell(widx.wrapping_add_signed(dir_step_p25(facing)))
                    }
                    _ => false,
                };
                if reads {
                    is_d_seam[nid_usize] = true;
                }
            }
        }
        let mut work = Work::default();
        for (&(_, _, kind), &seam) in raw_nodes.iter().zip(&is_d_seam) {
            if !seam && !matches!(kind, CompiledCellKind::Boundary { .. }) {
                work.add(kind);
            }
        }
        if dust_cell_drivers.is_empty() && !work.is_enough() {
            return TryCompileOutcome::Ineligible;
        }

        // Pre-populate initial power/powered/locked for all raw nodes so we can
        // detect stale/BUDded dust nets from `InWorld` schematics right after Pass 2.
        let mut power = vec![0u8; num_nodes];
        let mut powered = vec![0u8; num_nodes];
        let mut locked = vec![0u8; num_nodes];
        for (i, &(pos, _, rk)) in raw_nodes.iter().enumerate() {
            match rk {
                CompiledCellKind::Repeater {
                    powered: on,
                    locked: lk,
                    ..
                } => {
                    powered[i] = u8::from(on);
                    power[i] = if on { 15 } else { 0 };
                    locked[i] = u8::from(lk);
                }
                CompiledCellKind::Comparator { powered: on, .. } => {
                    powered[i] = u8::from(on);
                    power[i] = comparator_out.get(&pos).copied().unwrap_or(0);
                }
                CompiledCellKind::Torch { lit, .. } => {
                    powered[i] = u8::from(lit);
                    power[i] = if lit { 15 } else { 0 };
                }
                CompiledCellKind::Lamp { lit, .. } => {
                    powered[i] = u8::from(lit);
                }
                CompiledCellKind::Target { power: tp } => {
                    powered[i] = u8::from(tp > 0);
                    power[i] = tp;
                }
                CompiledCellKind::Lever { powered: on, .. }
                | CompiledCellKind::Button { powered: on, .. }
                | CompiledCellKind::Observer { powered: on, .. }
                | CompiledCellKind::ExternalSource { powered: on, .. } => {
                    powered[i] = u8::from(on);
                    power[i] = if on { 15 } else { 0 };
                }
                _ => {}
            }
        }

        // Detect individual stale/BUDded dust cells (where saved world power differs
        // from computed equilibrium power). Empty for all settled/Placement circuits.
        let num_nets = dust_nets.len();
        let mut frozen_cells: Vec<FrozenCellInfo> = Vec::new();
        let mut frozen_didx: Vec<u32> = Vec::new();
        for (didx_usize, dc) in dust_cells.iter_mut().enumerate() {
            let mut best = dc.const_floor;
            if best < 15 {
                let ds = dc.drv_start as usize;
                let de = ds + dc.drv_len as usize;
                for edge in &dust_cell_drivers[ds..de] {
                    let p = power[edge.src as usize].saturating_sub(edge.loss);
                    if p > best {
                        best = p;
                        if best == 15 {
                            break;
                        }
                    }
                }
            }
            let world_p = ((info[states[dc.world_idx].raw() as usize] >> SHIFT_LEVEL) & 15) as u8;
            if world_p != best {
                let fid = frozen_cells.len() as u32;
                let pid = (num_nodes + frozen_cells.len()) as u32;
                dc.frozen_id = fid;
                frozen_didx.push(didx_usize as u32);
                frozen_cells.push(FrozenCellInfo {
                    net_id: dust_cell_net[didx_usize],
                    proxy_nid: pid,
                    frozen: true,
                    chain_cells: Vec::new(),
                    stray_nodes: Vec::new(),
                });
            }
        }

        if !frozen_cells.is_empty() && !world.fast_wire() {
            return TryCompileOutcome::RetryLater;
        }

        // Helper: add a dust cell's drivers into a port accumulator `(floor, map<src, min_loss>)`.
        let add_wire_cell = |widx: usize,
                             floor: &mut u8,
                             acc: &mut Vec<InEdge>| {
            let didx = cell_to_dust_idx[widx];
            if didx == NO_NODE {
                return;
            }
            let dc = &dust_cells[didx as usize];
            if dc.frozen_id != NO_NODE {
                let proxy_nid = frozen_cells[dc.frozen_id as usize].proxy_nid;
                if let Some(existing) = acc.iter_mut().find(|e| e.src == proxy_nid) {
                    existing.loss = 0;
                } else {
                    acc.push(InEdge { src: proxy_nid, loss: 0 });
                }
                return;
            }
            *floor = (*floor).max(dc.const_floor);
            let start = dc.drv_start as usize;
            let end = start + dc.drv_len as usize;
            for &edge in &dust_cell_drivers[start..end] {
                if let Some(existing) = acc.iter_mut().find(|e| e.src == edge.src) {
                    existing.loss = existing.loss.min(edge.loss);
                } else {
                    acc.push(edge);
                }
            }
        };

        let add_direct_node = |nid: u32, acc: &mut Vec<InEdge>| {
            if let Some(existing) = acc.iter_mut().find(|e| e.src == nid) {
                existing.loss = 0;
            } else {
                acc.push(InEdge { src: nid, loss: 0 });
            }
        };

        // Helper: resolve vanilla `signal_strength(world, p, toward)` (or `is_powered`).
        let trace_signal = |p_pos: Pos,
                            p_idx: usize,
                            toward: Dir,
                            floor: &mut u8,
                            acc: &mut Vec<InEdge>| {
            let ps = states[p_idx];
            if ps == StateId::AIR {
                return;
            }
            let pinfo = info[ps.raw() as usize];
            if pinfo & INFO_WIRE != 0 {
                let connects = match toward {
                    Dir::Down => true,
                    Dir::Up => false,
                    side => crate::wire::connects_toward_fast(
                        &rules,
                        world,
                        p_pos,
                        pinfo & INFO_WIRE_CONNECTED != 0,
                        side,
                    ),
                };
                if connects {
                    add_wire_cell(p_idx, floor, acc);
                }
                return;
            }
            let pnid = cell_to_node[p_idx];
            if pnid != NO_NODE {
                if node_emits_weak(raw_nodes[pnid as usize].2, toward) {
                    add_direct_node(pnid, acc);
                }
            } else if pinfo & INFO_REDSTONE_BLOCK != 0 {
                *floor = 15;
                return;
            }
            if pinfo & INFO_CONDUCTOR != 0 {
                for (fi, &step) in faces.iter().enumerate() {
                    let dir = ALL_DIRS[fi];
                    let nidx = p_idx.wrapping_add_signed(step);
                    let ns = states[nidx];
                    if ns == StateId::AIR {
                        continue;
                    }
                    let ninfo = info[ns.raw() as usize];
                    let ntoward = dir.opposite();
                    if ninfo & INFO_WIRE != 0 {
                        let connects = match ntoward {
                            Dir::Down => true,
                            Dir::Up => false,
                            side => crate::wire::connects_toward_fast(
                                &rules,
                                world,
                                p_pos.offset(dir),
                                ninfo & INFO_WIRE_CONNECTED != 0,
                                side,
                            ),
                        };
                        if connects {
                            add_wire_cell(nidx, floor, acc);
                        }
                    } else {
                        let nnid = cell_to_node[nidx];
                        if nnid != NO_NODE
                            && node_emits_strong(raw_nodes[nnid as usize].2, ntoward)
                        {
                            add_direct_node(nnid, acc);
                        }
                    }
                }
            }
        };

        // Pass 3: build Node array, in_edges, and collect fanout pairs.
        let mut in_edges: Vec<InEdge> = Vec::new();
        let mut out_lists: Vec<Vec<OutEdge>> = vec![Vec::new(); num_nodes + frozen_cells.len()];
        let mut nodes: Vec<Node> = Vec::with_capacity(num_nodes);
        let mut main_acc: Vec<InEdge> = Vec::new();
        let mut side_acc: Vec<InEdge> = Vec::new();
        let mut dust_obs_watches: Vec<DustObserverWatch> = Vec::new();
        let mut dust_obs_watch_map: HashMap<u32, u32, PosBuildHasher> =
            HashMap::with_hasher(PosBuildHasher);
        // The watch on a dust cell that is not frozen, made on first use.
        let mut watch_dust =
            |didx: u32, watches: &mut Vec<DustObserverWatch>, out_lists: &mut [Vec<OutEdge>]| {
                *dust_obs_watch_map.entry(didx).or_insert_with(|| {
                    let id = watches.len() as u32;
                    let dc = &dust_cells[didx as usize];
                    let start = dc.drv_start as usize;
                    for edge in &dust_cell_drivers[start..start + dc.drv_len as usize] {
                        out_lists[edge.src as usize].push(OutEdge {
                            dst: id,
                            kind: OutKind::WatchDustObserver,
                        });
                    }
                    let level = info[states[dc.world_idx].raw() as usize] >> SHIFT_LEVEL;
                    watches.push(DustObserverWatch {
                        didx,
                        last_power: (level & 15) as u8,
                        observers: Vec::new(),
                        bent: Vec::new(),
                    });
                    id
                })
            };

        let dir_step = |d: Dir| -> isize { faces[d as usize] };

        for (nid_usize, &(pos, widx, raw_kind)) in raw_nodes.iter().enumerate() {
            let nid = nid_usize as u32;
            main_acc.clear();
            side_acc.clear();
            let mut main_floor = 0u8;
            let mut side_floor = 0u8;

            let node_kind = if is_d_seam[nid_usize] {
                // Dynamic seam gate: executes in vanilla `mc-tick`, receives
                // `Boundary`/`BoundaryLock`/`ShapeWatch` wakeups from `C`, and
                // emits live `power` and shape changes into `C`.
                let mut obs_facing = None;
                match raw_kind {
                    CompiledCellKind::Repeater { facing, .. } => {
                        let in_idx = widx.wrapping_add_signed(dir_step(facing));
                        trace_signal(
                            pos.offset(facing),
                            in_idx,
                            facing.opposite(),
                            &mut main_floor,
                            &mut main_acc,
                        );
                        for sdir in perp_dirs(facing) {
                            let sidx = widx.wrapping_add_signed(dir_step(sdir));
                            let snid = cell_to_node[sidx];
                            if snid != NO_NODE && !is_d_seam[snid as usize] {
                                let is_locking_diode = match raw_nodes[snid as usize].2 {
                                    CompiledCellKind::Repeater { facing: sf, .. }
                                    | CompiledCellKind::Comparator { facing: sf, .. } => {
                                        sf == sdir
                                    }
                                    _ => false,
                                };
                                if is_locking_diode {
                                    add_direct_node(snid, &mut side_acc);
                                }
                            }
                        }
                    }
                    CompiledCellKind::Comparator { facing, .. } => {
                        let rear_pos = pos.offset(facing);
                        let rear_idx = widx.wrapping_add_signed(dir_step(facing));
                        let mut dummy_floor = 0u8;
                        trace_signal(
                            rear_pos,
                            rear_idx,
                            facing.opposite(),
                            &mut dummy_floor,
                            &mut main_acc,
                        );
                        for sdir in perp_dirs(facing) {
                            let sidx = widx.wrapping_add_signed(dir_step(sdir));
                            let ps = states[sidx];
                            if ps != StateId::AIR {
                                let pinfo = info[ps.raw() as usize];
                                let pnid = cell_to_node[sidx];
                                if pnid != NO_NODE {
                                    let rk = raw_nodes[pnid as usize].2;
                                    if matches!(rk, CompiledCellKind::ExternalSource { .. })
                                        || node_emits_strong(rk, sdir.opposite())
                                    {
                                        add_direct_node(pnid, &mut main_acc);
                                    }
                                } else if pinfo & INFO_WIRE != 0 {
                                    add_wire_cell(sidx, &mut dummy_floor, &mut main_acc);
                                }
                            }
                        }
                    }
                    CompiledCellKind::Torch { attached, .. } => {
                        let sup_idx = widx.wrapping_add_signed(dir_step(attached));
                        trace_signal(
                            pos.offset(attached),
                            sup_idx,
                            attached.opposite(),
                            &mut main_floor,
                            &mut main_acc,
                        );
                    }
                    CompiledCellKind::Lamp { .. } => {
                        for dir in ALL_DIRS {
                            let nidx = widx.wrapping_add_signed(dir_step(dir));
                            trace_signal(
                                pos.offset(dir),
                                nidx,
                                dir.opposite(),
                                &mut main_floor,
                                &mut main_acc,
                            );
                        }
                    }
                    CompiledCellKind::Observer { facing, .. } => {
                        obs_facing = Some(facing);
                        let w_idx = widx.wrapping_add_signed(dir_step(facing));
                        let wnid = cell_to_node[w_idx];
                        if wnid != NO_NODE {
                            if !is_d_seam[wnid as usize]
                                && !matches!(
                                    raw_nodes[wnid as usize].2,
                                    CompiledCellKind::Boundary { .. }
                                )
                            {
                                out_lists[wnid as usize].push(OutEdge {
                                    dst: nid,
                                    kind: OutKind::ShapeWatch,
                                });
                            }
                        } else {
                            let w_didx = cell_to_dust_idx[w_idx];
                            if w_didx != NO_NODE {
                                let dc = &dust_cells[w_didx as usize];
                                if dc.frozen_id != NO_NODE {
                                    let proxy_nid =
                                        frozen_cells[dc.frozen_id as usize].proxy_nid;
                                    out_lists[proxy_nid as usize].push(OutEdge {
                                        dst: nid,
                                        kind: OutKind::ShapeWatch,
                                    });
                                } else {
                                    let wid = watch_dust(w_didx, &mut dust_obs_watches, &mut out_lists);
                                    dust_obs_watches[wid as usize].observers.push(nid);
                                }
                            }
                        }
                    }
                    _ => {}
                }
                main_acc.retain(|e| e.src != nid);
                side_acc.retain(|e| e.src != nid);
                NodeKind::DynamicEmitter {
                    observer_facing: obs_facing,
                }
            } else {
                match raw_kind {
                CompiledCellKind::Repeater {
                    facing,
                    delay,
                    unlocked,
                    locked_states,
                    ..
                } => {
                    let in_idx = widx.wrapping_add_signed(dir_step(facing));
                    trace_signal(
                        pos.offset(facing),
                        in_idx,
                        facing.opposite(),
                        &mut main_floor,
                        &mut main_acc,
                    );
                    for sdir in perp_dirs(facing) {
                        let sidx = widx.wrapping_add_signed(dir_step(sdir));
                        let snid = cell_to_node[sidx];
                        if snid != NO_NODE {
                            let is_locking_diode = match raw_nodes[snid as usize].2 {
                                CompiledCellKind::Repeater { facing: sf, .. }
                                | CompiledCellKind::Comparator { facing: sf, .. } => sf == sdir,
                                _ => false,
                            };
                            if is_locking_diode {
                                add_direct_node(snid, &mut side_acc);
                            }
                        }
                    }
                    let out_dir = facing.opposite();
                    let out_nid = cell_to_node[widx.wrapping_add_signed(dir_step(out_dir))];
                    let prioritize = out_nid != NO_NODE
                        && match raw_nodes[out_nid as usize].2 {
                            CompiledCellKind::Repeater { facing: of, .. }
                            | CompiledCellKind::Comparator { facing: of, .. } => of != out_dir,
                            _ => false,
                        };
                    NodeKind::Repeater {
                        facing,
                        delay,
                        prioritize,
                        unlocked,
                        locked_states,
                    }
                }
                CompiledCellKind::Comparator {
                    facing,
                    subtract,
                    states: pair,
                    ..
                } => {
                    let rear_pos = pos.offset(facing);
                    let rear_idx = widx.wrapping_add_signed(dir_step(facing));
                    trace_signal(
                        rear_pos,
                        rear_idx,
                        facing.opposite(),
                        &mut main_floor,
                        &mut main_acc,
                    );
                    for sdir in perp_dirs(facing) {
                        let sidx = widx.wrapping_add_signed(dir_step(sdir));
                        let ps = states[sidx];
                        if ps != StateId::AIR {
                            let pinfo = info[ps.raw() as usize];
                            let pnid = cell_to_node[sidx];
                            if pnid != NO_NODE {
                                let rk = raw_nodes[pnid as usize].2;
                                if matches!(rk, CompiledCellKind::ExternalSource { .. })
                                    || node_emits_strong(rk, sdir.opposite())
                                {
                                    add_direct_node(pnid, &mut side_acc);
                                }
                            } else if pinfo & INFO_REDSTONE_BLOCK != 0 {
                                side_floor = 15;
                            } else if pinfo & INFO_WIRE != 0 {
                                // Comparator side reads dust power regardless of connection shape.
                                add_wire_cell(sidx, &mut side_floor, &mut side_acc);
                            }
                        }
                    }
                    let analog_rear =
                        crate::components::PowerSource::analog_signal(rules.as_ref(), world, inventories, minecarts, rear_pos);
                    let analog_through = if analog_rear.is_none()
                        && (info[states[rear_idx].raw() as usize] & INFO_CONDUCTOR != 0)
                    {
                        crate::components::PowerSource::analog_signal(
                            rules.as_ref(),
                            world,
                            inventories,
                            minecarts,
                            rear_pos.offset(facing),
                        )
                    } else {
                        None
                    };
                    let out_dir = facing.opposite();
                    let out_nid = cell_to_node[widx.wrapping_add_signed(dir_step(out_dir))];
                    let prioritize = out_nid != NO_NODE
                        && match raw_nodes[out_nid as usize].2 {
                            CompiledCellKind::Repeater { facing: of, .. }
                            | CompiledCellKind::Comparator { facing: of, .. } => of != out_dir,
                            _ => false,
                        };
                    NodeKind::Comparator {
                        facing,
                        subtract,
                        prioritize,
                        analog_rear,
                        analog_through,
                        states: pair,
                    }
                }
                CompiledCellKind::Torch {
                    attached,
                    lit,
                    states: pair,
                } => {
                    powered[nid_usize] = u8::from(lit);
                    power[nid_usize] = if lit { 15 } else { 0 };
                    let sup_idx = widx.wrapping_add_signed(dir_step(attached));
                    trace_signal(
                        pos.offset(attached),
                        sup_idx,
                        attached.opposite(),
                        &mut main_floor,
                        &mut main_acc,
                    );
                    NodeKind::Torch {
                        attached,
                        states: pair,
                    }
                }
                CompiledCellKind::Lamp { lit, states: pair } => {
                    powered[nid_usize] = u8::from(lit);
                    for dir in ALL_DIRS {
                        let nidx = widx.wrapping_add_signed(dir_step(dir));
                        trace_signal(
                            pos.offset(dir),
                            nidx,
                            dir.opposite(),
                            &mut main_floor,
                            &mut main_acc,
                        );
                    }
                    NodeKind::Lamp { states: pair }
                }
                CompiledCellKind::Lever {
                    attached,
                    powered: is_on,
                    states: pair,
                } => {
                    powered[nid_usize] = u8::from(is_on);
                    power[nid_usize] = if is_on { 15 } else { 0 };
                    NodeKind::Lever {
                        attached,
                        states: pair,
                    }
                }
                CompiledCellKind::Button {
                    attached,
                    powered: is_on,
                    duration,
                    states: pair,
                } => {
                    powered[nid_usize] = u8::from(is_on);
                    power[nid_usize] = if is_on { 15 } else { 0 };
                    NodeKind::Button {
                        attached,
                        duration,
                        states: pair,
                    }
                }
                CompiledCellKind::Observer {
                    facing,
                    powered: is_on,
                    states: pair,
                } => {
                    powered[nid_usize] = u8::from(is_on);
                    power[nid_usize] = if is_on { 15 } else { 0 };
                    let w_idx = widx.wrapping_add_signed(dir_step(facing));
                    let wnid = cell_to_node[w_idx];
                    if wnid != NO_NODE {
                        if !matches!(raw_nodes[wnid as usize].2, CompiledCellKind::Boundary { .. }) {
                            out_lists[wnid as usize].push(OutEdge {
                                dst: nid,
                                kind: OutKind::ShapeWatch,
                            });
                        }
                    } else {
                        let w_didx = cell_to_dust_idx[w_idx];
                        if w_didx != NO_NODE {
                            let dc = &dust_cells[w_didx as usize];
                            if dc.frozen_id != NO_NODE {
                                let proxy_nid = frozen_cells[dc.frozen_id as usize].proxy_nid;
                                out_lists[proxy_nid as usize].push(OutEdge {
                                    dst: nid,
                                    kind: OutKind::ShapeWatch,
                                });
                            } else {
                                let wid = watch_dust(w_didx, &mut dust_obs_watches, &mut out_lists);
                                dust_obs_watches[wid as usize].observers.push(nid);
                            }
                        }
                    }
                    NodeKind::Observer {
                        facing,
                        states: pair,
                    }
                }
                CompiledCellKind::ExternalSource {
                    powered: is_on,
                    current,
                } => {
                    powered[nid_usize] = u8::from(is_on);
                    power[nid_usize] = if is_on { 15 } else { 0 };
                    for dir in UPDATE_ORDER {
                        let nidx = widx.wrapping_add_signed(dir_step(dir));
                        let nnid = cell_to_node[nidx];
                        if nnid != NO_NODE && nnid != nid {
                            out_lists[nid_usize].push(OutEdge {
                                dst: nnid,
                                kind: OutKind::Notify,
                            });
                        }
                    }
                    NodeKind::ExternalSource {
                        current,
                        ext_id: NO_NODE,
                    }
                }
                CompiledCellKind::Boundary { .. } => {
                    // Connect EVERY compiled node and compiled dust cell in `C`
                    // whose exact vanilla `Neighbor` notification pass reaches
                    // `pos` (never sending spurious updates from out-of-reach
                    // distance-3 sources, which would falsely trigger BUD/QC
                    // pistons and droppers).
                    let mut dummy_floor = 0u8;
                    for d1 in ALL_DIRS {
                        let n1_idx = widx.wrapping_add_signed(dir_step(d1));
                        if cell_to_dust_idx[n1_idx] != NO_NODE {
                            add_wire_cell(n1_idx, &mut dummy_floor, &mut main_acc);
                        } else {
                            let n1_nid = cell_to_node[n1_idx];
                            if n1_nid != NO_NODE
                                && n1_nid != nid
                                && !is_d_seam[n1_nid as usize]
                            {
                                let notifies_d1 = match raw_nodes[n1_nid as usize].2 {
                                    CompiledCellKind::Repeater { facing, .. }
                                    | CompiledCellKind::Comparator { facing, .. }
                                    | CompiledCellKind::Observer { facing, .. } => facing == d1,
                                    CompiledCellKind::Torch { .. }
                                    | CompiledCellKind::Lever { .. }
                                    | CompiledCellKind::Button { .. }
                                    | CompiledCellKind::ExternalSource { .. } => true,
                                    _ => false,
                                };
                                if notifies_d1 {
                                    add_direct_node(n1_nid, &mut main_acc);
                                }
                            }
                        }
                        for d2 in ALL_DIRS {
                            if d2 == d1.opposite() {
                                continue;
                            }
                            let Some(n2_idx) = bounds.index(pos.offset(d1).offset(d2)) else {
                                continue;
                            };
                            if cell_to_dust_idx[n2_idx] != NO_NODE {
                                add_wire_cell(n2_idx, &mut dummy_floor, &mut main_acc);
                            } else {
                                let n2_nid = cell_to_node[n2_idx];
                                if n2_nid != NO_NODE
                                    && n2_nid != nid
                                    && !is_d_seam[n2_nid as usize]
                                {
                                    let notifies_d2 = match raw_nodes[n2_nid as usize].2 {
                                        CompiledCellKind::Repeater { facing, .. }
                                        | CompiledCellKind::Comparator { facing, .. }
                                        | CompiledCellKind::Observer { facing, .. } => facing == d2,
                                        CompiledCellKind::Torch { .. } => true,
                                        CompiledCellKind::Lever { attached, .. }
                                        | CompiledCellKind::Button { attached, .. } => {
                                            attached == d2.opposite()
                                        }
                                        _ => false,
                                    };
                                    if notifies_d2 {
                                        add_direct_node(n2_nid, &mut main_acc);
                                    }
                                }
                            }
                        }
                    }
                    main_acc.retain(|e| e.src != nid);
                    for e in &mut main_acc {
                        e.loss = 0;
                    }
                    NodeKind::Boundary
                }
                _ => unreachable!(),
                }
            };

            // Prune inputs dominated by floor.
            if main_floor == 15 {
                main_acc.clear();
            } else {
                main_acc.retain(|e| 15 - e.loss > main_floor);
            }
            if side_floor == 15 {
                side_acc.clear();
            } else {
                side_acc.retain(|e| 15 - e.loss > side_floor);
            }

            let main_start = in_edges.len() as u32;
            let main_len = main_acc.len() as u16;
            in_edges.extend_from_slice(&main_acc);

            let side_start = in_edges.len() as u32;
            let side_len = side_acc.len() as u16;
            in_edges.extend_from_slice(&side_acc);

            let is_boundary = matches!(
                node_kind,
                NodeKind::Boundary | NodeKind::DynamicEmitter { .. }
            );
            let is_dyn_emitter = matches!(node_kind, NodeKind::DynamicEmitter { .. });
            let is_repeater = matches!(node_kind, NodeKind::Repeater { .. });
            for &e in &main_acc {
                let kind = if is_boundary {
                    OutKind::Boundary
                } else {
                    OutKind::Notify
                };
                out_lists[e.src as usize].push(OutEdge { dst: nid, kind });
            }
            for &e in &side_acc {
                let kind = if is_dyn_emitter {
                    OutKind::BoundaryLock
                } else if is_repeater {
                    OutKind::Lock
                } else {
                    OutKind::Notify
                };
                out_lists[e.src as usize].push(OutEdge { dst: nid, kind });
            }

            nodes.push(Node {
                pos,
                world_idx: widx,
                kind: node_kind,
                main_floor,
                side_floor,
                main_start,
                main_len,
                side_start,
                side_len,
                out_start: 0,
                out_len: 0,
                shape_len: 0,
                net_start: 0,
                net_len: 0,
            });
        }

        // Materialize WireProxy nodes for each individual stale/frozen dust cell.
        let needed_total = num_nodes + frozen_cells.len();
        node_to_nets.resize_with(needed_total, Vec::new);
        for (fid_usize, &didx) in frozen_didx.iter().enumerate() {
            let fid = fid_usize as u32;
            let proxy_nid = frozen_cells[fid_usize].proxy_nid;
            let dc = &dust_cells[didx as usize];
            let world_p = ((info[states[dc.world_idx].raw() as usize] >> SHIFT_LEVEL) & 15) as u8;
            power.push(world_p);
            powered.push(0);
            locked.push(0);
            let ds = dc.drv_start as usize;
            let de = ds + dc.drv_len as usize;
            let main_start = in_edges.len() as u32;
            let main_len = (de - ds) as u16;
            in_edges.extend_from_slice(&dust_cell_drivers[ds..de]);
            for &edge in &dust_cell_drivers[ds..de] {
                out_lists[edge.src as usize].push(OutEdge {
                    dst: proxy_nid,
                    kind: OutKind::Notify,
                });
            }
            nodes.push(Node {
                pos: bounds.position_of(dc.world_idx).unwrap_or(Pos::new(0, 0, 0)),
                world_idx: dc.world_idx,
                kind: NodeKind::WireProxy { frozen_id: fid },
                main_floor: dc.const_floor,
                side_floor: 0,
                main_start,
                main_len,
                side_start: 0,
                side_len: 0,
                out_start: 0,
                out_len: 0,
                shape_len: 0,
                net_start: 0,
                net_len: 0,
            });
        }

        // Pass 3b: add exact vanilla distance-2 stray neighbor update edges for
        // any node that can be metastable (self-feedback loop, torch that could
        // burn out, or initially out-of-sync component). Normal components are
        // idempotent under spurious updates, so this only adds edges to the tiny
        // subset that actually cares.
        let mut is_metastable = vec![false; num_nodes];
        let eval_slice = |floor: u8, start: u32, len: u16| -> u8 {
            let mut best = floor;
            if best == 15 {
                return 15;
            }
            let s = start as usize;
            let e = s + len as usize;
            for edge in &in_edges[s..e] {
                let p = power[edge.src as usize].saturating_sub(edge.loss);
                if p > best {
                    best = p;
                    if best == 15 {
                        break;
                    }
                }
            }
            best
        };
        for nid_usize in 0..num_nodes {
            let node = &nodes[nid_usize];
            if matches!(
                node.kind,
                NodeKind::Lever { .. }
                    | NodeKind::Button { .. }
                    | NodeKind::Observer { .. }
                    | NodeKind::ExternalSource { .. }
                    | NodeKind::DynamicEmitter { .. }
                    | NodeKind::Boundary
            ) {
                continue;
            }
            let nid = nid_usize as u32;
            let ms = node.main_start as usize;
            let me = ms + node.main_len as usize;
            let ss = node.side_start as usize;
            let se = ss + node.side_len as usize;
            let has_self_loop = in_edges[ms..me].iter().any(|e| e.src == nid)
                || in_edges[ss..se].iter().any(|e| e.src == nid);
            let is_torch = matches!(node.kind, NodeKind::Torch { .. });
            let is_lamp = matches!(node.kind, NodeKind::Lamp { .. });
            let initial_mismatch = match node.kind {
                NodeKind::Repeater { .. } => {
                    locked[nid_usize] == 0
                        && (eval_slice(node.main_floor, node.main_start, node.main_len) > 0)
                            != (powered[nid_usize] != 0)
                }
                NodeKind::Comparator {
                    subtract,
                    analog_rear,
                    analog_through,
                    ..
                } => {
                    let rear = if let Some(a) = analog_rear {
                        a
                    } else {
                        let r = eval_slice(node.main_floor, node.main_start, node.main_len);
                        if r < 15 {
                            analog_through.unwrap_or(r)
                        } else {
                            r
                        }
                    };
                    let side = eval_slice(node.side_floor, node.side_start, node.side_len);
                    let out = if subtract {
                        rear.saturating_sub(side)
                    } else if side > rear {
                        0
                    } else {
                        rear
                    };
                    out != power[nid_usize] || (out > 0) != (powered[nid_usize] != 0)
                }
                NodeKind::Torch { .. } => {
                    (eval_slice(node.main_floor, node.main_start, node.main_len) > 0)
                        == (powered[nid_usize] != 0)
                }
                NodeKind::Lamp { .. } => {
                    (eval_slice(node.main_floor, node.main_start, node.main_len) > 0)
                        != (powered[nid_usize] != 0)
                }
                _ => false,
            };
            if !has_self_loop && !is_torch && !initial_mismatch {
                continue;
            }
            is_metastable[nid_usize] = true;
            // Scan all positions within Manhattan distance <= 2 of `node.pos`.
            let pos = node.pos;
            for dy in -2i32..=2 {
                let rem_y = 2 - dy.abs();
                for dz in -rem_y..=rem_y {
                    let rem_z = rem_y - dz.abs();
                    for dx in -rem_z..=rem_z {
                        if dx == 0 && dy == 0 && dz == 0 {
                            continue;
                        }
                        let q = Pos::new(pos.x + dx, pos.y + dy, pos.z + dz);
                        let Some(q_idx) = bounds.index(q) else {
                            continue;
                        };
                        let didx = cell_to_dust_idx[q_idx];
                        if didx != NO_NODE {
                            let dc = &dust_cells[didx as usize];
                            let ds = dc.drv_start as usize;
                            let de = ds + dc.drv_len as usize;
                            if is_lamp && dc.frozen_id == NO_NODE {
                                // Only when its level changes: a wake too many can cost a lamp
                                // its light. See `LampDust`.
                                let wid = watch_dust(didx, &mut dust_obs_watches, &mut out_lists);
                                dust_obs_watches[wid as usize].observers.push(nid);
                                continue;
                            }
                            for edge in &dust_cell_drivers[ds..de] {
                                if edge.src != nid {
                                    out_lists[edge.src as usize].push(OutEdge {
                                        dst: nid,
                                        kind: OutKind::Notify,
                                    });
                                }
                            }
                        } else {
                            let qnid = cell_to_node[q_idx];
                            if qnid != NO_NODE
                                && qnid != nid
                                && updates_reach(raw_nodes[qnid as usize].2, q, pos)
                            {
                                out_lists[qnid as usize].push(OutEdge {
                                    dst: nid,
                                    kind: OutKind::Notify,
                                });
                            }
                        }
                    }
                }
            }
        }

        // Pass 3b': the updates that reach a lamp without changing what it reads.
        let mut lamp_dust: Vec<LampDust> = Vec::new();
        let mut seam_lamps: HashSet<Pos, PosBuildHasher> = HashSet::with_hasher(PosBuildHasher);
        for (nid_usize, node) in nodes[..num_nodes].iter().enumerate() {
            if !matches!(raw_nodes[nid_usize].2, CompiledCellKind::Lamp { .. }) {
                continue;
            }
            if is_d_seam[nid_usize] {
                seam_lamps.insert(node.pos);
            }
            let (lamp, pos) = (nid_usize as u32, node.pos);
            let mut cells = Vec::new();
            for (dx, dy, dz) in within_two() {
                let q = Pos::new(pos.x + dx, pos.y + dy, pos.z + dz);
                let Some(q_idx) = bounds.index(q) else {
                    continue;
                };
                let didx = cell_to_dust_idx[q_idx];
                if didx != NO_NODE {
                    let dc = &dust_cells[didx as usize];
                    let start = dc.drv_start as usize;
                    for edge in &dust_cell_drivers[start..start + dc.drv_len as usize] {
                        out_lists[edge.src as usize].push(OutEdge {
                            dst: lamp_dust.len() as u32,
                            kind: OutKind::LampDustWake,
                        });
                    }
                    cells.push((didx, 0));
                    continue;
                }
                let qnid = cell_to_node[q_idx];
                if qnid == NO_NODE {
                    continue;
                }
                // Between two of its own, the interpreter passes them on.
                let own = is_d_seam[qnid as usize] && is_d_seam[nid_usize];
                if !own && updates_reach(raw_nodes[qnid as usize].2, q, pos) {
                    out_lists[qnid as usize].push(OutEdge {
                        dst: lamp,
                        kind: OutKind::LampWake,
                    });
                }
            }
            if !cells.is_empty() {
                lamp_dust.push(LampDust { lamp, cells });
            }
        }

        // Pass 3c: wire ThawCell triggers for each individual frozen (stale InWorld) dust cell.
        let mut dust_watches: Vec<DustWatch> = Vec::new();
        let mut dust_watch_map: HashMap<u32, u32, PosBuildHasher> =
            HashMap::with_hasher(PosBuildHasher);
        for (fid_usize, &didx) in frozen_didx.iter().enumerate() {
            let fid = fid_usize as u32;
            let dc = &dust_cells[didx as usize];
            let ds = dc.drv_start as usize;
            let de = ds + dc.drv_len as usize;
            for edge in &dust_cell_drivers[ds..de] {
                out_lists[edge.src as usize].push(OutEdge {
                    dst: fid,
                    kind: OutKind::ThawCell,
                });
            }
            let Some(cpos) = bounds.position_of(dc.world_idx) else {
                continue;
            };
            for dy in -2i32..=2 {
                let rem_y = 2 - dy.abs();
                for dz in -rem_y..=rem_y {
                    let rem_z = rem_y - dz.abs();
                    for dx in -rem_z..=rem_z {
                        if dx == 0 && dy == 0 && dz == 0 {
                            continue;
                        }
                        let q = Pos::new(cpos.x + dx, cpos.y + dy, cpos.z + dz);
                        let Some(q_idx) = bounds.index(q) else {
                            continue;
                        };
                        let q_didx = cell_to_dust_idx[q_idx];
                        if q_didx != NO_NODE {
                            let qdc = &dust_cells[q_didx as usize];
                            if qdc.frozen_id != NO_NODE {
                                if qdc.frozen_id != fid {
                                    frozen_cells[qdc.frozen_id as usize].chain_cells.push(fid);
                                }
                            } else {
                                let wid = *dust_watch_map.entry(q_didx).or_insert_with(|| {
                                    let id = dust_watches.len() as u32;
                                    let cur_p = ((info[states[qdc.world_idx].raw() as usize]
                                        >> SHIFT_LEVEL)
                                        & 15) as u8;
                                    let qds = qdc.drv_start as usize;
                                    let qde = qds + qdc.drv_len as usize;
                                    for edge in &dust_cell_drivers[qds..qde] {
                                        out_lists[edge.src as usize].push(OutEdge {
                                            dst: id,
                                            kind: OutKind::WatchDust,
                                        });
                                    }
                                    dust_watches.push(DustWatch {
                                        didx: q_didx,
                                        last_power: cur_p,
                                        targets: Vec::new(),
                                    });
                                    id
                                });
                                dust_watches[wid as usize].targets.push(fid);
                            }
                        } else {
                            let qnid = cell_to_node[q_idx];
                            if qnid != NO_NODE {
                                if is_metastable[qnid as usize]
                                    || matches!(nodes[qnid as usize].kind, NodeKind::Lamp { .. })
                                {
                                    frozen_cells[fid_usize].stray_nodes.push(qnid);
                                }
                                if updates_reach(raw_nodes[qnid as usize].2, q, cpos) {
                                    out_lists[qnid as usize].push(OutEdge {
                                        dst: fid,
                                        kind: OutKind::ThawCell,
                                    });
                                }
                            }
                        }
                    }
                }
            }
        }
        for dw in &mut dust_watches {
            dw.targets.sort_unstable();
            dw.targets.dedup();
        }
        for dow in &mut dust_obs_watches {
            dow.observers.sort_unstable();
            dow.observers.dedup();
        }
        for finfo in &mut frozen_cells {
            finfo.chain_cells.sort_unstable();
            finfo.chain_cells.dedup();
            finfo.stray_nodes.sort_unstable();
            finfo.stray_nodes.dedup();
        }

        // Pass 3d: everything whose change gives bent dust a shape update.
        let mut bent_dust: Vec<BentDust> = Vec::new();
        let mut bent_links: Vec<BentLink> = Vec::new();
        let mut bent_by_pos: HashMap<Pos, u32, PosBuildHasher> =
            HashMap::with_hasher(PosBuildHasher);
        for (didx, dc) in dust_cells.iter().enumerate() {
            let pos = world.pos_of_flat_index(dc.world_idx);
            if let Some(wire) = BentWire::find(&rules, world, pos, dc.shape_code) {
                bent_by_pos.insert(pos, bent_dust.len() as u32);
                bent_dust.push(BentDust {
                    didx: didx as u32,
                    wire,
                    watch: NO_NODE,
                });
            }
        }
        // Bent dust that the interpreter runs still hears of the gates compiled here.
        let mut bent_seams: Vec<u32> = Vec::new();
        for (nid, &(pos, widx, _)) in raw_nodes.iter().enumerate().skip(num_logic) {
            let code = rules.wire_shape_code_of(states[widx]);
            if BentWire::find(&rules, world, pos, code).is_some() {
                bent_seams.push(nid as u32);
            }
        }
        let compiled_bent = bent_dust.len();
        for bent in 0..compiled_bent + bent_seams.len() {
            let didx_of_bent = bent_dust.get(bent).map(|bd| bd.didx);
            let widx = match didx_of_bent {
                Some(didx) => dust_cells[didx as usize].world_idx,
                None => raw_nodes[bent_seams[bent - compiled_bent] as usize].1,
            };
            let mut link = |src_idx: usize, from: Dir, toward: Option<Dir>| {
                let didx = cell_to_dust_idx[src_idx];
                let arm = toward.map(|dir| (didx, crate::wire::side_index(dir).unwrap_or(0)));
                let id = bent_links.len() as u32;
                let edge = OutEdge {
                    dst: id,
                    kind: OutKind::BentDust,
                };
                if didx == NO_NODE {
                    let nid = cell_to_node[src_idx];
                    if arm.is_some()
                        || nid == NO_NODE
                        || matches!(
                            nodes[nid as usize].kind,
                            NodeKind::Boundary | NodeKind::DynamicEmitter { .. }
                        ) && didx_of_bent.is_none()
                    {
                        return;
                    }
                    out_lists[nid as usize].push(edge);
                } else if let Some(frozen) =
                    frozen_cells.get(dust_cells[didx as usize].frozen_id as usize)
                {
                    out_lists[frozen.proxy_nid as usize].push(edge);
                } else {
                    let wid = watch_dust(didx, &mut dust_obs_watches, &mut out_lists);
                    dust_obs_watches[wid as usize].bent.push(id);
                }
                bent_links.push(BentLink {
                    bent: bent as u32,
                    from,
                    arm,
                });
            };
            link(widx.wrapping_add_signed(faces[1]), Dir::Up, None);
            for dir in crate::wire::WIRE_SIDES {
                let side = widx.wrapping_add_signed(faces[dir as usize]);
                link(side, dir, None);
                if info[states[side].raw() as usize] & INFO_WIRE == 0 {
                    for step in [faces[0], faces[1]] {
                        link(side.wrapping_add_signed(step), dir, Some(dir.opposite()));
                    }
                }
            }
            if let Some(bd) = bent_dust.get_mut(bent) {
                if dust_cells[bd.didx as usize].frozen_id == NO_NODE {
                    bd.watch = watch_dust(bd.didx, &mut dust_obs_watches, &mut out_lists);
                }
            }
        }

        // Attach wire-shape toggle tables to promoted ExternalSource nodes.
        let mut ext_wire_shapes: Vec<Vec<(u32, u8, u8)>> = Vec::new();
        let mut ext_shape_owners: HashSet<u32, PosBuildHasher> =
            HashSet::with_hasher(PosBuildHasher);
        for (ext_nid, wshapes) in pending_ext_wire_shapes {
            let mut resolved = Vec::with_capacity(wshapes.len());
            for (wi, code_off, code_on) in wshapes {
                let didx = cell_to_dust_idx[wi];
                if didx != NO_NODE {
                    resolved.push((didx, code_off, code_on));
                    ext_shape_owners.insert(didx);
                    node_to_nets[ext_nid as usize].push(dust_cell_net[didx as usize]);
                }
            }
            if !resolved.is_empty() {
                let eid = ext_wire_shapes.len() as u32;
                ext_wire_shapes.push(resolved);
                if let NodeKind::ExternalSource { ext_id, .. } =
                    &mut nodes[ext_nid as usize].kind
                {
                    *ext_id = eid;
                }
            }
        }

        let mut racing = racing_gates(&nodes, &raw_nodes, &in_edges, &out_lists, &|watch| {
            let dc = &dust_cells[dust_obs_watches[watch as usize].didx as usize];
            let start = dc.drv_start as usize;
            let drivers = &dust_cell_drivers[start..start + dc.drv_len as usize];
            (dust_obs_watches[watch as usize].observers.as_slice(), drivers)
        });
        racing.retain(|pos| !dynamic_zone_cells.contains(pos));
        if !racing.is_empty() {
            return TryCompileOutcome::Racing(racing);
        }

        // Flatten out_edges and node_nets into contiguous CSR arrays.
        let mut out_edges = Vec::new();
        let mut node_nets = Vec::new();
        for (i, node) in nodes.iter_mut().enumerate() {
            let list = &mut out_lists[i];
            list.sort_unstable_by_key(|e| (e.kind as u8, e.dst));
            list.dedup_by_key(|e| (e.dst, e.kind as u8));
            node.out_start = out_edges.len() as u32;
            let shape_start = list.partition_point(|e| (e.kind as u8) < OutKind::ShapeWatch as u8);
            node.out_len = shape_start as u32;
            node.shape_len = (list.len() - shape_start) as u16;
            out_edges.extend_from_slice(list);

            let nets = &mut node_to_nets[i];
            nets.sort_unstable();
            nets.dedup();
            node.net_start = node_nets.len() as u32;
            node.net_len = nets.len() as u16;
            node_nets.extend_from_slice(nets);
        }

        // Built lazily on first wire-adjacent `try_set_external_source` live-attach
        // so large worlds avoid 70k+ HashMap inserts during `try_compile`.
        let dust_idx_by_world: HashMap<usize, u32, PosBuildHasher> =
            HashMap::with_hasher(PosBuildHasher);
        let any_metastable = is_metastable.iter().any(|&m| m);

        // Build the compiled-owned cell bitset (all compiled logic nodes and
        // compiled dust cells; excludes Boundary and DynamicEmitter nodes).
        let mut compiled_owned_init = vec![0u64; (vol + 63) >> 6];
        for node in &nodes {
            if !matches!(
                node.kind,
                NodeKind::Boundary
                    | NodeKind::DynamicEmitter { .. }
                    | NodeKind::WireProxy { .. }
            ) {
                let idx = node.world_idx;
                compiled_owned_init[idx >> 6] |= 1u64 << (idx & 63);
            }
        }
        for dc in &dust_cells {
            let idx = dc.world_idx;
            compiled_owned_init[idx >> 6] |= 1u64 << (idx & 63);
        }

        let mut d_core_bits = Vec::new();
        if has_dynamic_zones {
            d_core_bits.resize((vol + 63) >> 6, 0u64);
            for (idx, &flag) in is_d_core.iter().enumerate() {
                if flag != 0 {
                    d_core_bits[idx >> 6] |= 1u64 << (idx & 63);
                }
            }
        }

        let total_nodes = nodes.len();
        let mut node_is_seam = vec![0u8; total_nodes];
        let mut net_is_seam = vec![0u8; num_nets];
        let mut has_any_d = has_dynamic_zones;
        if !has_any_d {
            has_any_d = nodes.iter().any(|n| {
                matches!(
                    n.kind,
                    NodeKind::Boundary | NodeKind::DynamicEmitter { .. }
                )
            });
        }
        if has_any_d {
            let mut d_read_bits = vec![0u64; (vol + 63) >> 6];
            let mut mark_radius3 = |center: Pos| {
                for dy in -3i32..=3 {
                    let rem_y = 3 - dy.abs();
                    for dz in -rem_y..=rem_y {
                        let rem_z = rem_y - dz.abs();
                        for dx in -rem_z..=rem_z {
                            if let Some(idx) = bounds.index(Pos::new(
                                center.x + dx,
                                center.y + dy,
                                center.z + dz,
                            )) {
                                d_read_bits[idx >> 6] |= 1u64 << (idx & 63);
                            }
                        }
                    }
                }
            };
            for node in &nodes {
                if matches!(
                    node.kind,
                    NodeKind::Boundary | NodeKind::DynamicEmitter { .. }
                ) {
                    mark_radius3(node.pos);
                }
            }
            if has_dynamic_zones {
                for (idx, &flag) in is_d_core.iter().enumerate() {
                    if flag != 0 {
                        if let Some(p) = bounds.position_of(idx) {
                            mark_radius3(p);
                        }
                    }
                }
            }
            let in_d_read = |idx: usize| -> bool {
                (d_read_bits[idx >> 6] & (1u64 << (idx & 63))) != 0
            };
            for (i, node) in nodes.iter().enumerate() {
                if !matches!(
                    node.kind,
                    NodeKind::Boundary
                        | NodeKind::DynamicEmitter { .. }
                        | NodeKind::WireProxy { .. }
                ) && in_d_read(node.world_idx)
                {
                    node_is_seam[i] = 1;
                }
            }
            for (ni, net) in dust_nets.iter().enumerate() {
                let s = net.cell_start as usize;
                let e = s + net.cell_len as usize;
                if dust_cells[s..e].iter().any(|dc| in_d_read(dc.world_idx)) {
                    net_is_seam[ni] = 1;
                }
            }
        }

        let mut engine = Box::new(Self {
            rules,
            nodes,
            pos_to_node,
            in_edges,
            out_edges,
            node_nets,
            dust_nets,
            dust_cells,
            dust_cell_drivers,
            power,
            powered,
            locked,
            pending: vec![0; total_nodes],
            running: vec![0; total_nodes],
            ring: Box::new(std::array::from_fn(|_| (0u64, Vec::new()))),
            ring_mask: 0,
            last_collected_tick: u64::MAX,
            overflow: BTreeMap::new(),
            next_seq: 0,
            pending_count: 0,
            due_buf: Vec::new(),
            toggles: Vec::new(),
            dirty_nodes: Vec::new(),
            dirty_node_mark: vec![0; total_nodes],
            dirty_nets: Vec::new(),
            dirty_net_mark: vec![0; num_nets],
            node_is_seam,
            net_is_seam,
            dirty_seam_nodes: Vec::new(),
            dirty_seam_node_mark: vec![0; total_nodes],
            dirty_seam_nets: Vec::new(),
            dirty_seam_net_mark: vec![0; num_nets],
            boundary_hits: Vec::new(),
            boundary_hit_mark: vec![0; total_nodes],
            compiled_owned_init,
            d_core_bits,
            frozen_cells,
            dust_watches,
            dust_obs_watches,
            dust_idx_by_world,
            dust_cell_net,
            ext_wire_shapes,
            ext_shape_owners,
            is_metastable,
            any_metastable,
            lamp_dust,
            seam_lamps,
            bent_dust,
            bent_seams,
            bent_links,
            bent_by_pos,
        });

        // Import any existing torch toggles.
        for &(p, t) in toggles {
            if let Some(&nid) = engine.pos_to_node.get(&p) {
                if !matches!(
                    engine.nodes[nid as usize].kind,
                    NodeKind::Boundary | NodeKind::DynamicEmitter { .. }
                ) {
                    engine.toggles.push((nid, t));
                }
            }
        }

        // Import existing pending ticks targeting compiled non-boundary nodes
        // in exact order; Boundary and DynamicEmitter ticks remain in `Simulation::ticks`.
        for entry in existing_pending {
            let nid = engine.pos_to_node[&entry.pos];
            if !matches!(
                engine.nodes[nid as usize].kind,
                NodeKind::Boundary | NodeKind::DynamicEmitter { .. }
            ) {
                engine.adopt(CompiledTick {
                    node: nid,
                    target: entry.target,
                    priority: entry.priority,
                    seq: entry.sequence,
                });
            }
        }

        TryCompileOutcome::Compiled(engine)
    }

    #[inline]
    pub(crate) fn take_compiled_owned(&mut self) -> Vec<u64> {
        std::mem::take(&mut self.compiled_owned_init)
    }

    #[inline]
    pub(crate) fn next_seq(&self) -> u64 {
        self.next_seq
    }

    #[inline]
    pub(crate) fn sync_seq(&mut self, seq: u64) {
        if seq > self.next_seq {
            self.next_seq = seq;
        }
    }

    #[inline]
    pub(crate) fn has_boundary_hits(&self) -> bool {
        !self.boundary_hits.is_empty()
    }

    #[inline]
    pub(crate) fn due_entry_key(&self, idx: usize) -> (TickPriority, u64) {
        let e = self.due_buf[idx];
        (e.priority, e.seq)
    }

    #[inline]
    pub(crate) fn is_d_core(&self, world: &World, pos: Pos) -> bool {
        if self.d_core_bits.is_empty() {
            return false;
        }
        world.bounds().index(pos).is_some_and(|idx| {
            self.d_core_bits
                .get(idx >> 6)
                .is_some_and(|&w| (w & (1u64 << (idx & 63))) != 0)
        })
    }

    #[inline]
    pub(crate) fn is_wire_state(&self, state: StateId) -> bool {
        (self.rules.info(state) & INFO_WIRE) != 0
    }

    #[inline]
    pub(crate) fn is_dynamic_emitter(&self, pos: Pos) -> bool {
        self.pos_to_node
            .get(&pos)
            .is_some_and(|&nid| matches!(self.nodes[nid as usize].kind, NodeKind::DynamicEmitter { .. }))
    }

    /// Whether anything compiled listens to the interpreted gate at `pos`.
    #[inline]
    pub(crate) fn listens_to(&self, pos: Pos) -> bool {
        self.pos_to_node.get(&pos).is_some_and(|&nid| {
            let node = &self.nodes[nid as usize];
            matches!(node.kind, NodeKind::DynamicEmitter { .. })
                && node.out_len + u32::from(node.shape_len) > 0
        })
    }

    /// Synchronize a `DynamicEmitter` seam gate after it mutated in vanilla `mc-tick`,
    /// propagating any emitted power or shape change across the `D -> C` seam.
    pub(crate) fn sync_dynamic_emitter(
        &mut self,
        world: &World,
        comparator_out: &crate::behaviour::ComparatorOutputs,
        pos: Pos,
        state_changed: bool,
        now: u64,
    ) -> bool {
        let Some(&nid) = self.pos_to_node.get(&pos) else {
            return false;
        };
        let i = nid as usize;
        if !matches!(self.nodes[i].kind, NodeKind::DynamicEmitter { .. }) {
            return false;
        }
        let state = world.get(pos);
        let bits = self.rules.info(state);
        let new_power = if bits & INFO_POWERED != 0 {
            if bits & INFO_COMPARATOR != 0 {
                comparator_out.get(&pos).copied().unwrap_or(0)
            } else {
                ((bits >> SHIFT_LEVEL) & 15) as u8
            }
        } else {
            0
        };
        if state_changed {
            self.notify_shape_watchers(nid, now, false);
        }
        if new_power != self.power[i] {
            self.power[i] = new_power;
            self.powered[i] = u8::from(new_power > 0);
            self.notify_fanout(nid, now, false);
        }
        true
    }

    /// Verify in O(1) that a topology-changing block write at `pos` is strictly
    /// isolated from every compiled logic node and compiled dust cell in `C`.
    pub(crate) fn check_isolated_dynamic_change(&self, world: &World, pos: Pos) -> bool {
        if world.is_compiled_owned(pos) {
            return false;
        }
        let pinfo = self.rules.power_info_slice();
        for d1 in ALL_DIRS {
            let n1 = pos.offset(d1);
            if world.is_compiled_owned(n1) {
                return false;
            }
            let ninfo = pinfo
                .get(world.get(n1).raw() as usize)
                .copied()
                .unwrap_or(0);
            if ninfo & INFO_CONDUCTOR != 0 {
                for d2 in ALL_DIRS {
                    if world.is_compiled_owned(n1.offset(d2)) {
                        return false;
                    }
                }
            }
        }
        for h in [Dir::North, Dir::East, Dir::South, Dir::West] {
            let side = pos.offset(h);
            if world.is_compiled_owned(side.offset(Dir::Up))
                || world.is_compiled_owned(side.offset(Dir::Down))
            {
                return false;
            }
        }
        true
    }

    #[inline]
    pub(crate) fn node_count(&self) -> usize {
        self.nodes.len()
    }

    #[inline]
    pub(crate) fn has_seam_dirty(&self) -> bool {
        !self.dirty_seam_nodes.is_empty() || !self.dirty_seam_nets.is_empty()
    }

    /// Whether `pos` is owned by a compiled non-boundary node (Repeater,
    /// Comparator, Torch, Lamp, Lever, Button, Observer, ExternalSource).
    #[inline]
    pub(crate) fn contains_compiled_node(&self, pos: Pos) -> bool {
        self.pos_to_node.get(&pos).is_some_and(|&nid| {
            !matches!(
                self.nodes[nid as usize].kind,
                NodeKind::Boundary
                    | NodeKind::DynamicEmitter { .. }
                    | NodeKind::WireProxy { .. }
            )
        })
    }

    /// Absorb a scheduled tick for a compiled node from `Simulation::ticks`.
    #[inline]
    pub(crate) fn absorb_compiled_tick(&mut self, entry: ScheduledTick) -> bool {
        let Some(&nid) = self.pos_to_node.get(&entry.pos) else {
            return false;
        };
        if matches!(
            self.nodes[nid as usize].kind,
            NodeKind::Boundary
                | NodeKind::DynamicEmitter { .. }
                | NodeKind::WireProxy { .. }
        ) {
            return false;
        }
        self.adopt(CompiledTick {
            node: nid,
            target: entry.target,
            priority: entry.priority,
            seq: entry.sequence,
        });
        true
    }

    /// Notify any compiled `Observer` directly watching `pos` after a
    /// non-topology boundary block (dropper, hopper, crafter, note_block,
    /// activator_rail) changed state in `world`.
    pub(crate) fn notify_external_shape_change(&mut self, pos: Pos, now: u64) {
        for dir in ALL_DIRS {
            let npos = pos.offset(dir);
            if let Some(&nid) = self.pos_to_node.get(&npos) {
                if let NodeKind::Observer { facing, .. } = self.nodes[nid as usize].kind {
                    if facing == dir.opposite() {
                        self.trigger_observer(nid, now, false);
                    }
                }
            }
        }
    }

    /// Refresh cached `analog_rear` / `analog_through` on the 0–4 compiled
    /// `Comparator`s reading container `container_pos` (directly or through one
    /// conductor) after a hopper/dropper/crafter mutated its inventory.
    pub(crate) fn refresh_analog_near(
        &mut self,
        world: &World,
        inventories: &crate::inventory::InventoryMap,
        minecarts: &[crate::minecart::MinecartState],
        container_pos: Pos,
        now: u64,
    ) {
        const HORIZONTAL: [Dir; 4] = [Dir::North, Dir::East, Dir::South, Dir::West];
        let info = self.rules.power_info_arc();
        for dir in HORIZONTAL {
            let side = container_pos.offset(dir);
            self.refresh_comparator_at(world, inventories, minecarts, side, now);
            let side_state = world.get(side);
            if info
                .get(side_state.raw() as usize)
                .is_some_and(|&b| b & INFO_CONDUCTOR != 0)
            {
                let beyond = side.offset(dir);
                self.refresh_comparator_at(world, inventories, minecarts, beyond, now);
            }
        }
    }

    /// Whether a comparator can read `pos` directly (containers, copper bulbs).
    pub(crate) fn has_analog_signal(
        &self,
        world: &World,
        inventories: &crate::inventory::InventoryMap,
        minecarts: &[crate::minecart::MinecartState],
        pos: Pos,
    ) -> bool {
        crate::components::PowerSource::analog_signal(
            self.rules.as_ref(),
            world,
            inventories,
            minecarts,
            pos,
        )
        .is_some()
    }

    fn refresh_comparator_at(
        &mut self,
        world: &World,
        inventories: &crate::inventory::InventoryMap,
        minecarts: &[crate::minecart::MinecartState],
        pos: Pos,
        now: u64,
    ) {
        let Some(&nid) = self.pos_to_node.get(&pos) else {
            return;
        };
        let i = nid as usize;
        let facing = match self.nodes[i].kind {
            NodeKind::Comparator { facing, .. } => facing,
            _ => return,
        };
        let rear_pos = pos.offset(facing);
        let new_rear = crate::components::PowerSource::analog_signal(
            self.rules.as_ref(),
            world,
            inventories,
            minecarts,
            rear_pos,
        );
        let new_through = if new_rear.is_none()
            && (self.rules.info(world.get(rear_pos)) & INFO_CONDUCTOR != 0)
        {
            crate::components::PowerSource::analog_signal(
                self.rules.as_ref(),
                world,
                inventories,
                minecarts,
                rear_pos.offset(facing),
            )
        } else {
            None
        };
        if let NodeKind::Comparator {
            ref mut analog_rear,
            ref mut analog_through,
            ..
        } = self.nodes[i].kind
        {
            *analog_rear = new_rear;
            *analog_through = new_through;
        }
        self.on_neighbor_changed(nid, now, false);
    }

    #[inline]
    pub(crate) fn is_quiescent(&self) -> bool {
        self.pending_count == 0
    }

    pub(crate) fn pending_ticks(&self) -> Vec<(u64, Pos)> {
        if self.pending_count == 0 {
            return Vec::new();
        }
        let mut map: BTreeMap<u64, Vec<Pos>> = BTreeMap::new();
        let mut mask = self.ring_mask;
        while mask != 0 {
            let slot = mask.trailing_zeros() as usize;
            mask &= mask - 1;
            let (t, ref list) = self.ring[slot];
            let entry = map.entry(t).or_default();
            for item in list {
                entry.push(self.nodes[item.node as usize].pos);
            }
        }
        for (&t, list) in &self.overflow {
            let entry = map.entry(t).or_default();
            for item in list {
                entry.push(self.nodes[item.node as usize].pos);
            }
        }
        map.into_iter()
            .flat_map(|(t, ps)| ps.into_iter().map(move |p| (t, p)))
            .collect()
    }

    #[inline]
    fn mark_node_dirty(&mut self, nid: u32) {
        let i = nid as usize;
        if self.dirty_node_mark[i] == 0 {
            self.dirty_node_mark[i] = 1;
            self.dirty_nodes.push(nid);
        }
        if self.node_is_seam[i] != 0 && self.dirty_seam_node_mark[i] == 0 {
            self.dirty_seam_node_mark[i] = 1;
            self.dirty_seam_nodes.push(nid);
        }
    }

    #[inline]
    fn mark_node_nets_dirty(&mut self, nid: u32) {
        let node = &self.nodes[nid as usize];
        let start = node.net_start as usize;
        let end = start + node.net_len as usize;
        for i in start..end {
            self.mark_net_dirty(self.node_nets[i]);
        }
    }

    #[inline]
    fn schedule_at(&mut self, nid: u32, target: u64, priority: TickPriority) {
        self.adopt(CompiledTick {
            node: nid,
            target,
            priority,
            seq: self.next_seq,
        });
    }

    /// Queue a tick with the place in line it already has. Those the interpreter
    /// keeps are numbered in the same sequence.
    #[inline]
    fn adopt(&mut self, entry: CompiledTick) {
        let CompiledTick { node, target, seq, .. } = entry;
        let i = node as usize;
        if self.pending[i] != 0 {
            return;
        }
        self.pending[i] = 1;
        self.pending_count += 1;
        self.next_seq = self.next_seq.max(seq + 1);
        let slot = (target & RING_MASK_BITS) as usize;
        let bit = 1u64 << slot;
        if self.ring_mask & bit == 0 {
            self.ring[slot].0 = target;
            self.ring[slot].1.push(entry);
            self.ring_mask |= bit;
        } else if self.ring[slot].0 == target {
            self.ring[slot].1.push(entry);
        } else {
            self.overflow.entry(target).or_default().push(entry);
        }
    }

    #[inline]
    fn schedule(&mut self, nid: u32, now: u64, delay: u64, priority: TickPriority, boundary: bool) {
        let d = if boundary {
            delay.saturating_sub(1)
        } else {
            delay
        };
        self.schedule_at(nid, now.saturating_add(d), priority);
    }

    #[inline]
    fn hold_places(&mut self) -> u64 {
        let seq = self.next_seq;
        self.next_seq += HIT_ROOM;
        seq
    }

    #[inline]
    fn eval_main(&self, nid: usize) -> u8 {
        let node = &self.nodes[nid];
        let mut best = node.main_floor;
        if best == 15 {
            return 15;
        }
        let len = node.main_len as usize;
        if len == 0 {
            return best;
        }
        let start = node.main_start as usize;
        if len == 1 {
            let edge = self.in_edges[start];
            let p = self.power[edge.src as usize].saturating_sub(edge.loss);
            return best.max(p);
        }
        let end = start + len;
        for edge in &self.in_edges[start..end] {
            let p = self.power[edge.src as usize].saturating_sub(edge.loss);
            if p > best {
                best = p;
                if best == 15 {
                    break;
                }
            }
        }
        best
    }

    #[inline]
    fn eval_side(&self, nid: usize) -> u8 {
        let node = &self.nodes[nid];
        let mut best = node.side_floor;
        if best == 15 {
            return 15;
        }
        let len = node.side_len as usize;
        if len == 0 {
            return best;
        }
        let start = node.side_start as usize;
        if len == 1 {
            let edge = self.in_edges[start];
            let p = self.power[edge.src as usize].saturating_sub(edge.loss);
            return best.max(p);
        }
        let end = start + len;
        for edge in &self.in_edges[start..end] {
            let p = self.power[edge.src as usize].saturating_sub(edge.loss);
            if p > best {
                best = p;
                if best == 15 {
                    break;
                }
            }
        }
        best
    }

    #[inline]
    fn eval_comparator(&self, nid: usize, subtract: bool, analog_rear: Option<u8>, analog_through: Option<u8>) -> u8 {
        let rear = if let Some(a) = analog_rear {
            a
        } else {
            let r = self.eval_main(nid);
            if r < 15 {
                analog_through.unwrap_or(r)
            } else {
                r
            }
        };
        let side = self.eval_side(nid);
        if subtract {
            rear.saturating_sub(side)
        } else if side > rear {
            0
        } else {
            rear
        }
    }

    #[inline]
    fn notify_fanout(&mut self, src_id: u32, now: u64, boundary: bool) {
        self.mark_node_nets_dirty(src_id);
        let node = &self.nodes[src_id as usize];
        let start = node.out_start as usize;
        let end = start + node.out_len as usize;
        for ei in start..end {
            let edge = self.out_edges[ei];
            let dst = edge.dst;
            let di = dst as usize;
            match edge.kind {
                OutKind::Boundary => {
                    self.hit_boundary(dst);
                }
                OutKind::BoundaryLock => {
                    if self.boundary_hit_mark[di] & 2 == 0 {
                        self.boundary_hit_mark[di] |= 2;
                        let seq = self.hold_places();
                        self.boundary_hits.push(BoundaryHit {
                            pos: self.nodes[di].pos,
                            from: Dir::Down,
                            kind: crate::behaviour::UpdateKind::Neighbor,
                            own_shapes: true,
                            seq,
                        });
                    }
                }
                OutKind::Lock => {
                    // Recompute repeater locked state from all side locking diodes.
                    let now_locked = u8::from(self.eval_side(di) > 0);
                    if now_locked != self.locked[di] {
                        self.locked[di] = now_locked;
                        self.mark_node_dirty(dst);
                    }
                    if now_locked == 0 {
                        self.on_neighbor_changed(dst, now, boundary);
                    }
                }
                OutKind::Notify => {
                    self.on_neighbor_changed(dst, now, boundary);
                }
                OutKind::ThawCell => {
                    if self.frozen_cells[di].frozen {
                        self.thaw_cell(dst, now, boundary);
                    }
                }
                OutKind::WatchDust => {
                    self.check_dust_watch(dst, now, boundary);
                }
                OutKind::WatchDustObserver => {
                    self.check_dust_obs_watch(dst, now, boundary);
                }
                OutKind::LampWake => {
                    if self.running[di] != 0 {
                        self.update_lamp(dst, now, boundary);
                    }
                }
                OutKind::LampDustWake => {
                    let lamp = self.lamp_dust[di].lamp;
                    if self.running[lamp as usize] != 0 && self.note_lamp_dust(di) {
                        self.update_lamp(lamp, now, boundary);
                    }
                }
                OutKind::ShapeWatch | OutKind::BentDust => {
                    // Handled explicitly via `notify_shape_watchers` on actual
                    // block-state flips in exact vanilla notification order.
                }
            }
        }
    }

    #[inline]
    fn trigger_observer(&mut self, obs_nid: u32, now: u64, boundary: bool) {
        let oi = obs_nid as usize;
        if let NodeKind::DynamicEmitter {
            observer_facing: Some(facing),
        } = self.nodes[oi].kind
        {
            if self.boundary_hit_mark[oi] & 4 == 0 {
                self.boundary_hit_mark[oi] |= 4;
                let seq = self.hold_places();
                self.boundary_hits.push(BoundaryHit {
                    pos: self.nodes[oi].pos,
                    from: facing,
                    kind: crate::behaviour::UpdateKind::Shape,
                    own_shapes: false,
                    seq,
                });
            }
            return;
        }
        if self.powered[oi] == 0 && self.pending[oi] == 0 {
            self.schedule(
                obs_nid,
                now,
                crate::observer::OBSERVER_PULSE_TICKS,
                TickPriority::Normal,
                boundary,
            );
        }
    }

    #[inline]
    fn notify_shape_watchers(&mut self, src_id: u32, now: u64, boundary: bool) {
        let node = &self.nodes[src_id as usize];
        let slen = node.shape_len as usize;
        if slen == 0 {
            return;
        }
        let start = node.out_start as usize + node.out_len as usize;
        let end = start + slen;
        for ei in start..end {
            let OutEdge { dst, kind } = self.out_edges[ei];
            if kind == OutKind::BentDust {
                self.follow_bent_link(dst, now, boundary);
            } else {
                self.trigger_observer(dst, now, boundary);
            }
        }
    }

    fn follow_bent_link(&mut self, link: u32, now: u64, boundary: bool) {
        let BentLink { bent, from, arm } = self.bent_links[link as usize];
        let passed_on = arm.is_none_or(|(didx, side)| {
            let code = self.dust_cells[didx as usize].shape_code;
            crate::vanilla::wire_sides_of_code(code)[side].connected()
        });
        if passed_on {
            self.straighten(bent, from, now, boundary);
        }
    }

    /// Give bent dust a shape update from its face `from`. If that changes it,
    /// the dust beside it and the observers facing it get one in turn.
    fn straighten(&mut self, bent: u32, from: Dir, now: u64, boundary: bool) {
        let bi = bent as usize;
        if let Some(seam) = bi.checked_sub(self.bent_dust.len()) {
            let pos = self.nodes[self.bent_seams[seam] as usize].pos;
            let seq = self.hold_places();
            self.boundary_hits.push(BoundaryHit {
                pos,
                from,
                kind: crate::behaviour::UpdateKind::Shape,
                own_shapes: false,
                seq,
            });
            return;
        }
        let mut wire = self.bent_dust[bi].wire;
        let Some(code) = wire.update(from) else {
            return;
        };
        if !self.rules.has_all_wire_powers(code) {
            return;
        }
        let BentDust { didx, watch, .. } = self.bent_dust[bi];
        self.bent_dust[bi].wire = wire;
        self.dust_cells[didx as usize].shape_code = code;
        self.mark_net_dirty(self.dust_cell_net[didx as usize]);
        if watch == NO_NODE {
            let frozen = self.dust_cells[didx as usize].frozen_id as usize;
            self.notify_shape_watchers(self.frozen_cells[frozen].proxy_nid, now, boundary);
            return;
        }
        for i in 0..self.dust_obs_watches[watch as usize].observers.len() {
            let nid = self.dust_obs_watches[watch as usize].observers[i];
            if !matches!(self.nodes[nid as usize].kind, NodeKind::Lamp { .. }) {
                self.trigger_observer(nid, now, boundary);
            }
        }
        self.follow_bent_links_of(watch, now, boundary);
    }

    fn follow_bent_links_of(&mut self, watch: u32, now: u64, boundary: bool) {
        for i in 0..self.dust_obs_watches[watch as usize].bent.len() {
            let link = self.dust_obs_watches[watch as usize].bent[i];
            self.follow_bent_link(link, now, boundary);
        }
    }

    /// A shape update the interpreter sent to compiled dust.
    pub(crate) fn update_dust_shape(&mut self, pos: Pos, from: Dir, now: u64) {
        if let Some(&bent) = self.bent_by_pos.get(&pos) {
            self.straighten(bent, from, now, false);
        }
    }

    #[inline]
    fn mark_net_dirty(&mut self, net_id: u32) {
        let ni = net_id as usize;
        if self.dirty_net_mark[ni] == 0 {
            self.dirty_net_mark[ni] = 1;
            self.dirty_nets.push(net_id);
        }
        if self.net_is_seam[ni] != 0 && self.dirty_seam_net_mark[ni] == 0 {
            self.dirty_seam_net_mark[ni] = 1;
            self.dirty_seam_nets.push(net_id);
        }
    }

    #[inline]
    fn notify_boundary_watchers(&mut self, src_id: u32) {
        let node = &self.nodes[src_id as usize];
        let start = node.out_start as usize;
        let end = start + node.out_len as usize;
        for ei in start..end {
            let edge = self.out_edges[ei];
            if edge.kind == OutKind::Boundary {
                self.hit_boundary(edge.dst);
            }
        }
    }

    /// Tell the interpreter that something it runs has had an update.
    #[inline]
    fn hit_boundary(&mut self, nid: u32) {
        let i = nid as usize;
        if self.boundary_hit_mark[i] & 1 == 0 {
            self.boundary_hit_mark[i] |= 1;
            let seq = self.hold_places();
            self.boundary_hits.push(BoundaryHit {
                pos: self.nodes[i].pos,
                from: Dir::Down,
                kind: crate::behaviour::UpdateKind::Neighbor,
                own_shapes: false,
                seq,
            });
        }
    }

    fn dust_level(&self, didx: u32) -> u8 {
        let dc = &self.dust_cells[didx as usize];
        let start = dc.drv_start as usize;
        self.dust_cell_drivers[start..start + dc.drv_len as usize]
            .iter()
            .map(|edge| self.power[edge.src as usize].saturating_sub(edge.loss))
            .fold(dc.const_floor, u8::max)
    }

    /// Read the dust around a lamp again. Whether any of it changed.
    fn note_lamp_dust(&mut self, index: usize) -> bool {
        let mut cells = std::mem::take(&mut self.lamp_dust[index].cells);
        let mut changed = false;
        for (didx, level) in &mut cells {
            let now = self.dust_level(*didx);
            changed |= now != *level;
            *level = now;
        }
        self.lamp_dust[index].cells = cells;
        changed
    }

    fn update_lamp(&mut self, lamp: u32, now: u64, boundary: bool) {
        if matches!(self.nodes[lamp as usize].kind, NodeKind::DynamicEmitter { .. }) {
            self.hit_boundary(lamp);
        } else {
            self.on_neighbor_changed(lamp, now, boundary);
        }
    }

    /// The interpreter's lamps among what it runs this tick: until their turn they hear every
    /// update, as [`LampDust`] explains.
    pub(crate) fn expect_lamps(&mut self, due: &[ScheduledTick]) {
        if self.seam_lamps.is_empty() {
            return;
        }
        for entry in due {
            if self.seam_lamps.contains(&entry.pos) {
                self.running[self.pos_to_node[&entry.pos] as usize] = 1;
            }
        }
        for index in 0..self.lamp_dust.len() {
            let lamp = self.lamp_dust[index].lamp as usize;
            if self.running[lamp] != 0 && self.seam_lamps.contains(&self.nodes[lamp].pos) {
                self.note_lamp_dust(index);
            }
        }
    }

    /// The interpreter is about to run what is due at `pos`.
    #[inline]
    pub(crate) fn interpreted_turn(&mut self, pos: Pos) {
        if self.seam_lamps.contains(&pos) {
            self.running[self.pos_to_node[&pos] as usize] = 0;
        }
    }

    /// An update the interpreter sent to a compiled block.
    pub(crate) fn wake_lamp(&mut self, pos: Pos, now: u64) {
        let Some(&nid) = self.pos_to_node.get(&pos) else {
            return;
        };
        if self.running[nid as usize] != 0
            && matches!(self.nodes[nid as usize].kind, NodeKind::Lamp { .. })
        {
            self.on_neighbor_changed(nid, now, false);
        }
    }

    fn check_dust_obs_watch(&mut self, wid: u32, now: u64, boundary: bool) {
        let wi = wid as usize;
        let didx = self.dust_obs_watches[wi].didx as usize;
        let dc = &self.dust_cells[didx];
        let mut best = dc.const_floor;
        if best < 15 {
            let ds = dc.drv_start as usize;
            let de = ds + dc.drv_len as usize;
            for edge in &self.dust_cell_drivers[ds..de] {
                let p = self.power[edge.src as usize].saturating_sub(edge.loss);
                if p > best {
                    best = p;
                    if best == 15 {
                        break;
                    }
                }
            }
        }
        if best == self.dust_obs_watches[wi].last_power {
            return;
        }
        self.dust_obs_watches[wi].last_power = best;
        let obs_len = self.dust_obs_watches[wi].observers.len();
        for oi in 0..obs_len {
            let nid = self.dust_obs_watches[wi].observers[oi];
            if matches!(self.nodes[nid as usize].kind, NodeKind::Lamp { .. }) {
                self.on_neighbor_changed(nid, now, boundary);
            } else {
                self.trigger_observer(nid, now, boundary);
            }
        }
        self.follow_bent_links_of(wid, now, boundary);
    }

    fn check_dust_watch(&mut self, wid: u32, now: u64, boundary: bool) {
        let wi = wid as usize;
        if self.dust_watches[wi].targets.is_empty() {
            return;
        }
        let didx = self.dust_watches[wi].didx as usize;
        let dc = &self.dust_cells[didx];
        let mut best = dc.const_floor;
        if best < 15 {
            let ds = dc.drv_start as usize;
            let de = ds + dc.drv_len as usize;
            for edge in &self.dust_cell_drivers[ds..de] {
                let p = self.power[edge.src as usize].saturating_sub(edge.loss);
                if p > best {
                    best = p;
                    if best == 15 {
                        break;
                    }
                }
            }
        }
        if best == self.dust_watches[wi].last_power {
            return;
        }
        self.dust_watches[wi].last_power = best;
        let targets = std::mem::take(&mut self.dust_watches[wi].targets);
        for fid in targets {
            if self.frozen_cells[fid as usize].frozen {
                self.thaw_cell(fid, now, boundary);
            }
        }
    }

    fn thaw_cell(&mut self, fid: u32, now: u64, boundary: bool) {
        let fi = fid as usize;
        if !self.frozen_cells[fi].frozen {
            return;
        }
        self.frozen_cells[fi].frozen = false;
        self.mark_net_dirty(self.frozen_cells[fi].net_id);
        let proxy_nid = self.frozen_cells[fi].proxy_nid;
        let pi = proxy_nid as usize;
        let new_p = self.eval_main(pi);
        if new_p != self.power[pi] {
            self.power[pi] = new_p;
            self.notify_shape_watchers(proxy_nid, now, boundary);
            self.notify_fanout(proxy_nid, now, boundary);
        }
        let stray = std::mem::take(&mut self.frozen_cells[fi].stray_nodes);
        for stray_nid in stray {
            self.on_neighbor_changed(stray_nid, now, boundary);
        }
        let chain = std::mem::take(&mut self.frozen_cells[fi].chain_cells);
        for chain_fid in chain {
            if self.frozen_cells[chain_fid as usize].frozen {
                self.thaw_cell(chain_fid, now, boundary);
            }
        }
    }

    #[inline]
    fn on_neighbor_changed(&mut self, nid: u32, now: u64, boundary: bool) {
        let i = nid as usize;
        match self.nodes[i].kind {
            NodeKind::Repeater {
                delay, prioritize, ..
            } => {
                if self.pending[i] != 0 || self.locked[i] != 0 || self.running[i] != 0 {
                    return;
                }
                let input = self.eval_main(i) > 0;
                let is_on = self.powered[i] != 0;
                if input == is_on {
                    return;
                }
                let prio = if prioritize {
                    TickPriority::ExtremelyHigh
                } else if is_on {
                    TickPriority::VeryHigh
                } else {
                    TickPriority::High
                };
                self.schedule(nid, now, u64::from(delay), prio, boundary);
            }
            NodeKind::Comparator {
                subtract,
                prioritize,
                analog_rear,
                analog_through,
                ..
            } => {
                if self.pending[i] != 0 || self.running[i] != 0 {
                    return;
                }
                let out = self.eval_comparator(i, subtract, analog_rear, analog_through);
                let stored = self.power[i];
                let should_on = out > 0;
                if out == stored && should_on == (self.powered[i] != 0) {
                    return;
                }
                let prio = if prioritize {
                    TickPriority::High
                } else {
                    TickPriority::Normal
                };
                self.schedule(nid, now, COMPARATOR_DELAY, prio, boundary);
            }
            NodeKind::Torch { .. } => {
                if self.pending[i] != 0 || self.running[i] != 0 {
                    return;
                }
                let sup_powered = self.eval_main(i) > 0;
                if (self.powered[i] != 0) == sup_powered {
                    self.schedule(nid, now, TORCH_DELAY, TickPriority::Normal, boundary);
                }
            }
            NodeKind::Lamp { .. } => {
                let sig = self.eval_main(i) > 0;
                let lit = self.powered[i] != 0;
                if sig && !lit {
                    self.powered[i] = 1;
                    self.mark_node_dirty(nid);
                    self.notify_shape_watchers(nid, now, boundary);
                    self.notify_boundary_watchers(nid);
                } else if !sig && lit {
                    self.schedule(nid, now, LAMP_OFF_DELAY, TickPriority::Normal, boundary);
                }
            }
            NodeKind::WireProxy { frozen_id } => {
                if self.frozen_cells[frozen_id as usize].frozen {
                    self.thaw_cell(frozen_id, now, boundary);
                }
                let new_p = self.eval_main(i);
                if new_p != self.power[i] {
                    self.power[i] = new_p;
                    self.notify_shape_watchers(nid, now, boundary);
                    self.notify_fanout(nid, now, boundary);
                }
            }
            NodeKind::Lever { .. }
            | NodeKind::Button { .. }
            | NodeKind::Observer { .. }
            | NodeKind::ExternalSource { .. }
            | NodeKind::DynamicEmitter { .. }
            | NodeKind::Boundary => {}
        }
    }

    /// Handle a right-click (`use_block`) on a lever or button directly in the
    /// compiled graph. Returns `true` if handled, `false` if `pos` is not a
    /// compiled lever/button (caller should flush and run normal `use_block`).
    pub(crate) fn try_use_block(&mut self, pos: Pos, now: u64) -> bool {
        let Some(&nid) = self.pos_to_node.get(&pos) else {
            return false;
        };
        let i = nid as usize;
        match self.nodes[i].kind {
            NodeKind::Lever { .. } => {
                let next = u8::from(self.powered[i] == 0);
                self.powered[i] = next;
                self.power[i] = if next != 0 { 15 } else { 0 };
                self.mark_node_dirty(nid);
                self.notify_fanout(nid, now, true);
                self.notify_shape_watchers(nid, now, true);
                self.boundary_hits.is_empty()
            }
            NodeKind::Button { duration, .. } => {
                if self.powered[i] != 0 {
                    return true;
                }
                self.powered[i] = 1;
                self.power[i] = 15;
                self.mark_node_dirty(nid);
                self.notify_fanout(nid, now, true);
                self.notify_shape_watchers(nid, now, true);
                self.schedule(nid, now, u64::from(duration), TickPriority::Normal, true);
                self.boundary_hits.is_empty()
            }
            _ => false,
        }
    }

    /// Whether `state` is a `minecraft:redstone_block`.
    #[inline]
    pub(crate) fn is_redstone_block(&self, state: StateId) -> bool {
        self.rules
            .power_info_arc()
            .get(state.raw() as usize)
            .is_some_and(|&b| b & INFO_REDSTONE_BLOCK != 0)
    }

    /// Whether a `place_block` transition swaps a `minecraft:redstone_block`
    /// with a non-redstone-block state.
    #[inline]
    pub(crate) fn is_redstone_block_toggle(&self, previous: StateId, next: StateId) -> bool {
        previous != next && self.is_redstone_block(previous) != self.is_redstone_block(next)
    }

    /// Handle an external `place_block(pos, new_state)` toggling between
    /// `minecraft:redstone_block` and an inert full sturdy block directly inside
    /// the compiled graph (either updating an existing `ExternalSource` node or
    /// live-attaching a new one, including wire-adjacent pins, without
    /// recompiling the world).
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn try_set_external_source(
        &mut self,
        world: &World,
        behaviours: &BehaviourTable,
        inventories: &crate::inventory::InventoryMap,
        minecarts: &[crate::minecart::MinecartState],
        pos: Pos,
        previous: StateId,
        new_state: StateId,
        now: u64,
    ) -> bool {
        if previous == new_state {
            return true;
        }
        let info = self.rules.power_info_arc();
        let Some(&old_info) = info.get(previous.raw() as usize) else {
            return false;
        };
        let Some(&new_info) = info.get(new_state.raw() as usize) else {
            return false;
        };
        let old_rb = (old_info & INFO_REDSTONE_BLOCK) != 0;
        let new_rb = (new_info & INFO_REDSTONE_BLOCK) != 0;
        if old_rb == new_rb {
            return false;
        }
        if behaviours.flags_of(previous) & FLAG_INERT == 0
            || behaviours.flags_of(new_state) & FLAG_INERT == 0
        {
            return false;
        }
        if (old_info | new_info) & INFO_WIRE != 0 {
            return false;
        }
        let inert_info = if old_rb { new_info } else { old_info };
        if inert_info & (INFO_POWERED | INFO_SIGNAL_SOURCE | INFO_COMPARATOR) != 0 {
            return false;
        }
        if (old_info & (INFO_FULL_CUBE | INFO_STURDY_UP))
            != (new_info & (INFO_FULL_CUBE | INFO_STURDY_UP))
        {
            return false;
        }

        // Fast path: already an ExternalSource node in the compiled graph.
        if let Some(&nid) = self.pos_to_node.get(&pos) {
            let i = nid as usize;
            let ext_id = match &mut self.nodes[i].kind {
                NodeKind::ExternalSource { current, ext_id } => {
                    *current = new_state;
                    *ext_id
                }
                _ => return false,
            };
            if ext_id != NO_NODE {
                for &(didx, code_off, code_on) in &self.ext_wire_shapes[ext_id as usize] {
                    self.dust_cells[didx as usize].shape_code =
                        if new_rb { code_on } else { code_off };
                }
            }
            self.powered[i] = u8::from(new_rb);
            self.power[i] = if new_rb { 15 } else { 0 };
            self.mark_node_dirty(nid);
            self.notify_fanout(nid, now, true);
            self.notify_shape_watchers(nid, now, true);
            return true;
        }

        // If `pos` was already a redstone_block at compile time, its constant
        // signal 15 may have been baked into `const_floor`/`main_floor`; bail
        // once so the caller promotes `pos` into `compiled_dynamic_sources`.
        if old_rb {
            return false;
        }

        // Dust the new node powers would have to pass its changes on to these.
        if !self.bent_dust.is_empty() {
            return false;
        }

        // Live-attach path: `pos` was an inert full block (zero contribution to
        // floors) becoming a redstone_block. Validate all 6 face neighbors in
        // exact vanilla `UPDATE_ORDER`.
        let bounds = world.bounds();
        let Some(widx) = bounds.index(pos) else {
            return false;
        };
        if world.local_reader(pos).is_none() {
            return false;
        }
        let (sx, _sy, sz) = bounds.size();
        let row = sx as isize;
        let layer = (sx as usize * sz as usize) as isize;
        let faces = [-layer, layer, -row, row, -1, 1];
        let dust_offsets: [isize; 12] =
            std::array::from_fn(|i| faces[2 + i % 4] + [0, layer, -layer][i / 4]);
        let states = world.raw_states();

        // Populate lazy `dust_idx_by_world` on first wire-adjacent live-attach.
        if self.dust_idx_by_world.is_empty() && !self.dust_cells.is_empty() {
            self.dust_idx_by_world.reserve(self.dust_cells.len());
            for (di, dc) in self.dust_cells.iter().enumerate() {
                self.dust_idx_by_world.insert(dc.world_idx, di as u32);
            }
        }

        // Direct node edges: `(dst_nid, slot)` where slot: 0=NotifyOnly, 1=Main, 2=Side.
        let mut attached_edges: [(u32, u8); 6] = [(0, 0); 6];
        let mut attached_len = 0usize;
        // Adjacent horizontal wires: `(wire_widx, didx, code_off, code_on)`.
        let mut wire_seeds: [(usize, u32, u8, u8); 4] = [(0, 0, 0, 0); 4];
        let mut wire_seed_len = 0usize;
        let mut any_wire_off_connected = false;
        let mut non_inert_neighbors = 0usize;

        for dir in UPDATE_ORDER {
            let npos = pos.offset(dir);
            let Some(nidx) = bounds.index(npos) else {
                return false;
            };
            let nstate = states[nidx];
            let Some(&ninfo) = info.get(nstate.raw() as usize) else {
                return false;
            };
            if ninfo & INFO_WIRE != 0 {
                if matches!(dir, Dir::Up | Dir::Down) {
                    return false;
                }
                let Some(&w_didx) = self.dust_idx_by_world.get(&nidx) else {
                    return false;
                };
                if self.dust_cells[w_didx as usize].frozen_id != NO_NODE
                    || self.ext_shape_owners.contains(&w_didx)
                {
                    return false;
                }
                // Reject if any Boundary/WireProxy sits adjacent to this wire.
                for wdir in ALL_DIRS {
                    if let Some(&wnid) = self.pos_to_node.get(&npos.offset(wdir)) {
                        if matches!(
                            self.nodes[wnid as usize].kind,
                            NodeKind::Boundary
                                | NodeKind::DynamicEmitter { .. }
                                | NodeKind::WireProxy { .. }
                                | NodeKind::Observer { .. }
                        ) {
                            return false;
                        }
                    }
                }
                let Some((code_off, code_on, off_conn)) = crate::wire::preview_wire_shape_toggle(
                    self.rules.as_ref(),
                    world,
                    npos,
                    dir.opposite(),
                    previous,
                    new_state,
                    false,
                ) else {
                    return false;
                };
                if off_conn {
                    any_wire_off_connected = true;
                }
                non_inert_neighbors += 1;
                wire_seeds[wire_seed_len] = (nidx, w_didx, code_off, code_on);
                wire_seed_len += 1;
                continue;
            }
            if let Some(&dst) = self.pos_to_node.get(&npos) {
                non_inert_neighbors += 1;
                let slot = match self.nodes[dst as usize].kind {
                    NodeKind::Repeater { facing, .. } => {
                        if facing.opposite() == dir.opposite() {
                            return false;
                        }
                        if facing == dir.opposite() { 1 } else { 0 }
                    }
                    NodeKind::Comparator {
                        facing,
                        analog_through,
                        ..
                    } => {
                        if facing.opposite() == dir.opposite() {
                            return false;
                        }
                        if facing == dir.opposite() {
                            if analog_through.is_some()
                                || crate::components::PowerSource::analog_signal(
                                    self.rules.as_ref(),
                                    world,
                                    inventories,
                                    minecarts,
                                    pos.offset(facing),
                                )
                                .is_some()
                            {
                                return false;
                            }
                            1
                        } else if perp_dirs(facing).contains(&dir.opposite()) {
                            2
                        } else {
                            0
                        }
                    }
                    NodeKind::Torch { attached, .. } => {
                        if dir == Dir::Down {
                            return false;
                        }
                        if attached == dir.opposite() { 1 } else { 0 }
                    }
                    NodeKind::Lamp { .. } => 1,
                    NodeKind::Lever { attached, .. } | NodeKind::Button { attached, .. } => {
                        if attached == dir.opposite() {
                            return false;
                        }
                        continue;
                    }
                    NodeKind::ExternalSource { .. } => continue,
                    NodeKind::WireProxy { .. }
                    | NodeKind::DynamicEmitter { .. }
                    | NodeKind::Boundary
                    | NodeKind::Observer { .. } => return false,
                };
                attached_edges[attached_len] = (dst, slot);
                attached_len += 1;
            } else if behaviours.flags_of(nstate) & FLAG_INERT == 0
                || (ninfo & INFO_REDSTONE_BLOCK == 0
                    && ninfo & (INFO_POWERED | INFO_SIGNAL_SOURCE | INFO_COMPARATOR) != 0)
            {
                return false;
            }
        }

        if any_wire_off_connected && non_inert_neighbors > 1 {
            return false;
        }

        // If adjacent wires are present, run bounded BFS (depth <= 14) over the
        // dust network(s) and discover all downstream node inputs & nets BEFORE
        // mutating `self`.
        let mut reached_dust: Vec<(u32, u8)> = Vec::new();
        let mut touched_nets: Vec<u32> = Vec::new();
        // Downstream node inputs from wires: `(dst_nid, slot, min_loss)`
        // slot: 0=NotifyOnly, 1=Main, 2=Side
        let mut wire_node_edges: Vec<(u32, u8, u8)> = Vec::new();

        if wire_seed_len > 0 {
            let mut dist_map: HashMap<usize, u8, PosBuildHasher> =
                HashMap::with_hasher(PosBuildHasher);
            let mut q: VecDeque<(usize, u8)> = VecDeque::new();
            for &(w_widx, _, _, _) in &wire_seeds[..wire_seed_len] {
                if dist_map.insert(w_widx, 0).is_none() {
                    q.push_back((w_widx, 0));
                }
            }
            while let Some((u_widx, d)) = q.pop_front() {
                let Some(&u_didx) = self.dust_idx_by_world.get(&u_widx) else {
                    return false;
                };
                if self.dust_cells[u_didx as usize].frozen_id != NO_NODE {
                    return false;
                }
                reached_dust.push((u_didx, d));
                let nid_net = self.dust_cell_net[u_didx as usize];
                if !touched_nets.contains(&nid_net) {
                    touched_nets.push(nid_net);
                }
                if d >= 14 {
                    continue;
                }
                for k in 0..12 {
                    let v_widx = u_widx.wrapping_add_signed(dust_offsets[k]);
                    if info[states[v_widx].raw() as usize] & INFO_WIRE == 0 {
                        continue;
                    }
                    if !world.in_sim_bounds(world.pos_of_flat_index(v_widx)) {
                        continue;
                    }
                    if dist_map.contains_key(&v_widx) {
                        continue;
                    }
                    let rev_k = match k {
                        0 => 1, 1 => 0, 2 => 3, 3 => 2,
                        4 => 9, 5 => 8, 6 => 11, 7 => 10,
                        8 => 5, 9 => 4, 10 => 7, 11 => 6,
                        _ => unreachable!(),
                    };
                    let in_v = dust_in_mask(states, &info, &faces, &dust_offsets, v_widx);
                    if (in_v & (1 << rev_k)) != 0 {
                        dist_map.insert(v_widx, d + 1);
                        q.push_back((v_widx, d + 1));
                    }
                }
            }

            let mut record_wire_edge = |dst: u32, slot: u8, loss: u8| {
                if let Some(e) = wire_node_edges
                    .iter_mut()
                    .find(|e| e.0 == dst && e.1 == slot)
                {
                    e.2 = e.2.min(loss);
                } else {
                    wire_node_edges.push((dst, slot, loss));
                }
            };

            let wire_connects = |wpos: Pos, wstate: StateId, toward: Dir| -> bool {
                match toward {
                    Dir::Down => true,
                    Dir::Up => false,
                    side => crate::wire::connects_toward_fast(
                        self.rules.as_ref(),
                        world,
                        wpos,
                        info[wstate.raw() as usize] & INFO_WIRE_CONNECTED != 0,
                        side,
                    ),
                }
            };

            for &(didx, loss) in &reached_dust {
                let d_widx = self.dust_cells[didx as usize].world_idx;
                let Some(dpos) = bounds.position_of(d_widx) else {
                    return false;
                };
                let dstate = states[d_widx];
                for (fi, &step) in faces.iter().enumerate() {
                    let dir = ALL_DIRS[fi];
                    let npos = dpos.offset(dir);
                    if npos == pos {
                        continue;
                    }
                    let nidx = d_widx.wrapping_add_signed(step);
                    let connects = wire_connects(dpos, dstate, dir);
                    if let Some(&dst) = self.pos_to_node.get(&npos) {
                        match self.nodes[dst as usize].kind {
                            NodeKind::Repeater { facing, .. } => {
                                if facing == dir.opposite() && connects {
                                    record_wire_edge(dst, 1, loss);
                                }
                            }
                            NodeKind::Comparator { facing, .. } => {
                                if facing == dir.opposite() && connects {
                                    record_wire_edge(dst, 1, loss);
                                } else if perp_dirs(facing).contains(&dir.opposite()) {
                                    record_wire_edge(dst, 2, loss);
                                }
                            }
                            NodeKind::Torch { attached, .. } => {
                                if attached == dir.opposite() && connects {
                                    record_wire_edge(dst, 1, loss);
                                }
                            }
                            NodeKind::Lamp { .. } => {
                                if connects {
                                    record_wire_edge(dst, 1, loss);
                                }
                            }
                            NodeKind::Boundary
                            | NodeKind::DynamicEmitter { .. }
                            | NodeKind::WireProxy { .. }
                            | NodeKind::Observer { .. } => return false,
                            NodeKind::Lever { .. }
                            | NodeKind::Button { .. }
                            | NodeKind::ExternalSource { .. } => {}
                        }
                    }
                    // Strong-powering through a conductor neighbor `npos`.
                    if connects && (info[states[nidx].raw() as usize] & INFO_CONDUCTOR != 0) {
                        for dir2 in ALL_DIRS {
                            let cpos = npos.offset(dir2);
                            if cpos == dpos || cpos == pos {
                                continue;
                            }
                            if let Some(&dst) = self.pos_to_node.get(&cpos) {
                                match self.nodes[dst as usize].kind {
                                    NodeKind::Repeater { facing, .. }
                                    | NodeKind::Comparator { facing, .. } => {
                                        if facing == dir2.opposite() {
                                            record_wire_edge(dst, 1, loss);
                                        }
                                    }
                                    NodeKind::Torch { attached, .. } => {
                                        if attached == dir2.opposite() {
                                            record_wire_edge(dst, 1, loss);
                                        }
                                    }
                                    NodeKind::Lamp { .. } => {
                                        record_wire_edge(dst, 1, loss);
                                    }
                                    NodeKind::Boundary
                                    | NodeKind::DynamicEmitter { .. }
                                    | NodeKind::WireProxy { .. }
                                    | NodeKind::Observer { .. } => {
                                        return false;
                                    }
                                    NodeKind::Lever { .. }
                                    | NodeKind::Button { .. }
                                    | NodeKind::ExternalSource { .. } => {}
                                }
                            }
                        }
                    }
                }
                if self.any_metastable {
                    for dy in -2i32..=2 {
                        let rem_y = 2 - dy.abs();
                        for dz in -rem_y..=rem_y {
                            let rem_z = rem_y - dz.abs();
                            for dx in -rem_z..=rem_z {
                                if dx == 0 && dy == 0 && dz == 0 {
                                    continue;
                                }
                                let qpos = Pos::new(dpos.x + dx, dpos.y + dy, dpos.z + dz);
                                if let Some(&dst) = self.pos_to_node.get(&qpos) {
                                    if self.is_metastable.get(dst as usize).copied().unwrap_or(false) {
                                        record_wire_edge(dst, 0, loss);
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }

        // All validation passed! Commit the new ExternalSource node atomically.
        let new_nid = self.nodes.len() as u32;

        // 1. Update reached dust cells' driver slices and adjacent wire shapes.
        for &(didx, loss) in &reached_dust {
            let dc = &mut self.dust_cells[didx as usize];
            if 15 - loss > dc.const_floor {
                let old_s = dc.drv_start as usize;
                let old_e = old_s + dc.drv_len as usize;
                let new_s = self.dust_cell_drivers.len() as u32;
                self.dust_cell_drivers.extend_from_within(old_s..old_e);
                self.dust_cell_drivers.push(InEdge {
                    src: new_nid,
                    loss,
                });
                dc.drv_start = new_s;
                dc.drv_len += 1;
            }
        }
        let ext_id = if wire_seed_len > 0 {
            let mut shapes = Vec::with_capacity(wire_seed_len);
            for &(_, w_didx, code_off, code_on) in &wire_seeds[..wire_seed_len] {
                self.dust_cells[w_didx as usize].shape_code = code_on;
                self.ext_shape_owners.insert(w_didx);
                shapes.push((w_didx, code_off, code_on));
            }
            let eid = self.ext_wire_shapes.len() as u32;
            self.ext_wire_shapes.push(shapes);
            eid
        } else {
            NO_NODE
        };

        // 2. Append node_nets for this ExternalSource.
        let net_start = self.node_nets.len() as u32;
        self.node_nets.extend_from_slice(&touched_nets);
        let net_len = touched_nets.len() as u16;

        // 3. Merge direct + wire-driven node inputs and build out_edges.
        let mut all_edges: Vec<(u32, u8, u8)> =
            Vec::with_capacity(attached_len + wire_node_edges.len());
        for &(dst, slot) in &attached_edges[..attached_len] {
            all_edges.push((dst, slot, 0));
        }
        for (dst, slot, loss) in wire_node_edges {
            if let Some(e) = all_edges.iter_mut().find(|e| e.0 == dst && e.1 == slot) {
                e.2 = e.2.min(loss);
            } else {
                all_edges.push((dst, slot, loss));
            }
        }

        let mut out_dsts: Vec<u32> = Vec::with_capacity(all_edges.len());
        for &(dst, slot, loss) in &all_edges {
            if slot == 1 {
                let dnode = &mut self.nodes[dst as usize];
                if 15 - loss > dnode.main_floor {
                    let old_s = dnode.main_start as usize;
                    let old_e = old_s + dnode.main_len as usize;
                    let new_s = self.in_edges.len() as u32;
                    self.in_edges.extend_from_within(old_s..old_e);
                    self.in_edges.push(InEdge {
                        src: new_nid,
                        loss,
                    });
                    dnode.main_start = new_s;
                    dnode.main_len += 1;
                }
            } else if slot == 2 {
                let dnode = &mut self.nodes[dst as usize];
                if 15 - loss > dnode.side_floor {
                    let old_s = dnode.side_start as usize;
                    let old_e = old_s + dnode.side_len as usize;
                    let new_s = self.in_edges.len() as u32;
                    self.in_edges.extend_from_within(old_s..old_e);
                    self.in_edges.push(InEdge {
                        src: new_nid,
                        loss,
                    });
                    dnode.side_start = new_s;
                    dnode.side_len += 1;
                }
            }
            if !out_dsts.contains(&dst) {
                out_dsts.push(dst);
            }
        }

        let out_start = self.out_edges.len() as u32;
        for dst in out_dsts {
            self.out_edges.push(OutEdge {
                dst,
                kind: OutKind::Notify,
            });
        }
        let out_len = (self.out_edges.len() as u32) - out_start;

        self.nodes.push(Node {
            pos,
            world_idx: widx,
            kind: NodeKind::ExternalSource {
                current: new_state,
                ext_id,
            },
            main_floor: 0,
            side_floor: 0,
            main_start: 0,
            main_len: 0,
            side_start: 0,
            side_len: 0,
            out_start,
            out_len,
            shape_len: 0,
            net_start,
            net_len,
        });
        self.pos_to_node.insert(pos, new_nid);
        self.power.push(15);
        self.powered.push(1);
        self.locked.push(0);
        self.pending.push(0);
        self.running.push(0);
        self.dirty_node_mark.push(0);
        self.node_is_seam.push(1);
        self.dirty_seam_node_mark.push(0);
        self.boundary_hit_mark.push(0);
        self.is_metastable.push(false);

        self.mark_node_dirty(new_nid);
        self.notify_fanout(new_nid, now, true);
        true
    }

    /// Collect all compiled ticks due at `now` into `self.due_buf`, returning
    /// the index where `TickPriority::Normal` (or lower) starts.
    pub(crate) fn collect_due(&mut self, now: u64) -> usize {
        self.due_buf.clear();
        if self.pending_count > 0 {
            if self.last_collected_tick.wrapping_add(1) == now {
                let slot = (now & RING_MASK_BITS) as usize;
                let bit = 1u64 << slot;
                if (self.ring_mask & bit) != 0 && self.ring[slot].0 <= now {
                    self.ring_mask &= !bit;
                    let list = &mut self.ring[slot].1;
                    for entry in list.iter() {
                        let i = entry.node as usize;
                        self.pending[i] = 0;
                        self.running[i] = 1;
                    }
                    self.pending_count -= list.len();
                    self.due_buf.append(list);
                }
            } else {
                let mut mask = self.ring_mask;
                while mask != 0 {
                    let slot = mask.trailing_zeros() as usize;
                    mask &= mask - 1;
                    if self.ring[slot].0 <= now {
                        self.ring_mask &= !(1u64 << slot);
                        let list = &mut self.ring[slot].1;
                        for entry in list.iter() {
                            let i = entry.node as usize;
                            self.pending[i] = 0;
                            self.running[i] = 1;
                        }
                        self.pending_count -= list.len();
                        self.due_buf.append(list);
                    }
                }
            }
            if !self.overflow.is_empty() {
                while self
                    .overflow
                    .first_key_value()
                    .is_some_and(|(&k, _)| k <= now)
                {
                    if let Some((_, entries)) = self.overflow.pop_first() {
                        for entry in &entries {
                            let i = entry.node as usize;
                            self.pending[i] = 0;
                            self.running[i] = 1;
                        }
                        self.pending_count -= entries.len();
                        self.due_buf.extend(entries);
                    }
                }
            }
            let len = self.due_buf.len();
            if len > 1 {
                let mut sorted = true;
                let mut prev = (
                    self.due_buf[0].target,
                    self.due_buf[0].priority,
                    self.due_buf[0].seq,
                );
                for e in &self.due_buf[1..] {
                    let cur = (e.target, e.priority, e.seq);
                    if cur < prev {
                        sorted = false;
                        break;
                    }
                    prev = cur;
                }
                if !sorted {
                    self.due_buf
                        .sort_unstable_by_key(|e| (e.target, e.priority, e.seq));
                }
            }
        }
        self.last_collected_tick = now;
        if !self.due_buf.is_empty() {
            for index in 0..self.lamp_dust.len() {
                if self.running[self.lamp_dust[index].lamp as usize] != 0 {
                    self.note_lamp_dust(index);
                }
            }
        }
        self.due_buf
            .partition_point(|e| e.priority < TickPriority::Normal)
    }

    /// Execute due compiled ticks in `self.due_buf[start..end]`, pausing
    /// immediately after any tick that triggers a `BoundaryHit` so the caller
    /// can dispatch dynamic boundaries at the exact vanilla sub-tick point.
    /// Returns the next unexecuted index (`end` if all completed without hits).
    pub(crate) fn run_due_range(&mut self, now: u64, start: usize, end: usize) -> usize {
        for di in start..end {
            let nid = self.due_buf[di].node;
            let i = nid as usize;
            // Before it runs: see `TickQueue::starting`.
            self.running[i] = 0;
            match self.nodes[i].kind {
                NodeKind::Repeater { delay, .. } => {
                    if self.locked[i] == 0 {
                        let should_on = self.eval_main(i) > 0;
                        let is_on = self.powered[i] != 0;
                        if is_on && !should_on {
                            self.powered[i] = 0;
                            self.power[i] = 0;
                            self.mark_node_dirty(nid);
                            self.notify_fanout(nid, now, false);
                            self.notify_shape_watchers(nid, now, false);
                        } else if !is_on {
                            self.powered[i] = 1;
                            self.power[i] = 15;
                            self.mark_node_dirty(nid);
                            self.notify_fanout(nid, now, false);
                            self.notify_shape_watchers(nid, now, false);
                            if !should_on {
                                self.schedule(
                                    nid,
                                    now,
                                    u64::from(delay),
                                    TickPriority::VeryHigh,
                                    false,
                                );
                            }
                        }
                    }
                }
                NodeKind::Comparator {
                    subtract,
                    analog_rear,
                    analog_through,
                    ..
                } => {
                    let out = self.eval_comparator(i, subtract, analog_rear, analog_through);
                    let stored = self.power[i];
                    self.power[i] = out;
                    if stored != out || !subtract {
                        let should_on = u8::from(out > 0);
                        let flipped_powered = should_on != self.powered[i];
                        if flipped_powered {
                            self.powered[i] = should_on;
                            self.mark_node_dirty(nid);
                            self.notify_shape_watchers(nid, now, false);
                        } else if out != stored {
                            self.mark_node_dirty(nid);
                        }
                        self.notify_fanout(nid, now, false);
                    }
                }
                NodeKind::Torch { .. } => {
                    let sup_powered = self.eval_main(i) > 0;
                    let lit = self.powered[i] != 0;
                    if lit == sup_powered {
                        let horizon = now.saturating_sub(TORCH_BURNOUT_WINDOW);
                        let recent = self
                            .toggles
                            .iter()
                            .filter(|&&(t_nid, t)| t_nid == nid && t >= horizon)
                            .count();
                        if sup_powered || recent < MAX_RECENT_TOGGLES {
                            if sup_powered {
                                self.toggles.push((nid, now));
                            }
                            let next_lit = u8::from(!sup_powered);
                            self.powered[i] = next_lit;
                            self.power[i] = if next_lit != 0 { 15 } else { 0 };
                            self.mark_node_dirty(nid);
                            self.notify_fanout(nid, now, false);
                            self.notify_shape_watchers(nid, now, false);
                            if sup_powered && recent + 1 >= MAX_RECENT_TOGGLES {
                                self.schedule_at(
                                    nid,
                                    now + TORCH_RESTART_DELAY,
                                    TickPriority::Normal,
                                );
                            }
                        }
                    }
                }
                NodeKind::Lamp { .. } => {
                    if self.powered[i] != 0 && self.eval_main(i) == 0 {
                        self.powered[i] = 0;
                        self.mark_node_dirty(nid);
                        self.notify_shape_watchers(nid, now, false);
                        self.notify_boundary_watchers(nid);
                    }
                }
                NodeKind::Button { .. } => {
                    if self.powered[i] != 0 {
                        self.powered[i] = 0;
                        self.power[i] = 0;
                        self.mark_node_dirty(nid);
                        self.notify_fanout(nid, now, false);
                        self.notify_shape_watchers(nid, now, false);
                    }
                }
                NodeKind::Observer { .. } => {
                    if self.powered[i] != 0 {
                        self.powered[i] = 0;
                        self.power[i] = 0;
                        self.mark_node_dirty(nid);
                        self.notify_shape_watchers(nid, now, false);
                        self.notify_fanout(nid, now, false);
                    } else {
                        self.powered[i] = 1;
                        self.power[i] = 15;
                        self.mark_node_dirty(nid);
                        // Vanilla writes flag-2 (draining shape updates to any
                        // watching observer) before scheduling its own turn-off.
                        self.notify_shape_watchers(nid, now, false);
                        self.schedule(
                            nid,
                            now,
                            crate::observer::OBSERVER_PULSE_TICKS,
                            TickPriority::Normal,
                            false,
                        );
                        self.notify_fanout(nid, now, false);
                    }
                }
                NodeKind::Lever { .. }
                | NodeKind::ExternalSource { .. }
                | NodeKind::WireProxy { .. }
                | NodeKind::DynamicEmitter { .. }
                | NodeKind::Boundary => {}
            }
            if !self.boundary_hits.is_empty() {
                return di + 1;
            }
        }
        end
    }

    /// Clear `running` flags for any unexecuted due ticks (e.g. if an early
    /// hybrid boundary bailout occurs mid-tick) and re-enqueue them so
    /// `flush_all_into` preserves them.
    pub(crate) fn requeue_due_range(&mut self, start: usize, end: usize) {
        for di in start..end {
            let entry = self.due_buf[di];
            self.running[entry.node as usize] = 0;
            self.adopt(entry);
        }
    }

    #[inline]
    pub(crate) fn due_len(&self) -> usize {
        self.due_buf.len()
    }

    #[inline]
    pub(crate) fn finish_step(&mut self, now: u64) {
        if !self.toggles.is_empty() {
            let horizon = (now + 1).saturating_sub(TORCH_BURNOUT_WINDOW);
            self.toggles.retain(|&(_, t)| t >= horizon);
        }
    }

    /// Take boundary positions triggered during the last step/use_block.
    pub(crate) fn take_boundary_hits(&mut self) -> Vec<BoundaryHit> {
        for hit in &self.boundary_hits {
            if let Some(&nid) = self.pos_to_node.get(&hit.pos) {
                self.boundary_hit_mark[nid as usize] = 0;
            }
        }
        std::mem::take(&mut self.boundary_hits)
    }

    /// Synchronize ONLY the dirty seam nodes and seam dust nets readable by
    /// dynamic pockets (`D`), leaving interior compiled nodes/nets lazy until
    /// `sync_dirty_to_world` / `flush_all_into` runs.
    pub(crate) fn sync_seam_to_world(
        &mut self,
        world: &mut World,
        comparator_out: &mut crate::behaviour::ComparatorOutputs,
    ) {
        if self.dirty_seam_nodes.is_empty() && self.dirty_seam_nets.is_empty() {
            return;
        }
        let (states, dirty_pages, non_air_pages, dirty_comps) = world.raw_states_and_dirty_mut();
        let track_dirty = !dirty_pages.is_empty();
        let mut mutated_topology = false;
        for &nid in &self.dirty_seam_nodes {
            let i = nid as usize;
            self.dirty_seam_node_mark[i] = 0;
            let node = &self.nodes[i];
            let on = self.powered[i] != 0;
            let new_state = match node.kind {
                NodeKind::Repeater {
                    unlocked,
                    locked_states,
                    ..
                } => {
                    if self.locked[i] != 0 {
                        locked_states.get(on)
                    } else {
                        unlocked.get(on)
                    }
                }
                NodeKind::Comparator { states: pair, .. } => {
                    comparator_out.insert(node.pos, self.power[i]);
                    if track_dirty {
                        dirty_comps.push(node.pos);
                    }
                    pair.get(on)
                }
                NodeKind::Torch { states: pair, .. }
                | NodeKind::Lamp { states: pair }
                | NodeKind::Lever { states: pair, .. }
                | NodeKind::Button { states: pair, .. }
                | NodeKind::Observer { states: pair, .. } => pair.get(on),
                NodeKind::ExternalSource { current, .. } => {
                    mutated_topology = true;
                    current
                }
                NodeKind::WireProxy { .. }
                | NodeKind::DynamicEmitter { .. }
                | NodeKind::Boundary => continue,
            };
            states[node.world_idx] = new_state;
            if new_state != StateId::AIR {
                if let Some(slot) = non_air_pages.get_mut(node.world_idx >> 12) {
                    *slot |= 1u64 << ((node.world_idx >> 6) & 63);
                }
            }
            if track_dirty {
                dirty_pages[node.world_idx >> 14] |= 1u64 << ((node.world_idx >> 8) & 63);
            }
        }
        self.dirty_seam_nodes.clear();

        if !self.dirty_seam_nets.is_empty() {
            let info = self.rules.power_info_arc();
            for &net_id in &self.dirty_seam_nets {
                let ni = net_id as usize;
                self.dirty_seam_net_mark[ni] = 0;
                let net = &self.dust_nets[ni];
                let cstart = net.cell_start as usize;
                let cend = cstart + net.cell_len as usize;
                for dc in &self.dust_cells[cstart..cend] {
                    if dc.frozen_id != NO_NODE && self.frozen_cells[dc.frozen_id as usize].frozen {
                        continue;
                    }
                    let mut best = dc.const_floor;
                    if best < 15 {
                        let dstart = dc.drv_start as usize;
                        let dend = dstart + dc.drv_len as usize;
                        for edge in &self.dust_cell_drivers[dstart..dend] {
                            let p = self.power[edge.src as usize].saturating_sub(edge.loss);
                            if p > best {
                                best = p;
                                if best == 15 {
                                    break;
                                }
                            }
                        }
                    }
                    let old = states[dc.world_idx];
                    let old_p = ((info[old.raw() as usize] >> SHIFT_LEVEL) & 15) as u8;
                    let shape_changed = self.rules.wire_shape_code_of(old) != dc.shape_code;
                    if best != old_p || shape_changed {
                        if shape_changed {
                            mutated_topology = true;
                        }
                        states[dc.world_idx] = self.rules.wire_state_by_code(best, dc.shape_code);
                        if track_dirty {
                            dirty_pages[dc.world_idx >> 14] |= 1u64 << ((dc.world_idx >> 8) & 63);
                        }
                    }
                }
            }
            self.dirty_seam_nets.clear();
        }
        if mutated_topology {
            world.clear_wire_nets();
        }
    }

    /// Synchronize ONLY the dirty component states and dirty dust nets back
    /// into `world`, `comparator_out`, and `toggles`.
    pub(crate) fn sync_dirty_to_world(
        &mut self,
        world: &mut World,
        comparator_out: &mut crate::behaviour::ComparatorOutputs,
        toggles: &mut Vec<(Pos, u64)>,
    ) {
        if self.dirty_nodes.is_empty() && self.dirty_nets.is_empty() {
            return;
        }
        for &nid in &self.dirty_seam_nodes {
            self.dirty_seam_node_mark[nid as usize] = 0;
        }
        self.dirty_seam_nodes.clear();
        for &net_id in &self.dirty_seam_nets {
            self.dirty_seam_net_mark[net_id as usize] = 0;
        }
        self.dirty_seam_nets.clear();
        let (states, dirty_pages, non_air_pages, dirty_comps) = world.raw_states_and_dirty_mut();
        let track_dirty = !dirty_pages.is_empty();
        let mut mutated_topology = false;
        for &nid in &self.dirty_nodes {
            let i = nid as usize;
            self.dirty_node_mark[i] = 0;
            let node = &self.nodes[i];
            let on = self.powered[i] != 0;
            let new_state = match node.kind {
                NodeKind::Repeater {
                    unlocked,
                    locked_states,
                    ..
                } => {
                    if self.locked[i] != 0 {
                        locked_states.get(on)
                    } else {
                        unlocked.get(on)
                    }
                }
                NodeKind::Comparator { states: pair, .. } => {
                    comparator_out.insert(node.pos, self.power[i]);
                    if track_dirty {
                        dirty_comps.push(node.pos);
                    }
                    pair.get(on)
                }
                NodeKind::Torch { states: pair, .. }
                | NodeKind::Lamp { states: pair }
                | NodeKind::Lever { states: pair, .. }
                | NodeKind::Button { states: pair, .. }
                | NodeKind::Observer { states: pair, .. } => pair.get(on),
                NodeKind::ExternalSource { current, .. } => {
                    mutated_topology = true;
                    current
                }
                NodeKind::WireProxy { .. }
                | NodeKind::DynamicEmitter { .. }
                | NodeKind::Boundary => continue,
            };
            states[node.world_idx] = new_state;
            if new_state != StateId::AIR {
                if let Some(slot) = non_air_pages.get_mut(node.world_idx >> 12) {
                    *slot |= 1u64 << ((node.world_idx >> 6) & 63);
                }
            }
            if track_dirty {
                dirty_pages[node.world_idx >> 14] |= 1u64 << ((node.world_idx >> 8) & 63);
            }
        }
        self.dirty_nodes.clear();

        // Update only dust nets whose driver node changed.
        let info = self.rules.power_info_arc();
        for &net_id in &self.dirty_nets {
            let ni = net_id as usize;
            self.dirty_net_mark[ni] = 0;
            let net = &self.dust_nets[ni];
            let cstart = net.cell_start as usize;
            let cend = cstart + net.cell_len as usize;
            for dc in &self.dust_cells[cstart..cend] {
                if dc.frozen_id != NO_NODE && self.frozen_cells[dc.frozen_id as usize].frozen {
                    continue;
                }
                let mut best = dc.const_floor;
                if best < 15 {
                    let dstart = dc.drv_start as usize;
                    let dend = dstart + dc.drv_len as usize;
                    for edge in &self.dust_cell_drivers[dstart..dend] {
                        let p = self.power[edge.src as usize].saturating_sub(edge.loss);
                        if p > best {
                            best = p;
                            if best == 15 {
                                break;
                            }
                        }
                    }
                }
                let old = states[dc.world_idx];
                let old_p = ((info[old.raw() as usize] >> SHIFT_LEVEL) & 15) as u8;
                let shape_changed = self.rules.wire_shape_code_of(old) != dc.shape_code;
                if best != old_p || shape_changed {
                    if shape_changed {
                        mutated_topology = true;
                    }
                    states[dc.world_idx] = self.rules.wire_state_by_code(best, dc.shape_code);
                    if track_dirty {
                        dirty_pages[dc.world_idx >> 14] |= 1u64 << ((dc.world_idx >> 8) & 63);
                    }
                }
            }
        }
        self.dirty_nets.clear();

        if mutated_topology {
            world.clear_wire_nets();
        }

        if !self.toggles.is_empty() || !toggles.is_empty() {
            // Torches beside a piston stay interpreted and keep their own history.
            // `last_collected_tick` starts at `u64::MAX`, read here as "none yet".
            let next_tick = self.last_collected_tick.wrapping_add(1);
            let horizon = next_tick.saturating_sub(TORCH_BURNOUT_WINDOW);
            toggles.retain(|&(pos, t)| t >= horizon && !self.contains_compiled_node(pos));
            for &(nid, t) in &self.toggles {
                toggles.push((self.nodes[nid as usize].pos, t));
            }
        }
    }

    /// Flush EVERYTHING (dirty world state + pending schedule) back into
    /// `Simulation` so full `mc-tick` can take over seamlessly.
    pub(crate) fn flush_all_into(
        &mut self,
        world: &mut World,
        comparator_out: &mut crate::behaviour::ComparatorOutputs,
        toggles: &mut Vec<(Pos, u64)>,
        ticks: &mut TickQueue,
        now: u64,
    ) {
        self.sync_dirty_to_world(world, comparator_out, toggles);
        if self.pending_count == 0 {
            return;
        }
        let mut all: Vec<CompiledTick> = Vec::with_capacity(self.pending_count);
        let mut mask = self.ring_mask;
        while mask != 0 {
            let slot = mask.trailing_zeros() as usize;
            mask &= mask - 1;
            for entry in self.ring[slot].1.drain(..) {
                self.pending[entry.node as usize] = 0;
                all.push(entry);
            }
        }
        self.ring_mask = 0;
        for (_, entries) in std::mem::take(&mut self.overflow) {
            for entry in entries {
                self.pending[entry.node as usize] = 0;
                all.push(entry);
            }
        }
        self.pending_count = 0;
        all.sort_unstable_by_key(|e| (e.target, e.priority, e.seq));
        for entry in all {
            ticks.adopt(ScheduledTick {
                pos: self.nodes[entry.node as usize].pos,
                target: entry.target.max(now),
                priority: entry.priority,
                sequence: entry.seq,
            });
        }
    }

    /// Export pending ticks into a cloned `TickQueue` for `Simulation::checkpoint(&self)`.
    pub(crate) fn export_ticks_into(&self, ticks: &mut TickQueue, now: u64) {
        if self.pending_count == 0 {
            return;
        }
        let mut all: Vec<CompiledTick> = Vec::with_capacity(self.pending_count);
        let mut mask = self.ring_mask;
        while mask != 0 {
            let slot = mask.trailing_zeros() as usize;
            mask &= mask - 1;
            all.extend_from_slice(&self.ring[slot].1);
        }
        for list in self.overflow.values() {
            all.extend_from_slice(list);
        }
        all.sort_unstable_by_key(|e| (e.target, e.priority, e.seq));
        for entry in all {
            ticks.adopt(ScheduledTick {
                pos: self.nodes[entry.node as usize].pos,
                target: entry.target.max(now),
                priority: entry.priority,
                sequence: entry.seq,
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::pos::{Bounds, Pos};
    use crate::{intern_companions, register_all, Simulation};

    fn make_sim(blocks: &[(Pos, &str)]) -> Simulation {
        let mut sim = Simulation::new(Bounds::new(Pos::new(-4, -4, -4), Pos::new(20, 10, 14)));
        for &(p, desc) in blocks {
            let id = sim.registry_mut().intern(desc).unwrap();
            sim.world_mut().set(p, id);
        }
        intern_companions(sim.registry_mut());
        let mut table = std::mem::take(sim.behaviours_mut());
        register_all(sim.registry_mut(), &mut table);
        *sim.behaviours_mut() = table;
        sim
    }

    #[test]
    fn compiled_tick_matches_vanilla_on_logic_and_piston_boundary() {
        // Lever -> repeater(d=2) -> comparator(subtract) -> dust -> torch -> lamp + piston boundary.
        let mut blocks = Vec::new();
        for x in 0..=14 {
            for z in 1..=5 {
                blocks.push((Pos::new(x, 0, z), "minecraft:stone"));
            }
        }
        blocks.push((Pos::new(1, 1, 3), "minecraft:lever[face=floor,facing=north,powered=false]"));
        blocks.push((Pos::new(2, 1, 3), "minecraft:repeater[delay=2,facing=west,locked=false,powered=false]"));
        blocks.push((Pos::new(3, 1, 3), "minecraft:comparator[facing=west,mode=subtract,powered=false]"));
        blocks.push((Pos::new(4, 1, 3), "minecraft:redstone_wire[east=side,north=none,power=0,south=none,west=side]"));
        blocks.push((Pos::new(5, 1, 3), "minecraft:stone"));
        blocks.push((Pos::new(6, 1, 3), "minecraft:redstone_wall_torch[facing=east,lit=true]"));
        blocks.push((Pos::new(7, 1, 3), "minecraft:redstone_wire[east=side,north=none,power=15,south=none,west=side]"));
        blocks.push((Pos::new(8, 1, 3), "minecraft:repeater[delay=1,facing=west,locked=false,powered=true]"));
        blocks.push((Pos::new(9, 1, 3), "minecraft:redstone_lamp[lit=true]"));
        blocks.push((Pos::new(3, 1, 2), "minecraft:lever[face=floor,facing=north,powered=false]"));
        // Side locking repeater on (8, 1, 3) + a piston boundary at (10, 1, 3) triggered on toggle.
        blocks.push((Pos::new(10, 1, 3), "minecraft:piston[extended=false,facing=east]"));
        blocks.push((Pos::new(11, 1, 3), "minecraft:stone"));

        let mut plain = make_sim(&blocks);
        let mut comp = make_sim(&blocks);
        plain.world_mut().set_live_wire_plans(false);
        comp.world_mut().set_live_wire_plans(true);

        // Toggle main lever ON, then toggle side lever ON, then OFF.
        for (tick_action, pos) in [(0, Pos::new(1, 1, 3)), (12, Pos::new(3, 1, 2)), (24, Pos::new(1, 1, 3))] {
            while plain.tick_count() < tick_action {
                plain.step();
                comp.step();
                assert!(plain.world() == comp.world(), "world diff at tick {}", plain.tick_count());
                assert_eq!(plain.comparator_outputs(), comp.comparator_outputs());
            }
            plain.use_block(pos);
            comp.use_block(pos);
        }
        for _ in 0..20 {
            plain.step();
            comp.step();
            assert!(plain.world() == comp.world(), "world diff at tick {}", plain.tick_count());
            assert_eq!(plain.comparator_outputs(), comp.comparator_outputs());
        }
    }

    #[test]
    fn compiled_tick_matches_vanilla_torch_burnout() {
        // Classic 1-torch burnout loop: stone -> wall torch -> wire over stone -> self-burnout.
        let blocks = [
            (Pos::new(2, 0, 2), "minecraft:stone"),
            (Pos::new(3, 0, 2), "minecraft:stone"),
            (Pos::new(4, 0, 2), "minecraft:stone"),
            (Pos::new(2, 1, 2), "minecraft:stone"),
            (Pos::new(3, 1, 2), "minecraft:redstone_wall_torch[facing=east,lit=true]"),
            (Pos::new(3, 2, 2), "minecraft:stone"),
            (Pos::new(2, 2, 2), "minecraft:redstone_wire[east=side,north=none,power=15,south=none,west=none]"),
            // Extra repeaters so logic_count >= 4 activates CompiledTickEngine.
            (Pos::new(5, 0, 2), "minecraft:stone"),
            (Pos::new(6, 0, 2), "minecraft:stone"),
            (Pos::new(7, 0, 2), "minecraft:stone"),
            (Pos::new(5, 1, 2), "minecraft:repeater[delay=1,facing=west,locked=false,powered=false]"),
            (Pos::new(6, 1, 2), "minecraft:repeater[delay=1,facing=west,locked=false,powered=false]"),
            (Pos::new(7, 1, 2), "minecraft:repeater[delay=1,facing=west,locked=false,powered=false]"),
        ];
        let mut plain = make_sim(&blocks);
        let mut comp = make_sim(&blocks);
        plain.world_mut().set_live_wire_plans(false);
        comp.world_mut().set_live_wire_plans(true);
        // Trigger initial update on the torch's wire.
        let lever = Pos::new(1, 1, 2);
        let lid = plain.registry_mut().intern("minecraft:lever[face=floor,facing=north,powered=false]").unwrap();
        let _ = comp.registry_mut().intern("minecraft:lever[face=floor,facing=north,powered=false]").unwrap();
        plain.place_block(lever, lid);
        comp.place_block(lever, lid);
        for _ in 0..80 {
            plain.step();
            comp.step();
            assert!(plain.world() == comp.world(), "burnout world diff at tick {}", plain.tick_count());
        }
    }

    #[test]
    fn hybrid_logic_with_periodic_piston_reenters_compiled_and_matches_vanilla() {
        // A 12-repeater delay ring (48-tick period) feeding a sticky piston that
        // extends and retracts a stone block. Between piston strokes the circuit
        // runs in CompiledTickEngine, hands off cleanly on piston BoundaryHit,
        // and automatically re-enters CompiledTickEngine after the piston lands.
        let mut blocks: Vec<(Pos, &str)> = Vec::new();
        for x in 1..=14 {
            for z in 1..=5 {
                blocks.push((Pos::new(x, 0, z), "minecraft:stone"));
            }
        }
        // Lever -> 8-repeater chain (delay=4 each = 64 ticks) -> sticky piston + stone.
        blocks.push((Pos::new(2, 1, 3), "minecraft:lever[face=floor,facing=north,powered=false]"));
        for x in 3..=10 {
            blocks.push((
                Pos::new(x, 1, 3),
                "minecraft:repeater[delay=4,facing=west,locked=false,powered=false]",
            ));
        }
        blocks.push((Pos::new(11, 1, 3), "minecraft:sticky_piston[extended=false,facing=east]"));
        blocks.push((Pos::new(12, 1, 3), "minecraft:stone"));

        let mut plain = make_sim(&blocks);
        let mut comp = make_sim(&blocks);
        plain.world_mut().set_live_wire_plans(false);
        comp.world_mut().set_live_wire_plans(true);

        // Pulse lever ON at tick 0, OFF at tick 80, ON at tick 170 -> two full
        // extend/retract cycles separated by long static logic propagation.
        for t in 0..260u64 {
            if matches!(t, 0 | 80 | 170) {
                plain.use_block(Pos::new(2, 1, 3));
                comp.use_block(Pos::new(2, 1, 3));
            }
            plain.step();
            comp.step();
            assert!(
                plain.world() == comp.world(),
                "hybrid world diff at tick {}",
                plain.tick_count()
            );
            assert_eq!(plain.comparator_outputs(), comp.comparator_outputs());
        }
        // Must stay compiled throughout all piston extend/retract cycles without
        // bailing or recompiling the surrounding static logic graph.
        assert_eq!(
            comp.compiled_tick_compiles(),
            1,
            "expected zero recompiles with dynamic-zone piston co-execution, got {}",
            comp.compiled_tick_compiles()
        );
        assert!(comp.compiled_tick_active(), "expected compiled engine active throughout");
    }

    #[test]
    fn hybrid_piston_observer_qc_bud_pocket_parity_exact() {
        // Exercises three critical dynamic-zone invariants simultaneously:
        // 1. Compiled logic chain driving a sticky piston that pushes/retracts
        //    an observer, whose output feeds back into compiled repeaters + lamp.
        // 2. A QC/BUD-powered piston & dropper adjacent to a conductor powered
        //    by a compiled observer at Manhattan distance 3 (must NOT receive a
        //    spurious Neighbor update from CompiledTickEngine).
        // 3. Zero bailouts (`compiles == 1`) and 100% bit-exact vanilla parity.
        let mut blocks: Vec<(Pos, &str)> = Vec::new();
        for x in 0..=14 {
            for z in 0..=8 {
                blocks.push((Pos::new(x, 0, z), "minecraft:stone"));
            }
        }
        // Lever -> 6-repeater chain -> sticky piston at (9,1,3) pushing observer at (10,1,3).
        blocks.push((Pos::new(2, 1, 3), "minecraft:lever[face=floor,facing=north,powered=false]"));
        for x in 3..=8 {
            blocks.push((
                Pos::new(x, 1, 3),
                "minecraft:repeater[delay=2,facing=west,locked=false,powered=false]",
            ));
        }
        blocks.push((Pos::new(9, 1, 3), "minecraft:sticky_piston[extended=false,facing=east]"));
        blocks.push((Pos::new(10, 1, 3), "minecraft:observer[facing=north,powered=false]"));
        // Output path from landed observer at (11,1,3) facing north -> back is south (11,1,4).
        blocks.push((Pos::new(11, 1, 4), "minecraft:repeater[delay=1,facing=north,locked=false,powered=false]"));
        blocks.push((Pos::new(11, 1, 5), "minecraft:repeater[delay=1,facing=north,locked=false,powered=false]"));
        blocks.push((Pos::new(11, 1, 6), "minecraft:redstone_lamp[lit=false]"));

        // QC/BUD test rig tapped off repeater (5,1,3) via observer at (5,2,5):
        // (5,1,4) repeater facing north -> (5,1,5) lamp -> (5,2,5) observer facing down
        // Wait: drive observer at (5,3,5) facing south -> outputs north into wool (5,3,4).
        // Below wool (5,3,4) is stone (5,2,4) and below that dropper (5,1,4) (QC-powered, dist 3 from observer).
        // North of wool (5,3,4) is air (5,3,3) and below air is piston (5,2,3) (QC-powered, dist 3 from observer).
        blocks.push((Pos::new(4, 3, 6), "minecraft:lever[face=floor,facing=north,powered=false]"));
        blocks.push((Pos::new(4, 2, 6), "minecraft:stone"));
        blocks.push((Pos::new(5, 3, 6), "minecraft:repeater[delay=1,facing=west,locked=false,powered=false]"));
        blocks.push((Pos::new(5, 2, 6), "minecraft:stone"));
        blocks.push((Pos::new(5, 3, 5), "minecraft:observer[facing=south,powered=false]"));
        blocks.push((Pos::new(5, 3, 4), "minecraft:light_gray_wool"));
        blocks.push((Pos::new(5, 2, 4), "minecraft:stone"));
        blocks.push((Pos::new(5, 1, 4), "minecraft:dropper[facing=south,triggered=false]"));
        blocks.push((Pos::new(5, 2, 3), "minecraft:piston[extended=false,facing=east]"));

        let mut plain = make_sim(&blocks);
        let mut comp = make_sim(&blocks);
        plain.world_mut().set_live_wire_plans(false);
        comp.world_mut().set_live_wire_plans(true);

        for t in 0..140u64 {
            if matches!(t, 0 | 40 | 80) {
                plain.use_block(Pos::new(2, 1, 3));
                comp.use_block(Pos::new(2, 1, 3));
            }
            if matches!(t, 10 | 50) {
                plain.use_block(Pos::new(4, 3, 6));
                comp.use_block(Pos::new(4, 3, 6));
            }
            plain.step();
            comp.step();
            assert!(
                plain.world() == comp.world(),
                "hybrid QC/observer world diff at tick {}",
                plain.tick_count()
            );
            assert_eq!(plain.comparator_outputs(), comp.comparator_outputs());
        }
        assert_eq!(comp.compiled_tick_compiles(), 1);
        assert!(comp.compiled_tick_active());
    }

    #[test]
    fn hybrid_look_detector_with_logic_sea_parity_exact() {
        // A Breeze + iron golem + player-owned arrow + deflected wind charge
        // hitting a target block that feeds a compiled comparator/wire/repeater/
        // lamp logic sea. Must stay in CompiledTickEngine (`compiles == 1`,
        // zero bailouts) with 100% vanilla bit-exact parity.
        let mut blocks: Vec<(Pos, &str)> = Vec::new();
        for x in 0..=14 {
            for z in 0..=6 {
                blocks.push((Pos::new(x, 0, z), "minecraft:stone"));
            }
        }
        // Target block at (4, 1, 3) feeding a compiled repeater/wire/lamp chain.
        blocks.push((Pos::new(4, 1, 3), "minecraft:target[power=0]"));
        for x in 5..=11 {
            blocks.push((
                Pos::new(x, 1, 3),
                "minecraft:repeater[delay=1,facing=west,locked=false,powered=false]",
            ));
        }
        blocks.push((Pos::new(12, 1, 3), "minecraft:redstone_lamp[lit=false]"));

        let setup = |live: bool| {
            let mut sim = make_sim(&blocks);
            for p in 1..=15 {
                let _ = sim.registry_mut().intern(&format!("minecraft:target[power={p}]"));
            }
            let mut t = std::mem::take(sim.behaviours_mut());
            register_all(sim.registry_mut(), &mut t);
            *sim.behaviours_mut() = t;
            sim.world_mut().set_live_wire_plans(live);
            // Spawn a wind charge flying straight east toward target block (4, 1, 3).
            sim.spawn_wind_charge(
                "minecraft:breeze_wind_charge",
                [1.5, 1.5, 3.5],
                [0.7, 0.0, 0.0],
                None,
            );
            sim
        };

        let mut plain = setup(false);
        let mut comp = setup(true);
        let mut lamp_ever_lit = false;
        for _ in 0..40 {
            plain.step();
            comp.step();
            if comp.registry().descriptor(comp.world().get(Pos::new(12, 1, 3)))
                == Some("minecraft:redstone_lamp[lit=true]")
            {
                lamp_ever_lit = true;
            }
            assert!(
                plain.world() == comp.world(),
                "hybrid look-detector world diff at tick {}",
                plain.tick_count()
            );
            assert_eq!(plain.comparator_outputs(), comp.comparator_outputs());
        }
        assert!(lamp_ever_lit, "expected deflected wind charge -> target -> compiled lamp");
        assert_eq!(comp.compiled_tick_compiles(), 1);
        assert!(comp.compiled_tick_active());
    }

    #[test]
    fn external_source_place_block_toggles_in_place_and_matches_vanilla() {
        // Two external input pins swapped via `place_block(wool <-> redstone_block)`:
        // - Pin A at (1, 1, 3) directly behind a repeater
        // - Pin B at (5, 1, 1) adjacent to a redstone wire feeding a comparator side
        // Both live-attach and toggle repeatedly inside CompiledTickEngine with
        // exactly 1 compile and 100% vanilla bit-for-bit parity (including wire shapes).
        let mut blocks: Vec<(Pos, &str)> = Vec::new();
        for x in 0..=12 {
            for z in 0..=6 {
                blocks.push((Pos::new(x, 0, z), "minecraft:stone"));
            }
        }
        blocks.push((Pos::new(1, 1, 3), "minecraft:light_gray_wool"));
        blocks.push((Pos::new(2, 1, 3), "minecraft:repeater[delay=2,facing=west,locked=false,powered=false]"));
        blocks.push((Pos::new(3, 1, 3), "minecraft:redstone_wire[east=side,north=none,power=0,south=none,west=side]"));
        blocks.push((Pos::new(4, 1, 3), "minecraft:redstone_wire[east=side,north=none,power=0,south=none,west=side]"));
        blocks.push((Pos::new(5, 1, 3), "minecraft:comparator[facing=west,mode=subtract,powered=false]"));
        blocks.push((Pos::new(6, 1, 3), "minecraft:redstone_wire[east=side,north=none,power=0,south=none,west=side]"));
        blocks.push((Pos::new(7, 1, 3), "minecraft:repeater[delay=1,facing=west,locked=false,powered=false]"));
        blocks.push((Pos::new(8, 1, 3), "minecraft:redstone_lamp[lit=false]"));
        // Side wire feed from Pin B at (5, 1, 0) -> wire at (5, 1, 1), (5, 1, 2) -> comparator side.
        blocks.push((Pos::new(5, 1, 0), "minecraft:light_gray_wool"));
        blocks.push((Pos::new(5, 1, 1), "minecraft:redstone_wire[east=none,north=side,power=0,south=side,west=none]"));
        blocks.push((Pos::new(5, 1, 2), "minecraft:redstone_wire[east=none,north=side,power=0,south=side,west=none]"));
        // Corner wire feed from Pin C at (1, 1, 5) next to wire at (2, 1, 5) with air to the south.
        blocks.push((Pos::new(1, 1, 5), "minecraft:light_gray_wool"));
        blocks.push((Pos::new(2, 1, 5), "minecraft:redstone_wire[east=none,north=side,power=0,south=side,west=none]"));
        blocks.push((Pos::new(2, 1, 4), "minecraft:redstone_wire[east=none,north=side,power=0,south=side,west=none]"));

        let mut plain = make_sim(&blocks);
        let mut comp = make_sim(&blocks);
        let rs_p = plain.registry_mut().intern("minecraft:redstone_block").unwrap();
        let wool_p = plain.registry_mut().intern("minecraft:light_gray_wool").unwrap();
        let rs_c = comp.registry_mut().intern("minecraft:redstone_block").unwrap();
        let wool_c = comp.registry_mut().intern("minecraft:light_gray_wool").unwrap();
        let mut tp = std::mem::take(plain.behaviours_mut());
        register_all(plain.registry_mut(), &mut tp);
        *plain.behaviours_mut() = tp;
        let mut tc = std::mem::take(comp.behaviours_mut());
        register_all(comp.registry_mut(), &mut tc);
        *comp.behaviours_mut() = tc;
        plain.world_mut().set_live_wire_plans(false);
        comp.world_mut().set_live_wire_plans(true);

        // Warm up 1 tick so CompiledTickEngine compiles while all pins are wool.
        plain.step();
        comp.step();
        assert_eq!(comp.compiled_tick_compiles(), 1);

        let schedule = [
            (1u64, true, false, false),
            (15, true, true, true),
            (30, false, true, false),
            (45, true, false, true),
            (60, false, false, false),
        ];
        for t in 1..80u64 {
            if let Some(&(_, a, b, c)) = schedule.iter().find(|&&(st, _, _, _)| st == t) {
                plain.place_block(Pos::new(1, 1, 3), if a { rs_p } else { wool_p });
                comp.place_block(Pos::new(1, 1, 3), if a { rs_c } else { wool_c });
                plain.place_block(Pos::new(5, 1, 0), if b { rs_p } else { wool_p });
                comp.place_block(Pos::new(5, 1, 0), if b { rs_c } else { wool_c });
                plain.place_block(Pos::new(1, 1, 5), if c { rs_p } else { wool_p });
                comp.place_block(Pos::new(1, 1, 5), if c { rs_c } else { wool_c });
            }
            plain.step();
            comp.step();
            assert!(
                plain.world() == comp.world(),
                "external_source world diff at tick {}",
                plain.tick_count()
            );
            assert_eq!(plain.comparator_outputs(), comp.comparator_outputs());
        }
        assert_eq!(
            comp.compiled_tick_compiles(),
            1,
            "expected zero recompiles across ExternalSource toggles"
        );
    }

    #[test]
    fn observer_rig_parity_exact() {
        let mut blocks = Vec::new();
        for dx in 0..9 {
            for dz in 0..3 {
                blocks.push((Pos::new(dx, 0, dz), "minecraft:stone"));
            }
        }
        blocks.push((Pos::new(0, 1, 0), "minecraft:observer[facing=east,powered=false]"));
        blocks.push((Pos::new(1, 1, 0), "minecraft:observer[facing=west,powered=false]"));
        for d in 2..=8 {
            let desc = if d == 4 {
                "minecraft:redstone_wire[east=side,north=none,power=0,south=side,west=side]"
            } else {
                "minecraft:redstone_wire[east=side,north=none,power=0,south=none,west=side]"
            };
            blocks.push((Pos::new(d, 1, 0), desc));
        }
        blocks.push((Pos::new(4, 1, 1), "minecraft:repeater[delay=1,facing=north,locked=false,powered=false]"));
        blocks.push((Pos::new(4, 1, 2), "minecraft:redstone_lamp[lit=false]"));
        blocks.push((Pos::new(6, 1, 1), "minecraft:stone"));
        blocks.push((Pos::new(6, 2, 1), "minecraft:redstone_torch[lit=true]"));
        blocks.push((Pos::new(3, 1, 1), "minecraft:observer[facing=north,powered=false]"));

        let mut plain = make_sim(&blocks);
        let mut comp = make_sim(&blocks);
        plain.world_mut().set_live_wire_plans(false);
        comp.world_mut().set_live_wire_plans(true);

        let air_p = plain.registry().get("minecraft:air").unwrap();
        let obs_p = plain.registry().get("minecraft:observer[facing=east,powered=false]").unwrap();
        let air_c = comp.registry().get("minecraft:air").unwrap();
        let obs_c = comp.registry().get("minecraft:observer[facing=east,powered=false]").unwrap();
        plain.place_block(Pos::new(0, 1, 0), air_p);
        plain.place_block(Pos::new(0, 1, 0), obs_p);
        comp.place_block(Pos::new(0, 1, 0), air_c);
        comp.place_block(Pos::new(0, 1, 0), obs_c);

        for t in 0..200 {
            plain.step();
            comp.step();
            if plain.world() != comp.world() {
                for (p, s) in plain.world().iter_non_air() {
                    let cs = comp.world().get(p);
                    if s != cs {
                        eprintln!(
                            "tick {t} diff at {p:?}: plain={} comp={}",
                            plain.registry().descriptor(s).unwrap_or("?"),
                            comp.registry().descriptor(cs).unwrap_or("?"),
                        );
                    }
                }
                panic!("observer rig diverged at tick {t}");
            }
        }
        assert_eq!(comp.compiled_tick_compiles(), 1);
    }
}
