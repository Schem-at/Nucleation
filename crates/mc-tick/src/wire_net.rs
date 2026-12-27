//! Compiled wire-network collapsing for vanilla redstone dust.
//!
//! Vanilla relaxes redstone dust one cell at a time, turning a single 15->0
//! falling edge on a length-L line into O(L^2) block writes and 48*O(L^2)
//! neighbour/shape updates.
//!
//! This module lazily partitions connected dust into wire networks (`WireNet`),
//! caches their local topology, direct external source pins (`ExtPin`), and
//! active boundary listeners, and invalidates only the affected networks on
//! topology edits (ordinary wire power changes and repeater/torch/comparator/
//! lever/lamp state flips cause zero invalidations).
//!
//! - **Vanilla-exact mode (default):** Only networks proven free of watching
//!   observers/shape-watchers and non-diode/torch/lamp boundary listeners are
//!   collapsed; any locational piston/observer network falls back to the exact
//!   cell-by-cell vanilla evaluator.
//! - **Fast wire mode (`set_fast_wire(true)`):** Alternate-Current-style O(N)
//!   collapsing for all eligible wire networks, notifying watching observers
//!   and boundary pistons once with settled wire levels.

use crate::behaviour::{
    BehaviourTable, ComparatorOutputs, FLAG_INERT, FLAG_NO_NEIGHBOR, FLAG_SHAPE_WATCHES_WIRE_POWER,
    FLAG_SIMPLE_WIRE_LISTENER,
};
use crate::pos::{Dir, Pos, ALL_DIRS, UPDATE_ORDER};
use crate::state::StateId;
use crate::vanilla::{
    dir_code, VanillaRules, INFO_COMPARATOR, INFO_CONDUCTOR, INFO_FULL_CUBE, INFO_POWERED,
    INFO_SIGNAL_SOURCE, INFO_STURDY_UP, INFO_WIRE, SHIFT_EMIT_EXCEPT, SHIFT_EMIT_ONLY, SHIFT_LEVEL,
    SHIFT_STRONG_INTO,
};
use std::collections::{HashMap, VecDeque};
use std::sync::Arc;

const MAX_CELLS: usize = 16 * 1024 * 1024;
const MAX_NET_CELLS: usize = 1024;
const NON_COLLAPSIBLE: u32 = u32::MAX;
const EXACT_FALLBACK_BIT: u32 = 1u32 << 31;
const SOURCE_BIT: u32 = 1 << 21;
const WIRE_BIT: u32 = 1 << 22;

/// Statistics for wire-network compilation and collapsing.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct WireNetStats {
    /// Whether wire-net collapsing is enabled.
    pub enabled: bool,
    /// Whether opt-in fast (Alternate-Current-style) wire mode is active.
    pub fast_wire: bool,
    /// Number of wire networks compiled (including rebuilds).
    pub nets_built: u64,
    /// Number of wire networks invalidated by topology edits.
    pub invalidations: u64,
    /// Number of dust updates handled by O(N) collapsed net evaluation.
    pub collapsed_evals: u64,
    /// Number of collapsed evaluations where zero dust cells changed power.
    pub noop_evals: u64,
    /// Number of times a non-collapsible net fell back to cell-by-cell vanilla.
    pub fallbacks: u64,
}

#[derive(Default)]
pub(crate) struct WireNetCache {
    disabled: bool,
    fast_wire: bool,
    bypass: bool,
    table: Option<Box<NetTable>>,
}

impl Clone for WireNetCache {
    fn clone(&self) -> Self {
        Self {
            disabled: self.disabled,
            fast_wire: self.fast_wire,
            bypass: false,
            table: None,
        }
    }
}

impl PartialEq for WireNetCache {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

impl Eq for WireNetCache {}

struct NetCell {
    world_idx: usize,
    pos: Pos,
    shape_code: u8,
    /// Distance from the unique external source cell (`0..=15`, `16` = unreachable).
    single_src_dist: u8,
    out_start: u32,
    out_len: u8,
}

/// One pre-resolved external non-wire source cell feeding a dust cell in the net.
struct ExtPin {
    cell_idx: u16,
    world_idx: usize,
    pos: Pos,
    toward_code: u8,
    strong: bool,
}

struct NetListener {
    pos: Pos,
    from: Dir,
    /// For small nets (`n <= 64`), bit `i` means cell `i` is within Manhattan distance 2.
    watch_mask: u64,
    /// For large nets (`n > 64`), slice into `WireNet::listener_watch_cells`.
    watch_start: u32,
    watch_len: u16,
}

struct WireWakeup {
    pos: Pos,
    world_idx: usize,
    cell_idx: u16,
}

struct ShapeWatcher {
    pos: Pos,
    from: Dir,
    cell_idx: u16,
}

struct WireNet {
    cells: Vec<NetCell>,
    out_edges: Vec<u16>,
    ext_pins: Vec<ExtPin>,
    /// True when all `ext_pins` feed a single dust cell and `single_src_dist` is populated.
    single_src: bool,
    listeners: Vec<NetListener>,
    listener_watch_cells: Vec<u16>,
    /// Disconnected neighbouring dust cells within Manhattan distance 2, woken
    /// only if their own net has not yet been evaluated once (handles InWorld BUDs).
    wire_wakeups: Vec<WireWakeup>,
    shape_watchers: Vec<ShapeWatcher>,
    exact_collapsible: bool,
    /// Some dust in reach was saved with the wrong arms. Only the exact evaluator turns it, and
    /// the net is built again once it has.
    bent: bool,
    /// Set to `true` after this net has been evaluated at least once since creation.
    settled: bool,
}

pub(crate) struct NetTable {
    info: Arc<[u32]>,
    flags_ptr: usize,
    flags_len: usize,
    class: Vec<u32>,
    cell_to_net: Vec<u32>,
    nets: Vec<Option<WireNet>>,
    free_ids: Vec<u32>,
    affected: Vec<isize>,
    faces: [isize; 6],
    dust_offsets: [isize; 12],
    nets_built: u64,
    invalidations: u64,
    collapsed_evals: u64,
    noop_evals: u64,
    fallbacks: u64,
    large_wire_world: bool,
    // Reusable scratch buffers for multi-source evaluation (zero alloc).
    powers: Vec<u8>,
    changed: Vec<u8>,
    buckets: [Vec<u16>; 16],
    // Reusable scratch buffers for `build_net` (zero per-rebuild allocations).
    build_visited: HashMap<usize, u16, crate::pos::PosBuildHasher>,
    build_queue: VecDeque<(Pos, usize)>,
    build_cells_raw: Vec<(Pos, usize, u8, u16)>,
    build_out_counts: Vec<u8>,
    build_out_offsets: Vec<u32>,
}

impl NetTable {
    fn new(
        len: usize,
        row: isize,
        layer: isize,
        rules: &VanillaRules,
        table: &BehaviourTable,
        large_wire_world: bool,
    ) -> Box<Self> {
        let info = rules.power_info_arc();
        let faces = [-layer, layer, -row, row, -1, 1];
        let dust_offsets = std::array::from_fn(|i| faces[2 + i % 4] + [0, layer, -layer][i / 4]);
        let mut affected = vec![0isize];
        for d in faces {
            affected.push(d);
            for e in faces {
                affected.push(d + e);
            }
        }
        affected.sort_unstable();
        affected.dedup();

        let class = info
            .iter()
            .enumerate()
            .map(|(raw, &bits)| {
                let id = StateId(raw as u16);
                if bits & INFO_WIRE != 0 {
                    WIRE_BIT | u32::from(rules.wire_shape_code_of(id))
                } else {
                    let mut c = u32::from(
                        table.flags_of(id) & !crate::behaviour::FLAG_HOPPER_DISABLED,
                    );
                    if id == StateId::AIR {
                        c |= 1 << 16;
                    }
                    if bits & INFO_CONDUCTOR != 0 {
                        c |= 1 << 17;
                    }
                    if bits & INFO_STURDY_UP != 0 {
                        c |= 1 << 18;
                    }
                    if bits & INFO_FULL_CUBE != 0 {
                        c |= 1 << 19;
                    }
                    if bits & INFO_POWERED != 0 || bits & INFO_SIGNAL_SOURCE != 0 {
                        c |= SOURCE_BIT;
                    }
                    c
                }
            })
            .collect();

        Box::new(Self {
            info,
            flags_ptr: table.flags_slice().as_ptr() as usize,
            flags_len: table.flags_slice().len(),
            class,
            cell_to_net: vec![0; len],
            nets: Vec::new(),
            free_ids: Vec::new(),
            affected,
            faces,
            dust_offsets,
            nets_built: 0,
            invalidations: 0,
            collapsed_evals: 0,
            noop_evals: 0,
            fallbacks: 0,
            large_wire_world,
            powers: Vec::new(),
            changed: Vec::new(),
            buckets: std::array::from_fn(|_| Vec::new()),
            build_visited: HashMap::with_hasher(crate::pos::PosBuildHasher),
            build_queue: VecDeque::new(),
            build_cells_raw: Vec::new(),
            build_out_counts: Vec::new(),
            build_out_offsets: Vec::new(),
        })
    }

    #[inline]
    fn kind(&self, state: StateId) -> u32 {
        self.class.get(state.raw() as usize).copied().unwrap_or(0)
    }

    #[inline]
    fn is_settled_net(&self, world_idx: usize) -> bool {
        let raw_tag = self.cell_to_net[world_idx];
        if raw_tag == 0 || raw_tag == NON_COLLAPSIBLE {
            return false;
        }
        let tag = raw_tag & !EXACT_FALLBACK_BIT;
        self.nets[(tag - 1) as usize]
            .as_ref()
            .is_some_and(|n| n.settled)
    }

    #[cold]
    fn invalidate_at(&mut self, index: usize) {
        for &offset in &self.affected {
            let idx = index.wrapping_add_signed(offset);
            let Some(&raw_tag) = self.cell_to_net.get(idx) else {
                continue;
            };
            if raw_tag == 0 {
                continue;
            }
            if raw_tag == NON_COLLAPSIBLE {
                self.cell_to_net[idx] = 0;
                continue;
            }
            let net_id = ((raw_tag & !EXACT_FALLBACK_BIT) - 1) as usize;
            if let Some(net) = self.nets[net_id].take() {
                for cell in &net.cells {
                    self.cell_to_net[cell.world_idx] = 0;
                }
                self.free_ids.push(net_id as u32);
                self.invalidations += 1;
            }
        }
    }

    /// Compute incoming dust mask (12-bit) for an interior wire cell at `base`.
    #[inline]
    fn cell_dust_mask(&self, states: &[StateId], base: usize) -> u16 {
        let info = &self.info;
        let bits_at = |d: isize| -> u32 {
            let s = states[base.wrapping_add_signed(d)];
            info.get(s.raw() as usize).copied().unwrap_or(0)
        };
        let covered = bits_at(self.faces[1]) & INFO_CONDUCTOR != 0;
        let mut dust_mask = 0u16;
        for i in 2..6 {
            let side = bits_at(self.faces[i]);
            let solid = side & INFO_CONDUCTOR != 0;
            if side & INFO_WIRE != 0 {
                dust_mask |= 1 << (i - 2);
            }
            if !solid || !covered {
                let j = i - 2 + if solid { 4 } else { 8 };
                if bits_at(self.dust_offsets[j]) & INFO_WIRE != 0 {
                    dust_mask |= 1 << j;
                }
            }
        }
        dust_mask
    }

    fn build_net(
        &mut self,
        world: &crate::world::World,
        rules: &VanillaRules,
        table: &BehaviourTable,
        start_pos: Pos,
        start_idx: usize,
    ) -> Option<usize> {
        let states = world.raw_states();
        let mut visited = std::mem::take(&mut self.build_visited);
        let mut queue = std::mem::take(&mut self.build_queue);
        let mut cells_raw = std::mem::take(&mut self.build_cells_raw);
        let mut out_counts = std::mem::take(&mut self.build_out_counts);
        let mut out_offsets = std::mem::take(&mut self.build_out_offsets);
        visited.clear();
        queue.clear();
        cells_raw.clear();

        let check_wire = |pos: Pos, idx: usize| -> Option<u8> {
            if !world.in_sim_bounds(pos) {
                return None;
            }
            world.local_reader(pos)?;
            let s = states[idx];
            let code = rules.wire_shape_code_of(s);
            if code >= 81 || !rules.has_all_wire_powers(code) {
                return None;
            }
            Some(code)
        };

        let Some(start_code) = check_wire(start_pos, start_idx) else {
            self.cell_to_net[start_idx] = NON_COLLAPSIBLE;
            self.build_visited = visited;
            self.build_queue = queue;
            self.build_cells_raw = cells_raw;
            self.build_out_counts = out_counts;
            self.build_out_offsets = out_offsets;
            return None;
        };
        let start_in = self.cell_dust_mask(states, start_idx);
        visited.insert(start_idx, 0);
        cells_raw.push((start_pos, start_idx, start_code, start_in));
        queue.push_back((start_pos, start_idx));

        let dust_deltas: [(i32, i32, i32); 12] = [
            (0, 0, -1), (0, 0, 1), (-1, 0, 0), (1, 0, 0),
            (0, 1, -1), (0, 1, 1), (-1, 1, 0), (1, 1, 0),
            (0, -1, -1), (0, -1, 1), (-1, -1, 0), (1, -1, 0),
        ];

        while let Some((p, idx)) = queue.pop_front() {
            let in_u = cells_raw[visited[&idx] as usize].3;
            for k in 0..12 {
                let nidx = idx.wrapping_add_signed(self.dust_offsets[k]);
                if visited.contains_key(&nidx) {
                    continue;
                }
                let ns = states[nidx];
                if self.info.get(ns.raw() as usize).copied().unwrap_or(0) & INFO_WIRE == 0 {
                    continue;
                }
                let (dx, dy, dz) = dust_deltas[k];
                let np = Pos::new(p.x + dx, p.y + dy, p.z + dz);
                let Some(ncode) = check_wire(np, nidx) else {
                    for &(_, cidx, _, _) in &cells_raw {
                        self.cell_to_net[cidx] = NON_COLLAPSIBLE;
                    }
                    self.build_visited = visited;
                    self.build_queue = queue;
                    self.build_cells_raw = cells_raw;
                    self.build_out_counts = out_counts;
                    self.build_out_offsets = out_offsets;
                    return None;
                };
                let in_v = self.cell_dust_mask(states, nidx);
                let u_reads_v = (in_u & (1 << k)) != 0;
                let rev_k = match k {
                    0 => 1, 1 => 0, 2 => 3, 3 => 2,
                    4 => 9, 5 => 8, 6 => 11, 7 => 10,
                    8 => 5, 9 => 4, 10 => 7, 11 => 6,
                    _ => unreachable!(),
                };
                let v_reads_u = (in_v & (1 << rev_k)) != 0;
                if !u_reads_v && !v_reads_u {
                    continue;
                }
                if cells_raw.len() >= MAX_NET_CELLS {
                    for &(_, cidx, _, _) in &cells_raw {
                        self.cell_to_net[cidx] = NON_COLLAPSIBLE;
                    }
                    self.build_visited = visited;
                    self.build_queue = queue;
                    self.build_cells_raw = cells_raw;
                    self.build_out_counts = out_counts;
                    self.build_out_offsets = out_offsets;
                    return None;
                }
                let new_id = cells_raw.len() as u16;
                visited.insert(nidx, new_id);
                cells_raw.push((np, nidx, ncode, in_v));
                queue.push_back((np, nidx));
            }
        }

        // Zero-allocation flat CSR construction (eliminates `n` heap Vecs per rebuild!).
        let n = cells_raw.len();
        out_counts.clear();
        out_counts.resize(n, 0);
        let mut total_out_edges = 0usize;
        for &(_, widx, _, in_mask) in &cells_raw {
            let mut m = in_mask;
            while m != 0 {
                let k = m.trailing_zeros() as usize;
                m &= m - 1;
                let uidx = widx.wrapping_add_signed(self.dust_offsets[k]);
                if let Some(&u_id) = visited.get(&uidx) {
                    out_counts[u_id as usize] += 1;
                    total_out_edges += 1;
                }
            }
        }
        out_offsets.clear();
        out_offsets.reserve(n);
        let mut cursor = 0u32;
        for &c in &out_counts {
            out_offsets.push(cursor);
            cursor += u32::from(c);
        }
        let mut out_edges = vec![0u16; total_out_edges];
        // Second pass fills `out_edges` using `out_offsets` as write cursors, then resets.
        for (v_idx, &(_, widx, _, in_mask)) in cells_raw.iter().enumerate() {
            let mut m = in_mask;
            while m != 0 {
                let k = m.trailing_zeros() as usize;
                m &= m - 1;
                let uidx = widx.wrapping_add_signed(self.dust_offsets[k]);
                if let Some(&u_id) = visited.get(&uidx) {
                    let pos = out_offsets[u_id as usize] as usize;
                    out_edges[pos] = v_idx as u16;
                    out_offsets[u_id as usize] = (pos + 1) as u32;
                }
            }
        }

        let is_source_bits = |b: u32| {
            b & INFO_POWERED != 0 || (b & INFO_WIRE == 0 && b & INFO_SIGNAL_SOURCE != 0)
        };
        let mut ext_pins = Vec::new();
        let mut unique_ext_cell: Option<u16> = None;
        let mut multi_ext_cells = false;
        let mut cells = Vec::with_capacity(n);

        for (i, &(pos, world_idx, shape_code, _)) in cells_raw.iter().enumerate() {
            let out_len = out_counts[i];
            let out_start = out_offsets[i] - u32::from(out_len);

            // Pre-resolve every direct and through-conductor external source pin.
            let pins_before = ext_pins.len();
            for (fi, &step) in self.faces.iter().enumerate() {
                let dir = ALL_DIRS[fi];
                let side_idx = world_idx.wrapping_add_signed(step);
                let side_bits = self
                    .info
                    .get(states[side_idx].raw() as usize)
                    .copied()
                    .unwrap_or(0);
                let side_pos = pos.offset(dir);
                if is_source_bits(side_bits) {
                    ext_pins.push(ExtPin {
                        cell_idx: i as u16,
                        world_idx: side_idx,
                        pos: side_pos,
                        toward_code: dir_code(dir.opposite()) as u8,
                        strong: false,
                    });
                }
                if side_bits & INFO_CONDUCTOR != 0 {
                    for (sfi, &sstep) in self.faces.iter().enumerate() {
                        let sdir = ALL_DIRS[sfi];
                        let src_idx = side_idx.wrapping_add_signed(sstep);
                        let src_bits = self
                            .info
                            .get(states[src_idx].raw() as usize)
                            .copied()
                            .unwrap_or(0);
                        if is_source_bits(src_bits) {
                            ext_pins.push(ExtPin {
                                cell_idx: i as u16,
                                world_idx: src_idx,
                                pos: side_pos.offset(sdir),
                                toward_code: dir_code(sdir.opposite()) as u8,
                                strong: true,
                            });
                        }
                    }
                }
            }
            if ext_pins.len() > pins_before {
                match unique_ext_cell {
                    None => unique_ext_cell = Some(i as u16),
                    Some(_) => multi_ext_cells = true,
                }
            }

            cells.push(NetCell {
                world_idx,
                pos,
                shape_code,
                single_src_dist: 16,
                out_start,
                out_len,
            });
        }

        let single_src = !multi_ext_cells && unique_ext_cell.is_some();
        if single_src {
            let src = unique_ext_cell.unwrap() as usize;
            cells[src].single_src_dist = 0;
            let mut bfs = VecDeque::new();
            bfs.push_back(src);
            while let Some(u) = bfs.pop_front() {
                let d = cells[u].single_src_dist;
                if d >= 15 {
                    continue;
                }
                let start = cells[u].out_start as usize;
                let end = start + cells[u].out_len as usize;
                for &v in &out_edges[start..end] {
                    let vi = v as usize;
                    if cells[vi].single_src_dist > d + 1 {
                        cells[vi].single_src_dist = d + 1;
                        bfs.push_back(vi);
                    }
                }
            }
        }

        // Discover active boundary listeners, disconnected wire wakeups, and shape watchers.
        let mut has_shape_watcher = false;
        let mut bent = false;
        let mut has_non_simple_listener = false;
        let mut shape_watchers = Vec::new();
        let mut wire_wakeups = Vec::new();
        let mut wire_wakeup_seen: HashMap<(usize, u16), (), crate::pos::PosBuildHasher> =
            HashMap::with_hasher(crate::pos::PosBuildHasher);
        let mut listener_map: HashMap<Pos, usize, crate::pos::PosBuildHasher> =
            HashMap::with_hasher(crate::pos::PosBuildHasher);
        let mut listeners_raw: Vec<(Pos, Dir, u64, Vec<u16>)> = Vec::new();
        let mut real_readers = 0usize;
        let small_net = n <= 64;

        let reads_this_net = |tidx: usize, s: StateId| -> bool {
            let cell_or_cond = |idx: usize| -> bool {
                if visited.contains_key(&idx) {
                    return true;
                }
                let si = self.info.get(states[idx].raw() as usize).copied().unwrap_or(0);
                if si & INFO_CONDUCTOR != 0 {
                    for &fstep in &self.faces {
                        if visited.contains_key(&idx.wrapping_add_signed(fstep)) {
                            return true;
                        }
                    }
                }
                false
            };
            match table.classify_for_compiled(s) {
                crate::behaviour::CompiledCellKind::Lamp { .. } => false,
                crate::behaviour::CompiledCellKind::Torch { attached, .. } => {
                    cell_or_cond(tidx.wrapping_add_signed(self.faces[attached as usize]))
                }
                crate::behaviour::CompiledCellKind::Repeater { facing, .. } => {
                    cell_or_cond(tidx.wrapping_add_signed(self.faces[facing as usize]))
                }
                crate::behaviour::CompiledCellKind::Comparator { facing, .. } => {
                    if cell_or_cond(tidx.wrapping_add_signed(self.faces[facing as usize])) {
                        return true;
                    }
                    let perps = match facing {
                        Dir::North | Dir::South => [Dir::East, Dir::West],
                        _ => [Dir::North, Dir::South],
                    };
                    perps
                        .into_iter()
                        .any(|d| visited.contains_key(&tidx.wrapping_add_signed(self.faces[d as usize])))
                }
                _ => true,
            }
        };

        for (ci, cell) in cells.iter().enumerate() {
            let base = cell.world_idx;
            let bit = if small_net { 1u64 << ci } else { 0 };
            bent = bent || crate::wire::turns_dust_vanilla(rules, world, cell.pos);
            for (fi, &step) in self.faces.iter().enumerate() {
                let s = states[base.wrapping_add_signed(step)];
                if s == StateId::AIR {
                    continue;
                }
                let fl = table.flags_of(s);
                if fl == 0 {
                    for c in &cells {
                        self.cell_to_net[c.world_idx] = NON_COLLAPSIBLE;
                    }
                    return None;
                }
                if fl & FLAG_SHAPE_WATCHES_WIRE_POWER != 0 {
                    has_shape_watcher = true;
                    let dir = ALL_DIRS[fi];
                    shape_watchers.push(ShapeWatcher {
                        pos: cell.pos.offset(dir),
                        from: dir.opposite(),
                        cell_idx: ci as u16,
                    });
                }
            }

            let mut centers = [(cell.pos, base); 7];
            for fi in 0..6 {
                let dir = ALL_DIRS[fi];
                centers[fi + 1] = (cell.pos.offset(dir), base.wrapping_add_signed(self.faces[fi]));
            }
            let update_steps = [
                self.faces[4], // West
                self.faces[5], // East
                self.faces[0], // Down
                self.faces[1], // Up
                self.faces[2], // North
                self.faces[3], // South
            ];
            for &(cpos, cidx) in &centers {
                for (ui, &ustep) in update_steps.iter().enumerate() {
                    let tidx = cidx.wrapping_add_signed(ustep);
                    let s = states[tidx];
                    if s == StateId::AIR {
                        continue;
                    }
                    if visited.contains_key(&tidx) {
                        continue;
                    }
                    let is_other_wire =
                        self.info.get(s.raw() as usize).copied().unwrap_or(0) & INFO_WIRE != 0;
                    if is_other_wire {
                        if wire_wakeup_seen.insert((tidx, ci as u16), ()).is_none() {
                            wire_wakeups.push(WireWakeup {
                                pos: cpos.offset(UPDATE_ORDER[ui]),
                                world_idx: tidx,
                                cell_idx: ci as u16,
                            });
                        }
                        continue;
                    }
                    let fl = table.flags_of(s);
                    if fl == 0 {
                        for c in &cells {
                            self.cell_to_net[c.world_idx] = NON_COLLAPSIBLE;
                        }
                        return None;
                    }
                    if fl & (FLAG_INERT | FLAG_NO_NEIGHBOR) != 0 {
                        continue;
                    }
                    let is_lamp = table.is_vanilla_lamp(s);
                    if fl & FLAG_SIMPLE_WIRE_LISTENER == 0 {
                        has_non_simple_listener = true;
                    } else if is_lamp {
                        if let Some((lbase, lrow, llayer)) =
                            world.interior_neighbors_base(cpos.offset(UPDATE_ORDER[ui]))
                        {
                            for lstep in [-1, 1, -lrow, lrow, -llayer, llayer] {
                                let ls = states[lbase.wrapping_add_signed(lstep)];
                                if ls != StateId::AIR
                                    && table.flags_of(ls) & FLAG_SHAPE_WATCHES_WIRE_POWER != 0
                                {
                                    has_non_simple_listener = true;
                                }
                            }
                        } else {
                            has_non_simple_listener = true;
                        }
                    }
                    let dir = UPDATE_ORDER[ui];
                    let tpos = cpos.offset(dir);
                    if let Some(&li) = listener_map.get(&tpos) {
                        if small_net {
                            listeners_raw[li].2 |= bit;
                        } else if listeners_raw[li].3.last().copied() != Some(ci as u16) {
                            listeners_raw[li].3.push(ci as u16);
                        }
                    } else {
                        let li = listeners_raw.len();
                        listener_map.insert(tpos, li);
                        if !is_lamp && reads_this_net(tidx, s) {
                            real_readers += 1;
                        }
                        let watch_vec = if small_net { Vec::new() } else { vec![ci as u16] };
                        listeners_raw.push((tpos, dir.opposite(), bit, watch_vec));
                    }
                }
            }
        }

        let mut listener_watch_cells = Vec::new();
        let mut listeners: Vec<NetListener> = listeners_raw
            .into_iter()
            .map(|(pos, from, watch_mask, watch_vec)| {
                let watch_start = listener_watch_cells.len() as u32;
                let watch_len = watch_vec.len() as u16;
                listener_watch_cells.extend_from_slice(&watch_vec);
                NetListener {
                    pos,
                    from,
                    watch_mask,
                    watch_start,
                    watch_len,
                }
            })
            .collect();

        if single_src && small_net && n > 1 && listeners.len() > 1 {
            listeners.sort_by_key(|l| {
                let mut best = 255u8;
                let mut m = l.watch_mask;
                while m != 0 {
                    let ci = m.trailing_zeros() as usize;
                    m &= m - 1;
                    best = best.min(cells[ci].single_src_dist);
                }
                (best, l.pos.y, l.pos.z, l.pos.x)
            });
        }

        // A net is provably order-equivalent to vanilla cell-by-cell relaxation
        // when it has no shape watchers (observers), no non-simple listeners
        // (pistons/hoppers), and either is a single-cell wire (preserving exact
        // `centers × UPDATE_ORDER`) or has at most one active reader.
        // Opt-in `fast_wire` (Alternate-Current mode) collapses multi-reader nets too.
        let exact_collapsible = !bent
            && !has_shape_watcher
            && !has_non_simple_listener
            && (n == 1 || real_readers <= 1);
        let net = WireNet {
            cells,
            out_edges,
            ext_pins,
            single_src,
            listeners,
            listener_watch_cells,
            wire_wakeups,
            shape_watchers,
            exact_collapsible,
            bent,
            settled: false,
        };
        let net_id = if let Some(free) = self.free_ids.pop() {
            self.nets[free as usize] = Some(net);
            free as usize
        } else {
            let id = self.nets.len();
            self.nets.push(Some(net));
            id
        };
        let tag = ((net_id as u32) + 1) | if exact_collapsible { 0 } else { EXACT_FALLBACK_BIT };
        for c in &self.nets[net_id].as_ref().unwrap().cells {
            self.cell_to_net[c.world_idx] = tag;
        }
        self.nets_built += 1;
        self.build_visited = visited;
        self.build_queue = queue;
        self.build_cells_raw = cells_raw;
        self.build_out_counts = out_counts;
        self.build_out_offsets = out_offsets;
        Some(net_id)
    }
}

impl WireNetCache {
    pub(crate) fn stats(&self) -> WireNetStats {
        let mut s = WireNetStats {
            enabled: !self.disabled,
            fast_wire: self.fast_wire,
            ..Default::default()
        };
        if let Some(t) = &self.table {
            s.nets_built = t.nets_built;
            s.invalidations = t.invalidations;
            s.collapsed_evals = t.collapsed_evals;
            s.noop_evals = t.noop_evals;
            s.fallbacks = t.fallbacks;
        }
        s
    }

    pub(crate) fn clear(&mut self) {
        self.table = None;
        self.bypass = false;
    }

    pub(crate) fn set_enabled(&mut self, enabled: bool) {
        self.disabled = !enabled;
        self.bypass = false;
        if !enabled {
            self.clear();
        }
    }

    pub(crate) fn set_fast_wire(&mut self, enabled: bool) {
        self.fast_wire = enabled;
        self.bypass = false;
    }

    pub(crate) fn fast_wire(&self) -> bool {
        self.fast_wire
    }

    #[inline(always)]
    pub(crate) fn should_try(&self) -> bool {
        (!self.disabled && !self.bypass) || self.fast_wire
    }

    #[inline]
    pub(crate) fn bypassed(&self) -> bool {
        self.bypass
    }

    #[inline]
    pub(crate) fn set_bypass(&mut self) {
        self.bypass = true;
        self.table = None;
    }

    #[inline(always)]
    pub(crate) fn is_exact_fallback(&mut self, base: usize) -> bool {
        if let Some(t) = self.table.as_mut() {
            let tag = t.cell_to_net.get(base).copied().unwrap_or(0);
            if tag != NON_COLLAPSIBLE && (tag & EXACT_FALLBACK_BIT) != 0 {
                t.fallbacks += 1;
                return true;
            }
        }
        false
    }

    #[inline]
    pub(crate) fn take_table(&mut self) -> Option<Box<NetTable>> {
        self.table.take()
    }

    #[inline]
    pub(crate) fn restore_table(&mut self, table: Box<NetTable>) {
        self.table = Some(table);
    }

    #[inline]
    pub(crate) fn changed(&mut self, index: usize, old: StateId, new: StateId) {
        if self.bypass {
            return;
        }
        if let Some(t) = self.table.as_mut() {
            if t.kind(old) != t.kind(new) {
                t.invalidate_at(index);
                if !self.fast_wire
                    && !t.large_wire_world
                    && t.invalidations > 32
                    && t.collapsed_evals * 2 <= t.fallbacks
                {
                    self.bypass = true;
                    self.table = None;
                }
            }
        }
    }
}

#[inline(always)]
fn read_ext_pin(
    pin: &ExtPin,
    states: &[StateId],
    info: &[u32],
    outputs: &ComparatorOutputs,
) -> u8 {
    let bits = info[states[pin.world_idx].raw() as usize];
    if bits & INFO_POWERED == 0 {
        return 0;
    }
    let tc = u32::from(pin.toward_code);
    if pin.strong && ((bits >> SHIFT_STRONG_INTO) & 7) != tc {
        return 0;
    }
    let only = (bits >> SHIFT_EMIT_ONLY) & 7;
    let except = (bits >> SHIFT_EMIT_EXCEPT) & 7;
    if (only == 0 || only == tc) && (except == 0 || except != tc) {
        if bits & INFO_COMPARATOR != 0 {
            outputs.get(&pin.pos).copied().unwrap_or(0)
        } else {
            ((bits >> SHIFT_LEVEL) & 15) as u8
        }
    } else {
        0
    }
}

/// Attempt to handle a wire neighbour update at `pos` by collapsing its entire
/// connected dust network in O(N). Returns `true` if handled, `false` to fall
/// back to cell-by-cell vanilla relaxation.
pub(crate) fn try_collapse(
    rules: &VanillaRules,
    ctx: &mut crate::behaviour::TickCtx<'_>,
    pos: Pos,
) -> bool {
    if ctx.boundary || ctx.world.is_hybrid_tracking() {
        return false;
    }
    let Some(table) = ctx.behaviours else {
        return false;
    };
    if table.has_custom || !rules.has_power_info() {
        return false;
    }
    let world_len = ctx.world.raw_states().len();
    if world_len > MAX_CELLS {
        return false;
    }
    let Some((base, row, layer)) = ctx.world.interior_wire_net_base(pos) else {
        return false;
    };
    let fast_wire = ctx.world.fast_wire();
    if !fast_wire
        && (ctx.world.wire_nets_bypassed() || ctx.world.wire_net_is_exact_fallback(base)) {
            return false;
        }
    if !ctx.world.wire_nets_enabled() && !fast_wire {
        return false;
    }

    let mut net_table = match ctx.world.take_wire_net_table() {
        Some(t)
            if Arc::ptr_eq(&t.info, &rules.power_info_arc())
                && t.flags_ptr == table.flags_slice().as_ptr() as usize
                && t.flags_len == table.flags_slice().len()
                && t.cell_to_net.len() == world_len =>
        {
            t
        }
        _ => {
            // Fast zero-allocation pre-check in vanilla-exact mode: piston-dominated
            // contraptions (doors, bombers) invalidate or fall back on wire nets
            // anyway, so bypass before allocating the world-sized NetTable.
            // Large redstone circuits with lots of static dust (e.g. CPUs/Sudoku
            // with thousands of wires and a handful of utility pistons) benefit
            // hugely from collapsing their static dust nets.
            let mut large_wire_world = false;
            if !fast_wire {
                let (pistons, wires) =
                    if let Some(counts) = ctx.world.initial_piston_wire_counts(table.chunk_meta_version()) {
                        counts
                    } else {
                        let flags = table.flags_slice();
                        let pinfo = rules.power_info_slice();
                        let mut pistons = 0usize;
                        let mut wires = 0usize;
                        ctx.world.for_each_non_air_state(|_, sid| {
                            let raw = sid.raw() as usize;
                            if flags.get(raw).copied().unwrap_or(0)
                                & crate::behaviour::FLAG_PISTON
                                != 0
                            {
                                pistons += 1;
                            } else if pinfo.get(raw).copied().unwrap_or(0) & INFO_WIRE != 0 {
                                wires += 1;
                            }
                        });
                        (pistons, wires)
                    };
                if pistons > 8 && wires < pistons * 16 {
                    ctx.world.set_wire_nets_bypass();
                    return false;
                }
                if wires >= 1024 {
                    large_wire_world = true;
                }
            }
            NetTable::new(world_len, row, layer, rules, table, large_wire_world)
        }
    };

    let mut raw_tag = net_table.cell_to_net[base];
    if raw_tag == 0 {
        if let Some(net_id) = net_table.build_net(ctx.world, rules, table, pos, base) {
            raw_tag = net_table.cell_to_net[base];
            let _ = net_id;
        } else {
            net_table.fallbacks += 1;
            ctx.world.restore_wire_net_table(net_table);
            return false;
        }
    }
    if raw_tag == NON_COLLAPSIBLE {
        net_table.fallbacks += 1;
        if !fast_wire
            && !net_table.large_wire_world
            && net_table.invalidations > 32
            && net_table.collapsed_evals * 2 <= net_table.fallbacks
        {
            ctx.world.set_wire_nets_bypass();
        } else {
            ctx.world.restore_wire_net_table(net_table);
        }
        return false;
    }

    let net_id = ((raw_tag & !EXACT_FALLBACK_BIT) - 1) as usize;
    let Some(net) = net_table.nets[net_id].as_ref() else {
        net_table.fallbacks += 1;
        ctx.world.restore_wire_net_table(net_table);
        return false;
    };
    if net.bent || (!net.exact_collapsible && !fast_wire) {
        net_table.fallbacks += 1;
        ctx.world.restore_wire_net_table(net_table);
        return false;
    }

    let n = net.cells.len();
    net_table.powers.clear();
    net_table.powers.resize(n, 0);

    let info = &net_table.info;
    // 1. Evaluate pre-resolved external source pins and propagate settled levels
    //    in O(N) using an immutable world view (no memo invalidation on no-ops).
    {
        let states = ctx.world.raw_states();
        if net.ext_pins.is_empty() {
            // All zeroes already.
        } else if net.single_src {
            let mut p = 0u8;
            for pin in &net.ext_pins {
                p = p.max(read_ext_pin(pin, states, info, ctx.comparator_out));
                if p == 15 {
                    break;
                }
            }
            if p > 0 {
                for (i, cell) in net.cells.iter().enumerate() {
                    net_table.powers[i] = p.saturating_sub(cell.single_src_dist);
                }
            }
        } else {
            for b in &mut net_table.buckets {
                b.clear();
            }
            for pin in &net.ext_pins {
                let p = read_ext_pin(pin, states, info, ctx.comparator_out);
                if p > 0 {
                    let ci = pin.cell_idx as usize;
                    if p > net_table.powers[ci] {
                        net_table.powers[ci] = p;
                        if p > 1 {
                            net_table.buckets[p as usize].push(pin.cell_idx);
                        }
                    }
                }
            }
            for lvl in (2..=15usize).rev() {
                let next_lvl = (lvl - 1) as u8;
                let mut bi = 0;
                while bi < net_table.buckets[lvl].len() {
                    let u = net_table.buckets[lvl][bi] as usize;
                    bi += 1;
                    if net_table.powers[u] > lvl as u8 {
                        continue;
                    }
                    let cell = &net.cells[u];
                    let start = cell.out_start as usize;
                    let end = start + cell.out_len as usize;
                    for &v in &net.out_edges[start..end] {
                        let vi = v as usize;
                        if next_lvl > net_table.powers[vi] {
                            net_table.powers[vi] = next_lvl;
                            if next_lvl > 1 {
                                net_table.buckets[next_lvl as usize].push(v);
                            }
                        }
                    }
                }
            }
        }

        // Before the net has settled, if the trigger cell itself doesn't change power,
        // vanilla returns immediately without waking distant stale cells on a long bus.
        if !fast_wire && !net.settled {
            if let Some((ti, _)) = net.cells.iter().enumerate().find(|(_, c)| c.world_idx == base) {
                let old_p = ((info[states[base].raw() as usize] >> SHIFT_LEVEL) & 15) as u8;
                if old_p == net_table.powers[ti] {
                    net_table.collapsed_evals += 1;
                    net_table.noop_evals += 1;
                    ctx.world.restore_wire_net_table(net_table);
                    return true;
                }
            }
        }
    }

    // 2. Write changed dust power levels straight into world storage.
    let small_net = n <= 64;
    let mut changed_mask = 0u64;
    let mut any_changed = false;
    let mut any_bool_changed = false;
    if !small_net {
        net_table.changed.clear();
        net_table.changed.resize(n, 0);
    }
    {
        let (states, dirty_pages, power_chunks, min_pos, pcx, pc_layer) =
            ctx.world.raw_states_and_dirty_wire_mut();
        let track_dirty = !dirty_pages.is_empty();
        let track_power = !power_chunks.is_empty();
        for (i, cell) in net.cells.iter().enumerate() {
            let old_state = states[cell.world_idx];
            let old_p = ((info[old_state.raw() as usize] >> SHIFT_LEVEL) & 15) as u8;
            let new_p = net_table.powers[i];
            if new_p != old_p {
                let new_state = rules.wire_state_by_code(new_p, cell.shape_code);
                states[cell.world_idx] = new_state;
                if (old_p == 0) != (new_p == 0) {
                    any_bool_changed = true;
                    if track_power {
                        let cx = ((cell.pos.x - min_pos.x) as usize) >> 2;
                        let cy = ((cell.pos.y - min_pos.y) as usize) >> 2;
                        let cz = ((cell.pos.z - min_pos.z) as usize) >> 2;
                        let pidx = cy * pc_layer + cz * pcx + cx;
                        if new_p != 0 {
                            power_chunks[pidx] = power_chunks[pidx].wrapping_add(0x0100);
                        } else {
                            power_chunks[pidx] = power_chunks[pidx].wrapping_sub(0x0100);
                        }
                    }
                }
                if track_dirty {
                    dirty_pages[cell.world_idx >> 14] |= 1u64 << ((cell.world_idx >> 8) & 63);
                }
                any_changed = true;
                if small_net {
                    changed_mask |= 1u64 << i;
                } else {
                    net_table.changed[i] = 1;
                }
            }
        }
    }

    net_table.collapsed_evals += 1;
    if !any_changed {
        net_table.noop_evals += 1;
        if let Some(net_mut) = net_table.nets[net_id].as_mut() {
            net_mut.settled = true;
        }
        ctx.world.restore_wire_net_table(net_table);
        return true;
    }
    // Wire power-only writes only affect state_gen (and bool_power_gen when crossing 0), never non_wire_gen!
    if any_bool_changed {
        ctx.world.bump_state_and_bool_gen();
    } else {
        ctx.world.bump_state_gen();
    }

    // 3. Notify watching observers (in fast_wire mode), affected boundary listeners,
    //    and any unsettled neighbouring disconnected wire nets.
    if fast_wire && !net.shape_watchers.is_empty() {
        for w in &net.shape_watchers {
            let ci = w.cell_idx as usize;
            let did_change = if small_net {
                changed_mask & (1u64 << ci) != 0
            } else {
                net_table.changed[ci] != 0
            };
            if did_change {
                ctx.enqueue_shape_one(w.pos, w.from);
            }
        }
    }
    for listener in &net.listeners {
        let hit = if small_net {
            changed_mask & listener.watch_mask != 0
        } else {
            let start = listener.watch_start as usize;
            let end = start + listener.watch_len as usize;
            net.listener_watch_cells[start..end]
                .iter()
                .any(|&ci| net_table.changed[ci as usize] != 0)
        };
        if hit {
            ctx.notify(listener.pos, listener.from);
        }
    }
    if !net.wire_wakeups.is_empty() {
        for w in &net.wire_wakeups {
            let ci = w.cell_idx as usize;
            let did_change = if small_net {
                changed_mask & (1u64 << ci) != 0
            } else {
                net_table.changed[ci] != 0
            };
            if did_change && !net_table.is_settled_net(w.world_idx) {
                ctx.notify(w.pos, Dir::Up);
            }
        }
    }

    if let Some(net_mut) = net_table.nets[net_id].as_mut() {
        net_mut.settled = true;
    }
    ctx.world.restore_wire_net_table(net_table);
    true
}

#[cfg(test)]
mod tests {
    use crate::pos::{Bounds, Pos};
    use crate::{intern_companions, register_all, Simulation};

    fn make_sim(blocks: &[(Pos, &str)]) -> Simulation {
        let mut sim = Simulation::new(Bounds::new(Pos::new(-4, -4, -4), Pos::new(24, 10, 12)));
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
    fn wire_net_vanilla_exact_and_invalidation() {
        // Lever -> 12-block dust line -> lamp (single listener: collapses in default mode).
        let mut blocks = Vec::new();
        for x in 0..=15 {
            blocks.push((Pos::new(x, 0, 2), "minecraft:stone"));
        }
        blocks.push((Pos::new(0, 1, 2), "minecraft:lever[face=floor,facing=north,powered=false]"));
        for x in 1..=12 {
            blocks.push((
                Pos::new(x, 1, 2),
                "minecraft:redstone_wire[east=side,north=none,power=0,south=none,west=side]",
            ));
        }
        blocks.push((Pos::new(13, 1, 2), "minecraft:redstone_lamp[lit=false]"));

        let mut plain = make_sim(&blocks);
        let mut net = make_sim(&blocks);
        plain.world_mut().set_live_wire_plans(false);
        net.world_mut().set_live_wire_plans(true);
        // Place a dummy piston far away (or use_block + step) and verify parity + invalidation.
        plain.use_block(Pos::new(0, 1, 2));
        net.use_block(Pos::new(0, 1, 2));
        for _ in 0..10 {
            plain.step();
            net.step();
            assert!(plain.world() == net.world());
        }
        // Cut the wire in the middle and verify invalidation matches vanilla.
        let air = plain.registry().get("minecraft:air").unwrap();
        plain.place_block(Pos::new(6, 1, 2), air);
        net.place_block(Pos::new(6, 1, 2), air);
        for _ in 0..10 {
            plain.step();
            net.step();
            assert!(plain.world() == net.world());
        }
        assert!(plain
            .registry()
            .descriptor(plain.world().get(Pos::new(13, 1, 2)))
            .unwrap()
            .contains("lit=false"));
    }

    #[test]
    fn fast_wire_collapses_observer_and_piston_nets() {
        let mut blocks = Vec::new();
        for x in 0..=8 {
            blocks.push((Pos::new(x, 0, 2), "minecraft:stone"));
        }
        blocks.push((Pos::new(0, 1, 2), "minecraft:lever[face=floor,facing=north,powered=false]"));
        for x in 1..=5 {
            blocks.push((
                Pos::new(x, 1, 2),
                "minecraft:redstone_wire[east=side,north=none,power=0,south=none,west=side]",
            ));
        }
        blocks.push((Pos::new(6, 1, 2), "minecraft:piston[extended=false,facing=east]"));
        blocks.push((Pos::new(3, 1, 3), "minecraft:observer[facing=north,powered=false]"));

        let mut sim = make_sim(&blocks);
        sim.world_mut().set_fast_wire(true);
        sim.use_block(Pos::new(0, 1, 2));
        sim.run(10);
        assert!(sim
            .registry()
            .descriptor(sim.world().get(Pos::new(6, 1, 2)))
            .unwrap()
            .contains("extended=true"));
        assert!(sim.world().wire_net_stats().fast_wire);
    }
}
