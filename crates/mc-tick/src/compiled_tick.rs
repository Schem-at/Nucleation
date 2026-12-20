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

use crate::behaviour::{BehaviourTable, CompiledCellKind};
use crate::components::{
    StatePair, COMPARATOR_DELAY, LAMP_OFF_DELAY, MAX_RECENT_TOGGLES, TORCH_BURNOUT_WINDOW,
    TORCH_DELAY,
};
use crate::pos::{Dir, Pos, PosBuildHasher, ALL_DIRS};
use crate::schedule::{TickPriority, TickQueue};
use crate::state::StateId;
use crate::vanilla::{
    VanillaRules, INFO_CONDUCTOR, INFO_REDSTONE_BLOCK, INFO_WIRE, INFO_WIRE_CONNECTED, SHIFT_LEVEL,
};
use crate::world::World;
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::Arc;

const MAX_WORLD_CELLS: usize = 16 * 1024 * 1024;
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
}

#[derive(Clone, Copy, Debug)]
struct OutEdge {
    dst: u32,
    kind: OutKind,
}

#[derive(Clone, Copy, Debug)]
enum NodeKind {
    Repeater {
        delay: u8,
        prioritize: bool,
        unlocked: StatePair,
        locked_states: StatePair,
    },
    Comparator {
        subtract: bool,
        prioritize: bool,
        analog_rear: Option<u8>,
        analog_through: Option<u8>,
        states: StatePair,
    },
    Torch {
        states: StatePair,
    },
    Lamp {
        states: StatePair,
    },
    Lever {
        states: StatePair,
    },
    Button {
        duration: u8,
        states: StatePair,
    },
    WireProxy {
        frozen_id: u32,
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

/// Result of advancing one compiled game tick.
pub(crate) enum StepOutcome {
    /// Tick completed cleanly inside the compiled graph.
    Completed,
    /// A signal change reached one or more non-logic boundary blocks (piston,
    /// hopper, observer, etc.). Dirty state must be synced and those positions
    /// notified on the full `Simulation`.
    BoundaryHit,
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

    // Boundary positions triggered during the current tick.
    boundary_hits: Vec<Pos>,
    boundary_hit_mark: Vec<u8>,

    // Stale/BUDded dust cells from `InWorld` schematics: each frozen cell holds
    // its saved world power until one of its own drivers or a distance-2 neighbor wakes it.
    frozen_cells: Vec<FrozenCellInfo>,
    dust_watches: Vec<DustWatch>,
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

/// Whether `kind` emits weak signal toward `toward` when powered.
#[inline]
fn node_emits_weak(kind: CompiledCellKind, toward: Dir) -> bool {
    match kind {
        CompiledCellKind::Repeater { facing, .. }
        | CompiledCellKind::Comparator { facing, .. } => facing.opposite() == toward,
        CompiledCellKind::Torch { attached, .. } => toward != attached,
        CompiledCellKind::Lever { .. } | CompiledCellKind::Button { .. } => true,
        _ => false,
    }
}

/// Whether `kind` emits strong signal into a conductor in direction `toward` when powered.
#[inline]
fn node_emits_strong(kind: CompiledCellKind, toward: Dir) -> bool {
    match kind {
        CompiledCellKind::Repeater { facing, .. }
        | CompiledCellKind::Comparator { facing, .. } => facing.opposite() == toward,
        CompiledCellKind::Torch { .. } => toward == Dir::Up,
        CompiledCellKind::Lever { attached, .. } | CompiledCellKind::Button { attached, .. } => {
            toward == attached
        }
        _ => false,
    }
}

impl CompiledTickEngine {
    /// Attempt to compile `world` + `behaviours` into a live tick-accurate graph.
    /// Returns `None` for worlds with unsupported blocks, too many pistons/
    /// boundaries (doors/flyers), boundary-adjacent logic, or too few nodes.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn try_compile(
        world: &World,
        behaviours: &BehaviourTable,
        comparator_out: &HashMap<Pos, u8>,
        inventories: &crate::inventory::InventoryMap,
        minecarts: &[crate::minecart::MinecartState],
        ticks: &TickQueue,
        toggles: &[(Pos, u64)],
    ) -> Option<Box<Self>> {
        if behaviours.has_custom {
            return None;
        }
        let rules = behaviours.vanilla_rules()?;
        if !rules.has_power_info() {
            return None;
        }
        let states = world.raw_states();
        let vol = states.len();
        if vol == 0 || vol > MAX_WORLD_CELLS {
            return None;
        }
        let bounds = world.bounds();
        let (sx, _sy, sz) = bounds.size();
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

        // Pass 1: discover all active nodes, boundary sentinels, and dust cells.
        let mut cell_to_node = vec![NO_NODE; vol];
        let mut raw_nodes: Vec<(Pos, usize, CompiledCellKind)> = Vec::new();
        let mut wire_indices: Vec<(Pos, usize)> = Vec::new();
        let mut logic_count = 0usize;
        let mut piston_count = 0usize;
        let mut boundary_count = 0usize;

        for (idx, &sid) in states.iter().enumerate() {
            if sid == StateId::AIR {
                continue;
            }
            let kind = state_kinds
                .get(sid.raw() as usize)
                .copied()
                .unwrap_or(CompiledCellKind::Unregistered);
            match kind {
                CompiledCellKind::Inert => continue,
                CompiledCellKind::Unregistered => return None,
                CompiledCellKind::Wire => {
                    let pos = bounds.position_of(idx)?;
                    world.local_reader(pos)?;
                    let code = rules.wire_shape_code_of(sid);
                    if code >= 81 || !rules.has_all_wire_powers(code) {
                        return None;
                    }
                    wire_indices.push((pos, idx));
                }
                CompiledCellKind::Boundary { is_piston } => {
                    if is_piston {
                        piston_count += 1;
                        if piston_count > 4 {
                            return None;
                        }
                    }
                    boundary_count += 1;
                    if boundary_count > 512 {
                        return None;
                    }
                    let pos = bounds.position_of(idx)?;
                    world.local_reader(pos)?;
                    let nid = raw_nodes.len() as u32;
                    cell_to_node[idx] = nid;
                    raw_nodes.push((pos, idx, kind));
                }
                _ => {
                    let pos = bounds.position_of(idx)?;
                    world.local_reader(pos)?;
                    logic_count += 1;
                    let nid = raw_nodes.len() as u32;
                    cell_to_node[idx] = nid;
                    raw_nodes.push((pos, idx, kind));
                }
            }
        }

        if logic_count < 4 {
            return None;
        }

        let num_nodes = raw_nodes.len();
        let mut pos_to_node: HashMap<Pos, u32, PosBuildHasher> =
            HashMap::with_capacity_and_hasher(num_nodes, PosBuildHasher);
        for (i, &(pos, _, _)) in raw_nodes.iter().enumerate() {
            pos_to_node.insert(pos, i as u32);
        }

        // Verify all currently pending ticks target compiled logic nodes.
        let existing_pending = ticks.snapshot_scheduled();
        for entry in &existing_pending {
            let Some(&nid) = pos_to_node.get(&entry.pos) else {
                return None;
            };
            if matches!(raw_nodes[nid as usize].2, CompiledCellKind::Boundary { .. }) {
                return None;
            }
        }

        // Pass 2: partition dust cells into connected DustNets and compute
        // exact shortest attenuation distances from every driver node.
        let mut cell_to_dust_idx = vec![NO_NODE; vol];
        let mut dust_cell_net = vec![0u32; wire_indices.len()];
        let mut dust_nets: Vec<DustNetSync> = Vec::new();
        let mut dust_cells: Vec<DustCellRef> = Vec::with_capacity(wire_indices.len());
        let mut dust_cell_drivers: Vec<InEdge> = Vec::new();
        let mut node_to_nets: Vec<Vec<u32>> = vec![Vec::new(); num_nodes];

        // Helper: incoming 12-bit dust mask for wire at `base`.
        let dust_in_mask = |base: usize| -> u16 {
            let bits = |d: isize| info[states[base.wrapping_add_signed(d)].raw() as usize];
            let covered = bits(faces[1]) & INFO_CONDUCTOR != 0;
            let mut m = 0u16;
            for i in 2..6 {
                let side = bits(faces[i]);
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
        };

        let mut wire_visited = vec![0u8; vol];
        let mut bfs_q: VecDeque<usize> = VecDeque::new();
        let mut comp_cells: Vec<(usize, u16)> = Vec::new();
        let mut comp_map: HashMap<usize, u32, PosBuildHasher> =
            HashMap::with_hasher(PosBuildHasher);

        for &(_, start_widx) in &wire_indices {
            if wire_visited[start_widx] != 0 {
                continue;
            }
            comp_cells.clear();
            comp_map.clear();
            wire_visited[start_widx] = 1;
            comp_map.insert(start_widx, 0);
            comp_cells.push((start_widx, dust_in_mask(start_widx)));
            bfs_q.push_back(start_widx);

            while let Some(u_widx) = bfs_q.pop_front() {
                let in_u = comp_cells[comp_map[&u_widx] as usize].1;
                for k in 0..12 {
                    let v_widx = u_widx.wrapping_add_signed(dust_offsets[k]);
                    if wire_visited[v_widx] != 0 {
                        continue;
                    }
                    if info[states[v_widx].raw() as usize] & INFO_WIRE == 0 {
                        continue;
                    }
                    let in_v = dust_in_mask(v_widx);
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
            // Build directed outgoing adjacency within this component.
            let mut out_adj: Vec<Vec<u32>> = vec![Vec::new(); cn];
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
            let mut const_seeds: Vec<u32> = Vec::new();
            let mut driver_seeds: HashMap<u32, Vec<u32>, PosBuildHasher> =
                HashMap::with_hasher(PosBuildHasher);

            for (ci, &(widx, _)) in comp_cells.iter().enumerate() {
                for (fi, &step) in faces.iter().enumerate() {
                    let dir = ALL_DIRS[fi];
                    let side_idx = widx.wrapping_add_signed(step);
                    let side_s = states[side_idx];
                    let side_info = info[side_s.raw() as usize];
                    let toward = dir.opposite();
                    if side_info & INFO_REDSTONE_BLOCK != 0 {
                        const_seeds.push(ci as u32);
                    } else {
                        let snid = cell_to_node[side_idx];
                        if snid != NO_NODE && node_emits_weak(raw_nodes[snid as usize].2, toward) {
                            driver_seeds.entry(snid).or_default().push(ci as u32);
                        }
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
            let mut const_floor = vec![0u8; cn];
            if !const_seeds.is_empty() {
                let mut q = VecDeque::new();
                for &s in &const_seeds {
                    if const_floor[s as usize] < 15 {
                        const_floor[s as usize] = 15;
                        q.push_back(s);
                    }
                }
                while let Some(u) = q.pop_front() {
                    let next = const_floor[u as usize].saturating_sub(1);
                    if next == 0 {
                        continue;
                    }
                    for &v in &out_adj[u as usize] {
                        if next > const_floor[v as usize] {
                            const_floor[v as usize] = next;
                            if next > 1 {
                                q.push_back(v);
                            }
                        }
                    }
                }
            }

            // For each dynamic driver node, run bounded BFS (depth <= 14) to find
            // shortest attenuation distance to every reachable cell in this net.
            let mut per_cell_drivers: Vec<Vec<InEdge>> = vec![Vec::new(); cn];
            let net_id = dust_nets.len() as u32;
            let mut dist = vec![16u8; cn];
            let mut touched: Vec<u32> = Vec::new();
            let mut dq: VecDeque<u32> = VecDeque::new();

            // Sort driver keys for deterministic edge ordering.
            let mut sorted_drivers: Vec<u32> = driver_seeds.keys().copied().collect();
            sorted_drivers.sort_unstable();
            for drv in sorted_drivers {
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
                CompiledCellKind::Lever { powered: on, .. }
                | CompiledCellKind::Button { powered: on, .. } => {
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
            return None;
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
            if pinfo & INFO_REDSTONE_BLOCK != 0 {
                *floor = 15;
                return;
            }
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
            if pnid != NO_NODE && node_emits_weak(raw_nodes[pnid as usize].2, toward) {
                add_direct_node(pnid, acc);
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

        let dir_step = |d: Dir| -> isize { faces[d as usize] };

        for (nid_usize, &(pos, widx, raw_kind)) in raw_nodes.iter().enumerate() {
            let nid = nid_usize as u32;
            main_acc.clear();
            side_acc.clear();
            let mut main_floor = 0u8;
            let mut side_floor = 0u8;

            let node_kind = match raw_kind {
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
                            if pinfo & INFO_REDSTONE_BLOCK != 0 {
                                side_floor = 15;
                            } else if pinfo & INFO_WIRE != 0 {
                                // Comparator side reads dust power regardless of connection shape.
                                add_wire_cell(sidx, &mut side_floor, &mut side_acc);
                            } else {
                                let pnid = cell_to_node[sidx];
                                if pnid != NO_NODE
                                    && node_emits_strong(raw_nodes[pnid as usize].2, sdir.opposite())
                                {
                                    add_direct_node(pnid, &mut side_acc);
                                }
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
                    NodeKind::Torch { states: pair }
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
                    powered: is_on,
                    states: pair,
                    ..
                } => {
                    powered[nid_usize] = u8::from(is_on);
                    power[nid_usize] = if is_on { 15 } else { 0 };
                    NodeKind::Lever { states: pair }
                }
                CompiledCellKind::Button {
                    powered: is_on,
                    duration,
                    states: pair,
                    ..
                } => {
                    powered[nid_usize] = u8::from(is_on);
                    power[nid_usize] = if is_on { 15 } else { 0 };
                    NodeKind::Button {
                        duration,
                        states: pair,
                    }
                }
                CompiledCellKind::Boundary { is_piston } => {
                    // Connect every upstream driver within direct, conductor, wire,
                    // or piston-QC reach so any live signal reaching this block
                    // triggers a clean boundary handoff to Simulation.
                    let mut scan_centers = vec![(pos, widx)];
                    if is_piston {
                        scan_centers.push((pos.offset(Dir::Up), widx.wrapping_add_signed(layer)));
                    }
                    for (cpos, cidx) in scan_centers {
                        for dir in ALL_DIRS {
                            let npos = cpos.offset(dir);
                            let nidx = cidx.wrapping_add_signed(dir_step(dir));
                            trace_signal(npos, nidx, dir.opposite(), &mut main_floor, &mut main_acc);
                            // Also catch observers watching adjacent lamps/components.
                            let nnid = cell_to_node[nidx];
                            if nnid != NO_NODE && nnid != nid {
                                add_direct_node(nnid, &mut main_acc);
                            }
                            if cell_to_dust_idx[nidx] != NO_NODE {
                                add_wire_cell(nidx, &mut main_floor, &mut main_acc);
                            }
                        }
                    }
                    main_acc.retain(|e| e.src != nid);
                    NodeKind::Boundary
                }
                _ => unreachable!(),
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

            let is_boundary = matches!(node_kind, NodeKind::Boundary);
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
                let kind = if is_repeater {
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
                NodeKind::Lever { .. } | NodeKind::Button { .. } | NodeKind::Boundary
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
                            if qnid != NO_NODE && qnid != nid {
                                let dist = dx.abs() + dy.abs() + dz.abs();
                                let manhattan = |a: Pos, b: Pos| {
                                    (a.x - b.x).abs() + (a.y - b.y).abs() + (a.z - b.z).abs()
                                };
                                let reaches = match raw_nodes[qnid as usize].2 {
                                    CompiledCellKind::Repeater { facing, .. } => {
                                        let front = q.offset(facing.opposite());
                                        dist == 1 || manhattan(front, pos) <= 1
                                    }
                                    CompiledCellKind::Comparator { facing, .. } => {
                                        let front = q.offset(facing.opposite());
                                        manhattan(front, pos) <= 1
                                    }
                                    CompiledCellKind::Torch { .. } => dist <= 2,
                                    CompiledCellKind::Lever { attached, .. }
                                    | CompiledCellKind::Button { attached, .. } => {
                                        dist == 1 || manhattan(q.offset(attached), pos) <= 1
                                    }
                                    CompiledCellKind::Lamp { .. } => dist == 1,
                                    _ => false,
                                };
                                if reaches {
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
        }

        // Pass 3c: wire ThawCell triggers for each individual frozen (stale InWorld) dust cell.
        let manhattan = |a: Pos, b: Pos| (a.x - b.x).abs() + (a.y - b.y).abs() + (a.z - b.z).abs();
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
                                if is_metastable[qnid as usize] {
                                    frozen_cells[fid_usize].stray_nodes.push(qnid);
                                }
                                let dist = dx.abs() + dy.abs() + dz.abs();
                                let reaches = match raw_nodes[qnid as usize].2 {
                                    CompiledCellKind::Repeater { facing, .. } => {
                                        let front = q.offset(facing.opposite());
                                        dist == 1 || manhattan(front, cpos) <= 1
                                    }
                                    CompiledCellKind::Comparator { facing, .. } => {
                                        let front = q.offset(facing.opposite());
                                        manhattan(front, cpos) <= 1
                                    }
                                    CompiledCellKind::Torch { .. } => dist <= 2,
                                    CompiledCellKind::Lever { attached, .. }
                                    | CompiledCellKind::Button { attached, .. } => {
                                        dist == 1 || manhattan(q.offset(attached), cpos) <= 1
                                    }
                                    CompiledCellKind::Lamp { .. } => dist == 1,
                                    _ => false,
                                };
                                if reaches {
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
        for finfo in &mut frozen_cells {
            finfo.chain_cells.sort_unstable();
            finfo.chain_cells.dedup();
            finfo.stray_nodes.sort_unstable();
            finfo.stray_nodes.dedup();
        }

        // Flatten out_edges and node_nets into contiguous CSR arrays.
        let mut out_edges = Vec::new();
        let mut node_nets = Vec::new();
        for (i, node) in nodes.iter_mut().enumerate() {
            let list = &mut out_lists[i];
            list.sort_unstable_by_key(|e| (e.kind as u8, e.dst));
            list.dedup_by_key(|e| (e.dst, e.kind as u8));
            node.out_start = out_edges.len() as u32;
            node.out_len = list.len() as u32;
            out_edges.extend_from_slice(list);

            let nets = &mut node_to_nets[i];
            nets.sort_unstable();
            nets.dedup();
            node.net_start = node_nets.len() as u32;
            node.net_len = nets.len() as u16;
            node_nets.extend_from_slice(nets);
        }

        let total_nodes = nodes.len();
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
            overflow: BTreeMap::new(),
            next_seq: 0,
            pending_count: 0,
            due_buf: Vec::new(),
            toggles: Vec::new(),
            dirty_nodes: Vec::new(),
            dirty_node_mark: vec![0; total_nodes],
            dirty_nets: Vec::new(),
            dirty_net_mark: vec![0; num_nets],
            boundary_hits: Vec::new(),
            boundary_hit_mark: vec![0; total_nodes],
            frozen_cells,
            dust_watches,
        });

        // Import any existing torch toggles.
        for &(p, t) in toggles {
            if let Some(&nid) = engine.pos_to_node.get(&p) {
                engine.toggles.push((nid, t));
            }
        }

        // Import any existing pending ticks from `Simulation::ticks` in exact order.
        for entry in existing_pending {
            let nid = engine.pos_to_node[&entry.pos];
            engine.schedule_at(nid, entry.target, entry.priority);
        }

        Some(engine)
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
    }

    #[inline]
    fn mark_node_nets_dirty(&mut self, nid: u32) {
        let node = &self.nodes[nid as usize];
        let start = node.net_start as usize;
        let end = start + node.net_len as usize;
        for &net_id in &self.node_nets[start..end] {
            let ni = net_id as usize;
            if self.dirty_net_mark[ni] == 0 {
                self.dirty_net_mark[ni] = 1;
                self.dirty_nets.push(net_id);
            }
        }
    }

    #[inline]
    fn schedule_at(&mut self, nid: u32, target: u64, priority: TickPriority) {
        let i = nid as usize;
        if self.pending[i] != 0 {
            return;
        }
        self.pending[i] = 1;
        self.pending_count += 1;
        let entry = CompiledTick {
            node: nid,
            target,
            priority,
            seq: self.next_seq,
        };
        self.next_seq += 1;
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
    fn eval_main(&self, nid: usize) -> u8 {
        let node = &self.nodes[nid];
        let mut best = node.main_floor;
        if best == 15 {
            return 15;
        }
        let start = node.main_start as usize;
        let end = start + node.main_len as usize;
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
        let start = node.side_start as usize;
        let end = start + node.side_len as usize;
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
                    if self.boundary_hit_mark[di] == 0 {
                        self.boundary_hit_mark[di] = 1;
                        self.boundary_hits.push(self.nodes[di].pos);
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
            }
        }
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
        let net_id = self.frozen_cells[fi].net_id;
        let ni = net_id as usize;
        if self.dirty_net_mark[ni] == 0 {
            self.dirty_net_mark[ni] = 1;
            self.dirty_nets.push(net_id);
        }
        let proxy_nid = self.frozen_cells[fi].proxy_nid;
        let pi = proxy_nid as usize;
        let new_p = self.eval_main(pi);
        if new_p != self.power[pi] {
            self.power[pi] = new_p;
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
                if self.locked[i] != 0 || self.running[i] != 0 {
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
                if self.running[i] != 0 {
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
                if self.running[i] != 0 {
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
                    // Check if any boundary observer watches this lamp.
                    let node = &self.nodes[i];
                    let start = node.out_start as usize;
                    let end = start + node.out_len as usize;
                    for ei in start..end {
                        let edge = self.out_edges[ei];
                        if edge.kind == OutKind::Boundary {
                            let di = edge.dst as usize;
                            if self.boundary_hit_mark[di] == 0 {
                                self.boundary_hit_mark[di] = 1;
                                self.boundary_hits.push(self.nodes[di].pos);
                            }
                        }
                    }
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
                    self.notify_fanout(nid, now, boundary);
                }
            }
            NodeKind::Lever { .. } | NodeKind::Button { .. } | NodeKind::Boundary => {}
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
                self.schedule(nid, now, u64::from(duration), TickPriority::Normal, true);
                self.boundary_hits.is_empty()
            }
            _ => false,
        }
    }

    /// Execute one complete game tick at `now`.
    pub(crate) fn step_one(&mut self, now: u64) -> StepOutcome {
        self.due_buf.clear();
        if self.pending_count > 0 {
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
                    self.due_buf.extend(list.drain(..));
                }
            }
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
            if self.due_buf.len() > 1 {
                self.due_buf
                    .sort_unstable_by_key(|e| (e.target, e.priority, e.seq));
            }
        }

        let due_len = self.due_buf.len();
        for di in 0..due_len {
            let nid = self.due_buf[di].node;
            let i = nid as usize;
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
                        } else if !is_on {
                            self.powered[i] = 1;
                            self.power[i] = 15;
                            self.mark_node_dirty(nid);
                            self.notify_fanout(nid, now, false);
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
                        if should_on != self.powered[i] {
                            self.powered[i] = should_on;
                            self.mark_node_dirty(nid);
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
                        if recent < MAX_RECENT_TOGGLES {
                            if sup_powered {
                                self.toggles.push((nid, now));
                            }
                            let next_lit = u8::from(!sup_powered);
                            self.powered[i] = next_lit;
                            self.power[i] = if next_lit != 0 { 15 } else { 0 };
                            self.mark_node_dirty(nid);
                            self.notify_fanout(nid, now, false);
                        }
                    }
                }
                NodeKind::Lamp { .. } => {
                    if self.powered[i] != 0 && self.eval_main(i) == 0 {
                        self.powered[i] = 0;
                        self.mark_node_dirty(nid);
                    }
                }
                NodeKind::Button { .. } => {
                    if self.powered[i] != 0 {
                        self.powered[i] = 0;
                        self.power[i] = 0;
                        self.mark_node_dirty(nid);
                        self.notify_fanout(nid, now, false);
                    }
                }
                NodeKind::Lever { .. } | NodeKind::WireProxy { .. } | NodeKind::Boundary => {}
            }
            self.running[i] = 0;
        }

        if !self.toggles.is_empty() {
            let horizon = (now + 1).saturating_sub(TORCH_BURNOUT_WINDOW);
            self.toggles.retain(|&(_, t)| t >= horizon);
        }

        if !self.boundary_hits.is_empty() {
            StepOutcome::BoundaryHit
        } else {
            StepOutcome::Completed
        }
    }

    /// Take boundary positions triggered during the last step/use_block.
    pub(crate) fn take_boundary_hits(&mut self) -> Vec<Pos> {
        for &p in &self.boundary_hits {
            if let Some(&nid) = self.pos_to_node.get(&p) {
                self.boundary_hit_mark[nid as usize] = 0;
            }
        }
        std::mem::take(&mut self.boundary_hits)
    }

    /// Synchronize ONLY the dirty component states and dirty dust nets back
    /// into `world`, `comparator_out`, and `toggles`.
    pub(crate) fn sync_dirty_to_world(
        &mut self,
        world: &mut World,
        comparator_out: &mut HashMap<Pos, u8>,
        toggles: &mut Vec<(Pos, u64)>,
    ) {
        if self.dirty_nodes.is_empty() && self.dirty_nets.is_empty() {
            return;
        }
        let states = world.raw_states_mut();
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
                    pair.get(on)
                }
                NodeKind::Torch { states: pair }
                | NodeKind::Lamp { states: pair }
                | NodeKind::Lever { states: pair }
                | NodeKind::Button { states: pair, .. } => pair.get(on),
                NodeKind::WireProxy { .. } | NodeKind::Boundary => continue,
            };
            states[node.world_idx] = new_state;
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
                if best != old_p {
                    states[dc.world_idx] = self.rules.wire_state_by_code(best, dc.shape_code);
                }
            }
        }
        self.dirty_nets.clear();

        if !self.toggles.is_empty() || !toggles.is_empty() {
            toggles.clear();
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
        comparator_out: &mut HashMap<Pos, u8>,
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
            let pos = self.nodes[entry.node as usize].pos;
            let delay = entry.target.saturating_sub(now);
            ticks.schedule(pos, now, delay, entry.priority);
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
            let pos = self.nodes[entry.node as usize].pos;
            let delay = entry.target.saturating_sub(now);
            ticks.schedule(pos, now, delay, entry.priority);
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
        // Must have compiled initially AND re-entered after piston strokes settled.
        assert!(
            comp.compiled_tick_compiles() >= 2,
            "expected adaptive hybrid re-entry, got {} compiles",
            comp.compiled_tick_compiles()
        );
        assert!(comp.compiled_tick_active(), "expected compiled engine active after settle");
    }
}
