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

const MEMO_SLOTS: usize = 2048;
const MEMO_MASK: usize = MEMO_SLOTS - 1;
const ANALOG_MEMO_SLOTS: usize = 512;
const ANALOG_MEMO_MASK: usize = ANALOG_MEMO_SLOTS - 1;
const WIRE_SETTLED_SLOTS: usize = 512;
const WIRE_SETTLED_MASK: usize = WIRE_SETTLED_SLOTS - 1;
const WIRE_SETTLED_GEN_MASK: u64 = 0x0F_FFFF_FFFF;
const PISTON_NOOP_SLOTS: usize = 512;
const PISTON_NOOP_MASK: usize = PISTON_NOOP_SLOTS - 1;
const WIRE_DIAMOND_SLOTS: usize = 1024;
const WIRE_DIAMOND_MASK: usize = WIRE_DIAMOND_SLOTS - 1;
const WIRE_DIAMOND_GEN_MASK: u64 = 0x7FFF;
const WIRE_DIAMOND_IDX_LIMIT: usize = 1usize << 24;
const GEN_MASK: u64 = 0x0FFF_FFFF;
const NON_WIRE_GEN_MASK: u64 = 0x1F_FFFF;
const IDX26_LIMIT: usize = 1usize << 26;
const TAG47_MASK: u64 = 0x0000_7FFF_FFFF_FFFF;

/// Bit 22 of `power_emit_mask`: set on any state that can alter `is_powered` /
/// `piston_is_powered` (emitters, conductors, wires, top-sturdy wire-step blocks,
/// wire-redirecting blocks, or unknown states). Clear on `air`, `moving_piston`,
/// non-down `piston_head`, etc., allowing `bool_power_gen` to survive those writes.
pub(crate) const POWER_AFFECTS_BIT: u32 = 1 << 22;

#[cfg(feature = "live-wire-plans")]
const HOOK_HYBRID: u8 = 1 << 0;
const HOOK_DIRTY: u8 = 1 << 1;
const HOOK_ENTITY_WATCH: u8 = 1 << 2;
const HOOK_CELL_WATCH: u8 = 1 << 3;

/// Cells another engine wants to hear about, and what became of them.
#[derive(Clone)]
struct CellWatch {
    /// The region when the watch began. The world may grow since.
    bounds: Bounds,
    /// Four bits a cell: which of `masks` it is watched with.
    bits: Vec<u64>,
    masks: [u16; 4],
    /// By state. States interned later belong to no class.
    class: Vec<u16>,
    hits: Vec<Pos>,
}

impl CellWatch {
    fn slot(&self, pos: Pos) -> Option<usize> {
        let (min, max) = (self.bounds.min, self.bounds.max);
        self.bounds.contains(pos).then(|| {
            let row = (max.x - min.x + 1) as usize;
            let layer = row * (max.z - min.z + 1) as usize;
            let (x, y, z) = (pos.x - min.x, pos.y - min.y, pos.z - min.z);
            4 * (y as usize * layer + z as usize * row + x as usize)
        })
    }

    fn note(&mut self, pos: Pos, previous: StateId, state: StateId) {
        let Some(slot) = self.slot(pos) else {
            return;
        };
        let (word, shift) = (slot >> 6, slot & 63);
        let watched = (self.bits[word] >> shift) & 15;
        if watched == 0 {
            return;
        }
        let class = |s: StateId| self.class.get(s.raw() as usize).copied().unwrap_or(u16::MAX);
        let (was, is) = (class(previous), class(state));
        let masks = self.masks.iter().enumerate().filter(|(i, _)| watched & (1 << i) != 0);
        if was != is && masks.fold(0, |all, (_, mask)| all | mask) & (was | is) != 0 {
            // Once is enough, and keeps the list short if nobody reads it.
            self.bits[word] &= !(15 << shift);
            self.hits.push(pos);
        }
    }
}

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
    /// `non_wire_gen`-stamped L1 cache of wire cell indices whose connected
    /// component failed falling-edge compression (observer/comparator/live source),
    /// preventing repeated O(L) failed BFS walks across a 15->0 falling wave.
    wire_compress_fail: Box<[AtomicU64; 512]>,
}

impl Default for SignalMemo {
    fn default() -> Self {
        Self {
            rules_ptr: AtomicUsize::new(0),
            block_signal: Box::new(std::array::from_fn(|_| AtomicU64::new(0))),
            piston_powered: Box::new(std::array::from_fn(|_| AtomicU64::new(0))),
            analog_signal: Box::new(std::array::from_fn(|_| AtomicU64::new(0))),
            wire_compress_fail: Box::new(std::array::from_fn(|_| AtomicU64::new(0))),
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
        for slot in self.wire_compress_fail.iter() {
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
pub const DEFAULT_GROWTH_LIMIT: u64 = 128_000_000;

/// How much the region overshoots a write that lands outside it.
///
/// Growing to exactly the offending block would reallocate on every step of a
/// machine that moves one block at a time. A chunk's worth of slack amortises
/// that to one reallocation per 16 blocks travelled.
const GROWTH_STEP: i32 = 16;

/// What a block entity is in the middle of, with timers in ticks.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Working {
    /// A furnace that burns, cooks or is about to.
    Furnace { lit: i32, cooked: i32, cook_time: i32 },
    /// A crafter that just crafted, and how long it still shows it.
    Crafter { left: u8 },
    /// A sculk sensor with something to hear.
    Sculk(crate::sculk::Listening),
}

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
    /// Monotonic generation bumped on every non-wire mutation and on wire-power
    /// mutations that cross `0 <-> >0` (boolean redstone power transitions).
    bool_power_gen: u64,
    /// Monotonic generation bumped whenever any container inventory mutates.
    inv_gen: u64,
    /// Monotonic generation bumped only when `grow_to_include` changes bounds.
    bounds_gen: u32,
    /// Packed fast-check bitmask of active optional write hooks (`HOOK_*`).
    write_hooks: u8,
    cell_watch: Option<Box<CellWatch>>,
    memo: SignalMemo,
    /// Generation-stamped L1 cache of wire flat indices already proven settled
    /// at the current `state_gen`: `(gen36 << 28) | (world_idx & 0x0FFF_FFFF)`.
    wire_settled: Box<[u64; WIRE_SETTLED_SLOTS]>,
    /// `bool_power_gen`-stamped L1 cache of vanilla piston flat indices already
    /// proven no-op (`powered == extended` without comparators) across wire
    /// falling edges that do not cross `0 <-> >0`.
    piston_noop: Box<[u64; PISTON_NOOP_SLOTS]>,
    /// Generation bumped ONLY when `cell_active` changes (listener created/destroyed
    /// or `rebuild_power_chunks`), never on inert block moves or state flips.
    cell_active_gen: u64,
    /// L1-resident 8 KB memo mapping `(cell_active_gen_15, base0_24) -> diamond25`
    /// for the 25-cell L1-radius-2 neighbor activity diamond of a wire, eliminating
    /// 13 L2 `cell_active` loads on resumes and repeated falling-edge updates.
    wire_diamond_memo: Box<[u64; WIRE_DIAMOND_SLOTS]>,
    /// Conservative 1-bit-per-64-flat-cell occupancy bitset of pages that have
    /// held at least one non-air block, enabling sparse O(non-empty) scans.
    non_air_pages: Vec<u64>,
    /// Mirrors `Simulation::upd_log.is_some()` so handlers running inside a
    /// `TickCtx::drain()` still know when delivered updates are being recorded.
    pub(crate) recording_updates: bool,
    /// Remaining playback ticks, counted in block-entity order. Part of the
    /// checkpoint even when two jukeboxes have identical block states.
    pub(crate) jukebox_ticks: std::collections::HashMap<Pos, u32, crate::pos::PosBuildHasher>,
    /// Linked entity id and cached comparator strength at each awake heart.
    pub(crate) creaking_hearts: std::collections::HashMap<Pos, (u32, u8), crate::pos::PosBuildHasher>,
    /// Static item frames `(block_pos, facing, analog_output)` for comparator reads.
    pub(crate) item_frames: Vec<(Pos, Dir, u8)>,
    /// Furnaces with something to do and crafters showing `crafting=true`.
    pub(crate) working: std::collections::HashMap<Pos, Working, crate::pos::PosBuildHasher>,
    /// Dust loaded with nothing under it, which stays there. `None` until the
    /// first block runs.
    pub(crate) floating_dust: Option<std::collections::HashSet<Pos, crate::pos::PosBuildHasher>>,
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
    /// `(pos, carried_state)` for piston moves currently in the landing batch
    /// (`due` in `phases.rs`), so an earlier landing querying a neighbour still
    /// represented as `moving_piston` can inspect the block it carries.
    landing_carried: Vec<(Pos, StateId)>,
    landing_cursor: usize,
    /// Small `(pos, facing, state_gen)` cache for resolved extend push plans so
    /// `Piston::on_block_event` reuses the exact plan computed in `on_neighbor_changed`
    /// whenever no block mutated in between.
    push_plan_cache: Vec<(Pos, Dir, u64, crate::piston::SmallPushPlan)>,
    /// 4×4×4 subchunk counts of power-emitting blocks packed into `u16`:
    /// low byte (`& 0x00FF`) = non-wire `INFO_POWERED` count (0..=64),
    /// high byte (`>> 8`) = `INFO_LIT_WIRE` count (0..=64).
    /// Keyed by `(power_rules_ptr, chunk_meta_version)`.
    power_rules_ptr: usize,
    chunk_meta_version: u64,
    /// Per-`StateId` packed `u32`: low 16 bits = power delta, bits 16..20 = listener bits.
    power_emit_mask: Vec<u32>,
    power_chunks: Vec<u16>,
    /// Conservative 4-bit-per-4×4×4-subchunk listener bitmask (2 subchunks per byte):
    /// bit 0 = nb listener, bit 1 = shape listener, bit 2 = wire shape watcher.
    chunk_listener_bits: Vec<u8>,
    /// Exact 2-bit-per-cell active-listener bitset (32 cells per `u64`, 8× smaller
    /// than `states`, L2-resident): bit 0 = `nb_action != SKIP`, bit 1 = `shape_action != SKIP`.
    /// Almost 100% read-only during simulation (only mutates on listener-class changes).
    cell_active: Vec<u64>,
    /// Initial piston and wire counts tallied during `rebuild_power_chunks` so
    /// `wire_net` bypasses piston-dominated worlds in O(1) without a second full scan.
    initial_piston_count: usize,
    initial_wire_count: usize,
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
            && self.item_frames == other.item_frames
            && self.working == other.working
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
            .field("item_frames", &self.item_frames)
            .field("working", &self.working)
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
        let vol = bounds.volume() as usize;
        let pages = (vol + 63) >> 6;
        let page_words = (pages + 63) >> 6;
        Self {
            #[cfg(feature = "live-wire-plans")]
            live: Default::default(),
            #[cfg(feature = "live-wire-plans")]
            wire_nets: Default::default(),
            size,
            layer_stride: size[0] as usize * size[2] as usize,
            bounds,
            states: vec![StateId::AIR; vol],
            state_gen: 1,
            non_wire_gen: 1,
            bool_power_gen: 1,
            inv_gen: 1,
            bounds_gen: 0,
            write_hooks: 0,
            cell_watch: None,
            memo: SignalMemo::default(),
            wire_settled: Box::new([0u64; WIRE_SETTLED_SLOTS]),
            piston_noop: Box::new([0u64; PISTON_NOOP_SLOTS]),
            cell_active_gen: 1,
            wire_diamond_memo: Box::new([0u64; WIRE_DIAMOND_SLOTS]),
            non_air_pages: vec![0u64; page_words],
            recording_updates: false,
            growth_limit: DEFAULT_GROWTH_LIMIT,
            jukebox_ticks: Default::default(),
            creaking_hearts: Default::default(),
            item_frames: Vec::new(),
            working: Default::default(),
            floating_dust: None,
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
            landing_carried: Vec::new(),
            landing_cursor: 0,
            push_plan_cache: Vec::new(),
            power_rules_ptr: 0,
            chunk_meta_version: 0,
            power_emit_mask: Vec::new(),
            power_chunks: Vec::new(),
            chunk_listener_bits: Vec::new(),
            cell_active: Vec::new(),
            initial_piston_count: 0,
            initial_wire_count: 0,
            power_chunk_x: 0,
            power_chunk_layer: 0,
        }
    }

    #[inline(always)]
    pub(crate) fn set_landing_carried(&mut self, entries: impl Iterator<Item = (Pos, StateId)>) {
        self.landing_carried.clear();
        self.landing_carried.extend(entries);
        self.landing_cursor = 0;
    }

    #[inline(always)]
    pub(crate) fn advance_landing_cursor(&mut self) {
        if self.landing_cursor < self.landing_carried.len() {
            self.landing_cursor += 1;
        }
    }

    #[inline(always)]
    pub(crate) fn clear_landing_carried(&mut self) {
        self.landing_carried.clear();
        self.landing_cursor = 0;
    }

    /// The carried block state for a `moving_piston` at `pos` that is due to
    /// land later in the current tick's landing batch, if any.
    #[inline]
    pub(crate) fn landing_carried_state(&self, pos: Pos) -> Option<StateId> {
        self.landing_carried
            .get(self.landing_cursor..)?
            .iter()
            .find(|(p, _)| *p == pos)
            .map(|(_, s)| *s)
    }

    #[inline(always)]
    pub(crate) fn bounds_gen(&self) -> u32 {
        self.bounds_gen
    }

    #[inline(always)]
    fn mark_non_air_index(&mut self, index: usize) {
        let word = index >> 12;
        if let Some(slot) = self.non_air_pages.get_mut(word) {
            let bit = 1u64 << ((index >> 6) & 63);
            if (*slot & bit) == 0 {
                *slot |= bit;
            }
        }
    }

    /// Visit every non-empty 64-cell page `(page_start_idx, slice)` in storage order.
    #[cfg(feature = "live-wire-plans")]
    #[inline]
    pub(crate) fn for_each_non_air_page(&self, mut visit: impl FnMut(usize, &[StateId])) {
        let total = self.states.len();
        for (wi, &word) in self.non_air_pages.iter().enumerate() {
            let mut w = word;
            if w == 0 {
                continue;
            }
            let base_page = wi << 6;
            while w != 0 {
                let tz = w.trailing_zeros() as usize;
                w &= w - 1;
                let start = (base_page + tz) << 6;
                if start >= total {
                    break;
                }
                let end = (start + 64).min(total);
                visit(start, &self.states[start..end]);
            }
        }
    }

    /// Visit every non-air `(flat_index, StateId)` in storage order, skipping empty
    /// 64-cell pages and 8-wide air runs.
    #[cfg(feature = "live-wire-plans")]
    #[inline]
    pub(crate) fn for_each_non_air_state(&self, mut visit: impl FnMut(usize, StateId)) {
        self.for_each_non_air_page(|start, page| {
            let mut i = 0usize;
            let n = page.len();
            while i + 8 <= n {
                let s0 = page[i];
                let s1 = page[i + 1];
                let s2 = page[i + 2];
                let s3 = page[i + 3];
                let s4 = page[i + 4];
                let s5 = page[i + 5];
                let s6 = page[i + 6];
                let s7 = page[i + 7];
                if (s0.raw()
                    | s1.raw()
                    | s2.raw()
                    | s3.raw()
                    | s4.raw()
                    | s5.raw()
                    | s6.raw()
                    | s7.raw())
                    != 0
                {
                    if s0 != StateId::AIR { visit(start + i, s0); }
                    if s1 != StateId::AIR { visit(start + i + 1, s1); }
                    if s2 != StateId::AIR { visit(start + i + 2, s2); }
                    if s3 != StateId::AIR { visit(start + i + 3, s3); }
                    if s4 != StateId::AIR { visit(start + i + 4, s4); }
                    if s5 != StateId::AIR { visit(start + i + 5, s5); }
                    if s6 != StateId::AIR { visit(start + i + 6, s6); }
                    if s7 != StateId::AIR { visit(start + i + 7, s7); }
                }
                i += 8;
            }
            while i < n {
                let s = page[i];
                if s != StateId::AIR {
                    visit(start + i, s);
                }
                i += 1;
            }
        });
    }

    #[inline(always)]
    pub(crate) fn is_wire_settled(&self, world_idx: usize) -> bool {
        if world_idx >= (1usize << 28) {
            return false;
        }
        let expected = ((self.state_gen & WIRE_SETTLED_GEN_MASK) << 28) | (world_idx as u64);
        let slot = (world_idx.wrapping_mul(0x9E37_79B9) >> 23) & WIRE_SETTLED_MASK;
        self.wire_settled[slot] == expected
    }

    #[inline(always)]
    pub(crate) fn mark_wire_settled(&mut self, world_idx: usize) {
        if world_idx >= (1usize << 28) {
            return;
        }
        let tag = ((self.state_gen & WIRE_SETTLED_GEN_MASK) << 28) | (world_idx as u64);
        let slot = (world_idx.wrapping_mul(0x9E37_79B9) >> 23) & WIRE_SETTLED_MASK;
        self.wire_settled[slot] = tag;
    }

    /// Combined single-hash check for `is_wire_settled(idx) || is_piston_noop(idx)`.
    /// Both tables share `512` slots and the exact same multiplicative hash shift,
    /// cutting per-neighbor work in `notify_wire_neighbors` and `notify_batch_at`.
    #[inline(always)]
    pub(crate) fn is_wire_settled_or_piston_noop(&self, world_idx: usize) -> bool {
        if world_idx >= (1usize << 28) {
            return false;
        }
        let slot = (world_idx.wrapping_mul(0x9E37_79B9) >> 23) & WIRE_SETTLED_MASK;
        let idx64 = world_idx as u64;
        let wire_expected = ((self.state_gen & WIRE_SETTLED_GEN_MASK) << 28) | idx64;
        if self.wire_settled[slot] == wire_expected {
            return true;
        }
        let piston_expected = ((self.bool_power_gen & GEN_MASK) << 28) | idx64;
        self.piston_noop[slot] == piston_expected
    }

    /// Ensure 4×4×4 subchunk power-source counts and listener masks are
    /// initialized for `(rules_ptr, meta_version)`. O(1) check after first init.
    #[inline]
    pub(crate) fn ensure_power_chunks(
        &mut self,
        rules_ptr: usize,
        meta_version: u64,
        mask: &[u32],
    ) {
        if rules_ptr == 0 || mask.is_empty() {
            return;
        }
        if self.power_rules_ptr == rules_ptr
            && self.chunk_meta_version == meta_version
            && !self.power_chunks.is_empty()
        {
            return;
        }
        self.power_rules_ptr = rules_ptr;
        self.chunk_meta_version = meta_version;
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
        let nchunks = pcy * pc_layer;
        self.power_chunk_x = pcx;
        self.power_chunk_layer = pc_layer;
        self.power_chunks.clear();
        self.power_chunks.resize(nchunks, 0);
        self.chunk_listener_bits.clear();
        self.chunk_listener_bits.resize((nchunks + 1) >> 1, 0);
        let total = self.states.len();
        self.cell_active.clear();
        self.cell_active.resize((total + 31) >> 5, 0);
        self.initial_piston_count = 0;
        self.initial_wire_count = 0;
        self.bump_cell_active_gen();
        if sx == 0 || sy == 0 || sz == 0 {
            return;
        }
        let mask = &self.power_emit_mask;
        let mask_len = mask.len();
        let layer_stride = self.layer_stride;
        let states = &self.states;
        let chunks = &mut self.power_chunks;
        let lbits = &mut self.chunk_listener_bits;
        let cact = &mut self.cell_active;
        let mut piston_count = 0usize;
        let mut wire_count = 0usize;
        #[inline(always)]
        fn get_packed(mask: &[u32], mask_len: usize, st: StateId) -> u32 {
            let raw = st.raw() as usize;
            if raw < mask_len {
                mask[raw]
            } else {
                // Unregistered non-air block: conservatively mark all listeners.
                0x0007_0000
            }
        }
        #[inline(always)]
        #[allow(clippy::too_many_arguments)]
        fn apply_chunk(
            chunks: &mut [u16],
            lbits: &mut [u8],
            cact: &mut [u64],
            piston_count: &mut usize,
            wire_count: &mut usize,
            cell_idx: usize,
            cidx: usize,
            packed: u32,
        ) {
            let p = packed as u16;
            if p != 0 {
                chunks[cidx] = chunks[cidx].wrapping_add(p);
            }
            let l = ((packed >> 16) & 0x0F) as u8;
            if l != 0 {
                let slot = &mut lbits[cidx >> 1];
                let shifted = l << ((cidx & 1) << 2);
                if (*slot & shifted) != shifted {
                    *slot |= shifted;
                }
                let ca = u64::from(l & 3);
                if ca != 0 {
                    cact[cell_idx >> 5] |= ca << ((cell_idx & 31) << 1);
                }
            }
            *piston_count += ((packed >> 20) & 1) as usize;
            *wire_count += ((packed >> 21) & 1) as usize;
        }
        #[inline(always)]
        #[allow(clippy::too_many_arguments)]
        fn add_cell(
            chunks: &mut [u16],
            lbits: &mut [u8],
            cact: &mut [u64],
            piston_count: &mut usize,
            wire_count: &mut usize,
            idx: usize,
            packed: u32,
            sx: usize,
            layer_stride: usize,
            pcx: usize,
            pc_layer: usize,
        ) {
            let y = idx / layer_stride;
            let rem = idx - y * layer_stride;
            let z = rem / sx;
            let x = rem - z * sx;
            let cidx = (y >> 2) * pc_layer + (z >> 2) * pcx + (x >> 2);
            apply_chunk(chunks, lbits, cact, piston_count, wire_count, idx, cidx, packed);
        }
        for (wi, &word) in self.non_air_pages.iter().enumerate() {
            let mut w = word;
            if w == 0 {
                continue;
            }
            let base_page = wi << 6;
            while w != 0 {
                let tz = w.trailing_zeros() as usize;
                w &= w - 1;
                let start = (base_page + tz) << 6;
                if start >= total {
                    break;
                }
                let end = (start + 64).min(total);
                let page = &states[start..end];
                let mut i = 0usize;
                let n = page.len();
                let mut row_base_cidx = usize::MAX;
                let mut row_x0 = 0usize;
                let mut row_checked = false;
                while i + 4 <= n {
                    let s0 = page[i];
                    let s1 = page[i + 1];
                    let s2 = page[i + 2];
                    let s3 = page[i + 3];
                    if (s0.raw() | s1.raw() | s2.raw() | s3.raw()) == 0 {
                        i += 4;
                        continue;
                    }
                    let e0 = get_packed(mask, mask_len, s0);
                    let e1 = get_packed(mask, mask_len, s1);
                    let e2 = get_packed(mask, mask_len, s2);
                    let e3 = get_packed(mask, mask_len, s3);
                    if (e0 | e1 | e2 | e3) != 0 {
                        if !row_checked {
                            row_checked = true;
                            let y = start / layer_stride;
                            let rem = start - y * layer_stride;
                            let z = rem / sx;
                            let x = rem - z * sx;
                            if x + n <= sx {
                                row_base_cidx = (y >> 2) * pc_layer + (z >> 2) * pcx;
                                row_x0 = x;
                            }
                        }
                        if row_base_cidx != usize::MAX {
                            if e0 != 0 {
                                apply_chunk(
                                    chunks,
                                    lbits,
                                    cact,
                                    &mut piston_count,
                                    &mut wire_count,
                                    start + i,
                                    row_base_cidx + ((row_x0 + i) >> 2),
                                    e0,
                                );
                            }
                            if e1 != 0 {
                                apply_chunk(
                                    chunks,
                                    lbits,
                                    cact,
                                    &mut piston_count,
                                    &mut wire_count,
                                    start + i + 1,
                                    row_base_cidx + ((row_x0 + i + 1) >> 2),
                                    e1,
                                );
                            }
                            if e2 != 0 {
                                apply_chunk(
                                    chunks,
                                    lbits,
                                    cact,
                                    &mut piston_count,
                                    &mut wire_count,
                                    start + i + 2,
                                    row_base_cidx + ((row_x0 + i + 2) >> 2),
                                    e2,
                                );
                            }
                            if e3 != 0 {
                                apply_chunk(
                                    chunks,
                                    lbits,
                                    cact,
                                    &mut piston_count,
                                    &mut wire_count,
                                    start + i + 3,
                                    row_base_cidx + ((row_x0 + i + 3) >> 2),
                                    e3,
                                );
                            }
                        } else {
                            if e0 != 0 {
                                add_cell(chunks, lbits, cact, &mut piston_count, &mut wire_count, start + i, e0, sx, layer_stride, pcx, pc_layer);
                            }
                            if e1 != 0 {
                                add_cell(chunks, lbits, cact, &mut piston_count, &mut wire_count, start + i + 1, e1, sx, layer_stride, pcx, pc_layer);
                            }
                            if e2 != 0 {
                                add_cell(chunks, lbits, cact, &mut piston_count, &mut wire_count, start + i + 2, e2, sx, layer_stride, pcx, pc_layer);
                            }
                            if e3 != 0 {
                                add_cell(chunks, lbits, cact, &mut piston_count, &mut wire_count, start + i + 3, e3, sx, layer_stride, pcx, pc_layer);
                            }
                        }
                    }
                    i += 4;
                }
                while i < n {
                    let e = get_packed(mask, mask_len, page[i]);
                    if e != 0 {
                        add_cell(
                            chunks,
                            lbits,
                            cact,
                            &mut piston_count,
                            &mut wire_count,
                            start + i,
                            e,
                            sx,
                            layer_stride,
                            pcx,
                            pc_layer,
                        );
                    }
                    i += 1;
                }
            }
        }
        self.initial_piston_count = piston_count;
        self.initial_wire_count = wire_count;
    }

    #[cfg(feature = "live-wire-plans")]
    #[inline(always)]
    pub(crate) fn initial_piston_wire_counts(&self, meta_version: u64) -> Option<(usize, usize)> {
        if self.chunk_meta_version == meta_version && !self.power_chunks.is_empty() {
            Some((self.initial_piston_count, self.initial_wire_count))
        } else {
            None
        }
    }

    #[inline(always)]
    pub(crate) fn cell_active_slice(&self, meta_version: u64) -> Option<&[u64]> {
        if self.chunk_meta_version == meta_version && !self.cell_active.is_empty() {
            Some(&self.cell_active)
        } else {
            None
        }
    }

    #[inline(always)]
    fn bump_cell_active_gen(&mut self) {
        self.cell_active_gen = self.cell_active_gen.wrapping_add(1);
        if (self.cell_active_gen & WIRE_DIAMOND_GEN_MASK) == 0 {
            self.cell_active_gen = 1;
            self.wire_diamond_memo.fill(0);
        }
    }

    #[inline(always)]
    pub(crate) fn cell_active_gen(&self) -> u64 {
        self.cell_active_gen
    }

    #[inline(always)]
    pub(crate) fn wire_diamond_get(&self, base0: usize) -> Option<u32> {
        if base0 >= WIRE_DIAMOND_IDX_LIMIT {
            return None;
        }
        let slot = (base0.wrapping_mul(0x9E37_79B9) >> 22) & WIRE_DIAMOND_MASK;
        let expected = ((self.cell_active_gen & WIRE_DIAMOND_GEN_MASK) << 24) | (base0 as u64);
        let raw = self.wire_diamond_memo[slot];
        if (raw & 0x0000_007F_FFFF_FFFF) == expected {
            Some((raw >> 39) as u32)
        } else {
            None
        }
    }

    #[inline(always)]
    pub(crate) fn wire_diamond_put(&mut self, base0: usize, diamond25: u32) {
        if base0 >= WIRE_DIAMOND_IDX_LIMIT {
            return;
        }
        let slot = (base0.wrapping_mul(0x9E37_79B9) >> 22) & WIRE_DIAMOND_MASK;
        let packed = (u64::from(diamond25 & 0x01FF_FFFF) << 39)
            | ((self.cell_active_gen & WIRE_DIAMOND_GEN_MASK) << 24)
            | (base0 as u64);
        self.wire_diamond_memo[slot] = packed;
    }

    #[inline(always)]
    fn update_power_chunk(
        &mut self,
        cell_idx: usize,
        pos: Pos,
        previous: StateId,
        state: StateId,
    ) -> u8 {
        // Bit 0: emitter count crossed (`was_p != is_p`, for wire `0 <-> >0`).
        // Bit 1: either state can affect `is_powered` / `piston_is_powered`.
        if self.power_chunks.is_empty() {
            return 3;
        }
        let was_packed = self
            .power_emit_mask
            .get(previous.raw() as usize)
            .copied()
            .unwrap_or(if previous == StateId::AIR {
                0
            } else {
                0x0007_0000 | POWER_AFFECTS_BIT
            });
        let is_packed = self
            .power_emit_mask
            .get(state.raw() as usize)
            .copied()
            .unwrap_or(if state == StateId::AIR {
                0
            } else {
                0x0007_0000 | POWER_AFFECTS_BIT
            });
        let or_packed = was_packed | is_packed;
        let affects_bit = if (or_packed & POWER_AFFECTS_BIT) != 0 {
            2u8
        } else {
            0u8
        };
        if (or_packed & !POWER_AFFECTS_BIT) == 0 {
            return affects_bit;
        }
        let was_p = was_packed as u16;
        let is_p = is_packed as u16;
        let was_l = ((was_packed >> 16) & 0x0F) as u8;
        let is_l = ((is_packed >> 16) & 0x0F) as u8;
        if ((was_l ^ is_l) & 3) != 0 {
            let shift = (cell_idx & 31) << 1;
            let slot = &mut self.cell_active[cell_idx >> 5];
            *slot = (*slot & !(3u64 << shift)) | (u64::from(is_l & 3) << shift);
            self.bump_cell_active_gen();
        }
        let new_l = is_l & !was_l;
        if was_p == is_p && new_l == 0 {
            return affects_bit;
        }
        let cx = ((pos.x - self.bounds.min.x) as usize) >> 2;
        let cy = ((pos.y - self.bounds.min.y) as usize) >> 2;
        let cz = ((pos.z - self.bounds.min.z) as usize) >> 2;
        let idx = cy * self.power_chunk_layer + cz * self.power_chunk_x + cx;
        if new_l != 0 {
            let slot = &mut self.chunk_listener_bits[idx >> 1];
            let shifted = new_l << ((idx & 1) << 2);
            if (*slot & shifted) != shifted {
                *slot |= shifted;
            }
        }
        if was_p == is_p {
            return affects_bit;
        }
        let delta = is_p.wrapping_sub(was_p);
        self.power_chunks[idx] = self.power_chunks[idx].wrapping_add(delta);
        affects_bit | 1
    }

    /// Conservative union of `CHUNK_HAS_*` listener bits across the 1..=4
    /// 4×4×4 subchunks containing the 6 orthogonal neighbors of interior `pos`.
    #[inline(always)]
    pub(crate) fn orth_listener_bits_interior(&self, meta_version: u64, pos: Pos) -> u8 {
        if self.chunk_meta_version != meta_version || self.chunk_listener_bits.is_empty() {
            return 0x0F;
        }
        let rx = (pos.x - self.bounds.min.x) as usize;
        let ry = (pos.y - self.bounds.min.y) as usize;
        let rz = (pos.z - self.bounds.min.z) as usize;
        let cx = rx >> 2;
        let cy = ry >> 2;
        let cz = rz >> 2;
        let pcx = self.power_chunk_x;
        let pc_layer = self.power_chunk_layer;
        let c = cy * pc_layer + cz * pcx + cx;
        let bits = &self.chunk_listener_bits;
        #[inline(always)]
        fn nib(bits: &[u8], idx: usize) -> u8 {
            (bits[idx >> 1] >> ((idx & 1) << 2)) & 0x0F
        }
        let mut acc = nib(bits, c);
        match rx & 3 {
            0 => acc |= nib(bits, c - 1),
            3 => acc |= nib(bits, c + 1),
            _ => {}
        }
        match ry & 3 {
            0 => acc |= nib(bits, c - pc_layer),
            3 => acc |= nib(bits, c + pc_layer),
            _ => {}
        }
        match rz & 3 {
            0 => acc |= nib(bits, c - pcx),
            3 => acc |= nib(bits, c + pcx),
            _ => {}
        }
        acc
    }

    /// Conservative union of `CHUNK_HAS_*` listener bits across all 4×4×4
    /// subchunks overlapping the Manhattan-radius-2 neighborhood `[pos-2..pos+2]`
    /// (at most a 2×2×2 = 8-nibble subchunk box).
    #[inline(always)]
    pub(crate) fn radius2_listener_bits_interior(&self, meta_version: u64, pos: Pos) -> u8 {
        if self.chunk_meta_version != meta_version || self.chunk_listener_bits.is_empty() {
            return 0x0F;
        }
        let rx = (pos.x - self.bounds.min.x) as usize;
        let ry = (pos.y - self.bounds.min.y) as usize;
        let rz = (pos.z - self.bounds.min.z) as usize;
        if rx < 2 || ry < 2 || rz < 2 {
            return 0x0F;
        }
        let cx0 = (rx - 2) >> 2;
        let cx1 = (rx + 2) >> 2;
        let cy0 = (ry - 2) >> 2;
        let cy1 = (ry + 2) >> 2;
        let cz0 = (rz - 2) >> 2;
        let cz1 = (rz + 2) >> 2;
        let pcx = self.power_chunk_x;
        let pc_layer = self.power_chunk_layer;
        if cx1 >= pcx || (cy1 + 1) * pc_layer > self.power_chunks.len() || (cz1 + 1) * pcx > pc_layer
        {
            return 0x0F;
        }
        let bits = &self.chunk_listener_bits;
        #[inline(always)]
        fn nib(bits: &[u8], idx: usize) -> u8 {
            (bits[idx >> 1] >> ((idx & 1) << 2)) & 0x0F
        }
        let mut acc = 0u8;
        let mut cy = cy0;
        loop {
            let yoff = cy * pc_layer;
            let mut cz = cz0;
            loop {
                let yzoff = yoff + cz * pcx;
                acc |= nib(bits, yzoff + cx0);
                if cx1 != cx0 {
                    acc |= nib(bits, yzoff + cx1);
                }
                if cz == cz1 {
                    break;
                }
                cz = cz1;
            }
            if cy == cy1 {
                break;
            }
            cy = cy1;
        }
        acc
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
        let cy0 = (ry - 2) >> 2;
        let cz0 = (rz - 2) >> 2;
        let pcx = self.power_chunk_x;
        let pc_layer = self.power_chunk_layer;
        let pc = &self.power_chunks;
        // For interior cells (`rx, rz >= 2`), `(r + 2) >> 2 == ((r - 2) >> 2) + 1` always.
        let b0 = cy0 * pc_layer + cz0 * pcx + cx0;
        let mut acc = pc[b0] | pc[b0 + 1] | pc[b0 + pcx] | pc[b0 + pcx + 1];
        let b1 = b0 + pc_layer;
        acc |= pc[b1] | pc[b1 + 1] | pc[b1 + pcx] | pc[b1 + pcx + 1];
        if max_dy == 3 {
            let cy1 = (ry + 3) >> 2;
            if cy1 == cy0 + 2 {
                let b2 = b1 + pc_layer;
                acc |= pc[b2] | pc[b2 + 1] | pc[b2 + pcx] | pc[b2 + pcx + 1];
            }
        }
        acc == 0
    }

    /// Return `true` when every 4×4×4 subchunk overlapping
    /// `[pos.x-2..=pos.x+2, pos.y-2..=pos.y+2, pos.z-2..=pos.z+2]`
    /// contains zero **non-wire** power-emitting blocks (`INFO_POWERED`).
    #[inline(always)]
    pub(crate) fn no_non_wire_power_near_interior(&self, rules_ptr: usize, pos: Pos) -> bool {
        if self.power_rules_ptr != rules_ptr || self.power_chunks.is_empty() {
            return false;
        }
        let rx = (pos.x - self.bounds.min.x) as usize;
        let ry = (pos.y - self.bounds.min.y) as usize;
        let rz = (pos.z - self.bounds.min.z) as usize;
        let cx0 = (rx - 2) >> 2;
        let cy0 = (ry - 2) >> 2;
        let cz0 = (rz - 2) >> 2;
        let pcx = self.power_chunk_x;
        let pc_layer = self.power_chunk_layer;
        let pc = &self.power_chunks;
        let b0 = cy0 * pc_layer + cz0 * pcx + cx0;
        let b1 = b0 + pc_layer;
        let acc = pc[b0]
            | pc[b0 + 1]
            | pc[b0 + pcx]
            | pc[b0 + pcx + 1]
            | pc[b1]
            | pc[b1 + 1]
            | pc[b1 + pcx]
            | pc[b1 + pcx + 1];
        (acc & 0x00FF) == 0
    }

    /// Return `(has_non_wire_power, has_lit_wire)` across the 2-block interior
    /// neighborhood of `pos` in a single unrolled 8-load pass.
    #[inline(always)]
    pub(crate) fn power_presence_near_interior(&self, rules_ptr: usize, pos: Pos) -> (bool, bool) {
        if self.power_rules_ptr != rules_ptr || self.power_chunks.is_empty() {
            return (true, true);
        }
        let rx = (pos.x - self.bounds.min.x) as usize;
        let ry = (pos.y - self.bounds.min.y) as usize;
        let rz = (pos.z - self.bounds.min.z) as usize;
        let cx0 = (rx - 2) >> 2;
        let cy0 = (ry - 2) >> 2;
        let cz0 = (rz - 2) >> 2;
        let pcx = self.power_chunk_x;
        let pc_layer = self.power_chunk_layer;
        let pc = &self.power_chunks;
        let b0 = cy0 * pc_layer + cz0 * pcx + cx0;
        let b1 = b0 + pc_layer;
        let acc = pc[b0]
            | pc[b0 + 1]
            | pc[b0 + pcx]
            | pc[b0 + pcx + 1]
            | pc[b1]
            | pc[b1 + 1]
            | pc[b1 + pcx]
            | pc[b1 + pcx + 1];
        ((acc & 0x00FF) != 0, (acc & 0xFF00) != 0)
    }

    /// Cache a resolved `TRIGGER_EXTEND` push plan stamped with `non_wire_gen`
    /// (wire power changes never alter piston movability or push plans).
    #[inline]
    pub(crate) fn cache_push_plan(
        &mut self,
        pos: Pos,
        facing: Dir,
        plan: crate::piston::SmallPushPlan,
    ) {
        let gen = self.non_wire_gen;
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

    /// Take a cached `TRIGGER_EXTEND` push plan if `non_wire_gen` is unchanged.
    #[inline]
    pub(crate) fn take_cached_push_plan(
        &mut self,
        pos: Pos,
        facing: Dir,
    ) -> Option<crate::piston::SmallPushPlan> {
        let gen = self.non_wire_gen;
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
        if self.moves_indexed_len == cur_len
            && self.moves_index.get(&pos).copied() == Some(idx as u32) {
                if self.moves_has_dup_pos {
                    self.moves_indexed_len = usize::MAX;
                    self.moves_has_dup_pos = false;
                } else {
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
            let target_cap = len.max(256);
            if self.moves_index.capacity() < target_cap {
                self.moves_index.reserve(target_cap);
            }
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
        if !self.dirty_pages.is_empty() {
            self.write_hooks |= HOOK_DIRTY;
        }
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

    /// Apply a sparse `(flat_idx, StateId)` delta directly to world storage,
    /// maintaining `non_air_pages` and opt-in `dirty_pages` in a tight loop and
    /// lazily invalidating `power_chunks` / `cell_active` (rebuilt automatically
    /// on the next dynamic `ensure_power_chunks` call) instead of paying per-cell
    /// 3D division and subchunk updates on every transition hit.
    #[cfg(feature = "live-wire-plans")]
    pub(crate) fn apply_state_delta(&mut self, delta: &[(u32, StateId)]) {
        if delta.is_empty() {
            return;
        }
        if !self.power_chunks.is_empty() {
            self.power_chunks.clear();
            self.chunk_listener_bits.clear();
            self.cell_active.clear();
        }
        let has_dirty = !self.dirty_pages.is_empty();
        let states = &mut self.states;
        let non_air = &mut self.non_air_pages;
        let non_air_len = non_air.len();
        if has_dirty {
            let dirty = &mut self.dirty_pages;
            let dirty_len = dirty.len();
            for &(raw_idx, state) in delta {
                let idx = raw_idx as usize;
                states[idx] = state;
                if state != StateId::AIR {
                    let w = idx >> 12;
                    if w < non_air_len {
                        non_air[w] |= 1u64 << ((idx >> 6) & 63);
                    }
                }
                let dw = idx >> 14;
                if dw < dirty_len {
                    dirty[dw] |= 1u64 << ((idx >> 8) & 63);
                }
            }
        } else {
            for &(raw_idx, state) in delta {
                let idx = raw_idx as usize;
                states[idx] = state;
                if state != StateId::AIR {
                    let w = idx >> 12;
                    if w < non_air_len {
                        non_air[w] |= 1u64 << ((idx >> 6) & 63);
                    }
                }
            }
        }
        self.bump_gen();
        self.bump_cell_active_gen();
        self.move_pos_invalidate();
        self.push_plan_cache.clear();
        self.live.clear();
        self.wire_nets.clear();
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
        self.write_hooks &= !HOOK_ENTITY_WATCH;
        self.entity_block_gen = self.entity_block_gen.wrapping_add(1);
    }

    pub(crate) fn begin_entity_watch(&mut self) {
        let words = (self.states.len() + 63) >> 6;
        if self.entity_watch.len() != words {
            self.entity_watch.resize(words, 0);
        }
        self.entity_watch.fill(0);
        self.entity_watch_active = true;
        self.write_hooks |= HOOK_ENTITY_WATCH;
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

    #[cold]
    #[inline(never)]
    fn wrap_state_gen_cold(&mut self) {
        self.wire_settled.fill(0);
    }

    #[cold]
    #[inline(never)]
    fn wrap_bool_power_gen_cold(&mut self) {
        self.bool_power_gen = 1;
        self.memo.clear_piston();
        self.piston_noop.fill(0);
    }

    #[cold]
    #[inline(never)]
    fn wrap_non_wire_gen_cold(&mut self) {
        self.non_wire_gen = 1;
        self.memo.clear_block_signal();
    }

    #[inline(always)]
    pub(crate) fn bump_state_gen(&mut self) {
        self.state_gen = self.state_gen.wrapping_add(1);
        if (self.state_gen & WIRE_SETTLED_GEN_MASK) == 0 {
            self.wrap_state_gen_cold();
        }
    }

    #[inline(always)]
    pub(crate) fn bump_bool_power_gen(&mut self) {
        self.bool_power_gen = self.bool_power_gen.wrapping_add(1);
        if (self.bool_power_gen & GEN_MASK) == 0 {
            self.wrap_bool_power_gen_cold();
        }
    }

    #[inline(always)]
    pub(crate) fn bump_state_and_bool_gen(&mut self) {
        self.bump_state_gen();
        self.bump_bool_power_gen();
    }

    #[inline(always)]
    fn bump_non_wire_gen(&mut self) {
        self.non_wire_gen = self.non_wire_gen.wrapping_add(1);
        if (self.non_wire_gen & NON_WIRE_GEN_MASK) == 0 {
            self.wrap_non_wire_gen_cold();
        }
    }

    #[inline(always)]
    pub(crate) fn non_wire_gen(&self) -> u64 {
        self.non_wire_gen
    }

    /// Invalidate all signal memos (e.g. after comparator output mutation or
    /// bulk raw state edits).
    #[inline(always)]
    pub(crate) fn bump_gen(&mut self) {
        self.bump_state_gen();
        self.bump_non_wire_gen();
        self.bump_bool_power_gen();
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

    /// A compiled comparator reading the container at `pos` must look again.
    #[inline(always)]
    pub(crate) fn record_hybrid_inventory(&mut self, pos: Pos) {
        if self.hybrid_tracking && self.hybrid_dirty_invs.last() != Some(&pos) {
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
        self.write_hooks |= HOOK_HYBRID;
        self.hybrid_blocking = !self.compiled_owned.is_empty();
        self.hybrid_changed_blocks.clear();
        self.hybrid_dirty_invs.clear();
        self.hybrid_dirty_comps.clear();
        self.hybrid_blocked_updates.clear();
    }

    /// What the pass under way has changed so far: blocks and comparator outputs.
    #[cfg(feature = "live-wire-plans")]
    #[inline]
    pub(crate) fn hybrid_changes(&self) -> (&[(Pos, StateId, StateId)], &[Pos]) {
        (&self.hybrid_changed_blocks, &self.hybrid_dirty_comps)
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
        self.write_hooks &= !HOOK_HYBRID;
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
            self.reset_memo_rules(rules_ptr);
        }
    }

    #[cold]
    #[inline(never)]
    fn reset_memo_rules(&self, rules_ptr: usize) {
        self.memo.clear_block_signal();
        self.memo.clear_piston();
        self.memo.clear_analog();
        self.memo.rules_ptr.store(rules_ptr, Ordering::Relaxed);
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

    /// Check if `world_idx` already failed falling-edge compression at the
    /// current `non_wire_gen` (meaning an observer, comparator, or live external
    /// source is attached to this wire component and hasn't changed).
    #[inline(always)]
    pub(crate) fn memo_wire_compress_failed(&self, rules_ptr: usize, world_idx: usize) -> bool {
        if world_idx >= IDX26_LIMIT {
            return false;
        }
        self.ensure_memo_rules(rules_ptr);
        let slot = (world_idx.wrapping_mul(0x9E37_79B9) >> 23) & 511;
        let expected = ((self.non_wire_gen & NON_WIRE_GEN_MASK) << 26) | (world_idx as u64);
        self.memo.wire_compress_fail[slot].load(Ordering::Relaxed) == expected
    }

    /// Record that `world_idx`'s wire component failed falling-edge compression
    /// at the current `non_wire_gen`.
    #[inline(always)]
    pub(crate) fn memo_wire_compress_mark_failed(&self, rules_ptr: usize, world_idx: usize) {
        if world_idx >= IDX26_LIMIT {
            return;
        }
        self.ensure_memo_rules(rules_ptr);
        let slot = (world_idx.wrapping_mul(0x9E37_79B9) >> 23) & 511;
        let expected = ((self.non_wire_gen & NON_WIRE_GEN_MASK) << 26) | (world_idx as u64);
        self.memo.wire_compress_fail[slot].store(expected, Ordering::Relaxed);
    }

    /// Read `(block_signal, incoming_wire_mask_12bit, has_wire_shape_watcher)`
    /// packed in one L1 slot, keyed by `(non_wire_gen, world_idx)`.
    #[inline(always)]
    pub(crate) fn memo_wire_plan_get(
        &self,
        rules_ptr: usize,
        world_idx: usize,
    ) -> Option<(u8, u16, bool)> {
        if world_idx >= IDX26_LIMIT {
            return None;
        }
        self.ensure_memo_rules(rules_ptr);
        let slot = (world_idx.wrapping_mul(0x9E37_79B9) >> 20) & MEMO_MASK;
        let expected = ((self.non_wire_gen & NON_WIRE_GEN_MASK) << 26) | (world_idx as u64);
        let raw = self.memo.block_signal[slot].load(Ordering::Relaxed);
        if (raw & TAG47_MASK) == expected {
            Some((
                ((raw >> 48) & 15) as u8,
                (raw >> 52) as u16,
                ((raw >> 47) & 1) != 0,
            ))
        } else {
            None
        }
    }

    /// Store `(block_signal, incoming_wire_mask_12bit, has_wire_shape_watcher)`
    /// packed in one L1 slot, keyed by `(non_wire_gen, world_idx)`.
    #[inline(always)]
    pub(crate) fn memo_wire_plan_put(
        &self,
        rules_ptr: usize,
        world_idx: usize,
        blk: u8,
        wire_mask: u16,
        has_shape_watcher: bool,
    ) {
        if world_idx >= IDX26_LIMIT {
            return;
        }
        self.ensure_memo_rules(rules_ptr);
        let slot = (world_idx.wrapping_mul(0x9E37_79B9) >> 20) & MEMO_MASK;
        let packed = (u64::from(wire_mask & 0x0FFF) << 52)
            | (u64::from(blk & 15) << 48)
            | (u64::from(has_shape_watcher) << 47)
            | ((self.non_wire_gen & NON_WIRE_GEN_MASK) << 26)
            | (world_idx as u64);
        self.memo.block_signal[slot].store(packed, Ordering::Relaxed);
    }

    #[inline(always)]
    pub(crate) fn memo_block_signal_get(&self, rules_ptr: usize, world_idx: usize) -> Option<u8> {
        self.memo_wire_plan_get(rules_ptr, world_idx).map(|(blk, _, _)| blk)
    }

    /// Check whether `world_idx` was already proven to be a vanilla piston no-op
    /// (`powered == extended`, comparator-free) at the current `bool_power_gen`.
    #[inline(always)]
    pub(crate) fn is_piston_noop(&self, world_idx: usize) -> bool {
        if world_idx >= (1usize << 28) {
            return false;
        }
        let slot = (world_idx.wrapping_mul(0x9E37_79B9) >> 23) & PISTON_NOOP_MASK;
        let expected = ((self.bool_power_gen & GEN_MASK) << 28) | (world_idx as u64);
        self.piston_noop[slot] == expected
    }

    /// Record that `world_idx` is a vanilla piston no-op at the current `bool_power_gen`.
    #[inline(always)]
    pub(crate) fn mark_piston_noop(&mut self, world_idx: usize) {
        if world_idx >= (1usize << 28) {
            return;
        }
        let slot = (world_idx.wrapping_mul(0x9E37_79B9) >> 23) & PISTON_NOOP_MASK;
        self.piston_noop[slot] = ((self.bool_power_gen & GEN_MASK) << 28) | (world_idx as u64);
    }

    /// Check whether `memo.piston_powered` currently holds a comparator-free
    /// entry for `(world_idx, facing)` at `bool_power_gen`.
    #[inline(always)]
    pub(crate) fn has_memo_piston(&self, world_idx: usize, facing: Dir) -> bool {
        if world_idx >= (1usize << 29) {
            return false;
        }
        let key = ((world_idx as u64) << 3) | (facing as u64);
        let slot =
            ((world_idx.wrapping_mul(0x9E37_79B9) >> 20) ^ ((facing as usize) * 37)) & MEMO_MASK;
        let expected = ((self.bool_power_gen & GEN_MASK) << 32) | key;
        (self.memo.piston_powered[slot].load(Ordering::Relaxed) & 0x0FFF_FFFF_FFFF_FFFF)
            == expected
    }

    #[inline(always)]
    pub(crate) fn memo_piston_get(&self, rules_ptr: usize, world_idx: usize, facing: Dir) -> Option<bool> {
        if world_idx >= (1usize << 29) {
            return None;
        }
        self.ensure_memo_rules(rules_ptr);
        let key = ((world_idx as u64) << 3) | (facing as u64);
        let slot = ((world_idx.wrapping_mul(0x9E37_79B9) >> 20) ^ ((facing as usize) * 37)) & MEMO_MASK;
        let expected = ((self.bool_power_gen & GEN_MASK) << 32) | key;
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
        let slot = ((world_idx.wrapping_mul(0x9E37_79B9) >> 20) ^ ((facing as usize) * 37)) & MEMO_MASK;
        let packed = (u64::from(powered) << 60) | ((self.bool_power_gen & GEN_MASK) << 32) | key;
        self.memo.piston_powered[slot].store(packed, Ordering::Relaxed);
    }

    #[inline(always)]
    pub(crate) fn memo_neighbor_signal_get(&self, rules_ptr: usize, world_idx: usize) -> Option<bool> {
        if world_idx >= (1usize << 29) {
            return None;
        }
        self.ensure_memo_rules(rules_ptr);
        let key = ((world_idx as u64) << 3) | 6u64;
        let slot = ((world_idx.wrapping_mul(0x9E37_79B9) >> 20) ^ (6 * 37)) & MEMO_MASK;
        let expected = ((self.bool_power_gen & GEN_MASK) << 32) | key;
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
        let slot = ((world_idx.wrapping_mul(0x9E37_79B9) >> 20) ^ (6 * 37)) & MEMO_MASK;
        let packed = (u64::from(powered) << 60) | ((self.bool_power_gen & GEN_MASK) << 32) | key;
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
        let new_pages = (states.len() + 63) >> 6;
        let new_page_words = (new_pages + 63) >> 6;
        let mut new_non_air = vec![0u64; new_page_words];
        if old_sx == new_sx && old_sz == z as usize && dx_off == 0 && dz_off == 0 {
            let dst = dy_off * new_layer;
            states[dst..dst + self.states.len()].copy_from_slice(&self.states);
            for (wi, &word) in self.non_air_pages.iter().enumerate() {
                let mut w = word;
                while w != 0 {
                    let tz = w.trailing_zeros() as usize;
                    w &= w - 1;
                    let start = ((wi << 6) + tz) << 6;
                    if start >= self.states.len() {
                        break;
                    }
                    let end = (start + 64).min(self.states.len());
                    let p0 = (dst + start) >> 6;
                    let p1 = (dst + end - 1) >> 6;
                    new_non_air[p0 >> 6] |= 1u64 << (p0 & 63);
                    new_non_air[p1 >> 6] |= 1u64 << (p1 & 63);
                }
            }
        } else {
            for oy in 0..old_sy {
                let src_y = oy * old_layer;
                let dst_y = (dy_off + oy) * new_layer;
                for oz in 0..old_sz {
                    let src = src_y + oz * old_sx;
                    let dst = dst_y + (dz_off + oz) * new_sx + dx_off;
                    let row = &self.states[src..src + old_sx];
                    states[dst..dst + old_sx].copy_from_slice(row);
                    if row.iter().any(|&s| s != StateId::AIR) {
                        let p0 = dst >> 6;
                        let p1 = (dst + old_sx - 1) >> 6;
                        for p in p0..=p1 {
                            new_non_air[p >> 6] |= 1u64 << (p & 63);
                        }
                    }
                }
            }
        }
        self.size = [x, y, z];
        self.layer_stride = new_layer;
        self.bounds = grown;
        self.bounds_gen = self.bounds_gen.wrapping_add(1);
        self.states = states;
        self.non_air_pages = new_non_air;
        if self.power_rules_ptr != 0 {
            self.rebuild_power_chunks();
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
        self.write_hooks &= !HOOK_ENTITY_WATCH;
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
    #[inline(always)]
    fn run_write_hooks(&mut self, index: usize, pos: Pos, previous: StateId, state: StateId) {
        if self.hybrid_tracking {
            self.hybrid_changed_blocks.push((pos, previous, state));
        }
        self.mark_dirty_index(index);
        self.touch_entity_watch(index);
        if self.write_hooks & HOOK_CELL_WATCH != 0 {
            self.note_watched_cell(pos, previous, state);
        }
    }

    #[cold]
    #[inline(never)]
    fn note_watched_cell(&mut self, pos: Pos, previous: StateId, state: StateId) {
        if let Some(watch) = &mut self.cell_watch {
            watch.note(pos, previous, state);
        }
    }

    /// See [`crate::Simulation::watch_cells`].
    pub(crate) fn watch_cells(&mut self, watched: [(&[Pos], u16); 4], class: Vec<u16>) {
        let cells = self.states.len();
        let mut watch = CellWatch {
            bounds: self.bounds,
            bits: vec![0; (4 * cells).div_ceil(64)],
            masks: watched.map(|(_, mask)| mask),
            class,
            hits: Vec::new(),
        };
        for (group, (cells, _)) in watched.into_iter().enumerate() {
            for &pos in cells {
                if let Some(slot) = watch.slot(pos) {
                    watch.bits[slot >> 6] |= 1 << ((slot & 63) + group);
                }
            }
        }
        self.cell_watch = Some(Box::new(watch));
        self.write_hooks |= HOOK_CELL_WATCH;
    }

    /// See [`crate::Simulation::unwatch_cells`].
    pub(crate) fn unwatch_cells(&mut self) -> Vec<Pos> {
        self.write_hooks &= !HOOK_CELL_WATCH;
        self.cell_watch.take().map_or_else(Vec::new, |watch| watch.hits)
    }

    /// See [`crate::Simulation::watched_cells_changed`].
    pub(crate) fn watched_cells_changed(&self) -> bool {
        self.cell_watch.as_ref().is_some_and(|watch| !watch.hits.is_empty())
    }

    /// Set the state at `pos`, returning the previous one.
    ///
    /// Writing a non-air block outside the region enlarges it up to
    /// [`World::set_growth_limit`]; writing air outside is a no-op.
    pub fn set(&mut self, pos: Pos, state: StateId) -> Option<StateId> {
        if !self.bounds.contains(pos)
            && (state == StateId::AIR || !self.grow_to_include(pos)) {
                return None;
            }
        let index = self.index(pos)?;
        let previous = self.states[index];
        self.states[index] = state;
        if previous != state {
            if previous == StateId::AIR && state != StateId::AIR {
                self.mark_non_air_index(index);
            }
            let pc = self.update_power_chunk(index, pos, previous, state);
            if self.write_hooks != 0 {
                self.run_write_hooks(index, pos, previous, state);
            }
            self.bump_state_gen();
            self.bump_non_wire_gen();
            if (pc & 2) != 0 {
                self.bump_bool_power_gen();
            }
            #[cfg(feature = "live-wire-plans")]
            {
                self.live.changed(index, previous, state);
                self.wire_nets.changed(index, previous, state);
            }
        }
        Some(previous)
    }

    /// Write `state` at a known in-bounds flat `index` only if it differs from
    /// the current state, returning `Some(previous)` when changed. Avoids
    /// recomputing `y * layer + z * row + x` when the caller already resolved `index`.
    #[inline]
    pub(crate) fn swap_at_known(
        &mut self,
        index: usize,
        pos: Pos,
        state: StateId,
    ) -> Option<StateId> {
        let previous = self.states[index];
        if previous == state {
            return None;
        }
        self.states[index] = state;
        if previous == StateId::AIR && state != StateId::AIR {
            self.mark_non_air_index(index);
        }
        let pc = self.update_power_chunk(index, pos, previous, state);
        if self.write_hooks != 0 {
            self.run_write_hooks(index, pos, previous, state);
        }
        self.bump_state_gen();
        self.bump_non_wire_gen();
        if (pc & 2) != 0 {
            self.bump_bool_power_gen();
        }
        #[cfg(feature = "live-wire-plans")]
        {
            self.live.changed(index, previous, state);
            self.wire_nets.changed(index, previous, state);
        }
        Some(previous)
    }

    /// Write `state` at `pos` only if it differs from the current state,
    /// returning `Some((previous, flat_index, is_interior_1))` where
    /// `is_interior_1` is true when `pos` and all 6 immediate neighbours lie
    /// strictly inside `self.bounds` (avoiding a second `interior_neighbors_base`).
    #[inline]
    pub(crate) fn swap_with_index(&mut self, pos: Pos, state: StateId) -> Option<(StateId, usize, bool)> {
        let x = pos.x.wrapping_sub(self.bounds.min.x) as u32;
        let y = pos.y.wrapping_sub(self.bounds.min.y) as u32;
        let z = pos.z.wrapping_sub(self.bounds.min.z) as u32;
        if x < self.size[0] && y < self.size[1] && z < self.size[2] {
            let index = y as usize * self.layer_stride
                + z as usize * self.size[0] as usize
                + x as usize;
            let previous = self.states[index];
            if previous == state {
                return None;
            }
            self.states[index] = state;
            if state != StateId::AIR {
                self.mark_non_air_index(index);
            }
            let pc = self.update_power_chunk(index, pos, previous, state);
            if self.write_hooks != 0 {
                self.run_write_hooks(index, pos, previous, state);
            }
            self.bump_state_gen();
            self.bump_non_wire_gen();
            if (pc & 2) != 0 {
                self.bump_bool_power_gen();
            }
            #[cfg(feature = "live-wire-plans")]
            {
                self.live.changed(index, previous, state);
                self.wire_nets.changed(index, previous, state);
            }
            let interior = x.wrapping_sub(1) < self.size[0].saturating_sub(2)
                && y.wrapping_sub(1) < self.size[1].saturating_sub(2)
                && z.wrapping_sub(1) < self.size[2].saturating_sub(2);
            return Some((previous, index, interior));
        }
        if state == StateId::AIR || !self.grow_to_include(pos) {
            return None;
        }
        let x = pos.x.wrapping_sub(self.bounds.min.x) as u32;
        let y = pos.y.wrapping_sub(self.bounds.min.y) as u32;
        let z = pos.z.wrapping_sub(self.bounds.min.z) as u32;
        if x >= self.size[0] || y >= self.size[1] || z >= self.size[2] {
            return None;
        }
        let index =
            y as usize * self.layer_stride + z as usize * self.size[0] as usize + x as usize;
        let previous = self.states[index];
        if previous == state {
            return None;
        }
        self.states[index] = state;
        if previous == StateId::AIR && state != StateId::AIR {
            self.mark_non_air_index(index);
        }
        let pc = self.update_power_chunk(index, pos, previous, state);
        if self.write_hooks != 0 {
            self.run_write_hooks(index, pos, previous, state);
        }
        self.bump_state_gen();
        self.bump_non_wire_gen();
        if (pc & 2) != 0 {
            self.bump_bool_power_gen();
        }
        #[cfg(feature = "live-wire-plans")]
        {
            self.live.changed(index, previous, state);
            self.wire_nets.changed(index, previous, state);
        }
        let interior = x.wrapping_sub(1) < self.size[0].saturating_sub(2)
            && y.wrapping_sub(1) < self.size[1].saturating_sub(2)
            && z.wrapping_sub(1) < self.size[2].saturating_sub(2);
        Some((previous, index, interior))
    }

    /// Write `state` at `pos` only if it differs from the current state,
    /// returning `Some(previous)` when a change occurred and `None` otherwise.
    ///
    /// Computes the flat index once on the common interior path.
    #[inline]
    pub(crate) fn swap(&mut self, pos: Pos, state: StateId) -> Option<StateId> {
        self.swap_with_index(pos, state).map(|(prev, _, _)| prev)
    }

    /// Write a wire power-only change at a known flat `index` when the caller
    /// already knows whether the power level crosses `0 <-> >0`.
    /// When `!power_crossed` (e.g. `15 -> 14 -> ... -> 1`), skips `update_power_chunk`
    /// completely because both states are lit wires with identical subchunk metadata.
    #[inline(always)]
    pub(crate) fn swap_wire_power_at_known(
        &mut self,
        index: usize,
        pos: Pos,
        state: StateId,
        power_crossed: bool,
    ) -> Option<StateId> {
        let previous = self.states[index];
        if previous == state {
            return None;
        }
        self.states[index] = state;
        if power_crossed {
            self.update_power_chunk(index, pos, previous, state);
            if self.write_hooks != 0 {
                self.run_write_hooks(index, pos, previous, state);
            }
            self.bump_state_and_bool_gen();
        } else {
            if self.write_hooks != 0 {
                self.run_write_hooks(index, pos, previous, state);
            }
            self.bump_state_gen();
        }
        #[cfg(feature = "live-wire-plans")]
        {
            self.live.changed(index, previous, state);
            self.wire_nets.changed(index, previous, state);
        }
        Some(previous)
    }

    /// Write a wire power-only change at a known flat `index` (same wire block
    /// and connection shape). Bumps `state_gen` always, bumps `bool_power_gen`
    /// only when crossing `0 <-> >0`, and preserves `non_wire_gen`.
    #[inline(always)]
    pub(crate) fn swap_wire_power_at(
        &mut self,
        index: usize,
        pos: Pos,
        state: StateId,
    ) -> Option<StateId> {
        let previous = self.states[index];
        if previous == state {
            return None;
        }
        self.states[index] = state;
        let power_crossed = (self.update_power_chunk(index, pos, previous, state) & 1) != 0;
        if self.write_hooks != 0 {
            self.run_write_hooks(index, pos, previous, state);
        }
        if power_crossed {
            self.bump_state_and_bool_gen();
        } else {
            self.bump_state_gen();
        }
        #[cfg(feature = "live-wire-plans")]
        {
            self.live.changed(index, previous, state);
            self.wire_nets.changed(index, previous, state);
        }
        Some(previous)
    }

    /// Write a wire power-only change (same wire block and connection shape).
    /// Bumps `state_gen` (and `bool_power_gen` on `0 <-> >0` transitions) while
    /// preserving `non_wire_gen` (because `block_signal` ignores all wire power).
    #[inline]
    pub(crate) fn swap_wire_power(&mut self, pos: Pos, state: StateId) -> Option<StateId> {
        let index = self.index(pos)?;
        self.swap_wire_power_at(index, pos, state)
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

    #[cfg(feature = "live-wire-plans")]
    #[inline(always)]
    pub(crate) fn live_wire_plans_active(&self) -> bool {
        self.live.is_active(self.states.len())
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
    pub(crate) fn raw_states_and_dirty_mut(
        &mut self,
    ) -> (&mut [StateId], &mut [u64], &mut [u64], &mut Vec<Pos>) {
        self.bump_gen();
        self.entity_block_gen = self.entity_block_gen.wrapping_add(1);
        self.power_chunks.clear();
        self.chunk_listener_bits.clear();
        self.cell_active.clear();
        self.power_rules_ptr = 0;
        self.chunk_meta_version = 0;
        (
            &mut self.states,
            &mut self.dirty_pages,
            &mut self.non_air_pages,
            &mut self.dirty_comparators,
        )
    }

    /// Mutable access to raw states, dirty page bitmap, and 4×4×4 power-chunk
    /// counts for wire power-only updates. Caller must call `bump_state_gen()`
    /// (or `bump_state_and_bool_gen()`) if any cell actually changes.
    #[inline]
    pub(crate) fn raw_states_and_dirty_wire_mut(
        &mut self,
    ) -> (&mut [StateId], &mut [u64], &mut [u16], Pos, usize, usize) {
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
    /// Read the comparator analog signal of a unique item frame in `pos` whose
    /// `Facing` equals `facing` (`ComparatorBlock.getItemFrame`).
    #[inline]
    pub(crate) fn item_frame_signal(&self, pos: Pos, facing: Dir) -> Option<u8> {
        if self.item_frames.is_empty() {
            return None;
        }
        let mut found: Option<u8> = None;
        for &(fpos, fdir, signal) in &self.item_frames {
            if fpos == pos && fdir == facing {
                if found.is_some() {
                    // `ComparatorBlock.getItemFrame`: returns null when multiple match.
                    return None;
                }
                found = Some(signal);
            }
        }
        found
    }

    #[cfg(feature = "live-wire-plans")]
    #[allow(dead_code)]
    pub(crate) fn matches_frame(&self, other: &Self) -> bool {
        self.bounds == other.bounds
            && self.growth_limit == other.growth_limit
            && self.jukebox_ticks == other.jukebox_ticks
            && self.creaking_hearts == other.creaking_hearts
            && self.item_frames == other.item_frames
            && self.working == other.working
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
