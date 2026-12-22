//! Block storage for the simulated region.
//!
//! Dense `Vec<StateId>` over a bounded region: reads and writes are index
//! arithmetic, and a snapshot is a `clone`. At the scale this runs at — a piston
//! door is a few thousand blocks, a 128³ region is 4 MB — copying the whole
//! buffer to checkpoint is cheaper in both time and complexity than any
//! structural-sharing scheme. Reach for something cleverer only when a
//! measurement demands it.

use crate::pos::{Bounds, Dir, Pos};
use crate::state::StateId;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

const MEMO_SLOTS: usize = 1024;
const MEMO_MASK: usize = MEMO_SLOTS - 1;
const ANALOG_MEMO_SLOTS: usize = 4096;
const ANALOG_MEMO_MASK: usize = ANALOG_MEMO_SLOTS - 1;
const GEN_MASK: u64 = 0x0FFF_FFFF;

/// Generation-stamped L1-resident direct-mapped memo tables for pure read-only
/// queries (`block_signal` and `piston_is_powered`).
///
/// Uses relaxed `AtomicU64` loads/stores (single plain `ldr`/`str` on ARM64 and
/// x86-64) so `World` stays `Send + Sync` with zero locking and zero clearing on
/// writes: bumping `state_gen` / `non_wire_gen` invalidates stale entries in O(1).
struct SignalMemo {
    /// Identity of the `VanillaRules::power_info` table these entries belong to.
    rules_ptr: AtomicUsize,
    /// Entry layout: `(val: u4) << 60 | (gen28: u28) << 32 | (world_idx: u32)`.
    block_signal: Box<[AtomicU64; MEMO_SLOTS]>,
    /// Entry layout: `(powered: u1) << 60 | (gen28: u28) << 32 | ((world_idx << 3) | facing)`.
    piston_powered: Box<[AtomicU64; MEMO_SLOTS]>,
    /// Entry layout: `(signal: u4) << 60 | (inv_gen: u19) << 41 | (state: u16) << 25 | (world_idx: u25)`.
    analog_signal: Box<[AtomicU64; ANALOG_MEMO_SLOTS]>,
}

impl Default for SignalMemo {
    fn default() -> Self {
        Self {
            rules_ptr: AtomicUsize::new(0),
            block_signal: Box::new(std::array::from_fn(|_| AtomicU64::new(0))),
            piston_powered: Box::new(std::array::from_fn(|_| AtomicU64::new(0))),
            analog_signal: Box::new(std::array::from_fn(|_| AtomicU64::new(0))),
        }
    }
}

impl Clone for SignalMemo {
    fn clone(&self) -> Self {
        Self::default()
    }
}

impl PartialEq for SignalMemo {
    fn eq(&self, _other: &Self) -> bool {
        true
    }
}

impl Eq for SignalMemo {}

impl SignalMemo {
    fn clear_block_signal(&self) {
        for slot in self.block_signal.iter() {
            slot.store(0, Ordering::Relaxed);
        }
    }

    fn clear_piston(&self) {
        for slot in self.piston_powered.iter() {
            slot.store(0, Ordering::Relaxed);
        }
    }

    fn clear_analog(&self) {
        for slot in self.analog_signal.iter() {
            slot.store(0, Ordering::Relaxed);
        }
    }
}

/// How far the region will enlarge itself before refusing, in cells.
///
/// A flying machine travels until something stops it, and nothing here does.
/// The cap is what keeps "runs off to the horizon" from becoming "allocates
/// until the process dies"; past it, writes are dropped exactly as they were
/// before the region could grow at all. 32 M cells is a 320x320x320 room —
/// far more than any contraption needs, and a few hundred MB at worst.
pub const DEFAULT_GROWTH_LIMIT: u64 = 32_000_000;

/// How much the region overshoots a write that lands outside it.
///
/// Growing to exactly the offending block would reallocate on every step of a
/// machine that moves one block at a time. A chunk's worth of slack amortises
/// that to one reallocation per 16 blocks travelled.
const GROWTH_STEP: i32 = 16;

/// The simulated region's blocks.
#[derive(Clone)]
pub struct World {
    #[cfg(feature = "live-wire-plans")]
    live: crate::live_wire::Plans,
    #[cfg(feature = "live-wire-plans")]
    wire_nets: crate::wire_net::WireNetCache,
    bounds: Bounds,
    states: Vec<StateId>,
    size: [u32; 3],
    layer_stride: usize,
    /// Monotonic generation bumped on every block or comparator-output mutation.
    state_gen: u64,
    /// Monotonic generation bumped on every mutation *except* wire-power-only writes.
    non_wire_gen: u64,
    /// Monotonic generation bumped whenever any container inventory mutates.
    inv_gen: u64,
    memo: SignalMemo,
    /// Mirrors `Simulation::upd_log.is_some()` so handlers running inside a
    /// `TickCtx::drain()` still know when delivered updates are being recorded.
    pub(crate) recording_updates: bool,
    /// Remaining playback ticks, counted in block-entity order. Part of the
    /// checkpoint even when two jukeboxes have identical block states.
    pub(crate) jukebox_ticks: std::collections::HashMap<Pos, u32, crate::pos::PosBuildHasher>,
    /// Linked entity id and cached comparator strength at each awake heart.
    pub(crate) creaking_hearts: std::collections::HashMap<Pos, (u32, u8), crate::pos::PosBuildHasher>,
    /// Ceiling on [`World::grow_to_include`]; see [`DEFAULT_GROWTH_LIMIT`].
    growth_limit: u64,
    /// Optional 256-cell dirty-page bitset (`1` bit per 256 flat `states` cells)
    /// enabled by incremental delta consumers like the Fabric JNI backend.
    /// Empty when disabled (zero memory / zero work for normal callers).
    dirty_pages: Vec<u64>,
    /// Set when `grow_to_include` reallocates `states` so dirty-page consumers
    /// fall back to one full scan and re-sync.
    dirty_full_rescan: bool,
    /// Positions whose `comparator_out` changed since the last drain (populated
    /// only when dirty tracking is enabled).
    dirty_comparators: Vec<Pos>,
    /// Temporary tracking used during hybrid compiled-boundary passes to verify
    /// whether a dynamic boundary mutated only topology-preserving blocks/inventories.
    hybrid_tracking: bool,
    hybrid_blocking: bool,
    hybrid_changed_blocks: Vec<(Pos, StateId, StateId)>,
    hybrid_dirty_invs: Vec<Pos>,
    hybrid_dirty_comps: Vec<Pos>,
    hybrid_blocked_updates: Vec<(Pos, Dir, crate::behaviour::UpdateKind)>,
    /// Bitset (1 bit per world cell) marking cells owned by an active
    /// `CompiledTickEngine` (compiled logic nodes and compiled dust cells).
    compiled_owned: Vec<u64>,
    /// Bitset (1 bit per world cell) marking cells adjacent to sleeping
    /// entities (`carts` and `bodies`). When active, writes outside these cells
    /// leave `entity_block_gen` untouched so unrelated redstone/piston activity
    /// does not wake sleeping minecarts.
    entity_watch: Vec<u64>,
    entity_watch_active: bool,
    entity_block_gen: u64,
    /// Optional owned interior bounds for host-world boundary regions.
    /// When `Some(b)`, cells outside `b` form a read-only pinned halo owned
    /// by the external host world: internal ticks/updates cannot mutate or
    /// schedule them, while interior blocks still read their pinned state.
    sim_bounds: Option<Bounds>,
    /// O(1) position -> index acceleration map for active `Simulation::moves`
    /// entries (`resolve_on != u64::MAX`), synced lazily by length and
    /// maintained incrementally across pushes/tombstones.
    moves_index: std::collections::HashMap<Pos, u32, crate::pos::PosBuildHasher>,
    moves_indexed_len: usize,
    moves_has_dup_pos: bool,
    /// Small `(pos, facing, state_gen)` cache for resolved extend push plans so
    /// `Piston::on_block_event` reuses the exact plan computed in `on_neighbor_changed`
    /// whenever no block mutated in between.
    push_plan_cache: Vec<(Pos, Dir, u64, crate::piston::SmallPushPlan)>,
    /// 4×4×4 subchunk counts of power-emitting blocks (`INFO_POWERED | INFO_LIT_WIRE`)
    /// keyed by `VanillaRules::power_info_slice().as_ptr() as usize`, enabling
    /// O(1) L1-resident rejection of unpowered piston/neighbor queries.
    power_rules_ptr: usize,
    power_emit_mask: Vec<u8>,
    power_chunks: Vec<u8>,
    power_chunk_x: usize,
    power_chunk_layer: usize,
}

impl PartialEq for World {
    fn eq(&self, other: &Self) -> bool {
        self.bounds == other.bounds
            && self.states == other.states
            && self.size == other.size
            && self.layer_stride == other.layer_stride
            && self.jukebox_ticks == other.jukebox_ticks
            && self.creaking_hearts == other.creaking_hearts
            && self.growth_limit == other.growth_limit
    }
}

impl Eq for World {}

// Optimization bookkeeping is deliberately absent from semantic/debug snapshots.
impl std::fmt::Debug for World {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("World").field("bounds", &self.bounds).field("states", &self.states)
            .field("size", &self.size).field("layer_stride", &self.layer_stride)
            .field("jukebox_ticks", &self.jukebox_ticks)
            .field("creaking_hearts", &self.creaking_hearts)
            .field("growth_limit", &self.growth_limit).finish()
    }
}

pub(crate) struct LocalReadCursor<'a> {
    pub(crate) states: &'a [StateId],
    pub(crate) base: usize,
    pub(crate) row: isize,
    pub(crate) layer: isize,
}

impl LocalReadCursor<'_> {
    /// Offsets are restricted to the radius-two cube proven interior at creation.
    #[inline]
    pub(crate) fn get(&self, offset: [i32; 3]) -> StateId {
        debug_assert!(offset.into_iter().all(|v| (-2..=2).contains(&v)));
        let delta = offset[0] as isize + offset[1] as isize * self.layer + offset[2] as isize * self.row;
        self.states[self.base.wrapping_add_signed(delta)]
    }
}

/// Borrow-scoped reader for piston direct + QC power checks (`x, z in -2..=2`,
/// `y in -2..=3`).
pub(crate) struct PistonReadCursor<'a> {
    pub(crate) states: &'a [StateId],
    pub(crate) base: usize,
    pub(crate) row: isize,
    pub(crate) layer: isize,
}

impl World {
    /// An all-air world covering `bounds`.
    pub fn new(bounds: Bounds) -> Self {
        let (x, y, z) = bounds.size();
        let size = [x, y, z];
        Self {
            #[cfg(feature = "live-wire-plans")]
            live: Default::default(),
            #[cfg(feature = "live-wire-plans")]
            wire_nets: Default::default(),
            size,
            layer_stride: size[0] as usize * size[2] as usize,
            bounds,
            states: vec![StateId::AIR; bounds.volume() as usize],
            state_gen: 1,
            non_wire_gen: 1,
            inv_gen: 1,
            memo: SignalMemo::default(),
            recording_updates: false,
            growth_limit: DEFAULT_GROWTH_LIMIT,
            jukebox_ticks: Default::default(),
            creaking_hearts: Default::default(),
            dirty_pages: Vec::new(),
            dirty_full_rescan: false,
            dirty_comparators: Vec::new(),
            hybrid_tracking: false,
            hybrid_blocking: false,
            hybrid_changed_blocks: Vec::new(),
            hybrid_dirty_invs: Vec::new(),
            hybrid_dirty_comps: Vec::new(),
            hybrid_blocked_updates: Vec::new(),
            compiled_owned: Vec::new(),
            entity_watch: Vec::new(),
            entity_watch_active: false,
            entity_block_gen: 1,
            sim_bounds: None,
            moves_index: std::collections::HashMap::with_hasher(crate::pos::PosBuildHasher),
            moves_indexed_len: usize::MAX,
            moves_has_dup_pos: false,
            push_plan_cache: Vec::new(),
            power_rules_ptr: 0,
            power_emit_mask: Vec::new(),
            power_chunks: Vec::new(),
            power_chunk_x: 0,
            power_chunk_layer: 0,
        }
    }

    /// Ensure 8×8×8 subchunk power-source counts are initialized for `rules_ptr`.
    /// O(1) pointer check on every tick after first init.
    #[inline]
    pub(crate) fn ensure_power_chunks(&mut self, rules_ptr: usize, mask: &[u8]) {
        if rules_ptr == 0 || mask.is_empty() {
            return;
        }
        if self.power_rules_ptr == rules_ptr && !self.power_chunks.is_empty() {
            return;
        }
        self.power_rules_ptr = rules_ptr;
        self.power_emit_mask.clear();
        self.power_emit_mask.extend_from_slice(mask);
        self.rebuild_power_chunks();
    }

    fn rebuild_power_chunks(&mut self) {
        let sx = self.size[0] as usize;
        let sy = self.size[1] as usize;
        let sz = self.size[2] as usize;
        let pcx = (sx + 3) >> 2;
        let pcy = (sy + 3) >> 2;
        let pcz = (sz + 3) >> 2;
        let pc_layer = pcx * pcz;
        self.power_chunk_x = pcx;
        self.power_chunk_layer = pc_layer;
        self.power_chunks.clear();
        self.power_chunks.resize(pcy * pc_layer, 0);
        let mask = &self.power_emit_mask;
        let layer_stride = self.layer_stride;
        for y in 0..sy {
            let y_base = y * layer_stride;
            let cy_base = (y >> 2) * pc_layer;
            for z in 0..sz {
                let row_start = y_base + z * sx;
                let cz_base = cy_base + (z >> 2) * pcx;
                let row = &self.states[row_start..row_start + sx];
                for (x, &st) in row.iter().enumerate() {
                    if st != StateId::AIR
                        && mask.get(st.raw() as usize).copied().unwrap_or(0) != 0
                    {
                        self.power_chunks[cz_base + (x >> 2)] += 1;
                    }
                }
            }
        }
    }

    #[inline(always)]
    fn update_power_chunk(&mut self, pos: Pos, previous: StateId, state: StateId) {
        if self.power_chunks.is_empty() {
            return;
        }
        let was_p = self
            .power_emit_mask
            .get(previous.raw() as usize)
            .copied()
            .unwrap_or(0);
        let is_p = self
            .power_emit_mask
            .get(state.raw() as usize)
            .copied()
            .unwrap_or(0);
        if was_p == is_p {
            return;
        }
        let cx = ((pos.x - self.bounds.min.x) as usize) >> 2;
        let cy = ((pos.y - self.bounds.min.y) as usize) >> 2;
        let cz = ((pos.z - self.bounds.min.z) as usize) >> 2;
        let idx = cy * self.power_chunk_layer + cz * self.power_chunk_x + cx;
        if is_p != 0 {
            self.power_chunks[idx] += 1;
        } else {
            self.power_chunks[idx] -= 1;
        }
    }

    /// Return `true` when every 4×4×4 subchunk overlapping
    /// `[pos.x-2..=pos.x+2, pos.y-2..=pos.y+max_dy, pos.z-2..=pos.z+2]`
    /// contains zero power-emitting blocks (`INFO_POWERED | INFO_LIT_WIRE`).
    /// Caller must have already verified the box lies inside `self.bounds`
    /// (e.g. via `piston_reader` for `max_dy = 3` or `local_reader` for `max_dy = 2`).
    #[inline(always)]
    pub(crate) fn no_power_near_interior(
        &self,
        rules_ptr: usize,
        pos: Pos,
        max_dy: usize,
    ) -> bool {
        if self.power_rules_ptr != rules_ptr || self.power_chunks.is_empty() {
            return false;
        }
        let rx = (pos.x - self.bounds.min.x) as usize;
        let ry = (pos.y - self.bounds.min.y) as usize;
        let rz = (pos.z - self.bounds.min.z) as usize;
        let cx0 = (rx - 2) >> 2;
        let cx1 = (rx + 2) >> 2;
        let cy0 = (ry - 2) >> 2;
        let cy1 = (ry + max_dy) >> 2;
        let cz0 = (rz - 2) >> 2;
        let cz1 = (rz + 2) >> 2;
        let pcx = self.power_chunk_x;
        let pc_layer = self.power_chunk_layer;
        for cy in cy0..=cy1 {
            let cy_base = cy * pc_layer;
            for cz in cz0..=cz1 {
                let cz_base = cy_base + cz * pcx;
                for cx in cx0..=cx1 {
                    if self.power_chunks[cz_base + cx] != 0 {
                        return false;
                    }
                }
            }
        }
        true
    }

    /// Cache a resolved `TRIGGER_EXTEND` push plan stamped with the current `state_gen`.
    #[inline]
    pub(crate) fn cache_push_plan(
        &mut self,
        pos: Pos,
        facing: Dir,
        plan: crate::piston::SmallPushPlan,
    ) {
        let gen = self.state_gen;
        if let Some(slot) = self
            .push_plan_cache
            .iter_mut()
            .find(|(p, f, _, _)| *p == pos && *f == facing)
        {
            slot.2 = gen;
            slot.3 = plan;
            return;
        }
        if self.push_plan_cache.len() >= 16 {
            self.push_plan_cache.clear();
        }
        self.push_plan_cache.push((pos, facing, gen, plan));
    }

    /// Take a cached `TRIGGER_EXTEND` push plan if `state_gen` is unchanged.
    #[inline]
    pub(crate) fn take_cached_push_plan(
        &mut self,
        pos: Pos,
        facing: Dir,
    ) -> Option<crate::piston::SmallPushPlan> {
        let gen = self.state_gen;
        let idx = self
            .push_plan_cache
            .iter()
            .position(|(p, f, g, _)| *p == pos && *f == facing && *g == gen)?;
        Some(self.push_plan_cache.swap_remove(idx).3)
    }

    #[inline]
    pub(crate) fn move_pos_invalidate(&mut self) {
        self.moves_indexed_len = usize::MAX;
        self.moves_has_dup_pos = false;
    }

    #[inline]
    pub(crate) fn move_pos_push(&mut self, pos: Pos, idx: usize, new_len: usize) {
        if self.moves_indexed_len == idx {
            match self.moves_index.entry(pos) {
                std::collections::hash_map::Entry::Vacant(v) => {
                    v.insert(idx as u32);
                }
                std::collections::hash_map::Entry::Occupied(_) => {
                    self.moves_has_dup_pos = true;
                }
            }
            self.moves_indexed_len = new_len;
        }
    }

    #[inline]
    pub(crate) fn move_pos_tombstone(&mut self, pos: Pos, idx: usize, cur_len: usize) {
        if self.moves_indexed_len == cur_len {
            if self.moves_has_dup_pos {
                self.moves_indexed_len = usize::MAX;
                self.moves_has_dup_pos = false;
            } else if self.moves_index.get(&pos).copied() == Some(idx as u32) {
                self.moves_index.remove(&pos);
            }
        }
    }

    #[inline]
    pub(crate) fn find_move_at(
        &mut self,
        moves: &[crate::behaviour::PendingMove],
        pos: Pos,
    ) -> Option<usize> {
        let len = moves.len();
        if len == 0 {
            return None;
        }
        if len <= 8 {
            return moves
                .iter()
                .position(|m| m.resolve_on != u64::MAX && m.pos == pos);
        }
        if self.moves_indexed_len != len {
            self.moves_index.clear();
            self.moves_has_dup_pos = false;
            for (i, m) in moves.iter().enumerate() {
                if m.resolve_on != u64::MAX {
                    match self.moves_index.entry(m.pos) {
                        std::collections::hash_map::Entry::Vacant(v) => {
                            v.insert(i as u32);
                        }
                        std::collections::hash_map::Entry::Occupied(_) => {
                            self.moves_has_dup_pos = true;
                        }
                    }
                }
            }
            self.moves_indexed_len = len;
        }
        let idx = *self.moves_index.get(&pos)? as usize;
        if let Some(m) = moves.get(idx) {
            if m.resolve_on != u64::MAX && m.pos == pos {
                return Some(idx);
            }
        }
        // Fallback if external code mutated `moves` in-place preserving length.
        self.moves_indexed_len = usize::MAX;
        moves
            .iter()
            .position(|m| m.resolve_on != u64::MAX && m.pos == pos)
    }

    #[inline]
    pub(crate) fn moves_has_dup_pos(&self) -> bool {
        self.moves_has_dup_pos
    }

    /// Enable opt-in 256-cell dirty-page bitset tracking so external delta
    /// consumers (such as the Fabric server backend) can diff multi-million-cell
    /// worlds in microseconds instead of scanning every cell.
    pub fn enable_dirty_tracking(&mut self) {
        let pages = (self.states.len() + 255) >> 8;
        let words = (pages + 63) >> 6;
        self.dirty_pages.clear();
        self.dirty_pages.resize(words, 0);
        self.dirty_full_rescan = false;
        self.dirty_comparators.clear();
    }

    #[inline(always)]
    pub(crate) fn mark_dirty_comparator(&mut self, pos: Pos) {
        if !self.dirty_pages.is_empty() {
            self.dirty_comparators.push(pos);
        }
    }

    /// Drain comparator positions whose `OutputSignal` changed since the last call.
    pub fn drain_dirty_comparators(&mut self, out: &mut Vec<Pos>) {
        out.append(&mut self.dirty_comparators);
    }

    #[inline(always)]
    fn mark_dirty_index(&mut self, index: usize) {
        if !self.dirty_pages.is_empty() {
            let word = index >> 14;
            if let Some(slot) = self.dirty_pages.get_mut(word) {
                *slot |= 1u64 << ((index >> 8) & 63);
            }
        }
    }

    /// Drain all dirty 256-cell page indices (`page_idx`, covering flat world
    /// indices `page_idx * 256 .. (page_idx + 1) * 256`).
    ///
    /// Returns `true` if a full rescan is required (e.g. after `grow_to_include`).
    pub fn drain_dirty_pages(&mut self, mut visit: impl FnMut(usize)) -> bool {
        if self.dirty_full_rescan {
            self.dirty_full_rescan = false;
            self.dirty_pages.fill(0);
            return true;
        }
        for (wi, word) in self.dirty_pages.iter_mut().enumerate() {
            let mut w = *word;
            if w == 0 {
                continue;
            }
            *word = 0;
            let base_page = wi << 6;
            while w != 0 {
                let tz = w.trailing_zeros() as usize;
                visit(base_page + tz);
                w &= w - 1;
            }
        }
        false
    }

    /// Direct read-only view of the flat `StateId` buffer (`y * sx * sz + z * sx + x`
    /// relative to `bounds().min`).
    #[inline]
    pub fn states_slice(&self) -> &[StateId] {
        &self.states
    }

    #[inline]
    pub(crate) fn size_x(&self) -> usize {
        self.size[0] as usize
    }

    #[inline]
    pub(crate) fn layer_stride(&self) -> usize {
        self.layer_stride
    }

    #[inline]
    pub(crate) fn entity_block_gen(&self) -> u64 {
        self.entity_block_gen
    }

    /// Set the owned interior bounds (`None` = whole world is simulated).
    /// Cells outside these bounds behave as a pinned read-only external halo.
    #[inline]
    pub fn set_sim_bounds(&mut self, bounds: Option<Bounds>) {
        self.sim_bounds = bounds;
    }

    /// Owned interior bounds, if restricted.
    #[inline]
    pub fn sim_bounds(&self) -> Option<Bounds> {
        self.sim_bounds
    }

    /// Whether `pos` lies inside the simulation-owned interior (always `true`
    /// when `sim_bounds` is `None`).
    #[inline(always)]
    pub fn in_sim_bounds(&self, pos: Pos) -> bool {
        match self.sim_bounds {
            Some(b) => b.contains(pos),
            None => true,
        }
    }

    #[inline]
    pub(crate) fn entity_watch_active(&self) -> bool {
        self.entity_watch_active
    }

    #[inline]
    pub(crate) fn clear_entity_watch(&mut self) {
        self.entity_watch_active = false;
        self.entity_block_gen = self.entity_block_gen.wrapping_add(1);
    }

    pub(crate) fn begin_entity_watch(&mut self) {
        let words = (self.states.len() + 63) >> 6;
        if self.entity_watch.len() != words {
            self.entity_watch.resize(words, 0);
        }
        self.entity_watch.fill(0);
        self.entity_watch_active = true;
    }

    pub(crate) fn watch_entity_box(&mut self, min: Pos, max: Pos) {
        let x0 = min.x.max(self.bounds.min.x);
        let x1 = max.x.min(self.bounds.max.x);
        let y0 = min.y.max(self.bounds.min.y);
        let y1 = max.y.min(self.bounds.max.y);
        let z0 = min.z.max(self.bounds.min.z);
        let z1 = max.z.min(self.bounds.max.z);
        if x0 > x1 || y0 > y1 || z0 > z1 {
            return;
        }
        let sx = self.size[0] as usize;
        let layer = self.layer_stride;
        let bmin = self.bounds.min;
        for y in y0..=y1 {
            let y_base = (y - bmin.y) as usize * layer;
            for z in z0..=z1 {
                let z_base = y_base + (z - bmin.z) as usize * sx;
                for x in x0..=x1 {
                    let idx = z_base + (x - bmin.x) as usize;
                    self.entity_watch[idx >> 6] |= 1u64 << (idx & 63);
                }
            }
        }
    }

    #[inline(always)]
    pub(crate) fn is_entity_watched_pos(&self, pos: Pos) -> bool {
        if !self.entity_watch_active {
            return true;
        }
        let Some(idx) = self.index(pos) else {
            return false;
        };
        let word = idx >> 6;
        word < self.entity_watch.len() && (self.entity_watch[word] & (1u64 << (idx & 63))) != 0
    }

    #[inline(always)]
    fn touch_entity_watch(&mut self, idx: usize) {
        if self.entity_watch_active {
            let word = idx >> 6;
            if word < self.entity_watch.len()
                && (self.entity_watch[word] & (1u64 << (idx & 63))) != 0
            {
                self.entity_block_gen = self.entity_block_gen.wrapping_add(1);
            }
        }
    }

    /// Convert a flat index in [`World::states_slice`] back to its [`Pos`].
    #[inline]
    pub fn pos_of_flat_index(&self, index: usize) -> Pos {
        let y = index / self.layer_stride;
        let rem = index - y * self.layer_stride;
        let row = self.size[0] as usize;
        let z = rem / row;
        let x = rem - z * row;
        Pos::new(
            self.bounds.min.x + x as i32,
            self.bounds.min.y + y as i32,
            self.bounds.min.z + z as i32,
        )
    }

    #[inline(always)]
    pub(crate) fn bump_state_gen(&mut self) {
        self.state_gen = self.state_gen.wrapping_add(1);
        if (self.state_gen & GEN_MASK) == 0 {
            self.state_gen = 1;
            self.memo.clear_piston();
        }
    }

    #[inline(always)]
    fn bump_non_wire_gen(&mut self) {
        self.non_wire_gen = self.non_wire_gen.wrapping_add(1);
        if (self.non_wire_gen & GEN_MASK) == 0 {
            self.non_wire_gen = 1;
            self.memo.clear_block_signal();
        }
    }

    /// Invalidate both signal memos (e.g. after comparator output mutation or
    /// bulk raw state edits).
    #[inline(always)]
    pub(crate) fn bump_gen(&mut self) {
        self.bump_state_gen();
        self.bump_non_wire_gen();
    }

    /// Invalidate cached container analog signals after any inventory write.
    #[inline(always)]
    pub(crate) fn bump_inv_gen(&mut self) {
        self.inv_gen = self.inv_gen.wrapping_add(1);
        if (self.inv_gen & 0x7_FFFF) == 0 {
            self.inv_gen = 1;
            self.memo.clear_analog();
        }
    }

    /// Invalidate cached analog signals and record the mutated container position
    /// when hybrid boundary tracking is active.
    #[inline(always)]
    pub(crate) fn bump_inv_gen_at(&mut self, pos: Pos) {
        self.bump_inv_gen();
        if self.hybrid_tracking {
            self.hybrid_dirty_invs.push(pos);
        }
    }

    #[inline(always)]
    pub(crate) fn record_hybrid_comparator(&mut self, pos: Pos) {
        if self.hybrid_tracking {
            self.hybrid_dirty_comps.push(pos);
        }
    }

    #[inline(always)]
    pub(crate) fn hybrid_blocking_compiled(&self) -> bool {
        self.hybrid_blocking
    }

    #[inline(always)]
    pub(crate) fn is_compiled_owned_idx(&self, idx: usize) -> bool {
        let word = idx >> 6;
        self.compiled_owned
            .get(word)
            .is_some_and(|&w| (w & (1u64 << (idx & 63))) != 0)
    }

    #[inline(always)]
    pub(crate) fn is_compiled_owned(&self, pos: Pos) -> bool {
        if self.compiled_owned.is_empty() {
            return false;
        }
        self.index(pos)
            .is_some_and(|idx| self.is_compiled_owned_idx(idx))
    }

    #[inline(always)]
    pub(crate) fn record_hybrid_blocked(
        &mut self,
        pos: Pos,
        from: Dir,
        kind: crate::behaviour::UpdateKind,
    ) {
        self.hybrid_blocked_updates.push((pos, from, kind));
    }

    #[cfg(feature = "live-wire-plans")]
    #[inline]
    pub(crate) fn set_compiled_owned(&mut self, bits: Vec<u64>) {
        self.compiled_owned = bits;
    }

    #[cfg(feature = "live-wire-plans")]
    #[inline]
    pub(crate) fn clear_compiled_owned(&mut self) {
        self.compiled_owned.clear();
        self.hybrid_blocking = false;
    }

    #[cfg(feature = "live-wire-plans")]
    #[inline]
    pub(crate) fn begin_hybrid_tracking(&mut self) {
        self.hybrid_tracking = true;
        self.hybrid_blocking = !self.compiled_owned.is_empty();
        self.hybrid_changed_blocks.clear();
        self.hybrid_dirty_invs.clear();
        self.hybrid_dirty_comps.clear();
        self.hybrid_blocked_updates.clear();
    }

    #[cfg(feature = "live-wire-plans")]
    #[inline]
    pub(crate) fn end_hybrid_tracking(
        &mut self,
        changed_blocks: &mut Vec<(Pos, StateId, StateId)>,
        dirty_invs: &mut Vec<Pos>,
        dirty_comps: &mut Vec<Pos>,
        blocked_updates: &mut Vec<(Pos, Dir, crate::behaviour::UpdateKind)>,
    ) {
        self.hybrid_tracking = false;
        self.hybrid_blocking = false;
        changed_blocks.clear();
        changed_blocks.append(&mut self.hybrid_changed_blocks);
        dirty_invs.clear();
        dirty_invs.append(&mut self.hybrid_dirty_invs);
        dirty_comps.clear();
        dirty_comps.append(&mut self.hybrid_dirty_comps);
        blocked_updates.clear();
        blocked_updates.append(&mut self.hybrid_blocked_updates);
    }

    #[inline(always)]
    fn ensure_memo_rules(&self, rules_ptr: usize) {
        if self.memo.rules_ptr.load(Ordering::Relaxed) != rules_ptr {
            self.memo.clear_block_signal();
            self.memo.clear_piston();
            self.memo.clear_analog();
            self.memo.rules_ptr.store(rules_ptr, Ordering::Relaxed);
        }
    }

    /// Cache key for plain single-block containers (barrels, hoppers, furnaces,
    /// droppers, dispensers, shulkers): depends ONLY on `(inv_gen, world_idx, state)`,
    /// NEVER invalidated by unrelated repeater/comparator/wire ticks.
    #[inline(always)]
    pub(crate) fn memo_analog_get(
        &self,
        rules_ptr: usize,
        pos: Pos,
        state: StateId,
    ) -> Option<(usize, Option<u8>)> {
        let idx = self.index(pos)?;
        if idx >= (1usize << 25) {
            return None;
        }
        self.ensure_memo_rules(rules_ptr);
        let gen = self.inv_gen & 0x7_FFFF;
        let tag = (gen << 41) | (u64::from(state.raw()) << 25) | (idx as u64);
        let slot = (idx.wrapping_mul(0x9E37_79B9) >> 20) & ANALOG_MEMO_MASK;
        let raw = self.memo.analog_signal[slot].load(Ordering::Relaxed);
        if (raw & 0x0FFF_FFFF_FFFF_FFFF) == tag {
            Some((idx, Some((raw >> 60) as u8)))
        } else {
            Some((idx, None))
        }
    }

    #[inline(always)]
    pub(crate) fn memo_analog_put(&self, rules_ptr: usize, world_idx: usize, state: StateId, val: u8) {
        if world_idx >= (1usize << 25) {
            return;
        }
        self.ensure_memo_rules(rules_ptr);
        let gen = self.inv_gen & 0x7_FFFF;
        let tag = (gen << 41) | (u64::from(state.raw()) << 25) | (world_idx as u64);
        let slot = (world_idx.wrapping_mul(0x9E37_79B9) >> 20) & ANALOG_MEMO_MASK;
        let packed = (u64::from(val & 15) << 60) | tag;
        self.memo.analog_signal[slot].store(packed, Ordering::Relaxed);
    }

    #[inline(always)]
    pub(crate) fn memo_block_signal_get(&self, rules_ptr: usize, world_idx: usize) -> Option<u8> {
        if world_idx > u32::MAX as usize {
            return None;
        }
        self.ensure_memo_rules(rules_ptr);
        let key = world_idx as u64;
        let slot = (world_idx.wrapping_mul(0x9E37_79B9) >> 22) & MEMO_MASK;
        let expected = ((self.non_wire_gen & GEN_MASK) << 32) | key;
        let raw = self.memo.block_signal[slot].load(Ordering::Relaxed);
        if (raw & 0x0FFF_FFFF_FFFF_FFFF) == expected {
            Some((raw >> 60) as u8)
        } else {
            None
        }
    }

    #[inline(always)]
    pub(crate) fn memo_block_signal_put(&self, rules_ptr: usize, world_idx: usize, val: u8) {
        if world_idx > u32::MAX as usize {
            return;
        }
        self.ensure_memo_rules(rules_ptr);
        let key = world_idx as u64;
        let slot = (world_idx.wrapping_mul(0x9E37_79B9) >> 22) & MEMO_MASK;
        let packed = (u64::from(val & 15) << 60) | ((self.non_wire_gen & GEN_MASK) << 32) | key;
        self.memo.block_signal[slot].store(packed, Ordering::Relaxed);
    }

    #[inline(always)]
    pub(crate) fn memo_piston_get(&self, rules_ptr: usize, world_idx: usize, facing: Dir) -> Option<bool> {
        if world_idx >= (1usize << 29) {
            return None;
        }
        self.ensure_memo_rules(rules_ptr);
        let key = ((world_idx as u64) << 3) | (facing as u64);
        let slot = ((world_idx ^ (world_idx >> 8) ^ ((facing as usize) * 37)) & MEMO_MASK) as usize;
        let expected = ((self.state_gen & GEN_MASK) << 32) | key;
        let raw = self.memo.piston_powered[slot].load(Ordering::Relaxed);
        if (raw & 0x0FFF_FFFF_FFFF_FFFF) == expected {
            Some((raw >> 60) != 0)
        } else {
            None
        }
    }

    #[inline(always)]
    pub(crate) fn memo_piston_put(&self, rules_ptr: usize, world_idx: usize, facing: Dir, powered: bool) {
        if world_idx >= (1usize << 29) {
            return;
        }
        self.ensure_memo_rules(rules_ptr);
        let key = ((world_idx as u64) << 3) | (facing as u64);
        let slot = ((world_idx ^ (world_idx >> 8) ^ ((facing as usize) * 37)) & MEMO_MASK) as usize;
        let packed = (u64::from(powered) << 60) | ((self.state_gen & GEN_MASK) << 32) | key;
        self.memo.piston_powered[slot].store(packed, Ordering::Relaxed);
    }

    #[inline(always)]
    pub(crate) fn memo_neighbor_signal_get(&self, rules_ptr: usize, world_idx: usize) -> Option<bool> {
        if world_idx >= (1usize << 29) {
            return None;
        }
        self.ensure_memo_rules(rules_ptr);
        let key = ((world_idx as u64) << 3) | 6u64;
        let slot = ((world_idx ^ (world_idx >> 8) ^ (6 * 37)) & MEMO_MASK) as usize;
        let expected = ((self.state_gen & GEN_MASK) << 32) | key;
        let raw = self.memo.piston_powered[slot].load(Ordering::Relaxed);
        if (raw & 0x0FFF_FFFF_FFFF_FFFF) == expected {
            Some((raw >> 60) != 0)
        } else {
            None
        }
    }

    #[inline(always)]
    pub(crate) fn memo_neighbor_signal_put(&self, rules_ptr: usize, world_idx: usize, powered: bool) {
        if world_idx >= (1usize << 29) {
            return;
        }
        self.ensure_memo_rules(rules_ptr);
        let key = ((world_idx as u64) << 3) | 6u64;
        let slot = ((world_idx ^ (world_idx >> 8) ^ (6 * 37)) & MEMO_MASK) as usize;
        let packed = (u64::from(powered) << 60) | ((self.state_gen & GEN_MASK) << 32) | key;
        self.memo.piston_powered[slot].store(packed, Ordering::Relaxed);
    }

    /// Cap how far this world will enlarge itself, in cells.
    ///
    /// Zero pins the region to its current extent, restoring the original
    /// behaviour of dropping every write that lands outside. Useful when the
    /// region is meant to be the whole story — a conformance run whose capture
    /// has a world of its own, or a search that would rather a machine died at
    /// a known wall than wandered off and kept allocating.
    pub fn set_growth_limit(&mut self, cells: u64) {
        self.growth_limit = cells;
    }

    /// Enlarge the region so `pos` falls inside it.
    ///
    /// Returns whether it now does: growth stops at [`World::set_growth_limit`],
    /// and a refusal leaves the region exactly as it was.
    pub fn grow_to_include(&mut self, pos: Pos) -> bool {
        if self.bounds.contains(pos) {
            return true;
        }
        // Grow geometrically along any breached axis (at least `GROWTH_STEP`,
        // rounded to `GROWTH_STEP`) so travelling machines or falling fluid do
        // O(log N) reallocations instead of O(N) copies every 16 blocks. If
        // geometric growth would exceed `growth_limit`, fall back to the exact
        // minimal `GROWTH_STEP` expansion.
        let floor_step = |v: i32| v.div_euclid(GROWTH_STEP) * GROWTH_STEP;
        let round_up_step = |v: i32| ((v.saturating_add(GROWTH_STEP - 1)) / GROWTH_STEP) * GROWTH_STEP;
        let lo_min = |current: i32, p: i32| current.min(floor_step(p));
        let hi_min = |current: i32, p: i32| current.max(floor_step(p).saturating_add(GROWTH_STEP - 1));
        let span = |a: i32, b: i32| u128::from((i64::from(b) - i64::from(a) + 1) as u64);

        let cur = self.bounds;
        let (sx_cur, sy_cur, sz_cur) = cur.size();
        let lo_geo = |current: i32, p: i32, axis_len: u32| {
            if p < current {
                let extra = round_up_step((axis_len as i32 / 2).max(GROWTH_STEP));
                floor_step(p).min(current.saturating_sub(extra))
            } else {
                current
            }
        };
        let hi_geo = |current: i32, p: i32, axis_len: u32| {
            if p > current {
                let extra = round_up_step((axis_len as i32 / 2).max(GROWTH_STEP));
                floor_step(p)
                    .saturating_add(GROWTH_STEP - 1)
                    .max(current.saturating_add(extra))
            } else {
                current
            }
        };
        let (geo_min, geo_max) = (
            Pos::new(
                lo_geo(cur.min.x, pos.x, sx_cur),
                lo_geo(cur.min.y, pos.y, sy_cur),
                lo_geo(cur.min.z, pos.z, sz_cur),
            ),
            Pos::new(
                hi_geo(cur.max.x, pos.x, sx_cur),
                hi_geo(cur.max.y, pos.y, sy_cur),
                hi_geo(cur.max.z, pos.z, sz_cur),
            ),
        );
        let (min, max) = if span(geo_min.x, geo_max.x)
            * span(geo_min.y, geo_max.y)
            * span(geo_min.z, geo_max.z)
            <= u128::from(self.growth_limit)
        {
            (geo_min, geo_max)
        } else {
            let (m_min, m_max) = (
                Pos::new(
                    lo_min(cur.min.x, pos.x),
                    lo_min(cur.min.y, pos.y),
                    lo_min(cur.min.z, pos.z),
                ),
                Pos::new(
                    hi_min(cur.max.x, pos.x),
                    hi_min(cur.max.y, pos.y),
                    hi_min(cur.max.z, pos.z),
                ),
            );
            if span(m_min.x, m_max.x) * span(m_min.y, m_max.y) * span(m_min.z, m_max.z)
                > u128::from(self.growth_limit)
            {
                return false;
            }
            (m_min, m_max)
        };
        let grown = Bounds::new(min, max);
        let mut states = vec![StateId::AIR; grown.volume() as usize];
        // Contiguous X-row copies avoid per-cell division/modulo coordinate decoding.
        let old = self.bounds;
        let (old_sx, old_sy, old_sz) = (
            self.size[0] as usize,
            self.size[1] as usize,
            self.size[2] as usize,
        );
        let old_layer = self.layer_stride;
        let (x, y, z) = grown.size();
        let new_sx = x as usize;
        let new_layer = new_sx * z as usize;
        let dx_off = (old.min.x - grown.min.x) as usize;
        let dy_off = (old.min.y - grown.min.y) as usize;
        let dz_off = (old.min.z - grown.min.z) as usize;
        if old_sx == new_sx && old_sz == z as usize && dx_off == 0 && dz_off == 0 {
            let dst = dy_off * new_layer;
            states[dst..dst + self.states.len()].copy_from_slice(&self.states);
        } else {
            for oy in 0..old_sy {
                let src_y = oy * old_layer;
                let dst_y = (dy_off + oy) * new_layer;
                for oz in 0..old_sz {
                    let src = src_y + oz * old_sx;
                    let dst = dst_y + (dz_off + oz) * new_sx + dx_off;
                    states[dst..dst + old_sx].copy_from_slice(&self.states[src..src + old_sx]);
                }
            }
        }
        let old_pcx = self.power_chunk_x;
        let old_pc_layer = self.power_chunk_layer;
        let old_pcy = if old_pc_layer > 0 {
            self.power_chunks.len() / old_pc_layer
        } else {
            0
        };
        let old_pcz = if old_pcx > 0 {
            old_pc_layer / old_pcx
        } else {
            0
        };
        self.size = [x, y, z];
        self.layer_stride = new_layer;
        self.bounds = grown;
        self.states = states;
        if self.power_rules_ptr != 0 {
            if !self.power_chunks.is_empty()
                && (dx_off & 3) == 0
                && (dy_off & 3) == 0
                && (dz_off & 3) == 0
            {
                let new_pcx = ((x as usize) + 3) >> 2;
                let new_pcy = ((y as usize) + 3) >> 2;
                let new_pcz = ((z as usize) + 3) >> 2;
                let new_pc_layer = new_pcx * new_pcz;
                let mut new_pc = vec![0u8; new_pcy * new_pc_layer];
                let cdx = dx_off >> 2;
                let cdy = dy_off >> 2;
                let cdz = dz_off >> 2;
                for ocy in 0..old_pcy {
                    let src_y = ocy * old_pc_layer;
                    let dst_y = (cdy + ocy) * new_pc_layer;
                    for ocz in 0..old_pcz {
                        let src = src_y + ocz * old_pcx;
                        let dst = dst_y + (cdz + ocz) * new_pcx + cdx;
                        new_pc[dst..dst + old_pcx]
                            .copy_from_slice(&self.power_chunks[src..src + old_pcx]);
                    }
                }
                self.power_chunk_x = new_pcx;
                self.power_chunk_layer = new_pc_layer;
                self.power_chunks = new_pc;
            } else {
                self.rebuild_power_chunks();
            }
        }
        if !self.dirty_pages.is_empty() {
            let pages = (self.states.len() + 255) >> 8;
            let words = (pages + 63) >> 6;
            self.dirty_pages.clear();
            self.dirty_pages.resize(words, 0);
            self.dirty_full_rescan = true;
        }
        self.bump_gen();
        self.compiled_owned.clear();
        self.hybrid_blocking = false;
        self.entity_watch.clear();
        self.entity_watch_active = false;
        self.entity_block_gen = self.entity_block_gen.wrapping_add(1);
        #[cfg(feature = "live-wire-plans")]
        {
            self.live.clear();
            self.wire_nets.clear();
        }
        true
    }

    #[inline]
    pub(crate) fn index(&self, pos: Pos) -> Option<usize> {
        let x = pos.x.wrapping_sub(self.bounds.min.x) as u32;
        let y = pos.y.wrapping_sub(self.bounds.min.y) as u32;
        let z = pos.z.wrapping_sub(self.bounds.min.z) as u32;
        if x >= self.size[0] || y >= self.size[1] || z >= self.size[2] {
            return None;
        }
        Some(y as usize * self.layer_stride + z as usize * self.size[0] as usize + x as usize)
    }

    /// A borrow-scoped address calculation; no derived power or state is cached.
    #[inline]
    pub(crate) fn local_reader(&self, pos: Pos) -> Option<LocalReadCursor<'_>> {
        let x = pos.x.wrapping_sub(self.bounds.min.x) as u32;
        let y = pos.y.wrapping_sub(self.bounds.min.y) as u32;
        let z = pos.z.wrapping_sub(self.bounds.min.z) as u32;
        if x.wrapping_sub(2) < self.size[0].saturating_sub(4)
            && y.wrapping_sub(2) < self.size[1].saturating_sub(4)
            && z.wrapping_sub(2) < self.size[2].saturating_sub(4)
        {
            Some(LocalReadCursor { states: &self.states,
                base: y as usize * self.layer_stride + z as usize * self.size[0] as usize + x as usize,
                row: self.size[0] as isize, layer: self.layer_stride as isize })
        } else { None }
    }

    /// Borrow-scoped reader for piston direct + QC checks (`x, z in -2..=2`,
    /// `y in -2..=3`).
    #[inline]
    pub(crate) fn piston_reader(&self, pos: Pos) -> Option<PistonReadCursor<'_>> {
        let x = pos.x.wrapping_sub(self.bounds.min.x) as u32;
        let y = pos.y.wrapping_sub(self.bounds.min.y) as u32;
        let z = pos.z.wrapping_sub(self.bounds.min.z) as u32;
        if x.wrapping_sub(2) < self.size[0].saturating_sub(4)
            && y.wrapping_sub(2) < self.size[1].saturating_sub(5)
            && z.wrapping_sub(2) < self.size[2].saturating_sub(4)
        {
            Some(PistonReadCursor {
                states: &self.states,
                base: y as usize * self.layer_stride + z as usize * self.size[0] as usize + x as usize,
                row: self.size[0] as isize,
                layer: self.layer_stride as isize,
            })
        } else {
            None
        }
    }

    /// Precomputed base index and strides when `pos` and all 6 immediate
    /// neighbours lie strictly inside the region.
    #[inline]
    pub(crate) fn interior_neighbors_base(&self, pos: Pos) -> Option<(usize, isize, isize)> {
        let x = pos.x.wrapping_sub(self.bounds.min.x) as u32;
        let y = pos.y.wrapping_sub(self.bounds.min.y) as u32;
        let z = pos.z.wrapping_sub(self.bounds.min.z) as u32;
        if x.wrapping_sub(1) < self.size[0].saturating_sub(2)
            && y.wrapping_sub(1) < self.size[1].saturating_sub(2)
            && z.wrapping_sub(1) < self.size[2].saturating_sub(2)
        {
            let row = self.size[0] as usize;
            let base = y as usize * self.layer_stride + z as usize * row + x as usize;
            Some((base, row as isize, self.layer_stride as isize))
        } else {
            None
        }
    }

    /// The region this world covers.
    pub fn bounds(&self) -> Bounds {
        self.bounds
    }

    /// Monotonic generation counter bumped on every block or comparator-output mutation.
    #[inline]
    pub fn state_gen(&self) -> u64 {
        self.state_gen
    }

    /// Monotonic generation counter bumped whenever any container inventory mutates.
    #[inline]
    pub fn inv_gen(&self) -> u64 {
        self.inv_gen
    }

    /// Contiguous row slice covering `(x0..x0 + len, y, z)` when entirely within bounds.
    #[inline]
    pub fn row_slice(&self, x0: i32, y: i32, z: i32, len: usize) -> Option<&[StateId]> {
        if len == 0 {
            return Some(&[]);
        }
        let x = x0.wrapping_sub(self.bounds.min.x) as u32;
        let yy = y.wrapping_sub(self.bounds.min.y) as u32;
        let zz = z.wrapping_sub(self.bounds.min.z) as u32;
        if yy >= self.size[1] || zz >= self.size[2] || (x as usize) + len > self.size[0] as usize {
            return None;
        }
        let start = yy as usize * self.layer_stride + zz as usize * self.size[0] as usize + x as usize;
        Some(&self.states[start..start + len])
    }

    /// The state at `pos`.
    ///
    /// # Out of bounds
    ///
    /// Returns [`StateId::AIR`] outside the region rather than panicking or
    /// returning an error, because the tick loop reads neighbours constantly and
    /// every edge block would otherwise need a branch at each call site.
    ///
    /// This is a real divergence from the game, where a schematic's neighbour is
    /// whatever the world contains. A door flush against the region edge can
    /// therefore simulate differently than it would in-game. The fix is to load
    /// structures with a margin of padding, not to complicate this call — and it
    /// is the trace differ's job to catch it if we forget.
    #[inline]
    pub fn get(&self, pos: Pos) -> StateId {
        match self.index(pos) {
            Some(index) => self.states[index],
            None => StateId::AIR,
        }
    }

    /// Six current states in `Dir` order. Interior reads share the coordinate
    /// conversion and boundary check; border reads keep ordinary air semantics.
    #[inline]
    pub(crate) fn neighbours(&self, pos: Pos) -> [StateId; 6] {
        let x = pos.x.wrapping_sub(self.bounds.min.x) as u32;
        let y = pos.y.wrapping_sub(self.bounds.min.y) as u32;
        let z = pos.z.wrapping_sub(self.bounds.min.z) as u32;
        if x.wrapping_sub(1) < self.size[0].saturating_sub(2)
            && y.wrapping_sub(1) < self.size[1].saturating_sub(2)
            && z.wrapping_sub(1) < self.size[2].saturating_sub(2)
        {
            let row = self.size[0] as usize;
            let i = y as usize * self.layer_stride + z as usize * row + x as usize;
            [self.states[i - self.layer_stride], self.states[i + self.layer_stride],
             self.states[i - row], self.states[i + row], self.states[i - 1], self.states[i + 1]]
        } else {
            crate::pos::ALL_DIRS.map(|dir| {
                let (x, y, z) = dir.delta();
                self.get(Pos::new(pos.x.wrapping_add(x), pos.y.wrapping_add(y), pos.z.wrapping_add(z)))
            })
        }
    }

    /// Set the state at `pos`, returning the previous one.
    ///
    /// # Outside the region
    ///
    /// A block written outside the region **grows the region to fit it**. The
    /// game's world does not end where a schematic does, and pretending it
    /// does is not a neutral simplification: a flying machine that reached the
    /// edge used to have whichever of its blocks crossed first deleted, and
    /// what was left — a piston here, a slime block two cells away — was
    /// wreckage that could not fly, sitting in a world that reported no
    /// further changes. Silent, and indistinguishable from a redstone bug.
    ///
    /// Growth is capped ([`World::set_growth_limit`]); past the cap the write
    /// is dropped as it always was. Writing **air** outside never grows the
    /// region — outside is already air, and a machine clears the cells behind
    /// itself every step, which would otherwise enlarge the world in the
    /// direction it is travelling away from.
    ///
    /// Reads still answer air outside the region rather than growing it; see
    /// [`get`].
    ///
    /// [`get`]: World::get
    pub fn set(&mut self, pos: Pos, state: StateId) -> Option<StateId> {
        if !self.bounds.contains(pos) {
            if state == StateId::AIR || !self.grow_to_include(pos) {
                return None;
            }
        }
        let index = self.index(pos)?;
        let previous = self.states[index];
        self.states[index] = state;
        if previous != state {
            self.update_power_chunk(pos, previous, state);
            if self.hybrid_tracking {
                self.hybrid_changed_blocks.push((pos, previous, state));
            }
            self.mark_dirty_index(index);
            self.touch_entity_watch(index);
            self.bump_gen();
            #[cfg(feature = "live-wire-plans")]
            {
                self.live.changed(index, previous, state);
                self.wire_nets.changed(index, previous, state);
            }
        }
        Some(previous)
    }

    /// Write `state` at `pos` only if it differs from the current state,
    /// returning `Some(previous)` when a change occurred and `None` otherwise.
    ///
    /// Computes the flat index once on the common interior path.
    #[inline]
    pub(crate) fn swap(&mut self, pos: Pos, state: StateId) -> Option<StateId> {
        if let Some(index) = self.index(pos) {
            let previous = self.states[index];
            if previous == state {
                return None;
            }
            self.states[index] = state;
            self.update_power_chunk(pos, previous, state);
            if self.hybrid_tracking {
                self.hybrid_changed_blocks.push((pos, previous, state));
            }
            self.mark_dirty_index(index);
            self.touch_entity_watch(index);
            self.bump_gen();
            #[cfg(feature = "live-wire-plans")]
            {
                self.live.changed(index, previous, state);
                self.wire_nets.changed(index, previous, state);
            }
            return Some(previous);
        }
        if state == StateId::AIR || !self.grow_to_include(pos) {
            return None;
        }
        let index = self.index(pos)?;
        let previous = self.states[index];
        if previous == state {
            return None;
        }
        self.states[index] = state;
        self.update_power_chunk(pos, previous, state);
        if self.hybrid_tracking {
            self.hybrid_changed_blocks.push((pos, previous, state));
        }
        self.mark_dirty_index(index);
        self.touch_entity_watch(index);
        self.bump_gen();
        #[cfg(feature = "live-wire-plans")]
        {
            self.live.changed(index, previous, state);
            self.wire_nets.changed(index, previous, state);
        }
        Some(previous)
    }

    /// Write a wire power-only change (same wire block and connection shape).
    /// Bumps `state_gen` (so pistons/blocks see the new wire power) while
    /// preserving `non_wire_gen` (because `block_signal` ignores all wire power).
    #[inline]
    pub(crate) fn swap_wire_power(&mut self, pos: Pos, state: StateId) -> Option<StateId> {
        let index = self.index(pos)?;
        let previous = self.states[index];
        if previous == state {
            return None;
        }
        self.states[index] = state;
        self.update_power_chunk(pos, previous, state);
        if self.hybrid_tracking {
            self.hybrid_changed_blocks.push((pos, previous, state));
        }
        self.mark_dirty_index(index);
        self.touch_entity_watch(index);
        self.bump_state_gen();
        #[cfg(feature = "live-wire-plans")]
        {
            self.live.changed(index, previous, state);
            self.wire_nets.changed(index, previous, state);
        }
        Some(previous)
    }

    /// The state of the neighbour one block `dir` from `pos`.
    pub fn neighbor(&self, pos: Pos, dir: Dir) -> StateId {
        self.get(pos.offset(dir))
    }

    /// Whether `pos` is inside the simulated region.
    pub fn contains(&self, pos: Pos) -> bool {
        self.bounds.contains(pos)
    }

    /// Toggle the per-world cache for ordinary vanilla dust input queries and
    /// compiled wire networks. Turning it off releases the caches without
    /// changing simulation state.
    #[cfg(feature = "live-wire-plans")]
    pub fn set_live_wire_plans(&mut self, enabled: bool) {
        self.live.set_enabled(enabled);
        self.wire_nets.set_enabled(enabled);
    }

    /// Toggle opt-in fast (Alternate-Current-style) wire-network collapsing.
    ///
    /// When disabled (the default), only wire networks proven free of watching
    /// observers and non-diode/torch/lamp boundary listeners are collapsed so
    /// vanilla update order stays bit-exact. When enabled, all eligible dust
    /// networks collapse in O(N) even with pistons or observers attached.
    #[cfg(feature = "live-wire-plans")]
    pub fn set_fast_wire(&mut self, enabled: bool) {
        if enabled {
            self.live.set_enabled(true);
            self.wire_nets.set_enabled(true);
        }
        self.wire_nets.set_fast_wire(enabled);
    }

    /// Whether opt-in fast wire-network collapsing is enabled.
    #[cfg(feature = "live-wire-plans")]
    #[inline]
    pub fn fast_wire(&self) -> bool {
        self.wire_nets.fast_wire()
    }

    /// Inspect wire-network collapsing statistics.
    #[cfg(feature = "live-wire-plans")]
    pub fn wire_net_stats(&self) -> crate::WireNetStats {
        self.wire_nets.stats()
    }

    #[cfg(feature = "live-wire-plans")]
    #[inline]
    pub(crate) fn wire_nets_enabled(&self) -> bool {
        self.wire_nets.stats().enabled
    }

    #[cfg(feature = "live-wire-plans")]
    #[inline(always)]
    pub(crate) fn wire_nets_should_try(&self) -> bool {
        self.wire_nets.should_try()
    }

    #[cfg(feature = "live-wire-plans")]
    #[inline]
    pub(crate) fn wire_nets_bypassed(&self) -> bool {
        self.wire_nets.bypassed()
    }

    #[cfg(feature = "live-wire-plans")]
    #[inline]
    pub(crate) fn clear_wire_nets(&mut self) {
        self.wire_nets.clear();
    }

    #[cfg(feature = "live-wire-plans")]
    #[inline]
    pub(crate) fn set_wire_nets_bypass(&mut self) {
        self.wire_nets.set_bypass();
    }

    #[cfg(feature = "live-wire-plans")]
    #[inline]
    pub(crate) fn interior_wire_net_base(&self, pos: Pos) -> Option<(usize, isize, isize)> {
        let reader = self.local_reader(pos)?;
        Some((reader.base, reader.row, reader.layer))
    }

    #[cfg(feature = "live-wire-plans")]
    #[inline]
    pub(crate) fn is_hybrid_tracking(&self) -> bool {
        self.hybrid_tracking
    }

    #[cfg(feature = "live-wire-plans")]
    #[inline]
    pub(crate) fn raw_states_and_dirty_mut(&mut self) -> (&mut [StateId], &mut [u64], &mut Vec<Pos>) {
        self.bump_gen();
        self.entity_block_gen = self.entity_block_gen.wrapping_add(1);
        self.power_chunks.clear();
        self.power_rules_ptr = 0;
        (&mut self.states, &mut self.dirty_pages, &mut self.dirty_comparators)
    }

    /// Mutable access to raw states, dirty page bitmap, and 4×4×4 power-chunk
    /// counts for wire power-only updates. Caller must call `bump_state_gen()`
    /// if any cell actually changes.
    #[cfg(feature = "live-wire-plans")]
    #[inline]
    pub(crate) fn raw_states_and_dirty_wire_mut(
        &mut self,
    ) -> (&mut [StateId], &mut [u64], &mut [u8], Pos, usize, usize) {
        (
            &mut self.states,
            &mut self.dirty_pages,
            &mut self.power_chunks,
            self.bounds.min,
            self.power_chunk_x,
            self.power_chunk_layer,
        )
    }

    #[cfg(feature = "live-wire-plans")]
    #[inline(always)]
    pub(crate) fn wire_net_is_exact_fallback(&mut self, base: usize) -> bool {
        self.wire_nets.is_exact_fallback(base)
    }

    #[cfg(feature = "live-wire-plans")]
    #[inline]
    pub(crate) fn take_wire_net_table(&mut self) -> Option<Box<crate::wire_net::NetTable>> {
        self.wire_nets.take_table()
    }

    #[cfg(feature = "live-wire-plans")]
    #[inline]
    pub(crate) fn restore_wire_net_table(&mut self, table: Box<crate::wire_net::NetTable>) {
        self.wire_nets.restore_table(table);
    }

    /// Inspect local dust plans without querying power or advancing time.
    #[cfg(feature = "live-wire-plans")]
    pub fn live_wire_plan_stats(&self) -> crate::LiveWireStats {
        self.live.stats()
    }

    // StateId is a newtype, so Vec's specialized equality for primitive
    // integers isn't available. A reduction lets LLVM compare many IDs at
    // once. This checks every bit, without any probabilistic fingerprint.
    #[cfg(feature = "live-wire-plans")]
    pub(crate) fn matches_frame(&self, other: &Self) -> bool {
        self.bounds == other.bounds
            && self.growth_limit == other.growth_limit
            && self.jukebox_ticks == other.jukebox_ticks
            && self.creaking_hearts == other.creaking_hearts
            && self.states.len() == other.states.len()
            && self.states.iter().zip(&other.states)
                .fold(0u16, |diff,(a,b)| diff | (a.raw() ^ b.raw())) == 0
    }

    #[cfg(feature = "live-wire-plans")]
    #[inline]
    pub(crate) fn live_inputs_with_base(
        &mut self, pos: Pos, info: &std::sync::Arc<[u32]>,
    ) -> Option<(u8, u8, usize)> {
        let base = self.local_reader(pos)?.base;
        let (wire, mask) =
            self.live
                .query(&self.states, base, self.size[0] as isize, self.layer_stride as isize, info)?;
        Some((wire, mask, base))
    }

    /// Every position holding a state other than air, in storage order.
    ///
    /// Storage order is deterministic, which matters: anything derived from this
    /// feeds traces, and traces are compared byte for byte.
    pub fn iter_non_air(&self) -> impl Iterator<Item = (Pos, StateId)> + '_ {
        self.states
            .iter()
            .enumerate()
            .filter(|(_, state)| **state != StateId::AIR)
            .filter_map(|(index, state)| self.bounds.position_of(index).map(|pos| (pos, *state)))
    }

    /// How many blocks are not air.
    pub fn non_air_count(&self) -> usize {
        self.states
            .iter()
            .filter(|state| **state != StateId::AIR)
            .count()
    }

    /// The raw backing slice, in storage order.
    pub fn raw_states(&self) -> &[StateId] {
        &self.states
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_cursor_matches_reads_for_every_offset_and_growth() {
        for origin in [Pos::new(-20, -30, -40), Pos::new(i32::MIN, 0, 0), Pos::new(i32::MAX - 8, 0, 0)] {
            let mut world = World::new(Bounds::new(origin, Pos::new(origin.x + 8, origin.y + 8, origin.z + 8)));
            for x in 0..9 { for y in 0..9 { for z in 0..9 {
                world.set(Pos::new(origin.x + x, origin.y + y, origin.z + z), StateId((1 + x + y * 9 + z * 81) as u16));
            } } }
            for grown in [false, true] {
                if grown { assert!(world.grow_to_include(Pos::new(origin.x, origin.y + 10, origin.z))); }
                for x in 0..9 { for y in 0..9 { for z in 0..9 {
                    let pos = Pos::new(origin.x + x, origin.y + y, origin.z + z);
                    if let Some(cursor) = world.local_reader(pos) {
                        for dx in -2..=2 { for dy in -2..=2 { for dz in -2..=2 {
                            assert_eq!(cursor.get([dx, dy, dz]), world.get(Pos::new(pos.x + dx, pos.y + dy, pos.z + dz)));
                        } } }
                    } else if !grown { assert!(x < 2 || y < 2 || z < 2 || x > 6 || y > 6 || z > 6); }
                } } }
            }
        }
        let world = World::new(Bounds::new(Pos::new(0, 0, 0), Pos::new(3, 3, 3)));
        assert!(world.local_reader(Pos::new(2, 2, 2)).is_none());
    }

    #[test]
    fn neighbour_batch_matches_individual_reads_at_borders_and_after_growth() {
        for origin in [Pos::new(-7, -9, -11), Pos::new(i32::MIN, 0, 0),
            Pos::new(i32::MAX - 4, 0, 0)] {
            for width in 1..=5 {
                let mut world = World::new(Bounds::new(origin,
                    Pos::new(origin.x + (width - 1), origin.y + 4, origin.z + 4)));
                for x in 0..width { for y in 0..5 { for z in 0..5 {
                    world.set(Pos::new(origin.x + x, origin.y + y, origin.z + z),
                        StateId((1 + x + 5 * z + 25 * y) as u16));
                } } }
                let check = |world: &World| {
                    for x in -1..=width { for y in -1..=5 { for z in -1..=5 {
                        let pos = Pos::new(origin.x.wrapping_add(x), origin.y + y, origin.z + z);
                        let expected = crate::pos::ALL_DIRS.map(|dir| {
                            let (dx, dy, dz) = dir.delta();
                            world.get(Pos::new(pos.x.wrapping_add(dx), pos.y.wrapping_add(dy), pos.z.wrapping_add(dz)))
                        });
                        assert_eq!(world.neighbours(pos), expected, "at {pos:?}");
                    } } }
                };
                check(&world);
                assert!(world.grow_to_include(Pos::new(origin.x, origin.y + 6, origin.z)));
                check(&world);
            }
        }
    }

    fn small() -> World {
        World::new(Bounds::new(Pos::new(0, 0, 0), Pos::new(3, 3, 3)))
    }

    #[test]
    fn a_new_world_is_entirely_air() {
        let world = small();
        assert_eq!(world.non_air_count(), 0);
        assert_eq!(world.get(Pos::new(1, 1, 1)), StateId::AIR);
        assert_eq!(world.raw_states().len(), 64);
    }

    #[test]
    fn set_returns_the_previous_state() {
        let mut world = small();
        let stone = StateId(7);
        assert_eq!(world.set(Pos::new(1, 1, 1), stone), Some(StateId::AIR));
        assert_eq!(world.get(Pos::new(1, 1, 1)), stone);
        assert_eq!(world.set(Pos::new(1, 1, 1), StateId(8)), Some(stone));
    }

    #[test]
    fn out_of_bounds_reads_air() {
        // Documented divergence: neighbours outside the region read as air so the
        // tick loop needs no edge branches. Pinned here so it stays a decision.
        // Reading does *not* grow the region — only writing does.
        let world = small();
        assert_eq!(world.get(Pos::new(99, 0, 0)), StateId::AIR);
        assert_eq!(world.bounds(), small().bounds());
    }

    #[test]
    fn a_block_written_outside_grows_the_region_to_hold_it() {
        let mut world = small();
        let outside = Pos::new(99, 0, 0);
        assert_eq!(world.set(outside, StateId(7)), Some(StateId::AIR));
        assert_eq!(world.get(outside), StateId(7));
        assert_eq!(world.non_air_count(), 1);
        assert!(world.bounds().contains(outside));
    }

    #[test]
    fn growing_keeps_everything_already_placed() {
        let mut world = small();
        let (a, b) = (Pos::new(1, 1, 1), Pos::new(3, 2, 0));
        world.set(a, StateId(7));
        world.set(b, StateId(9));
        world.set(Pos::new(-40, 0, 0), StateId(5));
        assert_eq!(world.get(a), StateId(7));
        assert_eq!(world.get(b), StateId(9));
        assert_eq!(world.non_air_count(), 3);
    }

    #[test]
    fn air_written_outside_does_not_grow_the_region() {
        // A machine clears the cells behind itself every step. Growing for
        // those would enlarge the world in the direction it is leaving.
        let mut world = small();
        let before = world.bounds();
        assert_eq!(world.set(Pos::new(99, 0, 0), StateId::AIR), None);
        assert_eq!(world.bounds(), before);
    }

    #[test]
    fn growth_stops_at_the_limit_and_changes_nothing_when_it_refuses() {
        let mut world = small();
        world.set_growth_limit(0);
        let before = world.bounds();
        assert_eq!(world.set(Pos::new(99, 0, 0), StateId(7)), None);
        assert_eq!(world.bounds(), before);
        assert_eq!(world.non_air_count(), 0);
    }

    #[test]
    fn a_wild_coordinate_is_refused_rather_than_overflowing_the_extent() {
        // `Bounds::size` subtracts in i32 and `volume` multiplies into u64;
        // both overflow long before this coordinate, so the cap has to be
        // decided without going through either.
        let mut world = small();
        for far in [i32::MAX, i32::MIN, 2_000_000_000, -2_000_000_000] {
            assert_eq!(world.set(Pos::new(far, far, far), StateId(7)), None);
            assert_eq!(world.bounds(), small().bounds());
            assert_eq!(world.non_air_count(), 0);
        }
    }

    #[test]
    fn growth_overshoots_so_travel_does_not_reallocate_every_block() {
        let mut world = small();
        world.set(Pos::new(4, 0, 0), StateId(7));
        let grown = world.bounds();
        // The next few blocks along are already covered by the overshoot.
        world.set(Pos::new(5, 0, 0), StateId(7));
        assert_eq!(world.bounds(), grown);
    }

    #[test]
    fn neighbor_reads_follow_the_direction_deltas() {
        let mut world = small();
        let marker = StateId(3);
        world.set(Pos::new(1, 2, 1), marker);
        assert_eq!(world.neighbor(Pos::new(1, 1, 1), Dir::Up), marker);
        assert_eq!(world.neighbor(Pos::new(1, 3, 1), Dir::Down), marker);
    }

    #[test]
    fn iter_non_air_is_deterministic_and_complete() {
        let mut world = small();
        world.set(Pos::new(3, 0, 0), StateId(1));
        world.set(Pos::new(0, 0, 0), StateId(2));
        world.set(Pos::new(0, 2, 1), StateId(3));

        let first: Vec<_> = world.iter_non_air().collect();
        let second: Vec<_> = world.iter_non_air().collect();
        assert_eq!(first, second, "iteration order must be stable for traces");
        assert_eq!(first.len(), 3);
        // Storage order is y-major, so (0,0,0) precedes (3,0,0) precedes (0,2,1).
        assert_eq!(first[0].0, Pos::new(0, 0, 0));
        assert_eq!(first[1].0, Pos::new(3, 0, 0));
        assert_eq!(first[2].0, Pos::new(0, 2, 1));
    }

    #[test]
    fn cloning_gives_an_independent_world() {
        // Checkpoints are clones, so this property is the checkpoint guarantee.
        let mut world = small();
        world.set(Pos::new(1, 1, 1), StateId(5));
        let snapshot = world.clone();
        world.set(Pos::new(1, 1, 1), StateId(9));
        assert_eq!(snapshot.get(Pos::new(1, 1, 1)), StateId(5));
        assert_eq!(world.get(Pos::new(1, 1, 1)), StateId(9));
    }
}

#[cfg(test)]
mod layout_tests {
    use super::*;
    #[test]
    fn cached_layout_matches_bounds_at_negative_and_extreme_coordinates() {
        for start in [-20, i32::MIN, i32::MAX - 8] {
            let bounds = Bounds::new(Pos::new(start, start, start), Pos::new(start+3, start+4, start+5));
            let world = World::new(bounds);
            for x in [i32::MIN, -21, -20, -18, 0, i32::MAX, start, start+3, start+4] {
                for y in [start, start+4, start+5, i32::MIN, i32::MAX] {
                    for z in [start, start+5, start+6, i32::MIN, i32::MAX] {
                        let p = Pos::new(x,y,z);
                        assert_eq!(world.index(p), bounds.index(p), "{p:?}");
                    }
                }
            }
        }
    }
}
