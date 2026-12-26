//! Core Fabric server region simulation backend wrapping `mc-tick`
//! (`live-wire-plans` hybrid compiled engine) + `mc-tick-jit` (Cranelift
//! `NativeTickGraph` native machine-code JIT).
//!
//! Performance features:
//! - 256-cell `World` dirty-page bitset (sub-10µs delta drain on 13M–25M cell worlds)
//! - Dirty-comparator list (O(changed) instead of iterating 90k+ comparators)
//! - Active-mover inventory tracking (skips 39k+ static ROM barrels)
//! - Rust-side visual block-class filter (`nodust`, `display`, `map`) with guaranteed
//!   outer-face emission and lossless deferred catch-up on `/nucleation sync` or `unbind`
//! - Single-call zero-copy `DirectByteBuffer` binary framing over JNI

use std::collections::{HashMap, HashSet};
use std::time::Instant;

use crate::history::{HistoryInput, TickHistory};
use mc_tick::inventory::{Inventory, ItemStack};
use mc_tick::pos::PosBuildHasher;
use mc_tick::structure::{
    SpawnedArrow, SpawnedBody, SpawnedEntity, SpawnedFurnaceMinecart, SpawnedItem, SpawnedMinecart,
    SpawnedWindCharge,
};
use mc_tick::{Bounds, Pos, Simulation, StateId, StopReason, TickPriority};
use mc_tick_jit::{
    HybridStepOutcome, HybridTickGraph, NativeTickGraph, SyncStateCache, TickGraph,
    NATIVE_JIT_NODE_THRESHOLD,
};

use crate::heatmap::ActivityTracker;

/// Padding margin around the bound region inside `mc-tick` so the 1-block outer
/// halo and edge neighbor reads stay strictly interior without panics.
const MARGIN: i32 = 4;
/// Default maximum hot gates compiled into native Cranelift machine code.
const DEFAULT_MAX_JIT_NODES: usize = 4096;

/// Size in bytes of the fixed `DirectByteBuffer` response header (12 × `i64`).
pub const BUFFER_HEADER_BYTES: usize = 12 * 8;

/// Visual filter bitflags (simulation remains 100% vanilla tick-exact!).
pub const VISUAL_SKIP_WIRE: u32 = 1 << 0;
pub const VISUAL_SKIP_DIODES: u32 = 1 << 1;
pub const VISUAL_SKIP_TORCHES: u32 = 1 << 2;
pub const VISUAL_SKIP_INTERNAL: u32 = 1 << 3;
pub const VISUAL_MAP_ONLY: u32 = 1 << 4;

/// Internal marker bit for interactive blocks (levers/buttons) that should
/// always flush visually even in `VISUAL_MAP_ONLY` mode.
const CLASS_INTERACTIVE: u8 = 1 << 7;

/// Which execution tier handled the most recent step/warp.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum ExecutionTier {
    /// Full dynamic vanilla-exact simulation (pistons, entities, fluids, crafters, etc.).
    Dynamic = 0,
    /// `mc-tick` live hybrid `CompiledTickEngine` (compiles static redstone, bails on pistons/entities).
    LiveCompiled = 1,
    /// `mc-tick-jit` Cranelift native x86_64/ARM64 `NativeTickGraph`.
    CraneliftJit = 2,
    /// Silent delta-based exact `TransitionCache` replay graph for repeating
    /// piston / dynamic contraptions (verified by exact canonical state equality).
    TransitionGraph = 3,
}

/// Summary statistics returned from `step` / `warp`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct StepStats {
    pub ticks_run: u64,
    pub stop_reason: u8,
    pub tier: u8,
    pub compiled_compiles: u64,
    pub jit_code_bytes: u64,
    pub elapsed_ns: u64,
    pub total_ticks: u64,
}

/// Authored container snapshot supplied when binding a region from `ServerLevel`.
#[derive(Debug, Clone)]
pub struct ContainerSnapshot {
    pub pos: Pos,
    pub block_name: String,
    pub stacks: Vec<ItemStack>,
    pub blocked_slots: u16,
}

/// Pending scheduled block tick imported from `ServerLevel.getBlockTicks()`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScheduledTickSnapshot {
    pub pos: Pos,
    pub delay: u64,
    pub priority: i32,
}

/// Initial region snapshot copied from a Minecraft `ServerLevel`.
#[derive(Debug, Clone)]
pub struct RegionSnapshot {
    pub origin: Pos,
    pub size: (i32, i32, i32),
    pub data_version: i32,
    pub palette: Vec<String>,
    /// Non-air blocks in local coordinates: `(0..size)` for interior blocks and
    /// optionally `(-1..=size)` for the 1-block boundary halo.
    pub blocks: Vec<(Pos, usize)>,
    pub block_entities: Vec<Pos>,
    pub comparator_outputs: Vec<(Pos, u8)>,
    pub containers: Vec<ContainerSnapshot>,
    pub pending_ticks: Vec<ScheduledTickSnapshot>,
    pub entities: Vec<SpawnedEntity>,
}

/// Decode an item specification string (`"minecraft:redstone"` or
/// `"minecraft:white_shulker_box|0:64:minecraft:redstone,..."`) into `(id, contents)`.
pub fn decode_item_spec(spec: &str) -> (String, Option<Vec<ItemStack>>) {
    let Some((base, rest)) = spec.split_once('|') else {
        return (spec.to_string(), None);
    };
    if rest.is_empty() {
        return (base.to_string(), None);
    }
    let mut nested = Vec::new();
    for entry in rest.split(',') {
        let mut parts = entry.splitn(3, ':');
        let (Some(s_str), Some(c_str), Some(id_str)) = (parts.next(), parts.next(), parts.next())
        else {
            continue;
        };
        if let (Ok(slot), Ok(count)) = (s_str.parse::<u8>(), c_str.parse::<u8>()) {
            if count > 0 && !id_str.is_empty() {
                nested.push(ItemStack {
                    slot,
                    id: id_str.to_string(),
                    count,
                    contents: None,
                });
            }
        }
    }
    (
        base.to_string(),
        if nested.is_empty() {
            None
        } else {
            Some(nested)
        },
    )
}

/// Encode an `ItemStack` into a palette string, preserving nested shulker box
/// `DataComponents.CONTAINER` items after `'|'` when non-empty.
pub(crate) fn encode_item_spec(stack: &ItemStack) -> String {
    let Some(nested) = stack.contents.as_deref() else {
        return stack.id.clone();
    };
    if nested.is_empty() {
        return stack.id.clone();
    }
    let mut out = String::with_capacity(stack.id.len() + 1 + nested.len() * 24);
    out.push_str(&stack.id);
    out.push('|');
    for (idx, inner) in nested.iter().enumerate() {
        if idx > 0 {
            out.push(',');
        }
        use std::fmt::Write as _;
        let _ = write!(out, "{}:{}:{}", inner.slot, inner.count, inner.id);
    }
    out
}

/// Number of consecutive game-tick samples retained per logic-analyzer probe.
pub const PROBE_HISTORY: usize = 64;
/// Pre-trigger ticks kept before the rising-edge trigger column (`col = 6`).
const PROBE_PRE_TRIGGER: usize = 6;
/// Sentinel values in `state_probe_signal` for dynamic block-entity queries.
const PROBE_SIG_COMPARATOR: u8 = 254;
const PROBE_SIG_CONTAINER: u8 = 255;

/// One unlimited-channel redstone multimeter / logic-analyzer probe attached
/// to a local block coordinate inside a bound region.
#[derive(Debug, Clone)]
pub struct ProbeChannel {
    pub id: u32,
    pub pos: Pos,
    pub ring: [u8; PROBE_HISTORY],
    pub head: usize,
    pub filled: usize,
    pub current: u8,
    pub min_val: u8,
    pub max_val: u8,
    pub rising_edges: u64,
    pub falling_edges: u64,
    pub last_rise_tick: Option<u64>,
    pub last_fall_tick: Option<u64>,
    pub last_period_ticks: u64,
    pub last_pulse_ticks: u64,
    pub high_ticks: u64,
    pub total_sampled: u64,
}

impl ProbeChannel {
    fn new(id: u32, pos: Pos, initial: u8) -> Self {
        let mut ring = [0u8; PROBE_HISTORY];
        ring[0] = initial;
        Self {
            id,
            pos,
            ring,
            head: 1 % PROBE_HISTORY,
            filled: 1,
            current: initial,
            min_val: initial,
            max_val: initial,
            rising_edges: 0,
            falling_edges: 0,
            last_rise_tick: None,
            last_fall_tick: None,
            last_period_ticks: 0,
            last_pulse_ticks: 0,
            high_ticks: u64::from(initial > 0),
            total_sampled: 1,
        }
    }

    /// Push one tick sample; returns `(prev, new_val)` for edge/threshold trigger evaluation.
    fn push(&mut self, val: u8, tick: u64) -> (u8, u8) {
        let prev = self.current;
        self.ring[self.head] = val;
        self.head = (self.head + 1) % PROBE_HISTORY;
        if self.filled < PROBE_HISTORY {
            self.filled += 1;
        }
        self.current = val;
        if val < self.min_val {
            self.min_val = val;
        }
        if val > self.max_val {
            self.max_val = val;
        }
        self.total_sampled += 1;
        if val > 0 {
            self.high_ticks += 1;
        }
        let rising = prev == 0 && val > 0;
        if rising {
            self.rising_edges += 1;
            if let Some(prev_rise) = self.last_rise_tick {
                self.last_period_ticks = tick.saturating_sub(prev_rise);
            }
            self.last_rise_tick = Some(tick);
        } else if prev > 0 && val == 0 {
            self.falling_edges += 1;
            if let Some(rise) = self.last_rise_tick {
                self.last_pulse_ticks = tick.saturating_sub(rise);
            }
            self.last_fall_tick = Some(tick);
        }
        (prev, val)
    }

    /// Copy samples in chronological order (oldest -> newest, left-padded with 0).
    fn chronological(&self) -> [u8; PROBE_HISTORY] {
        let mut out = [0u8; PROBE_HISTORY];
        if self.filled == 0 {
            return out;
        }
        let pad = PROBE_HISTORY - self.filled;
        let start = if self.filled < PROBE_HISTORY {
            0
        } else {
            self.head
        };
        for i in 0..self.filled {
            out[pad + i] = self.ring[(start + i) % PROBE_HISTORY];
        }
        out
    }
}

/// A single inventory slot change to flush back into a `ServerLevel` block entity.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InventorySlotDelta {
    pub pos: Pos,
    pub slot: u8,
    pub count: u8,
    pub item_id: String,
}

/// Sparse 16×16×16 section-backed snapshot of the last `StateId` flushed to
/// `ServerLevel`. Uses signed section coordinates `(x >> 4, y >> 4, z >> 4)` so
/// sliding/expanding regions (negative or grown local coords) work in O(1) with
/// zero reallocations or full-buffer copies.
#[derive(Clone)]
struct SparseFlushedStates {
    sections: HashMap<(i32, i32, i32), Box<[StateId; 4096]>, PosBuildHasher>,
}

impl SparseFlushedStates {
    fn new(_sx: i32, _sy: i32, _sz: i32) -> Self {
        Self {
            sections: HashMap::with_hasher(PosBuildHasher),
        }
    }

    #[inline(always)]
    fn sec_key(x: i32, y: i32, z: i32) -> (i32, i32, i32) {
        (x >> 4, y >> 4, z >> 4)
    }

    #[inline(always)]
    fn local_index(x: i32, y: i32, z: i32) -> usize {
        (((y & 15) as usize) << 8) | (((z & 15) as usize) << 4) | ((x & 15) as usize)
    }

    #[inline(always)]
    fn get(&self, x: i32, y: i32, z: i32) -> StateId {
        match self.sections.get(&Self::sec_key(x, y, z)) {
            Some(sec) => sec[Self::local_index(x, y, z)],
            None => StateId::AIR,
        }
    }

    #[inline(always)]
    fn set(&mut self, x: i32, y: i32, z: i32, sid: StateId) {
        let key = Self::sec_key(x, y, z);
        if sid == StateId::AIR {
            if let Some(sec) = self.sections.get_mut(&key) {
                sec[Self::local_index(x, y, z)] = StateId::AIR;
            }
            return;
        }
        let sec = self
            .sections
            .entry(key)
            .or_insert_with(|| Box::new([StateId::AIR; 4096]));
        sec[Self::local_index(x, y, z)] = sid;
    }

    #[inline(always)]
    fn section_ref(&self, cx: i32, cy: i32, cz: i32) -> Option<&[StateId; 4096]> {
        self.sections.get(&(cx, cy, cz)).map(|b| b.as_ref())
    }

    #[inline(always)]
    fn has_section_key(&self, sx_i: i32, sy_i: i32, sz_i: i32) -> bool {
        self.sections.contains_key(&(sx_i, sy_i, sz_i))
    }

    fn evict_outside(&mut self, min: Pos, max: Pos) {
        let min_cx = min.x >> 4;
        let min_cy = min.y >> 4;
        let min_cz = min.z >> 4;
        let max_cx = max.x >> 4;
        let max_cy = max.y >> 4;
        let max_cz = max.z >> 4;
        self.sections.retain(|&(cx, cy, cz), _| {
            cx >= min_cx
                && cx <= max_cx
                && cy >= min_cy
                && cy <= max_cy
                && cz >= min_cz
                && cz <= max_cz
        });
    }
}

enum ActiveJit {
    Pure(Box<NativeTickGraph>),
    PureCompact {
        graph: Box<TickGraph>,
        sync_cache: Box<SyncStateCache>,
    },
    Hybrid(Box<HybridTickGraph>),
}

impl ActiveJit {
    fn tick_count(&self) -> u64 {
        match self {
            Self::Pure(j) => j.tick_count(),
            Self::PureCompact { graph, .. } => graph.tick_count(),
            Self::Hybrid(h) => h.tick_count(),
        }
    }

    fn code_bytes(&self) -> usize {
        match self {
            Self::Pure(j) => j.code_bytes(),
            Self::PureCompact { .. } => 0,
            Self::Hybrid(h) => h.code_bytes(),
        }
    }

    fn sync_to_sim_filtered(&mut self, sim: &mut Simulation, sync_wires: bool) -> bool {
        match self {
            Self::Pure(j) => {
                j.sync_to_sim(sim);
                false
            }
            Self::PureCompact { graph, sync_cache } => {
                graph.sync_to_sim_cached(sim, sync_cache);
                false
            }
            Self::Hybrid(h) => {
                h.sync_to_sim_filtered(sim, sync_wires);
                h.has_deferred_wire_nets()
            }
        }
    }

    fn hand_over(&mut self, sim: &mut Simulation) {
        match self {
            Self::Pure(j) => {
                j.sync_to_sim(sim);
                for (ahead, pos, priority) in j.pending_ticks() {
                    sim.schedule_tick(pos, ahead.saturating_sub(1), priority);
                }
            }
            Self::PureCompact { graph, sync_cache } => {
                graph.sync_to_sim_cached(sim, sync_cache);
                for (ahead, pos, priority) in graph.pending_ticks() {
                    sim.schedule_tick(pos, ahead.saturating_sub(1), priority);
                }
            }
            Self::Hybrid(h) => {
                h.hand_over(sim);
            }
        }
    }
}

/// One accelerated region hosted inside a Minecraft Fabric server.
pub struct FabricRegionEngine {
    pub origin: Pos,
    pub size: (i32, i32, i32),
    /// Dynamic inclusive local simulation bounds (initially `(0,0,0)..(sx-1,sy-1,sz-1)`).
    /// Can expand or slide into arbitrary signed local coordinates while keeping `origin` fixed.
    sim_min: Pos,
    sim_max: Pos,
    /// Bounding box of recent non-fluid non-air deltas & active piston moves,
    /// used by auto-follow mode to expand/slide ahead of moving contraptions.
    last_activity_bounds: Option<(Pos, Pos)>,
    /// Precomputed plain fluid (`minecraft:water` / `minecraft:lava`) flags indexed by `StateId::raw()`.
    state_is_fluid: Vec<bool>,
    sim: Simulation,
    jit_enabled: bool,
    jit_compile_attempted: bool,
    jit_graph: Option<ActiveJit>,
    /// Whether `jit_graph` has unsynced state that must be flushed back into `sim`
    /// before reading block/comparator deltas or falling back to `sim`.
    jit_dirty: bool,
    /// Whether `HybridTickGraph` still holds deferred interior wire nets skipped under
    /// `VISUAL_SKIP_WIRE` / `VISUAL_MAP_ONLY` that must flush on full sync / drop_jit.
    jit_wires_deferred: bool,
    /// When `true` (default), player/WorldEdit edits stay in instant Dynamic mode
    /// during active editing and auto-promote back to LiveCompiled / CraneliftJIT
    /// / TransitionGraph once `edit_quiet_ticks` reaches 0.
    autocompile_enabled: bool,
    edit_quiet_ticks: u32,
    /// Silent Tier 3 delta-based exact transition replay cache for piston/dynamic
    /// contraptions rejected by `CompiledTickEngine` and `HybridTickGraph`.
    transition_cache: mc_tick::sim::TransitionCache,
    /// Optional user-created checkpoint for instant `/nuc rewind`.
    saved_checkpoint: Option<mc_tick::Checkpoint>,
    /// Opt-in tick history ring buffer for interactive time-travel scrubbing.
    history: TickHistory,
    /// Forces a full block-delta diff on the next drain (e.g. after scrubbing/checkpoint restore).
    force_full_block_sync: bool,
    /// Sparse 16³ section snapshot of the last `StateId` actually flushed to
    /// `ServerLevel`. Skipped visual deltas intentionally leave this untouched
    /// so `/nucleation sync` or `unbind` restores 100% exact parity.
    flushed_states: SparseFlushedStates,
    /// Highest non-air local `y` per `(z * sx + x)` column (`-1` if empty), used
    /// for `VISUAL_MAP_ONLY` mode to flush top-surface map blocks cleanly.
    column_top_y: Vec<i32>,
    /// Last flushed comparator `OutputSignal` values (sparse map, O(dirty) per tick).
    flushed_comparators: HashMap<Pos, u8, PosBuildHasher>,
    /// Precomputed visual-class bitmask indexed by `StateId::raw()`.
    state_visual_class: Vec<u8>,
    /// Precomputed `MapColor != NONE` flag indexed by `StateId::raw()`, used so
    /// `VISUAL_MAP_ONLY` tracks the highest map-visible surface beneath overhead
    /// glass/wires/repeaters (e.g. piston map displays).
    state_map_opaque: Vec<bool>,
    /// Precomputed multimeter probe signal (`0..=15`, or `PROBE_SIG_COMPARATOR` / `PROBE_SIG_CONTAINER`).
    state_probe_signal: Vec<u8>,
    /// Unlimited-channel logic-analyzer probes attached to this region.
    probes: Vec<ProbeChannel>,
    next_probe_id: u32,
    probe_trigger_channel: u32,
    /// `0=Rising, 1=Falling, 2=Gt (>threshold), 3=Lt (<threshold), 4=Eq (==threshold)`.
    probe_trigger_mode: u8,
    probe_trigger_threshold: u8,
    probe_trigger_single: bool,
    probe_trigger_breakpoint: bool,
    probe_trigger_armed: bool,
    probe_trigger_post_left: usize,
    probe_frozen: Option<Vec<(u32, [u8; PROBE_HISTORY])>>,
    probe_trigger_col: i32,
    /// Active visual-skip bitmask (`0` = flush everything visually).
    visual_skip_mask: u32,
    /// True if any block deltas were skipped under a non-zero `visual_skip_mask`.
    has_deferred_visual_deltas: bool,
    /// True if any comparator deltas were skipped under a non-zero `visual_skip_mask`.
    has_deferred_comp_deltas: bool,
    /// Reusable scratch buffers to keep per-tick drains allocation-free.
    dirty_pages_scratch: Vec<usize>,
    dirty_comps_scratch: Vec<Pos>,
    /// All container positions in the region.
    all_container_positions: Vec<Pos>,
    /// O(1) membership set for all container positions.
    all_container_set: HashSet<Pos, PosBuildHasher>,
    /// Containers that can actively mutate without entities (active item-movers
    /// like hoppers/droppers/dispensers/crafters/jukeboxes and their 6-neighbors).
    active_container_positions: Vec<Pos>,
    /// O(1) membership set mirroring `active_container_positions`.
    active_container_set: HashSet<Pos, PosBuildHasher>,
    /// Last flushed inventory snapshots per container `Pos`.
    flushed_inventories: HashMap<Pos, Vec<ItemStack>, PosBuildHasher>,
    /// Last `World::inv_gen()` value flushed to `ServerLevel`, enabling O(1)
    /// zero-work inventory delta checks on ticks where no container mutated.
    flushed_inv_gen: u64,
    /// Interned item ID table for zero-string packed inventory deltas over JNI.
    item_palette: Vec<String>,
    item_palette_lookup: HashMap<String, i32>,
    /// Staged deltas for retry when the caller's `DirectByteBuffer` needs to grow.
    staged_block_deltas: Vec<i32>,
    staged_comp_deltas: Vec<i32>,
    staged_inv_deltas: Vec<i32>,
    staged_stats: StepStats,
    has_staged_deltas: bool,
    last_tier: ExecutionTier,
    /// Opt-in outgoing boundary pulse stretching for fast (`> 20 TPS`) regions:
    /// latches brief sub-server-tick active pulses on boundary-face blocks so
    /// 20 TPS vanilla buses (dust, repeaters, pistons, observers) never miss them.
    pulse_stretch: bool,
    /// Boundary-face positions that went redstone-active during recent ticks.
    latched_boundary_pulses: HashMap<Pos, StateId, PosBuildHasher>,
    /// Stretched pulses currently held active on the host world:
    /// `pos -> (remaining_flushes_to_hold, held_active_state)`.
    pending_pulse_release: HashMap<Pos, (u8, StateId), PosBuildHasher>,
    /// Opt-in 3D wavefront / heatmap activity tracker (disabled by default -> zero overhead).
    activity_tracker: ActivityTracker,
    /// Sparse shadow of last-observed interior block states when `activity_tracker` is enabled.
    activity_shadow: Option<SparseFlushedStates>,
    /// Flat bitset (1 bit per 256-cell dirty page) retained during per-tick
    /// activity sampling so `drain_block_deltas_into` visits every touched page
    /// with O(1) insert and zero hashing/sorting overhead.
    retained_dirty_pages: Vec<u64>,
    retained_dirty_any: bool,
    /// Retained `need_full` flag if `drain_dirty_pages` requested a full rescan during sampling.
    retained_need_full: bool,
    /// Reusable scratch buffer for per-tick activity dirty-page scans.
    activity_pages_scratch: Vec<usize>,
}

#[inline]
fn is_distance1_halo_bounds(pos: Pos, min: Pos, max: Pos) -> bool {
    let in_x = pos.x >= min.x && pos.x <= max.x;
    let in_y = pos.y >= min.y && pos.y <= max.y;
    let in_z = pos.z >= min.z && pos.z <= max.z;
    if in_x && in_y && in_z {
        return false;
    }
    ((pos.x == min.x - 1 || pos.x == max.x + 1) && in_y && in_z)
        || ((pos.y == min.y - 1 || pos.y == max.y + 1) && in_x && in_z)
        || ((pos.z == min.z - 1 || pos.z == max.z + 1) && in_x && in_y)
}

fn priority_from_i32(p: i32) -> TickPriority {
    match p {
        -3 => TickPriority::ExtremelyHigh,
        -2 => TickPriority::VeryHigh,
        -1 => TickPriority::High,
        0 => TickPriority::Normal,
        1 => TickPriority::Low,
        2 => TickPriority::VeryLow,
        _ => TickPriority::ExtremelyLow,
    }
}

fn is_signal_trigger_block(descriptor: &str) -> bool {
    let name = descriptor.split('[').next().unwrap_or(descriptor);
    matches!(
        name,
        "minecraft:redstone_block"
            | "minecraft:redstone_torch"
            | "minecraft:redstone_wall_torch"
            | "minecraft:lever"
    ) || name.ends_with("_button")
}

fn is_non_structural_signal_edit(prev_desc: &str, new_desc: &str) -> bool {
    let prev_name = prev_desc.split('[').next().unwrap_or(prev_desc);
    let new_name = new_desc.split('[').next().unwrap_or(new_desc);
    if is_signal_trigger_block(new_desc)
        || (new_name == "minecraft:air" && is_signal_trigger_block(prev_desc))
    {
        return true;
    }
    // Property-only redstone signal propagation (e.g. vanilla neighbor updates on
    // adjacent wire/lamp when `/setblock` toggles a lever). Structural edits like
    // changing repeater delay, comparator mode, or facing always return false!
    prev_name == new_name
        && matches!(
            new_name,
            "minecraft:redstone_wire" | "minecraft:redstone_lamp"
        )
}

fn is_active_item_mover(block_name: &str) -> bool {
    matches!(
        block_name,
        "minecraft:hopper"
            | "minecraft:dropper"
            | "minecraft:dispenser"
            | "minecraft:crafter"
            | "minecraft:jukebox"
    )
}

fn classify_visual_block(descriptor: &str) -> u8 {
    let name = descriptor.split('[').next().unwrap_or(descriptor);
    match name {
        "minecraft:redstone_wire" => VISUAL_SKIP_WIRE as u8,
        "minecraft:repeater" | "minecraft:comparator" => VISUAL_SKIP_DIODES as u8,
        "minecraft:redstone_torch" | "minecraft:redstone_wall_torch" => VISUAL_SKIP_TORCHES as u8,
        "minecraft:observer"
        | "minecraft:hopper"
        | "minecraft:dropper"
        | "minecraft:dispenser"
        | "minecraft:crafter"
        | "minecraft:target"
        | "minecraft:note_block" => VISUAL_SKIP_INTERNAL as u8,
        "minecraft:lever" => CLASS_INTERACTIVE,
        n if n.ends_with("_button") => CLASS_INTERACTIVE,
        n if n.ends_with("copper_bulb") => VISUAL_SKIP_INTERNAL as u8,
        _ => 0,
    }
}

fn is_map_opaque_block(descriptor: &str) -> bool {
    let name = descriptor.split('[').next().unwrap_or(descriptor);
    if matches!(
        name,
        "minecraft:air"
            | "minecraft:cave_air"
            | "minecraft:void_air"
            | "minecraft:glass"
            | "minecraft:glass_pane"
            | "minecraft:redstone_wire"
            | "minecraft:repeater"
            | "minecraft:comparator"
            | "minecraft:redstone_torch"
            | "minecraft:redstone_wall_torch"
            | "minecraft:torch"
            | "minecraft:wall_torch"
            | "minecraft:soul_torch"
            | "minecraft:soul_wall_torch"
            | "minecraft:copper_torch"
            | "minecraft:copper_wall_torch"
            | "minecraft:lever"
            | "minecraft:tripwire"
            | "minecraft:tripwire_hook"
            | "minecraft:barrier"
            | "minecraft:structure_void"
            | "minecraft:light"
            | "minecraft:rail"
            | "minecraft:powered_rail"
            | "minecraft:detector_rail"
            | "minecraft:activator_rail"
            | "minecraft:ladder"
            | "minecraft:iron_bars"
            | "minecraft:chain"
            | "minecraft:end_rod"
            | "minecraft:flower_pot"
            | "minecraft:nether_portal"
            | "minecraft:cake"
            | "minecraft:player_head"
            | "minecraft:player_wall_head"
            | "minecraft:skeleton_skull"
            | "minecraft:skeleton_wall_skull"
            | "minecraft:wither_skeleton_skull"
            | "minecraft:wither_skeleton_wall_skull"
            | "minecraft:zombie_head"
            | "minecraft:zombie_wall_head"
            | "minecraft:creeper_head"
            | "minecraft:creeper_wall_head"
            | "minecraft:dragon_head"
            | "minecraft:dragon_wall_head"
            | "minecraft:piglin_head"
            | "minecraft:piglin_wall_head"
    ) {
        return false;
    }
    !name.ends_with("_button") && !name.starts_with("minecraft:potted_")
}

fn classify_probe_signal(descriptor: &str) -> u8 {
    let (name, props) = match descriptor.split_once('[') {
        Some((n, rest)) => (n, rest.trim_end_matches(']')),
        None => (descriptor, ""),
    };
    if name == "minecraft:comparator" {
        return PROBE_SIG_COMPARATOR;
    }
    if name == "minecraft:redstone_block" {
        return 15;
    }
    if name == "minecraft:moving_piston" {
        return 8;
    }
    if mc_tick::vanilla::container_slots(name).is_some() {
        return PROBE_SIG_CONTAINER;
    }
    for kv in props.split(',') {
        let Some((k, v)) = kv.split_once('=') else {
            continue;
        };
        match k {
            "power" => {
                if let Ok(p) = v.parse::<u8>() {
                    return p.min(15);
                }
            }
            "powered" | "lit" | "extended" | "triggered" if v == "true" => return 15,
            _ => {}
        }
    }
    0
}

impl FabricRegionEngine {
    /// Build a live simulation engine directly from a lossless Vanilla Structure `.snbt`
    /// string, preserving its original `DataVersion`, `NaN` minecart motion, `EggLayTime`,
    /// `creaking_hearts`, `fixed_day_time`, and world-hash block-entity ticker ordering.
    ///
    /// Leaves the flushed shadow empty so the first full-sync drain writes all initial
    /// blocks, comparators, and container inventories cleanly into `ServerLevel`.
    pub fn from_snbt(snbt: &str, _world_origin: Pos) -> Result<(Self, i32), String> {
        let structure = mc_tick::structure::Structure::parse(snbt)
            .map_err(|e| format!("failed to parse structure SNBT: {e}"))?;
        let dv = structure.data_version.unwrap_or(5023);
        // Use canonical structure-local (0,0,0) physics origin (unless creaking
        // hearts override it with home_pos - local_heart) so locational dust and
        // loaded block-entity ticker order work identically at any world coord.
        let engine = Self::from_structure_internal(&structure, Pos::new(0, 0, 0), false)?;
        Ok((engine, dv))
    }

    /// Build a live simulation engine from a parsed `mc-tick` [`mc_tick::structure::Structure`].
    pub fn from_structure(
        structure: &mc_tick::structure::Structure,
        origin: Pos,
    ) -> Result<Self, String> {
        Self::from_structure_internal(structure, origin, true)
    }

    fn from_structure_internal(
        structure: &mc_tick::structure::Structure,
        origin: Pos,
        seed_flushed: bool,
    ) -> Result<Self, String> {
        let mut block_names: HashMap<Pos, String> = HashMap::new();
        for &(pos, pidx) in &structure.blocks {
            if let Some(desc) = structure.palette.get(pidx) {
                let name = desc.split('[').next().unwrap_or(desc);
                if mc_tick::vanilla::container_slots(name).is_some() {
                    block_names.insert(pos, name.to_string());
                }
            }
        }
        let mut inv_map: HashMap<Pos, Vec<ItemStack>> = HashMap::new();
        for (pos, stacks) in &structure.inventories {
            inv_map.insert(*pos, stacks.clone());
        }
        let mut containers = Vec::with_capacity(block_names.len());
        for (pos, block_name) in block_names {
            let stacks = inv_map.remove(&pos).unwrap_or_default();
            let blocked_slots = structure.blocked_slots_at(pos);
            containers.push(ContainerSnapshot {
                pos,
                block_name,
                stacks,
                blocked_slots,
            });
        }
        // If creaking hearts carry an absolute world `home_pos`, derive the exact
        // physics_origin that satisfies `local_heart + physics_origin == home_pos`
        // so the structure can be placed cleanly anywhere in the server world.
        let physics_origin = structure
            .creaking_hearts
            .first()
            .map(|&(local_heart, _, home)| {
                Pos::new(
                    home.x - local_heart.x,
                    home.y - local_heart.y,
                    home.z - local_heart.z,
                )
            })
            .unwrap_or(origin);
        let mut engine = Self::from_snapshot_internal(
            RegionSnapshot {
                origin: physics_origin,
                size: structure.size,
                data_version: structure.data_version.unwrap_or(5023),
                palette: structure.palette.clone(),
                blocks: structure.blocks.clone(),
                block_entities: structure.block_entities.clone(),
                comparator_outputs: structure.comparator_outputs.clone(),
                containers,
                pending_ticks: Vec::new(),
                entities: structure.entities.clone(),
            },
            seed_flushed,
        )?;
        if structure.experimental_redstone {
            engine.sim.set_experimental_redstone(true);
        }
        engine.sim.order_loaded_tickers(structure, physics_origin);
        engine.sim.bind_creaking_hearts(structure)?;
        if !seed_flushed {
            // Ensure the initial flush pushes every non-air block, comparator, and container
            // slot into ServerLevel cleanly.
            engine.flushed_states = SparseFlushedStates::new(
                structure.size.0,
                structure.size.1,
                structure.size.2,
            );
            engine.flushed_comparators.clear();
            engine.flushed_inventories.clear();
            engine.flushed_inv_gen = u64::MAX;
        }
        Ok(engine)
    }

    /// Build a live simulation engine from a `ServerLevel` region snapshot.
    pub fn from_snapshot(snap: RegionSnapshot) -> Result<Self, String> {
        Self::from_snapshot_internal(snap, true)
    }

    fn from_snapshot_internal(snap: RegionSnapshot, seed_flushed: bool) -> Result<Self, String> {
        let (sx, sy, sz) = snap.size;
        if sx <= 0 || sy <= 0 || sz <= 0 {
            return Err(format!("invalid region size {sx}x{sy}x{sz}"));
        }
        let vol = (sx as usize)
            .checked_mul(sy as usize)
            .and_then(|v| v.checked_mul(sz as usize))
            .ok_or_else(|| "region volume overflow".to_string())?;
        if vol > 128_000_000 {
            return Err(format!(
                "region volume {vol} exceeds 128,000,000 cell safety limit"
            ));
        }
        // The simulated world is wider than the region on every side. That is
        // noise for a cube and an 81-fold increase for a one-block-wide strip.
        let padded = [sx, sy, sz]
            .iter()
            .map(|&s| s as u64 + 2 * MARGIN as u64)
            .product::<u64>();
        if padded > 256_000_000 {
            return Err(format!(
                "region {sx}x{sy}x{sz} needs {padded} simulated cells, over the 256,000,000 limit; use a more compact box"
            ));
        }

        let bounds = Bounds::new(
            Pos::new(-MARGIN, -MARGIN, -MARGIN),
            Pos::new(sx - 1 + MARGIN, sy - 1 + MARGIN, sz - 1 + MARGIN),
        );
        let mut sim = Simulation::new(bounds);
        sim.set_data_version(snap.data_version);
        sim.set_motion_semantics(mc_tick::motion::MotionSemantics::for_data_version(
            snap.data_version,
        ));
        sim.set_physics_origin(snap.origin);
        sim.set_allow_ambient_chicks(true);

        // Intern palette in order so StateIds are deterministic.
        let mut palette_ids: Vec<StateId> = Vec::with_capacity(snap.palette.len());
        {
            let (registry, world) = sim.registry_and_world_mut();
            for desc in &snap.palette {
                let id = registry
                    .intern(desc)
                    .map_err(|e| format!("interning `{desc}`: {e:?}"))?;
                palette_ids.push(id);
            }
            for &(pos, pidx) in &snap.blocks {
                let Some(&sid) = palette_ids.get(pidx) else {
                    return Err(format!("palette index {pidx} out of bounds"));
                };
                world.set(pos, sid);
            }
        }

        // Intern dispensable states from container items & redstone_block actuator.
        let mut extra_states: Vec<String> = vec!["minecraft:redstone_block".to_string()];
        let mut item_palette = Vec::new();
        let mut item_palette_lookup = HashMap::new();
        for c in &snap.containers {
            for stack in &c.stacks {
                extra_states.extend(mc_tick::vanilla::dispensable_states(&stack.id));
                if !item_palette_lookup.contains_key(&stack.id) {
                    let id = item_palette.len() as i32;
                    item_palette.push(stack.id.clone());
                    item_palette_lookup.insert(stack.id.clone(), id);
                }
            }
        }
        for desc in &extra_states {
            let _ = sim.registry_mut().intern(desc);
        }

        for &pos in &snap.block_entities {
            sim.mark_block_entity(pos);
        }
        let mut flushed_comparators =
            HashMap::with_capacity_and_hasher(snap.comparator_outputs.len(), PosBuildHasher);
        for &(pos, strength) in &snap.comparator_outputs {
            sim.set_comparator_output(pos, strength);
            if pos.x >= 0 && pos.x < sx && pos.y >= 0 && pos.y < sy && pos.z >= 0 && pos.z < sz {
                flushed_comparators.insert(pos, strength);
            }
        }

        let mut all_container_positions = Vec::with_capacity(snap.containers.len());
        let mut mover_positions: HashSet<Pos, PosBuildHasher> =
            HashSet::with_hasher(PosBuildHasher);
        let mut flushed_inventories =
            HashMap::with_capacity_and_hasher(snap.containers.len(), PosBuildHasher);
        for c in &snap.containers {
            let Some(slots) = mc_tick::vanilla::container_slots(&c.block_name) else {
                continue;
            };
            sim.set_inventory(
                c.pos,
                Inventory {
                    slots,
                    stacks: c.stacks.clone(),
                    blocked_slots: c.blocked_slots,
                },
            );
            let interior = c.pos.x >= 0
                && c.pos.x < sx
                && c.pos.y >= 0
                && c.pos.y < sy
                && c.pos.z >= 0
                && c.pos.z < sz;
            let halo_face = !interior
                && is_distance1_halo_bounds(
                    c.pos,
                    Pos::new(0, 0, 0),
                    Pos::new(sx - 1, sy - 1, sz - 1),
                );
            if interior || halo_face {
                all_container_positions.push(c.pos);
                if interior && is_active_item_mover(&c.block_name) {
                    mover_positions.insert(c.pos);
                }
                flushed_inventories.insert(c.pos, c.stacks.clone());
            }
        }
        let mut active_container_positions = Vec::new();
        let mut active_container_set: HashSet<Pos, PosBuildHasher> =
            HashSet::with_hasher(PosBuildHasher);
        let mut all_container_set: HashSet<Pos, PosBuildHasher> =
            HashSet::with_hasher(PosBuildHasher);
        for &pos in &all_container_positions {
            all_container_set.insert(pos);
            let is_active = mover_positions.contains(&pos)
                || mover_positions.contains(&Pos::new(pos.x + 1, pos.y, pos.z))
                || mover_positions.contains(&Pos::new(pos.x - 1, pos.y, pos.z))
                || mover_positions.contains(&Pos::new(pos.x, pos.y + 1, pos.z))
                || mover_positions.contains(&Pos::new(pos.x, pos.y - 1, pos.z))
                || mover_positions.contains(&Pos::new(pos.x, pos.y, pos.z + 1))
                || mover_positions.contains(&Pos::new(pos.x, pos.y, pos.z - 1));
            if is_active {
                active_container_positions.push(pos);
                active_container_set.insert(pos);
            }
        }

        mc_tick::intern_companions(sim.registry_mut());
        {
            let mut table = std::mem::take(sim.behaviours_mut());
            mc_tick::register_all_at(sim.registry_mut(), &mut table, snap.origin);
            *sim.behaviours_mut() = table;
        }
        if let Some(report) = sim.unknown_report() {
            return Err(format!("blocks without behaviour: {report}"));
        }

        {
            let (solidity, frictions, heights, webs) =
                mc_tick::vanilla::physics_tables(sim.registry());
            sim.set_physics_tables(solidity, frictions, heights, webs);
            let (water_kinds, bubble_kinds) = mc_tick::vanilla::fluid_tables(sim.registry());
            sim.set_fluid_tables(water_kinds, bubble_kinds);
            let lava = mc_tick::vanilla::lava_table(sim.registry());
            sim.set_lava_table(lava);
            let (rails, conductors) = mc_tick::vanilla::rail_tables(sim.registry());
            sim.set_rail_tables(rails, conductors);
        }

        // Import any live pending block ticks so active clocks never stall on bind.
        for t in &snap.pending_ticks {
            sim.schedule_tick(t.pos, t.delay.max(1), priority_from_i32(t.priority));
        }

        // Spawn entities in exact order.
        let mut refused = Vec::new();
        for ent in &snap.entities {
            if let Err(why) = Self::spawn_entity_into(&mut sim, ent) {
                refused.push(why);
            }
        }
        if !refused.is_empty() {
            return Err(format!(
                "unsupported entities in bound region:\n  - {}",
                refused.join("\n  - ")
            ));
        }

        // Register ticking block entities (e.g. hoppers) + populate sparse flushed
        // snapshot and column top_y heightmap in a single O(non-air blocks) pass!
        let mut flushed_states = SparseFlushedStates::new(sx, sy, sz);
        let mut column_top_y = vec![-1i32; (sx as usize) * (sz as usize)];
        let row_len = sx as usize;
        for &(pos, pidx) in &snap.blocks {
            if pos.x < 0 || pos.x >= sx || pos.y < 0 || pos.y >= sy || pos.z < 0 || pos.z >= sz {
                continue;
            }
            let state = palette_ids[pidx];
            if state != StateId::AIR {
                if seed_flushed {
                    flushed_states.set(pos.x, pos.y, pos.z, state);
                }
                let desc = sim.registry().descriptor(state).unwrap_or("minecraft:air");
                if is_map_opaque_block(desc) {
                    let col_idx = (pos.z as usize) * row_len + (pos.x as usize);
                    if pos.y > column_top_y[col_idx] {
                        column_top_y[col_idx] = pos.y;
                    }
                }
            }
            let is_ticker = sim
                .behaviours()
                .get(state)
                .is_some_and(|b| b.ticks_as_block_entity());
            if is_ticker {
                sim.add_block_entity_ticker(pos);
            }
        }

        // Pin the simulation-owned interior to `[0..size)` so the 2-block outer
        // boundary halo (`-2..=size+1`) stays strictly host-world-owned and
        // never decays or self-ticks inside `mc-tick`.
        sim.set_sim_bounds(Some(Bounds::new(
            Pos::new(0, 0, 0),
            Pos::new(sx - 1, sy - 1, sz - 1),
        )));

        // Keep recording disabled so `CompiledTickEngine` can activate automatically,
        // and enable opt-in 256-cell dirty-page + dirty-comparator tracking!
        sim.discard_recording();
        sim.world_mut().enable_dirty_tracking();
        let flushed_inv_gen = sim.world().inv_gen();

        let mut engine = Self {
            origin: snap.origin,
            size: snap.size,
            sim_min: Pos::new(0, 0, 0),
            sim_max: Pos::new(sx - 1, sy - 1, sz - 1),
            last_activity_bounds: None,
            state_is_fluid: Vec::new(),
            sim,
            jit_enabled: true,
            jit_compile_attempted: false,
            jit_graph: None,
            jit_dirty: false,
            jit_wires_deferred: false,
            autocompile_enabled: true,
            edit_quiet_ticks: 0,
            transition_cache: mc_tick::sim::TransitionCache::new(),
            saved_checkpoint: None,
            history: TickHistory::new(),
            force_full_block_sync: false,
            flushed_states,
            column_top_y,
            flushed_comparators,
            state_visual_class: Vec::new(),
            state_map_opaque: Vec::new(),
            state_probe_signal: Vec::new(),
            probes: Vec::new(),
            next_probe_id: 1,
            probe_trigger_channel: 0,
            probe_trigger_mode: 0,
            probe_trigger_threshold: 0,
            probe_trigger_single: false,
            probe_trigger_breakpoint: false,
            probe_trigger_armed: false,
            probe_trigger_post_left: 0,
            probe_frozen: None,
            probe_trigger_col: -1,
            visual_skip_mask: 0,
            has_deferred_visual_deltas: false,
            has_deferred_comp_deltas: false,
            dirty_pages_scratch: Vec::with_capacity(64),
            dirty_comps_scratch: Vec::with_capacity(64),
            all_container_positions,
            all_container_set,
            active_container_positions,
            active_container_set,
            flushed_inventories,
            flushed_inv_gen,
            item_palette,
            item_palette_lookup,
            staged_block_deltas: Vec::new(),
            staged_comp_deltas: Vec::new(),
            staged_inv_deltas: Vec::new(),
            staged_stats: StepStats::default(),
            has_staged_deltas: false,
            last_tier: ExecutionTier::Dynamic,
            pulse_stretch: false,
            latched_boundary_pulses: HashMap::with_hasher(PosBuildHasher),
            pending_pulse_release: HashMap::with_hasher(PosBuildHasher),
            activity_tracker: ActivityTracker::new(),
            activity_shadow: None,
            retained_dirty_pages: Vec::new(),
            retained_dirty_any: false,
            retained_need_full: false,
            activity_pages_scratch: Vec::new(),
        };
        engine.refresh_visual_classes();
        // Compile small regions synchronously (<2 ms); defer huge regions (>100k cells)
        // so server-thread `/nuc bind` never stalls on Cranelift codegen.
        if vol <= 100_000 {
            engine.try_compile_jit();
        }
        Ok(engine)
    }

    fn refresh_visual_classes(&mut self) {
        let reg = self.sim.registry();
        let total = reg.len();
        if self.state_visual_class.len() < total {
            self.state_visual_class
                .reserve(total - self.state_visual_class.len());
            for i in self.state_visual_class.len()..total {
                let desc = reg.descriptor(StateId(i as u16)).unwrap_or("minecraft:air");
                self.state_visual_class.push(classify_visual_block(desc));
            }
        }
        if self.state_map_opaque.len() < total {
            self.state_map_opaque
                .reserve(total - self.state_map_opaque.len());
            for i in self.state_map_opaque.len()..total {
                let desc = reg.descriptor(StateId(i as u16)).unwrap_or("minecraft:air");
                self.state_map_opaque.push(is_map_opaque_block(desc));
            }
        }
        if self.state_is_fluid.len() < total {
            self.state_is_fluid
                .reserve(total - self.state_is_fluid.len());
            for i in self.state_is_fluid.len()..total {
                let desc = reg.descriptor(StateId(i as u16)).unwrap_or("minecraft:air");
                let bname = desc.split('[').next().unwrap_or(desc);
                self.state_is_fluid
                    .push(bname == "minecraft:water" || bname == "minecraft:lava");
            }
        }
        if self.state_probe_signal.len() < total {
            self.state_probe_signal
                .reserve(total - self.state_probe_signal.len());
            for i in self.state_probe_signal.len()..total {
                let desc = reg.descriptor(StateId(i as u16)).unwrap_or("minecraft:air");
                self.state_probe_signal.push(classify_probe_signal(desc));
            }
        }
    }

    fn sample_signal_at(&self, pos: Pos) -> u8 {
        let sid = self.sim.world().get(pos);
        let code = self
            .state_probe_signal
            .get(sid.raw() as usize)
            .copied()
            .unwrap_or(0);
        match code {
            PROBE_SIG_COMPARATOR => self
                .sim
                .comparator_outputs()
                .get(&pos)
                .copied()
                .unwrap_or(0)
                .min(15),
            PROBE_SIG_CONTAINER => {
                let Some(inv) = self.sim.inventories().get(&pos) else {
                    return 0;
                };
                let desc = self
                    .sim
                    .registry()
                    .descriptor(sid)
                    .unwrap_or("minecraft:air");
                let name = desc.split('[').next().unwrap_or(desc);
                if name == "minecraft:crafter" {
                    inv.crafter_signal().min(15)
                } else {
                    let slots = if inv.slots > 0 {
                        inv.slots
                    } else {
                        mc_tick::vanilla::container_slots(name).unwrap_or(27)
                    };
                    inv.analog_signal_in(slots).min(15)
                }
            }
            v => v.min(15),
        }
    }

    /// Sample all probes at the end of a tick. Returns `true` when an immediate-halt
    /// hardware breakpoint fired on this exact tick so the simulation loop breaks out
    /// immediately with zero overshoot ticks.
    fn sample_all_probes(&mut self) -> bool {
        if self.probes.is_empty() {
            return false;
        }
        if self.state_probe_signal.len() < self.sim.registry().len() {
            self.refresh_visual_classes();
        }
        let tick = self.sim.tick_count();
        let mut trigger_fired = false;
        let trig_ch = self.probe_trigger_channel;
        let trig_mode = self.probe_trigger_mode;
        let trig_thr = self.probe_trigger_threshold;
        let n = self.probes.len();
        for i in 0..n {
            let pos = self.probes[i].pos;
            let val = self.sample_signal_at(pos);
            let (prev, cur) = self.probes[i].push(val, tick);
            if trig_ch != 0
                && self.probes[i].id == trig_ch
                && self.probe_trigger_armed
                && self.probe_trigger_post_left == 0
            {
                let matched = match trig_mode {
                    0 => prev == 0 && cur > 0,                    // Rising edge
                    1 => prev > 0 && cur == 0,                    // Falling edge
                    2 => prev <= trig_thr && cur > trig_thr,      // Analog > threshold
                    3 => prev >= trig_thr && cur < trig_thr,      // Analog < threshold
                    4 => prev != trig_thr && cur == trig_thr,     // Analog == threshold
                    _ => prev == 0 && cur > 0,
                };
                if matched {
                    trigger_fired = true;
                }
            }
        }
        if trigger_fired {
            if self.probe_trigger_breakpoint {
                // Hardware breakpoint: freeze IMMEDIATELY on the exact hit tick with zero post-trigger overshoot!
                let snap: Vec<(u32, [u8; PROBE_HISTORY])> = self
                    .probes
                    .iter()
                    .map(|p| (p.id, p.chronological()))
                    .collect();
                self.probe_frozen = Some(snap);
                self.probe_trigger_col = (PROBE_HISTORY - 1) as i32;
                self.probe_trigger_post_left = 0;
                self.probe_trigger_armed = false;
                return true;
            }
            // Oscilloscope trigger: capture 57 post-trigger ticks so the edge lands at column 6.
            self.probe_trigger_post_left = PROBE_HISTORY - 1 - PROBE_PRE_TRIGGER;
        } else if self.probe_trigger_post_left > 0 {
            self.probe_trigger_post_left -= 1;
            if self.probe_trigger_post_left == 0 {
                let snap: Vec<(u32, [u8; PROBE_HISTORY])> = self
                    .probes
                    .iter()
                    .map(|p| (p.id, p.chronological()))
                    .collect();
                self.probe_frozen = Some(snap);
                self.probe_trigger_col = PROBE_PRE_TRIGGER as i32;
                if self.probe_trigger_single {
                    self.probe_trigger_armed = false;
                }
            }
        }
        false
    }

    /// Attach a new logic-analyzer probe at `local_pos`; returns its channel ID (`1, 2, ...`).
    pub fn add_probe(&mut self, local_pos: Pos) -> Result<u32, String> {
        if !self.in_bounds(local_pos) {
            return Err(format!("probe pos {local_pos:?} out of region bounds"));
        }
        self.drop_jit();
        self.refresh_visual_classes();
        let id = self.next_probe_id;
        self.next_probe_id += 1;
        let initial = self.sample_signal_at(local_pos);
        self.probes.push(ProbeChannel::new(id, local_pos, initial));
        Ok(id)
    }

    /// Remove a probe by channel ID.
    pub fn remove_probe(&mut self, channel_id: u32) -> bool {
        let before = self.probes.len();
        self.probes.retain(|p| p.id != channel_id);
        if self.probe_trigger_channel == channel_id {
            self.probe_trigger_channel = 0;
            self.probe_trigger_armed = false;
            self.probe_trigger_breakpoint = false;
            self.probe_trigger_post_left = 0;
            self.probe_frozen = None;
            self.probe_trigger_col = -1;
        }
        if self.probes.is_empty() {
            self.jit_compile_attempted = false;
        }
        self.probes.len() != before
    }

    /// Remove all probes and reset trigger state.
    pub fn clear_probes(&mut self) {
        self.probes.clear();
        self.next_probe_id = 1;
        self.probe_trigger_channel = 0;
        self.probe_trigger_single = false;
        self.probe_trigger_breakpoint = false;
        self.probe_trigger_armed = false;
        self.probe_trigger_post_left = 0;
        self.probe_frozen = None;
        self.probe_trigger_col = -1;
        self.jit_compile_attempted = false;
    }

    /// Configure oscilloscope edge trigger (`channel_id == 0` for free-run).
    pub fn set_probe_trigger(&mut self, channel_id: u32, single_shot: bool) {
        self.set_probe_trigger_ex(channel_id, 0, 0, single_shot);
    }

    /// Configure oscilloscope trigger with mode (`0=Rising, 1=Falling, 2=Gt, 3=Lt, 4=Eq`) and threshold `0..=15`.
    /// Setting bit `0x80` on `mode` enables immediate-halt hardware breakpoint mode (stops stepping on the exact hit tick).
    pub fn set_probe_trigger_ex(
        &mut self,
        channel_id: u32,
        mode: u8,
        threshold: u8,
        single_shot: bool,
    ) {
        self.probe_trigger_channel = channel_id;
        self.probe_trigger_breakpoint = channel_id != 0 && (mode & 0x80) != 0;
        self.probe_trigger_mode = mode & 0x7F;
        self.probe_trigger_threshold = threshold.min(15);
        self.probe_trigger_single = single_shot || self.probe_trigger_breakpoint;
        self.probe_trigger_armed = channel_id != 0;
        self.probe_trigger_post_left = 0;
        self.probe_frozen = None;
        self.probe_trigger_col = -1;
    }

    /// Export the current (or frozen) 64-tick oscilloscope capture as standard IEEE 1364 `.vcd`
    /// (50ms timescale = 1 Minecraft game tick; opens directly in GTKWave or Surfer).
    pub fn export_probes_vcd(&mut self, region_name: &str, labels: &[String]) -> String {
        use std::fmt::Write as _;
        self.flush_jit_to_sim();
        let mut out = String::with_capacity(2048);
        let _ = writeln!(out, "$version Nucleation mc-tick oscilloscope $end");
        let _ = writeln!(out, "$timescale 50ms $end");
        let clean_mod: String = region_name
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() || c == '_' { c } else { '_' })
            .collect();
        let _ = writeln!(out, "$scope module {} $end", if clean_mod.is_empty() { "region" } else { &clean_mod });

        let mut traces: Vec<(String, [u8; PROBE_HISTORY])> = Vec::with_capacity(self.probes.len());
        for (idx, p) in self.probes.iter().enumerate() {
            let sym = vcd_symbol(idx);
            let raw_lbl = labels
                .get(idx)
                .filter(|s| !s.is_empty())
                .map(String::as_str)
                .unwrap_or("");
            let clean_lbl: String = raw_lbl
                .chars()
                .map(|c| if c.is_ascii_alphanumeric() || c == '_' { c } else { '_' })
                .collect();
            let var_name = if clean_lbl.is_empty() {
                format!("CH{}", p.id)
            } else {
                format!("CH{}_{}", p.id, clean_lbl)
            };
            let _ = writeln!(out, "$var reg 4 {} {} $end", sym, var_name);
            let samples = self
                .probe_frozen
                .as_ref()
                .and_then(|f| f.iter().find(|(id, _)| *id == p.id).map(|(_, s)| *s))
                .unwrap_or_else(|| p.chronological());
            traces.push((sym, samples));
        }
        let _ = writeln!(out, "$upscope $end");
        let _ = writeln!(out, "$enddefinitions $end");

        let mut prev: Vec<Option<u8>> = vec![None; traces.len()];
        for t in 0..PROBE_HISTORY {
            let mut any = false;
            for (i, (_, samples)) in traces.iter().enumerate() {
                if prev[i] != Some(samples[t]) {
                    any = true;
                    break;
                }
            }
            if !any && t > 0 {
                continue;
            }
            let _ = writeln!(out, "#{}", t);
            for (i, (sym, samples)) in traces.iter().enumerate() {
                let v = samples[t].min(15);
                if prev[i] != Some(v) {
                    prev[i] = Some(v);
                    let _ = writeln!(out, "b{:04b} {}", v, sym);
                }
            }
        }
        out
    }

    /// Set the deterministic simulation RNG seed (e.g. when replaying a failing `mc-lab` fuzz seed live).
    pub fn set_rng_seed(&mut self, seed: i64) {
        self.drop_jit();
        self.transition_cache.note_state_changed();
        if self.history.is_recording() {
            self.history
                .record_input(&self.sim, HistoryInput::SetRngSeed(seed));
        }
        self.sim.set_rng_seed(seed);
    }

    /// Clone a lock-free `FuzzSnapshot` of the current region state for multi-core `mc-lab` fuzzing.
    pub fn export_fuzz_snapshot(&mut self) -> crate::fuzz::FuzzSnapshot {
        self.flush_jit_to_sim();
        let reg = self.sim.registry();
        let total = reg.len();
        let mut palette = Vec::with_capacity(total);
        for i in 0..total {
            palette.push(
                reg.descriptor(StateId(i as u16))
                    .unwrap_or("minecraft:air")
                    .to_string(),
            );
        }
        let (sx, sy, sz) = self.size;
        let mut blocks = Vec::new();
        for y in -2..=(sy + 1) {
            for z in -2..=(sz + 1) {
                for x in -2..=(sx + 1) {
                    let pos = Pos::new(x, y, z);
                    let sid = self.sim.world().get(pos);
                    if sid != StateId::AIR {
                        blocks.push((pos, sid.raw() as usize));
                    }
                }
            }
        }
        let comparator_outputs: Vec<(Pos, u8)> = self
            .sim
            .comparator_outputs()
            .iter()
            .filter(|(&pos, _)| self.in_bounds(pos))
            .map(|(&pos, &sig)| (pos, sig))
            .collect();
        let mut block_entities = Vec::new();
        let mut containers = Vec::new();
        for (&pos, inv) in self.sim.inventories() {
            if !self.in_halo_bounds(pos) {
                continue;
            }
            block_entities.push(pos);
            let slots = if inv.slots > 0 {
                inv.slots
            } else {
                let sid = self.sim.world().get(pos);
                let desc = reg.descriptor(sid).unwrap_or("minecraft:air");
                let bname = desc.split('[').next().unwrap_or(desc);
                mc_tick::vanilla::container_slots(bname).unwrap_or(27)
            };
            containers.push((pos, slots, inv.stacks.clone(), inv.blocked_slots));
        }
        for &(pos, _) in &comparator_outputs {
            if !block_entities.contains(&pos) {
                block_entities.push(pos);
            }
        }
        let mut entities = Vec::new();
        for item in self.sim.item_entities() {
            if item.removed {
                continue;
            }
            entities.push(SpawnedEntity::Item(mc_tick::structure::SpawnedItem {
                item: item.item.clone(),
                pos: item.pos,
                motion: item.vel,
                pickup_delay: item.pickup_delay,
                age: item.age,
                on_ground: item.on_ground,
            }));
        }
        for cart in self.sim.minecarts() {
            if cart.removed {
                continue;
            }
            entities.push(SpawnedEntity::Minecart(mc_tick::structure::SpawnedMinecart {
                kind: cart.kind.clone(),
                pos: cart.pos,
                motion: cart.vel,
                yaw: cart.yaw,
                no_gravity: cart.no_gravity,
                on_ground: cart.on_ground,
                items: cart
                    .inventory
                    .as_ref()
                    .map(|inv| inv.stacks.clone())
                    .unwrap_or_default(),
                passengers: Vec::new(),
            }));
        }
        crate::fuzz::FuzzSnapshot {
            origin: self.origin,
            size: self.size,
            palette,
            blocks,
            block_entities,
            comparator_outputs,
            containers,
            entities,
        }
    }

    /// Clone a lock-free `EvolveSnapshot` of the current region state (including
    /// any attached logic-analyzer probe positions) for off-thread genetic optimization.
    pub fn export_evolve_snapshot(&mut self) -> crate::evolve_jni::EvolveSnapshot {
        let fuzz = self.export_fuzz_snapshot();
        let probe_positions = self.probes.iter().map(|p| p.pos).collect();
        crate::evolve_jni::EvolveSnapshot {
            fuzz,
            probe_positions,
        }
    }

    /// Re-arm a frozen trigger capture.
    pub fn rearm_probe_trigger(&mut self) {
        if self.probe_trigger_channel != 0 {
            self.probe_trigger_armed = true;
            self.probe_trigger_post_left = 0;
            self.probe_frozen = None;
            self.probe_trigger_col = -1;
        }
    }

    /// Pack all probe telemetry + 64-tick waveforms into a flat `Vec<i32>` for zero-string JNI transfer.
    ///
    /// Layout:
    /// - Header (6 ints): `[count, triggerChannel, triggerCol, flags, tickLo, tickHi]`
    ///   where `flags = (armed?1:0) | (single?2:0) | (frozen?4:0)`
    /// - Per probe (`11 + 64 = 75` ints):
    ///   `[id, lx, ly, lz, current, min, max, risingEdges, lastPeriod, lastPulse, dutyPctX10, s0..s63]`
    pub fn fetch_probes_packed(&mut self) -> Vec<i32> {
        if self.jit_dirty {
            self.flush_jit_to_sim();
        }
        let count = self.probes.len();
        let mut out = Vec::with_capacity(6 + count * (11 + PROBE_HISTORY));
        let tick = self.sim.tick_count();
        let flags = (if self.probe_trigger_armed { 1 } else { 0 })
            | (if self.probe_trigger_single { 2 } else { 0 })
            | (if self.probe_frozen.is_some() { 4 } else { 0 })
            | (if self.probe_trigger_breakpoint { 8 } else { 0 });
        out.push(count as i32);
        out.push(self.probe_trigger_channel as i32);
        out.push(self.probe_trigger_col);
        out.push(flags);
        out.push((tick & 0xFFFF_FFFF) as i32);
        out.push(((tick >> 32) & 0xFFFF_FFFF) as i32);

        for p in &self.probes {
            let duty_x10 = (p.high_ticks * 1000)
                .checked_div(p.total_sampled)
                .unwrap_or(0)
                .min(1000) as i32;
            out.push(p.id as i32);
            out.push(p.pos.x);
            out.push(p.pos.y);
            out.push(p.pos.z);
            out.push(i32::from(p.current));
            out.push(i32::from(p.min_val));
            out.push(i32::from(p.max_val));
            out.push(p.rising_edges.min(i32::MAX as u64) as i32);
            out.push(p.last_period_ticks.min(i32::MAX as u64) as i32);
            out.push(p.last_pulse_ticks.min(i32::MAX as u64) as i32);
            out.push(duty_x10);
            let samples = self
                .probe_frozen
                .as_ref()
                .and_then(|f| f.iter().find(|(id, _)| *id == p.id).map(|(_, s)| *s))
                .unwrap_or_else(|| p.chronological());
            for s in samples {
                out.push(i32::from(s));
            }
        }
        out
    }

    fn spawn_entity_into(sim: &mut Simulation, ent: &SpawnedEntity) -> Result<u32, String> {
        match ent {
            SpawnedEntity::Item(item) => Ok(sim.spawn_authored_item(item)),
            SpawnedEntity::Minecart(cart) => {
                let vehicle = sim.spawn_authored_minecart(cart, None);
                for rider in &cart.passengers {
                    sim.spawn_authored_rider(vehicle, rider)?;
                }
                Ok(vehicle)
            }
            SpawnedEntity::FurnaceMinecart(cart) => sim.spawn_authored_furnace_minecart(cart, None),
            SpawnedEntity::Body(body) => {
                let vehicle = sim.spawn_authored_body(body)?;
                for rider in &body.passengers {
                    sim.spawn_authored_rider(vehicle, rider)?;
                }
                Ok(vehicle)
            }
            SpawnedEntity::Arrow(arrow) => Ok(sim.spawn_authored_arrow(arrow)),
            SpawnedEntity::WindCharge(wc) => Ok(sim.spawn_authored_wind_charge(wc)),
        }
    }

    #[inline]
    fn in_bounds(&self, pos: Pos) -> bool {
        pos.x >= self.sim_min.x
            && pos.x <= self.sim_max.x
            && pos.y >= self.sim_min.y
            && pos.y <= self.sim_max.y
            && pos.z >= self.sim_min.z
            && pos.z <= self.sim_max.z
    }

    #[inline]
    fn in_halo_bounds(&self, pos: Pos) -> bool {
        pos.x >= self.sim_min.x - 2
            && pos.x <= self.sim_max.x + 2
            && pos.y >= self.sim_min.y - 2
            && pos.y <= self.sim_max.y + 2
            && pos.z >= self.sim_min.z - 2
            && pos.z <= self.sim_max.z + 2
    }

    /// Update the dynamic local simulation bounds `[min..=max]` while keeping
    /// `self.origin` anchored. Grows the backing `World` buffer if needed and
    /// evicts `SparseFlushedStates` sections strictly outside the new window.
    pub fn set_sim_bounds(&mut self, min: Pos, max: Pos) -> Result<(), String> {
        if min.x > max.x || min.y > max.y || min.z > max.z {
            return Err(format!("invalid sim bounds {min:?}..={max:?}"));
        }
        self.flush_jit_to_sim();
        self.drop_jit();
        self.transition_cache.clear();
        let pad_min = Pos::new(min.x - MARGIN, min.y - MARGIN, min.z - MARGIN);
        let pad_max = Pos::new(max.x + MARGIN, max.y + MARGIN, max.z + MARGIN);
        if !self.sim.world_mut().grow_to_include(pad_min)
            || !self.sim.world_mut().grow_to_include(pad_max)
        {
            return Err(format!(
                "world growth limit exceeded when expanding sim bounds to {min:?}..={max:?}"
            ));
        }
        self.sim_min = min;
        self.sim_max = max;
        self.sim.set_sim_bounds(Some(Bounds::new(min, max)));
        self.flushed_states.evict_outside(min, max);
        if let Some(ref mut shadow) = self.activity_shadow {
            shadow.evict_outside(min, max);
        }
        self.last_activity_bounds = None;
        Ok(())
    }

    /// Silently import a host-world block inside a newly annexed leading-edge
    /// strip without triggering neighbor updates or queueing a redundant delta
    /// back to `ServerLevel`.
    pub fn ingest_host_block_quiet(&mut self, local_pos: Pos, descriptor: &str) {
        self.flush_jit_to_sim();
        self.transition_cache.clear();
        let Ok(state) = self.intern_or_get_state(descriptor) else {
            return;
        };
        if state == StateId::AIR {
            return;
        }
        let _ = self.sim.world_mut().grow_to_include(local_pos);
        self.sim.world_mut().set(local_pos, state);
        self.flushed_states
            .set(local_pos.x, local_pos.y, local_pos.z, state);
        if let Some(ref mut shadow) = self.activity_shadow {
            shadow.set(local_pos.x, local_pos.y, local_pos.z, state);
        }
        let block_name = descriptor.split('[').next().unwrap_or(descriptor);
        if let Some(slots) = mc_tick::vanilla::container_slots(block_name) {
            if !self.sim.inventories().contains_key(&local_pos) {
                self.sim.set_inventory(local_pos, Inventory::empty(slots));
                self.flushed_inventories.insert(local_pos, Vec::new());
            }
            if self.all_container_set.insert(local_pos) {
                self.all_container_positions.push(local_pos);
            }
        }
        let is_ticker = self
            .sim
            .behaviours()
            .get(state)
            .is_some_and(|b| b.ticks_as_block_entity());
        if is_ticker {
            self.sim.add_block_entity_ticker(local_pos);
        }
    }

    /// Return `[min_x, min_y, min_z, max_x, max_y, max_z]` of active non-fluid
    /// non-air block writes and in-flight piston moves from the latest drain,
    /// or `None` if nothing non-fluid moved.
    pub fn activity_bounds(&self) -> Option<[i32; 6]> {
        let mut bounds = self.last_activity_bounds;
        for m in self.sim.moving_blocks() {
            for p in [m.to, m.from] {
                bounds = Some(match bounds {
                    Some((mn, mx)) => (
                        Pos::new(mn.x.min(p.x), mn.y.min(p.y), mn.z.min(p.z)),
                        Pos::new(mx.x.max(p.x), mx.y.max(p.y), mx.z.max(p.z)),
                    ),
                    None => (p, p),
                });
            }
        }
        bounds.map(|(mn, mx)| [mn.x, mn.y, mn.z, mx.x, mx.y, mx.z])
    }

    /// Fast slice check for sliding-window trailing-edge release: returns `true`
    /// iff `[min..=max]` contains zero non-air non-fluid blocks, zero pending
    /// piston moves, and zero tracked entities.
    pub fn is_box_empty(&mut self, min: Pos, max: Pos) -> bool {
        self.refresh_visual_classes();
        let w = self.sim.world();
        for y in min.y..=max.y {
            for z in min.z..=max.z {
                let mut x = min.x;
                while x <= max.x {
                    let span = (max.x - x + 1).min(16) as usize;
                    if let Some(slice) = w.row_slice(x, y, z, span) {
                        for &s in slice {
                            if s != StateId::AIR
                                && !self.state_is_fluid.get(s.raw() as usize).copied().unwrap_or(false)
                            {
                                return false;
                            }
                        }
                    } else {
                        for dx in 0..span {
                            let s = w.get(Pos::new(x + dx as i32, y, z));
                            if s != StateId::AIR
                                && !self.state_is_fluid.get(s.raw() as usize).copied().unwrap_or(false)
                            {
                                return false;
                            }
                        }
                    }
                    x += span as i32;
                }
            }
        }
        let in_box_f = |p: [f64; 3]| {
            let bx = p[0].floor() as i32;
            let by = p[1].floor() as i32;
            let bz = p[2].floor() as i32;
            bx >= min.x && bx <= max.x && by >= min.y && by <= max.y && bz >= min.z && bz <= max.z
        };
        for m in self.sim.moving_blocks() {
            for p in [m.to, m.from] {
                if p.x >= min.x
                    && p.x <= max.x
                    && p.y >= min.y
                    && p.y <= max.y
                    && p.z >= min.z
                    && p.z <= max.z
                {
                    return false;
                }
            }
        }
        for c in self.sim.minecarts() {
            if !c.removed && in_box_f(c.pos) {
                return false;
            }
        }
        for b in self.sim.bodies() {
            if let Some(p) = self.sim.live_body_position(b) {
                if in_box_f(p) {
                    return false;
                }
            }
        }
        for t in self.sim.primed_tnts() {
            if in_box_f(t.pos) {
                return false;
            }
        }
        true
    }

    fn has_non_air_halo(&self) -> bool {
        let world = self.sim.world();
        let reg = self.sim.registry();
        let is_active = |sid: StateId| -> bool {
            if sid == StateId::AIR {
                return false;
            }
            let Some(desc) = reg.descriptor(sid) else {
                return false;
            };
            let name = desc.split('[').next().unwrap_or(desc);
            matches!(
                name,
                "minecraft:redstone_wire"
                    | "minecraft:repeater"
                    | "minecraft:comparator"
                    | "minecraft:redstone_torch"
                    | "minecraft:redstone_wall_torch"
                    | "minecraft:redstone_block"
                    | "minecraft:lever"
                    | "minecraft:observer"
                    | "minecraft:redstone_lamp"
                    | "minecraft:target"
                    | "minecraft:copper_bulb"
                    | "minecraft:daylight_detector"
                    | "minecraft:tripwire_hook"
                    | "minecraft:lectern"
            ) || name.ends_with("_button")
                || name.ends_with("_pressure_plate")
        };
        let sim_min = self.sim_min;
        let sim_max = self.sim_max;
        let x0 = sim_min.x - 2;
        let x1 = sim_max.x + 2;
        let y0 = sim_min.y - 2;
        let y1 = sim_max.y + 2;
        let z0 = sim_min.z - 2;
        let z1 = sim_max.z + 2;
        // Scan ONLY the 6 thin 2-block outer halo shells (never the 62M+ interior cells!).
        for y in [y0, y0 + 1, y1 - 1, y1] {
            for z in z0..=z1 {
                for x in x0..=x1 {
                    if is_active(world.get(Pos::new(x, y, z))) {
                        return true;
                    }
                }
            }
        }
        for y in sim_min.y..=sim_max.y {
            for z in [z0, z0 + 1, z1 - 1, z1] {
                for x in x0..=x1 {
                    if is_active(world.get(Pos::new(x, y, z))) {
                        return true;
                    }
                }
            }
            for z in sim_min.z..=sim_max.z {
                for x in [x0, x0 + 1, x1 - 1, x1] {
                    if is_active(world.get(Pos::new(x, y, z))) {
                        return true;
                    }
                }
            }
        }
        false
    }

    fn intern_item_id(&mut self, item_id: &str) -> i32 {
        if item_id.is_empty() {
            return -1;
        }
        if let Some(&idx) = self.item_palette_lookup.get(item_id) {
            return idx;
        }
        let idx = self.item_palette.len() as i32;
        self.item_palette.push(item_id.to_string());
        self.item_palette_lookup.insert(item_id.to_string(), idx);
        idx
    }

    fn try_compile_jit(&mut self) {
        if !self.jit_enabled
            || self.pulse_stretch
            || self.history.is_recording()
            || self.activity_tracker.is_enabled()
            || self.jit_graph.is_some()
            || self.jit_compile_attempted
        {
            return;
        }
        if !self.sim.is_quiescent() {
            return;
        }
        self.jit_compile_attempted = true;
        let has_entities = !self.sim.minecarts().is_empty()
            || !self.sim.entity_bodies().is_empty()
            || !self.sim.item_entities().is_empty()
            || !self.sim.arrows().is_empty()
            || !self.sim.wind_charges().is_empty();
        // When external redstone components exist in the pinned 2-block halo,
        // skip Pure/Hybrid Cranelift JIT so `mc-tick`'s halo-aware Dynamic /
        // LiveCompiled boundary seam owns the halo interactions cleanly.
        let has_halo_blocks = self.has_non_air_halo();
        if !has_entities && !has_halo_blocks {
            let pure_res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let graph = TickGraph::compile(&self.sim)?;
                if graph.node_count() <= NATIVE_JIT_NODE_THRESHOLD {
                    Ok::<_, mc_tick_jit::CompileError>(ActiveJit::Pure(Box::new(
                        NativeTickGraph::compile(graph, DEFAULT_MAX_JIT_NODES)?,
                    )))
                } else {
                    Ok(ActiveJit::PureCompact {
                        graph: Box::new(graph),
                        sync_cache: Box::new(SyncStateCache::default()),
                    })
                }
            }));
            if let Ok(Ok(active)) = pure_res {
                self.jit_graph = Some(active);
                self.jit_dirty = false;
                return;
            }
        }
        if has_halo_blocks {
            return;
        }
        // Mixed regions with pistons/hoppers/crafters/observers/entities: partition
        // automatically so large static logic islands compile to Cranelift native JIT!
        // `HybridTickGraph::compile` enforces vanilla-exact seam parity, O(changed)
        // event-driven seam routing, and <2.5ms rejection of piston-dominated builds.
        let hybrid_res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            HybridTickGraph::compile(&self.sim, DEFAULT_MAX_JIT_NODES)
        }));
        if let Ok(Ok(hybrid)) = hybrid_res {
            let st = hybrid.stats();
            if st.static_nodes >= 256 || (st.static_nodes >= 8 && st.static_nodes >= st.dyn_seeds) {
                self.jit_graph = Some(ActiveJit::Hybrid(Box::new(hybrid)));
                self.jit_dirty = false;
            }
        }
    }

    fn flush_jit_to_sim(&mut self) {
        self.flush_jit_to_sim_filtered(true);
    }

    fn flush_jit_to_sim_filtered(&mut self, sync_wires: bool) {
        if self.jit_dirty || (sync_wires && self.jit_wires_deferred) {
            if let Some(ref mut jit) = self.jit_graph {
                let deferred = jit.sync_to_sim_filtered(&mut self.sim, sync_wires);
                self.jit_wires_deferred = deferred;
                if deferred {
                    self.has_deferred_visual_deltas = true;
                }
            } else {
                self.jit_wires_deferred = false;
            }
            self.jit_dirty = false;
        }
    }

    fn drop_jit(&mut self) {
        if let Some(mut jit) = self.jit_graph.take() {
            jit.hand_over(&mut self.sim);
        }
        self.jit_dirty = false;
        self.jit_wires_deferred = false;
        self.jit_compile_attempted = false;
        self.sim.set_compiled_tick_suppressed(false);
    }

    /// Spawn an entity into a live engine (drops Tier 2 JIT if active).
    /// Returns the native entity ID assigned by `mc-tick`.
    pub fn spawn_entity(&mut self, ent: &SpawnedEntity) -> Result<u32, String> {
        self.drop_jit();
        self.transition_cache.clear();
        Self::spawn_entity_into(&mut self.sim, ent)
    }

    /// Export all live minecart and body positions/velocities as packed 7-tuples:
    /// `[id, x, y, z, vx, vy, vz]` in region-local coordinates.
    pub fn export_entities(&mut self) -> Vec<f64> {
        if self.sim.minecarts().is_empty() && self.sim.entity_bodies().is_empty() {
            return Vec::new();
        }
        self.flush_jit_to_sim();
        let carts = self.sim.minecarts();
        let bodies = self.sim.entity_bodies();
        let mut out = Vec::with_capacity((carts.len() + bodies.len()) * 7);
        for cart in carts {
            if cart.removed {
                continue;
            }
            out.push(f64::from(cart.id));
            out.push(cart.pos[0]);
            out.push(cart.pos[1]);
            out.push(cart.pos[2]);
            out.push(cart.vel[0]);
            out.push(cart.vel[1]);
            out.push(cart.vel[2]);
        }
        for body in bodies {
            if body.is_minecart {
                continue;
            }
            let cx = (body.min[0] + body.max[0]) * 0.5;
            let cy = body.min[1];
            let cz = (body.min[2] + body.max[2]) * 0.5;
            out.push(f64::from(body.id));
            out.push(cx);
            out.push(cy);
            out.push(cz);
            out.push(0.0);
            out.push(0.0);
            out.push(0.0);
        }
        out
    }

    /// Export active in-flight piston moves as packed 8-tuples:
    /// `[lx, ly, lz, moved_state_id, facing_3d_id, extending_01, source_piston_01, progress_milli]`
    /// so Fabric can mirror real `PistonMovingBlockEntity` instances at `<= 2x` / paused
    /// for smooth vanilla & G4mespeed piston animations.
    pub fn export_moving_blocks(&mut self) -> Vec<i32> {
        let moves = self.sim.moving_blocks();
        if moves.is_empty() {
            return Vec::new();
        }
        let tick = self.sim.tick_count();
        let mut out = Vec::with_capacity(moves.len() * 8);
        for mb in moves {
            let facing = if mb.extending {
                mb.travel
            } else {
                mb.travel.opposite()
            };
            let facing_3d = match facing {
                mc_tick::Dir::Down => 0,
                mc_tick::Dir::Up => 1,
                mc_tick::Dir::North => 2,
                mc_tick::Dir::South => 3,
                mc_tick::Dir::West => 4,
                mc_tick::Dir::East => 5,
            };
            let span = mb.lands_on.saturating_sub(mb.started_on).max(1);
            // `sim.tick_count()` has already incremented past the tick the move was
            // started on; subtract 1 so step 0 starts at progress 0.0 and step 1 at 0.5.
            let elapsed = tick.saturating_sub(mb.started_on.saturating_add(1));
            let progress_milli = ((elapsed * 1000) / span).min(1000) as i32;
            out.push(mb.to.x);
            out.push(mb.to.y);
            out.push(mb.to.z);
            out.push(i32::from(mb.state.raw()));
            out.push(facing_3d);
            out.push(i32::from(mb.extending));
            out.push(i32::from(mb.source_piston));
            out.push(progress_milli);
        }
        out
    }

    /// Enable or disable recording of executed vanilla block events for smooth
    /// slow-mo / normal-speed client piston animations.
    pub fn set_record_block_events(&mut self, enabled: bool) {
        if enabled {
            self.transition_cache.note_state_changed();
        }
        self.sim.set_record_block_events(enabled);
    }

    /// Drain recorded executed block events as packed 6-tuples:
    /// `[lx, ly, lz, block_state_id, event_id, param]`.
    pub fn drain_block_events(&mut self) -> Vec<i32> {
        let mut out = Vec::new();
        for ev in self.sim.drain_recorded_block_events() {
            out.push(ev.pos.x);
            out.push(ev.pos.y);
            out.push(ev.pos.z);
            out.push(i32::from(ev.state.raw()));
            out.push(i32::from(ev.id));
            out.push(i32::from(ev.param));
        }
        out
    }

    /// Export entity spawn specs in topological order (vehicles before riders) as
    /// `"id|kind|lx|ly|lz|yaw|vehicleId"` strings so `ServerLevel` can spawn 1:1 visual
    /// mirror entities for `/nuc load`.
    pub fn export_entity_specs(&mut self) -> Vec<String> {
        self.flush_jit_to_sim();
        let mut out = Vec::new();
        for cart in self.sim.minecarts() {
            if cart.removed {
                continue;
            }
            out.push(format!(
                "{}|{}|{:.6}|{:.6}|{:.6}|{:.3}|-1",
                cart.id, cart.kind, cart.pos[0], cart.pos[1], cart.pos[2], cart.yaw
            ));
        }
        // Standing / non-rider bodies first
        for body in self.sim.bodies() {
            if matches!(body.physics, mc_tick::entity::BodyPhysics::Rider { .. }) {
                continue;
            }
            if let Some(p) = self.sim.live_body_position(body) {
                out.push(format!(
                    "{}|{}|{:.6}|{:.6}|{:.6}|0.0|-1",
                    body.id, body.kind, p[0], p[1], p[2]
                ));
            }
        }
        // Riders in spawn order (depth 1 then depth 2)
        for body in self.sim.bodies() {
            if let mc_tick::entity::BodyPhysics::Rider { vehicle, .. } = body.physics {
                if let Some(p) = self.sim.live_body_position(body) {
                    out.push(format!(
                        "{}|{}|{:.6}|{:.6}|{:.6}|0.0|{}",
                        body.id, body.kind, p[0], p[1], p[2], vehicle
                    ));
                }
            }
        }
        out
    }

    pub fn size(&self) -> (i32, i32, i32) {
        self.size
    }

    pub fn build_spawned_confined_mob(
        kind: String,
        pos: [f64; 3],
        egg_lay_time: Option<i32>,
    ) -> SpawnedEntity {
        SpawnedEntity::Body(SpawnedBody {
            egg_lay_time,
            kind,
            pos,
            motion: [0.0, -0.08 * f64::from(0.98_f32), 0.0],
            leashed: false,
            passengers: Vec::new(),
            item_frame: None,
        })
    }

    /// Schedule a pending block tick (e.g. imported from `ServerLevel`).
    pub fn schedule_pending_tick(&mut self, pos: Pos, delay: u64, priority: i32) {
        self.drop_jit();
        self.transition_cache.note_state_changed();
        self.sim
            .schedule_tick(pos, delay.max(1), priority_from_i32(priority));
    }

    /// Export currently pending block ticks as `(local_pos, remaining_delay)` so
    /// unbinding can hand active clocks back to vanilla `ServerLevel`.
    pub fn export_pending_ticks(&mut self) -> Vec<(Pos, u64)> {
        self.flush_jit_to_sim();
        let now = self.sim.tick_count();
        self.sim
            .pending_ticks()
            .into_iter()
            .filter(|&(_, pos)| self.in_bounds(pos))
            .map(|(at, pos)| (pos, at.saturating_sub(now).max(1)))
            .collect()
    }

    /// Toggle Tier 2 Cranelift native JIT compilation on/off.
    pub fn set_jit_enabled(&mut self, enabled: bool) {
        self.jit_enabled = enabled;
        if !enabled {
            self.drop_jit();
        } else {
            self.jit_compile_attempted = false;
            self.try_compile_jit();
        }
    }

    /// Toggle opt-in fast wire-network collapsing on `mc-tick`.
    pub fn set_fast_wire(&mut self, enabled: bool) {
        self.sim.set_fast_wire(enabled);
    }

    /// Enable or disable live debounced autocompile (`Dynamic -> LiveCompiled -> CraneliftJIT / TransitionGraph`).
    pub fn set_autocompile(&mut self, enabled: bool) {
        self.autocompile_enabled = enabled;
        self.edit_quiet_ticks = 0;
        if !enabled {
            self.drop_jit();
            self.transition_cache.clear();
            self.sim.world_mut().set_live_wire_plans(false);
        } else {
            self.sim.world_mut().set_live_wire_plans(true);
            self.jit_compile_attempted = false;
            self.try_compile_jit();
        }
    }

    /// Whether live autocompile is enabled.
    pub fn autocompile_enabled(&self) -> bool {
        self.autocompile_enabled
    }

    /// Save an in-memory snapshot of all blocks, comparators, inventories,
    /// entities, and pending ticks for instant `/nuc rewind`.
    pub fn save_checkpoint(&mut self) -> u64 {
        self.flush_jit_to_sim();
        let tick = self.sim.tick_count();
        self.saved_checkpoint = Some(self.sim.checkpoint());
        tick
    }

    /// Whether a checkpoint has been saved on this region.
    pub fn has_checkpoint(&self) -> bool {
        self.saved_checkpoint.is_some()
    }

    /// Restore the last saved checkpoint (caller should follow with a full sync
    /// drain to push all reverted blocks/comparators/inventories back to `ServerLevel`).
    pub fn restore_checkpoint(&mut self) -> Result<u64, String> {
        let Some(cp) = self.saved_checkpoint.clone() else {
            return Err("no checkpoint saved yet; run /nuc checkpoint first".into());
        };
        self.drop_jit();
        self.transition_cache.note_state_changed();
        self.sim.restore(&cp);
        self.sim.discard_recording();
        self.sim.world_mut().enable_dirty_tracking();
        if self.autocompile_enabled && !self.history.is_recording() {
            self.sim.world_mut().set_live_wire_plans(true);
            self.edit_quiet_ticks = 0;
            self.jit_compile_attempted = false;
            self.try_compile_jit();
        }
        if self.history.is_recording() {
            self.history.seed(&self.sim);
        }
        self.force_full_block_sync = true;
        self.has_deferred_visual_deltas = true;
        self.has_deferred_comp_deltas = true;
        self.flushed_inv_gen = u64::MAX;
        self.has_staged_deltas = false;
        self.retained_dirty_pages.fill(0);
        self.retained_dirty_any = false;
        self.retained_need_full = false;
        if self.activity_tracker.is_enabled() {
            self.activity_tracker.clear();
            self.rebuild_activity_shadow_from_world();
        }
        Ok(self.sim.tick_count())
    }

    /// Enable or disable per-region tick history recording (`capacity == 0` -> default 512, max 4096).
    pub fn set_history_recording(&mut self, enabled: bool, capacity: usize) {
        self.flush_jit_to_sim();
        if enabled {
            self.drop_jit();
        }
        self.history.set_recording(enabled, capacity, &self.sim);
        if !enabled && self.jit_enabled && self.autocompile_enabled {
            self.jit_compile_attempted = false;
        }
    }

    /// Clear all recorded tick history frames on this region.
    pub fn clear_history(&mut self) {
        self.history.clear();
    }

    /// Return tick history metadata: `[recording?1:0, frame_count, cursor_idx, first_sim_tick, last_sim_tick]`.
    pub fn history_info(&self) -> [i64; 5] {
        self.history.info()
    }

    /// Scrub tick history to `target` (relative delta if `relative == true`, else 0-based frame index).
    ///
    /// Restores the exact simulation state (including scheduled ticks, moving pistons,
    /// hopper cooldowns, entities, and RNG state), returns the restored `sim_tick`, and
    /// forces a full sync on the next delta drain so `ServerLevel` updates instantly.
    pub fn scrub_history(&mut self, target: i64, relative: bool) -> Result<i64, String> {
        self.drop_jit();
        self.transition_cache.note_state_changed();
        let restored = self.history.scrub(&mut self.sim, target, relative)?;
        self.sim.discard_recording();
        self.sim.world_mut().enable_dirty_tracking();
        if self.autocompile_enabled && !self.history.is_recording() {
            self.sim.world_mut().set_live_wire_plans(true);
            self.edit_quiet_ticks = 0;
            self.jit_compile_attempted = false;
        }
        self.force_full_block_sync = true;
        self.has_deferred_visual_deltas = true;
        self.has_deferred_comp_deltas = true;
        self.flushed_inv_gen = u64::MAX;
        self.has_staged_deltas = false;
        self.latched_boundary_pulses.clear();
        self.pending_pulse_release.clear();
        Ok(restored)
    }

    /// Set the visual block-class skip mask (`VISUAL_SKIP_*` / `VISUAL_MAP_ONLY`).
    ///
    /// Simulation stays 100% vanilla tick-exact; skipped deltas are deferred until
    /// `force_full_sync` (`/nucleation sync` or `/nucleation unbind`).
    pub fn set_visual_skip_mask(&mut self, mask: u32) {
        let prev = self.visual_skip_mask;
        self.visual_skip_mask = mask;
        // If any previously skipped class was re-enabled, remember to catch up!
        if (prev & !mask) != 0 {
            self.has_deferred_visual_deltas = true;
            self.has_deferred_comp_deltas = true;
        }
        // Entering VISUAL_MAP_ONLY from another mode: resync `column_top_y`
        // against the current simulation world so columns whose surface height
        // changed while VISUAL_MAP_ONLY was inactive are never skipped!
        if (mask & VISUAL_MAP_ONLY) != 0 && (prev & VISUAL_MAP_ONLY) == 0 {
            self.recompute_column_top_y();
        }
    }

    /// Current visual skip mask.
    pub fn visual_skip_mask(&self) -> u32 {
        self.visual_skip_mask
    }

    /// Return the current block-state descriptor strings for indices `from_index..len`.
    pub fn palette_descriptors_since(&self, from_index: usize) -> Vec<String> {
        let reg = self.sim.registry();
        let total = reg.len();
        if from_index >= total {
            return Vec::new();
        }
        let mut out = Vec::with_capacity(total - from_index);
        for i in from_index..total {
            out.push(
                reg.descriptor(StateId(i as u16))
                    .unwrap_or("minecraft:air")
                    .to_string(),
            );
        }
        out
    }

    /// Return newly interned item IDs starting at `from_index`.
    pub fn item_palette_since(&self, from_index: usize) -> Vec<String> {
        if from_index >= self.item_palette.len() {
            return Vec::new();
        }
        self.item_palette[from_index..].to_vec()
    }

    /// Forward a player right-click on a lever, button, or note block inside the region.
    pub fn use_block(&mut self, local_pos: Pos) -> Result<(), String> {
        if !self.in_bounds(local_pos) {
            return Err(format!("pos {local_pos:?} out of region bounds"));
        }
        if self.history.is_recording() {
            self.drop_jit();
            self.history
                .record_input(&self.sim, HistoryInput::UseBlock(local_pos));
            self.sim.use_block(local_pos);
            return Ok(());
        }
        if let Some(ref mut jit) = self.jit_graph {
            match jit {
                ActiveJit::Pure(pure) => {
                    if pure.use_block(local_pos).is_ok() {
                        self.jit_dirty = true;
                        return Ok(());
                    }
                    self.drop_jit();
                }
                ActiveJit::PureCompact { graph, .. } => {
                    if graph.use_block(local_pos).is_ok() {
                        self.jit_dirty = true;
                        return Ok(());
                    }
                    self.drop_jit();
                }
                ActiveJit::Hybrid(hybrid) => {
                    hybrid.use_block(&mut self.sim, local_pos);
                    self.jit_dirty = true;
                    return Ok(());
                }
            }
        }
        self.sim.use_block(local_pos);
        self.transition_cache.note_state_changed();
        Ok(())
    }

    fn rebuild_behaviours_and_physics(&mut self) {
        mc_tick::intern_companions(self.sim.registry_mut());
        let mut table = std::mem::take(self.sim.behaviours_mut());
        mc_tick::register_all_at(self.sim.registry_mut(), &mut table, self.origin);
        *self.sim.behaviours_mut() = table;
        let (solidity, frictions, heights, webs) =
            mc_tick::vanilla::physics_tables(self.sim.registry());
        self.sim
            .set_physics_tables(solidity, frictions, heights, webs);
        let (water_kinds, bubble_kinds) = mc_tick::vanilla::fluid_tables(self.sim.registry());
        self.sim.set_fluid_tables(water_kinds, bubble_kinds);
        let lava = mc_tick::vanilla::lava_table(self.sim.registry());
        self.sim.set_lava_table(lava);
        let (rails, conductors) = mc_tick::vanilla::rail_tables(self.sim.registry());
        self.sim.set_rail_tables(rails, conductors);
        self.refresh_visual_classes();
    }

    fn intern_or_get_state(&mut self, descriptor: &str) -> Result<StateId, String> {
        if let Some(existing) = self.sim.registry().get(descriptor) {
            return Ok(existing);
        }
        let sid = self
            .sim
            .registry_mut()
            .intern(descriptor)
            .map_err(|e| format!("interning `{descriptor}`: {e:?}"))?;
        self.rebuild_behaviours_and_physics();
        Ok(sid)
    }

    fn mark_live_edit_debounce(&mut self) {
        self.drop_jit();
        if self.autocompile_enabled {
            // Stay in instant Dynamic mode while actively building/pasting;
            // auto-promote back to LiveCompiled / CraneliftJIT after ~0.75s quiet.
            self.edit_quiet_ticks = 15;
            self.sim.world_mut().set_live_wire_plans(false);
        }
    }

    /// Forward an external block edit inside the bound region OR on its 2-block
    /// outer boundary halo (`-2..=size+1`).
    pub fn set_block(&mut self, local_pos: Pos, descriptor: &str) -> Result<(), String> {
        if !self.in_halo_bounds(local_pos) {
            return Err(format!("pos {local_pos:?} out of region+halo bounds"));
        }
        let interior = self.in_bounds(local_pos);
        let prev_sid = self.sim.world().get(local_pos);
        let prev_desc = self
            .sim
            .registry()
            .descriptor(prev_sid)
            .unwrap_or("minecraft:air");
        let is_trigger_toggle = is_non_structural_signal_edit(prev_desc, descriptor);
        if interior {
            if is_trigger_toggle {
                self.drop_jit();
                self.transition_cache.note_state_changed();
            } else {
                self.mark_live_edit_debounce();
                self.transition_cache.clear();
            }
        }
        let state = self.intern_or_get_state(descriptor)?;
        if !interior && self.sim.world().get(local_pos) == state {
            return Ok(());
        }
        if !interior {
            // Boundary halo signal toggle: drop Cranelift JIT if active so
            // `sim.place_block` propagates cleanly, but do NOT disable live
            // wire plans, debounce auto-compile, or clear the transition graph!
            self.drop_jit();
            self.transition_cache.note_state_changed();
        }
        if self.history.is_recording() {
            self.history.record_input(
                &self.sim,
                HistoryInput::SetBlock {
                    pos: local_pos,
                    state,
                },
            );
        }
        self.apply_external_block_state(local_pos, descriptor, state);
        Ok(())
    }

    /// Apply a batch of external block edits (e.g. player building, WorldEdit
    /// `//paste`, or vanilla bus signals in the 2-block halo), rebuilding
    /// behaviours & physics tables at most ONCE for the entire batch.
    pub fn set_blocks_batch(
        &mut self,
        coords: &[i32],
        descriptors: &[String],
    ) -> Result<(), String> {
        let n = descriptors.len().min(coords.len() / 3);
        if n == 0 {
            return Ok(());
        }
        let mut any_interior = false;
        let mut any_new = false;
        let mut resolved: Vec<(Pos, StateId, usize)> = Vec::with_capacity(n);
        for i in 0..n {
            let pos = Pos::new(coords[i * 3], coords[i * 3 + 1], coords[i * 3 + 2]);
            if !self.in_halo_bounds(pos) {
                continue;
            }
            if self.in_bounds(pos) {
                any_interior = true;
            }
            let desc = &descriptors[i];
            let sid = if let Some(existing) = self.sim.registry().get(desc) {
                existing
            } else {
                any_new = true;
                self.sim
                    .registry_mut()
                    .intern(desc)
                    .map_err(|e| format!("interning `{desc}`: {e:?}"))?
            };
            resolved.push((pos, sid, i));
        }
        if resolved.is_empty() {
            return Ok(());
        }
        if any_interior {
            let all_interior_triggers = resolved.iter().all(|&(pos, _, i)| {
                if !self.in_bounds(pos) {
                    return true;
                }
                let desc = &descriptors[i];
                let prev_desc = self
                    .sim
                    .registry()
                    .descriptor(self.sim.world().get(pos))
                    .unwrap_or("minecraft:air");
                is_non_structural_signal_edit(prev_desc, desc)
            });
            if all_interior_triggers {
                self.drop_jit();
                self.transition_cache.note_state_changed();
            } else {
                self.mark_live_edit_debounce();
                self.transition_cache.clear();
            }
        } else {
            let any_halo_change = resolved
                .iter()
                .any(|&(pos, sid, _)| self.sim.world().get(pos) != sid);
            if !any_halo_change {
                return Ok(());
            }
            self.drop_jit();
            self.transition_cache.note_state_changed();
        }
        if any_new {
            self.rebuild_behaviours_and_physics();
        }
        for (pos, sid, i) in resolved {
            if !self.in_bounds(pos) && self.sim.world().get(pos) == sid {
                continue;
            }
            if self.history.is_recording() {
                self.history
                    .record_input(&self.sim, HistoryInput::SetBlock { pos, state: sid });
            }
            self.apply_external_block_state(pos, &descriptors[i], sid);
        }
        Ok(())
    }

    /// Apply a batch of engine-originated block mutations (e.g. from `/nuc evolve apply`)
    /// inside the bound region, rebuilding behaviours & physics tables at most ONCE and
    /// leaving `flushed_states` untouched so the next delta drain flushes every mutated
    /// block cleanly back to `ServerLevel`.
    pub fn apply_block_mutations(
        &mut self,
        coords: &[i32],
        descriptors: &[String],
    ) -> Result<usize, String> {
        let n = descriptors.len().min(coords.len() / 3);
        if n == 0 {
            return Ok(0);
        }
        self.flush_jit_to_sim();
        let mut any_new = false;
        let mut resolved: Vec<(Pos, StateId)> = Vec::with_capacity(n);
        for (i, chunk) in coords.as_chunks::<3>().0.iter().take(n).enumerate() {
            let pos = Pos::new(chunk[0], chunk[1], chunk[2]);
            if !self.in_bounds(pos) {
                continue;
            }
            let desc = &descriptors[i];
            let sid = if let Some(existing) = self.sim.registry().get(desc) {
                existing
            } else {
                any_new = true;
                self.sim
                    .registry_mut()
                    .intern(desc)
                    .map_err(|e| format!("interning `{desc}`: {e:?}"))?
            };
            resolved.push((pos, sid));
        }
        if resolved.is_empty() {
            return Ok(0);
        }
        self.mark_live_edit_debounce();
        self.transition_cache.clear();
        if any_new {
            self.rebuild_behaviours_and_physics();
        }
        let applied = resolved.len();
        for (pos, sid) in resolved {
            if self.history.is_recording() {
                self.history
                    .record_input(&self.sim, HistoryInput::SetBlock { pos, state: sid });
            }
            self.sim.place_block(pos, sid);
        }
        self.force_full_block_sync = true;
        self.has_deferred_visual_deltas = true;
        self.has_staged_deltas = false;
        Ok(applied)
    }

    /// Return the current Minecraft block-state descriptor at `local_pos` (flushing JIT first).
    pub fn block_descriptor_at(&mut self, local_pos: Pos) -> String {
        self.flush_jit_to_sim();
        let sid = self.sim.world().get(local_pos);
        self.sim
            .registry()
            .descriptor(sid)
            .unwrap_or("minecraft:air")
            .to_string()
    }

    fn apply_external_block_state(&mut self, local_pos: Pos, descriptor: &str, state: StateId) {
        self.sim.place_block(local_pos, state);

        let block_name = descriptor.split('[').next().unwrap_or(descriptor);
        if self.in_bounds(local_pos) {
            if let Some(slots) = mc_tick::vanilla::container_slots(block_name) {
                if !self.sim.inventories().contains_key(&local_pos) {
                    self.sim
                        .set_inventory(local_pos, Inventory::empty(slots));
                    self.flushed_inventories.insert(local_pos, Vec::new());
                }
                if self.all_container_set.insert(local_pos) {
                    self.all_container_positions.push(local_pos);
                }
                if self.active_container_set.insert(local_pos) {
                    self.active_container_positions.push(local_pos);
                }
            }
            if is_active_item_mover(block_name) {
                for d in [
                    Pos::new(1, 0, 0),
                    Pos::new(-1, 0, 0),
                    Pos::new(0, 1, 0),
                    Pos::new(0, -1, 0),
                    Pos::new(0, 0, 1),
                    Pos::new(0, 0, -1),
                ] {
                    let nb = Pos::new(local_pos.x + d.x, local_pos.y + d.y, local_pos.z + d.z);
                    if self.all_container_set.contains(&nb)
                        && self.active_container_set.insert(nb)
                    {
                        self.active_container_positions.push(nb);
                    }
                }
            }
            self.flushed_states
                .set(local_pos.x, local_pos.y, local_pos.z, state);
            if let Some(ref mut shadow) = self.activity_shadow {
                shadow.set(local_pos.x, local_pos.y, local_pos.z, state);
            }
            self.update_column_top(local_pos.x, local_pos.y, local_pos.z, state);
        } else if is_distance1_halo_bounds(local_pos, self.sim_min, self.sim_max) {
            if let Some(slots) = mc_tick::vanilla::container_slots(block_name) {
                if !self.sim.inventories().contains_key(&local_pos) {
                    self.sim
                        .set_inventory(local_pos, Inventory::empty(slots));
                    self.flushed_inventories.insert(local_pos, Vec::new());
                }
                if self.all_container_set.insert(local_pos) {
                    self.all_container_positions.push(local_pos);
                }
                if self.has_adjacent_interior_mover(local_pos)
                    && self.active_container_set.insert(local_pos)
                {
                    self.active_container_positions.push(local_pos);
                }
            }
        }
    }

    fn has_adjacent_interior_mover(&self, pos: Pos) -> bool {
        let reg = self.sim.registry();
        for d in [
            Pos::new(1, 0, 0),
            Pos::new(-1, 0, 0),
            Pos::new(0, 1, 0),
            Pos::new(0, -1, 0),
            Pos::new(0, 0, 1),
            Pos::new(0, 0, -1),
        ] {
            let nb = Pos::new(pos.x + d.x, pos.y + d.y, pos.z + d.z);
            if !self.in_bounds(nb) {
                continue;
            }
            let sid = self.sim.world().get(nb);
            if let Some(desc) = reg.descriptor(sid) {
                let bname = desc.split('[').next().unwrap_or(desc);
                if is_active_item_mover(bname) {
                    return true;
                }
            }
        }
        false
    }

    #[inline]
    fn is_state_map_opaque(&self, state: StateId) -> bool {
        self.state_map_opaque
            .get(state.raw() as usize)
            .copied()
            .unwrap_or_else(|| {
                let desc = self
                    .sim
                    .registry()
                    .descriptor(state)
                    .unwrap_or("minecraft:air");
                is_map_opaque_block(desc)
            })
    }

    /// Recompute `column_top_y` from the live simulation world for all `(x, z)`
    /// columns inside `(0..sx, 0..sy, 0..sz)`.
    fn recompute_column_top_y(&mut self) {
        self.refresh_visual_classes();
        self.column_top_y.fill(-1);
        let (sx, sy, sz) = self.size;
        if sx <= 0 || sy <= 0 || sz <= 0 {
            return;
        }
        let world = self.sim.world();
        let wb = world.bounds();
        let states = world.states_slice();
        let (wx, _, wz) = wb.size();
        let w_row = wx as usize;
        let w_layer = w_row * (wz as usize);
        let row_len = sx as usize;
        let y_lo = 0.max(wb.min.y);
        let y_hi = (sy - 1).min(wb.max.y);
        let z_lo = 0.max(wb.min.z);
        let z_hi = (sz - 1).min(wb.max.z);
        let x_lo = 0.max(wb.min.x);
        let x_hi = (sx - 1).min(wb.max.x);
        if y_lo > y_hi || z_lo > z_hi || x_lo > x_hi {
            return;
        }
        let opaque = &self.state_map_opaque;
        for y in (y_lo..=y_hi).rev() {
            let y_base = ((y - wb.min.y) as usize) * w_layer;
            for z in z_lo..=z_hi {
                let src_row = y_base + ((z - wb.min.z) as usize) * w_row;
                let dst_row = (z as usize) * row_len;
                for x in x_lo..=x_hi {
                    if self.column_top_y[dst_row + (x as usize)] >= 0 {
                        continue;
                    }
                    let s = states[src_row + ((x - wb.min.x) as usize)];
                    if s != StateId::AIR
                        && opaque.get(s.raw() as usize).copied().unwrap_or(true)
                    {
                        self.column_top_y[dst_row + (x as usize)] = y;
                    }
                }
            }
        }
    }

    /// Update `column_top_y` for `(x, y, z) -> new_state`.
    /// When the previous top map-opaque block at `old_top == y` becomes
    /// non-opaque, returns `Some((old_top, next_top))` where `next_top` is the
    /// newly exposed highest map-opaque `y` below `old_top` (or `-1` if none).
    #[inline]
    fn update_column_top(
        &mut self,
        x: i32,
        y: i32,
        z: i32,
        new_state: StateId,
    ) -> Option<(i32, i32)> {
        if x < 0 || x >= self.size.0 || z < 0 || z >= self.size.2 {
            return None;
        }
        let sx = self.size.0 as usize;
        let col_idx = (z as usize) * sx + (x as usize);
        let cur_top = self.column_top_y[col_idx];
        if self.is_state_map_opaque(new_state) {
            if y > cur_top {
                self.column_top_y[col_idx] = y;
            }
            None
        } else if y == cur_top {
            let mut next_top = -1i32;
            let world = self.sim.world();
            let wb = world.bounds();
            let states = world.states_slice();
            let (wx, _, wz) = wb.size();
            let layer = (wx as usize) * (wz as usize);
            if y > 0 && x >= wb.min.x && x <= wb.max.x && z >= wb.min.z && z <= wb.max.z {
                let top_y = (y - 1).min(wb.max.y);
                let bot_y = 0i32.max(wb.min.y);
                if top_y >= bot_y {
                    let rx = (x - wb.min.x) as usize;
                    let rz = (z - wb.min.z) as usize;
                    let mut idx =
                        ((top_y - wb.min.y) as usize) * layer + rz * (wx as usize) + rx;
                    let mut yy = top_y;
                    loop {
                        let s = states[idx];
                        if s != StateId::AIR && self.is_state_map_opaque(s) {
                            next_top = yy;
                            break;
                        }
                        if yy == bot_y {
                            break;
                        }
                        yy -= 1;
                        idx -= layer;
                    }
                }
            }
            self.column_top_y[col_idx] = next_top;
            Some((cur_top, next_top))
        } else {
            None
        }
    }

    /// When `VISUAL_MAP_ONLY` lowers a column's `column_top_y` from `old_top`
    /// to `next_top`, clear any stale map-opaque blocks still lingering in
    /// `flushed_states` strictly between `(next_top, old_top)` (e.g. when two
    /// stacked opaque layers both slid away in one multi-tick batch) and emit
    /// the newly exposed `next_top` block if its flushed state is stale.
    #[inline]
    fn emit_exposed_column_surface(
        &mut self,
        x: i32,
        z: i32,
        old_top: i32,
        next_top: i32,
        out: &mut Vec<i32>,
    ) {
        let clear_from = (next_top + 1).max(0);
        for yy in clear_from..old_top {
            let flushed = self.flushed_states.get(x, yy, z);
            if flushed != StateId::AIR && self.is_state_map_opaque(flushed) {
                let live = self.sim.world().get(Pos::new(x, yy, z));
                if live != flushed {
                    self.flushed_states.set(x, yy, z, live);
                    out.push(x);
                    out.push(yy);
                    out.push(z);
                    out.push(i32::from(live.raw()));
                }
            }
        }
        if next_top >= 0 {
            let es = self.sim.world().get(Pos::new(x, next_top, z));
            if es != self.flushed_states.get(x, next_top, z) {
                self.flushed_states.set(x, next_top, z, es);
                out.push(x);
                out.push(next_top);
                out.push(z);
                out.push(i32::from(es.raw()));
            }
        }
    }

    /// Sync a player-modified or external-halo container (barrel, chest, hopper,
    /// crafter, dropper) from `ServerLevel` into native state.
    pub fn sync_container(
        &mut self,
        local_pos: Pos,
        block_name: &str,
        stacks: Vec<ItemStack>,
        blocked_slots: u16,
    ) -> Result<(), String> {
        if !self.in_halo_bounds(local_pos) {
            return Err(format!("pos {local_pos:?} out of region+halo bounds"));
        }
        let Some(slots) = mc_tick::vanilla::container_slots(block_name) else {
            return Ok(());
        };
        self.drop_jit();
        self.transition_cache.note_state_changed();
        let interior = self.in_bounds(local_pos);
        let halo_face = !interior && is_distance1_halo_bounds(local_pos, self.sim_min, self.sim_max);
        if interior || halo_face {
            for stack in &stacks {
                self.intern_item_id(&stack.id);
            }
        }
        let was_clean = self.sim.world().inv_gen() == self.flushed_inv_gen;
        let inv = Inventory {
            slots,
            stacks: stacks.clone(),
            blocked_slots,
        };
        if self.history.is_recording() {
            self.history.record_input(
                &self.sim,
                HistoryInput::SyncContainer {
                    pos: local_pos,
                    inventory: inv.clone(),
                },
            );
        }
        self.sim.set_inventory(local_pos, inv);
        if interior {
            self.flushed_inventories.insert(local_pos, stacks);
            if was_clean {
                self.flushed_inv_gen = self.sim.world().inv_gen();
            }
            if self.all_container_set.insert(local_pos) {
                self.all_container_positions.push(local_pos);
            }
            if self.active_container_set.insert(local_pos) {
                self.active_container_positions.push(local_pos);
            }
        } else if halo_face {
            self.flushed_inventories.insert(local_pos, stacks);
            if was_clean {
                self.flushed_inv_gen = self.sim.world().inv_gen();
            }
            if self.all_container_set.insert(local_pos) {
                self.all_container_positions.push(local_pos);
            }
            if self.has_adjacent_interior_mover(local_pos)
                && self.active_container_set.insert(local_pos)
            {
                self.active_container_positions.push(local_pos);
            }
        } else if was_clean {
            self.flushed_inv_gen = self.sim.world().inv_gen();
        }
        self.sim.notify_comparator_output_changed(local_pos);
        Ok(())
    }

    /// Enable or disable outgoing boundary pulse stretching for fast (`> 20 TPS`) regions.
    pub fn set_pulse_stretch(&mut self, enabled: bool) {
        self.pulse_stretch = enabled;
        if enabled {
            self.drop_jit();
        } else {
            self.latched_boundary_pulses.clear();
            self.pending_pulse_release.clear();
        }
    }

    pub fn pulse_stretch(&self) -> bool {
        self.pulse_stretch
    }

    /// Enable or disable opt-in 3D wavefront / heatmap activity tracking.
    /// When disabled (default), incurs zero CPU or memory overhead.
    pub fn set_activity_tracking(&mut self, enabled: bool) {
        if self.activity_tracker.is_enabled() == enabled {
            return;
        }
        if enabled {
            self.drop_jit();
            self.activity_shadow = Some(self.flushed_states.clone());
            self.activity_tracker.set_enabled(true);
            // Sync any pre-existing dirty pages into the shadow without emitting
            // false-positive activity events for blocks that changed before enable.
            self.sample_activity_dirty_pages(false);
        } else {
            self.activity_tracker.set_enabled(false);
            self.activity_shadow = None;
            self.activity_pages_scratch.clear();
            self.activity_pages_scratch.shrink_to_fit();
            self.jit_compile_attempted = false;
        }
    }

    /// Returns whether opt-in 3D activity/wavefront tracking is currently enabled.
    pub fn activity_tracking(&self) -> bool {
        self.activity_tracker.is_enabled()
    }

    /// Export up to `max_voxels` active interior cells as packed
    /// `[lx, ly, lz, intensity_0_to_255, ...]` (`mode`: 0 = wavefront, 1 = heatmap).
    pub fn fetch_activity_voxels(&mut self, mode: u8, max_voxels: usize) -> Vec<i32> {
        if !self.activity_tracker.is_enabled() {
            return Vec::new();
        }
        self.flush_jit_to_sim();
        let tick = self.sim.tick_count();
        self.activity_tracker
            .export_activity_voxels(mode, max_voxels, tick)
    }

    fn rebuild_activity_shadow_from_world(&mut self) {
        let (sx, sy, sz) = self.size;
        let mut shadow = SparseFlushedStates::new(sx, sy, sz);
        for y in 0..sy {
            for z in 0..sz {
                for x in 0..sx {
                    let s = self.sim.world().get(Pos::new(x, y, z));
                    if s != StateId::AIR {
                        shadow.set(x, y, z, s);
                    }
                }
            }
        }
        self.activity_shadow = Some(shadow);
    }

    /// Drain dirty 256-cell pages from `sim.world()` to record per-tick interior
    /// block transitions into `activity_tracker`, retaining every drained page so
    /// `drain_block_deltas_into` stays 100% lossless.
    fn sample_activity_dirty_pages(&mut self, record_events: bool) {
        if !self.activity_tracker.is_enabled() {
            return;
        }
        let Some(mut shadow) = self.activity_shadow.take() else {
            return;
        };
        let tick = self.sim.tick_count();
        let mut pages = std::mem::take(&mut self.activity_pages_scratch);
        pages.clear();
        let need_full = self.sim.drain_dirty_pages(|p| pages.push(p));
        let sim_min = self.sim_min;
        let sim_max = self.sim_max;

        if need_full {
            self.retained_need_full = true;
            for y in sim_min.y..=sim_max.y {
                let sy_i = y >> 4;
                for z in sim_min.z..=sim_max.z {
                    let sz_i = z >> 4;
                    let mut x = sim_min.x;
                    while x <= sim_max.x {
                        let sx_i = x >> 4;
                        let sec_end = ((sx_i + 1) << 4) - 1;
                        let x_end = sec_end.min(sim_max.x) + 1;
                        let span = (x_end - x) as usize;
                        let mut buf = [StateId::AIR; 16];
                        let all_air = if let Some(slice) =
                            self.sim.world().row_slice(x, y, z, span)
                        {
                            buf[..span].copy_from_slice(slice);
                            slice.iter().all(|&s| s == StateId::AIR)
                        } else {
                            let mut air = true;
                            for (dx, slot) in buf.iter_mut().enumerate().take(span) {
                                let s = self.sim.world().get(Pos::new(x + dx as i32, y, z));
                                *slot = s;
                                if s != StateId::AIR {
                                    air = false;
                                }
                            }
                            air
                        };
                        if !shadow.has_section_key(sx_i, sy_i, sz_i) && all_air {
                            x = x_end;
                            continue;
                        }
                        for (dx, &cur) in buf[..span].iter().enumerate() {
                            let cx = x + dx as i32;
                            if cur != shadow.get(cx, y, z) {
                                shadow.set(cx, y, z, cur);
                                if record_events {
                                    self.activity_tracker
                                        .record_change(Pos::new(cx, y, z), tick);
                                }
                            }
                        }
                        x = x_end;
                    }
                }
            }
        } else if !pages.is_empty() {
            let states = self.sim.world().states_slice();
            let total_states = states.len();
            let w_bounds = self.sim.world().bounds();
            let (wx_len, _, wz_len) = w_bounds.size();
            let w_row = wx_len as usize;
            let w_layer = w_row * (wz_len as usize);

            for &page in &pages {
                let word = page >> 6;
                if word >= self.retained_dirty_pages.len() {
                    self.retained_dirty_pages.resize(word + 1, 0);
                }
                self.retained_dirty_pages[word] |= 1u64 << (page & 63);
                self.retained_dirty_any = true;
                let start = page << 8;
                let end = (start + 256).min(total_states);
                if start >= end {
                    continue;
                }
                let mut wi = start;
                let mut wy_idx = wi / w_layer;
                let rem = wi - wy_idx * w_layer;
                let mut wz_idx = rem / w_row;
                let mut wx_idx = rem - wz_idx * w_row;

                while wi < end {
                    let x = w_bounds.min.x + wx_idx as i32;
                    let y = w_bounds.min.y + wy_idx as i32;
                    let z = w_bounds.min.z + wz_idx as i32;
                    if x >= sim_min.x
                        && x <= sim_max.x
                        && y >= sim_min.y
                        && y <= sim_max.y
                        && z >= sim_min.z
                        && z <= sim_max.z
                    {
                        let cur = states[wi];
                        if cur != shadow.get(x, y, z) {
                            shadow.set(x, y, z, cur);
                            if record_events {
                                self.activity_tracker.record_change(Pos::new(x, y, z), tick);
                            }
                        }
                    }
                    wi += 1;
                    wx_idx += 1;
                    if wx_idx == w_row {
                        wx_idx = 0;
                        wz_idx += 1;
                        if wz_idx == wz_len as usize {
                            wz_idx = 0;
                            wy_idx += 1;
                        }
                    }
                }
            }
        }

        self.activity_pages_scratch = pages;
        self.activity_shadow = Some(shadow);
    }

    #[inline]
    fn is_boundary_face(&self, pos: Pos) -> bool {
        self.in_bounds(pos)
            && (pos.x == self.sim_min.x
                || pos.x == self.sim_max.x
                || pos.y == self.sim_min.y
                || pos.y == self.sim_max.y
                || pos.z == self.sim_min.z
                || pos.z == self.sim_max.z)
    }

    #[inline]
    fn is_redstone_pulse_active(&self, pos: Pos, sid: StateId) -> bool {
        let code = self
            .state_probe_signal
            .get(sid.raw() as usize)
            .copied()
            .unwrap_or(0);
        if (1..=15).contains(&code) {
            return true;
        }
        if code == PROBE_SIG_COMPARATOR {
            return self.sim.comparator_outputs().get(&pos).copied().unwrap_or(0) > 0;
        }
        false
    }

    /// Scan boundary-face cells for active redstone states and latch them for
    /// outgoing pulse stretching when stepping fast (`> 20 TPS`) regions.
    fn capture_boundary_pulses(&mut self) {
        self.refresh_visual_classes();
        let (sx, sy, sz) = self.size;
        let mut record = |pos: Pos| {
            let sid = self.sim.world().get(pos);
            if sid != StateId::AIR && self.is_redstone_pulse_active(pos, sid) {
                self.latched_boundary_pulses.insert(pos, sid);
            }
        };
        for y in 0..sy {
            for z in 0..sz {
                record(Pos::new(0, y, z));
                if sx > 1 {
                    record(Pos::new(sx - 1, y, z));
                }
            }
        }
        for y in 0..sy {
            for x in 1..(sx - 1).max(1) {
                record(Pos::new(x, y, 0));
                if sz > 1 {
                    record(Pos::new(x, y, sz - 1));
                }
            }
        }
        for z in 1..(sz - 1).max(1) {
            for x in 1..(sx - 1).max(1) {
                record(Pos::new(x, 0, z));
                if sy > 1 {
                    record(Pos::new(x, sy - 1, z));
                }
            }
        }
    }

    /// Drain item entities that crossed outside the region bounds so the host
    /// server (or an adjacent region) can spawn them seamlessly.
    /// Format per entry: `"itemId|count|lx|ly|lz|vx|vy|vz|age|pickupDelay"`.
    pub fn drain_exited_items(&mut self) -> Vec<String> {
        let exited = self.sim.take_exited_item_entities();
        if exited.is_empty() {
            return Vec::new();
        }
        exited
            .into_iter()
            .map(|it| {
                format!(
                    "{}|{}|{:.9}|{:.9}|{:.9}|{:.9}|{:.9}|{:.9}|{}|{}",
                    it.item_id,
                    it.count,
                    it.pos[0],
                    it.pos[1],
                    it.pos[2],
                    it.vel[0],
                    it.vel[1],
                    it.vel[2],
                    it.age,
                    it.pickup_delay,
                )
            })
            .collect()
    }

    /// Export all currently live native item entities (used on `/nuc unbind` so
    /// in-flight items are handed back cleanly to vanilla `ServerLevel`).
    pub fn export_all_items(&mut self) -> Vec<String> {
        self.flush_jit_to_sim();
        self.sim
            .export_all_item_entities()
            .into_iter()
            .map(|it| {
                format!(
                    "{}|{}|{:.9}|{:.9}|{:.9}|{:.9}|{:.9}|{:.9}|{}|{}",
                    it.item_id,
                    it.count,
                    it.pos[0],
                    it.pos[1],
                    it.pos[2],
                    it.vel[0],
                    it.vel[1],
                    it.vel[2],
                    it.age,
                    it.pickup_delay,
                )
            })
            .collect()
    }

    /// Drain minecarts that rolled outside the region bounds so the host server
    /// can release ownership and resume vanilla rail physics seamlessly.
    /// Format per entry: `"id|lx|ly|lz|vx|vy|vz|yaw|slot:count:itemId,..."`.
    pub fn drain_exited_minecarts(&mut self) -> Vec<String> {
        let exited = self.sim.take_exited_minecarts();
        if exited.is_empty() {
            return Vec::new();
        }
        exited
            .into_iter()
            .map(|c| {
                let inv_str = c
                    .inventory
                    .iter()
                    .map(|s| format!("{}:{}:{}", s.slot, s.count, s.id))
                    .collect::<Vec<_>>()
                    .join(",");
                format!(
                    "{}|{:.9}|{:.9}|{:.9}|{:.9}|{:.9}|{:.9}|{:.3}|{}",
                    c.id,
                    c.pos[0],
                    c.pos[1],
                    c.pos[2],
                    c.vel[0],
                    c.vel[1],
                    c.vel[2],
                    c.yaw,
                    inv_str
                )
            })
            .collect()
    }

    /// Drain airborne arrows that flew outside the region bounds (or struck a
    /// host-owned halo block) so the host server or an adjacent region can
    /// resume vanilla flight and target-block impacts seamlessly.
    /// Format per entry: `"id|lx|ly|lz|vx|vy|vz|pickup|damage|hasOwner|u0|u1|u2|u3"`.
    pub fn drain_exited_arrows(&mut self) -> Vec<String> {
        let exited = self.sim.take_exited_arrows();
        if exited.is_empty() {
            return Vec::new();
        }
        exited
            .into_iter()
            .map(|a| {
                let (has_owner, u) = match a.owner {
                    Some(u) => (1, u),
                    None => (0, [0; 4]),
                };
                format!(
                    "{}|{:.9}|{:.9}|{:.9}|{:.9}|{:.9}|{:.9}|{}|{:.6}|{}|{}|{}|{}|{}",
                    a.id,
                    a.pos[0],
                    a.pos[1],
                    a.pos[2],
                    a.vel[0],
                    a.vel[1],
                    a.vel[2],
                    a.pickup,
                    a.damage,
                    has_owner,
                    u[0],
                    u[1],
                    u[2],
                    u[3],
                )
            })
            .collect()
    }

    /// Update a player's look vector `(yaw, pitch)` for `AIM_DEFLECT`.
    pub fn set_player_look(&mut self, uuid: [i32; 4], yaw: f32, pitch: f32) {
        self.sim.set_player_look(uuid, yaw, pitch);
    }

    /// Update a player's position and look vector in local coordinates.
    pub fn set_player(&mut self, uuid: [i32; 4], pos: [f64; 3], yaw: f32, pitch: f32) {
        self.sim.set_player(uuid, pos, yaw, pitch);
    }

    /// Advance the region by up to `ticks` game ticks (optionally stopping early on quiescence).
    pub fn step(&mut self, ticks: u64, stop_on_quiescent: bool) -> StepStats {
        let t0 = Instant::now();

        if ticks == 0 {
            let tier = if self.jit_graph.is_some() {
                ExecutionTier::CraneliftJit
            } else if self.sim.compiled_tick_active() {
                ExecutionTier::LiveCompiled
            } else if self.last_tier == ExecutionTier::TransitionGraph
                && self.transition_cache.stats().hits > 0
                && self.transition_cache.edge_count() > 0
            {
                ExecutionTier::TransitionGraph
            } else {
                ExecutionTier::Dynamic
            };
            let total_ticks = self
                .jit_graph
                .as_ref()
                .map_or_else(|| self.sim.tick_count(), ActiveJit::tick_count);
            let jit_code_bytes = self
                .jit_graph
                .as_ref()
                .map_or(0, |j| j.code_bytes() as u64);
            return StepStats {
                ticks_run: 0,
                stop_reason: 0,
                tier: tier as u8,
                compiled_compiles: self.sim.compiled_tick_compiles(),
                jit_code_bytes,
                elapsed_ns: 0,
                total_ticks,
            };
        }

        if self.edit_quiet_ticks > 0 {
            let dec = ticks.min(u64::from(u32::MAX)) as u32;
            self.edit_quiet_ticks = self.edit_quiet_ticks.saturating_sub(dec);
            if self.edit_quiet_ticks == 0 && self.autocompile_enabled {
                self.sim.world_mut().set_live_wire_plans(true);
                self.jit_compile_attempted = false;
            }
        }

        if self.autocompile_enabled
            && self.edit_quiet_ticks == 0
            && self.jit_enabled
            && self.probes.is_empty()
            && !self.history.is_recording()
            && !self.activity_tracker.is_enabled()
            && self.jit_graph.is_none()
        {
            self.try_compile_jit();
        }

        if let Some(ref mut jit) = self.jit_graph {
            if self.probes.is_empty()
                && !self.history.is_recording()
                && !self.activity_tracker.is_enabled()
            {
                match jit {
                    ActiveJit::Pure(pure) => {
                        let (ticks_run, stop_reason) = if stop_on_quiescent {
                            let ran = pure.run_until_quiescent(ticks);
                            let reason = if pure.is_quiescent() { 1 } else { 2 };
                            (ran, reason)
                        } else {
                            pure.run(ticks);
                            (ticks, 0)
                        };
                        if ticks_run > 0 {
                            self.jit_dirty = true;
                        }
                        self.last_tier = ExecutionTier::CraneliftJit;
                        let elapsed_ns = t0.elapsed().as_nanos().min(u64::MAX as u128) as u64;
                        return StepStats {
                            ticks_run,
                            stop_reason,
                            tier: ExecutionTier::CraneliftJit as u8,
                            compiled_compiles: self.sim.compiled_tick_compiles(),
                            jit_code_bytes: pure.code_bytes() as u64,
                            elapsed_ns,
                            total_ticks: pure.tick_count(),
                        };
                    }
                    ActiveJit::PureCompact { graph, .. } => {
                        let (ticks_run, stop_reason) = if stop_on_quiescent {
                            let ran = graph.run_until_quiescent(ticks);
                            let reason = if graph.is_quiescent() { 1 } else { 2 };
                            (ran, reason)
                        } else {
                            graph.run(ticks);
                            (ticks, 0)
                        };
                        if ticks_run > 0 {
                            self.jit_dirty = true;
                        }
                        self.last_tier = ExecutionTier::CraneliftJit;
                        let elapsed_ns = t0.elapsed().as_nanos().min(u64::MAX as u128) as u64;
                        return StepStats {
                            ticks_run,
                            stop_reason,
                            tier: ExecutionTier::CraneliftJit as u8,
                            compiled_compiles: self.sim.compiled_tick_compiles(),
                            jit_code_bytes: 0,
                            elapsed_ns,
                            total_ticks: graph.tick_count(),
                        };
                    }
                    ActiveJit::Hybrid(hybrid) => {
                        let outcome = hybrid.run_sim(&mut self.sim, ticks, stop_on_quiescent);
                        match outcome {
                            HybridStepOutcome::Completed(ran) => {
                                if ran > 0 {
                                    self.jit_dirty = true;
                                }
                                self.last_tier = ExecutionTier::CraneliftJit;
                                let elapsed_ns =
                                    t0.elapsed().as_nanos().min(u64::MAX as u128) as u64;
                                return StepStats {
                                    ticks_run: ran,
                                    stop_reason: 0,
                                    tier: ExecutionTier::CraneliftJit as u8,
                                    compiled_compiles: self.sim.compiled_tick_compiles(),
                                    jit_code_bytes: hybrid.code_bytes() as u64,
                                    elapsed_ns,
                                    total_ticks: hybrid.tick_count(),
                                };
                            }
                            HybridStepOutcome::Quiescent(ran) => {
                                if ran > 0 {
                                    self.jit_dirty = true;
                                }
                                self.last_tier = ExecutionTier::CraneliftJit;
                                let elapsed_ns =
                                    t0.elapsed().as_nanos().min(u64::MAX as u128) as u64;
                                return StepStats {
                                    ticks_run: ran,
                                    stop_reason: 1,
                                    tier: ExecutionTier::CraneliftJit as u8,
                                    compiled_compiles: self.sim.compiled_tick_compiles(),
                                    jit_code_bytes: hybrid.code_bytes() as u64,
                                    elapsed_ns,
                                    total_ticks: hybrid.tick_count(),
                                };
                            }
                            HybridStepOutcome::Bailed(_ran) => {
                                // Static state already synced into `self.sim`; drop hybrid JIT cleanly.
                                self.jit_graph = None;
                                self.jit_dirty = false;
                            }
                        }
                    }
                }
            } else {
                // When logic-analyzer probes are attached, flush JIT back so every tick
                // is sampled at exact 1-tick resolution across all unlimited channels.
                self.flush_jit_to_sim();
            }
        }

        let start_tick = self.sim.tick_count();
        let recording = self.history.is_recording();
        if recording {
            self.history.prepare_for_step(&self.sim);
        }
        let track_activity = self.activity_tracker.is_enabled();
        let need_per_tick = !self.probes.is_empty() || self.pulse_stretch || recording;
        if self.autocompile_enabled
            && self.edit_quiet_ticks == 0
            && !need_per_tick
            && !track_activity
            && !self.sim.compiled_tick_active()
            && !self.sim.compiled_tick_rejected()
        {
            // Eagerly classify whether this build compiles into Tier 1 (`LiveCompiled`)
            // or is piston/dynamic-dominated (`compiled_tick_rejected`), so repeating
            // piston contraptions silently start learning Tier 3 (`TransitionGraph`)
            // on their very first cycle!
            self.sim.probe_compiled_tick();
        }
        let mut hit_breakpoint = false;
        let mut transition_hit = false;
        // Keep silent Tier 3 TransitionCache to <= 4M-cell regions (covers giant
        // piston doors like door4/door7/door8 at 6M-38M TPS while guaranteeing 0 MB
        // dense snapshot RAM and 0 ms miss-scan overhead on 62M-cell mega-builds).
        let sim_vol = self.sim.world().raw_states().len();
        let allow_transition_cache = sim_vol <= 4_000_000;
        let reason = if !need_per_tick
            && !track_activity
            && self.autocompile_enabled
            && self.edit_quiet_ticks == 0
            && allow_transition_cache
            && self.sim.compiled_tick_rejected()
        {
            let (r, hit) = self.transition_cache.advance_until(
                &mut self.sim,
                mc_tick::sim::TransitionAction::None,
                ticks,
                stop_on_quiescent,
            );
            transition_hit = hit;
            r
        } else if !need_per_tick && !track_activity {
            if stop_on_quiescent {
                self.sim.run_until_quiescent(ticks)
            } else {
                self.sim.run(ticks)
            }
        } else if !need_per_tick && track_activity && ticks > 128 {
            // Large warp batch while activity tracking is enabled: run the bulk
            // at full compiled speed, then sample the final 32 ticks per-tick so
            // both heatmaps and trailing wavefronts stay crisp without slowing warps.
            let fast = ticks - 32;
            let mut last = if stop_on_quiescent {
                self.sim.run_until_quiescent(fast)
            } else {
                self.sim.run(fast)
            };
            self.sample_activity_dirty_pages(true);
            if matches!(last, StopReason::Completed) {
                for _ in 0..32 {
                    last = self.sim.step();
                    self.sample_activity_dirty_pages(true);
                    if matches!(last, StopReason::Unsupported | StopReason::EventChainLimit) {
                        break;
                    }
                    if stop_on_quiescent && self.sim.is_quiescent() {
                        last = StopReason::Quiescent;
                        break;
                    }
                }
            }
            last
        } else {
            let mut last = StopReason::Completed;
            for _ in 0..ticks {
                let tick_before = self.sim.tick_count();
                last = self.sim.step();
                if recording && self.sim.tick_count() > tick_before {
                    self.history.record_tick(&self.sim);
                }
                if !self.probes.is_empty() && self.sample_all_probes() {
                    hit_breakpoint = true;
                    break;
                }
                if self.pulse_stretch {
                    self.capture_boundary_pulses();
                }
                if track_activity {
                    self.sample_activity_dirty_pages(true);
                }
                if matches!(last, StopReason::Unsupported | StopReason::EventChainLimit) {
                    break;
                }
                if stop_on_quiescent && self.sim.is_quiescent() {
                    last = StopReason::Quiescent;
                    break;
                }
            }
            last
        };
        let ticks_run = self.sim.tick_count().saturating_sub(start_tick);

        let tier = if transition_hit {
            ExecutionTier::TransitionGraph
        } else if self.sim.compiled_tick_active() {
            ExecutionTier::LiveCompiled
        } else {
            ExecutionTier::Dynamic
        };
        self.last_tier = tier;
        let stop_reason = if hit_breakpoint {
            5
        } else {
            match reason {
                StopReason::Completed => 0,
                StopReason::Quiescent => 1,
                StopReason::BudgetExhausted => 2,
                StopReason::EventChainLimit => 3,
                StopReason::Unsupported => 4,
            }
        };
        let elapsed_ns = t0.elapsed().as_nanos().min(u64::MAX as u128) as u64;
        StepStats {
            ticks_run,
            stop_reason,
            tier: tier as u8,
            compiled_compiles: self.sim.compiled_tick_compiles(),
            jit_code_bytes: 0,
            elapsed_ns,
            total_ticks: self.sim.tick_count(),
        }
    }

    /// Compute and drain net changed blocks since the last flush as packed
    /// `[lx, ly, lz, state_id_raw, ...]`.
    pub fn drain_block_deltas(&mut self) -> Vec<i32> {
        let mut out = Vec::new();
        self.drain_block_deltas_into(&mut out, false);
        out
    }

    #[inline]
    fn should_skip_visual(
        &self,
        x: i32,
        y: i32,
        z: i32,
        prev: StateId,
        cur: StateId,
        mask: u32,
    ) -> bool {
        if mask == 0 {
            return false;
        }
        // Never skip outer boundary faces so signals crossing out to vanilla always fire.
        if x == self.sim_min.x
            || x == self.sim_max.x
            || y == self.sim_min.y
            || y == self.sim_max.y
            || z == self.sim_min.z
            || z == self.sim_max.z
        {
            return false;
        }
        let cur_cls = self
            .state_visual_class
            .get(cur.raw() as usize)
            .copied()
            .unwrap_or(0);
        if (mask & VISUAL_MAP_ONLY) != 0 {
            if (cur_cls & CLASS_INTERACTIVE) != 0 {
                return false;
            }
            if x < 0 || x >= self.size.0 || z < 0 || z >= self.size.2 {
                return false;
            }
            let top = self.column_top_y[(z as usize) * (self.size.0 as usize) + (x as usize)];
            if y < top {
                return true;
            }
            // Skip MapColor.NONE blocks (overhead redstone dust, repeaters, glass)
            // toggling strictly above the map-visible pixel surface.
            if y > top && !self.is_state_map_opaque(cur) && !self.is_state_map_opaque(prev) {
                return true;
            }
            return false;
        }
        // Only skip property-only transitions of the same block (e.g. redstone_wire
        // power=0..15). If a piston moves/breaks dust or a block type changes, flush it!
        (cur_cls & (mask as u8)) != 0 && self.sim.registry().same_block(cur, prev)
    }

    fn drain_block_deltas_into(&mut self, out: &mut Vec<i32>, force_full_sync: bool) {
        let forced_full = std::mem::take(&mut self.force_full_block_sync);
        let effective_mask = if force_full_sync || forced_full {
            0
        } else {
            self.visual_skip_mask
        };
        let sync_wires = force_full_sync
            || forced_full
            || (effective_mask & (VISUAL_SKIP_WIRE | VISUAL_MAP_ONLY)) == 0;
        self.flush_jit_to_sim_filtered(sync_wires);
        self.refresh_visual_classes();

        let mut pages = std::mem::take(&mut self.dirty_pages_scratch);
        pages.clear();
        let mut need_full = self.sim.drain_dirty_pages(|p| pages.push(p));
        if self.retained_need_full {
            need_full = true;
            self.retained_need_full = false;
        }
        if self.retained_dirty_any {
            let mut has_new = false;
            for &p in &pages {
                let w = p >> 6;
                if w >= self.retained_dirty_pages.len() {
                    self.retained_dirty_pages.resize(w + 1, 0);
                }
                self.retained_dirty_pages[w] |= 1u64 << (p & 63);
                has_new = true;
            }
            pages.clear();
            let _ = has_new;
            for (wi, word) in self.retained_dirty_pages.iter_mut().enumerate() {
                let mut w = *word;
                if w == 0 {
                    continue;
                }
                *word = 0;
                let base = wi << 6;
                while w != 0 {
                    let tz = w.trailing_zeros() as usize;
                    pages.push(base + tz);
                    w &= w - 1;
                }
            }
            self.retained_dirty_any = false;
        }
        let track_activity = self.activity_tracker.is_enabled() && !force_full_sync;
        let activity_tick = if track_activity {
            self.sim.tick_count()
        } else {
            0
        };

        let do_full = force_full_sync
            || forced_full
            || need_full
            || (effective_mask == 0 && self.has_deferred_visual_deltas);

        let sim_min = self.sim_min;
        let sim_max = self.sim_max;
        let mut act_bounds: Option<(Pos, Pos)> = None;
        let record_act = |ab: &mut Option<(Pos, Pos)>, x: i32, y: i32, z: i32, cur: StateId, is_fluid: &[bool]| {
            if cur != StateId::AIR && !is_fluid.get(cur.raw() as usize).copied().unwrap_or(false) {
                *ab = Some(match *ab {
                    Some((mn, mx)) => (
                        Pos::new(mn.x.min(x), mn.y.min(y), mn.z.min(z)),
                        Pos::new(mx.x.max(x), mx.y.max(y), mx.z.max(z)),
                    ),
                    None => (Pos::new(x, y, z), Pos::new(x, y, z)),
                });
            }
        };
        if do_full {
            if effective_mask == 0 {
                self.has_deferred_visual_deltas = false;
            }
            for y in sim_min.y..=sim_max.y {
                let sy_i = y >> 4;
                for z in sim_min.z..=sim_max.z {
                    let sz_i = z >> 4;
                    let mut x = sim_min.x;
                    while x <= sim_max.x {
                        let sx_i = x >> 4;
                        let sec_end = ((sx_i + 1) << 4) - 1;
                        let x_end = sec_end.min(sim_max.x) + 1;
                        let span = (x_end - x) as usize;
                        let mut buf = [StateId::AIR; 16];
                        let all_air = if let Some(slice) =
                            self.sim.world().row_slice(x, y, z, span)
                        {
                            buf[..span].copy_from_slice(slice);
                            slice.iter().all(|&s| s == StateId::AIR)
                        } else {
                            let mut air = true;
                            for (dx, slot) in buf.iter_mut().enumerate().take(span) {
                                let s = self.sim.world().get(Pos::new(x + dx as i32, y, z));
                                *slot = s;
                                if s != StateId::AIR {
                                    air = false;
                                }
                            }
                            air
                        };
                        if !self.flushed_states.has_section_key(sx_i, sy_i, sz_i) && all_air {
                            x = x_end;
                            continue;
                        }
                        for (dx, &cur) in buf[..span].iter().enumerate() {
                            let cx = x + dx as i32;
                            let prev = self.flushed_states.get(cx, y, z);
                            if cur != prev {
                                if !force_full_sync {
                                    record_act(&mut act_bounds, cx, y, z, cur, &self.state_is_fluid);
                                }
                                if track_activity {
                                    if let Some(ref mut shadow) = self.activity_shadow {
                                        if cur != shadow.get(cx, y, z) {
                                            shadow.set(cx, y, z, cur);
                                            self.activity_tracker
                                                .record_change(Pos::new(cx, y, z), activity_tick);
                                        }
                                    }
                                }
                                let track_map_top = (self.visual_skip_mask & VISUAL_MAP_ONLY) != 0;
                                let exposed = if track_map_top {
                                    self.update_column_top(cx, y, z, cur)
                                } else {
                                    None
                                };
                                if self.should_skip_visual(cx, y, z, prev, cur, effective_mask) {
                                    self.has_deferred_visual_deltas = true;
                                } else {
                                    if !self.sim.registry().same_block(cur, prev) {
                                        let pos = Pos::new(cx, y, z);
                                        if self.all_container_set.contains(&pos) {
                                            self.flushed_inventories.remove(&pos);
                                        }
                                    }
                                    self.flushed_states.set(cx, y, z, cur);
                                    out.push(cx);
                                    out.push(y);
                                    out.push(z);
                                    out.push(i32::from(cur.raw()));
                                }
                                if (effective_mask & VISUAL_MAP_ONLY) != 0 {
                                    if let Some((old_top, next_top)) = exposed {
                                        self.emit_exposed_column_surface(
                                            cx, z, old_top, next_top, out,
                                        );
                                    }
                                }
                            }
                        }
                        x = x_end;
                    }
                }
            }
        } else if !pages.is_empty() {
            // O(dirty pages) fast path: only inspect 256-cell pages actually touched,
            // caching the current 16x16x16 flushed section across contiguous X runs (16x
            // fewer HashMap lookups per dirty page!).
            let total_states = self.sim.world().states_slice().len();
            let w_bounds = self.sim.world().bounds();
            let (wx_len, _, wz_len) = w_bounds.size();
            let w_row = wx_len as usize;
            let w_layer = w_row * (wz_len as usize);

            let mut cached_key = (i32::MIN, i32::MIN, i32::MIN);
            let mut cached_sec: Option<*const [StateId; 4096]> = None;

            for &page in &pages {
                let start = page << 8;
                let end = (start + 256).min(total_states);
                if start >= end {
                    continue;
                }
                let mut wi = start;
                let mut wy_idx = wi / w_layer;
                let rem = wi - wy_idx * w_layer;
                let mut wz_idx = rem / w_row;
                let mut wx_idx = rem - wz_idx * w_row;

                while wi < end {
                    let x = w_bounds.min.x + wx_idx as i32;
                    let y = w_bounds.min.y + wy_idx as i32;
                    let z = w_bounds.min.z + wz_idx as i32;
                    if x >= sim_min.x
                        && x <= sim_max.x
                        && y >= sim_min.y
                        && y <= sim_max.y
                        && z >= sim_min.z
                        && z <= sim_max.z
                    {
                        let cur = self.sim.world().states_slice()[wi];
                        let skey = (x >> 4, y >> 4, z >> 4);
                        if skey != cached_key {
                            cached_key = skey;
                            cached_sec = self
                                .flushed_states
                                .section_ref(skey.0, skey.1, skey.2)
                                .map(|r| r as *const [StateId; 4096]);
                        }
                        let prev = match cached_sec {
                            // Safety: `cached_sec` is invalidated whenever `flushed_states.set` mutates the map.
                            Some(ptr) => unsafe {
                                (*ptr)[SparseFlushedStates::local_index(x, y, z)]
                            },
                            None => StateId::AIR,
                        };
                        if cur != prev {
                            record_act(&mut act_bounds, x, y, z, cur, &self.state_is_fluid);
                            if track_activity {
                                if let Some(ref mut shadow) = self.activity_shadow {
                                    if cur != shadow.get(x, y, z) {
                                        shadow.set(x, y, z, cur);
                                        self.activity_tracker
                                            .record_change(Pos::new(x, y, z), activity_tick);
                                    }
                                }
                            }
                            let track_map_top = (self.visual_skip_mask & VISUAL_MAP_ONLY) != 0;
                            let exposed = if track_map_top {
                                self.update_column_top(x, y, z, cur)
                            } else {
                                None
                            };
                            if self.should_skip_visual(x, y, z, prev, cur, effective_mask) {
                                self.has_deferred_visual_deltas = true;
                            } else {
                                if !self.all_container_set.is_empty()
                                    && !self.sim.registry().same_block(cur, prev)
                                {
                                    let pos = Pos::new(x, y, z);
                                    if self.all_container_set.contains(&pos) {
                                        self.flushed_inventories.remove(&pos);
                                    }
                                }
                                self.flushed_states.set(x, y, z, cur);
                                // Re-sync cached pointer in case `flushed_states.sections` rehashed.
                                cached_key = (i32::MIN, i32::MIN, i32::MIN);
                                cached_sec = None;
                                out.push(x);
                                out.push(y);
                                out.push(z);
                                out.push(i32::from(cur.raw()));
                            }
                            if (effective_mask & VISUAL_MAP_ONLY) != 0 {
                                if let Some((old_top, next_top)) = exposed {
                                    self.emit_exposed_column_surface(x, z, old_top, next_top, out);
                                    cached_key = (i32::MIN, i32::MIN, i32::MIN);
                                    cached_sec = None;
                                }
                            }
                        }
                    }
                    wi += 1;
                    wx_idx += 1;
                    if wx_idx == w_row {
                        wx_idx = 0;
                        wz_idx += 1;
                        if wz_idx == wz_len as usize {
                            wz_idx = 0;
                            wy_idx += 1;
                        }
                    }
                }
            }
        }
        if !force_full_sync {
            self.last_activity_bounds = act_bounds;
        }

        self.dirty_pages_scratch = pages;

        // Outgoing boundary pulse-stretching for fast (>20 TPS) regions:
        // Hold brief sub-server-tick active boundary pulses for 2 server flushes
        // so 20 TPS vanilla dust/repeaters/pistons/observers reliably catch them.
        if self.pulse_stretch && !force_full_sync {
            let mut held_active: HashMap<Pos, StateId, PosBuildHasher> =
                HashMap::with_hasher(PosBuildHasher);
            if !self.pending_pulse_release.is_empty() {
                let mut to_release = Vec::new();
                for (&pos, (rem, active_sid)) in &mut self.pending_pulse_release {
                    if *rem > 1 {
                        *rem -= 1;
                        held_active.insert(pos, *active_sid);
                    } else {
                        to_release.push(pos);
                    }
                }
                for pos in to_release {
                    self.pending_pulse_release.remove(&pos);
                    let cur = self.sim.world().get(pos);
                    let prev = self.flushed_states.get(pos.x, pos.y, pos.z);
                    if cur != prev {
                        self.flushed_states.set(pos.x, pos.y, pos.z, cur);
                        out.push(pos.x);
                        out.push(pos.y);
                        out.push(pos.z);
                        out.push(i32::from(cur.raw()));
                    }
                }
            }

            // If a normal delta tried to overwrite a still-held stretched pulse
            // back to inactive, suppress that drop AND restore `flushed_states`
            // to the exact held active state so Flush 3 (and `/nuc sync`) always
            // know vanilla is still displaying the stretched pulse.
            if !held_active.is_empty() {
                let mut write = 0usize;
                let mut read = 0usize;
                while read + 3 < out.len() {
                    let p = Pos::new(out[read], out[read + 1], out[read + 2]);
                    let sid = StateId(out[read + 3] as u16);
                    if let Some(&active_sid) = held_active.get(&p) {
                        if !self.is_redstone_pulse_active(p, sid) {
                            self.flushed_states.set(p.x, p.y, p.z, active_sid);
                            read += 4;
                            continue;
                        }
                    }
                    if write != read {
                        out.copy_within(read..read + 4, write);
                    }
                    write += 4;
                    read += 4;
                }
                out.truncate(write);
            }

            if !self.latched_boundary_pulses.is_empty() {
                let latched = std::mem::take(&mut self.latched_boundary_pulses);
                for (pos, active_sid) in latched {
                    if !self.is_boundary_face(pos) {
                        continue;
                    }
                    let cur = self.sim.world().get(pos);
                    let prev = self.flushed_states.get(pos.x, pos.y, pos.z);
                    if !self.is_redstone_pulse_active(pos, cur)
                        && !self.is_redstone_pulse_active(pos, prev)
                    {
                        self.flushed_states.set(pos.x, pos.y, pos.z, active_sid);
                        out.push(pos.x);
                        out.push(pos.y);
                        out.push(pos.z);
                        out.push(i32::from(active_sid.raw()));
                        self.pending_pulse_release.insert(pos, (2, active_sid));
                    }
                }
            }
        }
    }

    /// Compute and drain changed comparator `OutputSignal` values as packed
    /// `[lx, ly, lz, signal, ...]`.
    pub fn drain_comparator_deltas(&mut self) -> Vec<i32> {
        let mut out = Vec::new();
        self.drain_comparator_deltas_into(&mut out, false);
        out
    }

    fn drain_comparator_deltas_into(&mut self, out: &mut Vec<i32>, force_full_sync: bool) {
        self.flush_jit_to_sim_filtered(force_full_sync);

        let skip_comps = !force_full_sync
            && (self.visual_skip_mask & (VISUAL_SKIP_DIODES | VISUAL_MAP_ONLY)) != 0;

        let mut dirty = std::mem::take(&mut self.dirty_comps_scratch);
        dirty.clear();
        self.sim.drain_dirty_comparators(&mut dirty);

        if skip_comps {
            for &pos in &dirty {
                if !self.in_bounds(pos) {
                    continue;
                }
                let on_boundary = self.is_boundary_face(pos);
                if on_boundary {
                    let strength = self.sim.comparator_outputs().get(&pos).copied().unwrap_or(0);
                    let prev = self.flushed_comparators.get(&pos).copied().unwrap_or(0);
                    if prev != strength {
                        self.flushed_comparators.insert(pos, strength);
                        out.push(pos.x);
                        out.push(pos.y);
                        out.push(pos.z);
                        out.push(i32::from(strength));
                    }
                } else {
                    self.has_deferred_comp_deltas = true;
                }
            }
            self.dirty_comps_scratch = dirty;
            return;
        }

        if force_full_sync || self.has_deferred_comp_deltas {
            self.has_deferred_comp_deltas = false;
            for (&pos, &strength) in self.sim.comparator_outputs() {
                if !self.in_bounds(pos) {
                    continue;
                }
                let prev = self.flushed_comparators.get(&pos).copied().unwrap_or(0);
                if prev != strength {
                    self.flushed_comparators.insert(pos, strength);
                    out.push(pos.x);
                    out.push(pos.y);
                    out.push(pos.z);
                    out.push(i32::from(strength));
                }
            }
        } else {
            for &pos in &dirty {
                if !self.in_bounds(pos) {
                    continue;
                }
                let strength = self.sim.comparator_outputs().get(&pos).copied().unwrap_or(0);
                let prev = self.flushed_comparators.get(&pos).copied().unwrap_or(0);
                if prev != strength {
                    self.flushed_comparators.insert(pos, strength);
                    out.push(pos.x);
                    out.push(pos.y);
                    out.push(pos.z);
                    out.push(i32::from(strength));
                }
            }
        }
        self.dirty_comps_scratch = dirty;
    }

    /// Compute and drain changed container slots since the last flush.
    pub fn drain_inventory_deltas(&mut self) -> Vec<InventorySlotDelta> {
        let mut packed = Vec::new();
        self.drain_inventory_deltas_packed_into(&mut packed);
        let mut out = Vec::with_capacity(packed.len() / 6);
        for c in packed.as_chunks::<6>().0 {
            let item_id = if c[5] >= 0 {
                self.item_palette
                    .get(c[5] as usize)
                    .cloned()
                    .unwrap_or_default()
            } else {
                String::new()
            };
            out.push(InventorySlotDelta {
                pos: Pos::new(c[0], c[1], c[2]),
                slot: c[3] as u8,
                count: c[4] as u8,
                item_id,
            });
        }
        out
    }

    fn drain_inventory_deltas_packed_into(&mut self, out: &mut Vec<i32>) {
        let cur_inv_gen = self.sim.world().inv_gen();
        let has_carts = !self.sim.minecarts().is_empty();
        let force_all = self.flushed_inv_gen == u64::MAX;
        if !force_all && cur_inv_gen == self.flushed_inv_gen && !has_carts {
            return;
        }
        self.flushed_inv_gen = cur_inv_gen;
        if force_all {
            for i in 0..self.all_container_positions.len() {
                let pos = self.all_container_positions[i];
                self.collect_inventory_delta_packed(pos, out);
            }
            return;
        }
        // Include any newly-placed container (e.g. a dispenser placing a shulker box) in O(1).
        if self.sim.inventories().len() > self.all_container_set.len() {
            let mut newly_added = Vec::new();
            for &pos in self.sim.inventories().keys() {
                if self.in_bounds(pos) && !self.active_container_set.contains(&pos) {
                    newly_added.push(pos);
                }
            }
            for pos in newly_added {
                if self.all_container_set.insert(pos) {
                    self.all_container_positions.push(pos);
                }
                if self.active_container_set.insert(pos) {
                    self.active_container_positions.push(pos);
                }
            }
        }
        for i in 0..self.active_container_positions.len() {
            let pos = self.active_container_positions[i];
            self.collect_inventory_delta_packed(pos, out);
        }
        if has_carts {
            let cart_above: Vec<Pos> = self
                .sim
                .minecarts()
                .iter()
                .map(|c| {
                    Pos::new(
                        c.pos[0].floor() as i32,
                        c.pos[1].floor() as i32 + 1,
                        c.pos[2].floor() as i32,
                    )
                })
                .collect();
            for pos in cart_above {
                self.collect_inventory_delta_packed(pos, out);
            }
        }
    }

    fn collect_inventory_delta_packed(&mut self, pos: Pos, out: &mut Vec<i32>) {
        let Some(inv) = self.sim.inventory(pos) else {
            return;
        };
        if self
            .flushed_inventories
            .get(&pos)
            .is_some_and(|p| p == &inv.stacks)
        {
            return;
        }
        let cur_stacks = inv.stacks.clone();
        let prev_stacks = self.flushed_inventories.get(&pos).cloned();
        let mut max_slots = inv.slots as u8;
        for s in &cur_stacks {
            max_slots = max_slots.max(s.slot.saturating_add(1));
        }
        if let Some(prev) = &prev_stacks {
            for s in prev {
                max_slots = max_slots.max(s.slot.saturating_add(1));
            }
        }
        for slot in 0..max_slots {
            let cur_stack = cur_stacks.iter().find(|s| s.slot == slot);
            let prev_stack = prev_stacks
                .as_ref()
                .and_then(|p| p.iter().find(|s| s.slot == slot));
            let changed = match (cur_stack, prev_stack) {
                (None, None) => false,
                (Some(a), Some(b)) => {
                    a.id != b.id || a.count != b.count || a.contents != b.contents
                }
                _ => true,
            };
            if changed {
                match cur_stack {
                    Some(s) => {
                        let spec = encode_item_spec(s);
                        let item_idx = self.intern_item_id(&spec);
                        out.push(pos.x);
                        out.push(pos.y);
                        out.push(pos.z);
                        out.push(i32::from(slot));
                        out.push(i32::from(s.count));
                        out.push(item_idx);
                    }
                    None => {
                        out.push(pos.x);
                        out.push(pos.y);
                        out.push(pos.z);
                        out.push(i32::from(slot));
                        out.push(0);
                        out.push(-1);
                    }
                }
            }
        }
        self.flushed_inventories.insert(pos, cur_stacks);
    }

    /// Single-call zero-copy JNI path: optionally step `ticks`, collect net
    /// block/comparator/inventory deltas (respecting `visual_skip_mask` unless
    /// `force_full_sync` is true), and write the binary frame directly into `dst`.
    pub fn step_and_write_buffer(
        &mut self,
        ticks: u64,
        stop_on_quiescent: bool,
        drain_deltas: bool,
        force_full_sync: bool,
        dst: &mut [u8],
    ) -> usize {
        if ticks > 0 {
            let st = self.step(ticks, stop_on_quiescent);
            self.staged_stats = st;
        } else if !self.has_staged_deltas {
            self.staged_stats = self.step(0, false);
        }

        if drain_deltas {
            let mut blk = std::mem::take(&mut self.staged_block_deltas);
            let mut cmp = std::mem::take(&mut self.staged_comp_deltas);
            let mut inv = std::mem::take(&mut self.staged_inv_deltas);
            self.drain_block_deltas_into(&mut blk, force_full_sync);
            self.drain_comparator_deltas_into(&mut cmp, force_full_sync);
            self.drain_inventory_deltas_packed_into(&mut inv);
            self.staged_block_deltas = blk;
            self.staged_comp_deltas = cmp;
            self.staged_inv_deltas = inv;
            self.has_staged_deltas = true;
        }

        let blk_ints = if drain_deltas {
            self.staged_block_deltas.len()
        } else {
            0
        };
        let cmp_ints = if drain_deltas {
            self.staged_comp_deltas.len()
        } else {
            0
        };
        let inv_ints = if drain_deltas {
            self.staged_inv_deltas.len()
        } else {
            0
        };

        let required = BUFFER_HEADER_BYTES + (blk_ints + cmp_ints + inv_ints) * 4;
        if dst.len() < required {
            return required;
        }

        let header: [i64; 12] = [
            self.staged_stats.ticks_run as i64,
            i64::from(self.staged_stats.stop_reason),
            i64::from(self.staged_stats.tier),
            self.staged_stats.compiled_compiles as i64,
            self.staged_stats.jit_code_bytes as i64,
            self.staged_stats.elapsed_ns as i64,
            self.staged_stats.total_ticks as i64,
            self.sim.registry().len() as i64,
            self.item_palette.len() as i64,
            (blk_ints / 4) as i64,
            (cmp_ints / 4) as i64,
            (inv_ints / 6) as i64,
        ];

        let mut off = 0usize;
        // Safety: i64/i32 slices have well-defined native-endian byte representations matching
        // Java's ByteOrder.nativeOrder() DirectByteBuffer; length was verified above (`dst.len() >= required`).
        unsafe {
            std::ptr::copy_nonoverlapping(
                header.as_ptr() as *const u8,
                dst.as_mut_ptr().add(off),
                BUFFER_HEADER_BYTES,
            );
            off += BUFFER_HEADER_BYTES;
            if drain_deltas {
                if !self.staged_block_deltas.is_empty() {
                    let bytes = self.staged_block_deltas.len() * 4;
                    std::ptr::copy_nonoverlapping(
                        self.staged_block_deltas.as_ptr() as *const u8,
                        dst.as_mut_ptr().add(off),
                        bytes,
                    );
                    off += bytes;
                }
                if !self.staged_comp_deltas.is_empty() {
                    let bytes = self.staged_comp_deltas.len() * 4;
                    std::ptr::copy_nonoverlapping(
                        self.staged_comp_deltas.as_ptr() as *const u8,
                        dst.as_mut_ptr().add(off),
                        bytes,
                    );
                    off += bytes;
                }
                if !self.staged_inv_deltas.is_empty() {
                    let bytes = self.staged_inv_deltas.len() * 4;
                    std::ptr::copy_nonoverlapping(
                        self.staged_inv_deltas.as_ptr() as *const u8,
                        dst.as_mut_ptr().add(off),
                        bytes,
                    );
                }
                self.staged_block_deltas.clear();
                self.staged_comp_deltas.clear();
                self.staged_inv_deltas.clear();
                self.has_staged_deltas = false;
            }
        }

        0
    }

    pub fn refusal(&self) -> Option<&str> {
        self.sim.refusal()
    }

    pub fn last_tier(&self) -> ExecutionTier {
        self.last_tier
    }

    pub fn pending_tick_count(&self) -> usize {
        self.sim.pending_ticks().len()
    }

    #[allow(clippy::too_many_arguments)]
    pub fn build_spawned_arrow(
        pos: [f64; 3],
        motion: [f64; 3],
        owner: Option<[i32; 4]>,
        in_ground: bool,
        in_block_state: Option<String>,
        life: u32,
        pickup: u8,
        damage: f64,
        left_owner: bool,
    ) -> SpawnedEntity {
        SpawnedEntity::Arrow(SpawnedArrow {
            pos,
            motion,
            owner,
            in_ground,
            in_block_state,
            life,
            pickup,
            damage,
            left_owner,
        })
    }

    pub fn build_spawned_wind_charge(
        kind: String,
        pos: [f64; 3],
        motion: [f64; 3],
        acceleration_power: f64,
        owner: Option<[i32; 4]>,
    ) -> SpawnedEntity {
        SpawnedEntity::WindCharge(SpawnedWindCharge {
            kind,
            pos,
            motion,
            acceleration_power,
            owner,
        })
    }

    pub fn build_spawned_body(
        kind: String,
        pos: [f64; 3],
        motion: [f64; 3],
        leashed: bool,
        passengers: Vec<SpawnedEntity>,
    ) -> SpawnedEntity {
        SpawnedEntity::Body(SpawnedBody {
            egg_lay_time: None,
            kind,
            pos,
            motion,
            leashed,
            passengers,
            item_frame: None,
        })
    }

    pub fn build_spawned_item(
        pos: [f64; 3],
        motion: [f64; 3],
        item_id: String,
        count: u8,
        pickup_delay: u32,
        age: u32,
        on_ground: bool,
    ) -> SpawnedEntity {
        SpawnedEntity::Item(SpawnedItem {
            age,
            on_ground,
            pos,
            motion,
            item: (item_id, count),
            pickup_delay,
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub fn build_spawned_minecart(
        kind: String,
        pos: [f64; 3],
        motion: [f64; 3],
        yaw: f64,
        no_gravity: bool,
        on_ground: bool,
        items: Vec<ItemStack>,
        passengers: Vec<SpawnedEntity>,
    ) -> SpawnedEntity {
        SpawnedEntity::Minecart(SpawnedMinecart {
            no_gravity,
            on_ground,
            kind,
            items,
            pos,
            motion,
            yaw,
            passengers,
        })
    }

    pub fn build_spawned_furnace_minecart(
        pos: [f64; 3],
        motion: [f64; 3],
        yaw: f64,
        fuel: u32,
        push: [f64; 2],
        no_gravity: bool,
        on_ground: bool,
    ) -> SpawnedEntity {
        SpawnedEntity::FurnaceMinecart(SpawnedFurnaceMinecart {
            no_gravity,
            on_ground,
            pos,
            motion,
            fuel,
            push,
            yaw,
        })
    }
}

/// Encode an arbitrary 0-based channel index into a valid IEEE 1364 VCD identifier (`!`..`~`).
fn vcd_symbol(mut idx: usize) -> String {
    let mut out = String::new();
    loop {
        out.push((33u8 + (idx % 94) as u8) as char);
        if idx < 94 {
            break;
        }
        idx = idx / 94 - 1;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pure_logic_region_promotes_to_cranelift_jit_and_flushes_net_deltas() {
        let snap = RegionSnapshot {
            origin: Pos::new(0, 64, 0),
            size: (4, 2, 1),
            data_version: 5023,
            palette: vec![
                "minecraft:stone".into(),
                "minecraft:lever[face=floor,facing=east,powered=false]".into(),
                "minecraft:repeater[delay=2,facing=west,locked=false,powered=false]".into(),
                "minecraft:redstone_lamp[lit=false]".into(),
            ],
            blocks: vec![
                (Pos::new(0, 0, 0), 0),
                (Pos::new(1, 0, 0), 0),
                (Pos::new(2, 0, 0), 0),
                (Pos::new(0, 1, 0), 1),
                (Pos::new(1, 1, 0), 2),
                (Pos::new(2, 1, 0), 3),
            ],
            block_entities: vec![],
            comparator_outputs: vec![],
            containers: vec![],
            pending_ticks: vec![],
            entities: vec![],
        };

        let mut engine = FabricRegionEngine::from_snapshot(snap).expect("build engine");
        engine.use_block(Pos::new(0, 1, 0)).expect("flip lever");

        let mut tiny = vec![0u8; 32];
        let req = engine.step_and_write_buffer(20, true, true, false, &mut tiny);
        assert!(req > BUFFER_HEADER_BYTES, "expected retry size, got {req}");

        let mut buf = vec![0u8; req];
        let retry = engine.step_and_write_buffer(0, false, true, false, &mut buf);
        assert_eq!(retry, 0);

        let read_i64 = |idx: usize| -> i64 {
            i64::from_ne_bytes(buf[idx * 8..(idx + 1) * 8].try_into().unwrap())
        };
        assert_eq!(read_i64(1), 1); // Quiescent
        assert_eq!(read_i64(2), ExecutionTier::CraneliftJit as i64);
        assert!(read_i64(4) > 0);
        let blk_count = read_i64(9) as usize;
        assert!(blk_count > 0);

        let palette = engine.palette_descriptors_since(0);
        let mut lamp_lit = false;
        for i in 0..blk_count {
            let base = BUFFER_HEADER_BYTES + i * 16;
            let lx = i32::from_ne_bytes(buf[base..base + 4].try_into().unwrap());
            let ly = i32::from_ne_bytes(buf[base + 4..base + 8].try_into().unwrap());
            let lz = i32::from_ne_bytes(buf[base + 8..base + 12].try_into().unwrap());
            let sid = i32::from_ne_bytes(buf[base + 12..base + 16].try_into().unwrap());
            if lx == 2 && ly == 1 && lz == 0 {
                assert_eq!(palette[sid as usize], "minecraft:redstone_lamp[lit=true]");
                lamp_lit = true;
            }
        }
        assert!(lamp_lit, "expected lit lamp in DirectByteBuffer");
        assert!(engine.drain_block_deltas().is_empty());
    }

    #[test]
    fn visual_skip_wire_hides_interior_dust_and_catches_up_on_full_sync() {
        // 5x3x3 box so wire at (2, 1, 1) is strictly interior (not on outer face).
        let snap = RegionSnapshot {
            origin: Pos::new(0, 64, 0),
            size: (5, 3, 3),
            data_version: 5023,
            palette: vec![
                "minecraft:stone".into(),
                "minecraft:lever[face=floor,facing=east,powered=false]".into(),
                "minecraft:redstone_wire[east=side,north=none,power=0,south=none,west=side]".into(),
                "minecraft:redstone_lamp[lit=false]".into(),
            ],
            blocks: vec![
                (Pos::new(1, 0, 1), 0),
                (Pos::new(2, 0, 1), 0),
                (Pos::new(3, 0, 1), 0),
                (Pos::new(1, 1, 1), 1), // lever
                (Pos::new(2, 1, 1), 2), // interior dust
                (Pos::new(3, 1, 1), 3), // lamp
            ],
            block_entities: vec![],
            comparator_outputs: vec![],
            containers: vec![],
            pending_ticks: vec![],
            entities: vec![],
        };

        let mut engine = FabricRegionEngine::from_snapshot(snap).expect("build engine");
        engine.set_jit_enabled(false);
        engine.set_visual_skip_mask(VISUAL_SKIP_WIRE);
        engine.use_block(Pos::new(1, 1, 1)).expect("flip lever");
        engine.step(6, true);

        let deltas = engine.drain_block_deltas();
        let palette = engine.palette_descriptors_since(0);
        // Lamp MUST be flushed, interior wire at (2, 1, 1) MUST be skipped!
        assert!(
            deltas
                .as_chunks::<4>()
                .0
                .iter()
                .any(|c| c[0] == 3 && c[1] == 1 && c[2] == 1 && palette[c[3] as usize] == "minecraft:redstone_lamp[lit=true]"),
            "lamp must still flush visually under VISUAL_SKIP_WIRE"
        );
        assert!(
            !deltas
                .as_chunks::<4>()
                .0
                .iter()
                .any(|c| c[0] == 2 && c[1] == 1 && c[2] == 1),
            "interior redstone_wire should be skipped visually under VISUAL_SKIP_WIRE"
        );

        // Now force full sync (like /nucleation sync or unbind) -> interior wire catches up!
        let mut buf = vec![0u8; 4096];
        assert_eq!(engine.step_and_write_buffer(0, false, true, true, &mut buf), 0);
        let blk_count = i64::from_ne_bytes(buf[72..80].try_into().unwrap()) as usize;
        assert_eq!(blk_count, 1, "exactly the 1 deferred wire delta should catch up");
        let base = BUFFER_HEADER_BYTES;
        assert_eq!(i32::from_ne_bytes(buf[base..base + 4].try_into().unwrap()), 2);
        assert_eq!(i32::from_ne_bytes(buf[base + 4..base + 8].try_into().unwrap()), 1);
        assert_eq!(i32::from_ne_bytes(buf[base + 8..base + 12].try_into().unwrap()), 1);
    }

    #[test]
    fn boundary_halo_lever_powers_interior_lamp() {
        let snap = RegionSnapshot {
            origin: Pos::new(10, 64, 10),
            size: (2, 2, 1),
            data_version: 5023,
            palette: vec![
                "minecraft:stone".into(),
                "minecraft:redstone_lamp[lit=false]".into(),
            ],
            blocks: vec![
                (Pos::new(-1, 0, 0), 0),
                (Pos::new(0, 0, 0), 0),
                (Pos::new(0, 1, 0), 1),
            ],
            block_entities: vec![],
            comparator_outputs: vec![],
            containers: vec![],
            pending_ticks: vec![],
            entities: vec![],
        };

        let mut engine = FabricRegionEngine::from_snapshot(snap).expect("build engine");
        engine
            .set_block(
                Pos::new(-1, 1, 0),
                "minecraft:lever[face=floor,facing=east,powered=true]",
            )
            .expect("set halo lever");
        engine.step(4, false);
        let deltas = engine.drain_block_deltas();
        let palette = engine.palette_descriptors_since(0);
        assert!(deltas.as_chunks::<4>().0.iter().all(|c| c[0] >= 0));
        assert!(deltas.as_chunks::<4>().0.iter().any(|c| {
            c[0] == 0
                && c[1] == 1
                && c[2] == 0
                && palette[c[3] as usize] == "minecraft:redstone_lamp[lit=true]"
        }));
    }

    #[test]
    fn pinned_halo_wire_never_decays_and_powers_interior() {
        let snap = RegionSnapshot {
            origin: Pos::new(0, 64, 0),
            size: (3, 2, 1),
            data_version: 5023,
            palette: vec![
                "minecraft:stone".into(),
                "minecraft:redstone_wire[east=side,north=none,power=0,south=none,west=side]".into(),
                "minecraft:redstone_lamp[lit=false]".into(),
            ],
            blocks: vec![
                (Pos::new(-1, 0, 0), 0),
                (Pos::new(0, 0, 0), 0),
                (Pos::new(1, 0, 0), 0),
                (Pos::new(2, 0, 0), 0),
                (Pos::new(-1, 1, 0), 1), // halo wire (vanilla-owned)
                (Pos::new(0, 1, 0), 1),  // interior wire
                (Pos::new(1, 1, 0), 1),  // interior wire
                (Pos::new(2, 1, 0), 2),  // interior lamp
            ],
            block_entities: vec![],
            comparator_outputs: vec![],
            containers: vec![],
            pending_ticks: vec![],
            entities: vec![],
        };

        let mut engine = FabricRegionEngine::from_snapshot(snap).expect("build engine");
        // Vanilla bus drives the halo wire at x=-1 to power=15 (with AIR at x=-2!).
        engine
            .set_block(
                Pos::new(-1, 1, 0),
                "minecraft:redstone_wire[east=side,north=none,power=15,south=none,west=side]",
            )
            .expect("set halo wire on");
        engine.step(20, false);

        // Pinned halo wire MUST remain power=15 (never decay) and interior lamp MUST light.
        let halo_sid = engine.sim.world().get(Pos::new(-1, 1, 0));
        assert_eq!(
            engine.sim.registry().descriptor(halo_sid),
            Some("minecraft:redstone_wire[east=side,north=none,power=15,south=none,west=side]")
        );
        let wire0_sid = engine.sim.world().get(Pos::new(0, 1, 0));
        assert_eq!(
            engine.sim.registry().descriptor(wire0_sid),
            Some("minecraft:redstone_wire[east=side,north=none,power=14,south=none,west=side]")
        );
        let lamp_sid = engine.sim.world().get(Pos::new(2, 1, 0));
        assert_eq!(
            engine.sim.registry().descriptor(lamp_sid),
            Some("minecraft:redstone_lamp[lit=true]")
        );

        // Vanilla bus drops halo wire back to power=0 -> interior turns off cleanly!
        engine
            .set_block(
                Pos::new(-1, 1, 0),
                "minecraft:redstone_wire[east=side,north=none,power=0,south=none,west=side]",
            )
            .expect("set halo wire off");
        engine.step(10, false);
        let lamp_off = engine.sim.world().get(Pos::new(2, 1, 0));
        assert_eq!(
            engine.sim.registry().descriptor(lamp_off),
            Some("minecraft:redstone_lamp[lit=false]")
        );
    }

    #[test]
    fn two_block_halo_strong_powers_through_opaque_block() {
        let snap = RegionSnapshot {
            origin: Pos::new(0, 64, 0),
            size: (2, 2, 1),
            data_version: 5023,
            palette: vec![
                "minecraft:stone".into(),
                "minecraft:repeater[delay=1,facing=west,locked=false,powered=false]".into(),
                "minecraft:redstone_wire[east=side,north=none,power=0,south=none,west=side]".into(),
                "minecraft:redstone_lamp[lit=false]".into(),
            ],
            blocks: vec![
                (Pos::new(-2, 0, 0), 0),
                (Pos::new(-1, 0, 0), 0),
                (Pos::new(0, 0, 0), 0),
                (Pos::new(1, 0, 0), 0),
                (Pos::new(-2, 1, 0), 1), // vanilla repeater 2 blocks out (outputs east)
                (Pos::new(-1, 1, 0), 0), // vanilla stone block 1 block out
                (Pos::new(0, 1, 0), 2),  // interior wire
                (Pos::new(1, 1, 0), 3),  // interior lamp
            ],
            block_entities: vec![],
            comparator_outputs: vec![],
            containers: vec![],
            pending_ticks: vec![],
            entities: vec![],
        };

        let mut engine = FabricRegionEngine::from_snapshot(snap).expect("build engine");
        // Repeater 2 blocks outside powers the opaque stone block at x=-1.
        engine
            .set_block(
                Pos::new(-2, 1, 0),
                "minecraft:repeater[delay=1,facing=west,locked=false,powered=true]",
            )
            .expect("set repeater at x=-2");
        engine.step(6, false);

        let wire0 = engine.sim.world().get(Pos::new(0, 1, 0));
        assert!(
            engine
                .sim
                .registry()
                .descriptor(wire0)
                .is_some_and(|d| d.starts_with("minecraft:redstone_wire[") && d.contains("power=15")),
            "expected power=15 on interior wire, got {:?}",
            engine.sim.registry().descriptor(wire0)
        );
        let lamp = engine.sim.world().get(Pos::new(1, 1, 0));
        assert_eq!(
            engine.sim.registry().descriptor(lamp),
            Some("minecraft:redstone_lamp[lit=true]")
        );
    }

    #[test]
    fn two_regions_different_tps_communicate_over_vanilla_bus() {
        // Region A (fast: 5x = 100 TPS): lever -> wire -> repeater(delay=1) at x=2 (boundary out)
        let snap_a = RegionSnapshot {
            origin: Pos::new(0, 64, 0),
            size: (3, 2, 1),
            data_version: 5023,
            palette: vec![
                "minecraft:stone".into(),
                "minecraft:lever[face=floor,facing=east,powered=false]".into(),
                "minecraft:redstone_wire[east=side,north=none,power=0,south=none,west=side]".into(),
                "minecraft:repeater[delay=1,facing=west,locked=false,powered=false]".into(),
            ],
            blocks: vec![
                (Pos::new(0, 0, 0), 0),
                (Pos::new(1, 0, 0), 0),
                (Pos::new(2, 0, 0), 0),
                (Pos::new(0, 1, 0), 1),
                (Pos::new(1, 1, 0), 2),
                (Pos::new(2, 1, 0), 3),
            ],
            block_entities: vec![],
            comparator_outputs: vec![],
            containers: vec![],
            pending_ticks: vec![],
            entities: vec![],
        };
        // Region B (slow: 0.25x = 5 TPS): halo wire at x=-1 -> wire at x=0 -> lamp at x=1
        let snap_b = RegionSnapshot {
            origin: Pos::new(6, 64, 0),
            size: (2, 2, 1),
            data_version: 5023,
            palette: vec![
                "minecraft:stone".into(),
                "minecraft:redstone_wire[east=side,north=none,power=0,south=none,west=side]".into(),
                "minecraft:redstone_lamp[lit=false]".into(),
            ],
            blocks: vec![
                (Pos::new(-1, 0, 0), 0),
                (Pos::new(0, 0, 0), 0),
                (Pos::new(1, 0, 0), 0),
                (Pos::new(-1, 1, 0), 1), // connected to central vanilla bus
                (Pos::new(0, 1, 0), 1),
                (Pos::new(1, 1, 0), 2),
            ],
            block_entities: vec![],
            comparator_outputs: vec![],
            containers: vec![],
            pending_ticks: vec![],
            entities: vec![],
        };

        let mut reg_a = FabricRegionEngine::from_snapshot(snap_a).expect("region A");
        let mut reg_b = FabricRegionEngine::from_snapshot(snap_b).expect("region B");

        // Central vanilla bus (20 TPS): 2-tick repeater delay between A's x=2 and B's halo x=-1.
        let mut bus_pipe = [false; 2];

        // Flip lever in fast Region A!
        reg_a.use_block(Pos::new(0, 1, 0)).expect("flip A lever");

        for server_tick in 0..16u32 {
            // Region A runs at 5x (100 TPS) and flushes net deltas (like Fabric server tick).
            reg_a.step(5, false);
            let _ = reg_a.drain_block_deltas();
            let a_out_sid = reg_a.sim.world().get(Pos::new(2, 1, 0));
            let a_out = reg_a
                .sim
                .registry()
                .descriptor(a_out_sid)
                .is_some_and(|d| d.contains("powered=true"));

            // Central vanilla bus runs at 1x (20 TPS)
            let bus_out = bus_pipe[1];
            bus_pipe[1] = bus_pipe[0];
            bus_pipe[0] = a_out;

            // Mirror vanilla bus into Region B's halo
            let halo_desc = if bus_out {
                "minecraft:redstone_wire[east=side,north=none,power=15,south=none,west=side]"
            } else {
                "minecraft:redstone_wire[east=side,north=none,power=0,south=none,west=side]"
            };
            reg_b.set_block(Pos::new(-1, 1, 0), halo_desc).expect("sync B halo");

            // Region B runs at 0.25x (5 TPS: 1 tick every 4 server ticks)
            if server_tick % 4 == 3 {
                reg_b.step(1, false);
                let _ = reg_b.drain_block_deltas();
            }
        }

        let b_lamp = reg_b.sim.world().get(Pos::new(1, 1, 0));
        assert_eq!(
            reg_b.sim.registry().descriptor(b_lamp),
            Some("minecraft:redstone_lamp[lit=true]"),
            "signal from 100 TPS Region A must cross 20 TPS vanilla bus and light 5 TPS Region B"
        );
    }

    #[test]
    fn compiled_tick_with_halo_wire_never_panics() {
        // Reproduces >= 4 interior logic gates + interior wire directly touching a pinned halo wire.
        let snap = RegionSnapshot {
            origin: Pos::new(0, 64, 0),
            size: (9, 2, 1),
            data_version: 5023,
            palette: vec![
                "minecraft:stone".into(),
                "minecraft:redstone_wire[east=side,north=none,power=0,south=none,west=side]".into(),
                "minecraft:repeater[delay=1,facing=west,locked=false,powered=false]".into(),
                "minecraft:redstone_lamp[lit=false]".into(),
            ],
            blocks: vec![
                (Pos::new(-1, 0, 0), 0),
                (Pos::new(0, 0, 0), 0),
                (Pos::new(1, 0, 0), 0),
                (Pos::new(2, 0, 0), 0),
                (Pos::new(3, 0, 0), 0),
                (Pos::new(4, 0, 0), 0),
                (Pos::new(5, 0, 0), 0),
                (Pos::new(6, 0, 0), 0),
                (Pos::new(7, 0, 0), 0),
                (Pos::new(8, 0, 0), 0),
                (Pos::new(-1, 1, 0), 1), // halo wire touching interior wire at x=0!
                (Pos::new(0, 1, 0), 1),
                (Pos::new(1, 1, 0), 2),
                (Pos::new(2, 1, 0), 2),
                (Pos::new(3, 1, 0), 2),
                (Pos::new(4, 1, 0), 2),
                (Pos::new(5, 1, 0), 2),
                (Pos::new(6, 1, 0), 1),
                (Pos::new(7, 1, 0), 3),
            ],
            block_entities: vec![],
            comparator_outputs: vec![],
            containers: vec![],
            pending_ticks: vec![],
            entities: vec![],
        };

        let mut engine = FabricRegionEngine::from_snapshot(snap).expect("build engine");
        engine
            .set_block(
                Pos::new(-1, 1, 0),
                "minecraft:redstone_wire[east=side,north=none,power=15,south=none,west=side]",
            )
            .expect("drive halo wire");
        engine.step(30, false);
        let _ = engine.drain_block_deltas();
        assert_eq!(
            engine.sim.registry().descriptor(engine.sim.world().get(Pos::new(7, 1, 0))),
            Some("minecraft:redstone_lamp[lit=true]")
        );
    }

    #[test]
    fn boundary_piston_refuses_push_or_pull_across_sim_bounds() {
        // Piston at x=2 (outer boundary of sizeX=3) facing east tries to push into halo x=3.
        let snap = RegionSnapshot {
            origin: Pos::new(0, 64, 0),
            size: (3, 2, 1),
            data_version: 5023,
            palette: vec![
                "minecraft:stone".into(),
                "minecraft:lever[face=floor,facing=east,powered=false]".into(),
                "minecraft:piston[extended=false,facing=east]".into(),
            ],
            blocks: vec![
                (Pos::new(1, 0, 0), 0),
                (Pos::new(2, 0, 0), 0),
                (Pos::new(1, 1, 0), 1), // lever powering piston
                (Pos::new(2, 1, 0), 2), // piston on east face facing into halo x=3
            ],
            block_entities: vec![],
            comparator_outputs: vec![],
            containers: vec![],
            pending_ticks: vec![],
            entities: vec![],
        };
        let mut engine = FabricRegionEngine::from_snapshot(snap).expect("build engine");
        engine.use_block(Pos::new(1, 1, 0)).expect("flip lever");
        engine.step(10, false);

        // Piston MUST NOT extend into halo x=3, and halo x=3 MUST remain air!
        assert_eq!(
            engine.sim.registry().descriptor(engine.sim.world().get(Pos::new(2, 1, 0))),
            Some("minecraft:piston[extended=false,facing=east]")
        );
        assert_eq!(engine.sim.world().get(Pos::new(3, 1, 0)), StateId::AIR);
    }

    #[test]
    fn halo_container_read_by_interior_comparator_live_sync() {
        // Vanilla barrel in halo at x=-1 read by interior comparator at x=0!
        let snap = RegionSnapshot {
            origin: Pos::new(0, 64, 0),
            size: (3, 2, 1),
            data_version: 5023,
            palette: vec![
                "minecraft:stone".into(),
                "minecraft:barrel[facing=up,open=false]".into(),
                "minecraft:comparator[facing=west,mode=compare,powered=false]".into(),
                "minecraft:redstone_wire[east=side,north=none,power=0,south=none,west=side]".into(),
            ],
            blocks: vec![
                (Pos::new(-1, 0, 0), 0),
                (Pos::new(0, 0, 0), 0),
                (Pos::new(1, 0, 0), 0),
                (Pos::new(-1, 1, 0), 1), // halo barrel
                (Pos::new(0, 1, 0), 2),  // interior comparator reading halo barrel
                (Pos::new(1, 1, 0), 3),  // interior wire
            ],
            block_entities: vec![Pos::new(0, 1, 0)],
            comparator_outputs: vec![],
            containers: vec![ContainerSnapshot {
                pos: Pos::new(-1, 1, 0),
                block_name: "minecraft:barrel".into(),
                stacks: vec![],
                blocked_slots: 0,
            }],
            pending_ticks: vec![],
            entities: vec![],
        };
        let mut engine = FabricRegionEngine::from_snapshot(snap).expect("build engine");
        engine.step(4, false);
        assert_eq!(engine.sim.comparator_outputs().get(&Pos::new(0, 1, 0)).copied().unwrap_or(0), 0);

        // Fill vanilla halo barrel with 27 full stacks -> interior comparator must jump to 15!
        let full_stacks: Vec<ItemStack> = (0..27u8)
            .map(|slot| ItemStack {
                slot,
                id: "minecraft:stone".into(),
                count: 64,
                contents: None,
            })
            .collect();
        engine
            .sync_container(Pos::new(-1, 1, 0), "minecraft:barrel", full_stacks, 0)
            .expect("sync halo barrel full");
        engine.step(4, false);
        let _ = engine.drain_block_deltas();
        assert_eq!(
            engine.sim.comparator_outputs().get(&Pos::new(0, 1, 0)).copied().unwrap_or(0),
            15
        );
        // Halo container must NEVER emit outgoing inventory deltas back to vanilla.
        assert!(engine.drain_inventory_deltas().is_empty());

        // Drop halo barrel to 1 stone -> comparator drops to 1!
        engine
            .sync_container(
                Pos::new(-1, 1, 0),
                "minecraft:barrel",
                vec![ItemStack {
                    slot: 0,
                    id: "minecraft:stone".into(),
                    count: 1,
                    contents: None,
                }],
                0,
            )
            .expect("sync halo barrel 1");
        engine.step(4, false);
        assert_eq!(
            engine.sim.comparator_outputs().get(&Pos::new(0, 1, 0)).copied().unwrap_or(0),
            1
        );
    }

    #[test]
    fn visual_skip_diodes_still_flushes_boundary_comparator_analog_deltas() {
        // Boundary comparator at x=1 (east face of sizeX=2) reading barrel at x=0 under VISUAL_SKIP_DIODES!
        let snap = RegionSnapshot {
            origin: Pos::new(0, 64, 0),
            size: (2, 2, 1),
            data_version: 5023,
            palette: vec![
                "minecraft:stone".into(),
                "minecraft:barrel[facing=up,open=false]".into(),
                "minecraft:comparator[facing=west,mode=compare,powered=false]".into(),
            ],
            blocks: vec![
                (Pos::new(0, 0, 0), 0),
                (Pos::new(1, 0, 0), 0),
                (Pos::new(0, 1, 0), 1), // interior barrel
                (Pos::new(1, 1, 0), 2), // boundary-face comparator
            ],
            block_entities: vec![Pos::new(0, 1, 0), Pos::new(1, 1, 0)],
            comparator_outputs: vec![],
            containers: vec![ContainerSnapshot {
                pos: Pos::new(0, 1, 0),
                block_name: "minecraft:barrel".into(),
                stacks: vec![],
                blocked_slots: 0,
            }],
            pending_ticks: vec![],
            entities: vec![],
        };
        let mut engine = FabricRegionEngine::from_snapshot(snap).expect("build engine");
        engine.set_visual_skip_mask(VISUAL_SKIP_DIODES);
        let full: Vec<ItemStack> = (0..27u8)
            .map(|slot| ItemStack {
                slot,
                id: "minecraft:stone".into(),
                count: 64,
                contents: None,
            })
            .collect();
        engine
            .sync_container(Pos::new(0, 1, 0), "minecraft:barrel", full, 0)
            .expect("fill barrel");
        engine.step(4, false);
        let c1 = engine.drain_comparator_deltas();
        assert_eq!(c1, vec![1, 1, 0, 15], "boundary comparator MUST flush under VISUAL_SKIP_DIODES");

        // Change analog strength 15 -> 1 (powered stays true!) -> MUST still flush!
        engine
            .sync_container(
                Pos::new(0, 1, 0),
                "minecraft:barrel",
                vec![ItemStack {
                    slot: 0,
                    id: "minecraft:stone".into(),
                    count: 1,
                    contents: None,
                }],
                0,
            )
            .expect("set 1 stone");
        engine.step(4, false);
        let c2 = engine.drain_comparator_deltas();
        assert_eq!(c2, vec![1, 1, 0, 1], "boundary comparator 15->1 MUST flush under VISUAL_SKIP_DIODES");
    }

    #[test]
    fn zero_gap_touching_regions_exchange_signals_at_different_tps() {
        // Region A (x=0..3, 100 TPS) directly touching Region B (x=3..6, 5 TPS) — ZERO gap!
        let snap_a = RegionSnapshot {
            origin: Pos::new(0, 64, 0),
            size: (3, 2, 1),
            data_version: 5023,
            palette: vec![
                "minecraft:stone".into(),
                "minecraft:lever[face=floor,facing=east,powered=false]".into(),
                "minecraft:redstone_wire[east=side,north=none,power=0,south=none,west=side]".into(),
                "minecraft:repeater[delay=1,facing=west,locked=false,powered=false]".into(),
            ],
            blocks: vec![
                (Pos::new(0, 0, 0), 0),
                (Pos::new(1, 0, 0), 0),
                (Pos::new(2, 0, 0), 0),
                (Pos::new(0, 1, 0), 1),
                (Pos::new(1, 1, 0), 2),
                (Pos::new(2, 1, 0), 3), // east boundary repeater directly touching B's x=0!
            ],
            block_entities: vec![],
            comparator_outputs: vec![],
            containers: vec![],
            pending_ticks: vec![],
            entities: vec![],
        };
        let snap_b = RegionSnapshot {
            origin: Pos::new(3, 64, 0),
            size: (2, 2, 1),
            data_version: 5023,
            palette: vec![
                "minecraft:stone".into(),
                "minecraft:repeater[delay=1,facing=west,locked=false,powered=false]".into(),
                "minecraft:redstone_wire[east=side,north=none,power=0,south=none,west=side]".into(),
                "minecraft:redstone_lamp[lit=false]".into(),
            ],
            blocks: vec![
                (Pos::new(-1, 0, 0), 0),
                (Pos::new(0, 0, 0), 0),
                (Pos::new(1, 0, 0), 0),
                (Pos::new(-1, 1, 0), 1), // Region A's east boundary repeater in B's halo!
                (Pos::new(0, 1, 0), 2),
                (Pos::new(1, 1, 0), 3),
            ],
            block_entities: vec![],
            comparator_outputs: vec![],
            containers: vec![],
            pending_ticks: vec![],
            entities: vec![],
        };
        let mut reg_a = FabricRegionEngine::from_snapshot(snap_a).expect("A");
        let mut reg_b = FabricRegionEngine::from_snapshot(snap_b).expect("B");
        reg_a.use_block(Pos::new(0, 1, 0)).expect("flip A");

        for tick in 0..8u32 {
            reg_a.step(5, false); // 100 TPS
            let _ = reg_a.drain_block_deltas();
            let a_edge = reg_a
                .sim
                .registry()
                .descriptor(reg_a.sim.world().get(Pos::new(2, 1, 0)))
                .unwrap()
                .to_string();
            // Direct adjacent-region boundary forwarding (0 gap!)
            reg_b.set_block(Pos::new(-1, 1, 0), &a_edge).expect("forward A->B");
            if tick % 4 == 3 {
                reg_b.step(1, false); // 5 TPS
                let _ = reg_b.drain_block_deltas();
            }
        }
        assert_eq!(
            reg_b.sim.registry().descriptor(reg_b.sim.world().get(Pos::new(1, 1, 0))),
            Some("minecraft:redstone_lamp[lit=true]")
        );
    }

    #[test]
    fn dynamic_crafter_region_flushes_inventory_deltas() {
        let snap = RegionSnapshot {
            origin: Pos::new(0, 0, 0),
            size: (3, 2, 1),
            data_version: 5023,
            palette: vec![
                "minecraft:stone".into(),
                "minecraft:lever[face=floor,facing=east,powered=false]".into(),
                "minecraft:crafter[crafting=false,orientation=east_up,triggered=false]".into(),
                "minecraft:barrel[facing=up,open=false]".into(),
            ],
            blocks: vec![
                (Pos::new(0, 0, 0), 0),
                (Pos::new(1, 0, 0), 0),
                (Pos::new(2, 0, 0), 0),
                (Pos::new(0, 1, 0), 1),
                (Pos::new(1, 1, 0), 2),
                (Pos::new(2, 1, 0), 3),
            ],
            block_entities: vec![Pos::new(1, 1, 0), Pos::new(2, 1, 0)],
            comparator_outputs: vec![],
            containers: vec![
                ContainerSnapshot {
                    pos: Pos::new(1, 1, 0),
                    block_name: "minecraft:crafter".into(),
                    stacks: (0..9)
                        .map(|s| ItemStack {
                            slot: s,
                            id: "minecraft:iron_ingot".into(),
                            count: 1,
                            contents: None,
                        })
                        .collect(),
                    blocked_slots: 0,
                },
                ContainerSnapshot {
                    pos: Pos::new(2, 1, 0),
                    block_name: "minecraft:barrel".into(),
                    stacks: vec![],
                    blocked_slots: 0,
                },
            ],
            pending_ticks: vec![],
            entities: vec![],
        };

        let mut engine = FabricRegionEngine::from_snapshot(snap).expect("build engine");
        engine.use_block(Pos::new(0, 1, 0)).expect("power crafter");
        let stats = engine.step(20, true);
        assert_ne!(stats.tier, ExecutionTier::CraneliftJit as u8);
        assert_eq!(stats.stop_reason, 1);

        let inv_deltas = engine.drain_inventory_deltas();
        assert!(inv_deltas.iter().any(|d| d.pos == Pos::new(2, 1, 0)
            && d.item_id == "minecraft:iron_block"
            && d.count == 1));
        assert!(engine.drain_inventory_deltas().is_empty());
    }

    #[test]
    fn pending_ticks_round_trip_on_bind_and_unbind() {
        let snap = RegionSnapshot {
            origin: Pos::new(0, 0, 0),
            size: (2, 2, 1),
            data_version: 5023,
            palette: vec![
                "minecraft:stone".into(),
                "minecraft:repeater[delay=4,facing=west,locked=false,powered=true]".into(),
            ],
            blocks: vec![(Pos::new(0, 0, 0), 0), (Pos::new(0, 1, 0), 1)],
            block_entities: vec![],
            comparator_outputs: vec![],
            containers: vec![],
            pending_ticks: vec![ScheduledTickSnapshot {
                pos: Pos::new(0, 1, 0),
                delay: 5,
                priority: -1,
            }],
            entities: vec![],
        };

        let mut engine = FabricRegionEngine::from_snapshot(snap).expect("build engine");
        assert_eq!(engine.export_pending_ticks(), vec![(Pos::new(0, 1, 0), 5)]);
        engine.step(2, false);
        assert_eq!(engine.export_pending_ticks(), vec![(Pos::new(0, 1, 0), 3)]);
    }

    #[test]
    fn live_compiled_engine_persists_across_repeated_delta_drains() {
        // 4 repeaters in a ring with an observer watching: stays in LiveCompiled
        // (not CraneliftJIT due to observer) and must NOT recompile on every drain.
        let snap = RegionSnapshot {
            origin: Pos::new(0, 64, 0),
            size: (6, 2, 4),
            data_version: 5023,
            palette: vec![
                "minecraft:stone".into(),
                "minecraft:repeater[delay=1,facing=west,locked=false,powered=true]".into(),
                "minecraft:repeater[delay=1,facing=north,locked=false,powered=false]".into(),
                "minecraft:repeater[delay=1,facing=east,locked=false,powered=false]".into(),
                "minecraft:repeater[delay=1,facing=south,locked=false,powered=false]".into(),
                "minecraft:observer[facing=west,powered=false]".into(),
            ],
            blocks: vec![
                (Pos::new(1, 0, 1), 0),
                (Pos::new(2, 0, 1), 0),
                (Pos::new(2, 0, 2), 0),
                (Pos::new(1, 0, 2), 0),
                (Pos::new(3, 0, 1), 0),
                (Pos::new(1, 1, 1), 1),
                (Pos::new(2, 1, 1), 2),
                (Pos::new(2, 1, 2), 3),
                (Pos::new(1, 1, 2), 4),
                (Pos::new(3, 1, 1), 5),
            ],
            block_entities: vec![],
            comparator_outputs: vec![],
            containers: vec![],
            pending_ticks: vec![ScheduledTickSnapshot {
                pos: Pos::new(1, 1, 1),
                delay: 2,
                priority: -2,
            }],
            entities: vec![],
        };

        let mut engine = FabricRegionEngine::from_snapshot(snap).expect("build engine");
        engine.set_jit_enabled(false);
        let mut buf = vec![0u8; 4096];
        for _ in 0..20 {
            assert_eq!(engine.step_and_write_buffer(1, false, true, false, &mut buf), 0);
        }
        let tier = i64::from_ne_bytes(buf[16..24].try_into().unwrap());
        let compiles = i64::from_ne_bytes(buf[24..32].try_into().unwrap());
        assert_eq!(tier, ExecutionTier::LiveCompiled as i64);
        assert_eq!(compiles, 1, "draining deltas must not drop and recompile CompiledTickEngine");
    }

    #[test]
    fn nested_shulker_box_dispense_and_flush_preserves_contents() {
        let (shulker_id, shulker_contents) = decode_item_spec(
            "minecraft:white_shulker_box|0:64:minecraft:redstone,1:1:minecraft:wooden_shovel",
        );
        assert_eq!(shulker_id, "minecraft:white_shulker_box");
        let inner = shulker_contents.clone().expect("nested shulker items");
        assert_eq!(inner.len(), 2);

        let shulker_stack = ItemStack {
            slot: 0,
            id: shulker_id,
            count: 1,
            contents: shulker_contents,
        };
        assert_eq!(
            encode_item_spec(&shulker_stack),
            "minecraft:white_shulker_box|0:64:minecraft:redstone,1:1:minecraft:wooden_shovel"
        );

        // Dispenser at (1,1,1) facing east holds a filled shulker box; lever at
        // (1,2,1) triggers it so it places the shulker box at (2,1,1) with its
        // inner items intact and flushes both the shulker block and inner slots!
        let snap = RegionSnapshot {
            origin: Pos::new(0, 0, 0),
            size: (5, 4, 4),
            data_version: 0,
            palette: vec![
                "minecraft:stone".into(),
                "minecraft:dispenser[facing=east,triggered=false]".into(),
                "minecraft:lever[face=floor,facing=north,powered=false]".into(),
            ],
            blocks: vec![
                (Pos::new(1, 0, 1), 0),
                (Pos::new(2, 0, 1), 0),
                (Pos::new(1, 1, 1), 1),
                (Pos::new(1, 2, 1), 2),
            ],
            block_entities: vec![Pos::new(1, 1, 1)],
            comparator_outputs: vec![],
            containers: vec![ContainerSnapshot {
                pos: Pos::new(1, 1, 1),
                block_name: "minecraft:dispenser".into(),
                stacks: vec![shulker_stack],
                blocked_slots: 0,
            }],
            pending_ticks: vec![],
            entities: vec![],
        };

        let mut engine = FabricRegionEngine::from_snapshot(snap).expect("build engine");
        engine.use_block(Pos::new(1, 2, 1)).expect("toggle lever");
        engine.step(6, false);
        let deltas = engine.drain_inventory_deltas();
        assert!(
            deltas.iter().any(|d| d.pos == Pos::new(2, 1, 1)
                && d.slot == 0
                && d.count == 64
                && d.item_id == "minecraft:redstone"),
            "expected dispensed shulker inner slot 0 in flushed deltas: {deltas:?}"
        );
        assert!(
            deltas.iter().any(|d| d.pos == Pos::new(2, 1, 1)
                && d.slot == 1
                && d.count == 1
                && d.item_id == "minecraft:wooden_shovel"),
            "expected dispensed shulker inner slot 1 in flushed deltas: {deltas:?}"
        );
    }

    #[test]
    fn batch_edits_debounce_and_autocompile_plus_checkpoint_rewind() {
        let snap = RegionSnapshot {
            origin: Pos::new(0, 0, 0),
            size: (10, 4, 5),
            data_version: 0,
            palette: vec![
                "minecraft:stone".into(),
                "minecraft:lever[face=floor,facing=north,powered=false]".into(),
                "minecraft:repeater[delay=1,facing=west,locked=false,powered=false]".into(),
                "minecraft:redstone_lamp[lit=false]".into(),
            ],
            blocks: vec![
                (Pos::new(2, 0, 2), 0),
                (Pos::new(3, 0, 2), 0),
                (Pos::new(4, 0, 2), 0),
                (Pos::new(5, 0, 2), 0),
                (Pos::new(6, 0, 2), 0),
                (Pos::new(7, 0, 2), 0),
                (Pos::new(2, 1, 2), 1),
                (Pos::new(3, 1, 2), 2),
                (Pos::new(4, 1, 2), 2),
                (Pos::new(5, 1, 2), 2),
                (Pos::new(6, 1, 2), 2),
                (Pos::new(7, 1, 2), 3),
            ],
            block_entities: vec![],
            comparator_outputs: vec![],
            containers: vec![],
            pending_ticks: vec![],
            entities: vec![],
        };

        let mut engine = FabricRegionEngine::from_snapshot(snap).expect("build engine");
        // Batch-edit adds a new repeater delay=2 state (rebuilds behaviours once).
        engine
            .set_blocks_batch(
                &[4, 1, 2, 5, 1, 2],
                &[
                    "minecraft:repeater[delay=2,facing=west,locked=false,powered=false]".into(),
                    "minecraft:repeater[delay=2,facing=west,locked=false,powered=false]".into(),
                ],
            )
            .expect("batch edit");
        // During quiet debounce window, runs instantly in Dynamic mode.
        let st1 = engine.step(2, false);
        assert_eq!(st1.tier, ExecutionTier::Dynamic as u8);
        // After quiet window passes, autocompiles straight back to CraneliftJIT!
        let st2 = engine.step(20, false);
        assert_eq!(st2.tier, ExecutionTier::CraneliftJit as u8);

        // Save checkpoint while lamp is off, flip lever, step until lamp turns on, then rewind!
        let saved_t = engine.save_checkpoint();
        engine.use_block(Pos::new(2, 1, 2)).expect("flip lever");
        engine.step(20, false);
        let deltas_on = engine.drain_block_deltas();
        assert!(!deltas_on.is_empty(), "lamp/repeaters should have turned on");

        let rewound_t = engine.restore_checkpoint().expect("rewind");
        assert_eq!(rewound_t, saved_t);
        let mut buf = vec![0u8; 4096];
        assert_eq!(engine.step_and_write_buffer(0, false, true, true, &mut buf), 0);
        let block_deltas = i64::from_ne_bytes(buf[72..80].try_into().unwrap());
        assert!(block_deltas > 0, "rewind must emit full-sync revert deltas");
    }

    #[test]
    fn live_placed_dropper_into_live_placed_shulker_flushes_item() {
        let snap = RegionSnapshot {
            origin: Pos::new(0, 0, 0),
            size: (6, 4, 6),
            data_version: 0,
            palette: vec!["minecraft:stone".into()],
            blocks: vec![
                (Pos::new(2, 0, 2), 0),
                (Pos::new(2, 0, 3), 0),
                (Pos::new(3, 0, 2), 0),
            ],
            block_entities: vec![],
            comparator_outputs: vec![],
            containers: vec![],
            pending_ticks: vec![],
            entities: vec![],
        };
        let mut engine = FabricRegionEngine::from_snapshot(snap).expect("build engine");
        // Live-place dropper facing south + shulker box at south + stone button on east.
        engine
            .set_blocks_batch(
                &[2, 1, 2, 2, 1, 3, 3, 1, 2],
                &[
                    "minecraft:dropper[facing=south,triggered=false]".into(),
                    "minecraft:shulker_box[facing=up]".into(),
                    "minecraft:stone_button[face=wall,facing=east,powered=false]".into(),
                ],
            )
            .expect("live place dropper + shulker + button");
        engine
            .sync_container(
                Pos::new(2, 1, 2),
                "minecraft:dropper",
                vec![ItemStack {
                    slot: 0,
                    id: "minecraft:redstone".into(),
                    count: 16,
                    contents: None,
                }],
                0,
            )
            .expect("sync dropper items");
        engine.use_block(Pos::new(3, 1, 2)).expect("press button");
        engine.step(6, false);
        let deltas = engine.drain_inventory_deltas();
        assert!(
            deltas.iter().any(|d| d.pos == Pos::new(2, 1, 2)
                && d.slot == 0
                && d.count == 15
                && d.item_id == "minecraft:redstone"),
            "expected dropper decremented to 15: {deltas:?}"
        );
        assert!(
            deltas.iter().any(|d| d.pos == Pos::new(2, 1, 3)
                && d.slot == 0
                && d.count == 1
                && d.item_id == "minecraft:redstone"),
            "expected live-placed shulker box to receive 1 redstone in flushed deltas: {deltas:?}"
        );
    }

    #[test]
    fn unlimited_probes_six_channels_and_rising_edge_trigger() {
        let snap = RegionSnapshot {
            origin: Pos::new(0, 0, 0),
            size: (10, 4, 5),
            data_version: 0,
            palette: vec![
                "minecraft:stone".into(),
                "minecraft:lever[face=floor,facing=north,powered=false]".into(),
                "minecraft:repeater[delay=1,facing=west,locked=false,powered=false]".into(),
                "minecraft:redstone_lamp[lit=false]".into(),
            ],
            blocks: vec![
                (Pos::new(1, 0, 2), 0),
                (Pos::new(2, 0, 2), 0),
                (Pos::new(3, 0, 2), 0),
                (Pos::new(4, 0, 2), 0),
                (Pos::new(5, 0, 2), 0),
                (Pos::new(6, 0, 2), 0),
                (Pos::new(1, 1, 2), 1),
                (Pos::new(2, 1, 2), 2),
                (Pos::new(3, 1, 2), 2),
                (Pos::new(4, 1, 2), 2),
                (Pos::new(5, 1, 2), 2),
                (Pos::new(6, 1, 2), 3),
            ],
            block_entities: vec![],
            comparator_outputs: vec![],
            containers: vec![],
            pending_ticks: vec![],
            entities: vec![],
        };

        let mut engine = FabricRegionEngine::from_snapshot(snap).expect("build engine");
        // Attach 6 simultaneous channels (verifies no 4-channel cap!).
        let mut ids = Vec::new();
        for x in 1..=6 {
            ids.push(engine.add_probe(Pos::new(x, 1, 2)).expect("add probe"));
        }
        assert_eq!(ids, vec![1, 2, 3, 4, 5, 6]);

        // Arm single-shot rising-edge trigger on CH1 (the lever).
        engine.set_probe_trigger(1, true);
        engine.step(6, false);
        engine.use_block(Pos::new(1, 1, 2)).expect("flip lever on");
        engine.step(70, false);

        let packed = engine.fetch_probes_packed();
        assert_eq!(packed[0], 6, "all 6 channels returned");
        assert_eq!(packed[1], 1, "trigger channel CH1");
        assert_eq!(packed[2], PROBE_PRE_TRIGGER as i32, "trigger column aligned");
        // flags bit 2 = frozen, bit 1 = single-shot, bit 0 = armed (cleared after single-shot freeze)
        assert_eq!(packed[3] & 4, 4, "single-shot trigger froze waveform");
        assert_eq!(packed[3] & 1, 0, "single-shot disarmed after capture");

        // Verify CH1..CH6 all propagated to 15 and CH1 has rising edge at triggerCol!
        let stride = 11 + PROBE_HISTORY;
        for ch_idx in 0..6 {
            let base = 6 + ch_idx * stride;
            assert_eq!(packed[base], (ch_idx + 1) as i32);
            assert_eq!(packed[base + 4], 15, "CH{} should be high (15)", ch_idx + 1);
            assert!(
                packed[base + 7] >= 1,
                "CH{} should have recorded at least 1 rising edge",
                ch_idx + 1
            );
        }
        let ch1_samples = &packed[6 + 11..6 + stride];
        assert_eq!(ch1_samples[PROBE_PRE_TRIGGER - 1], 0);
        assert_eq!(ch1_samples[PROBE_PRE_TRIGGER], 15);

        // Removing CH3 leaves 5 channels intact; rearm unfreezes trigger.
        assert!(engine.remove_probe(3));
        engine.rearm_probe_trigger();
        let packed2 = engine.fetch_probes_packed();
        assert_eq!(packed2[0], 5);
        assert_eq!(packed2[3] & 1, 1, "re-armed");
        assert_eq!(packed2[3] & 4, 0, "unfrozen");

        // Verify falling-edge trigger, VCD export, and lock-free mc-lab fuzz snapshot!
        engine.set_probe_trigger_ex(1, 1, 0, true); // Falling edge on CH1
        engine.use_block(Pos::new(1, 1, 2)).expect("flip lever off");
        engine.step(70, false);
        let packed3 = engine.fetch_probes_packed();
        assert_eq!(packed3[3] & 4, 4, "falling-edge trigger froze capture");
        let vcd = engine.export_probes_vcd("demo_line", &["lever".into(), "rep1".into()]);
        assert!(vcd.contains("$timescale 50ms $end"));
        assert!(vcd.contains("$var reg 4 ! CH1_lever $end"));
        assert!(vcd.contains("b1111 !"));
        assert!(vcd.contains("b0000 !"));

        // Verify immediate-halt hardware breakpoint mode (0x80 flag): stops a 100-tick batch on the EXACT rising-edge tick!
        engine.set_probe_trigger_ex(6, 0x80, 0, true); // Breakpoint: rising edge on lamp (CH6)
        engine.use_block(Pos::new(1, 1, 2)).expect("flip lever on for breakpoint");
        let brk_stats = engine.step(100, false);
        assert_eq!(brk_stats.stop_reason, 5, "breakpoint should return stop_reason 5");
        assert!(
            brk_stats.ticks_run <= 12,
            "breakpoint must halt immediately on exact hit tick, not run all 100 ticks (ran {})",
            brk_stats.ticks_run
        );
        let packed_brk = engine.fetch_probes_packed();
        assert_eq!(packed_brk[3] & 4, 4, "breakpoint immediately froze capture on hit tick");
        assert_eq!(packed_brk[3] & 8, 8, "breakpoint flag bit set");
        assert_eq!(packed_brk[3] & 1, 0, "breakpoint auto-disarmed after hit");
        assert_eq!(packed_brk[2], (PROBE_HISTORY - 1) as i32, "trigger col lands on latest tick");

        let fuzz_snap = engine.export_fuzz_snapshot();
        let fuzz_json = fuzz_snap.run_fuzz_json(&crate::fuzz::FuzzRequest {
            preset: "door".into(),
            seeds: 8,
            seed_start: 0,
            origin_span: [1, 1, 1],
            spam_delays: vec![],
            input_local: None,
            uses: 2,
            dwell: 12,
            ticks: 24,
            stop_first: false,
        });
        assert!(
            fuzz_json.contains("\"totalRuns\":8") && fuzz_json.contains("\"passed\":8"),
            "unexpected fuzz JSON: {fuzz_json}"
        );
    }

    #[test]
    fn minecart_and_armor_stand_spawn_step_and_export_positions() {
        let snap = RegionSnapshot {
            origin: Pos::new(0, 64, 0),
            size: (4, 6, 4),
            data_version: 4435,
            palette: vec![
                "minecraft:stone".into(),
                "minecraft:rail[shape=east_west,waterlogged=false]".into(),
            ],
            blocks: vec![
                (Pos::new(1, 0, 1), 0),
                (Pos::new(2, 0, 1), 0),
                (Pos::new(1, 1, 1), 1),
                (Pos::new(2, 1, 1), 1),
            ],
            block_entities: vec![],
            comparator_outputs: vec![],
            containers: vec![],
            pending_ticks: vec![],
            entities: vec![],
        };
        let mut engine = FabricRegionEngine::from_snapshot(snap).expect("build engine");
        let cart_ent = FabricRegionEngine::build_spawned_minecart(
            "minecraft:chest_minecart".into(),
            [1.5, 1.0625, 1.5],
            [0.2, 0.0, 0.0],
            0.0,
            false,
            true,
            vec![],
            vec![],
        );
        let cart_id = engine.spawn_entity(&cart_ent).expect("spawn cart");
        let stand_ent = FabricRegionEngine::build_spawned_body(
            "minecraft:armor_stand".into(),
            [2.5, 4.0, 2.5],
            [0.0, -0.08 * f64::from(0.98_f32), 0.0],
            false,
            vec![],
        );
        let stand_id = engine.spawn_entity(&stand_ent).expect("spawn armor stand");

        engine.step(5, false);
        let exported = engine.export_entities();
        assert_eq!(exported.len(), 14, "2 entities * 7 doubles");
        let mut saw_cart = false;
        let mut saw_stand = false;
        for chunk in exported.as_chunks::<7>().0 {
            let id = chunk[0] as u32;
            if id == cart_id {
                assert!(chunk[1] > 1.5, "minecart should have rolled east: x={}", chunk[1]);
                saw_cart = true;
            } else if id == stand_id {
                assert!(chunk[2] < 4.0, "armor stand should have fallen: y={}", chunk[2]);
                saw_stand = true;
            }
        }
        assert!(saw_cart && saw_stand, "both entities must be exported");
    }

    #[test]
    fn from_snbt_flushes_initial_blocks_and_exports_entity_specs() {
        let snbt = r#"{
            DataVersion: 3700,
            size: [3, 3, 2],
            palette: [
                {Name: "minecraft:stone"},
                {Name: "minecraft:rail", Properties: {shape: "east_west", waterlogged: "false"}}
            ],
            blocks: [
                {pos: [1, 0, 1], state: 0},
                {pos: [1, 1, 1], state: 1}
            ],
            entities: [
                {
                    pos: [1.5d, 1.0625d, 1.5d],
                    blockPos: [1, 1, 1],
                    nbt: {
                        id: "minecraft:minecart",
                        Pos: [1.5d, 1.0625d, 1.5d],
                        Motion: [NaNd, 0.0d, 0.0d],
                        Rotation: [90.0f, 0.0f],
                        OnGround: 1b,
                        Passengers: [
                            {id: "minecraft:shulker", Pos: [1.5d, 1.25d, 1.5d], Peek: 0b, AttachFace: 0b}
                        ]
                    }
                }
            ]
        }"#;
        let (mut engine, dv) =
            FabricRegionEngine::from_snbt(snbt, Pos::new(10, 20, 30)).expect("parse snbt");
        assert_eq!(dv, 3700);
        assert_eq!(engine.size(), (3, 3, 2));

        let mut buf = vec![0u8; 4096];
        let needed = engine.step_and_write_buffer(0, false, true, true, &mut buf);
        assert_eq!(needed, 0);
        let blk_count = i64::from_ne_bytes(buf[72..80].try_into().unwrap());
        assert_eq!(blk_count, 2, "initial full sync must flush both non-air blocks");

        let specs = engine.export_entity_specs();
        assert_eq!(specs.len(), 2, "minecart + shulker rider");
        assert!(specs[0].contains("|minecraft:minecart|") && specs[0].ends_with("|-1"));
        assert!(specs[1].contains("|minecraft:shulker|") && !specs[1].ends_with("|-1"));
    }

    #[test]
    fn boundary_hopper_pushes_into_and_pulls_from_halo_chests() {
        // Region [0..1, 0..1, 0..1]: interior hopper at (0,0,0) facing east
        // Halo chest above at (0,1,0) with 3 stones; empty halo chest east at (1,0,0).
        let snap = RegionSnapshot {
            origin: Pos::new(0, 0, 0),
            size: (1, 1, 1),
            palette: vec![
                "minecraft:air".into(),
                "minecraft:hopper[enabled=true,facing=east]".into(),
                "minecraft:chest[facing=north,type=single,waterlogged=false]".into(),
            ],
            blocks: vec![
                (Pos::new(0, 0, 0), 1),
                (Pos::new(0, 1, 0), 2),
                (Pos::new(1, 0, 0), 2),
            ],
            block_entities: Vec::new(),
            data_version: 0,
            comparator_outputs: Vec::new(),
            containers: vec![
                ContainerSnapshot {
                    pos: Pos::new(0, 0, 0),
                    block_name: "minecraft:hopper".into(),
                    stacks: Vec::new(),
                    blocked_slots: 0,
                },
                ContainerSnapshot {
                    pos: Pos::new(0, 1, 0),
                    block_name: "minecraft:chest".into(),
                    stacks: vec![ItemStack {
                        slot: 0,
                        id: "minecraft:stone".into(),
                        count: 3,
                        contents: None,
                    }],
                    blocked_slots: 0,
                },
                ContainerSnapshot {
                    pos: Pos::new(1, 0, 0),
                    block_name: "minecraft:chest".into(),
                    stacks: Vec::new(),
                    blocked_slots: 0,
                },
            ],
            pending_ticks: Vec::new(),
            entities: Vec::new(),
        };
        let mut engine = FabricRegionEngine::from_snapshot(snap).expect("bind");
        engine.step(25, false);
        let deltas = engine.drain_inventory_deltas();
        assert!(
            deltas
                .iter()
                .any(|d| d.pos == Pos::new(1, 0, 0) && d.item_id == "minecraft:stone" && d.count >= 1),
            "interior hopper must flush pushed items to distance-1 halo chest: {deltas:?}"
        );
        assert!(
            deltas
                .iter()
                .any(|d| d.pos == Pos::new(0, 1, 0) && d.count < 3),
            "interior hopper must flush decremented source halo chest above: {deltas:?}"
        );
    }

    #[test]
    fn boundary_dropper_ejects_item_across_sim_bounds() {
        // Dropper at (0,0,0) facing east (+X, outside 1x1x1 region), button on west? Use redstone_block in halo (-1,0,0).
        let snap = RegionSnapshot {
            origin: Pos::new(0, 0, 0),
            size: (1, 1, 1),
            palette: vec![
                "minecraft:air".into(),
                "minecraft:dropper[facing=east,triggered=false]".into(),
            ],
            blocks: vec![(Pos::new(0, 0, 0), 1)],
            block_entities: Vec::new(),
            data_version: 0,
            comparator_outputs: Vec::new(),
            containers: vec![ContainerSnapshot {
                pos: Pos::new(0, 0, 0),
                block_name: "minecraft:dropper".into(),
                stacks: vec![ItemStack {
                    slot: 0,
                    id: "minecraft:diamond".into(),
                    count: 2,
                    contents: None,
                }],
                blocked_slots: 0,
            }],
            pending_ticks: Vec::new(),
            entities: Vec::new(),
        };
        let mut engine = FabricRegionEngine::from_snapshot(snap).expect("bind");
        engine
            .set_block(Pos::new(-1, 0, 0), "minecraft:redstone_block")
            .expect("power dropper from halo");
        engine.step(6, false);
        let exited = engine.drain_exited_items();
        assert_eq!(exited.len(), 1, "expected 1 exited diamond item: {exited:?}");
        assert!(exited[0].starts_with("minecraft:diamond|1|"), "spec={}", exited[0]);
    }

    #[test]
    fn boundary_minecart_exits_sim_bounds_cleanly() {
        let cart = FabricRegionEngine::build_spawned_minecart(
            "minecraft:minecart".into(),
            [1.5, 1.0625, 0.5],
            [0.6, 0.0, 0.0],
            0.0,
            false,
            true,
            Vec::new(),
            Vec::new(),
        );
        let snap = RegionSnapshot {
            origin: Pos::new(0, 0, 0),
            size: (2, 2, 1),
            palette: vec![
                "minecraft:air".into(),
                "minecraft:stone".into(),
                "minecraft:rail[shape=east_west,waterlogged=false]".into(),
            ],
            blocks: vec![
                (Pos::new(0, 0, 0), 1),
                (Pos::new(1, 0, 0), 1),
                (Pos::new(2, 0, 0), 1),
                (Pos::new(0, 1, 0), 2),
                (Pos::new(1, 1, 0), 2),
                (Pos::new(2, 1, 0), 2),
            ],
            block_entities: Vec::new(),
            data_version: 0,
            comparator_outputs: Vec::new(),
            containers: Vec::new(),
            pending_ticks: Vec::new(),
            entities: vec![cart],
        };
        let mut engine = FabricRegionEngine::from_snapshot(snap).expect("bind");
        engine.step(5, false);
        let exited = engine.drain_exited_minecarts();
        assert_eq!(exited.len(), 1, "minecart rolling past x=2 must exit: {exited:?}");
        assert!(engine.export_entities().is_empty(), "exited minecart must be removed from native");
    }

    #[test]
    fn fast_batch_minecart_exits_at_exact_boundary_without_overshooting() {
        // 8x3x1 powered-rail strip; starts empty so Tier 1/2 compiles first,
        // then adopts a chest minecart and runs a 200-tick fast batch.
        let mut blocks = Vec::new();
        for x in 0..8 {
            blocks.push((Pos::new(x, 0, 0), 1));
            blocks.push((Pos::new(x, 1, 0), 2));
        }
        let snap = RegionSnapshot {
            origin: Pos::new(0, 0, 0),
            size: (8, 3, 1),
            palette: vec![
                "minecraft:air".into(),
                "minecraft:stone".into(),
                "minecraft:powered_rail[powered=true,shape=east_west,waterlogged=false]".into(),
            ],
            blocks,
            block_entities: Vec::new(),
            data_version: 0,
            comparator_outputs: Vec::new(),
            containers: Vec::new(),
            pending_ticks: Vec::new(),
            entities: Vec::new(),
        };
        let mut engine = FabricRegionEngine::from_snapshot(snap).expect("bind");
        // Warm up so Tier 1 / Tier 2 activates on the empty region.
        engine.step(20, false);

        let cart = FabricRegionEngine::build_spawned_minecart(
            "minecraft:chest_minecart".into(),
            [0.5, 1.0625, 0.5],
            [0.4, 0.0, 0.0],
            0.0,
            false,
            true,
            vec![ItemStack {
                slot: 0,
                id: "minecraft:diamond".into(),
                count: 3,
                contents: None,
            }],
            Vec::new(),
        );
        engine.spawn_entity(&cart).expect("adopt chest_minecart");

        // Single 200-tick fast batch (like a 200x region).
        engine.step(200, false);
        let exited = engine.drain_exited_minecarts();
        assert_eq!(exited.len(), 1, "chest minecart must exit cleanly: {exited:?}");
        let parts: Vec<&str> = exited[0].split('|').collect();
        let lx: f64 = parts[1].parse().expect("lx");
        let ly: f64 = parts[2].parse().expect("ly");
        let vx: f64 = parts[4].parse().expect("vx");
        assert!(
            (8.0..=9.5).contains(&lx),
            "cart must exit right across x=8 without overshooting into margin air: lx={lx}, spec={}",
            exited[0]
        );
        assert!(ly >= 0.9, "cart must not fall into void before exiting: ly={ly}");
        assert!(vx > 0.2, "cart must keep forward momentum on exit: vx={vx}");
        assert!(
            parts[8].contains("0:3:minecraft:diamond"),
            "chest minecart inventory must survive exit: {}",
            parts[8]
        );
        assert!(engine.export_entities().is_empty());
    }

    #[test]
    fn dispenser_arrow_hits_interior_target_block() {
        let snap = RegionSnapshot {
            origin: Pos::new(0, 0, 0),
            size: (5, 3, 1),
            palette: vec![
                "minecraft:air".into(),
                "minecraft:dispenser[facing=east,triggered=false]".into(),
                "minecraft:target[power=0]".into(),
            ],
            blocks: vec![(Pos::new(0, 1, 0), 1), (Pos::new(4, 1, 0), 2)],
            block_entities: Vec::new(),
            data_version: 0,
            comparator_outputs: Vec::new(),
            containers: vec![ContainerSnapshot {
                pos: Pos::new(0, 1, 0),
                block_name: "minecraft:dispenser".into(),
                stacks: vec![ItemStack {
                    slot: 0,
                    id: "minecraft:arrow".into(),
                    count: 4,
                    contents: None,
                }],
                blocked_slots: 0,
            }],
            pending_ticks: Vec::new(),
            entities: Vec::new(),
        };
        let mut engine = FabricRegionEngine::from_snapshot(snap).expect("bind");
        engine
            .set_block(Pos::new(-1, 1, 0), "minecraft:redstone_block")
            .expect("power dispenser");
        engine.step(12, false);
        let desc = engine
            .sim
            .registry()
            .descriptor(engine.sim.world().get(Pos::new(4, 1, 0)))
            .unwrap_or("");
        assert!(
            desc.starts_with("minecraft:target[power=") && desc != "minecraft:target[power=0]",
            "dispenser arrow must hit interior target block and emit power: got {desc}"
        );
        assert!(engine.drain_exited_arrows().is_empty());
    }

    #[test]
    fn dispenser_arrow_exits_region_without_swallowing_halo_target() {
        let snap = RegionSnapshot {
            origin: Pos::new(0, 0, 0),
            size: (3, 3, 1),
            palette: vec![
                "minecraft:air".into(),
                "minecraft:dispenser[facing=east,triggered=false]".into(),
                "minecraft:target[power=0]".into(),
            ],
            blocks: vec![
                (Pos::new(0, 1, 0), 1),
                // Halo target block just outside sim_bounds (x=3 >= size.0=3)
                (Pos::new(3, 1, 0), 2),
            ],
            block_entities: Vec::new(),
            data_version: 0,
            comparator_outputs: Vec::new(),
            containers: vec![ContainerSnapshot {
                pos: Pos::new(0, 1, 0),
                block_name: "minecraft:dispenser".into(),
                stacks: vec![ItemStack {
                    slot: 0,
                    id: "minecraft:arrow".into(),
                    count: 4,
                    contents: None,
                }],
                blocked_slots: 0,
            }],
            pending_ticks: Vec::new(),
            entities: Vec::new(),
        };
        let mut engine = FabricRegionEngine::from_snapshot(snap).expect("bind");
        engine
            .set_block(Pos::new(-1, 1, 0), "minecraft:redstone_block")
            .expect("power dispenser");
        engine.step(12, false);
        let exited = engine.drain_exited_arrows();
        assert_eq!(exited.len(), 1, "arrow heading into halo target must exit to host: {exited:?}");
        let parts: Vec<&str> = exited[0].split('|').collect();
        let vx: f64 = parts[4].parse().expect("vx");
        assert!(vx > 0.5, "exited arrow must keep east velocity: vx={vx}, spec={}", exited[0]);
        let halo_desc = engine
            .sim
            .registry()
            .descriptor(engine.sim.world().get(Pos::new(3, 1, 0)))
            .unwrap_or("");
        assert_eq!(
            halo_desc, "minecraft:target[power=0]",
            "halo target must remain untouched so host vanilla world handles the impact"
        );
    }

    #[test]
    fn pulse_stretch_catches_sub_batch_observer_pulse() {
        // Region 2x1x1: lever at (0,0,0), boundary observer at (1,0,0) facing west (watches lever, outputs east).
        let snap = RegionSnapshot {
            origin: Pos::new(0, 0, 0),
            size: (2, 1, 1),
            palette: vec![
                "minecraft:air".into(),
                "minecraft:lever[face=floor,facing=north,powered=false]".into(),
                "minecraft:observer[facing=west,powered=false]".into(),
            ],
            blocks: vec![(Pos::new(0, 0, 0), 1), (Pos::new(1, 0, 0), 2)],
            block_entities: Vec::new(),
            data_version: 0,
            comparator_outputs: Vec::new(),
            containers: Vec::new(),
            pending_ticks: Vec::new(),
            entities: Vec::new(),
        };
        let mut engine = FabricRegionEngine::from_snapshot(snap).expect("bind");
        engine.set_pulse_stretch(true);
        // Flip lever and run 5 ticks at once (observer fires at tick 1 and turns off at tick 3!).
        engine.use_block(Pos::new(0, 0, 0)).expect("flip lever");
        engine.step(5, false);
        let d1 = engine.drain_block_deltas();
        let palette = engine.palette_descriptors_since(0);
        let obs_on = d1.as_chunks::<4>().0.iter().any(|c| {
            c[0] == 1
                && c[1] == 0
                && c[2] == 0
                && palette
                    .get(c[3] as usize)
                    .is_some_and(|s| s.contains("observer") && s.contains("powered=true"))
        });
        assert!(obs_on, "flush 1 must stretch the missed 2-tick observer pulse: {d1:?}");

        // Next flush holds the stretched pulse for 1 more vanilla tick — even if
        // a vanilla halo block (e.g. a copper bulb) mutates and dirties the same
        // 256-cell page!
        engine
            .set_block(Pos::new(2, 0, 0), "minecraft:redstone_lamp[lit=true]")
            .expect("halo lamp turns on");
        engine.step(1, false);
        let d2 = engine.drain_block_deltas();
        assert!(
            !d2.as_chunks::<4>().0.iter().any(|c| c[0] == 1 && c[1] == 0 && c[2] == 0),
            "flush 2 must hold pulse active even when halo dirties page: {d2:?}"
        );

        // Following flush cleanly releases back to powered=false.
        engine.step(1, false);
        let d3 = engine.drain_block_deltas();
        let palette = engine.palette_descriptors_since(0);
        let obs_off = d3.as_chunks::<4>().0.iter().any(|c| {
            c[0] == 1
                && c[1] == 0
                && c[2] == 0
                && palette
                    .get(c[3] as usize)
                    .is_some_and(|s| s.contains("observer") && s.contains("powered=false"))
        });
        assert!(obs_off, "flush 3 must release stretched pulse back to powered=false: {d3:?}");
    }

    #[test]
    fn tick_history_records_repeater_observer_piston_and_scrubs_losslessly() {
        // Circuit along X (y=1, z=1) on stone floor (y=0, z=1):
        //   (1,1,1): lever (facing east)
        //   (2,1,1): repeater delay=2 facing west (reads lever, outputs east -> powers at tick 4)
        //   (3,1,1): observer facing west (watches repeater, outputs east)
        //   (4,1,1): repeater delay=2 facing west (reads observer, outputs east)
        //   (5,1,1): sticky_piston facing east (pushes iron_block at (6,1,1) -> (7,1,1))
        //   (6,1,1): iron_block
        let snap = RegionSnapshot {
            origin: Pos::new(0, 64, 0),
            size: (10, 3, 3),
            data_version: 5023,
            palette: vec![
                "minecraft:stone".into(),
                "minecraft:lever[face=floor,facing=east,powered=false]".into(),
                "minecraft:repeater[delay=2,facing=west,locked=false,powered=false]".into(),
                "minecraft:observer[facing=west,powered=false]".into(),
                "minecraft:piston[extended=false,facing=east]".into(),
                "minecraft:iron_block".into(),
            ],
            blocks: vec![
                (Pos::new(1, 0, 1), 0),
                (Pos::new(2, 0, 1), 0),
                (Pos::new(3, 0, 1), 0),
                (Pos::new(4, 0, 1), 0),
                (Pos::new(5, 0, 1), 0),
                (Pos::new(6, 0, 1), 0),
                (Pos::new(7, 0, 1), 0),
                (Pos::new(1, 1, 1), 1),
                (Pos::new(2, 1, 1), 2),
                (Pos::new(3, 1, 1), 3),
                (Pos::new(4, 1, 1), 2),
                (Pos::new(5, 1, 1), 4),
                (Pos::new(6, 1, 1), 5),
            ],
            block_entities: vec![],
            comparator_outputs: vec![],
            containers: vec![],
            pending_ticks: vec![],
            entities: vec![],
        };

        let watch = [
            Pos::new(1, 1, 1),
            Pos::new(2, 1, 1),
            Pos::new(3, 1, 1),
            Pos::new(4, 1, 1),
            Pos::new(5, 1, 1),
            Pos::new(6, 1, 1),
            Pos::new(7, 1, 1),
        ];
        let capture_row = |eng: &FabricRegionEngine| -> Vec<String> {
            let reg = eng.sim.registry();
            watch
                .iter()
                .map(|&p| {
                    let sid = eng.sim.world().get(p);
                    reg.descriptor(sid).unwrap_or("minecraft:air").to_string()
                })
                .collect()
        };

        let mut engine = FabricRegionEngine::from_snapshot(snap).expect("build engine");
        assert_eq!(engine.history_info(), [0, 0, -1, -1, -1]);

        engine.set_history_recording(true, 512);
        assert_eq!(engine.history_info(), [1, 1, 0, 0, 0]);

        let mut recorded_rows: Vec<Vec<String>> = Vec::with_capacity(21);
        recorded_rows.push(capture_row(&engine)); // frame 0 (lever off)

        // Flip lever between frame 0 and frame 1, then step 20 ticks one-by-one to capture reference.
        engine.use_block(Pos::new(1, 1, 1)).expect("flip lever");
        for _ in 0..20 {
            engine.step(1, false);
            recorded_rows.push(capture_row(&engine));
        }

        // Verify the circuit actually animated (repeater, observer, and piston all fired).
        assert_eq!(engine.history_info(), [1, 21, 20, 0, 20]);
        assert!(
            recorded_rows
                .iter()
                .any(|row| row[2].contains("observer") && row[2].contains("powered=true")),
            "observer should fire during 20-tick sequence"
        );
        assert!(
            recorded_rows
                .iter()
                .any(|row| row[5].contains("moving_piston") || row[6].contains("moving_piston")),
            "piston should pass through mid-flight moving_piston during 20-tick sequence"
        );
        assert!(
            recorded_rows
                .iter()
                .any(|row| row[4].contains("extended=true") && row[6] == "minecraft:iron_block"),
            "sticky piston should extend iron_block to (7,1,1)"
        );

        // Drain current deltas so flushed_states matches frame 20.
        let _ = engine.drain_block_deltas();

        // Scrub backward to frame 5 (relative -15) and verify exact state + instant full sync deltas!
        let t5 = engine.scrub_history(-15, true).expect("scrub back to 5");
        assert_eq!(t5, 5);
        assert_eq!(engine.history_info(), [1, 21, 5, 0, 20]);
        assert_eq!(capture_row(&engine), recorded_rows[5]);
        let revert_deltas = engine.drain_block_deltas();
        assert!(
            !revert_deltas.is_empty(),
            "scrubbing backward must emit full-sync block deltas immediately"
        );

        // Scrub forward to frame 15 (relative +10) and verify exact state!
        let t15 = engine.scrub_history(10, true).expect("scrub forward to 15");
        assert_eq!(t15, 15);
        assert_eq!(engine.history_info(), [1, 21, 15, 0, 20]);
        assert_eq!(capture_row(&engine), recorded_rows[15]);

        // Scrub directly (absolute) to frame 0 -> lever must be unpowered!
        let t0 = engine.scrub_history(0, false).expect("scrub to frame 0");
        assert_eq!(t0, 0);
        assert_eq!(capture_row(&engine), recorded_rows[0]);

        // Out-of-range absolute scrub fails cleanly without moving cursor.
        assert!(engine.scrub_history(21, false).is_err());
        assert!(engine.scrub_history(-1, false).is_err());
        assert_eq!(engine.history_info()[2], 0);

        // Scrub to frame 3 (repeater 1 has a pending scheduled tick in flight!), then resume cleanly!
        let t3 = engine.scrub_history(3, false).expect("scrub to frame 3");
        assert_eq!(t3, 3);
        assert_eq!(capture_row(&engine), recorded_rows[3]);
        assert!(
            engine.pending_tick_count() > 0,
            "hidden scheduled ticks must be preserved at frame 3"
        );

        // Step 17 more ticks from frame 3 -> future frames 4..20 truncate & re-simulate identically!
        for (expected_frame, expected_row) in recorded_rows.iter().enumerate().skip(4) {
            engine.step(1, false);
            assert_eq!(
                &capture_row(&engine),
                expected_row,
                "resumed state at tick {expected_frame} must match original recording 100%"
            );
        }
        assert_eq!(engine.history_info(), [1, 21, 20, 0, 20]);
    }

    #[test]
    fn tick_history_ring_buffer_eviction_and_branch_truncation() {
        let snap = RegionSnapshot {
            origin: Pos::new(0, 64, 0),
            size: (5, 2, 1),
            data_version: 5023,
            palette: vec![
                "minecraft:stone".into(),
                "minecraft:lever[face=floor,facing=east,powered=false]".into(),
                "minecraft:repeater[delay=1,facing=west,locked=false,powered=false]".into(),
                "minecraft:redstone_lamp[lit=false]".into(),
            ],
            blocks: vec![
                (Pos::new(0, 0, 0), 0),
                (Pos::new(1, 0, 0), 0),
                (Pos::new(2, 0, 0), 0),
                (Pos::new(0, 1, 0), 1),
                (Pos::new(1, 1, 0), 2),
                (Pos::new(2, 1, 0), 3),
            ],
            block_entities: vec![],
            comparator_outputs: vec![],
            containers: vec![],
            pending_ticks: vec![],
            entities: vec![],
        };

        let mut engine = FabricRegionEngine::from_snapshot(snap).expect("build engine");
        // Small capacity (40 frames) while stepping 80 ticks -> spans keyframes 0, 32, 64 and evicts 0..=40!
        engine.set_history_recording(true, 40);
        for tick in 0..80 {
            if tick == 10 || tick == 45 || tick == 68 {
                engine.use_block(Pos::new(0, 1, 0)).expect("toggle lever");
            }
            engine.step(1, false);
        }
        // Frames 41..=80 (40 frames total) retained.
        let info = engine.history_info();
        assert_eq!(info, [1, 40, 39, 41, 80]);

        // Scrub to oldest retained frame (idx 0 -> tick 41, lever ON from tick 10)
        assert_eq!(engine.scrub_history(0, false).expect("scrub oldest"), 41);
        let lamp_at_41 = engine
            .sim
            .registry()
            .descriptor(engine.sim.world().get(Pos::new(2, 1, 0)))
            .unwrap()
            .to_string();
        assert_eq!(lamp_at_41, "minecraft:redstone_lamp[lit=true]");

        // Scrub to tick 55 (idx 14, after tick-45 toggle turned lever OFF -> lamp OFF)
        assert_eq!(engine.scrub_history(14, false).expect("scrub mid"), 55);
        let lamp_at_55 = engine
            .sim
            .registry()
            .descriptor(engine.sim.world().get(Pos::new(2, 1, 0)))
            .unwrap()
            .to_string();
        assert_eq!(lamp_at_55, "minecraft:redstone_lamp[lit=false]");

        // Scrub to tick 75 (idx 34, after tick-68 toggle turned lever ON -> lamp ON)
        assert_eq!(engine.scrub_history(34, false).expect("scrub near end"), 75);
        let lamp_at_75 = engine
            .sim
            .registry()
            .descriptor(engine.sim.world().get(Pos::new(2, 1, 0)))
            .unwrap()
            .to_string();
        assert_eq!(lamp_at_75, "minecraft:redstone_lamp[lit=true]");

        // Branch from tick 55 (idx 14): place a redstone_block at (3,1,0) next to lamp -> truncates future!
        assert_eq!(engine.scrub_history(14, false).expect("scrub to branch"), 55);
        engine
            .set_block(Pos::new(3, 1, 0), "minecraft:redstone_block")
            .expect("place redstone block");
        engine.step(5, false);
        assert_eq!(engine.history_info(), [1, 20, 19, 41, 60]);
        let lamp_branched = engine
            .sim
            .registry()
            .descriptor(engine.sim.world().get(Pos::new(2, 1, 0)))
            .unwrap()
            .to_string();
        assert_eq!(lamp_branched, "minecraft:redstone_lamp[lit=true]");

        // Scrub back to idx 14 (before set_block) and forward to idx 19 (after set_block)!
        assert_eq!(engine.scrub_history(14, false).expect("before branch"), 55);
        assert_eq!(
            engine
                .sim
                .registry()
                .descriptor(engine.sim.world().get(Pos::new(3, 1, 0)))
                .unwrap(),
            "minecraft:air"
        );
        assert_eq!(engine.scrub_history(19, false).expect("after branch"), 60);
        assert_eq!(
            engine
                .sim
                .registry()
                .descriptor(engine.sim.world().get(Pos::new(3, 1, 0)))
                .unwrap(),
            "minecraft:redstone_block"
        );

        // Turning recording off preserves recorded frames for scrubbing; clear wipes them.
        engine.set_history_recording(false, 512);
        assert_eq!(engine.history_info()[0], 0);
        assert_eq!(engine.history_info()[1], 20);
        assert_eq!(engine.scrub_history(-100, true).expect("clamped relative"), 41);
        assert_eq!(engine.scrub_history(100, true).expect("clamped forward"), 60);

        engine.clear_history();
        assert_eq!(engine.history_info(), [0, 0, -1, -1, -1]);
        assert!(engine.scrub_history(-1, true).is_err());
    }

    #[test]
    fn activity_tracking_disabled_by_default_and_tracks_wavefront_and_heatmap() {
        // 4x1x1 repeater chain: lever at (0,0,0), three 1-tick repeaters at x=1,2,3.
        let snap = RegionSnapshot {
            origin: Pos::new(0, 0, 0),
            size: (4, 1, 1),
            palette: vec![
                "minecraft:air".into(),
                "minecraft:lever[face=floor,facing=north,powered=false]".into(),
                "minecraft:repeater[delay=1,facing=west,locked=false,powered=false]".into(),
            ],
            blocks: vec![
                (Pos::new(0, 0, 0), 1),
                (Pos::new(1, 0, 0), 2),
                (Pos::new(2, 0, 0), 2),
                (Pos::new(3, 0, 0), 2),
            ],
            block_entities: Vec::new(),
            data_version: 0,
            comparator_outputs: Vec::new(),
            containers: Vec::new(),
            pending_ticks: Vec::new(),
            entities: Vec::new(),
        };
        let mut engine = FabricRegionEngine::from_snapshot(snap).expect("bind");
        assert!(!engine.activity_tracking(), "activity tracking must default to off");

        // Stepping while disabled records nothing.
        engine.use_block(Pos::new(0, 0, 0)).expect("flip lever on");
        engine.step(8, false);
        let _ = engine.drain_block_deltas();
        assert!(engine.fetch_activity_voxels(0, 64).is_empty());
        assert!(engine.fetch_activity_voxels(1, 64).is_empty());

        // Enable tracking; static blocks must not produce false positives.
        engine.set_activity_tracking(true);
        assert!(engine.activity_tracking());
        assert!(engine.fetch_activity_voxels(0, 64).is_empty());

        // Toggle lever off -> wavefront propagates x=0 -> x=1 (t+2) -> x=2 (t+4) -> x=3 (t+6).
        engine.use_block(Pos::new(0, 0, 0)).expect("flip lever off");
        let _ = engine.drain_block_deltas();
        engine.step(6, false);
        let _ = engine.drain_block_deltas();

        let wf = engine.fetch_activity_voxels(0, 64);
        let wf_voxels = wf.as_chunks::<4>().0;
        assert!(wf_voxels.len() >= 3, "wavefront must capture propagating repeaters: {wf_voxels:?}");
        // Leading edge (x=3) flipped most recently, so it must outrank x=1!
        let pos_intensity = |tx: i32| {
            wf_voxels
                .iter()
                .find(|v| v[0] == tx && v[1] == 0 && v[2] == 0)
                .map(|v| v[3])
                .unwrap_or(0)
        };
        assert!(
            pos_intensity(3) > pos_intensity(1),
            "leading edge x=3 ({}) must be brighter than trailing x=1 ({})",
            pos_intensity(3),
            pos_intensity(1)
        );

        // Toggle lever rapidly so x=0 & x=1 toggle many more times than x=3 -> heatmap ranks hottest first!
        for _ in 0..4 {
            engine.use_block(Pos::new(0, 0, 0)).expect("toggle lever");
            let _ = engine.drain_block_deltas();
            engine.step(1, false);
            let _ = engine.drain_block_deltas();
        }
        let hm = engine.fetch_activity_voxels(1, 64);
        let hm_voxels = hm.as_chunks::<4>().0;
        assert!(!hm_voxels.is_empty(), "heatmap must contain active cells");
        assert_eq!(hm_voxels[0][3], 255, "hottest heatmap cell must normalize to 255");
        assert_eq!(
            hm_voxels[0][0], 0,
            "rapidly toggled lever at x=0 must rank hottest: {hm_voxels:?}"
        );
    }

    #[test]
    fn visual_map_only_tracks_map_opaque_surface_under_glass_and_dust() {
        // Interior column (1, y, 1) inside a 3x6x3 region:
        // y=1: white_concrete (map-visible pixel)
        // y=2: sticky_piston facing east -> wait: simplest direct test:
        // y=1: stone, y=2: white_concrete (top map-opaque pixel), y=3: glass, y=4: redstone_wire
        // Overhead dust toggling at y=4 must be skipped under VISUAL_MAP_ONLY, while
        // the map-opaque surface at y=2 changing (e.g. piston pushing concrete into y=2 or y=1)
        // must flush!
        let snap = RegionSnapshot {
            origin: Pos::new(0, 0, 0),
            size: (3, 6, 3),
            data_version: 0,
            palette: vec![
                "minecraft:air".into(),
                "minecraft:stone".into(),
                "minecraft:white_concrete".into(),
                "minecraft:glass".into(),
                "minecraft:redstone_wire[east=none,north=none,power=0,south=none,west=none]".into(),
                "minecraft:redstone_lamp[lit=false]".into(),
            ],
            blocks: vec![
                (Pos::new(1, 1, 1), 1),
                (Pos::new(1, 2, 1), 5), // lamp at y=2 (map-opaque surface!)
                (Pos::new(1, 3, 1), 3), // glass above (MapColor.NONE)
                (Pos::new(1, 4, 1), 4), // dust above glass (MapColor.NONE)
            ],
            block_entities: Vec::new(),
            comparator_outputs: Vec::new(),
            containers: Vec::new(),
            pending_ticks: Vec::new(),
            entities: Vec::new(),
        };
        let mut engine = FabricRegionEngine::from_snapshot(snap).expect("bind");
        engine.set_visual_skip_mask(VISUAL_MAP_ONLY);
        // Overhead glass+dust at y=3,4 must NOT hide the map-opaque lamp at y=2!
        assert_eq!(
            engine.column_top_y[4],
            2,
            "column_top_y must ignore MapColor.NONE glass and redstone_wire"
        );
        // Power the interior lamp at y=2 (from redstone_block at (1,1,1) -> wait, place redstone_block at (0,2,1))
        engine
            .set_block(Pos::new(0, 2, 1), "minecraft:redstone_block")
            .expect("power lamp");
        engine.step(2, false);
        let deltas = engine.drain_block_deltas();
        let flushed_lamp = deltas
            .as_chunks::<4>()
            .0
            .iter()
            .any(|c| c[0] == 1 && c[1] == 2 && c[2] == 1);
        assert!(
            flushed_lamp,
            "VISUAL_MAP_ONLY must flush map-opaque surface changes under overhead glass/dust: {deltas:?}"
        );
    }

    #[test]
    fn map_opaque_matches_vanilla_map_color_none_blocks() {
        for transparent in [
            "minecraft:air",
            "minecraft:glass",
            "minecraft:glass_pane",
            "minecraft:player_head[rotation=0]",
            "minecraft:player_wall_head[facing=north]",
            "minecraft:skeleton_skull[rotation=0]",
            "minecraft:end_rod[facing=up]",
            "minecraft:flower_pot",
            "minecraft:potted_oak_sapling",
            "minecraft:tripwire[attached=false]",
            "minecraft:barrier",
            "minecraft:redstone_wire[power=15]",
            "minecraft:stone_button[powered=true]",
        ] {
            assert!(
                !is_map_opaque_block(transparent),
                "{transparent} must be MapColor.NONE (non-opaque)"
            );
        }
        for opaque in [
            "minecraft:white_concrete",
            "minecraft:slime_block",
            "minecraft:honey_block",
            "minecraft:piston_head[facing=up,short=false,type=sticky]",
            "minecraft:redstone_lamp[lit=true]",
            "minecraft:stone",
        ] {
            assert!(
                is_map_opaque_block(opaque),
                "{opaque} must be map-opaque"
            );
        }
    }

    #[test]
    fn visual_map_only_clears_ghost_intermediate_layer_when_multiple_layers_slide_away() {
        // Interior column (1, y, 1) with 3 stacked opaque layers (y=1, y=3, y=5)
        // under glass at y=6. When BOTH y=5 AND y=3 clear to air in one batch
        // (and y=1 changes color), VISUAL_MAP_ONLY must emit:
        //   - (1, 5, 1) -> AIR (old top)
        //   - (1, 3, 1) -> AIR (intermediate ghost layer cleared!)
        //   - (1, 1, 1) -> red_concrete (newly exposed lower surface)
        let snap = RegionSnapshot {
            origin: Pos::new(0, 0, 0),
            size: (3, 8, 3),
            data_version: 5023,
            palette: vec![
                "minecraft:air".into(),
                "minecraft:white_concrete".into(),
                "minecraft:blue_concrete".into(),
                "minecraft:red_concrete".into(),
                "minecraft:glass".into(),
            ],
            blocks: vec![
                (Pos::new(1, 1, 1), 2), // bottom layer: blue_concrete
                (Pos::new(1, 3, 1), 1), // middle layer: white_concrete
                (Pos::new(1, 5, 1), 1), // top layer: white_concrete
                (Pos::new(1, 6, 1), 4), // overhead glass (MapColor.NONE)
            ],
            block_entities: Vec::new(),
            comparator_outputs: Vec::new(),
            containers: Vec::new(),
            pending_ticks: Vec::new(),
            entities: Vec::new(),
        };
        let mut engine = FabricRegionEngine::from_snapshot(snap).expect("bind");
        engine.set_visual_skip_mask(VISUAL_MAP_ONLY);
        assert_eq!(engine.column_top_y[4], 5);

        // Mutate directly inside the simulation world before draining (simulating
        // a multi-tick piston batch where both y=5 and y=3 slide away and y=1 updates).
        let red_id = engine
            .sim
            .registry()
            .get("minecraft:red_concrete")
            .expect("red_concrete interned");
        engine.sim.world_mut().set(Pos::new(1, 1, 1), red_id);
        engine.sim.world_mut().set(Pos::new(1, 3, 1), StateId::AIR);
        engine.sim.world_mut().set(Pos::new(1, 5, 1), StateId::AIR);

        let deltas = engine.drain_block_deltas();
        let chunks = deltas.as_chunks::<4>().0;
        let has_y5_air = chunks.iter().any(|c| c[0] == 1 && c[1] == 5 && c[2] == 1 && c[3] == 0);
        let has_y3_air = chunks.iter().any(|c| c[0] == 1 && c[1] == 3 && c[2] == 1 && c[3] == 0);
        let has_y1_red = chunks
            .iter()
            .any(|c| c[0] == 1 && c[1] == 1 && c[2] == 1 && c[3] == i32::from(red_id.raw()));
        assert!(has_y5_air, "must clear old top y=5 to AIR: {deltas:?}");
        assert!(has_y3_air, "must clear ghost intermediate layer y=3 to AIR: {deltas:?}");
        assert!(has_y1_red, "must expose updated lower layer y=1 red_concrete: {deltas:?}");
        assert_eq!(engine.column_top_y[4], 1);
        assert_eq!(engine.flushed_states.get(1, 5, 1), StateId::AIR);
        assert_eq!(engine.flushed_states.get(1, 3, 1), StateId::AIR);
        assert_eq!(engine.flushed_states.get(1, 1, 1), red_id);
    }

    #[test]
    fn visual_map_only_keeps_column_top_y_in_sync_after_rewind_and_mode_switch() {
        // Reproduces the Rubik's Cube Orange (2,2) bug:
        // 1. Initial top surface is orange_wool at y=4. Checkpoint saved.
        // 2. Under VISUAL_MAP_ONLY, a higher layer blue_wool appears at y=5 -> column_top_y = 5.
        // 3. Rewind restores y=5 -> AIR, y=4 -> orange_wool (full sync sets effective_mask=0).
        //    column_top_y MUST drop back from 5 to 4!
        // 4. Subsequent move drops y=4 -> AIR and exposes lime_wool at y=2: MUST NOT be skipped!
        let snap = RegionSnapshot {
            origin: Pos::new(0, 0, 0),
            size: (3, 7, 3),
            data_version: 5023,
            palette: vec![
                "minecraft:air".into(),
                "minecraft:orange_wool".into(),
                "minecraft:blue_wool".into(),
                "minecraft:lime_wool".into(),
            ],
            blocks: vec![
                (Pos::new(1, 2, 1), 3), // lime_wool
                (Pos::new(1, 4, 1), 1), // orange_wool (initial top)
            ],
            block_entities: Vec::new(),
            comparator_outputs: Vec::new(),
            containers: Vec::new(),
            pending_ticks: Vec::new(),
            entities: Vec::new(),
        };
        let mut engine = FabricRegionEngine::from_snapshot(snap).expect("bind");
        engine.set_visual_skip_mask(VISUAL_MAP_ONLY);
        engine.save_checkpoint();
        assert_eq!(engine.column_top_y[4], 4);

        // Raise surface to y=5 (blue_wool) and drain.
        let blue_id = engine.sim.registry().get("minecraft:blue_wool").unwrap();
        engine.sim.world_mut().set(Pos::new(1, 5, 1), blue_id);
        let _ = engine.drain_block_deltas();
        assert_eq!(engine.column_top_y[4], 5);

        // Rewind checkpoint (sets force_full_block_sync = true -> effective_mask = 0).
        engine.restore_checkpoint().expect("rewind");
        let _ = engine.drain_block_deltas();
        assert_eq!(
            engine.column_top_y[4], 4,
            "column_top_y must drop back to 4 after checkpoint rewind"
        );

        // Now clear y=4 to AIR so lime_wool at y=2 is exposed: must flush!
        engine.sim.world_mut().set(Pos::new(1, 4, 1), StateId::AIR);
        let deltas = engine.drain_block_deltas();
        let chunks = deltas.as_chunks::<4>().0;
        assert!(
            chunks.iter().any(|c| c[0] == 1 && c[1] == 4 && c[2] == 1 && c[3] == 0),
            "y=4 -> AIR must not be skipped after rewind: {deltas:?}"
        );
        assert_eq!(engine.column_top_y[4], 2);

        // Also test switching ALL -> MAP_ONLY after raising surface while in ALL mode.
        engine.set_visual_skip_mask(0);
        engine.sim.world_mut().set(Pos::new(1, 5, 1), blue_id);
        let _ = engine.drain_block_deltas();
        engine.set_visual_skip_mask(VISUAL_MAP_ONLY);
        assert_eq!(
            engine.column_top_y[4], 5,
            "switching ALL -> MAP_ONLY must recompute column_top_y"
        );
    }

    #[test]
    fn sliding_sim_bounds_allows_negative_piston_push_and_empty_slice_detection() {
        let snap = RegionSnapshot {
            origin: Pos::new(100, 40, 100),
            size: (4, 3, 3),
            data_version: 5023,
            palette: vec![
                "minecraft:air".into(),
                "minecraft:piston[extended=false,facing=west]".into(),
                "minecraft:stone".into(),
                "minecraft:redstone_block".into(),
            ],
            blocks: vec![
                (Pos::new(1, 1, 1), 1), // piston facing west at x=1
                (Pos::new(0, 1, 1), 2), // stone at x=0 (edge!)
            ],
            block_entities: Vec::new(),
            comparator_outputs: Vec::new(),
            containers: Vec::new(),
            pending_ticks: Vec::new(),
            entities: Vec::new(),
        };
        let mut engine = FabricRegionEngine::from_snapshot(snap).expect("bind");
        // Expand sim_bounds to include negative x = -16..=3 (as auto-follow does).
        engine
            .set_sim_bounds(Pos::new(-16, 0, 0), Pos::new(3, 2, 2))
            .expect("expand sim bounds");
        // Trailing slice x=2..=3 is empty air.
        assert!(engine.is_box_empty(Pos::new(2, 0, 0), Pos::new(3, 2, 2)));
        assert!(!engine.is_box_empty(Pos::new(0, 0, 0), Pos::new(1, 2, 2)));
        // Power piston at (1,1,1) -> pushes stone from x=0 to x=-1!
        engine
            .set_block(Pos::new(1, 2, 1), "minecraft:redstone_block")
            .expect("power piston");
        engine.step(4, false);
        let deltas = engine.drain_block_deltas();
        let stone_at_neg1 = deltas
            .as_chunks::<4>()
            .0
            .iter()
            .any(|c| c[0] == -1 && c[1] == 1 && c[2] == 1 && c[3] != 0);
        assert!(
            stone_at_neg1,
            "stone pushed across x=0 into x=-1 must flush cleanly after set_sim_bounds: {deltas:?}"
        );
        let act = engine.activity_bounds().expect("activity bounds recorded");
        assert!(act[0] <= -1, "activity_bounds must capture negative-x push: {act:?}");
    }

    #[test]
    fn silent_autocompile_promotes_repeating_piston_door_to_transition_graph() {
        let vault_snbt =
            include_str!("../../mc-tick/tests/corpus/structures/door_4x4_vault_inworld.snbt");
        let structure = mc_tick::structure::Structure::parse(vault_snbt).expect("parse vault");
        let switch = Pos::new(7, 5, 1);

        let mut ref_engine =
            FabricRegionEngine::from_structure(&structure, Pos::new(36, -64, 0)).expect("ref");
        ref_engine.set_autocompile(false);
        ref_engine.set_rng_seed(0);

        let mut auto_engine =
            FabricRegionEngine::from_structure(&structure, Pos::new(36, -64, 0)).expect("auto");
        auto_engine.set_rng_seed(0);

        // Settle both engines initially.
        ref_engine.step(10, false);
        auto_engine.step(10, false);
        let _ = ref_engine.drain_block_deltas();
        let _ = auto_engine.drain_block_deltas();

        // Cycle 1 (open + close in adaptive 4-tick slices, mimicking Fabric warp).
        for _ in 0..2 {
            ref_engine.use_block(switch).expect("ref use");
            auto_engine.use_block(switch).expect("auto use");
            for _ in 0..25 {
                let rs = ref_engine.step(4, true);
                let aus = auto_engine.step(4, true);
                assert_eq!(rs.ticks_run, aus.ticks_run);
                assert_eq!(rs.stop_reason, aus.stop_reason);
                if rs.stop_reason == 1 {
                    break;
                }
            }
            // Let the 60-tick vanilla torch burnout history expire (normal door idle).
            ref_engine.step(65, false);
            auto_engine.step(65, false);
            assert!(
                ref_engine.sim.checkpoint() == auto_engine.sim.checkpoint(),
                "cycle 1 must maintain exact parity"
            );
            let _ = ref_engine.drain_block_deltas();
            let _ = auto_engine.drain_block_deltas();
        }

        // Cycle 2 (open + close in single 200-tick warp): MUST silently hit Tier 3!
        let mut hit_tier3 = false;
        for half in 0..2 {
            ref_engine.use_block(switch).expect("ref use 2");
            auto_engine.use_block(switch).expect("auto use 2");
            let rs = ref_engine.step(200, true);
            let aus = auto_engine.step(200, true);
            assert_eq!(rs.ticks_run, aus.ticks_run, "half {half} ticks_run mismatch");
            assert_eq!(rs.stop_reason, aus.stop_reason, "half {half} stop_reason mismatch");
            assert_eq!(
                aus.tier,
                ExecutionTier::TransitionGraph as u8,
                "expected silent TransitionGraph (tier 3) hit on cycle 2 half {half}"
            );
            hit_tier3 = true;
            assert!(
                ref_engine.sim.checkpoint() == auto_engine.sim.checkpoint(),
                "cycle 2 half {half} checkpoint mismatch"
            );
            let rd = ref_engine.drain_block_deltas();
            let ad = auto_engine.drain_block_deltas();
            let sort_quads = |v: &[i32]| {
                let mut quads: Vec<[i32; 4]> = v.as_chunks::<4>().0.to_vec();
                quads.sort_unstable();
                quads
            };
            assert_eq!(
                sort_quads(&rd),
                sort_quads(&ad),
                "cycle 2 half {half} drained block deltas must match 100%"
            );
            ref_engine.step(65, false);
            auto_engine.step(65, false);
            let _ = ref_engine.drain_block_deltas();
            let _ = auto_engine.drain_block_deltas();
        }
        assert!(hit_tier3);
        assert!(auto_engine.transition_cache.stats().hits >= 2);

        // Structural edit must cleanly clear the transition cache.
        auto_engine
            .set_block(Pos::new(1, 1, 1), "minecraft:stone")
            .expect("structural edit");
        assert_eq!(auto_engine.transition_cache.node_count(), 0);
        assert_eq!(auto_engine.transition_cache.edge_count(), 0);
    }
}
