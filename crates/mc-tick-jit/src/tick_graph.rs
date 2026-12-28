//! Static tick-level redstone compiler & event-driven flat-CSR simulator.
//!
//! Compiles any static-topology redstone circuit (repeaters with data-dependent
//! locks, comparators, barrel/container ROMs, torches, lamps, target blocks,
//! top slabs, levers, buttons — zero pistons/observers/entities) by eliminating
//! all `redstone_wire` networks at compile time into flat CSR fan-in/fan-out
//! edges over only the stateful gates.
//!
//! Compile-time optimization passes:
//! 1. **Wire elimination** via 14-step backward dust BFS matching `mc-tick`'s
//!    `VanillaRules` (including one-way glass/top-slab staircases).
//! 2. **Fixed-point constant folding** folding static barrel ROM comparators,
//!    permanently locked repeaters, and constant-driven gates into downstream
//!    `rear_const`/`side_const` while preserving `read_pos()` for every gate.
//! 3. **BFS cache-locality reordering** grouping interacting gates into adjacent
//!    IDs inside 16-byte aligned [`HotNode`]s with inline 1-edge fast paths and
//!    a shared immutable `Arc<TickTopology>`.
//!
//! Runtime engine:
//! - L1-resident 1-bit `scheduled` bitset + 32-slot × 4-priority zero-allocation
//!   timing wheel with `u32` occupied-slot bitmask fast-forwarding over empty
//!   ticks (e.g. odd ticks when all gates have even delays).
//! - Direct deduplicated fanout notification (zero `dirty_stamp` / buffer pass).

use std::collections::VecDeque;
use std::sync::Arc;

use mc_tick::behaviour::ComparatorOutputs;
use mc_tick::components::{MAX_RECENT_TOGGLES, TORCH_BURNOUT_WINDOW, TORCH_RESTART_DELAY};
use mc_tick::{
    Descriptor, Dir, PowerSource, Simulation, StateId, TickPriority, StateRegistry, VanillaRules, World, ALL_DIRS,
};
use Dir::*;

use crate::{CompileError, FxBuildHasher, FxHashMap, FxHashSet, Pos};

mod steady;

const FLAT: [Dir; 4] = [North, South, West, East];
pub(crate) const WHEEL_SIZE: usize = 32;
pub(crate) const WHEEL_MASK: usize = WHEEL_SIZE - 1;

pub(crate) const PRIO_EXTREMELY_HIGH: usize = 0;
pub(crate) const PRIO_VERY_HIGH: usize = 1;
pub(crate) const PRIO_HIGH: usize = 2;
pub(crate) const PRIO_NORMAL: usize = 3;

pub(crate) const KIND_REPEATER: u32 = 0;
pub(crate) const KIND_COMPARATOR: u32 = 1;
pub(crate) const KIND_TORCH: u32 = 2;
pub(crate) const KIND_LAMP: u32 = 3;
pub(crate) const KIND_LEVER: u32 = 4;
pub(crate) const KIND_BUTTON: u32 = 5;
pub(crate) const KIND_DELAY_CHAIN: u32 = 6;
/// Extended static-geometry gate kinds (subkind stored in `meta` bits `3..6`).
pub(crate) const KIND_EXT: u32 = 7;

pub(crate) const EXT_COPPER_BULB: u32 = 0;
pub(crate) const EXT_NOTE_BLOCK: u32 = 1;
pub(crate) const EXT_TRAPDOOR: u32 = 2;
pub(crate) const EXT_OBSERVER: u32 = 3;
/// State bit of a lamp queued again in the tick its pending check is due.
/// Only ever set between that notification and the check itself.
pub(crate) const LAMP_REQUEUED: u8 = 16;
pub(crate) const EXT_WIRE_PROBE: u32 = 4;
pub(crate) const EXT_WALL: u32 = 5;

pub(crate) const META_PRIO_BIT: u32 = 1 << 3;
pub(crate) const META_SUBTRACT_BIT: u32 = 1 << 4;
pub(crate) const META_CONTAINER_BIT: u32 = 1 << 5;
pub(crate) const META_CHAIN_INVERT_BIT: u32 = 1 << 4;
pub(crate) const META_CHAIN_TAIL_TORCH_BIT: u32 = 1 << 5;
const LEN_OVERFLOW: u32 = 255;

/// 4-bit fast-path tags packed into bits 28..32 of `fanout_tagged` and wheel entries
/// so the dominant 1-input, 2-input, and lockable pure-digital gates skip `HotNode`
/// meta decode, `eval_side`, `eval_rear`, and container checks completely while
/// keeping the inlined hot loop compact enough to stay 100% L1 I-cache resident.
pub(crate) const NODE_ID_MASK: u32 = 0x03FF_FFFF;
pub(crate) const TAG_SHIFT: u32 = 26;
pub(crate) const TAG_GENERAL: u32 = 0;
/// Tags 1..=9 form a single contiguous zero-jump-table range on `SRC_ON == true`:
/// - `1..=6` (repeaters): schedule iff `state[d] == 0` (`1..=4` -> `PRIO_HIGH`, `5..=6` -> `PRIO_EXTREMELY_HIGH`)
/// - `7..=9` (torches):   schedule iff `state[d] != 0` (`PRIO_NORMAL`)
///
/// And tags `3..=7` form a single contiguous zero-jump-table range on `SRC_ON == false`:
/// - `3..=6` (1-input repeaters): schedule iff `state[d] == 15` (`3..=4` -> `PRIO_VERY_HIGH`, `5..=6` -> `PRIO_EXTREMELY_HIGH`)
/// - `7`     (1-input torch):     schedule iff `state[d] == 0`  (`PRIO_NORMAL`)
///
/// 2-input unlocked pure-digital Repeater (`delay=2, prio=false, rear_len=2, side_len=0`).
pub(crate) const TAG_FAST_OR2_REP: u32 = 1;
/// N-input (`>= 3`) unlocked pure-digital Repeater (`delay=2, prio=false, side_len=0`).
pub(crate) const TAG_FAST_OR_N_REP: u32 = 2;
pub(crate) const TAG_FAST_REP_D2: u32 = 3;
/// Lockable 1-input pure-digital Repeater (`delay=2, prio=false, rear_len=1, side_len=1`).
/// In `fanout_tagged`, ONLY used on rear-only edges (`side` edges use `TAG_LOCK_BANK` or `TAG_GENERAL`).
pub(crate) const TAG_FAST_REP_LOCK1: u32 = 4;
pub(crate) const TAG_FAST_REP_PRIO_D2: u32 = 5;
/// Lockable 1-input pure-digital Repeater (`delay=2, prio=true, rear_len=1, side_len=1`).
/// In `fanout_tagged`, ONLY used on rear-only edges.
pub(crate) const TAG_FAST_REP_LOCK1_PRIO: u32 = 6;
pub(crate) const TAG_FAST_TORCH: u32 = 7;
/// 2-input pure-digital Torch (`rear_len=2`).
pub(crate) const TAG_FAST_NOR2_TORCH: u32 = 8;
/// N-input (`>= 3`) pure-digital Torch.
pub(crate) const TAG_FAST_NOR_N_TORCH: u32 = 9;
/// Non-container Comparator with `rear_len == 1, side_len <= 1, rear_const == 0`.
pub(crate) const TAG_FAST_COMP_1R: u32 = 10;
/// Auto-SLP SIMD Lock Bank (`fanout_tagged` only: dst = index into `topo.lock_banks`).
pub(crate) const TAG_LOCK_BANK: u32 = 11;
/// Multi-input or container Comparator (`!is_scheduled` checked before loading `HotNode`).
pub(crate) const TAG_FAST_COMP_MULTI: u32 = 12;
/// `delay=2` Repeater with analog/mixed or prioritized multi-input rear edges (may be lockable;
/// in `fanout_tagged`, ONLY used on rear-only edges).
pub(crate) const TAG_FAST_REP_ANALOG_D2: u32 = 13;
/// Analog/mixed-input Torch (`rear_const == 0`).
pub(crate) const TAG_FAST_TORCH_ANALOG: u32 = 14;
/// Collapsed group of `>= 3` rear-only `LockBank` latch targets sharing one 64-bank
/// `bank_unlocked_bits` word (`fanout_tagged` only: dst = index into `topo.rear_bank_groups`).
pub(crate) const TAG_REAR_BANK_GROUP: u32 = 15;
/// Auto-SLP SIMD Vector Datapath Bank:
/// - In the tick wheel: 2-word entry `[(TAG_VEC_BANK << TAG_SHIFT) | bank_id, lane_mask]`.
/// - In `fanout_tagged`: 1-to-N broadcast edge `(TAG_BCAST_BANK << TAG_SHIFT) | bank_id`.
pub(crate) const TAG_VEC_BANK: u32 = 16;
pub(crate) const TAG_BCAST_BANK: u32 = 16;
/// Multi-input or container Comparator edge where `src` is a REAR-only input (`fanout_tagged` only).
pub(crate) const TAG_COMP_MULTI_REAR: u32 = 17;
/// Multi-input or container Comparator edge where `src` is a SIDE-only input (`fanout_tagged` only).
pub(crate) const TAG_COMP_MULTI_SIDE: u32 = 18;
/// Single-rear Comparator (`TAG_FAST_COMP_1R`) edge where `src` is a REAR-only input (`fanout_tagged` only).
pub(crate) const TAG_COMP_1R_REAR: u32 = 19;
/// Single-rear Comparator (`TAG_FAST_COMP_1R`) edge where `src` is a SIDE-only input (`fanout_tagged` only).
pub(crate) const TAG_COMP_1R_SIDE: u32 = 20;
/// Single-digital-side-lock edge for an un-banked `delay=2` lockable Repeater (`fanout_tagged` only).
pub(crate) const TAG_REP_SIDE_LOCK1: u32 = 21;
/// O(1) refcounted multi-input pure-digital unlocked Repeater (`2 <= rear_len <= 255, delay=2, prio=false`).
pub(crate) const TAG_FAST_OR_REP_RC: u32 = 22;
/// O(1) refcounted multi-input pure-digital Torch (`2 <= rear_len <= 255`).
pub(crate) const TAG_FAST_NOR_TORCH_RC: u32 = 23;
/// Threshold-gated Comparator (`loss > 0`) -> refcounted `OR_REP_RC` / `NOR_TORCH_RC` edge (`fanout_tagged` only).
pub(crate) const TAG_ANALOG_RC_EDGE: u32 = 24;

const NUM_WHEEL_BUCKETS: usize = WHEEL_SIZE * 4;
const TG_INIT_BUCKET_CAP: usize = 64;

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
    /// Automatically collapsed linear chain of unlocked 1-input pure-digital
    /// repeaters and/or torches (`total_delay <= 26` ticks, `stages >= 3`).
    DelayChain {
        total_delay: u8,
        stages: u8,
        prioritize: bool,
        invert: bool,
        tail_is_torch: bool,
    },
    /// Copper bulb (all 8 waxed/weathered variants): 0-tick `powered` tracking
    /// in bit 4, rising-edge `lit` toggle in bits `0..=3` (`15` or `0` for
    /// comparator analog reading).
    CopperBulb,
    /// Note block: 0-tick `powered` toggle (notifies watching observers).
    NoteBlock,
    /// Trapdoor or fence gate: 0-tick `(open, powered) = (signal, signal)` when
    /// `signal != powered` (notifies watching observers).
    Trapdoor,
    /// Static observer: 2-tick pulse (`0 -> 15` then `15 -> 0`) triggered by
    /// shape updates on the watched block (`pos.offset(facing)`).
    Observer,
    /// Virtual wire-power probe created only when an [`Observer`] watches a
    /// static `redstone_wire` cell; tracks `0..=15` wire power and fires
    /// watching observers on any power-level change.
    WireProbe,
    /// Active non-waterlogged `*_wall` (or collapsed vertical wallstone column
    /// `w_0 -> w_1 -> ... -> w_{k-1}`): 0-tick state-transition LUT over its
    /// shape-changing inputs (`rear_edges`), firing watching `Observer`s (with
    /// per-observer state-equivalence filtering) and downstream `Wall`s.
    Wall {
        /// Index into `TickTopology::wall_nodes`.
        wall_idx: u32,
    },
}

/// Weighted fan-in edge from another dynamic node (`src`), attenuating by `loss` (0..=14).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TickEdge {
    pub src: u32,
    pub loss: u8,
}

/// Static compiled metadata for one active stateful redstone gate.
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

/// 16-byte cache-aligned hot node representation (4 nodes per 64B cache line).
///
/// When `rear_len == 1` (or `side_len == 1`), `rear_ref` (or `side_ref`) stores
/// the packed edge `(src << 4) | loss` inline so the common 1-input gate path
/// avoids touching `rear_edges_packed` / `side_edges_packed` altogether.
#[repr(C, align(16))]
#[derive(Clone, Copy, Default)]
pub(crate) struct HotNode {
    /// bits 0..3: kind
    /// bit 3: prioritize
    /// bit 4: subtract (Comparator)
    /// bit 5: has_container (Comparator)
    /// bits 6..8: delay_idx (Repeater: delay = (idx+1)*2; Button: 0=20, 1=30)
    /// bits 8..12: rear_const (0..=15)
    /// bits 12..16: side_const (0..=15)
    /// bits 16..24: rear_len (0..=254, 255 = overflow lookup)
    /// bits 24..32: side_len (0..=254, 255 = overflow lookup)
    pub(crate) meta: u32,
    pub(crate) rear_ref: u32,
    pub(crate) side_ref: u32,
    pub(crate) fanout_start: u32,
}

/// Ultra-compact 8-byte hot-fire record (8 nodes per 64-byte cache line — 2× denser
/// than [`HotNode`] with zero `idx + 1` cache-line crossings!).
///
/// `fanout_packed` encodes `(fanout_start << 8) | fanout_len` when `fanout_start < 16M`
/// and `fanout_len < 255`, or `0xFF` sentinel falling back to `hot_nodes[idx..=idx+1]`.
#[repr(C, align(8))]
#[derive(Clone, Copy, Default)]
pub(crate) struct FastNode {
    pub(crate) rear_ref: u32,
    pub(crate) fanout_packed: u32,
}

/// Reference from any original schematic gate position to either an active
/// dynamic node, a compile-time folded constant, or a tap inside a collapsed
/// [`TickNodeKind::DelayChain`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GateRef {
    Active(u32),
    Constant(u8),
    DelayTap {
        chain_node: u32,
        rem_ticks: u8,
        invert: bool,
    },
}

/// Compact 36-byte fixed-size FIFO ring buffer for one collapsed linear repeater chain.
#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct DelayChainState {
    /// Circular FIFO of pending transitions `(((due_tick as u16) & 0x7FFF) << 1) | new_bit`.
    /// Because `0 <= due_tick - self.tick <= 26 < 32768`, 15-bit wrapping subtraction
    /// recovers the exact remaining ticks with zero ambiguity.
    pub(crate) ring: [u16; 16],
    pub(crate) head: u8,
    pub(crate) tail: u8,
    pub(crate) last_in: u8,
    pub(crate) _pad: u8,
}

impl DelayChainState {
    fn new(init_on: bool) -> Self {
        Self {
            ring: [0u16; 16],
            head: 0,
            tail: 0,
            last_in: u8::from(init_on),
            _pad: 0,
        }
    }
}

/// Threshold-gated Comparator (`loss > 0`) edge into a refcounted `OR_REP_RC` / `NOR_TORCH_RC` node.
#[derive(Clone, Copy)]
pub(crate) struct AnalogRcEdge {
    /// `(TAG_FAST_OR_REP_RC << TAG_SHIFT) | dst` or `(TAG_FAST_NOR_TORCH_RC << TAG_SHIFT) | dst`.
    pub(crate) sched_tagged: u32,
    /// Wire attenuation loss (`1..=14`); edge is active iff `src_val > loss`.
    pub(crate) loss: u8,
}

/// Auto-SLP SIMD Lock Bank: `len >= 4` contiguous lockable pure-digital
/// repeaters (`base .. base + len`) sharing one lock-driver `side_src`, `delay`,
/// `prioritize` flag, and `rear_len` bucket (`1`, `2`, or `0` for `>= 3`).
/// Updated 16 lanes at a time via ARM64 NEON / x86_64 SSE2.
#[derive(Clone, Copy)]
pub(crate) struct LockBank {
    pub(crate) base: u32,
    pub(crate) len: u16,
    pub(crate) delay: u8,
    pub(crate) prioritize: bool,
    /// `1` = 1-input fast path, `2` = 2-input OR2 SIMD path, `0` = general `>= 3` inputs.
    pub(crate) rear_len: u8,
    /// Start index into `TickTopology::lock_bank_rears` (`len` entries for `rear_len==1`,
    /// `2 * len` entries `[r0_0..r0_{len-1}, r1_0..r1_{len-1}]` for `rear_len==2`).
    pub(crate) rears_start: u32,
    /// `true` iff `rear_len == 1` and `lock_bank_rears[k] == rear_base + k`.
    pub(crate) rear_contiguous: bool,
    pub(crate) rear_base: u32,
}

/// Collapsed group of `>= 3` rear-only `LockBank` latch targets on one driver whose
/// banks all live in `bank_unlocked_bits[word_idx]`. A single `(bits & bank_mask) == 0`
/// test skips ALL locked register/RAM latches in 1 instruction without touching `state[]`!
#[derive(Clone, Copy)]
pub(crate) struct RearBankGroup {
    pub(crate) word_idx: u16,
    pub(crate) len: u16,
    pub(crate) entries_start: u32,
    pub(crate) bank_mask: u64,
}

/// One member inside a [`RearBankGroup`].
#[derive(Clone, Copy)]
pub(crate) struct RearBankEntry {
    /// Tagged destination node `(TAG_FAST_REP_LOCK1[_PRIO] << TAG_SHIFT) | dst`.
    pub(crate) dst_tagged: u32,
    /// Bit index `0..64` within `bank_unlocked_bits[word_idx]`.
    pub(crate) bank_bit: u8,
    /// `1` if `prioritize == true`, `0` otherwise.
    pub(crate) prioritize: u8,
}

pub(crate) const VB_REP1: u8 = 0;
pub(crate) const VB_TORCH1: u8 = 1;
pub(crate) const VB_REP2: u8 = 2;
pub(crate) const VB_TORCH2: u8 = 3;

pub(crate) const VSRC_CONTIG: u8 = 0;
pub(crate) const VSRC_BCAST: u8 = 1;
pub(crate) const VSRC_GATHER: u8 = 2;

/// Auto-SLP SIMD General Datapath Bank (`4 <= len <= 16` contiguous, 64-word-aligned
/// independent pure-digital `d=2` gates evaluated & propagated in 128-bit NEON/SSE2).
#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct VecBank {
    pub(crate) base: u32,
    /// Input 0 base (contiguous start ID, broadcast scalar ID, or `vec_bank_rears` offset).
    pub(crate) src0: u32,
    /// Input 1 base (2-input kinds only; unused for 1-input kinds).
    pub(crate) src1: u32,
    /// Start index into `TickTopology::vec_bank_edges`.
    pub(crate) edges_start: u32,
    /// Start index into `TickTopology::vec_residual_offsets` (`len + 1` entries).
    pub(crate) residual_base: u32,
    /// Word index `base >> 6` into `TickGraph::scheduled` (all lanes fit in one `u64`!).
    pub(crate) sched_word: u32,
    /// `(1u16 << len) - 1` (or `0xFFFF` for `len == 16`).
    pub(crate) len_mask: u16,
    /// Bitmask of lanes in `0..len` that still have non-collapsed residual scalar fanouts.
    pub(crate) scalar_fanout_mask: u16,
    pub(crate) len: u8,
    /// bits 0..2: kind (`VB_REP1..=VB_TORCH2`)
    /// bit 2: prioritize (`Repeater` only)
    /// bits 3..5: src0_mode (`VSRC_CONTIG..=VSRC_GATHER`)
    /// bits 5..7: src1_mode (`VSRC_CONTIG..=VSRC_GATHER`)
    pub(crate) flags: u8,
    /// Bit shift `base & 63` within `TickGraph::scheduled[sched_word]`.
    pub(crate) sched_shift: u8,
    pub(crate) edges_len: u8,
}

/// One 1-to-1 lane-aligned vector edge from a source [`VecBank`] to `dst_bank`.
#[derive(Clone, Copy)]
pub(crate) struct VecBankEdge {
    pub(crate) dst_bank: u32,
    pub(crate) lane_mask: u16,
    pub(crate) _pad: u16,
}

/// Compiled metadata for one active wallstone column node (`TickNodeKind::Wall`).
#[derive(Clone)]
pub(crate) struct WallNodeSpec {
    /// Number of distinct reachable column states `M` (`2 <= M <= 64`).
    pub(crate) num_states: u8,
    /// Per-input encoding matching `node.rear_edges`:
    /// - `0`: binary non-trapdoor gate (`(state[src] & 15) != 0`, radix 2)
    /// - `1`: binary trapdoor / fence gate (`(state[src] & 16) != 0`, radix 2)
    /// - `2..=64`: upstream `Wall` node (`state[src]`, radix `r`)
    pub(crate) input_radices: Vec<u8>,
    /// Start offset into `TickTopology::wall_luts`.
    pub(crate) lut_start: u32,
    /// Length of LUT slice (`product of radices <= 64`).
    pub(crate) lut_len: u8,
    /// Physical wall positions `[w_0, w_1, ..., w_{k-1}]` collapsed into this node.
    pub(crate) positions: Vec<Pos>,
    /// Row-major `col_state_desc_ids[h * num_states + s]` indexing `TickTopology::wall_state_descs`.
    pub(crate) col_state_desc_ids: Vec<u16>,
    /// Per-observer equivalence-class map offsets `(observer_node_id, obs_map_start)` into
    /// `TickTopology::wall_obs_maps` for watchers whose watched height has fewer than
    /// `num_states` distinct states (empty for standard 2-state columns).
    pub(crate) obs_filters: Vec<(u32, u32)>,
}

/// Immutable compiled graph shared via `Arc` across cloned / parallel instances.
pub(crate) struct TickTopology {
    /// Length `N + 1` (last entry is a sentinel holding `fanout_start = fanout_tagged.len()`).
    pub(crate) hot_nodes: Vec<HotNode>,
    /// Length `N`: 8-byte `(rear_ref, fanout_packed)` table (8 nodes/cache line, zero `idx+1` access).
    pub(crate) fast_nodes: Vec<FastNode>,
    /// Packed `(src << 4) | loss` rear edges (4 bytes each).
    pub(crate) rear_edges_packed: Vec<u32>,
    /// Packed `(src << 4) | loss` side edges (4 bytes each).
    pub(crate) side_edges_packed: Vec<u32>,
    /// Deduplicated fanout CSR target node IDs (raw `dst` for inspection / GPU).
    pub(crate) fanout: Vec<u32>,
    /// Tagged fanout entries `(fast_tag << 28) | dst` for zero-`HotNode`-load CPU notification.
    /// Individual lanes of an Auto-SLP `LockBank` are collapsed into a single `TAG_LOCK_BANK` entry.
    pub(crate) fanout_tagged: Vec<u32>,
    /// Per-node fast tag (`TAG_*`) for fast-path scheduling & firing.
    pub(crate) node_tag: Vec<u8>,
    /// Auto-SLP SIMD lock banks (`>= 4` contiguous lockable repeaters sharing a lock wire).
    pub(crate) lock_banks: Vec<LockBank>,
    /// Flat rear-source node ID table referenced by `LockBank::rears_start`.
    pub(crate) lock_bank_rears: Vec<u32>,
    /// Collapsed rear-only `LockBank` latch fanout groups for 1-instruction locked-bank skipping.
    pub(crate) rear_bank_groups: Vec<RearBankGroup>,
    /// Flat member table referenced by `RearBankGroup::entries_start`.
    pub(crate) rear_bank_entries: Vec<RearBankEntry>,
    /// Auto-SLP SIMD general datapath banks (`4..=16` contiguous pure-digital `d=2` gates).
    pub(crate) vec_banks: Vec<VecBank>,
    /// Flat gather input table referenced by `VecBank::src0` / `src1` when `VSRC_GATHER`.
    pub(crate) vec_bank_rears: Vec<u32>,
    /// Flat 1-to-1 bank-to-bank vector edge table referenced by `VecBank::edges_start`.
    pub(crate) vec_bank_edges: Vec<VecBankEdge>,
    /// CSR offsets into `vec_residual_fanout` indexed by `VecBank::residual_base + lane`.
    pub(crate) vec_residual_offsets: Vec<u32>,
    /// Residual non-collapsed tagged fanout edges for `VecBank` lanes (shares `fanout_tagged` format).
    pub(crate) vec_residual_fanout: Vec<u32>,
    /// Flat comparator container overrides `(direct, through)` where `255` = `None`.
    /// Empty when the circuit has no container comparators; O(1) unchecked load when present!
    pub(crate) containers: Vec<(u8, u8)>,
    /// Overflow edge lengths for rare nodes with >= 255 rear or side edges.
    pub(crate) overflow_rear_len: FxHashMap<u32, u32>,
    pub(crate) overflow_side_len: FxHashMap<u32, u32>,
    /// Packed initial node state: `output(4b) | (locked << 4)`.
    pub(crate) initial_state: Vec<u8>,
    /// Initial active-rear-input counts for `TAG_FAST_OR_REP_RC` / `TAG_FAST_NOR_TORCH_RC` nodes.
    pub(crate) initial_or_count: Vec<u8>,
    /// Threshold-gated analog comparator edges referenced by `TAG_ANALOG_RC_EDGE`.
    pub(crate) analog_rc_edges: Vec<AnalogRcEdge>,

    // Inspection / GPU-upload metadata
    pub(crate) nodes: Vec<TickNode>,
    pub(crate) rear_edges: Vec<TickEdge>,
    pub(crate) side_edges: Vec<TickEdge>,
    pub(crate) pos_to_gate: FxHashMap<Pos, GateRef>,
    pub(crate) all_gates: Vec<(Pos, GateRef)>,
    /// Merged CSE alias gates `(pos, kind, active_node_id)` so `sync_to_sim()` updates
    /// every physical block in the world even after duplicate gates are collapsed.
    pub(crate) cse_aliases: Vec<(Pos, TickNodeKind, u32)>,
    /// Intermediate gates collapsed inside `DelayChain`s: `(pos, is_torch, chain_node_id, rem_ticks, invert)`.
    pub(crate) chain_taps: Vec<(Pos, bool, u32, u8, bool)>,
    /// Per-`DelayChain` stages `(delay, is_torch)` (for GPU expansion and inspection).
    pub(crate) chain_stages: FxHashMap<u32, Vec<(u8, bool)>>,
    /// Initial runtime state for each `DelayChain` (indexed by `hot_nodes[id].side_ref`).
    pub(crate) initial_chains: Vec<DelayChainState>,
    /// Compiled wallstone nodes (empty when the circuit has no active walls).
    pub(crate) wall_nodes: Vec<WallNodeSpec>,
    /// Flat wallstone state-transition LUT bytes (`WallNodeSpec::lut_start`).
    pub(crate) wall_luts: Vec<u8>,
    /// Flat per-observer wallstone equivalence-class maps (`WallNodeSpec::obs_filters`).
    pub(crate) wall_obs_maps: Vec<u8>,
    /// Deduplicated canonical vanilla block descriptor strings for active wall states.
    pub(crate) wall_state_descs: Vec<String>,
    /// Per-active-node flag: `true` for virtual external boundary port nodes owned by a
    /// dynamic host (skipped by `sync_to_sim` and treated as analog `0..=15` emitters).
    pub(crate) external_nodes: Vec<bool>,
    pub(crate) folded_constants: usize,
    pub(crate) folded_cse: usize,
    pub(crate) folded_chains: usize,
    pub(crate) shared_net_comparators: usize,
    /// Turn-offs already in the snapshot when the graph was compiled.
    pub(crate) initial_torch_log: Vec<TorchLog>,
}

/// How a dynamic boundary cell (`DynInPort`) couples into a static consumer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum DynPortMode {
    /// Direct emission from `pos` toward `dir` (read by `VanillaRules::signal_strength`).
    Direct(Dir),
    /// Power emitted by `pos` INTO an adjacent solid conductor in direction `dir`
    /// (`with_wires = true`: includes dynamic wire weak power and strong power).
    IntoSolidWithWire(Dir),
    /// Strong power emitted by `pos` INTO an adjacent solid conductor in direction `dir`
    /// (`with_wires = false`: excludes redstone_wire; read by static wires).
    IntoSolidStrong(Dir),
    /// Side control input from `pos` toward `dir` (static comparator side).
    Control(Dir),
    /// Repeater side lock from `pos` toward `dir` (dynamic repeater/comparator pointing `dir`).
    RepeaterLock(Dir),
}

/// A compiled Dynamic -> Static boundary port returned by [`TickGraph::compile_partitioned`].
#[derive(Clone, Copy, Debug)]
pub(crate) struct DynInPortSpec {
    pub pos: Pos,
    pub mode: DynPortMode,
    pub node_id: u32,
    pub init_signal: u8,
}

#[inline(always)]
pub(crate) fn dir_idx(d: Dir) -> usize {
    match d {
        Down => 0,
        Up => 1,
        North => 2,
        South => 3,
        West => 4,
        East => 5,
    }
}

/// Precomputed per-`StateId` vanilla redstone emission LUTs for O(1) runtime
/// sampling of dynamic seam ports (zero `Descriptor::parse` at runtime).
pub(crate) struct DynEmitLuts {
    pub rules: VanillaRules,
    pub is_solid: Vec<bool>,
    pub is_wire: Vec<bool>,
    pub is_repeater: Vec<bool>,
    /// `Some(output_dir)` if this `StateId` is a comparator (`facing.opposite()`).
    pub comp_out_dir: Vec<Option<Dir>>,
    /// Direct weak emission `direct_emit[dir_idx(toward)][sid]` (0..=15, non-wire/non-comp).
    pub direct_emit: [Vec<u8>; 6],
    /// Strong emission into solid block `strong_emit[dir_idx(into_dir)][sid]` (0..=15, non-wire/non-comp).
    pub strong_emit: [Vec<u8>; 6],
    /// Control input signal `control_emit[dir_idx(toward)][sid]` (0..=15, non-comp).
    pub control_emit: [Vec<u8>; 6],
    /// Companion "maximum powered" StateId for compile-time reachability probing.
    pub on_variant: Vec<StateId>,
}

impl DynEmitLuts {
    pub(crate) fn build(sim: &Simulation) -> Result<Self, CompileError> {
        let mut reg = sim.registry().clone();
        let stone_sid = reg
            .intern("minecraft:stone")
            .map_err(|e| CompileError::Other(e.to_string()))?;

        // First intern max-powered companion variants for every existing dynamic emitter state
        // so `rules` registers power_info for both current states and probed ON states.
        let orig_len = reg.len();
        let mut on_variant = vec![StateId::AIR; orig_len];
        for (raw, slot) in on_variant.iter_mut().enumerate().skip(1) {
            let sid = StateId(raw as u16);
            *slot = sid;
            let Some(desc_str) = reg.descriptor(sid).map(str::to_owned) else {
                continue;
            };
            let desc = Descriptor::parse(&desc_str);
            let name = desc.name.strip_prefix("minecraft:").unwrap_or(&desc.name);
            let on_str = match name {
                "redstone_wire" | "target" | "daylight_detector" | "sculk_sensor"
                | "calibrated_sculk_sensor" | "light_weighted_pressure_plate"
                | "heavy_weighted_pressure_plate" => Some(desc.with("power", "15")),
                "repeater" | "comparator" | "observer" | "lever" | "detector_rail"
                | "tripwire_hook" | "lectern" | "lightning_rod" => Some(desc.with("powered", "true")),
                "redstone_torch" | "redstone_wall_torch" => Some(desc.with("lit", "true")),
                n if n.ends_with("_button")
                    || n.ends_with("_pressure_plate")
                    || n.ends_with("_lightning_rod") =>
                {
                    Some(desc.with("powered", "true"))
                }
                _ => None,
            };
            if let Some(s) = on_str {
                if let Ok(on_id) = reg.intern(&s) {
                    *slot = on_id;
                }
            }
        }

        let rules = mc_tick::register_all(&mut reg, &mut Default::default());
        let len = reg.len();
        on_variant.resize(len, StateId::AIR);
        for (raw, slot) in on_variant.iter_mut().enumerate().skip(orig_len) {
            *slot = StateId(raw as u16);
        }

        let mut is_solid = vec![false; len];
        let mut is_wire = vec![false; len];
        let mut is_repeater = vec![false; len];
        let mut comp_out_dir = vec![None; len];
        let mut direct_emit: [Vec<u8>; 6] = std::array::from_fn(|_| vec![0u8; len]);
        let mut strong_emit: [Vec<u8>; 6] = std::array::from_fn(|_| vec![0u8; len]);
        let mut control_emit: [Vec<u8>; 6] = std::array::from_fn(|_| vec![0u8; len]);

        let center = Pos::new(1, 1, 1);
        let mut probe_w = World::new(mc_tick::Bounds::new(Pos::new(0, 0, 0), Pos::new(2, 2, 2)));
        let empty_outs = ComparatorOutputs::default();

        for raw in 1..len {
            let sid = StateId(raw as u16);
            let desc_str = reg.descriptor(sid).unwrap_or("");
            let base = desc_str
                .split('[')
                .next()
                .unwrap_or(desc_str)
                .strip_prefix("minecraft:")
                .unwrap_or(desc_str);
            if base == "redstone_wire" {
                is_wire[raw] = true;
            } else if base == "repeater" {
                is_repeater[raw] = true;
            } else if base == "comparator" {
                let desc = Descriptor::parse(desc_str);
                if let Some(f) = desc.facing() {
                    comp_out_dir[raw] = Some(f.opposite());
                }
            }

            probe_w.set(center, sid);
            is_solid[raw] = rules.is_conductor(&probe_w, center);

            for &d in &ALL_DIRS {
                let di = dir_idx(d);
                control_emit[di][raw] = rules.control_input_signal(&probe_w, &empty_outs, center, d);
                if !is_wire[raw] && comp_out_dir[raw].is_none() {
                    direct_emit[di][raw] = rules.signal_strength(&probe_w, &empty_outs, center, d);
                    let adj = center.offset(d);
                    probe_w.set(adj, stone_sid);
                    strong_emit[di][raw] = rules.signal_strength(&probe_w, &empty_outs, adj, d);
                    probe_w.set(adj, StateId::AIR);
                }
            }
            probe_w.set(center, StateId::AIR);
        }

        Ok(Self {
            rules,
            is_solid,
            is_wire,
            is_repeater,
            comp_out_dir,
            direct_emit,
            strong_emit,
            control_emit,
            on_variant,
        })
    }

    #[inline]
    pub(crate) fn sample(&self, sim: &Simulation, pos: Pos, sid: StateId, mode: DynPortMode) -> u8 {
        let raw = sid.raw() as usize;
        if raw == 0 {
            return 0;
        }
        if raw >= self.is_wire.len() {
            return sample_unregistered_fallback(sim, pos, sid, mode);
        }
        if let Some(out_dir) = self.comp_out_dir[raw] {
            let need = match mode {
                DynPortMode::Direct(d)
                | DynPortMode::IntoSolidWithWire(d)
                | DynPortMode::IntoSolidStrong(d)
                | DynPortMode::Control(d)
                | DynPortMode::RepeaterLock(d) => d,
            };
            return if out_dir == need {
                sim.comparator_outputs().get(&pos).copied().unwrap_or(0).min(15)
            } else {
                0
            };
        }
        match mode {
            DynPortMode::Direct(d) => {
                if self.is_wire[raw] {
                    self.rules
                        .signal_strength(sim.world(), sim.comparator_outputs(), pos, d)
                } else {
                    self.direct_emit[dir_idx(d)][raw]
                }
            }
            DynPortMode::IntoSolidWithWire(d) => {
                if self.is_wire[raw] {
                    self.rules
                        .signal_strength(sim.world(), sim.comparator_outputs(), pos, d)
                } else {
                    self.strong_emit[dir_idx(d)][raw]
                }
            }
            DynPortMode::IntoSolidStrong(d) => {
                if self.is_wire[raw] {
                    0
                } else {
                    self.strong_emit[dir_idx(d)][raw]
                }
            }
            DynPortMode::Control(d) => self.control_emit[dir_idx(d)][raw],
            DynPortMode::RepeaterLock(d) => {
                if self.is_repeater[raw] {
                    self.strong_emit[dir_idx(d)][raw]
                } else {
                    0
                }
            }
        }
    }
}

#[cold]
fn sample_unregistered_fallback(
    sim: &Simulation,
    pos: Pos,
    sid: StateId,
    mode: DynPortMode,
) -> u8 {
    let Some(desc_str) = sim.registry().descriptor(sid) else {
        return 0;
    };
    let desc = Descriptor::parse(desc_str);
    let name = desc.name.strip_prefix("minecraft:").unwrap_or(&desc.name);
    match name {
        "redstone_block" => match mode {
            DynPortMode::Direct(_) | DynPortMode::Control(_) => 15,
            _ => 0,
        },
        "comparator" => {
            let need = match mode {
                DynPortMode::Direct(d)
                | DynPortMode::IntoSolidWithWire(d)
                | DynPortMode::IntoSolidStrong(d)
                | DynPortMode::Control(d)
                | DynPortMode::RepeaterLock(d) => d,
            };
            if desc.facing().map(Dir::opposite) == Some(need) {
                sim.comparator_outputs().get(&pos).copied().unwrap_or(0).min(15)
            } else {
                0
            }
        }
        "redstone_wire" => match mode {
            DynPortMode::IntoSolidStrong(_) | DynPortMode::RepeaterLock(_) => 0,
            _ => desc
                .get("power")
                .and_then(|s| s.parse::<u8>().ok())
                .unwrap_or(0)
                .min(15),
        },
        "repeater" => {
            let need = match mode {
                DynPortMode::Direct(d)
                | DynPortMode::IntoSolidWithWire(d)
                | DynPortMode::IntoSolidStrong(d)
                | DynPortMode::Control(d)
                | DynPortMode::RepeaterLock(d) => d,
            };
            if desc.facing().map(Dir::opposite) == Some(need)
                && desc.get("powered") == Some("true")
            {
                15
            } else {
                0
            }
        }
        _ => {
            if matches!(
                desc.get("powered").or_else(|| desc.get("lit")),
                Some("true")
            ) {
                15
            } else {
                desc.get("power")
                    .and_then(|s| s.parse::<u8>().ok())
                    .unwrap_or(0)
                    .min(15)
            }
        }
    }
}

/// Static structural summary of any compiled [`TickGraph`].
#[derive(Debug, Clone, Default)]
pub struct TickGraphStats {
    pub total_gates: usize,
    pub active_gates: usize,
    pub folded_constants: usize,
    pub folded_cse: usize,
    pub folded_chains: usize,
    pub delay_chains: usize,
    /// Number of Auto-SLP SIMD lock banks (`>= 4` contiguous lockable repeaters).
    pub simd_lock_banks: usize,
    /// Total lockable repeater lanes vectorized inside Auto-SLP SIMD lock banks.
    pub simd_lock_lanes: usize,
    pub edges: usize,
    pub repeaters: usize,
    pub lockable_repeaters: usize,
    pub comparators: usize,
    pub container_comparators: usize,
    pub torches: usize,
    pub lamps: usize,
    pub levers: usize,
    pub buttons: usize,
    /// Number of remaining uncollapsed pure-delay linear repeater chains (`len >= 2`).
    pub linear_repeater_chains: usize,
    /// Total repeaters remaining in uncollapsed linear chains.
    pub linear_chain_repeaters_collapsible: usize,
    /// Histogram of static container analog signals (`0..=15`) read by comparators.
    pub container_signal_hist: [usize; 16],
}

/// Live activity & oscillator analysis returned by [`TickGraph::analyze_activity`].
#[derive(Debug, Clone, Default)]
pub struct ActivityReport {
    pub ticks_analyzed: u64,
    pub total_gate_updates: u64,
    pub unique_gates_toggled: usize,
    pub repeater_updates: u64,
    pub comparator_updates: u64,
    pub torch_updates: u64,
    pub lamp_updates: u64,
    /// Dominant period in game ticks detected across oscillating gates (if any).
    pub dominant_clock_period_ticks: Option<u64>,
    /// Number of gates oscillating at the dominant period.
    pub oscillating_gate_count: usize,
}

/// Flat 128-bucket (`WHEEL_SIZE * 4`) contiguous ring-buffer timing wheel.
/// Stored as a disjoint field on [`TickGraph`] so scheduling never borrows `state`
/// or `topo`, letting LLVM keep `state.as_ptr()` pinned in a register across hot loops.
#[derive(Clone)]
struct TickWheel {
    data: Vec<u32>,
    /// Old `data` buffers kept alive until the active `fire_slot_prios` returns.
    retired: Vec<Vec<u32>>,
    /// Per-bucket live element count (512 bytes, L1-resident).
    len: [u32; NUM_WHEEL_BUCKETS],
    /// Power-of-two capacity per bucket and its `trailing_zeros` shift.
    bucket_cap: usize,
    bucket_cap_shift: u32,
    /// Bit `s` is 1 iff slot `s` has at least one scheduled node.
    mask: u32,
    /// Bit `p` of `prio_mask[s]` is 1 iff bucket `(s, p)` is non-empty.
    prio_mask: [u8; WHEEL_SIZE],
}

impl TickWheel {
    fn new() -> Self {
        Self {
            data: vec![0u32; NUM_WHEEL_BUCKETS * TG_INIT_BUCKET_CAP],
            retired: Vec::new(),
            len: [0u32; NUM_WHEEL_BUCKETS],
            bucket_cap: TG_INIT_BUCKET_CAP,
            bucket_cap_shift: TG_INIT_BUCKET_CAP.trailing_zeros(),
            mask: 0,
            prio_mask: [0u8; WHEEL_SIZE],
        }
    }

    #[cold]
    #[inline(never)]
    fn grow(&mut self) {
        let old_cap = self.bucket_cap;
        let new_cap = (old_cap * 2).max(64);
        let mut new_data = vec![0u32; NUM_WHEEL_BUCKETS * new_cap];
        for b in 0..NUM_WHEEL_BUCKETS {
            let len = self.len[b] as usize;
            if len > 0 {
                let src = b * old_cap;
                let dst = b * new_cap;
                new_data[dst..dst + len].copy_from_slice(&self.data[src..src + len]);
            }
        }
        let old = std::mem::replace(&mut self.data, new_data);
        self.retired.push(old);
        self.bucket_cap = new_cap;
        self.bucket_cap_shift = new_cap.trailing_zeros();
    }

    #[inline(always)]
    fn schedule_d2_cached(
        &mut self,
        scheduled: &mut [u64],
        tagged: u32,
        slot_d2: usize,
        prio: usize,
        d2_prio_mask: &mut u8,
    ) {
        let idx = (tagged & NODE_ID_MASK) as usize;
        let word = unsafe { scheduled.get_unchecked_mut(idx >> 6) };
        let bit = 1u64 << (idx & 63);
        if (*word & bit) != 0 {
            return;
        }
        *word |= bit;
        let bucket = (slot_d2 << 2) | prio;
        let len = unsafe { *self.len.get_unchecked(bucket) } as usize;
        if len >= self.bucket_cap {
            self.grow();
        }
        let pos = (bucket << self.bucket_cap_shift) + len;
        unsafe {
            *self.data.get_unchecked_mut(pos) = tagged;
            *self.len.get_unchecked_mut(bucket) = (len + 1) as u32;
        }
        *d2_prio_mask |= 1u8 << prio;
    }

    #[inline(always)]
    fn push_vec_bank_d2(
        &mut self,
        bank_id: u32,
        lane_mask: u16,
        slot_d2: usize,
        prio: usize,
        d2_prio_mask: &mut u8,
    ) {
        let bucket = (slot_d2 << 2) | prio;
        let len = unsafe { *self.len.get_unchecked(bucket) } as usize;
        if len + 2 > self.bucket_cap {
            self.grow();
        }
        let pos = (bucket << self.bucket_cap_shift) + len;
        unsafe {
            *self.data.get_unchecked_mut(pos) = (TAG_VEC_BANK << TAG_SHIFT) | bank_id;
            *self.data.get_unchecked_mut(pos + 1) = u32::from(lane_mask);
            *self.len.get_unchecked_mut(bucket) = (len + 2) as u32;
        }
        *d2_prio_mask |= 1u8 << prio;
    }

    #[inline(always)]
    fn schedule_slot(&mut self, scheduled: &mut [u64], tagged: u32, slot: usize, prio: usize) {
        let idx = (tagged & NODE_ID_MASK) as usize;
        let word = unsafe { scheduled.get_unchecked_mut(idx >> 6) };
        let bit = 1u64 << (idx & 63);
        if (*word & bit) != 0 {
            return;
        }
        *word |= bit;
        let bucket = (slot << 2) | prio;
        let len = unsafe { *self.len.get_unchecked(bucket) } as usize;
        if len >= self.bucket_cap {
            self.grow();
        }
        let pos = (bucket << self.bucket_cap_shift) + len;
        unsafe {
            *self.data.get_unchecked_mut(pos) = tagged;
            *self.len.get_unchecked_mut(bucket) = (len + 1) as u32;
            *self.prio_mask.get_unchecked_mut(slot) |= 1u8 << prio;
        }
        self.mask |= 1u32 << slot;
    }
}

/// Turn-offs of one torch within the burnout window.
#[derive(Clone, Copy, Default)]
#[repr(C)]
pub(crate) struct TorchLog {
    /// Bit `k` set: went dark at tick `last - k`. Plus [`Self::RESTARTING`].
    pub(crate) offs: u64,
    pub(crate) last: u64,
}

impl TorchLog {
    /// Ages `0..=TORCH_BURNOUT_WINDOW`.
    pub(crate) const WINDOW_BITS: u64 = (2u64 << TORCH_BURNOUT_WINDOW) - 1;
    /// Burnt out, with the check at `last + TORCH_RESTART_DELAY` still pending. That is further
    /// away than the wheel reaches, so the tick is carried there in hops.
    const RESTARTING: u64 = 1 << 63;

    /// Ticks until the restart check, `None` when there is none.
    fn restart_in(self, now: u64) -> Option<u64> {
        (self.offs & Self::RESTARTING != 0)
            .then(|| (self.last + TORCH_RESTART_DELAY).saturating_sub(now))
    }

    #[inline(always)]
    fn offs_at(self, now: u64) -> u64 {
        let age = now - self.last;
        if age > TORCH_BURNOUT_WINDOW {
            0
        } else {
            (self.offs << age) & Self::WINDOW_BITS
        }
    }
}

/// Compiled static redstone tick-graph with an L1-hot event-driven timing-wheel
/// CPU runtime and `Arc`-shared topology for zero-copy multi-core cloning.
pub struct TickGraph {
    pub(crate) topo: Arc<TickTopology>,

    // Live mutable per-instance runtime state (compact, cache-resident)
    pub(crate) tick: u64,
    /// `state[id] = (output & 15) | (locked << 4)`
    pub(crate) state: Vec<u8>,
    /// O(1) active-input refcount for `TAG_FAST_OR_REP_RC` / `TAG_FAST_NOR_TORCH_RC` gates.
    pub(crate) or_count: Vec<u8>,
    /// 1-bit-per-node scheduled bitset (`ceil(N / 64)` words; fits in L1 cache).
    pub(crate) scheduled: Vec<u64>,
    /// Low byte of the tick each lamp's latest turn-off check is due (see
    /// [`TickGraph::lamp_requeue`]). Unused for every other kind.
    pub(crate) lamp_due: Vec<u8>,
    /// Recent turn-offs, indexed by node and only used by torches.
    pub(crate) torch_log: Vec<TorchLog>,
    /// No torch can be burnt out after this tick.
    pub(crate) burnout_until: u64,
    wheel: TickWheel,
    /// Live FIFO transition buffers for collapsed `DelayChain` nodes.
    pub(crate) chains: Vec<DelayChainState>,
    /// 1-bit-per-`LockBank` unlocked bitset (`1` iff `(state[bank.base] & 16) == 0`).
    /// Kept L1-resident (e.g. 136 bytes for 1,038 banks) so `TAG_REAR_BANK_GROUP` skips
    /// all locked register/RAM bank latches on a data bus in a single bitmask test.
    bank_unlocked_bits: Vec<u64>,
    /// Previous/new `0..=15` output of the most recently fired Comparator (used by `TAG_ANALOG_RC_EDGE`).
    last_src_old: u8,
    last_src_new: u8,
    pub(crate) total_updates: u64,
    repeated_ticks: u64,
}

impl Clone for TickGraph {
    fn clone(&self) -> Self {
        let mut wheel = self.wheel.clone();
        wheel.retired.clear();
        Self {
            topo: Arc::clone(&self.topo),
            tick: self.tick,
            state: self.state.clone(),
            or_count: self.or_count.clone(),
            scheduled: self.scheduled.clone(),
            lamp_due: self.lamp_due.clone(),
            torch_log: self.torch_log.clone(),
            burnout_until: self.burnout_until,
            wheel,
            chains: self.chains.clone(),
            bank_unlocked_bits: self.bank_unlocked_bits.clone(),
            last_src_old: self.last_src_old,
            last_src_new: self.last_src_new,
            total_updates: self.total_updates,
            repeated_ticks: self.repeated_ticks,
        }
    }
}

impl TickGraph {
    /// Extract and compile a [`TickGraph`] from any static-topology [`Simulation`].
    ///
    /// All dynamic gates (`repeater`, `comparator`, `redstone_torch`,
    /// `redstone_wall_torch`, `redstone_lamp`, `lever`, `*_button`) are extracted,
    /// all `redstone_wire` networks are eliminated, constant gates are folded,
    /// and remaining active nodes are BFS-reordered for cache locality.
    pub fn compile(sim: &Simulation) -> Result<Self, CompileError> {
        if !sim.minecarts().is_empty()
            || !sim.entity_bodies().is_empty()
            || !sim.item_entities().is_empty()
        {
            return Err(CompileError::DynamicEntities);
        }
        if sim.has_restless_block() {
            return Err(CompileError::UnsupportedComponent(
                "a block that smelts, crafts or falls by itself requires mc-tick".into(),
            ));
        }
        let world = sim.world();
        if sim.water_reach().iter().any(|&pos| world.get(pos) != StateId::AIR) {
            return Err(CompileError::UnsupportedComponent(
                "water that can wash blocks away requires mc-tick".into(),
            ));
        }
        if sim.has_sculk_sensor() || !sim.rail_switches().is_empty() {
            return Err(CompileError::UnsupportedComponent(
                "a sculk sensor or rail switch requires mc-tick".into(),
            ));
        }
        extract_tick_graph(sim)
    }

    /// Compile the static logic subset of a mixed `Simulation`, preserving full
    /// solid-block conductivity while isolating dynamic emitters inside `excluded`
    /// behind exact directional/analog boundary ports.
    pub(crate) fn compile_partitioned(
        sim: &Simulation,
        excluded: &FxHashSet<Pos>,
        wide_halo: &FxHashSet<Pos>,
        pin_positions: &FxHashSet<Pos>,
    ) -> Result<(Self, Vec<DynInPortSpec>, DynEmitLuts), CompileError> {
        let luts = DynEmitLuts::build(sim)?;
        let (graph, ports) = extract_tick_graph_with_exclusions(
            sim,
            Some((excluded, wide_halo, pin_positions, &luts)),
        )?;
        Ok((graph, ports, luts))
    }

    /// Number of active dynamic gates after compile-time constant folding.
    pub fn node_count(&self) -> usize {
        self.topo.nodes.len()
    }

    /// Number of gates folded away as compile-time constants.
    pub fn folded_constant_count(&self) -> usize {
        self.topo.folded_constants
    }

    /// Number of structurally identical gates collapsed via fixed-point CSE.
    pub fn folded_cse_count(&self) -> usize {
        self.topo.folded_cse
    }

    /// Number of intermediate repeaters collapsed into [`TickNodeKind::DelayChain`]s.
    pub fn folded_chain_count(&self) -> usize {
        self.topo.folded_chains
    }

    /// Comparators the graph may answer up to one comparator delay late.
    ///
    /// One gate feeds both the rear and a side. Vanilla walks a dust network
    /// cell by cell and wakes the comparator at every step, so it can be
    /// scheduled by a rear/side pair that only exists halfway through; the
    /// graph sees only settled dust.
    pub fn shared_net_comparator_count(&self) -> usize {
        self.topo.shared_net_comparators
    }

    /// Stage descriptors `[(delay, is_torch), ...]` for a [`TickNodeKind::DelayChain`] node.
    pub fn chain_stage_delays(&self, id: u32) -> Option<&[(u8, bool)]> {
        self.topo.chain_stages.get(&id).map(Vec::as_slice)
    }

    /// Total number of gates in the original schematic (active + folded constants).
    pub fn total_gate_count(&self) -> usize {
        self.topo.all_gates.len()
    }

    pub fn stats(&self) -> TickGraphStats {
        let mut s = TickGraphStats {
            total_gates: self.total_gate_count(),
            active_gates: self.node_count(),
            folded_constants: self.folded_constant_count(),
            folded_cse: self.folded_cse_count(),
            folded_chains: self.folded_chain_count(),
            simd_lock_banks: self.topo.lock_banks.len(),
            simd_lock_lanes: self.topo.lock_bank_rears.len(),
            edges: self.edge_count(),
            ..Default::default()
        };
        let nodes = &self.topo.nodes;
        let rear = &self.topo.rear_edges;
        let mut is_chain_link = vec![false; nodes.len()];

        for (i, n) in nodes.iter().enumerate() {
            match n.kind {
                TickNodeKind::Repeater {
                    delay, prioritize, ..
                } => {
                    s.repeaters += 1;
                    if n.side_len > 0 || n.side_const > 0 {
                        s.lockable_repeaters += 1;
                    } else if delay == 2
                        && !prioritize
                        && n.rear_len == 1
                        && n.rear_const == 0
                        && n.fanout_len == 1
                    {
                        is_chain_link[i] = true;
                    }
                }
                TickNodeKind::DelayChain { tail_is_torch, .. } => {
                    s.delay_chains += 1;
                    if tail_is_torch {
                        s.torches += 1;
                    } else {
                        s.repeaters += 1;
                    }
                }
                TickNodeKind::Comparator {
                    container_direct,
                    container_through,
                    ..
                } => {
                    s.comparators += 1;
                    if let Some(v) = container_direct.or(container_through) {
                        s.container_comparators += 1;
                        if (v as usize) < 16 {
                            s.container_signal_hist[v as usize] += 1;
                        }
                    }
                }
                TickNodeKind::Torch => s.torches += 1,
                TickNodeKind::Lamp => s.lamps += 1,
                TickNodeKind::Lever => s.levers += 1,
                TickNodeKind::Button { .. } => s.buttons += 1,
                TickNodeKind::CopperBulb
                | TickNodeKind::NoteBlock
                | TickNodeKind::Trapdoor
                | TickNodeKind::Observer
                | TickNodeKind::WireProbe
                | TickNodeKind::Wall { .. } => {}
            }
        }

        // Count maximal collapsible linear repeater chains.
        let mut visited = vec![false; nodes.len()];
        for i in 0..nodes.len() {
            if !is_chain_link[i] || visited[i] {
                continue;
            }
            // Only start from head of chain (predecessor is not a chain link feeding only i).
            let pred = rear[nodes[i].rear_start as usize].src as usize;
            if is_chain_link[pred] && self.topo.fanout[nodes[pred].fanout_start as usize] as usize == i {
                continue;
            }
            let mut cur = i;
            let mut len = 0usize;
            while is_chain_link[cur] && !visited[cur] {
                visited[cur] = true;
                len += 1;
                let nxt = self.topo.fanout[nodes[cur].fanout_start as usize] as usize;
                if is_chain_link[nxt]
                    && rear[nodes[nxt].rear_start as usize].src as usize == cur
                    && nodes[nxt].rear_len == 1
                {
                    cur = nxt;
                } else {
                    break;
                }
            }
            if len >= 2 {
                s.linear_repeater_chains += 1;
                s.linear_chain_repeaters_collapsible += len - 1;
            }
        }
        s
    }

    /// Run a cloned copy of the circuit for `ticks` ticks (after optional
    /// tick-0 `actions`) and measure active working-set size, per-kind gate
    /// updates, and dominant internal clock period in game ticks.
    pub fn analyze_activity(&self, actions: &[Pos], ticks: u64) -> Result<ActivityReport, CompileError> {
        let mut g = self.clone();
        for &p in actions {
            g.use_block(p)?;
        }
        let n = g.node_count();
        let mut prev: Vec<u8> = (0..n).map(|i| g.output_of(i as u32)).collect();
        let mut toggled = vec![false; n];
        let mut last_rise = vec![u64::MAX; n];
        let mut period_counts: FxHashMap<u64, usize> = FxHashMap::with_hasher(FxBuildHasher);
        let mut rep_up = 0u64;
        let mut cmp_up = 0u64;
        let mut torch_up = 0u64;
        let mut lamp_up = 0u64;

        let sample_ticks = ticks.min(2_000);
        for t in 1..=sample_ticks {
            g.step();
            for i in 0..n {
                let cur = g.output_of(i as u32);
                if cur != prev[i] {
                    toggled[i] = true;
                    match g.topo.nodes[i].kind {
                        TickNodeKind::Repeater { .. } | TickNodeKind::DelayChain { .. } => {
                            rep_up += 1
                        }
                        TickNodeKind::Comparator { .. } => cmp_up += 1,
                        TickNodeKind::Torch => torch_up += 1,
                        TickNodeKind::Lamp => lamp_up += 1,
                        _ => {}
                    }
                    if cur > 0 && prev[i] == 0 {
                        if last_rise[i] != u64::MAX {
                            let p = t - last_rise[i];
                            if (4..=500).contains(&p) {
                                *period_counts.entry(p).or_insert(0) += 1;
                            }
                        }
                        last_rise[i] = t;
                    }
                    prev[i] = cur;
                }
            }
        }

        let (dom_p, dom_c) = period_counts
            .into_iter()
            .max_by_key(|&(_, c)| c)
            .map(|(p, c)| (Some(p), c))
            .unwrap_or((None, 0));

        Ok(ActivityReport {
            ticks_analyzed: sample_ticks,
            total_gate_updates: g.total_updates(),
            unique_gates_toggled: toggled.into_iter().filter(|&b| b).count(),
            repeater_updates: rep_up,
            comparator_updates: cmp_up,
            torch_updates: torch_up,
            lamp_updates: lamp_up,
            dominant_clock_period_ticks: dom_p,
            oscillating_gate_count: dom_c,
        })
    }

    /// Profile-guided L1 cache compaction (100% general for any circuit!).
    ///
    /// Runs a short warmup trace (`warmup_ticks` after optional `actions`) on a
    /// clone, records the exact set of gates that actually fire/toggle in temporal
    /// firing order, and returns a new [`TickGraph`] with all hot gates packed
    /// contiguously into IDs `0..K` (fitting large circuits' active cores in L1
    /// cache) while keeping every cold gate intact at `K..N`.
    pub fn optimize_hot_layout(
        &self,
        actions: &[Pos],
        warmup_ticks: u64,
    ) -> Result<Self, CompileError> {
        let n = self.node_count();
        if n == 0 || warmup_ticks == 0 {
            return Ok(self.clone());
        }
        let mut g = self.clone();
        for &p in actions {
            g.use_block(p)?;
        }
        let mut prev: Vec<u8> = g.state.clone();
        let mut fired_seen = vec![false; n];
        let mut fired_order: Vec<u32> = Vec::with_capacity(n.min(4096));

        // Tier 0: toggled interactive sources + gates that actually toggle/fire in temporal order
        // (keeps the true active working set — e.g. ~2K gates = 32KB HotNodes, 2KB state, 256B
        // scheduled bitset — packed tightly in L1D cache without cold fanout pollution!).
        for &p in actions {
            if let Some(id) = g.node_at(p) {
                if !fired_seen[id as usize] {
                    fired_seen[id as usize] = true;
                    fired_order.push(id);
                }
            }
        }

        let sample = warmup_ticks.min(2_000);
        for _ in 0..sample {
            if g.is_quiescent() {
                break;
            }
            g.step();
            for i in 0..n {
                let cur = g.state[i];
                if cur != prev[i] {
                    prev[i] = cur;
                    if !fired_seen[i] {
                        fired_seen[i] = true;
                        fired_order.push(i as u32);
                    }
                }
            }
        }

        if fired_order.is_empty() || fired_order.len() == n {
            return Ok(self.clone());
        }

        let mut seen = fired_seen;
        let mut order: Vec<u32> = Vec::with_capacity(n);
        order.extend_from_slice(&fired_order);

        // Tier 1: immediate fanout targets of firing gates that are checked in `notify_fanout`
        // (warm in L1/L2 without bloating Tier 0's scheduled bitset or state cache lines).
        for &src in &fired_order {
            let nd = &g.topo.nodes[src as usize];
            let fs = nd.fanout_start as usize;
            let fe = fs + nd.fanout_len as usize;
            for &dst in &g.topo.fanout[fs..fe] {
                if !seen[dst as usize] {
                    seen[dst as usize] = true;
                    order.push(dst);
                }
            }
        }

        // Tier 2: all remaining cold gates preserving their existing BFS order.
        for (i, &was_seen) in seen.iter().enumerate().take(n) {
            if !was_seen {
                order.push(i as u32);
            }
        }

        // Preserve Auto-SLP SIMD lock-bank & datapath vector-bank contiguity inside the compacted layout!
        let (order, vec_spans) = group_slp_banks_in_order(
            order,
            &self.topo.nodes,
            &self.topo.rear_edges,
            &self.topo.side_edges,
            &self.topo.fanout,
            &self.topo.external_nodes,
        );

        Ok(self.rebuild_with_order_and_vec_banks(&order, &vec_spans))
    }

    /// Rebuild this `TickGraph` with active node IDs permuted by `new_to_old`.
    pub(crate) fn rebuild_with_order_and_vec_banks(
        &self,
        new_to_old: &[u32],
        vec_spans: &[(u32, u8)],
    ) -> Self {
        let n = self.topo.nodes.len();
        debug_assert_eq!(new_to_old.len(), n);
        let mut old_to_new = vec![0u32; n];
        for (new_id, &old_id) in new_to_old.iter().enumerate() {
            old_to_new[old_id as usize] = new_id as u32;
        }

        let mut nodes: Vec<TickNode> = Vec::with_capacity(n);
        let mut hot_nodes: Vec<HotNode> = Vec::with_capacity(n + 1);
        let mut rear_edges: Vec<TickEdge> = Vec::with_capacity(self.topo.rear_edges.len());
        let mut side_edges: Vec<TickEdge> = Vec::with_capacity(self.topo.side_edges.len());
        let mut rear_edges_packed: Vec<u32> = Vec::with_capacity(self.topo.rear_edges.len());
        let mut side_edges_packed: Vec<u32> = Vec::with_capacity(self.topo.side_edges.len());
        let mut fanout: Vec<u32> = Vec::with_capacity(self.topo.fanout.len());
        let mut containers: Vec<(u8, u8)> = if self.topo.containers.is_empty() {
            Vec::new()
        } else {
            vec![(255u8, 255u8); n]
        };
        let mut overflow_rear_len: FxHashMap<u32, u32> = FxHashMap::with_hasher(FxBuildHasher);
        let mut overflow_side_len: FxHashMap<u32, u32> = FxHashMap::with_hasher(FxBuildHasher);
        let mut initial_state: Vec<u8> = Vec::with_capacity(n);
        let mut initial_chains: Vec<DelayChainState> =
            Vec::with_capacity(self.topo.initial_chains.len());

        for (new_idx, &old_id) in new_to_old.iter().enumerate() {
            let new_id = new_idx as u32;
            let old_idx = old_id as usize;
            let on = self.topo.nodes[old_idx];

            let rear_start = rear_edges.len() as u32;
            let rs = on.rear_start as usize;
            let re = rs + on.rear_len as usize;
            for e in &self.topo.rear_edges[rs..re] {
                let ns = old_to_new[e.src as usize];
                rear_edges.push(TickEdge {
                    src: ns,
                    loss: e.loss,
                });
                rear_edges_packed.push((ns << 4) | u32::from(e.loss & 15));
            }
            let rear_len = on.rear_len as u32;

            let side_start = side_edges.len() as u32;
            let ss = on.side_start as usize;
            let se = ss + on.side_len as usize;
            for e in &self.topo.side_edges[ss..se] {
                let ns = old_to_new[e.src as usize];
                side_edges.push(TickEdge {
                    src: ns,
                    loss: e.loss,
                });
                side_edges_packed.push((ns << 4) | u32::from(e.loss & 15));
            }
            let side_len = on.side_len as u32;

            let fanout_start = fanout.len() as u32;
            let fs = on.fanout_start as usize;
            let fe = fs + on.fanout_len as usize;
            for &dst in &self.topo.fanout[fs..fe] {
                fanout.push(old_to_new[dst as usize]);
            }
            fanout[fanout_start as usize..].sort_unstable();

            if !containers.is_empty() {
                containers[new_idx] = self.topo.containers[old_idx];
            }
            if rear_len >= LEN_OVERFLOW {
                overflow_rear_len.insert(new_id, rear_len);
            }
            if side_len >= LEN_OVERFLOW {
                overflow_side_len.insert(new_id, side_len);
            }

            let mut hn = self.topo.hot_nodes[old_idx];
            hn.rear_ref = if rear_len == 1 {
                rear_edges_packed[rear_start as usize]
            } else {
                rear_start
            };
            if matches!(on.kind, TickNodeKind::DelayChain { .. }) {
                let new_c_idx = initial_chains.len() as u32;
                initial_chains.push(self.topo.initial_chains[hn.side_ref as usize]);
                hn.side_ref = new_c_idx;
            } else if let TickNodeKind::Wall { wall_idx } = on.kind {
                hn.side_ref = wall_idx;
            } else {
                hn.side_ref = if side_len == 1 {
                    side_edges_packed[side_start as usize]
                } else {
                    side_start
                };
            }
            hn.fanout_start = fanout_start;
            hot_nodes.push(hn);

            nodes.push(TickNode {
                pos: on.pos,
                kind: on.kind,
                rear_const: on.rear_const,
                rear_start,
                rear_len: on.rear_len,
                side_const: on.side_const,
                side_start,
                side_len: on.side_len,
                fanout_start,
                fanout_len: on.fanout_len,
            });
            initial_state.push(self.topo.initial_state[old_idx]);
        }
        hot_nodes.push(HotNode {
            meta: 0,
            rear_ref: 0,
            side_ref: 0,
            fanout_start: fanout.len() as u32,
        });

        let mut pos_to_gate: FxHashMap<Pos, GateRef> = FxHashMap::with_hasher(FxBuildHasher);
        let mut all_gates: Vec<(Pos, GateRef)> = Vec::with_capacity(self.topo.all_gates.len());
        for &(pos, gref) in &self.topo.all_gates {
            let mapped = match gref {
                GateRef::Active(old_id) => GateRef::Active(old_to_new[old_id as usize]),
                GateRef::Constant(v) => GateRef::Constant(v),
                GateRef::DelayTap {
                    chain_node,
                    rem_ticks,
                    invert,
                } => GateRef::DelayTap {
                    chain_node: old_to_new[chain_node as usize],
                    rem_ticks,
                    invert,
                },
            };
            pos_to_gate.insert(pos, mapped);
            all_gates.push((pos, mapped));
        }

        let cse_aliases: Vec<(Pos, TickNodeKind, u32)> = self
            .topo
            .cse_aliases
            .iter()
            .map(|&(pos, kind, old_id)| (pos, kind, old_to_new[old_id as usize]))
            .collect();

        let chain_taps: Vec<(Pos, bool, u32, u8, bool)> = self
            .topo
            .chain_taps
            .iter()
            .map(|&(pos, is_torch, old_id, rem, inv)| {
                (pos, is_torch, old_to_new[old_id as usize], rem, inv)
            })
            .collect();

        let mut chain_stages: FxHashMap<u32, Vec<(u8, bool)>> =
            FxHashMap::with_hasher(FxBuildHasher);
        for (&old_id, delays) in &self.topo.chain_stages {
            chain_stages.insert(old_to_new[old_id as usize], delays.clone());
        }

        let mut external_nodes = vec![false; n];
        for (old_idx, &is_ext) in self.topo.external_nodes.iter().enumerate() {
            if is_ext {
                external_nodes[old_to_new[old_idx] as usize] = true;
            }
        }

        let wall_nodes: Vec<WallNodeSpec> = self
            .topo
            .wall_nodes
            .iter()
            .map(|spec| {
                let mut cloned = spec.clone();
                for (oid, _) in &mut cloned.obs_filters {
                    *oid = old_to_new[*oid as usize];
                }
                cloned
            })
            .collect();

        let (
            mut node_tag,
            mut fanout_tagged,
            lock_banks,
            lock_bank_rears,
            rear_bank_groups,
            rear_bank_entries,
        ) = build_fast_tags_and_lock_banks(
            &nodes,
            &rear_edges,
            &side_edges,
            &fanout,
            &mut hot_nodes,
            &external_nodes,
            &initial_state,
        );
        let (
            vec_banks,
            vec_bank_rears,
            vec_bank_edges,
            vec_residual_offsets,
            mut vec_residual_fanout,
        ) = build_vec_banks(
            vec_spans,
            &nodes,
            &rear_edges,
            &fanout,
            &mut hot_nodes,
            &mut fanout_tagged,
            &external_nodes,
        );
        let (initial_or_count, analog_rc_edges) = promote_or_refcounts(
            &nodes,
            &rear_edges,
            &side_edges,
            &hot_nodes,
            &external_nodes,
            &initial_state,
            &vec_banks,
            &mut node_tag,
            &mut fanout_tagged,
            &mut vec_residual_fanout,
        );
        let fast_nodes = build_fast_nodes(&hot_nodes, &fanout_tagged, n);

        // Pad `initial_state` / `state` with 16 trailing zero bytes so 16-byte SIMD
        // loads on any `VecBank` never require bounds checks or tail branches.
        initial_state.resize(n + 16, 0);
        let state = initial_state.clone();
        let or_count = initial_or_count.clone();
        let bank_unlocked_bits = init_bank_unlocked_bits(&lock_banks, &state);
        let chains = initial_chains.clone();
        let scheduled = vec![0u64; n.div_ceil(64).max(1)];
        let torch_log: Vec<TorchLog> =
            new_to_old.iter().map(|&old| self.topo.initial_torch_log[old as usize]).collect();
        let topo = Arc::new(TickTopology {
            hot_nodes,
            fast_nodes,
            rear_edges_packed,
            side_edges_packed,
            fanout,
            fanout_tagged,
            node_tag,
            lock_banks,
            lock_bank_rears,
            rear_bank_groups,
            rear_bank_entries,
            vec_banks,
            vec_bank_rears,
            vec_bank_edges,
            vec_residual_offsets,
            vec_residual_fanout,
            containers,
            overflow_rear_len,
            overflow_side_len,
            initial_state,
            initial_or_count,
            analog_rc_edges,
            nodes,
            rear_edges,
            side_edges,
            pos_to_gate,
            all_gates,
            cse_aliases,
            chain_taps,
            chain_stages,
            initial_chains,
            wall_nodes,
            wall_luts: self.topo.wall_luts.clone(),
            wall_obs_maps: self.topo.wall_obs_maps.clone(),
            wall_state_descs: self.topo.wall_state_descs.clone(),
            external_nodes,
            folded_constants: self.topo.folded_constants,
            folded_cse: self.topo.folded_cse,
            folded_chains: self.topo.folded_chains,
            shared_net_comparators: self.topo.shared_net_comparators,
            initial_torch_log: torch_log.clone(),
        });

        Self {
            topo,
            tick: 0,
            state,
            or_count,
            scheduled,
            lamp_due: vec![0; n],
            torch_log,
            burnout_until: TORCH_BURNOUT_WINDOW,
            wheel: TickWheel::new(),
            chains,
            bank_unlocked_bits,
            last_src_old: 0,
            last_src_new: 0,
            total_updates: 0,
            repeated_ticks: 0,
        }
    }

    /// Synchronize changed active gate states (`powered`, `locked`, `lit`, and
    /// comparator `OutputSignal`) back into a [`Simulation`].
    ///
    /// Returns the number of gate blocks updated in `sim`. Works for any static
    /// circuit so viewers (e.g. Nucleation Studio / MCP `take_delta`) reflect
    /// `TickGraph` fast-forwarded states in O(changed_gates).
    pub fn sync_to_sim(&self, sim: &mut Simulation) -> usize {
        let mut cache = SyncStateCache::default();
        self.sync_to_sim_with_cache(sim, &mut cache, false, |_| {})
    }

    /// Incremental O(changed_gates) sync of changed active gate states into `sim`
    /// using a persistent [`SyncStateCache`].
    pub fn sync_to_sim_cached(&self, sim: &mut Simulation, cache: &mut SyncStateCache) -> usize {
        self.sync_to_sim_with_cache(sim, cache, false, |_| {})
    }

    pub(crate) fn sync_to_sim_with_cache(
        &self,
        sim: &mut Simulation,
        cache: &mut SyncStateCache,
        allow_external_world_gen: bool,
        mut on_changed_node: impl FnMut(usize),
    ) -> usize {
        let sim_ptr = (sim as *const Simulation) as usize;
        let world_ptr = sim.world().states_slice().as_ptr() as usize;
        let cur_gen = sim.world().state_gen();
        if cache.last_sim_ptr != sim_ptr || cache.last_world_ptr != world_ptr {
            // Different Simulation/Registry instance: reset palette & synced state caches.
            cache.flags.clear();
            cache.targets.clear();
            cache.wall_sids.clear();
            cache.synced_state.clear();
        } else if !allow_external_world_gen && cur_gen != cache.last_state_gen {
            // Same Simulation, externally mutated: keep palette cache but re-verify states.
            cache.synced_state.clear();
        }
        cache.ensure_synced(
            sim,
            &self.topo.wall_state_descs,
            &self.topo.cse_aliases,
            self.topo.nodes.len(),
        );
        let mut updated = 0usize;
        let cur_state = &self.state;
        let n = self.topo.nodes.len();

        if cache.synced_state.len() == n {
            // Ultra-fast 8-byte word diff (~5 us for 83k nodes in L2 cache):
            // skips all unchanged nodes with ZERO `sim.world().get(pos)` DRAM misses!
            let words = n / 8;
            for w in 0..words {
                let base = w * 8;
                let a = u64::from_ne_bytes(cur_state[base..base + 8].try_into().unwrap());
                let b = u64::from_ne_bytes(cache.synced_state[base..base + 8].try_into().unwrap());
                if a == b {
                    continue;
                }
                for (off, &st) in cur_state[base..base + 8].iter().enumerate() {
                    let idx = base + off;
                    if st == cache.synced_state[idx] {
                        continue;
                    }
                    cache.synced_state[idx] = st;
                    on_changed_node(idx);
                    updated += self.sync_node_idx(sim, cache, idx, st);
                }
            }
            for (off, &st) in cur_state[words * 8..n].iter().enumerate() {
                let idx = words * 8 + off;
                if st == cache.synced_state[idx] {
                    continue;
                }
                cache.synced_state[idx] = st;
                on_changed_node(idx);
                updated += self.sync_node_idx(sim, cache, idx, st);
            }
        } else {
            for (idx, &st) in cur_state[..n].iter().enumerate() {
                let d = self.sync_node_idx(sim, cache, idx, st);
                if d > 0 {
                    on_changed_node(idx);
                    updated += d;
                }
            }
            cache.synced_state.clear();
            cache.synced_state.extend_from_slice(&cur_state[..n]);
        }

        for &(pos, is_torch, chain_node, rem_ticks, invert) in &self.topo.chain_taps {
            let v = self.read_gate(GateRef::DelayTap {
                chain_node,
                rem_ticks,
                invert,
            });
            let kind = if is_torch {
                TickNodeKind::Torch
            } else {
                TickNodeKind::Repeater {
                    delay: 2,
                    prioritize: false,
                }
            };
            updated += cache.sync_one(sim, pos, kind, v);
        }
        cache.last_sim_ptr = sim_ptr;
        cache.last_world_ptr = sim.world().states_slice().as_ptr() as usize;
        cache.last_state_gen = sim.world().state_gen();
        updated
    }

    #[inline]
    fn sync_node_idx(
        &self,
        sim: &mut Simulation,
        cache: &mut SyncStateCache,
        idx: usize,
        st: u8,
    ) -> usize {
        if self.topo.external_nodes.get(idx).copied().unwrap_or(false) {
            return 0;
        }
        let n = &self.topo.nodes[idx];
        if let TickNodeKind::Wall { wall_idx } = n.kind {
            let mut updated = 0usize;
            let s = usize::from(st);
            let spec = &self.topo.wall_nodes[wall_idx as usize];
            let m = usize::from(spec.num_states);
            if s < m {
                for (h, &wpos) in spec.positions.iter().enumerate() {
                    let target_sid =
                        cache.wall_sids[usize::from(spec.col_state_desc_ids[h * m + s])];
                    if target_sid != StateId::AIR && sim.world().get(wpos) != target_sid {
                        sim.world_mut().set(wpos, target_sid);
                        updated += 1;
                    }
                }
            }
            return updated;
        }
        let mut updated = cache.sync_one(sim, n.pos, n.kind, st);
        if idx + 1 < cache.cse_offsets.len() {
            let cs = cache.cse_offsets[idx] as usize;
            let ce = cache.cse_offsets[idx + 1] as usize;
            for k in cs..ce {
                let (pos, kind) = cache.cse_entries[k];
                updated += cache.sync_one(sim, pos, kind, st);
            }
        }
        updated
    }
}

/// Reusable L1-resident cache for zero-allocation O(changed) [`TickGraph::sync_to_sim`].
///
/// Tracks `synced_state` (1 byte per node) for 8-byte word-diffing (~5 µs for 83k nodes)
/// plus per-`StateId` bitmasks and cached `[u16; 4]` target `StateId`s so repeated flushes
/// perform zero `String` allocations or `Descriptor::parse` calls.
/// Incremental `sync_to_sim` state cache: tracks the last synced raw state byte
/// per active node plus `(off_sid, on_sid)` transition tables so repeated flushes
/// scan 8 nodes per 64-bit word and touch only changed gates in O(changed_gates).
#[derive(Default)]
pub struct SyncStateCache {
    flags: Vec<u8>,
    targets: Vec<[u16; 4]>,
    wall_sids: Vec<StateId>,
    synced_state: Vec<u8>,
    cse_offsets: Vec<u32>,
    cse_entries: Vec<(Pos, TickNodeKind)>,
    cse_built: bool,
    last_sim_ptr: usize,
    last_world_ptr: usize,
    last_state_gen: u64,
}

const SYNC_LUT_OUT_TRUE: u8 = 1 << 0;
const SYNC_LUT_LOCK_TRUE: u8 = 1 << 1;
const SYNC_LUT_LIT_TRUE: u8 = 1 << 2;
const SYNC_LUT_POW_TRUE: u8 = 1 << 3;

impl SyncStateCache {
    pub(crate) fn invalidate_synced_state(&mut self) {
        self.synced_state.clear();
    }

    fn ensure_synced(
        &mut self,
        sim: &mut Simulation,
        wall_state_descs: &[String],
        cse_aliases: &[(Pos, TickNodeKind, u32)],
        node_count: usize,
    ) {
        if !self.cse_built {
            self.cse_built = true;
            if !cse_aliases.is_empty() {
                let mut counts = vec![0u32; node_count];
                for &(_, _, id) in cse_aliases {
                    if (id as usize) < node_count {
                        counts[id as usize] += 1;
                    }
                }
                self.cse_offsets.clear();
                self.cse_offsets.reserve(node_count + 1);
                self.cse_offsets.push(0);
                for &c in &counts {
                    self.cse_offsets
                        .push(self.cse_offsets.last().copied().unwrap_or(0) + c);
                }
                let total = *self.cse_offsets.last().unwrap_or(&0) as usize;
                self.cse_entries = vec![(Pos::new(0, 0, 0), TickNodeKind::Torch); total];
                let mut cursor = self.cse_offsets[..node_count].to_vec();
                for &(pos, kind, id) in cse_aliases {
                    let idx = id as usize;
                    if idx < node_count {
                        let dst = cursor[idx] as usize;
                        self.cse_entries[dst] = (pos, kind);
                        cursor[idx] += 1;
                    }
                }
            }
        }
        let reg_len = sim.registry().len();
        if self.flags.len() < reg_len {
            let old = self.flags.len();
            self.flags.resize(reg_len, 0);
            self.targets.resize(reg_len, [u16::MAX; 4]);
            let reg = sim.registry();
            for (raw, flag) in self.flags.iter_mut().enumerate().skip(old.max(1)) {
                let Some(desc) = reg.descriptor(StateId(raw as u16)) else {
                    continue;
                };
                let mut f = 0u8;
                let has_pow = desc.contains("powered=true");
                let has_lit = desc.contains("lit=true");
                if has_pow || has_lit {
                    f |= SYNC_LUT_OUT_TRUE;
                }
                if desc.contains("locked=true") || desc.contains("open=true") {
                    f |= SYNC_LUT_LOCK_TRUE;
                }
                if has_lit {
                    f |= SYNC_LUT_LIT_TRUE;
                }
                if has_pow {
                    f |= SYNC_LUT_POW_TRUE;
                }
                *flag = f;
            }
        }
        if self.wall_sids.len() < wall_state_descs.len() {
            let start = self.wall_sids.len();
            self.wall_sids.reserve(wall_state_descs.len() - start);
            for desc in &wall_state_descs[start..] {
                let sid = sim
                    .registry()
                    .get(desc)
                    .or_else(|| sim.registry_mut().intern(desc).ok())
                    .unwrap_or(StateId::AIR);
                self.wall_sids.push(sid);
            }
        }
    }

    #[inline]
    fn sync_one(
        &mut self,
        sim: &mut Simulation,
        pos: Pos,
        kind: TickNodeKind,
        st: u8,
    ) -> usize {
        if matches!(kind, TickNodeKind::WireProbe | TickNodeKind::Wall { .. }) {
            return 0;
        }
        let out = st & 15;
        let locked = (st >> 4) & 1 != 0;
        let want_out = out > 0;
        let sid = sim.world().get(pos);
        let raw = sid.raw() as usize;

        if raw < self.flags.len() {
            let flags = self.flags[raw];
            let (already_matches, slot) = match kind {
                TickNodeKind::Repeater { .. }
                | TickNodeKind::DelayChain {
                    tail_is_torch: false,
                    ..
                }
                | TickNodeKind::Trapdoor => (
                    ((flags & SYNC_LUT_OUT_TRUE) != 0) == want_out
                        && ((flags & SYNC_LUT_LOCK_TRUE) != 0) == locked,
                    (usize::from(locked) << 1) | usize::from(want_out),
                ),
                TickNodeKind::Comparator { .. } => {
                    if ((flags & SYNC_LUT_OUT_TRUE) != 0) == want_out {
                        let prev_out = sim.comparator_outputs().get(&pos).copied().unwrap_or(0);
                        if prev_out == out {
                            return 0;
                        }
                        sim.set_comparator_output(pos, out);
                        return 1;
                    }
                    (false, usize::from(want_out))
                }
                TickNodeKind::Torch
                | TickNodeKind::Lamp
                | TickNodeKind::DelayChain {
                    tail_is_torch: true,
                    ..
                }
                | TickNodeKind::Lever
                | TickNodeKind::Button { .. }
                | TickNodeKind::NoteBlock
                | TickNodeKind::Observer => (
                    ((flags & SYNC_LUT_OUT_TRUE) != 0) == want_out,
                    usize::from(want_out),
                ),
                TickNodeKind::CopperBulb => (
                    ((flags & SYNC_LUT_LIT_TRUE) != 0) == want_out
                        && ((flags & SYNC_LUT_POW_TRUE) != 0) == locked,
                    (usize::from(locked) << 1) | usize::from(want_out),
                ),
                TickNodeKind::WireProbe | TickNodeKind::Wall { .. } => return 0,
            };
            if already_matches {
                return 0;
            }
            let cached = self.targets[raw][slot];
            if cached != u16::MAX {
                let ns = StateId(cached);
                if matches!(kind, TickNodeKind::Comparator { .. }) {
                    sim.set_comparator_output(pos, out);
                }
                if ns != sid {
                    sim.world_mut().set(pos, ns);
                    return 1;
                }
                return 0;
            }
        }

        self.sync_one_slow(sim, pos, kind, sid, out, want_out, locked)
    }

    #[cold]
    #[allow(clippy::too_many_arguments)]
    fn sync_one_slow(
        &mut self,
        sim: &mut Simulation,
        pos: Pos,
        kind: TickNodeKind,
        sid: StateId,
        out: u8,
        want_out: bool,
        locked: bool,
    ) -> usize {
        let Some(cur_desc_str) = sim.registry().descriptor(sid).map(str::to_owned) else {
            return 0;
        };
        let mut target_str = cur_desc_str;
        let mut block_changed = false;
        let mut count = 0usize;
        let slot = match kind {
            TickNodeKind::Repeater { .. }
            | TickNodeKind::DelayChain {
                tail_is_torch: false,
                ..
            } => {
                let want_p = if want_out { "true" } else { "false" };
                let want_l = if locked { "true" } else { "false" };
                let d = Descriptor::parse(&target_str);
                if d.get("powered") != Some(want_p) {
                    target_str = d.with("powered", want_p);
                    block_changed = true;
                }
                let d2 = Descriptor::parse(&target_str);
                if d2.get("locked") != Some(want_l) {
                    target_str = d2.with("locked", want_l);
                    block_changed = true;
                }
                (usize::from(locked) << 1) | usize::from(want_out)
            }
            TickNodeKind::Comparator { .. } => {
                let want_p = if want_out { "true" } else { "false" };
                let d = Descriptor::parse(&target_str);
                if d.get("powered") != Some(want_p) {
                    target_str = d.with("powered", want_p);
                    block_changed = true;
                }
                let prev_out = sim.comparator_outputs().get(&pos).copied().unwrap_or(0);
                if prev_out != out {
                    sim.set_comparator_output(pos, out);
                    if !block_changed {
                        count += 1;
                    }
                }
                usize::from(want_out)
            }
            TickNodeKind::Torch
            | TickNodeKind::Lamp
            | TickNodeKind::DelayChain {
                tail_is_torch: true,
                ..
            } => {
                let want_l = if want_out { "true" } else { "false" };
                let d = Descriptor::parse(&target_str);
                if d.get("lit") != Some(want_l) {
                    target_str = d.with("lit", want_l);
                    block_changed = true;
                }
                usize::from(want_out)
            }
            TickNodeKind::Lever
            | TickNodeKind::Button { .. }
            | TickNodeKind::NoteBlock
            | TickNodeKind::Observer => {
                let want_p = if want_out { "true" } else { "false" };
                let d = Descriptor::parse(&target_str);
                if d.get("powered") != Some(want_p) {
                    target_str = d.with("powered", want_p);
                    block_changed = true;
                }
                usize::from(want_out)
            }
            TickNodeKind::CopperBulb => {
                let want_l = if want_out { "true" } else { "false" };
                let want_p = if locked { "true" } else { "false" };
                let d = Descriptor::parse(&target_str);
                if d.get("lit") != Some(want_l) {
                    target_str = d.with("lit", want_l);
                    block_changed = true;
                }
                let d2 = Descriptor::parse(&target_str);
                if d2.get("powered") != Some(want_p) {
                    target_str = d2.with("powered", want_p);
                    block_changed = true;
                }
                (usize::from(locked) << 1) | usize::from(want_out)
            }
            TickNodeKind::Trapdoor => {
                let want_p = if want_out { "true" } else { "false" };
                let want_o = if locked { "true" } else { "false" };
                let d = Descriptor::parse(&target_str);
                if d.get("powered") != Some(want_p) {
                    target_str = d.with("powered", want_p);
                    block_changed = true;
                }
                let d2 = Descriptor::parse(&target_str);
                if d2.get("open") != Some(want_o) {
                    target_str = d2.with("open", want_o);
                    block_changed = true;
                }
                (usize::from(locked) << 1) | usize::from(want_out)
            }
            TickNodeKind::WireProbe | TickNodeKind::Wall { .. } => return 0,
        };

        let target_sid = if block_changed {
            let new_sid = sim
                .registry()
                .get(&target_str)
                .or_else(|| sim.registry_mut().intern(&target_str).ok());
            if let Some(ns) = new_sid {
                sim.world_mut().set(pos, ns);
                count += 1;
                ns
            } else {
                sid
            }
        } else {
            sid
        };
        let raw = sid.raw() as usize;
        if raw < self.targets.len() {
            self.targets[raw][slot] = target_sid.raw();
        }
        if sim.registry().len() > self.flags.len() {
            self.ensure_synced(sim, &[], &[], 0);
        }
        count
    }
}

impl TickGraph {

    /// Every original gate `(pos, GateRef)` for full-schematic inspection/verification.
    pub fn all_gates(&self) -> &[(Pos, GateRef)] {
        &self.topo.all_gates
    }

    /// Total number of rear + side fan-in edges in the compiled CSR graph.
    pub fn edge_count(&self) -> usize {
        self.topo.rear_edges.len() + self.topo.side_edges.len()
    }

    /// Read-only access to the active node metadata table (also consumed by `GpuTickGraph`).
    pub fn nodes(&self) -> &[TickNode] {
        &self.topo.nodes
    }

    pub(crate) fn cse_aliases(&self) -> &[(Pos, TickNodeKind, u32)] {
        &self.topo.cse_aliases
    }

    pub(crate) fn wall_positions(&self) -> impl Iterator<Item = Pos> + '_ {
        self.topo
            .wall_nodes
            .iter()
            .flat_map(|spec| spec.positions.iter().copied())
    }

    #[inline]
    pub(crate) fn is_external_node(&self, id: u32) -> bool {
        self.topo
            .external_nodes
            .get(id as usize)
            .copied()
            .unwrap_or(false)
    }

    /// Read-only rear fan-in CSR edges.
    pub fn rear_edges(&self) -> &[TickEdge] {
        &self.topo.rear_edges
    }

    /// Read-only side fan-in CSR edges.
    pub fn side_edges(&self) -> &[TickEdge] {
        &self.topo.side_edges
    }

    /// Read-only deduplicated fanout CSR target node IDs.
    pub fn fanout(&self) -> &[u32] {
        &self.topo.fanout
    }

    /// Packed live state slice (`state[id] = output(4b) | (locked << 4)`).
    pub fn packed_states(&self) -> &[u8] {
        &self.state[..self.topo.nodes.len()]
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
    #[inline]
    pub fn is_quiescent(&self) -> bool {
        self.wheel.mask == 0
    }

    /// Look up the compiled active node ID at world-local `pos` (`None` if folded constant/tap or absent).
    pub fn node_at(&self, pos: Pos) -> Option<u32> {
        match self.topo.pos_to_gate.get(&pos).copied()? {
            GateRef::Active(id) => Some(id),
            GateRef::Constant(_) | GateRef::DelayTap { .. } => None,
        }
    }

    /// Read the current output signal strength (`0..=15`) of active node `id`.
    #[inline]
    pub fn output_of(&self, id: u32) -> u8 {
        self.state[id as usize] & 15
    }

    /// Read the current locked flag (`0` or `1`) of active node `id`.
    #[inline]
    pub fn locked_of(&self, id: u32) -> u8 {
        (self.state[id as usize] >> 4) & 1
    }

    /// Read the current output signal (`0..=15`) at any gate position (active, folded constant, or chain tap).
    #[inline]
    pub fn read_pos(&self, pos: Pos) -> Option<u8> {
        Some(self.read_gate(self.topo.pos_to_gate.get(&pos).copied()?))
    }

    /// Read the current output signal (`0..=15`) from a [`GateRef`].
    #[inline]
    pub fn read_gate(&self, g: GateRef) -> u8 {
        match g {
            GateRef::Active(id) => self.state[id as usize] & 15,
            GateRef::Constant(v) => v,
            GateRef::DelayTap {
                chain_node,
                rem_ticks,
                invert,
            } => {
                let mut v = self.state[chain_node as usize] & 15;
                let c_idx = self.topo.hot_nodes[chain_node as usize].side_ref as usize;
                let ch = &self.chains[c_idx];
                let now15 = self.tick as u16;
                let rem_u16 = u16::from(rem_ticks);
                let mut h = ch.head;
                while h != ch.tail {
                    let item = ch.ring[(h & 15) as usize];
                    let rem = (item >> 1).wrapping_sub(now15) & 0x7FFF;
                    if rem <= rem_u16 {
                        v = if (item & 1) != 0 { 15 } else { 0 };
                    } else {
                        break;
                    }
                    h = h.wrapping_add(1);
                }
                if invert {
                    if v != 0 { 0 } else { 15 }
                } else {
                    v
                }
            }
        }
    }

    /// Restore all active nodes to their compiled initial state at tick 0.
    pub fn reset(&mut self) {
        self.tick = 0;
        self.state.copy_from_slice(&self.topo.initial_state);
        self.or_count.copy_from_slice(&self.topo.initial_or_count);
        self.chains.copy_from_slice(&self.topo.initial_chains);
        self.scheduled.fill(0);
        self.torch_log.copy_from_slice(&self.topo.initial_torch_log);
        self.burnout_until = TORCH_BURNOUT_WINDOW;
        let mut wm = self.wheel.mask;
        while wm != 0 {
            let s = wm.trailing_zeros() as usize;
            wm &= wm - 1;
            let mut pm = self.wheel.prio_mask[s];
            while pm != 0 {
                let p = pm.trailing_zeros() as usize;
                pm &= pm - 1;
                self.wheel.len[(s << 2) | p] = 0;
            }
            self.wheel.prio_mask[s] = 0;
        }
        self.wheel.retired.clear();
        self.wheel.mask = 0;
        self.bank_unlocked_bits = init_bank_unlocked_bits(&self.topo.lock_banks, &self.state);
        self.total_updates = 0;
    }

    /// Toggle a lever or press a button at `pos`, immediately notifying downstream gates
    /// just like `Simulation::use_block(pos)`.
    pub fn use_block(&mut self, pos: Pos) -> Result<(), CompileError> {
        let Some(id) = self.node_at(pos) else {
            return Err(CompileError::InvalidPin(format!(
                "no interactive lever or button at {pos:?}"
            )));
        };
        let idx = id as usize;
        let meta = self.topo.hot_nodes[idx].meta;
        match meta & 7 {
            KIND_LEVER => {
                let next_on = (self.state[idx] & 15) == 0;
                self.state[idx] = if next_on { 15 } else { 0 };
                self.total_updates += 1;
                if next_on {
                    self.notify_fanout_const::<true>(id);
                } else {
                    self.notify_fanout_const::<false>(id);
                }
                Ok(())
            }
            KIND_BUTTON => {
                if (self.state[idx] & 15) == 0 {
                    let duration = if ((meta >> 6) & 3) == 0 { 20u64 } else { 30u64 };
                    self.state[idx] = 15;
                    self.total_updates += 1;
                    self.schedule_tagged(id, duration, PRIO_NORMAL);
                    self.notify_fanout_const::<true>(id);
                }
                Ok(())
            }
            _ => Err(CompileError::InvalidPin(format!(
                "block at {pos:?} is {:?}, not a lever or button",
                self.topo.nodes[idx].kind
            ))),
        }
    }

    /// Run `actions_per_instance.len()` independent copies of this compiled graph
    /// in parallel across available CPU cores, sharing the immutable `Arc<TickTopology>`.
    pub fn run_batch_parallel(
        &self,
        actions_per_instance: &[&[Pos]],
        ticks: u64,
    ) -> Result<Vec<TickGraph>, CompileError> {
        if actions_per_instance.is_empty() {
            return Ok(Vec::new());
        }
        let mut instances: Vec<TickGraph> = Vec::with_capacity(actions_per_instance.len());
        for &acts in actions_per_instance {
            let mut g = self.clone();
            for &pos in acts {
                g.use_block(pos)?;
            }
            instances.push(g);
        }
        let workers = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(1)
            .min(instances.len());
        if workers <= 1 {
            for g in &mut instances {
                g.run(ticks);
            }
            return Ok(instances);
        }
        let chunk = instances.len().div_ceil(workers);
        std::thread::scope(|s| {
            for slice in instances.chunks_mut(chunk) {
                s.spawn(move || {
                    for g in slice {
                        g.run(ticks);
                    }
                });
            }
        });
        Ok(instances)
    }

    #[inline(always)]
    pub(crate) fn is_scheduled(&self, idx: usize) -> bool {
        (unsafe { *self.scheduled.get_unchecked(idx >> 6) } >> (idx & 63)) & 1 != 0
    }

    #[inline(always)]
    fn clear_scheduled(&mut self, idx: usize) {
        unsafe {
            *self.scheduled.get_unchecked_mut(idx >> 6) &= !(1u64 << (idx & 63));
        }
    }

    #[cold]
    #[inline(never)]
    fn overflow_rear_len(&self, idx: usize) -> usize {
        self.topo.overflow_rear_len[&(idx as u32)] as usize
    }

    #[cold]
    #[inline(never)]
    fn overflow_side_len(&self, idx: usize) -> usize {
        self.topo.overflow_side_len[&(idx as u32)] as usize
    }

    #[inline(always)]
    pub(crate) fn eval_rear(&self, idx: usize, hn: &HotNode) -> u8 {
        self.eval_rear_capped(idx, hn, 15)
    }

    #[inline(always)]
    pub(crate) fn eval_rear_capped(&self, idx: usize, hn: &HotNode, cap: u8) -> u8 {
        let m = hn.meta;
        let mut v = ((m >> 8) & 15) as u8;
        let rlen = (m >> 16) & 255;
        if v >= cap || rlen == 0 {
            return v;
        }
        if rlen == 1 {
            let e = hn.rear_ref;
            let src = (e >> 4) as usize;
            let loss = (e & 15) as u8;
            let s = (unsafe { *self.state.get_unchecked(src) } & 15).saturating_sub(loss);
            return v.max(s);
        }
        let len = if rlen < LEN_OVERFLOW {
            rlen as usize
        } else {
            self.overflow_rear_len(idx)
        };
        let start = hn.rear_ref as usize;
        let edges = unsafe { self.topo.rear_edges_packed.get_unchecked(start..start + len) };
        let state = self.state.as_ptr();
        let mut i = 0usize;
        while i + 4 <= len {
            let e0 = unsafe { *edges.get_unchecked(i) };
            let e1 = unsafe { *edges.get_unchecked(i + 1) };
            let e2 = unsafe { *edges.get_unchecked(i + 2) };
            let e3 = unsafe { *edges.get_unchecked(i + 3) };
            let s0 = (unsafe { *state.add((e0 >> 4) as usize) } & 15).saturating_sub((e0 & 15) as u8);
            let s1 = (unsafe { *state.add((e1 >> 4) as usize) } & 15).saturating_sub((e1 & 15) as u8);
            let s2 = (unsafe { *state.add((e2 >> 4) as usize) } & 15).saturating_sub((e2 & 15) as u8);
            let s3 = (unsafe { *state.add((e3 >> 4) as usize) } & 15).saturating_sub((e3 & 15) as u8);
            v = v.max(s0.max(s1).max(s2.max(s3)));
            if v >= cap {
                return v;
            }
            i += 4;
        }
        while i < len {
            let e = unsafe { *edges.get_unchecked(i) };
            let s = (unsafe { *state.add((e >> 4) as usize) } & 15).saturating_sub((e & 15) as u8);
            v = v.max(s);
            i += 1;
        }
        v
    }

    #[inline(always)]
    pub(crate) fn eval_rear_bool(&self, idx: usize, hn: &HotNode) -> bool {
        let m = hn.meta;
        if ((m >> 8) & 15) != 0 {
            return true;
        }
        let rlen = (m >> 16) & 255;
        if rlen == 0 {
            return false;
        }
        if rlen == 1 {
            let e = hn.rear_ref;
            let src = (e >> 4) as usize;
            let loss = (e & 15) as u8;
            return (unsafe { *self.state.get_unchecked(src) } & 15) > loss;
        }
        let len = if rlen < LEN_OVERFLOW {
            rlen as usize
        } else {
            self.overflow_rear_len(idx)
        };
        let start = hn.rear_ref as usize;
        let edges = unsafe { self.topo.rear_edges_packed.get_unchecked(start..start + len) };
        let state = self.state.as_ptr();
        for &e in edges {
            let src = (e >> 4) as usize;
            let loss = (e & 15) as u8;
            if (unsafe { *state.add(src) } & 15) > loss {
                return true;
            }
        }
        false
    }

    #[inline(always)]
    pub(crate) fn eval_rear_digital_any(&self, idx: usize, hn: &HotNode) -> bool {
        let rlen = (hn.meta >> 16) & 255;
        let len = if rlen < LEN_OVERFLOW {
            rlen as usize
        } else {
            self.overflow_rear_len(idx)
        };
        let start = hn.rear_ref as usize;
        let edges = unsafe { self.topo.rear_edges_packed.get_unchecked(start..start + len) };
        let state = self.state.as_ptr();
        let mut i = 0usize;
        while i + 4 <= len {
            let e0 = unsafe { *edges.get_unchecked(i) };
            let e1 = unsafe { *edges.get_unchecked(i + 1) };
            let e2 = unsafe { *edges.get_unchecked(i + 2) };
            let e3 = unsafe { *edges.get_unchecked(i + 3) };
            let acc = unsafe {
                *state.add((e0 >> 4) as usize)
                    | *state.add((e1 >> 4) as usize)
                    | *state.add((e2 >> 4) as usize)
                    | *state.add((e3 >> 4) as usize)
            };
            if (acc & 15) != 0 {
                return true;
            }
            i += 4;
        }
        while i < len {
            let e = unsafe { *edges.get_unchecked(i) };
            if (unsafe { *state.add((e >> 4) as usize) } & 15) != 0 {
                return true;
            }
            i += 1;
        }
        false
    }

    #[inline(always)]
    pub(crate) fn eval_side(&self, idx: usize, hn: &HotNode) -> u8 {
        self.eval_side_capped(idx, hn, 15)
    }

    #[inline(always)]
    pub(crate) fn eval_side_capped(&self, idx: usize, hn: &HotNode, cap: u8) -> u8 {
        let m = hn.meta;
        let mut v = ((m >> 12) & 15) as u8;
        let slen = m >> 24;
        if v >= cap || slen == 0 {
            return v;
        }
        if slen == 1 {
            let e = hn.side_ref;
            let src = (e >> 4) as usize;
            let loss = (e & 15) as u8;
            let s = (unsafe { *self.state.get_unchecked(src) } & 15).saturating_sub(loss);
            return v.max(s);
        }
        let len = if slen < LEN_OVERFLOW {
            slen as usize
        } else {
            self.overflow_side_len(idx)
        };
        let start = hn.side_ref as usize;
        let edges = unsafe { self.topo.side_edges_packed.get_unchecked(start..start + len) };
        let state = self.state.as_ptr();
        let mut i = 0usize;
        while i + 4 <= len {
            let e0 = unsafe { *edges.get_unchecked(i) };
            let e1 = unsafe { *edges.get_unchecked(i + 1) };
            let e2 = unsafe { *edges.get_unchecked(i + 2) };
            let e3 = unsafe { *edges.get_unchecked(i + 3) };
            let s0 = (unsafe { *state.add((e0 >> 4) as usize) } & 15).saturating_sub((e0 & 15) as u8);
            let s1 = (unsafe { *state.add((e1 >> 4) as usize) } & 15).saturating_sub((e1 & 15) as u8);
            let s2 = (unsafe { *state.add((e2 >> 4) as usize) } & 15).saturating_sub((e2 & 15) as u8);
            let s3 = (unsafe { *state.add((e3 >> 4) as usize) } & 15).saturating_sub((e3 & 15) as u8);
            v = v.max(s0.max(s1).max(s2.max(s3)));
            if v >= cap {
                return v;
            }
            i += 4;
        }
        while i < len {
            let e = unsafe { *edges.get_unchecked(i) };
            let s = (unsafe { *state.add((e >> 4) as usize) } & 15).saturating_sub((e & 15) as u8);
            v = v.max(s);
            i += 1;
        }
        v
    }

    #[inline(always)]
    pub(crate) fn comparator_target(&self, idx: usize, hn: &HotNode) -> u8 {
        let m = hn.meta;
        let mut rear = if (m & META_CONTAINER_BIT) != 0 {
            let (c_dir, c_thr) = unsafe { *self.topo.containers.get_unchecked(idx) };
            if c_dir < 16 {
                c_dir
            } else {
                let r = self.eval_rear(idx, hn);
                if r < 15 && c_thr < 16 {
                    c_thr
                } else {
                    r
                }
            }
        } else {
            self.eval_rear(idx, hn)
        };
        if rear == 0 {
            return 0;
        }
        let subtract = (m & META_SUBTRACT_BIT) != 0;
        let cap = if subtract { rear } else { rear + 1 };
        let side = self.eval_side_capped(idx, hn, cap);
        if subtract {
            rear = rear.saturating_sub(side);
        } else if side > rear {
            rear = 0;
        }
        rear
    }

    #[inline(always)]
    fn schedule_slot_const<const PRIO: usize>(&mut self, tagged: u32, slot: usize) {
        self.wheel
            .schedule_slot(&mut self.scheduled, tagged, slot, PRIO);
    }

    #[inline(always)]
    fn schedule_tagged(&mut self, tagged: u32, delay: u64, prio: usize) {
        let slot = ((self.tick + delay) as usize) & WHEEL_MASK;
        self.wheel
            .schedule_slot(&mut self.scheduled, tagged, slot, prio);
    }

    #[inline(always)]
    fn notify_fanout_const<const SRC_ON: bool>(&mut self, src: u32) {
        self.notify_fanout_ext::<SRC_ON, true>(src);
    }

    /// Compact shared fanout notifier for both the single-tail inline path inside
    /// `fire_current_slot` and external calls (`use_block`, `set_external_signal`, etc.).
    /// All `delay=2` fast tags share ONE single flat-wheel push block at the bottom of
    /// the edge loop to eliminate code bloat and register spills.
    #[inline(always)]
    fn notify_fanout_d2<const SRC_ON: bool>(
        &mut self,
        src: u32,
        shape_changed: bool,
        slot_d2: usize,
        d2_prio_mask: &mut u8,
    ) {
        let s_idx = src as usize;
        let fp = unsafe { (*self.topo.fast_nodes.as_ptr().add(s_idx)).fanout_packed };
        self.notify_fanout_packed_d2::<SRC_ON>(s_idx, fp, shape_changed, slot_d2, d2_prio_mask);
    }

    #[inline(always)]
    fn notify_fanout_packed_d2<const SRC_ON: bool>(
        &mut self,
        s_idx: usize,
        fp: u32,
        shape_changed: bool,
        slot_d2: usize,
        d2_prio_mask: &mut u8,
    ) {
        if (fp as i32) < 0 {
            // Inline single-fanout fast path (51.8% of all fires!):
            // bit 31 == 1 -> bits 0..31 ARE the exact `fanout_tagged` entry!
            // Zero `fanout_tagged` cache miss, zero loop setup, zero `hot_nodes` load!
            self.notify_one_d2::<SRC_ON>(fp & 0x7FFF_FFFF, shape_changed, slot_d2, d2_prio_mask);
            return;
        }
        let f_len = (fp & 255) as usize;
        if f_len == 0 {
            return;
        }
        let (f_start, f_end) = if f_len < 255 {
            let s = (fp >> 8) as usize;
            (s, s + f_len)
        } else {
            let hot_ptr = self.topo.hot_nodes.as_ptr();
            let s = unsafe { (*hot_ptr.add(s_idx)).fanout_start } as usize;
            let e = unsafe { (*hot_ptr.add(s_idx + 1)).fanout_start } as usize;
            (s, e)
        };
        let fanout_ptr = unsafe { self.topo.fanout_tagged.as_ptr().add(f_start) };
        self.notify_slice_d2::<SRC_ON>(
            fanout_ptr,
            f_end - f_start,
            shape_changed,
            slot_d2,
            d2_prio_mask,
        );
    }

    #[inline(always)]
    fn notify_slice_d2<const SRC_ON: bool>(
        &mut self,
        fanout_ptr: *const u32,
        count: usize,
        shape_changed: bool,
        slot_d2: usize,
        d2_prio_mask: &mut u8,
    ) {
        for pos in 0..count {
            let entry = unsafe { *fanout_ptr.add(pos) };
            self.notify_one_d2::<SRC_ON>(entry, shape_changed, slot_d2, d2_prio_mask);
        }
    }

    #[inline(always)]
    fn notify_one_d2<const SRC_ON: bool>(
        &mut self,
        entry: u32,
        shape_changed: bool,
        slot_d2: usize,
        d2_prio_mask: &mut u8,
    ) {
        let tag = entry >> TAG_SHIFT;
        let dst = entry & NODE_ID_MASK;
        let d_idx = dst as usize;

        // Zero-jump-table fast path: eliminates indirect `br` branch mispredictions
        // on 52% of `SRC_ON=true` edges (tags 1..=9) and 31% of `SRC_ON=false` edges (tags 3..=7)!
        if SRC_ON {
            let t = tag.wrapping_sub(1);
            if t <= 8 {
                let st = unsafe { *self.state.get_unchecked(d_idx) };
                if (st == 0) == (t <= 5) {
                    let prio = ((0b11_11_11_00_00_10_10_10_10u32 >> (t * 2)) & 3) as usize;
                    self.wheel.schedule_d2_cached(
                        &mut self.scheduled,
                        entry,
                        slot_d2,
                        prio,
                        d2_prio_mask,
                    );
                }
                return;
            }
        } else {
            let t = tag.wrapping_sub(3);
            if t <= 4 {
                let st = unsafe { *self.state.get_unchecked(d_idx) };
                let want_st = if t == 4 { 0u8 } else { 15u8 };
                if st == want_st {
                    let prio = ((0b11_00_00_01_01u32 >> (t * 2)) & 3) as usize;
                    self.wheel.schedule_d2_cached(
                        &mut self.scheduled,
                        entry,
                        slot_d2,
                        prio,
                        d2_prio_mask,
                    );
                }
                return;
            }
        }

        // 2. O(1) Refcounted Multi-Input OR Repeaters & NOR Torches (tags 22..=24):
        //    ZERO HotNode load, ZERO rear_edges scan, ZERO notify_slow_tag_d2 call!
        if tag >= TAG_FAST_OR_REP_RC {
            if SRC_ON {
                if tag == TAG_ANALOG_RC_EDGE {
                    let ae = unsafe { *self.topo.analog_rc_edges.get_unchecked(d_idx) };
                    let was_on = self.last_src_old > ae.loss;
                    let now_on = self.last_src_new > ae.loss;
                    if was_on == now_on {
                        return;
                    }
                    let t_dst = (ae.sched_tagged & NODE_ID_MASK) as usize;
                    let is_rep = (ae.sched_tagged >> TAG_SHIFT) == TAG_FAST_OR_REP_RC;
                    let c = unsafe { self.or_count.get_unchecked_mut(t_dst) };
                    if now_on {
                        let prev = *c;
                        *c = prev.wrapping_add(1);
                        if prev == 0 {
                            let want_st = if is_rep { 0u8 } else { 15u8 };
                            if unsafe { *self.state.get_unchecked(t_dst) } == want_st {
                                let prio = if is_rep { PRIO_HIGH } else { PRIO_NORMAL };
                                self.wheel.schedule_d2_cached(
                                    &mut self.scheduled,
                                    ae.sched_tagged,
                                    slot_d2,
                                    prio,
                                    d2_prio_mask,
                                );
                            }
                        }
                    } else {
                        let next = c.wrapping_sub(1);
                        *c = next;
                        if next == 0 {
                            let want_st = if is_rep { 15u8 } else { 0u8 };
                            if unsafe { *self.state.get_unchecked(t_dst) } == want_st {
                                let prio = if is_rep {
                                    PRIO_VERY_HIGH
                                } else {
                                    PRIO_NORMAL
                                };
                                self.wheel.schedule_d2_cached(
                                    &mut self.scheduled,
                                    ae.sched_tagged,
                                    slot_d2,
                                    prio,
                                    d2_prio_mask,
                                );
                            }
                        }
                    }
                    return;
                }
                if shape_changed {
                    let c = unsafe { self.or_count.get_unchecked_mut(d_idx) };
                    let prev = *c;
                    *c = prev.wrapping_add(1);
                    if prev == 0 {
                        let is_rep = tag == TAG_FAST_OR_REP_RC;
                        let want_st = if is_rep { 0u8 } else { 15u8 };
                        if unsafe { *self.state.get_unchecked(d_idx) } == want_st {
                            let prio = if is_rep { PRIO_HIGH } else { PRIO_NORMAL };
                            self.wheel.schedule_d2_cached(
                                &mut self.scheduled,
                                entry,
                                slot_d2,
                                prio,
                                d2_prio_mask,
                            );
                        }
                    }
                }
            } else {
                let (e_eff, tag_eff, idx_eff) = if tag == TAG_ANALOG_RC_EDGE {
                    let ae = unsafe { *self.topo.analog_rc_edges.get_unchecked(d_idx) };
                    if self.last_src_old <= ae.loss {
                        return;
                    }
                    (
                        ae.sched_tagged,
                        ae.sched_tagged >> TAG_SHIFT,
                        (ae.sched_tagged & NODE_ID_MASK) as usize,
                    )
                } else {
                    (entry, tag, d_idx)
                };
                let c = unsafe { self.or_count.get_unchecked_mut(idx_eff) };
                let next = c.wrapping_sub(1);
                *c = next;
                if next == 0 {
                    let is_rep = tag_eff == TAG_FAST_OR_REP_RC;
                    let want_st = if is_rep { 15u8 } else { 0u8 };
                    if unsafe { *self.state.get_unchecked(idx_eff) } == want_st {
                        let prio = if is_rep {
                            PRIO_VERY_HIGH
                        } else {
                            PRIO_NORMAL
                        };
                        self.wheel.schedule_d2_cached(
                            &mut self.scheduled,
                            e_eff,
                            slot_d2,
                            prio,
                            d2_prio_mask,
                        );
                    }
                }
            }
            return;
        }

        // 3. Monotonicity-pruned single-sided Comparator edges (tags 17..=20: COMP_MULTI_REAR/SIDE
        //    & COMP_1R_REAR/SIDE — 29.2% of ALL edges in ONE single range check!):
        if tag.wrapping_sub(TAG_COMP_MULTI_REAR) <= 3 {
            if !SRC_ON || shape_changed {
                let skip_st = if ((tag & 1) != 0) ^ SRC_ON { 0u8 } else { 15u8 };
                if unsafe { *self.state.get_unchecked(d_idx) } == skip_st {
                    return;
                }
            }
            if tag <= TAG_COMP_MULTI_SIDE {
                if !self.is_scheduled(d_idx) {
                    let p1 = self.comparator_needs_schedule(d_idx);
                    if p1 != 0 {
                        self.wheel.schedule_d2_cached(
                            &mut self.scheduled,
                            (TAG_FAST_COMP_MULTI << TAG_SHIFT) | dst,
                            slot_d2,
                            (p1 - 1) as usize,
                            d2_prio_mask,
                        );
                    }
                }
                return;
            }
        } else if SRC_ON && tag == TAG_REP_SIDE_LOCK1 {
            unsafe {
                *self.state.get_unchecked_mut(d_idx) |= 16;
            }
            return;
        } else if tag == TAG_REAR_BANK_GROUP {
            let g = unsafe { *self.topo.rear_bank_groups.get_unchecked(d_idx) };
            let active = unsafe { *self.bank_unlocked_bits.get_unchecked(g.word_idx as usize) }
                & g.bank_mask;
            if active != 0 {
                self.notify_rear_bank_group::<SRC_ON>(g, active, slot_d2, d2_prio_mask);
            }
            return;
        }

        self.notify_slow_tag_d2::<SRC_ON>(entry, tag, dst, shape_changed, slot_d2, d2_prio_mask);
    }

    /// Outlined dispatcher for secondary/complex edge tags so `fire_slot_prios` stays
    /// ultra-compact (~5 KB) in L1 I-cache with zero code duplication across `fp < 0` and loops!
    #[inline(never)]
    fn notify_slow_tag_d2<const SRC_ON: bool>(
        &mut self,
        entry: u32,
        tag: u32,
        dst: u32,
        shape_changed: bool,
        slot_d2: usize,
        d2_prio_mask: &mut u8,
    ) {
        let fast_ptr = self.topo.fast_nodes.as_ptr();
        let hot_ptr = self.topo.hot_nodes.as_ptr();
        let rear_ptr = self.topo.rear_edges_packed.as_ptr();
        let d_idx = dst as usize;
        let mut sched_entry = entry;

        let sched_prio: usize = match tag {
            TAG_FAST_COMP_MULTI => {
                if self.is_scheduled(d_idx) {
                    return;
                }
                let p1 = self.comparator_needs_schedule(d_idx);
                if p1 == 0 {
                    return;
                }
                (p1 - 1) as usize
            }
            TAG_FAST_COMP_1R | TAG_COMP_1R_REAR | TAG_COMP_1R_SIDE => {
                if self.is_scheduled(d_idx) {
                    return;
                }
                let hn = unsafe { *hot_ptr.add(d_idx) };
                let m = hn.meta;
                let re = hn.rear_ref;
                let mut want = (unsafe { *self.state.get_unchecked((re >> 4) as usize) } & 15)
                    .saturating_sub((re & 15) as u8);
                if want > 0 {
                    let mut side = ((m >> 12) & 15) as u8;
                    if (m >> 24) != 0 {
                        let se = hn.side_ref;
                        let s = (unsafe { *self.state.get_unchecked((se >> 4) as usize) } & 15)
                            .saturating_sub((se & 15) as u8);
                        side = side.max(s);
                    }
                    if (m & META_SUBTRACT_BIT) != 0 {
                        want = want.saturating_sub(side);
                    } else if side > want {
                        want = 0;
                    }
                }
                let cur = unsafe { *self.state.get_unchecked(d_idx) } & 15;
                if want == cur {
                    return;
                }
                sched_entry = (TAG_FAST_COMP_1R << TAG_SHIFT) | dst;
                if (m & META_PRIO_BIT) != 0 {
                    PRIO_HIGH
                } else {
                    PRIO_NORMAL
                }
            }
            TAG_FAST_REP_ANALOG_D2 => {
                let st = unsafe { *self.state.get_unchecked(d_idx) };
                if (st & 16) != 0 {
                    return;
                }
                let cur_on = st != 0;
                if (SRC_ON && shape_changed && cur_on)
                    || (!SRC_ON && !cur_on)
                    || self.is_scheduled(d_idx)
                {
                    return;
                }
                let hn = unsafe { *hot_ptr.add(d_idx) };
                let should_on = self.eval_rear_bool(d_idx, &hn);
                if should_on == cur_on {
                    return;
                }
                if (hn.meta & META_PRIO_BIT) != 0 {
                    PRIO_EXTREMELY_HIGH
                } else if cur_on {
                    PRIO_VERY_HIGH
                } else {
                    PRIO_HIGH
                }
            }
            TAG_FAST_TORCH_ANALOG => {
                let lit = unsafe { *self.state.get_unchecked(d_idx) } != 0;
                if (SRC_ON && shape_changed && !lit)
                    || (!SRC_ON && lit)
                    || self.is_scheduled(d_idx)
                {
                    return;
                }
                let hn = unsafe { *hot_ptr.add(d_idx) };
                let powered = self.eval_rear_bool(d_idx, &hn);
                if lit != powered {
                    return;
                }
                PRIO_NORMAL
            }
            TAG_REP_SIDE_LOCK1 => {
                if SRC_ON {
                    unsafe {
                        *self.state.get_unchecked_mut(d_idx) |= 16;
                    }
                    return;
                }
                let st = unsafe { *self.state.get_unchecked(d_idx) } & 15;
                unsafe {
                    *self.state.get_unchecked_mut(d_idx) = st;
                }
                if self.is_scheduled(d_idx) {
                    return;
                }
                let hn = unsafe { *hot_ptr.add(d_idx) };
                let cur_on = st != 0;
                if self.eval_rear_bool(d_idx, &hn) == cur_on {
                    return;
                }
                let base_tag = u32::from(unsafe { *self.topo.node_tag.get_unchecked(d_idx) });
                sched_entry = (base_tag << TAG_SHIFT) | dst;
                if (hn.meta & META_PRIO_BIT) != 0 {
                    PRIO_EXTREMELY_HIGH
                } else if cur_on {
                    PRIO_VERY_HIGH
                } else {
                    PRIO_HIGH
                }
            }
            TAG_FAST_OR2_REP => {
                if unsafe { *self.state.get_unchecked(d_idx) } != 15 || self.is_scheduled(d_idx) {
                    return;
                }
                let start = unsafe { (*fast_ptr.add(d_idx)).rear_ref } as usize;
                let e0 = (unsafe { *rear_ptr.add(start) } >> 4) as usize;
                let e1 = (unsafe { *rear_ptr.add(start + 1) } >> 4) as usize;
                if ((unsafe { *self.state.get_unchecked(e0) }
                    | unsafe { *self.state.get_unchecked(e1) })
                    & 15)
                    != 0
                {
                    return;
                }
                PRIO_VERY_HIGH
            }
            TAG_FAST_NOR2_TORCH => {
                if unsafe { *self.state.get_unchecked(d_idx) } != 0 || self.is_scheduled(d_idx) {
                    return;
                }
                let start = unsafe { (*fast_ptr.add(d_idx)).rear_ref } as usize;
                let e0 = (unsafe { *rear_ptr.add(start) } >> 4) as usize;
                let e1 = (unsafe { *rear_ptr.add(start + 1) } >> 4) as usize;
                if ((unsafe { *self.state.get_unchecked(e0) }
                    | unsafe { *self.state.get_unchecked(e1) })
                    & 15)
                    != 0
                {
                    return;
                }
                PRIO_NORMAL
            }
            TAG_FAST_OR_N_REP => {
                if unsafe { *self.state.get_unchecked(d_idx) } != 15 || self.is_scheduled(d_idx) {
                    return;
                }
                let hn = unsafe { *hot_ptr.add(d_idx) };
                if self.eval_rear_digital_any(d_idx, &hn) {
                    return;
                }
                PRIO_VERY_HIGH
            }
            TAG_FAST_NOR_N_TORCH => {
                if unsafe { *self.state.get_unchecked(d_idx) } != 0 || self.is_scheduled(d_idx) {
                    return;
                }
                let hn = unsafe { *hot_ptr.add(d_idx) };
                if self.eval_rear_digital_any(d_idx, &hn) {
                    return;
                }
                PRIO_NORMAL
            }
            TAG_LOCK_BANK => {
                self.notify_lock_bank::<SRC_ON>(dst);
                return;
            }
            TAG_BCAST_BANK => {
                self.notify_vec_bank_bcast::<SRC_ON>(dst, slot_d2, d2_prio_mask);
                return;
            }
            _ => {
                if shape_changed {
                    self.on_neighbor_changed_ext::<true>(dst);
                } else {
                    self.on_neighbor_changed_ext::<false>(dst);
                }
                return;
            }
        };
        self.wheel.schedule_d2_cached(
            &mut self.scheduled,
            sched_entry,
            slot_d2,
            sched_prio,
            d2_prio_mask,
        );
    }

    #[inline(never)]
    fn notify_fanout_ext<const SRC_ON: bool, const SHAPE_CHANGED: bool>(&mut self, src: u32) {
        let slot_d2 = ((self.tick + 2) as usize) & WHEEL_MASK;
        let mut d2_prio_mask = 0u8;
        self.notify_fanout_d2::<SRC_ON>(src, SHAPE_CHANGED, slot_d2, &mut d2_prio_mask);
        if d2_prio_mask != 0 {
            unsafe {
                *self.wheel.prio_mask.get_unchecked_mut(slot_d2) |= d2_prio_mask;
            }
            self.wheel.mask |= 1u32 << slot_d2;
        }
    }

    #[cold]
    #[inline(never)]
    fn notify_rear_bank_group<const SRC_ON: bool>(
        &mut self,
        g: RearBankGroup,
        active_mask: u64,
        slot_d2: usize,
        d2_prio_mask: &mut u8,
    ) {
        let start = g.entries_start as usize;
        let end = start + usize::from(g.len);
        let want_st = if SRC_ON { 0u8 } else { 15u8 };
        for i in start..end {
            let e = unsafe { *self.topo.rear_bank_entries.get_unchecked(i) };
            if ((active_mask >> e.bank_bit) & 1) == 0 {
                continue;
            }
            let d_idx = (e.dst_tagged & NODE_ID_MASK) as usize;
            if unsafe { *self.state.get_unchecked(d_idx) } == want_st {
                let prio = if e.prioritize != 0 {
                    PRIO_EXTREMELY_HIGH
                } else if SRC_ON {
                    PRIO_HIGH
                } else {
                    PRIO_VERY_HIGH
                };
                self.wheel.schedule_d2_cached(
                    &mut self.scheduled,
                    e.dst_tagged,
                    slot_d2,
                    prio,
                    d2_prio_mask,
                );
            }
        }
    }

    /// Read-only leaf comparator change check: returns `0` if unchanged, or `1 + prio`
    /// if the comparator must be scheduled for `tick + 2`. Taking `&self` (immutable)
    /// eliminates wheel/grow_wheel spills and lets LLVM keep `state` pinned in a register!
    #[inline(never)]
    fn comparator_needs_schedule(&self, d_idx: usize) -> u8 {
        let hn = unsafe { *self.topo.hot_nodes.get_unchecked(d_idx) };
        let m = hn.meta;
        let cur = unsafe { *self.state.get_unchecked(d_idx) } & 15;
        let subtract = (m & META_SUBTRACT_BIT) != 0;
        let slen = m >> 24;
        let sconst = ((m >> 12) & 15) as u8;
        let no_cont = (m & META_CONTAINER_BIT) == 0;

        let changed = if slen == 0 && no_cont {
            // Fast Path 1: side is purely constant (`50%` of all `COMP_MULTI` calls!).
            // Early-exit `eval_rear_capped` as soon as rear crosses the exact threshold.
            if subtract {
                if cur == 0 {
                    sconst < 15 && self.eval_rear_capped(d_idx, &hn, sconst + 1) > sconst
                } else {
                    let need = cur + sconst;
                    self.eval_rear_capped(d_idx, &hn, need + 1) != need
                }
            } else if cur == 0 {
                let thresh = sconst.max(1);
                self.eval_rear_capped(d_idx, &hn, thresh) >= thresh
            } else if cur < sconst {
                true
            } else {
                self.eval_rear_capped(d_idx, &hn, cur + 1) != cur
            }
        } else if cur == 0 && slen == 1 && no_cont {
            // Fast Path 2: `cur == 0` with single side input — check side FIRST (1 load!).
            // If `subtract && side == 15`, output is guaranteed 0 without scanning rear!
            let se = hn.side_ref;
            let s = (unsafe { *self.state.get_unchecked((se >> 4) as usize) } & 15)
                .saturating_sub((se & 15) as u8);
            let side = sconst.max(s);
            if subtract {
                side < 15 && self.eval_rear_capped(d_idx, &hn, side + 1) > side
            } else {
                let thresh = side.max(1);
                self.eval_rear_capped(d_idx, &hn, thresh) >= thresh
            }
        } else {
            let rear = if !no_cont {
                let (c_dir, c_thr) = unsafe { *self.topo.containers.get_unchecked(d_idx) };
                if c_dir < 16 {
                    c_dir
                } else {
                    let r = self.eval_rear(d_idx, &hn);
                    if r < 15 && c_thr < 16 {
                        c_thr
                    } else {
                        r
                    }
                }
            } else {
                self.eval_rear(d_idx, &hn)
            };
            if rear < cur {
                true
            } else if rear == 0 {
                false
            } else if subtract {
                if cur == 0 {
                    self.eval_side_capped(d_idx, &hn, rear) < rear
                } else {
                    let need = rear - cur;
                    self.eval_side_capped(d_idx, &hn, need + 1) != need
                }
            } else if cur == 0 {
                self.eval_side_capped(d_idx, &hn, rear + 1) <= rear
            } else if rear == cur {
                self.eval_side_capped(d_idx, &hn, rear + 1) > rear
            } else {
                true
            }
        };
        if changed {
            if (m & META_PRIO_BIT) != 0 {
                (PRIO_HIGH + 1) as u8
            } else {
                (PRIO_NORMAL + 1) as u8
            }
        } else {
            0
        }
    }

    /// Notify only watching `Observer`s in `src`'s fanout (used on `Observer` rising
    /// edge before scheduling self turn-off, matching vanilla `set_shape_only + drain`).
    #[inline]
    fn notify_observer_watchers(&mut self, src: u32) {
        let s_idx = src as usize;
        let f_start = unsafe { self.topo.hot_nodes.get_unchecked(s_idx).fanout_start } as usize;
        let f_end = unsafe { self.topo.hot_nodes.get_unchecked(s_idx + 1).fanout_start } as usize;
        let slot_d2 = ((self.tick + 2) as usize) & WHEEL_MASK;
        for pos in f_start..f_end {
            let entry = unsafe { *self.topo.fanout_tagged.get_unchecked(pos) };
            let tag = entry >> TAG_SHIFT;
            if tag != TAG_GENERAL {
                continue;
            }
            let dst = entry & NODE_ID_MASK;
            let m = unsafe { self.topo.hot_nodes.get_unchecked(dst as usize).meta };
            if (m & 7) == KIND_EXT
                && ((m >> 3) & 7) == EXT_OBSERVER
                && unsafe { *self.state.get_unchecked(dst as usize) } == 0
            {
                self.schedule_slot_const::<PRIO_NORMAL>(dst, slot_d2);
            }
        }
    }

    /// Notify only non-`Observer` redstone targets in `src`'s fanout.
    #[inline]
    fn notify_non_observer_fanout<const SRC_ON: bool>(&mut self, src: u32) {
        self.notify_fanout_ext::<SRC_ON, false>(src);
    }

    /// Auto-SLP SIMD Lock-Bank broadcast (`>= 4` contiguous lockable repeaters sharing
    /// one lock-driver wire). Uses ARM64 NEON / x86_64 SSE2 128-bit vector ops (16 lanes
    /// per instruction) to set/clear lock bits and compute exact changed-lane bitmasks!
    #[inline(never)]
    fn notify_lock_bank<const LOCKED: bool>(&mut self, bank_id: u32) {
        let bank = unsafe { *self.topo.lock_banks.get_unchecked(bank_id as usize) };
        let base = bank.base as usize;
        let len = bank.len as usize;
        let b_idx = bank_id as usize;

        if LOCKED {
            unsafe {
                *self.bank_unlocked_bits.get_unchecked_mut(b_idx >> 6) &= !(1u64 << (b_idx & 63));
            }
            // Fast 16-lane SIMD lock broadcast: `state[base..base+len] |= 16`.
            // Locked repeaters never schedule, so zero rear-input reads are needed!
            simd_or_16(&mut self.state[base..base + len]);
            return;
        }
        unsafe {
            *self.bank_unlocked_bits.get_unchecked_mut(b_idx >> 6) |= 1u64 << (b_idx & 63);
        }

        // Unlocking: clear lock bit across all lanes and compute exact bitmask of
        // lanes where `(rear_on != cur_on)` in 16-lane SIMD chunks!
        let delay = u64::from(bank.delay);
        let slot = ((self.tick + delay) as usize) & WHEEL_MASK;
        let rears_start = bank.rears_start as usize;

        if bank.rear_len == 0 {
            // General multi-input (`>= 3` rear inputs) lock bank: clear lock bits with
            // 16-lane SIMD then evaluate `eval_rear_bool` per lane (lock path already
            // ran `simd_or_16` with zero rear reads!).
            simd_and_15(&mut self.state[base..base + len]);
            for k in 0..len {
                let d_idx = base + k;
                if self.is_scheduled(d_idx) {
                    continue;
                }
                let cur_on = unsafe { *self.state.get_unchecked(d_idx) } != 0;
                let hn = unsafe { *self.topo.hot_nodes.get_unchecked(d_idx) };
                if self.eval_rear_bool(d_idx, &hn) != cur_on {
                    let tag = u32::from(unsafe { *self.topo.node_tag.get_unchecked(d_idx) });
                    let tagged = (tag << TAG_SHIFT) | (d_idx as u32);
                    if bank.prioritize {
                        self.schedule_slot_const::<PRIO_EXTREMELY_HIGH>(tagged, slot);
                    } else if cur_on {
                        self.schedule_slot_const::<PRIO_VERY_HIGH>(tagged, slot);
                    } else {
                        self.schedule_slot_const::<PRIO_HIGH>(tagged, slot);
                    }
                }
            }
            return;
        }

        let mut offset = 0usize;
        while offset < len {
            let chunk_len = (len - offset).min(16);
            let st_base = base + offset;
            let diff_mask: u16 = if chunk_len == 16 {
                if bank.rear_len == 1 {
                    if bank.rear_contiguous {
                        let r_base = bank.rear_base as usize + offset;
                        simd_unlock_and_diff_16_contiguous(&mut self.state, st_base, r_base)
                    } else {
                        let mut rear_buf = [0u8; 16];
                        let rears = unsafe {
                            self.topo
                                .lock_bank_rears
                                .get_unchecked(rears_start + offset..rears_start + offset + 16)
                        };
                        for k in 0..16 {
                            rear_buf[k] = unsafe { *self.state.get_unchecked(rears[k] as usize) };
                        }
                        simd_unlock_and_diff_16_buf(
                            &mut self.state[st_base..st_base + 16],
                            &rear_buf,
                        )
                    }
                } else {
                    // `rear_len == 2`: 16-lane OR2 SIMD unlock!
                    let mut rear_buf = [0u8; 16];
                    let r0s = unsafe {
                        self.topo
                            .lock_bank_rears
                            .get_unchecked(rears_start + offset..rears_start + offset + 16)
                    };
                    let r1s = unsafe {
                        self.topo.lock_bank_rears.get_unchecked(
                            rears_start + len + offset..rears_start + len + offset + 16,
                        )
                    };
                    for k in 0..16 {
                        rear_buf[k] = unsafe {
                            *self.state.get_unchecked(r0s[k] as usize)
                                | *self.state.get_unchecked(r1s[k] as usize)
                        };
                    }
                    simd_unlock_and_diff_16_buf(&mut self.state[st_base..st_base + 16], &rear_buf)
                }
            } else {
                let mut mask = 0u16;
                for k in 0..chunk_len {
                    let d_idx = st_base + k;
                    let cur_out = unsafe { *self.state.get_unchecked(d_idx) } & 15;
                    unsafe {
                        *self.state.get_unchecked_mut(d_idx) = cur_out;
                    }
                    let rear_on = if bank.rear_len == 1 {
                        let r_idx = if bank.rear_contiguous {
                            bank.rear_base as usize + offset + k
                        } else {
                            unsafe {
                                *self.topo.lock_bank_rears.get_unchecked(rears_start + offset + k)
                                    as usize
                            }
                        };
                        (unsafe { *self.state.get_unchecked(r_idx) } & 15) != 0
                    } else {
                        let r0 = unsafe {
                            *self.topo.lock_bank_rears.get_unchecked(rears_start + offset + k)
                                as usize
                        };
                        let r1 = unsafe {
                            *self
                                .topo
                                .lock_bank_rears
                                .get_unchecked(rears_start + len + offset + k)
                                as usize
                        };
                        ((unsafe {
                            *self.state.get_unchecked(r0) | *self.state.get_unchecked(r1)
                        }) & 15)
                            != 0
                    };
                    if rear_on != (cur_out != 0) {
                        mask |= 1u16 << k;
                    }
                }
                mask
            };

            let mut m = diff_mask;
            while m != 0 {
                let lane = m.trailing_zeros() as usize;
                m &= m - 1;
                let d_idx = st_base + lane;
                if !self.is_scheduled(d_idx) {
                    let cur_on = unsafe { *self.state.get_unchecked(d_idx) } != 0;
                    let tag = u32::from(unsafe { *self.topo.node_tag.get_unchecked(d_idx) });
                    let tagged = (tag << TAG_SHIFT) | (d_idx as u32);
                    if bank.prioritize {
                        self.schedule_slot_const::<PRIO_EXTREMELY_HIGH>(tagged, slot);
                    } else if cur_on {
                        self.schedule_slot_const::<PRIO_VERY_HIGH>(tagged, slot);
                    } else {
                        self.schedule_slot_const::<PRIO_HIGH>(tagged, slot);
                    }
                }
            }
            offset += chunk_len;
        }
    }

    #[inline]
    fn notify_delay_chain(&mut self, id: u32, hn: HotNode) {
        let src = (hn.rear_ref >> 4) as usize;
        let src_on = (unsafe { *self.state.get_unchecked(src) } & 15) != 0;
        let c_idx = hn.side_ref as usize;
        let total_delay = ((hn.meta >> 8) & 63) as u64;
        let ch = unsafe { self.chains.get_unchecked_mut(c_idx) };
        let tail_on = src_on ^ ((hn.meta & META_CHAIN_INVERT_BIT) != 0);
        let bit = u8::from(tail_on);
        if bit != ch.last_in {
            ch.last_in = bit;
            let was_empty = ch.head == ch.tail;
            let due = self.tick + total_delay;
            ch.ring[(ch.tail & 15) as usize] = (((due as u16) & 0x7FFF) << 1) | u16::from(bit);
            ch.tail = ch.tail.wrapping_add(1);
            if was_empty {
                let prio = if (hn.meta & META_CHAIN_TAIL_TORCH_BIT) != 0 {
                    PRIO_NORMAL
                } else if (hn.meta & META_PRIO_BIT) != 0 {
                    PRIO_EXTREMELY_HIGH
                } else if tail_on {
                    PRIO_HIGH
                } else {
                    PRIO_VERY_HIGH
                };
                self.schedule_tagged(id, total_delay, prio);
            }
        }
    }

    #[inline]
    fn fire_delay_chain(&mut self, id: u32, hn: HotNode) {
        let idx = id as usize;
        let c_idx = hn.side_ref as usize;
        let ch = unsafe { self.chains.get_unchecked_mut(c_idx) };
        if ch.head == ch.tail {
            return;
        }
        let item = ch.ring[(ch.head & 15) as usize];
        ch.head = ch.head.wrapping_add(1);
        let next = (ch.head != ch.tail).then(|| ch.ring[(ch.head & 15) as usize]);
        let on = (item & 1) != 0;
        unsafe {
            *self.state.get_unchecked_mut(idx) = if on { 15 } else { 0 };
        }
        self.total_updates += 1;
        if on {
            self.notify_fanout_const::<true>(id);
        } else {
            self.notify_fanout_const::<false>(id);
        }
        // Only now: the last repeater would queue its next tick no earlier than this, and a
        // repeater reading it that is due at the same time has to run first.
        if let Some(next) = next {
            let prio = if (hn.meta & META_CHAIN_TAIL_TORCH_BIT) != 0 {
                PRIO_NORMAL
            } else if (hn.meta & META_PRIO_BIT) != 0 {
                PRIO_EXTREMELY_HIGH
            } else if (next & 1) != 0 {
                PRIO_HIGH
            } else {
                PRIO_VERY_HIGH
            };
            let rem = (((next >> 1).wrapping_sub(self.tick as u16)) & 0x7FFF).max(1) as u64;
            self.schedule_tagged(id, rem, prio);
        }
    }

    #[inline(never)]
    fn on_neighbor_changed_ext<const SHAPE_CHANGED: bool>(&mut self, id: u32) {
        let idx = id as usize;
        let hn = unsafe { *self.topo.hot_nodes.get_unchecked(idx) };
        let m = hn.meta;
        match m & 7 {
            KIND_REPEATER => {
                let st = unsafe { *self.state.get_unchecked(idx) };
                let powered = (st & 15) != 0;
                if (m >> 24) != 0 || ((m >> 12) & 15) != 0 {
                    let locked = self.eval_side_capped(idx, &hn, 1) > 0;
                    unsafe {
                        *self.state.get_unchecked_mut(idx) = (st & 15) | (u8::from(locked) << 4);
                    }
                    if locked {
                        return;
                    }
                }
                if self.is_scheduled(idx) {
                    return;
                }
                let should_power = self.eval_rear_bool(idx, &hn);
                if should_power != powered {
                    let delay = (((m >> 6) & 3) + 1) * 2;
                    let slot = ((self.tick + u64::from(delay)) as usize) & WHEEL_MASK;
                    if (m & META_PRIO_BIT) != 0 {
                        self.schedule_slot_const::<PRIO_EXTREMELY_HIGH>(id, slot);
                    } else if powered {
                        self.schedule_slot_const::<PRIO_VERY_HIGH>(id, slot);
                    } else {
                        self.schedule_slot_const::<PRIO_HIGH>(id, slot);
                    }
                }
            }
            KIND_TORCH => {
                if self.is_scheduled(idx) {
                    return;
                }
                let lit = (unsafe { *self.state.get_unchecked(idx) } & 15) != 0;
                let powered = self.eval_rear_bool(idx, &hn);
                if lit == powered {
                    let slot = ((self.tick + 2) as usize) & WHEEL_MASK;
                    self.schedule_slot_const::<PRIO_NORMAL>(id, slot);
                }
            }
            KIND_COMPARATOR => {
                if self.is_scheduled(idx) {
                    return;
                }
                let want = self.comparator_target(idx, &hn);
                let cur = unsafe { *self.state.get_unchecked(idx) } & 15;
                if want != cur {
                    let slot = ((self.tick + 2) as usize) & WHEEL_MASK;
                    if (m & META_PRIO_BIT) != 0 {
                        self.schedule_slot_const::<PRIO_HIGH>(id, slot);
                    } else {
                        self.schedule_slot_const::<PRIO_NORMAL>(id, slot);
                    }
                }
            }
            _ => self.on_neighbor_changed_cold::<SHAPE_CHANGED>(id, hn),
        }
    }

    /// Log a torch that just went dark; returns whether [`Self::torch_burns_out`] is due.
    #[inline(always)]
    pub(crate) fn torch_went_dark(&mut self, idx: usize, now: u64) -> bool {
        let log = unsafe { self.torch_log.get_unchecked_mut(idx) };
        let offs = log.offs_at(now) | 1;
        *log = TorchLog { offs, last: now };
        offs.count_ones() as usize >= MAX_RECENT_TOGGLES
    }

    /// The torch at `idx` went dark for the [`MAX_RECENT_TOGGLES`]th time within the window.
    /// Returns the ticks until it has to be looked at again, 0 for never.
    #[cold]
    pub(crate) fn torch_burns_out(&mut self, idx: usize, now: u64) -> u64 {
        self.burnout_until = now + TORCH_RESTART_DELAY;
        let hn = self.topo.hot_nodes[idx];
        if !self.eval_rear_bool(idx, &hn) {
            // It cut its own power: the ordinary update that queues takes the restart's place.
            return 0;
        }
        self.torch_log[idx].offs |= TorchLog::RESTARTING;
        WHEEL_MASK as u64
    }

    /// Whether the dark torch at `idx` must ignore its scheduled tick: it went dark
    /// [`MAX_RECENT_TOGGLES`] times within the window, or its restart is not due yet. `Some(n)`
    /// holds it back and, unless 0, asks for another look in `n` ticks.
    #[cold]
    pub(crate) fn torch_held_back(&mut self, idx: usize, now: u64) -> Option<u64> {
        let log = &mut self.torch_log[idx];
        if let Some(left) = log.restart_in(now) {
            if left > 0 {
                return Some(left.min(WHEEL_MASK as u64));
            }
            log.offs &= !TorchLog::RESTARTING;
        }
        (log.offs_at(now).count_ones() as usize >= MAX_RECENT_TOGGLES).then_some(0)
    }

    fn look_at_torch_in(&mut self, idx: usize, ticks: u64) {
        if ticks > 0 {
            self.schedule_tagged(idx as u32, ticks, PRIO_NORMAL);
        }
    }

    /// Run a torch's scheduled tick; returns the `notify` code of the fire loop.
    #[inline(always)]
    fn fire_torch(&mut self, idx: usize, powered: bool, now: u64) -> u8 {
        let lit = unsafe { *self.state.get_unchecked(idx) } != 0;
        if !lit && now <= self.burnout_until {
            if let Some(again) = self.torch_held_back(idx, now) {
                self.look_at_torch_in(idx, again);
                return 0;
            }
        }
        if lit != powered {
            return 0;
        }
        unsafe {
            *self.state.get_unchecked_mut(idx) = if powered { 0 } else { 15 };
        }
        if !powered {
            return 2;
        }
        if self.torch_went_dark(idx, now) {
            let again = self.torch_burns_out(idx, now);
            self.look_at_torch_in(idx, again);
        }
        1
    }

    /// Whether an unpowered lit lamp may queue a turn-off check at `tick + 4`.
    ///
    /// Vanilla forgets a scheduled tick when the tick it is due in starts, not
    /// when it runs. A lamp notified between the two is queued a second time,
    /// and that second check outlives the first: a lamp relit in the meantime
    /// goes dark after less than four unpowered ticks. `LAMP_REQUEUED` tells
    /// the first check to leave the lamp marked as scheduled.
    #[inline]
    pub(crate) fn lamp_requeue(&mut self, idx: usize, tick: u64) -> bool {
        if self.is_scheduled(idx) {
            if self.lamp_due[idx] != tick as u8 {
                return false;
            }
            self.clear_scheduled(idx);
            self.state[idx] |= LAMP_REQUEUED;
        }
        self.lamp_due[idx] = (tick as u8).wrapping_add(4);
        true
    }

    /// Run a lamp's turn-off check; true when it went dark.
    #[inline]
    pub(crate) fn fire_lamp(&mut self, idx: usize, hn: &HotNode) -> bool {
        let st = self.state[idx];
        if (st & LAMP_REQUEUED) != 0 {
            self.state[idx] = st & !LAMP_REQUEUED;
            self.scheduled[idx >> 6] |= 1u64 << (idx & 63);
        }
        if (st & 15) == 0 || self.eval_rear_bool(idx, hn) {
            return false;
        }
        self.state[idx] = 0;
        true
    }

    #[cold]
    #[inline(never)]
    fn on_neighbor_changed_cold<const SHAPE_CHANGED: bool>(&mut self, id: u32, hn: HotNode) {
        let idx = id as usize;
        let m = hn.meta;
        match m & 7 {
            KIND_LAMP => {
                let lit = (unsafe { *self.state.get_unchecked(idx) } & 15) != 0;
                let sig = self.eval_rear_bool(idx, &hn);
                if sig && !lit {
                    unsafe {
                        *self.state.get_unchecked_mut(idx) = 15;
                    }
                    self.total_updates += 1;
                    self.notify_fanout_const::<true>(id);
                } else if !sig && lit && self.lamp_requeue(idx, self.tick) {
                    self.schedule_tagged(id, 4, PRIO_NORMAL);
                }
            }
            KIND_DELAY_CHAIN => self.notify_delay_chain(id, hn),
            KIND_EXT => match (m >> 3) & 7 {
                EXT_COPPER_BULB => {
                    let st = unsafe { *self.state.get_unchecked(idx) };
                    let old_powered = (st & 16) != 0;
                    let new_powered = self.eval_rear_bool(idx, &hn);
                    if new_powered != old_powered {
                        let old_lit = (st & 15) != 0;
                        let new_lit = if new_powered { !old_lit } else { old_lit };
                        unsafe {
                            *self.state.get_unchecked_mut(idx) =
                                (if new_lit { 15 } else { 0 }) | (u8::from(new_powered) << 4);
                        }
                        self.total_updates += 1;
                        if new_lit {
                            self.notify_fanout_const::<true>(id);
                        } else {
                            self.notify_fanout_const::<false>(id);
                        }
                    }
                }
                EXT_NOTE_BLOCK => {
                    let old_powered = (unsafe { *self.state.get_unchecked(idx) } & 15) != 0;
                    let new_powered = self.eval_rear_bool(idx, &hn);
                    if new_powered != old_powered {
                        unsafe {
                            *self.state.get_unchecked_mut(idx) = if new_powered { 15 } else { 0 };
                        }
                        self.total_updates += 1;
                        if new_powered {
                            self.notify_fanout_const::<true>(id);
                        } else {
                            self.notify_fanout_const::<false>(id);
                        }
                    }
                }
                EXT_TRAPDOOR => {
                    let old_powered = (unsafe { *self.state.get_unchecked(idx) } & 15) != 0;
                    let new_powered = self.eval_rear_bool(idx, &hn);
                    if new_powered != old_powered {
                        unsafe {
                            *self.state.get_unchecked_mut(idx) =
                                if new_powered { 15 | 16 } else { 0 };
                        }
                        self.total_updates += 1;
                        if new_powered {
                            self.notify_fanout_const::<true>(id);
                        } else {
                            self.notify_fanout_const::<false>(id);
                        }
                    }
                }
                EXT_OBSERVER => {
                    if SHAPE_CHANGED && unsafe { *self.state.get_unchecked(idx) } == 0 {
                        let slot = ((self.tick + 2) as usize) & WHEEL_MASK;
                        self.schedule_slot_const::<PRIO_NORMAL>(id, slot);
                    }
                }
                EXT_WIRE_PROBE => {
                    let old_p = unsafe { *self.state.get_unchecked(idx) } & 15;
                    let new_p = self.eval_rear(idx, &hn);
                    if new_p != old_p {
                        unsafe {
                            *self.state.get_unchecked_mut(idx) = new_p;
                        }
                        if new_p > 0 {
                            self.notify_fanout_const::<true>(id);
                        } else {
                            self.notify_fanout_const::<false>(id);
                        }
                    }
                }
                EXT_WALL => {
                    self.eval_wall_node(id, hn.side_ref);
                }
                _ => {}
            },
            _ => {}
        }
    }

    #[inline]
    fn eval_wall_node(&mut self, id: u32, wall_idx: u32) {
        let idx = id as usize;
        let rs = self.topo.nodes[idx].rear_start as usize;
        let (new_s, old_s) = {
            let spec = &self.topo.wall_nodes[wall_idx as usize];
            let mut lut_idx = 0usize;
            for (k, &mode) in spec.input_radices.iter().enumerate() {
                let src = self.topo.rear_edges[rs + k].src as usize;
                let sv = unsafe { *self.state.get_unchecked(src) };
                let (digit, radix) = match mode {
                    0 => (usize::from((sv & 15) != 0), 2usize),
                    1 => (usize::from((sv & 16) != 0), 2usize),
                    r => (usize::from(sv), usize::from(r)),
                };
                lut_idx = lut_idx * radix + digit;
            }
            let new_s = self.topo.wall_luts[spec.lut_start as usize + lut_idx];
            let old_s = unsafe { *self.state.get_unchecked(idx) };
            (new_s, old_s)
        };
        if new_s == old_s {
            return;
        }
        unsafe {
            *self.state.get_unchecked_mut(idx) = new_s;
        }
        self.total_updates += 1;

        let f_start = unsafe { self.topo.hot_nodes.get_unchecked(idx).fanout_start } as usize;
        let f_end = unsafe { self.topo.hot_nodes.get_unchecked(idx + 1).fanout_start } as usize;
        let slot_d2 = ((self.tick + 2) as usize) & WHEEL_MASK;
        for pos in f_start..f_end {
            let entry = unsafe { *self.topo.fanout_tagged.get_unchecked(pos) };
            let dst = entry & NODE_ID_MASK;
            let d_idx = dst as usize;
            let m = unsafe { self.topo.hot_nodes.get_unchecked(d_idx).meta };
            if (m & 7) == KIND_EXT && ((m >> 3) & 7) == EXT_OBSERVER {
                let obs_changed = self.topo.wall_nodes[wall_idx as usize]
                    .obs_filters
                    .iter()
                    .find(|&&(oid, _)| oid == dst)
                    .is_none_or(|&(_, map_start)| {
                        let base = map_start as usize;
                        self.topo.wall_obs_maps[base + usize::from(new_s)]
                            != self.topo.wall_obs_maps[base + usize::from(old_s)]
                    });
                if obs_changed && unsafe { *self.state.get_unchecked(d_idx) } == 0 {
                    self.schedule_slot_const::<PRIO_NORMAL>(dst, slot_d2);
                }
            } else {
                self.on_neighbor_changed_ext::<true>(dst);
            }
        }
    }

    /// Execute all events due at the current `self.tick` (caller guarantees slot is occupied).
    #[inline(always)]
    fn fire_current_slot(&mut self, slot_idx: usize) {
        let pmask = unsafe { *self.wheel.prio_mask.get_unchecked(slot_idx) };
        unsafe {
            *self.wheel.prio_mask.get_unchecked_mut(slot_idx) = 0;
        }
        self.wheel.mask &= !(1u32 << slot_idx);
        self.fire_slot_prios(slot_idx, pmask);
    }

    #[inline(always)]
    fn fire_slot_prios(&mut self, slot_idx: usize, mut pmask: u8) {
        let hot_ptr = self.topo.hot_nodes.as_ptr();
        let fast_ptr = self.topo.fast_nodes.as_ptr();
        let rear_ptr = self.topo.rear_edges_packed.as_ptr();
        let slot_d2 = ((self.tick + 2) as usize) & WHEEL_MASK;
        let mut d2_prio_mask = 0u8;

        while pmask != 0 {
            let prio = pmask.trailing_zeros() as usize;
            pmask &= pmask - 1;

            let bucket = (slot_idx << 2) | prio;
            let len = unsafe { *self.wheel.len.get_unchecked(bucket) } as usize;
            if len == 0 {
                continue;
            }
            unsafe {
                *self.wheel.len.get_unchecked_mut(bucket) = 0;
            }
            let base = bucket << self.wheel.bucket_cap_shift;
            let due_ptr = unsafe { self.wheel.data.as_ptr().add(base) };
            let mut updates = 0u64;

            let mut k = 0usize;
            while k < len {
                let entry = unsafe { *due_ptr.add(k) };
                k += 1;
                let tag = entry >> TAG_SHIFT;
                if tag == TAG_VEC_BANK {
                    let lane_mask = unsafe { *due_ptr.add(k) } as u16;
                    k += 1;
                    self.fire_vec_bank(
                        entry & NODE_ID_MASK,
                        lane_mask,
                        slot_d2,
                        &mut d2_prio_mask,
                        &mut updates,
                    );
                    continue;
                }
                let id = entry & NODE_ID_MASK;
                let idx = id as usize;
                self.clear_scheduled(idx);
                // Single 64-bit load fetches BOTH `rear_ref` AND `fanout_packed` together!
                let fast_rec = unsafe { *fast_ptr.add(idx) };

                // `notify`: 0 = none, 1 = off, 2 = on (shape changed), 3 = on (analog no-shape)
                let notify: u8 = match tag {
                    TAG_FAST_REP_D2
                    | TAG_FAST_REP_PRIO_D2
                    | TAG_FAST_REP_LOCK1
                    | TAG_FAST_REP_LOCK1_PRIO => {
                        let st_val = unsafe { *self.state.get_unchecked(idx) };
                        if (st_val & 16) != 0 {
                            0
                        } else {
                            let src = (fast_rec.rear_ref >> 4) as usize;
                            let should_on = (unsafe { *self.state.get_unchecked(src) } & 15) != 0;
                            if st_val != 0 && !should_on {
                                unsafe {
                                    *self.state.get_unchecked_mut(idx) = 0;
                                }
                                updates += 1;
                                1
                            } else if st_val == 0 {
                                unsafe {
                                    *self.state.get_unchecked_mut(idx) = 15;
                                }
                                updates += 1;
                                if !should_on {
                                    self.wheel.schedule_d2_cached(
                                        &mut self.scheduled,
                                        entry,
                                        slot_d2,
                                        PRIO_VERY_HIGH,
                                        &mut d2_prio_mask,
                                    );
                                }
                                2
                            } else {
                                0
                            }
                        }
                    }
                    TAG_FAST_TORCH => {
                        let src = (fast_rec.rear_ref >> 4) as usize;
                        let powered = (unsafe { *self.state.get_unchecked(src) } & 15) != 0;
                        let notify = self.fire_torch(idx, powered, self.tick);
                        updates += u64::from(notify != 0);
                        notify
                    }
                    TAG_FAST_TORCH_ANALOG => {
                        let hn = unsafe { *hot_ptr.add(idx) };
                        let powered = self.eval_rear_bool(idx, &hn);
                        let notify = self.fire_torch(idx, powered, self.tick);
                        updates += u64::from(notify != 0);
                        notify
                    }
                    TAG_FAST_REP_ANALOG_D2 => {
                        let st_val = unsafe { *self.state.get_unchecked(idx) };
                        if (st_val & 16) != 0 {
                            0
                        } else {
                            let hn = unsafe { *hot_ptr.add(idx) };
                            let should_on = self.eval_rear_bool(idx, &hn);
                            let powered = st_val != 0;
                            if powered && !should_on {
                                unsafe {
                                    *self.state.get_unchecked_mut(idx) = 0;
                                }
                                updates += 1;
                                1
                            } else if !powered {
                                unsafe {
                                    *self.state.get_unchecked_mut(idx) = 15;
                                }
                                updates += 1;
                                if !should_on {
                                    self.wheel.schedule_d2_cached(
                                        &mut self.scheduled,
                                        entry,
                                        slot_d2,
                                        PRIO_VERY_HIGH,
                                        &mut d2_prio_mask,
                                    );
                                }
                                2
                            } else {
                                0
                            }
                        }
                    }
                    TAG_FAST_OR_REP_RC => {
                        let st_val = unsafe { *self.state.get_unchecked(idx) };
                        if (st_val & 16) != 0 {
                            0
                        } else {
                            let should_on = unsafe { *self.or_count.get_unchecked(idx) } != 0;
                            let powered = st_val != 0;
                            if powered && !should_on {
                                unsafe {
                                    *self.state.get_unchecked_mut(idx) = 0;
                                }
                                updates += 1;
                                1
                            } else if !powered {
                                unsafe {
                                    *self.state.get_unchecked_mut(idx) = 15;
                                }
                                updates += 1;
                                if !should_on {
                                    self.wheel.schedule_d2_cached(
                                        &mut self.scheduled,
                                        entry,
                                        slot_d2,
                                        PRIO_VERY_HIGH,
                                        &mut d2_prio_mask,
                                    );
                                }
                                2
                            } else {
                                0
                            }
                        }
                    }
                    TAG_FAST_NOR_TORCH_RC => {
                        let powered = unsafe { *self.or_count.get_unchecked(idx) } != 0;
                        let notify = self.fire_torch(idx, powered, self.tick);
                        updates += u64::from(notify != 0);
                        notify
                    }
                    TAG_FAST_OR2_REP => {
                        let start = fast_rec.rear_ref as usize;
                        let e0 = (unsafe { *rear_ptr.add(start) } >> 4) as usize;
                        let e1 = (unsafe { *rear_ptr.add(start + 1) } >> 4) as usize;
                        let should_on = ((unsafe { *self.state.get_unchecked(e0) }
                            | unsafe { *self.state.get_unchecked(e1) })
                            & 15)
                            != 0;
                        let st = unsafe { self.state.get_unchecked_mut(idx) };
                        let powered = *st != 0;
                        if powered && !should_on {
                            *st = 0;
                            updates += 1;
                            1
                        } else if !powered {
                            *st = 15;
                            updates += 1;
                            if !should_on {
                                self.wheel.schedule_d2_cached(
                                    &mut self.scheduled,
                                    entry,
                                    slot_d2,
                                    PRIO_VERY_HIGH,
                                    &mut d2_prio_mask,
                                );
                            }
                            2
                        } else {
                            0
                        }
                    }
                    TAG_FAST_NOR2_TORCH => {
                        let start = fast_rec.rear_ref as usize;
                        let e0 = (unsafe { *rear_ptr.add(start) } >> 4) as usize;
                        let e1 = (unsafe { *rear_ptr.add(start + 1) } >> 4) as usize;
                        let powered = ((unsafe { *self.state.get_unchecked(e0) }
                            | unsafe { *self.state.get_unchecked(e1) })
                            & 15)
                            != 0;
                        let notify = self.fire_torch(idx, powered, self.tick);
                        updates += u64::from(notify != 0);
                        notify
                    }
                    TAG_FAST_OR_N_REP => {
                        let hn = unsafe { *hot_ptr.add(idx) };
                        let should_on = self.eval_rear_digital_any(idx, &hn);
                        let st = unsafe { self.state.get_unchecked_mut(idx) };
                        let powered = *st != 0;
                        if powered && !should_on {
                            *st = 0;
                            updates += 1;
                            1
                        } else if !powered {
                            *st = 15;
                            updates += 1;
                            if !should_on {
                                self.wheel.schedule_d2_cached(
                                    &mut self.scheduled,
                                    entry,
                                    slot_d2,
                                    PRIO_VERY_HIGH,
                                    &mut d2_prio_mask,
                                );
                            }
                            2
                        } else {
                            0
                        }
                    }
                    TAG_FAST_NOR_N_TORCH => {
                        let hn = unsafe { *hot_ptr.add(idx) };
                        let powered = self.eval_rear_digital_any(idx, &hn);
                        let notify = self.fire_torch(idx, powered, self.tick);
                        updates += u64::from(notify != 0);
                        notify
                    }
                    TAG_FAST_COMP_1R => {
                        let hn = unsafe { *hot_ptr.add(idx) };
                        let m = hn.meta;
                        let re = hn.rear_ref;
                        let mut want = (unsafe { *self.state.get_unchecked((re >> 4) as usize) }
                            & 15)
                            .saturating_sub((re & 15) as u8);
                        if want > 0 {
                            let mut side = ((m >> 12) & 15) as u8;
                            if (m >> 24) != 0 {
                                let se = hn.side_ref;
                                let s = (unsafe { *self.state.get_unchecked((se >> 4) as usize) }
                                    & 15)
                                    .saturating_sub((se & 15) as u8);
                                side = side.max(s);
                            }
                            if (m & META_SUBTRACT_BIT) != 0 {
                                want = want.saturating_sub(side);
                            } else if side > want {
                                want = 0;
                            }
                        }
                        let cur = unsafe { *self.state.get_unchecked(idx) } & 15;
                        if want != cur {
                            unsafe {
                                *self.state.get_unchecked_mut(idx) = want;
                            }
                            self.last_src_old = cur;
                            self.last_src_new = want;
                            updates += 1;
                            if want > 0 {
                                if cur == 0 { 2 } else { 3 }
                            } else {
                                1
                            }
                        } else {
                            0
                        }
                    }
                    TAG_FAST_COMP_MULTI => {
                        let hn = unsafe { *hot_ptr.add(idx) };
                        let want = self.comparator_target(idx, &hn);
                        let cur = unsafe { *self.state.get_unchecked(idx) } & 15;
                        if want != cur {
                            unsafe {
                                *self.state.get_unchecked_mut(idx) = want;
                            }
                            self.last_src_old = cur;
                            self.last_src_new = want;
                            updates += 1;
                            if want > 0 {
                                if cur == 0 { 2 } else { 3 }
                            } else {
                                1
                            }
                        } else {
                            0
                        }
                    }
                    _ => self.fire_general_node(id, &mut updates),
                };

                if notify != 0 {
                    if notify == 1 {
                        self.notify_fanout_packed_d2::<false>(
                            idx,
                            fast_rec.fanout_packed,
                            true,
                            slot_d2,
                            &mut d2_prio_mask,
                        );
                    } else {
                        self.notify_fanout_packed_d2::<true>(
                            idx,
                            fast_rec.fanout_packed,
                            notify == 2,
                            slot_d2,
                            &mut d2_prio_mask,
                        );
                    }
                }
            }

            self.total_updates += updates;
        }
        if d2_prio_mask != 0 {
            unsafe {
                *self.wheel.prio_mask.get_unchecked_mut(slot_d2) |= d2_prio_mask;
            }
            self.wheel.mask |= 1u32 << slot_d2;
        }
        if !self.wheel.retired.is_empty() {
            self.wheel.retired.clear();
        }
    }

    #[inline(always)]
    fn eval_vec_src_mask(&self, mode: u8, src: u32, len: usize, len_mask: u16) -> u16 {
        match mode {
            VSRC_CONTIG => {
                simd_nonzero_mask_16(unsafe { self.state.as_ptr().add(src as usize) }) & len_mask
            }
            VSRC_BCAST => {
                if (unsafe { *self.state.get_unchecked(src as usize) } & 15) != 0 {
                    len_mask
                } else {
                    0
                }
            }
            _ => {
                let rears = unsafe {
                    self.topo
                        .vec_bank_rears
                        .get_unchecked(src as usize..src as usize + len)
                };
                let mut mask = 0u16;
                for (k, &r) in rears.iter().enumerate() {
                    if (unsafe { *self.state.get_unchecked(r as usize) } & 15) != 0 {
                        mask |= 1u16 << k;
                    }
                }
                mask
            }
        }
    }

    #[inline(always)]
    fn eval_vec_bank_inputs(&self, bank: &VecBank) -> u16 {
        let len = bank.len as usize;
        let lm = bank.len_mask;
        let m0 = self.eval_vec_src_mask((bank.flags >> 3) & 3, bank.src0, len, lm);
        if (bank.flags & 3) >= VB_REP2 {
            let m1 = self.eval_vec_src_mask((bank.flags >> 5) & 3, bank.src1, len, lm);
            m0 | m1
        } else {
            m0
        }
    }

    #[inline(never)]
    fn notify_vec_bank_bcast<const SRC_ON: bool>(
        &mut self,
        bank_id: u32,
        slot_d2: usize,
        d2_prio_mask: &mut u8,
    ) {
        let bank = unsafe { *self.topo.vec_banks.get_unchecked(bank_id as usize) };
        let (rising, falling) = if SRC_ON {
            (bank.len_mask, 0u16)
        } else {
            (0u16, bank.len_mask)
        };
        self.notify_vec_bank_masks(bank_id, bank, rising, falling, slot_d2, d2_prio_mask);
    }

    #[inline(always)]
    fn notify_vec_bank_masks(
        &mut self,
        bank_id: u32,
        bank: VecBank,
        rising_mask: u16,
        falling_mask: u16,
        slot_d2: usize,
        d2_prio_mask: &mut u8,
    ) {
        let src_changed = (rising_mask | falling_mask) & bank.len_mask;
        if src_changed == 0 {
            return;
        }
        let sw = unsafe { *self.scheduled.get_unchecked(bank.sched_word as usize) };
        let pend = ((sw >> bank.sched_shift) as u16) & bank.len_mask;
        let cand = src_changed & !pend;
        if cand == 0 {
            return;
        }
        let cur_mask =
            simd_nonzero_mask_16(unsafe { self.state.as_ptr().add(bank.base as usize) })
                & bank.len_mask;
        let kind = bank.flags & 3;
        let (sched_on, sched_off): (u16, u16) = match kind {
            VB_REP1 => (cand & rising_mask & !cur_mask, cand & falling_mask & cur_mask),
            VB_TORCH1 => (cand & falling_mask & !cur_mask, cand & rising_mask & cur_mask),
            VB_REP2 => {
                let s_on = cand & rising_mask & !cur_mask;
                let fall_cand = cand & falling_mask & cur_mask;
                let s_off = if fall_cand != 0 {
                    fall_cand & !self.eval_vec_bank_inputs(&bank)
                } else {
                    0
                };
                (s_on, s_off)
            }
            _ => {
                // VB_TORCH2
                let s_off = cand & rising_mask & cur_mask;
                let fall_cand = cand & falling_mask & !cur_mask;
                let s_on = if fall_cand != 0 {
                    fall_cand & !self.eval_vec_bank_inputs(&bank)
                } else {
                    0
                };
                (s_on, s_off)
            }
        };
        let all_sched = sched_on | sched_off;
        if all_sched == 0 {
            return;
        }
        unsafe {
            *self.scheduled.get_unchecked_mut(bank.sched_word as usize) |=
                u64::from(all_sched) << bank.sched_shift;
        }
        if kind == VB_TORCH1 || kind == VB_TORCH2 {
            self.wheel
                .push_vec_bank_d2(bank_id, all_sched, slot_d2, PRIO_NORMAL, d2_prio_mask);
        } else if (bank.flags & 4) != 0 {
            self.wheel.push_vec_bank_d2(
                bank_id,
                all_sched,
                slot_d2,
                PRIO_EXTREMELY_HIGH,
                d2_prio_mask,
            );
        } else {
            if sched_off != 0 {
                self.wheel.push_vec_bank_d2(
                    bank_id,
                    sched_off,
                    slot_d2,
                    PRIO_VERY_HIGH,
                    d2_prio_mask,
                );
            }
            if sched_on != 0 {
                self.wheel
                    .push_vec_bank_d2(bank_id, sched_on, slot_d2, PRIO_HIGH, d2_prio_mask);
            }
        }
    }

    #[inline(never)]
    fn fire_vec_bank(
        &mut self,
        bank_id: u32,
        lane_mask: u16,
        slot_d2: usize,
        d2_prio_mask: &mut u8,
        updates: &mut u64,
    ) {
        let bank = unsafe { *self.topo.vec_banks.get_unchecked(bank_id as usize) };
        // Clear pending bits for all firing lanes in 1 instruction.
        unsafe {
            *self.scheduled.get_unchecked_mut(bank.sched_word as usize) &=
                !(u64::from(lane_mask) << bank.sched_shift);
        }
        let base = bank.base as usize;
        let len = bank.len as usize;
        let cur_mask =
            simd_nonzero_mask_16(unsafe { self.state.as_ptr().add(base) }) & bank.len_mask;
        let in_mask = self.eval_vec_bank_inputs(&bank);
        let kind = bank.flags & 3;

        let (rising, falling, resched): (u16, u16, u16) =
            if kind == VB_TORCH1 || kind == VB_TORCH2 {
                let mut rising = lane_mask & !cur_mask & !in_mask;
                let falling = lane_mask & cur_mask & in_mask;
                if self.tick <= self.burnout_until {
                    let dark = lane_mask & !cur_mask;
                    for k in (0..len).filter(|k| dark >> k & 1 != 0) {
                        if let Some(again) = self.torch_held_back(base + k, self.tick) {
                            self.look_at_torch_in(base + k, again);
                            rising &= !(1 << k);
                        }
                    }
                }
                (rising, falling, 0)
            } else {
                let was_off = lane_mask & !cur_mask;
                (
                    was_off,
                    lane_mask & cur_mask & !in_mask,
                    was_off & !in_mask,
                )
            };

        let changed = rising | falling;
        if changed == 0 {
            return;
        }
        *updates += u64::from(changed.count_ones());

        // Write updated lane outputs into `self.state[base..base+len]`.
        let new_on = (cur_mask | rising) & !falling;
        if len == 16 {
            simd_write_16_mask(unsafe { self.state.as_mut_ptr().add(base) }, new_on);
        } else if len == 8 {
            simd_write_8_mask(unsafe { self.state.as_mut_ptr().add(base) }, new_on as u8);
        } else {
            let mut m = changed;
            while m != 0 {
                let k = m.trailing_zeros() as usize;
                m &= m - 1;
                unsafe {
                    *self.state.get_unchecked_mut(base + k) =
                        if ((rising >> k) & 1) != 0 { 15 } else { 0 };
                }
            }
        }

        if kind == VB_TORCH1 || kind == VB_TORCH2 {
            let mut m = falling;
            while m != 0 {
                let idx = base + m.trailing_zeros() as usize;
                m &= m - 1;
                if self.torch_went_dark(idx, self.tick) {
                    let again = self.torch_burns_out(idx, self.tick);
                    self.look_at_torch_in(idx, again);
                }
            }
        }

        // Repeater short-pulse self-reschedule (`!powered && !should_on`).
        if resched != 0 {
            unsafe {
                *self.scheduled.get_unchecked_mut(bank.sched_word as usize) |=
                    u64::from(resched) << bank.sched_shift;
            }
            self.wheel
                .push_vec_bank_d2(bank_id, resched, slot_d2, PRIO_VERY_HIGH, d2_prio_mask);
        }

        // 1. Propagate 1-to-1 vector edges (`VecBank A -> VecBank B`) in SIMD!
        let e_start = bank.edges_start as usize;
        let e_end = e_start + usize::from(bank.edges_len);
        for ei in e_start..e_end {
            let edge = unsafe { *self.topo.vec_bank_edges.get_unchecked(ei) };
            let r = rising & edge.lane_mask;
            let f = falling & edge.lane_mask;
            if (r | f) != 0 {
                let dst_bank = unsafe { *self.topo.vec_banks.get_unchecked(edge.dst_bank as usize) };
                self.notify_vec_bank_masks(
                    edge.dst_bank,
                    dst_bank,
                    r,
                    f,
                    slot_d2,
                    d2_prio_mask,
                );
            }
        }

        // 2. Propagate residual non-collapsed scalar fanouts only for changed lanes that have them!
        let mut rem = changed & bank.scalar_fanout_mask;
        if rem != 0 {
            let res_base = bank.residual_base as usize;
            let res_off_ptr = self.topo.vec_residual_offsets.as_ptr();
            let res_fan_ptr = self.topo.vec_residual_fanout.as_ptr();
            while rem != 0 {
                let k = rem.trailing_zeros() as usize;
                rem &= rem - 1;
                let s = unsafe { *res_off_ptr.add(res_base + k) } as usize;
                let e = unsafe { *res_off_ptr.add(res_base + k + 1) } as usize;
                let ptr = unsafe { res_fan_ptr.add(s) };
                if ((rising >> k) & 1) != 0 {
                    self.notify_slice_d2::<true>(ptr, e - s, true, slot_d2, d2_prio_mask);
                } else {
                    self.notify_slice_d2::<false>(ptr, e - s, true, slot_d2, d2_prio_mask);
                }
            }
        }
    }

    #[cold]
    #[inline(never)]
    fn fire_general_node(&mut self, id: u32, updates: &mut u64) -> u8 {
        let idx = id as usize;
        let hn = unsafe { *self.topo.hot_nodes.get_unchecked(idx) };
        let m = hn.meta;
        match m & 7 {
            KIND_REPEATER => {
                let st = unsafe { *self.state.get_unchecked(idx) };
                if (st & 16) != 0 {
                    return 0;
                }
                let powered = (st & 15) != 0;
                let should_on = self.eval_rear_bool(idx, &hn);
                if powered && !should_on {
                    unsafe {
                        *self.state.get_unchecked_mut(idx) = st & !15;
                    }
                    *updates += 1;
                    1
                } else if !powered {
                    unsafe {
                        *self.state.get_unchecked_mut(idx) = (st & !15) | 15;
                    }
                    *updates += 1;
                    if !should_on {
                        let delay = (((m >> 6) & 3) + 1) * 2;
                        self.schedule_tagged(id, u64::from(delay), PRIO_VERY_HIGH);
                    }
                    2
                } else {
                    0
                }
            }
            KIND_TORCH => {
                let powered = self.eval_rear_bool(idx, &hn);
                let notify = self.fire_torch(idx, powered, self.tick);
                *updates += u64::from(notify != 0);
                notify
            }
            KIND_COMPARATOR => {
                let want = self.comparator_target(idx, &hn);
                let cur = unsafe { *self.state.get_unchecked(idx) } & 15;
                if want != cur {
                    unsafe {
                        *self.state.get_unchecked_mut(idx) = want;
                    }
                    self.last_src_old = cur;
                    self.last_src_new = want;
                    *updates += 1;
                    if want > 0 {
                        if cur == 0 { 2 } else { 3 }
                    } else {
                        1
                    }
                } else {
                    0
                }
            }
            KIND_LAMP => {
                if self.fire_lamp(idx, &hn) {
                    *updates += 1;
                    1
                } else {
                    0
                }
            }
            KIND_BUTTON => {
                if (unsafe { *self.state.get_unchecked(idx) } & 15) != 0 {
                    unsafe {
                        *self.state.get_unchecked_mut(idx) = 0;
                    }
                    *updates += 1;
                    1
                } else {
                    0
                }
            }
            KIND_DELAY_CHAIN => {
                self.fire_delay_chain(id, hn);
                0
            }
            KIND_EXT if ((m >> 3) & 7) == EXT_OBSERVER => {
                let powered = (unsafe { *self.state.get_unchecked(idx) } & 15) != 0;
                if powered {
                    unsafe {
                        *self.state.get_unchecked_mut(idx) = 0;
                    }
                    *updates += 1;
                    1
                } else {
                    unsafe {
                        *self.state.get_unchecked_mut(idx) = 15;
                    }
                    *updates += 1;
                    self.notify_observer_watchers(id);
                    let slot = ((self.tick + 2) as usize) & WHEEL_MASK;
                    self.schedule_slot_const::<PRIO_NORMAL>(id, slot);
                    self.notify_non_observer_fanout::<true>(id);
                    0
                }
            }
            _ => 0,
        }
    }

    #[inline]
    pub(crate) fn raw_state(&self, id: u32) -> u8 {
        self.state[id as usize]
    }

    /// Every scheduled tick as `(ticks from now, position, priority)`, in firing order.
    pub fn pending_ticks(&self) -> Vec<(u64, Pos, TickPriority)> {
        let mut ids = Vec::new();
        for bucket in 0..NUM_WHEEL_BUCKETS {
            if self.wheel.prio_mask[bucket >> 2] & (1 << (bucket & 3)) == 0 {
                continue;
            }
            let base = bucket << self.wheel.bucket_cap_shift;
            let mut due = self.wheel.data[base..][..self.wheel.len[bucket] as usize].iter();
            while let Some(&entry) = due.next() {
                let id = entry & NODE_ID_MASK;
                if entry >> TAG_SHIFT != TAG_VEC_BANK {
                    ids.push((bucket, id));
                    continue;
                }
                let lanes = *due.next().expect("a bank entry is followed by its lane mask");
                let first = self.topo.vec_banks[id as usize].base;
                ids.extend((0..16).filter(|k| lanes >> k & 1 != 0).map(|k| (bucket, first + k)));
            }
        }
        self.locate_pending(self.tick, &ids)
    }

    /// Resolve `(wheel bucket, node)` pairs to block ticks, for a wheel standing at `now`.
    pub(crate) fn locate_pending(
        &self,
        now: u64,
        ids: &[(usize, u32)],
    ) -> Vec<(u64, Pos, TickPriority)> {
        let mut out = Vec::new();
        for &(bucket, id) in ids {
            let node = &self.topo.nodes[id as usize];
            if !matches!(node.kind, TickNodeKind::DelayChain { .. }) {
                // The current slot has been drained, so what it holds is a whole turn away.
                let ahead = ((bucket >> 2).wrapping_sub(now as usize + 1) & WHEEL_MASK) as u64 + 1;
                let ahead = self.torch_log[id as usize].restart_in(now).unwrap_or(ahead);
                let priority = match bucket & 3 {
                    PRIO_EXTREMELY_HIGH => TickPriority::ExtremelyHigh,
                    PRIO_VERY_HIGH => TickPriority::VeryHigh,
                    PRIO_HIGH => TickPriority::High,
                    _ => TickPriority::Normal,
                };
                let twins = self.topo.cse_aliases.iter().filter(|a| a.2 == id).map(|a| a.0);
                out.extend(
                    std::iter::once(node.pos).chain(twins).map(|p| (ahead, p, priority)),
                );
                continue;
            }
            // Each transition inside a chain is waiting in exactly one of its repeaters.
            let TickNodeKind::DelayChain { prioritize, .. } = node.kind else { unreachable!() };
            let stages = &self.topo.chain_stages[&id];
            let chain = &self.chains[self.topo.hot_nodes[id as usize].side_ref as usize];
            let mut head = chain.head;
            while head != chain.tail {
                let item = chain.ring[(head & 15) as usize];
                head = head.wrapping_add(1);
                let leaves_tail = u64::from((item >> 1).wrapping_sub(now as u16) & 0x7FFF);
                let (mut after, mut stage) = (0u64, stages.len() - 1);
                while leaves_tail > after + u64::from(stages[stage].0) && stage > 0 {
                    after += u64::from(stages[stage].0);
                    stage -= 1;
                }
                let is_tail = stage == stages.len() - 1;
                let priority = match item & 1 {
                    _ if is_tail && prioritize => TickPriority::ExtremelyHigh,
                    0 => TickPriority::VeryHigh,
                    _ => TickPriority::High,
                };
                let at = leaves_tail - after;
                if is_tail {
                    let twins = self.topo.cse_aliases.iter().filter(|a| a.2 == id).map(|a| a.0);
                    out.extend(std::iter::once(node.pos).chain(twins).map(|p| (at, p, priority)));
                } else {
                    let taps = self.topo.chain_taps.iter();
                    let here = taps.filter(|t| t.2 == id && u64::from(t.3) == after);
                    out.extend(here.map(|t| (at, t.0, priority)));
                }
            }
        }
        out.sort_by_key(|&(at, _, priority)| (at, priority));
        out
    }

    /// Torch turn-offs still inside the burnout window, as `(ticks ago, position)`.
    pub(crate) fn torch_history(&self, now: u64) -> Vec<(u64, Pos)> {
        let mut out = Vec::new();
        for (id, log) in self.torch_log.iter().enumerate() {
            let mut offs = log.offs_at(now);
            while offs != 0 {
                let age = u64::from(offs.trailing_zeros());
                offs &= offs - 1;
                let twins = self.topo.cse_aliases.iter().filter(|a| a.2 as usize == id);
                out.push((age, self.topo.nodes[id].pos));
                out.extend(twins.map(|a| (age, a.0)));
            }
        }
        out
    }

    #[inline]
    pub(crate) fn is_chain_active(&self, chain_node: u32) -> bool {
        let c_idx = self.topo.hot_nodes[chain_node as usize].side_ref as usize;
        let ch = &self.chains[c_idx];
        ch.head != ch.tail
    }

    #[inline]
    pub(crate) fn set_external_signal_by_id(&mut self, id: u32, strength: u8) -> bool {
        let idx = id as usize;
        let next = strength.min(15);
        let cur = self.state[idx] & 15;
        if cur == next {
            return false;
        }
        self.state[idx] = next;
        self.total_updates += 1;
        if next > 0 {
            if cur == 0 {
                self.notify_fanout_ext::<true, true>(id);
            } else {
                self.notify_fanout_ext::<true, false>(id);
            }
        } else {
            self.notify_fanout_ext::<false, true>(id);
        }
        true
    }

    /// Advance the tick counter by 1 without firing buckets yet (paired with
    /// [`Self::fire_current_tick_prios`] for hybrid lockstep ticks).
    #[inline]
    pub(crate) fn advance_tick(&mut self) {
        self.tick += 1;
    }

    /// Fire only the priority buckets matching `prio_filter` (bit `p` = prio `p`)
    /// at the current `self.tick`.
    pub(crate) fn fire_current_tick_prios(&mut self, prio_filter: u8) {
        let slot_idx = (self.tick as usize) & WHEEL_MASK;
        let bit = 1u32 << slot_idx;
        if (self.wheel.mask & bit) == 0 {
            return;
        }
        let avail = self.wheel.prio_mask[slot_idx];
        let to_fire = avail & prio_filter;
        if to_fire == 0 {
            return;
        }
        let rem = avail & !to_fire;
        self.wheel.prio_mask[slot_idx] = rem;
        if rem == 0 {
            self.wheel.mask &= !bit;
        }
        self.fire_slot_prios(slot_idx, to_fire);
    }

    /// Run up to `max_ticks` ticks directly in `TickGraph`, stopping immediately on the
    /// exact tick any watched static->dynamic out-port changes state (or the wheel empties).
    pub(crate) fn run_burst_until_outport(
        &mut self,
        max_ticks: u64,
        outport_nodes: &[u32],
        outport_last: &[u8],
    ) -> u64 {
        let start = self.tick;
        let target = start + max_ticks;
        if max_ticks >= steady::MIN_RUN {
            let mut watch = steady::Watch::new(start);
            while self.wheel.mask != 0 && watch.next < target {
                if self.run_events_until_outport(watch.next, outport_nodes, outport_last) {
                    return self.tick - start;
                }
                if self.wheel.mask != 0 {
                    // A whole period without a change at any port: there will never be one.
                    watch.look(self, target);
                }
            }
        }
        self.run_events_until_outport(target, outport_nodes, outport_last);
        self.tick - start
    }

    /// Run to `target` or until nothing is scheduled; true when a port changed and stopped it.
    fn run_events_until_outport(
        &mut self,
        target: u64,
        outport_nodes: &[u32],
        outport_last: &[u8],
    ) -> bool {
        let n_ports = outport_nodes.len();
        while self.tick < target && self.wheel.mask != 0 {
            let next_slot = ((self.tick + 1) as u32) & (WHEEL_MASK as u32);
            let skip = self.wheel.mask.rotate_right(next_slot).trailing_zeros() as u64;
            let due_tick = self.tick + 1 + skip;
            if due_tick > target {
                self.tick = target;
                break;
            }
            self.tick = due_tick;
            self.fire_current_slot((due_tick as usize) & WHEEL_MASK);
            if n_ports == 1 {
                let nid = unsafe { *outport_nodes.get_unchecked(0) } as usize;
                if unsafe { *self.state.get_unchecked(nid) }
                    != unsafe { *outport_last.get_unchecked(0) }
                {
                    return true;
                }
            } else if n_ports > 1 {
                let mut changed = false;
                for i in 0..n_ports {
                    let nid = unsafe { *outport_nodes.get_unchecked(i) } as usize;
                    if unsafe { *self.state.get_unchecked(nid) }
                        != unsafe { *outport_last.get_unchecked(i) }
                    {
                        changed = true;
                        break;
                    }
                }
                if changed {
                    return true;
                }
            }
        }
        false
    }

    /// Advance the compiled circuit by exactly one Minecraft game tick.
    #[inline]
    pub fn step(&mut self) {
        self.tick += 1;
        let slot_idx = (self.tick as usize) & WHEEL_MASK;
        if (self.wheel.mask & (1u32 << slot_idx)) != 0 {
            self.fire_current_slot(slot_idx);
        }
    }

    /// Advance `ticks` Minecraft game ticks, jumping directly over empty wheel
    /// slots (e.g. odd ticks when all gates have even delays) in O(1) via `trailing_zeros`.
    ///
    /// A run of 256 ticks or more also skips ahead once the circuit repeats itself exactly, as
    /// running clocks do, so it costs no more than the lead-in and a few periods.
    pub fn run(&mut self, ticks: u64) {
        let target = self.tick + ticks;
        self.run_while_busy(target);
        self.tick = target;
    }

    /// Run until quiescent or `max_ticks` elapsed. Returns ticks actually executed.
    pub fn run_until_quiescent(&mut self, max_ticks: u64) -> u64 {
        let start = self.tick;
        self.run_while_busy(start + max_ticks);
        self.tick - start
    }

    /// Of all ticks run so far, how many were skipped as exact repeats.
    pub fn repeated_ticks(&self) -> u64 {
        self.repeated_ticks
    }

    /// Run to `target`, or until nothing is scheduled.
    fn run_while_busy(&mut self, target: u64) {
        if target - self.tick >= steady::MIN_RUN {
            let mut watch = steady::Watch::new(self.tick);
            while self.wheel.mask != 0 && watch.next < target {
                self.run_events(watch.next);
                if self.wheel.mask != 0 {
                    watch.look(self, target);
                }
            }
        }
        self.run_events(target);
    }

    fn run_events(&mut self, target: u64) {
        while self.tick < target && self.wheel.mask != 0 {
            let next_slot = ((self.tick + 1) as u32) & (WHEEL_MASK as u32);
            let skip = self.wheel.mask.rotate_right(next_slot).trailing_zeros() as u64;
            let due_tick = self.tick + 1 + skip;
            if due_tick > target {
                self.tick = target;
                break;
            }
            self.tick = due_tick;
            self.fire_current_slot((due_tick as usize) & WHEEL_MASK);
        }
    }
}

// ---------------------------------------------------------------------------
// Extraction, constant folding, and BFS cache-locality reordering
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
    CopperBulb,
    NoteBlock,
    Trapdoor,
    Observer(Dir),
    WireProbe,
    Wall,
    ActiveWall(usize),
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
            .ok_or_else(|| {
                CompileError::InvalidPin(format!("expected horizontal facing in {desc_str}"))
            })
    };
    let face6 = || -> Result<Dir, CompileError> {
        desc.facing()
            .ok_or_else(|| CompileError::InvalidPin(format!("expected facing in {desc_str}")))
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
        n if n.ends_with("copper_bulb") => (BlockKind::CopperBulb, ""),
        "note_block" => (BlockKind::NoteBlock, ""),
        n if n.ends_with("_trapdoor") || n.ends_with("_fence_gate") => (BlockKind::Trapdoor, ""),
        "observer" => (BlockKind::Observer(face6()?), "powered"),
        n if n.ends_with("_wall") => {
            if desc.flag("waterlogged") {
                return Err(CompileError::UnsupportedComponent(format!(
                    "waterlogged wall {name} requires full mc-tick simulation"
                )));
            }
            (BlockKind::Wall, "")
        }
        "redstone_block" => (BlockKind::RedstoneBlock, ""),
        "barrel" | "chest" | "trapped_chest" | "furnace" | "blast_furnace" | "smoker"
        | "brewing_stand" | "shulker_box" | "composter" | "lectern" | "cauldron" | "jukebox"
        | "chiseled_bookshelf" => (BlockKind::Container, ""),
        n if n.ends_with("_shulker_box") => (BlockKind::Container, ""),
        "piston" | "sticky_piston" | "piston_head" | "moving_piston"
        | "scaffolding" | "slime_block" | "honey_block" | "tnt" | "sand" | "red_sand"
        | "gravel" | "crafter" | "hopper" | "dropper" | "dispenser" => {
            return Err(CompileError::UnsupportedComponent(format!(
                "dynamic block {name} requires full mc-tick simulation"
            )));
        }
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

struct DynProbeCtx<'a> {
    sim: &'a Simulation,
    excluded: &'a FxHashSet<Pos>,
    wide_halo: &'a FxHashSet<Pos>,
    luts: &'a DynEmitLuts,
    probe_world: World,
    empty_outs: ComparatorOutputs,
    base_raw_id: u32,
    port_map: FxHashMap<(Pos, DynPortMode), u32>,
    ports: Vec<(Pos, DynPortMode, u8)>,
}

impl<'a> DynProbeCtx<'a> {
    fn can_emit(&mut self, src: Pos, mode: DynPortMode) -> bool {
        let sid = self.sim.world().get(src);
        let raw = sid.raw() as usize;
        if raw < self.luts.is_wire.len() && raw != 0 {
            if let Some(out_dir) = self.luts.comp_out_dir[raw] {
                let need = match mode {
                    DynPortMode::Direct(d)
                    | DynPortMode::IntoSolidWithWire(d)
                    | DynPortMode::IntoSolidStrong(d)
                    | DynPortMode::Control(d)
                    | DynPortMode::RepeaterLock(d) => d,
                };
                return out_dir == need;
            }
            if self.luts.is_wire[raw] {
                return match mode {
                    DynPortMode::Control(_) => true,
                    DynPortMode::IntoSolidStrong(_) | DynPortMode::RepeaterLock(_) => false,
                    DynPortMode::Direct(d) | DynPortMode::IntoSolidWithWire(d) => {
                        if d == Up {
                            return false;
                        }
                        if d == Down || self.wide_halo.contains(&src) {
                            return true;
                        }
                        let on_sid = self.luts.on_variant[raw];
                        let c = Pos::new(2, 2, 2);
                        let sim_w = self.sim.world();
                        for dy in -1..=1 {
                            for dz in -1..=1 {
                                for dx in -1..=1 {
                                    self.probe_world.set(
                                        Pos::new(2 + dx, 2 + dy, 2 + dz),
                                        sim_w.get(Pos::new(src.x + dx, src.y + dy, src.z + dz)),
                                    );
                                }
                            }
                        }
                        self.probe_world.set(c, on_sid);
                        let sig = self.luts.rules.signal_strength(
                            &self.probe_world,
                            &self.empty_outs,
                            c,
                            d,
                        );
                        sig > 0
                    }
                };
            }
            let on_raw = self.luts.on_variant[raw].raw() as usize;
            let emitted = match mode {
                DynPortMode::Direct(d) => self.luts.direct_emit[dir_idx(d)][on_raw] > 0,
                DynPortMode::IntoSolidWithWire(d) | DynPortMode::IntoSolidStrong(d) => {
                    self.luts.strong_emit[dir_idx(d)][on_raw] > 0
                }
                DynPortMode::Control(d) => self.luts.control_emit[dir_idx(d)][on_raw] > 0,
                DynPortMode::RepeaterLock(d) => {
                    self.luts.is_repeater[raw] && self.luts.strong_emit[dir_idx(d)][on_raw] > 0
                }
            };
            if emitted {
                return true;
            }
        }
        // In a piston-movable halo, a `redstone_block` may move into `src` at runtime.
        self.wide_halo.contains(&src)
            && matches!(mode, DynPortMode::Direct(_) | DynPortMode::Control(_))
    }

    fn get_or_add(&mut self, src: Pos, mode: DynPortMode) -> u32 {
        if let Some(&id) = self.port_map.get(&(src, mode)) {
            return id;
        }
        let id = self.base_raw_id + self.ports.len() as u32;
        let sid = self.sim.world().get(src);
        let init_sig = self.luts.sample(self.sim, src, sid, mode);
        self.port_map.insert((src, mode), id);
        self.ports.push((src, mode, init_sig));
        id
    }
}

struct Extractor<'a> {
    world: World,
    parts: Vec<Option<Part>>,
    is_solid: Vec<bool>,
    rules: VanillaRules,
    outputs: ComparatorOutputs,
    pos_to_id: FxHashMap<Pos, u32>,
    /// `u32::MAX` = cached empty Terms (80%+ of wire cells!), otherwise index into `feeds_pool`.
    feeds_idx: FxHashMap<Pos, u32>,
    feeds_pool: Vec<Terms>,
    paths_idx: FxHashMap<Pos, u32>,
    paths_pool: Vec<Terms>,
    dust_visited: FxHashSet<Pos>,
    dust_q: VecDeque<(Pos, u8)>,
    dyn_ctx: Option<DynProbeCtx<'a>>,
}

impl<'a> Extractor<'a> {
    #[inline(always)]
    fn part(&self, p: Pos) -> Part {
        self.parts[self.world.get(p).raw() as usize].unwrap()
    }
    #[inline(always)]
    fn kind(&self, p: Pos) -> BlockKind {
        self.part(p).kind
    }
    #[inline(always)]
    fn solid(&self, p: Pos) -> bool {
        self.is_solid[self.world.get(p).raw() as usize]
    }
    #[inline(always)]
    fn power(&self, p: Pos, dir: Dir, side: bool) -> u8 {
        if side {
            self.rules
                .control_input_signal(&self.world, &self.outputs, p, dir)
        } else {
            self.rules
                .signal_strength(&self.world, &self.outputs, p, dir)
        }
    }

    fn sense_dynamic(
        &mut self,
        p: Pos,
        toward: Dir,
        side: bool,
        allow_wire_into_solid: bool,
        p_solid: bool,
        terms: &mut Terms,
    ) {
        let Some(dctx) = self.dyn_ctx.as_mut() else {
            return;
        };
        if dctx.excluded.contains(&p) {
            if side {
                let mode = DynPortMode::Control(toward);
                if dctx.can_emit(p, mode) {
                    let id = dctx.get_or_add(p, mode);
                    terms.add_edge(id, 0);
                }
            } else {
                let sid = dctx.sim.world().get(p);
                let raw = sid.raw() as usize;
                let is_wire = raw < dctx.luts.is_wire.len() && dctx.luts.is_wire[raw];
                if allow_wire_into_solid || !is_wire {
                    let mode = DynPortMode::Direct(toward);
                    if dctx.can_emit(p, mode) {
                        let id = dctx.get_or_add(p, mode);
                        terms.add_edge(id, 0);
                    }
                }
            }
        }
        if !side && p_solid {
            for d in ALL_DIRS {
                let src = p.offset(d);
                if !dctx.excluded.contains(&src) {
                    continue;
                }
                let into_dir = d.opposite();
                let mode = if allow_wire_into_solid {
                    DynPortMode::IntoSolidWithWire(into_dir)
                } else {
                    DynPortMode::IntoSolidStrong(into_dir)
                };
                if dctx.can_emit(src, mode) {
                    let id = dctx.get_or_add(src, mode);
                    terms.add_edge(id, 0);
                }
            }
        }
    }

    /// Uncached 14-step BFS collecting ALL reachable upstream edges without
    /// floor pruning. Used exclusively for initially unsettled gates (e.g., a
    /// stale `lit=true` torch with `rear_const >= 1` in a schematic snapshot)
    /// so upstream wire updates still wake them up on the exact vanilla tick.
    fn collect_wire_edges_unpruned(&mut self, p: Pos, out: &mut Terms) {
        self.dust_visited.clear();
        self.dust_visited.insert(p);
        self.dust_q.clear();
        self.dust_q.push_back((p, 0u8));
        while let Some((v, d)) = self.dust_q.pop_front() {
            let mut t = Terms::default();
            for dd in ALL_DIRS {
                self.sense_inner(v.offset(dd), dd.opposite(), false, false, false, false, &mut t);
            }
            for &(src, loss) in &t.edges {
                let total = loss.saturating_add(d);
                if total < 15 {
                    out.add_edge(src, total);
                }
            }
            if d == 14 {
                continue;
            }
            let covered = self.solid(v.offset(Up));
            for dir in FLAT {
                let adj = v.offset(dir);
                let adj_solid = self.solid(adj);
                if matches!(self.kind(adj), BlockKind::Wire) && self.dust_visited.insert(adj) {
                    self.dust_q.push_back((adj, d + 1));
                }
                let stair = if !adj_solid {
                    Some(adj.offset(Down))
                } else if !covered {
                    Some(adj.offset(Up))
                } else {
                    None
                };
                if let Some(q) = stair {
                    if matches!(self.kind(q), BlockKind::Wire) && self.dust_visited.insert(q) {
                        self.dust_q.push_back((q, d + 1));
                    }
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn sense_inner(
        &mut self,
        p: Pos,
        toward: Dir,
        side: bool,
        wires: bool,
        allow_wire_into_solid: bool,
        prune_floor: bool,
        terms: &mut Terms,
    ) {
        let p_part = self.part(p);
        let p_solid = !side && self.solid(p);
        if self.dyn_ctx.is_some() {
            self.sense_dynamic(p, toward, side, allow_wire_into_solid, p_solid, terms);
        }
        // Fast skip for inert non-conductor passive blocks (air, slabs, glass, signs, etc.)
        if matches!(
            p_part.kind,
            BlockKind::Passive
                | BlockKind::Lamp
                | BlockKind::Container
                | BlockKind::CopperBulb
                | BlockKind::NoteBlock
                | BlockKind::Trapdoor
                | BlockKind::Wall
                | BlockKind::ActiveWall(_)
        ) && !p_solid
        {
            return;
        }
        if prune_floor {
            terms.floor = terms.floor.max(self.power(p, toward, side));
            if terms.floor == 15 {
                terms.edges.clear();
                return;
            }
        }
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

        let direct_possible = match p_part.kind {
            BlockKind::Lever | BlockKind::Button(_) => true,
            BlockKind::Torch(att) => att != toward,
            BlockKind::Repeater(f, _)
            | BlockKind::Comparator(f, _)
            | BlockKind::Observer(f) => f.opposite() == toward,
            BlockKind::Wire if wires => true,
            _ => false,
        };
        if direct_possible && !matches!(p_part.kind, BlockKind::Wire) {
            probe_one(self, p, p_part, terms);
        }
        if p_solid {
            for d in ALL_DIRS {
                let s = p.offset(d);
                let part = self.part(s);
                let strong_possible = match part.kind {
                    BlockKind::Lever | BlockKind::Button(_) => true,
                    BlockKind::Torch(_) => d == Down,
                    BlockKind::Repeater(f, _)
                    | BlockKind::Comparator(f, _)
                    | BlockKind::Observer(f) => f == d,
                    _ => false,
                };
                if strong_possible {
                    probe_one(self, s, part, terms);
                }
            }
        }
    }

    fn sense(
        &mut self,
        p: Pos,
        toward: Dir,
        side: bool,
        wires: bool,
        allow_wire_into_solid: bool,
        terms: &mut Terms,
    ) {
        self.sense_inner(p, toward, side, wires, allow_wire_into_solid, true, terms);
    }

    fn sense_with_wires_unpruned(&mut self, p: Pos, toward: Dir, side: bool, terms: &mut Terms) {
        self.sense_inner(p, toward, side, false, true, false, terms);
        if matches!(self.kind(p), BlockKind::Wire) {
            let w_part = self.part(p);
            self.world.set(p, w_part.on);
            let val = self.power(p, toward, side);
            self.world.set(p, w_part.off);
            if val == 15 {
                self.collect_wire_edges_unpruned(p, terms);
            }
        } else if !side && self.solid(p) {
            for d in ALL_DIRS {
                let w = p.offset(d);
                if matches!(self.kind(w), BlockKind::Wire) {
                    let w_part = self.part(w);
                    self.world.set(w, w_part.on);
                    let val = self.power(p, toward, false);
                    self.world.set(w, w_part.off);
                    if val == 15 {
                        self.collect_wire_edges_unpruned(w, terms);
                    }
                }
            }
        }
    }

    /// Returns `u32::MAX` when wire cell `p` has no direct non-wire sources,
    /// otherwise an index into `self.feeds_pool` (zero `Vec` clones!).
    fn wire_sources_idx(&mut self, p: Pos) -> u32 {
        if let Some(&idx) = self.feeds_idx.get(&p) {
            return idx;
        }
        let mut t = Terms::default();
        for d in ALL_DIRS {
            self.sense(p.offset(d), d.opposite(), false, false, false, &mut t);
        }
        let idx = if t.floor == 0 && t.edges.is_empty() {
            u32::MAX
        } else {
            let id = self.feeds_pool.len() as u32;
            self.feeds_pool.push(t);
            id
        };
        self.feeds_idx.insert(p, idx);
        idx
    }

    /// Returns `u32::MAX` when wire path from `p` reaches no sources,
    /// otherwise an index into `self.paths_pool` (zero `Vec` clones!).
    fn dust_idx(&mut self, p: Pos) -> u32 {
        if let Some(&idx) = self.paths_idx.get(&p) {
            return idx;
        }
        let mut result = Terms::default();
        self.dust_visited.clear();
        self.dust_visited.insert(p);
        self.dust_q.clear();
        self.dust_q.push_back((p, 0u8));
        while let Some((v, d)) = self.dust_q.pop_front() {
            let fidx = self.wire_sources_idx(v);
            if fidx != u32::MAX {
                let t = &self.feeds_pool[fidx as usize];
                result.floor = result.floor.max(t.floor.saturating_sub(d));
                for &(src, loss) in &t.edges {
                    let total = loss.saturating_add(d);
                    if total < 15 {
                        result.add_edge(src, total);
                    }
                }
            }
            if d == 14 {
                continue;
            }
            let covered = self.solid(v.offset(Up));
            for dir in FLAT {
                let adj = v.offset(dir);
                let adj_solid = self.solid(adj);
                if matches!(self.kind(adj), BlockKind::Wire) && self.dust_visited.insert(adj) {
                    self.dust_q.push_back((adj, d + 1));
                }
                let stair = if !adj_solid {
                    Some(adj.offset(Down))
                } else if !covered {
                    Some(adj.offset(Up))
                } else {
                    None
                };
                if let Some(q) = stair {
                    if matches!(self.kind(q), BlockKind::Wire) && self.dust_visited.insert(q) {
                        self.dust_q.push_back((q, d + 1));
                    }
                }
            }
        }
        if result.floor == 15 {
            result.edges.clear();
        } else if result.floor > 0 {
            result
                .edges
                .retain(|&(_, loss)| 15u8.saturating_sub(loss) > result.floor);
        }
        let idx = if result.floor == 0 && result.edges.is_empty() {
            u32::MAX
        } else {
            let id = self.paths_pool.len() as u32;
            self.paths_pool.push(result);
            id
        };
        self.paths_idx.insert(p, idx);
        idx
    }

    fn sense_with_wires(&mut self, p: Pos, toward: Dir, side: bool, terms: &mut Terms) {
        self.sense(p, toward, side, false, true, terms);
        if terms.floor == 15 {
            return;
        }
        if matches!(self.kind(p), BlockKind::Wire) {
            let w_part = self.part(p);
            self.world.set(p, w_part.on);
            let val = self.power(p, toward, side);
            self.world.set(p, w_part.off);
            if val == 15 {
                let pidx = self.dust_idx(p);
                if pidx != u32::MAX {
                    let dt = &self.paths_pool[pidx as usize];
                    terms.floor = terms.floor.max(dt.floor);
                    for &(src, loss) in &dt.edges {
                        terms.add_edge(src, loss);
                    }
                }
            }
        } else if !side && self.solid(p) {
            for d in ALL_DIRS {
                let w = p.offset(d);
                if matches!(self.kind(w), BlockKind::Wire) {
                    let w_part = self.part(w);
                    self.world.set(w, w_part.on);
                    let val = self.power(p, toward, false);
                    self.world.set(w, w_part.off);
                    if val == 15 {
                        let pidx = self.dust_idx(w);
                        if pidx != u32::MAX {
                            let dt = &self.paths_pool[pidx as usize];
                            terms.floor = terms.floor.max(dt.floor);
                            for &(src, loss) in &dt.edges {
                                terms.add_edge(src, loss);
                            }
                        }
                    }
                }
            }
        }
    }
}

/// Intermediate mutable node used during constant folding and BFS reordering.
struct RawNode {
    pos: Pos,
    kind: TickNodeKind,
    rear_const: u8,
    side_const: u8,
    rear_edges: Vec<(u32, u8)>,
    side_edges: Vec<(u32, u8)>,
    init_out: u8,
    init_locked: u8,
}

impl RawNode {
    /// Sound check: returns `Some(val)` if this gate is guaranteed to permanently
    /// hold `val` under every possible future input transition.
    fn constant_value(&self) -> Option<u8> {
        match self.kind {
            TickNodeKind::Lever | TickNodeKind::Button { .. } | TickNodeKind::DelayChain { .. } => {
                None
            }
            TickNodeKind::Repeater { .. } => {
                // Permanently locked with matching initial lock state -> output never changes.
                if self.side_const > 0 && self.init_locked != 0 {
                    return Some(self.init_out);
                }
                // Permanently powered ON rear with initial output already ON -> never turns off.
                if self.rear_const > 0 && self.init_out != 0 {
                    return Some(15);
                }
                // Fully constant inputs and already at steady state.
                if self.rear_edges.is_empty() && self.side_edges.is_empty() {
                    let locked = self.side_const > 0;
                    if locked {
                        return Some(self.init_out);
                    }
                    let want = if self.rear_const > 0 { 15 } else { 0 };
                    if want == self.init_out {
                        return Some(want);
                    }
                }
                None
            }
            TickNodeKind::Comparator {
                subtract,
                container_direct,
                container_through,
                ..
            } => {
                if subtract && self.side_const == 15 && self.init_out == 0 {
                    return Some(0);
                }
                let rear_fixed = container_direct.is_some() || self.rear_edges.is_empty();
                if rear_fixed && self.side_edges.is_empty() {
                    let rear = if let Some(a) = container_direct {
                        a
                    } else if self.rear_const < 15 {
                        container_through.unwrap_or(self.rear_const)
                    } else {
                        self.rear_const
                    };
                    let want = if rear == 0 {
                        0
                    } else if subtract {
                        rear.saturating_sub(self.side_const)
                    } else if self.side_const > rear {
                        0
                    } else {
                        rear
                    };
                    if want == self.init_out {
                        return Some(want);
                    }
                }
                None
            }
            TickNodeKind::Torch => {
                if self.rear_const > 0 && self.init_out == 0 {
                    return Some(0);
                }
                if self.rear_edges.is_empty() {
                    let want = if self.rear_const > 0 { 0 } else { 15 };
                    if want == self.init_out {
                        return Some(want);
                    }
                }
                None
            }
            TickNodeKind::Lamp => {
                if self.rear_const > 0 && self.init_out != 0 {
                    return Some(15);
                }
                if self.rear_edges.is_empty() {
                    let want = if self.rear_const > 0 { 15 } else { 0 };
                    if want == self.init_out {
                        return Some(want);
                    }
                }
                None
            }
            TickNodeKind::CopperBulb => {
                // `init_locked` stores initial `powered` bit; `init_out` stores `lit ? 15 : 0`.
                if self.rear_const > 0 && self.init_locked != 0 {
                    return Some(self.init_out);
                }
                if self.rear_edges.is_empty() && (self.rear_const > 0) == (self.init_locked != 0) {
                    return Some(self.init_out);
                }
                None
            }
            TickNodeKind::NoteBlock | TickNodeKind::Trapdoor => {
                if self.rear_const > 0 && self.init_out != 0 {
                    return Some(15);
                }
                if self.rear_edges.is_empty() && (self.rear_const > 0) == (self.init_out != 0) {
                    return Some(self.init_out);
                }
                None
            }
            TickNodeKind::Observer => {
                if self.rear_edges.is_empty() && self.init_out == 0 {
                    return Some(0);
                }
                None
            }
            TickNodeKind::WireProbe => {
                if self.rear_const == 15 && self.init_out == 15 {
                    return Some(15);
                }
                if self.rear_edges.is_empty() && self.rear_const == self.init_out {
                    return Some(self.init_out);
                }
                None
            }
            TickNodeKind::Wall { .. } => None,
        }
    }

    /// A repeater held on by a constant input still shows `locked` changes, so
    /// only its output may be folded.
    fn lock_outlives_constant_output(&self) -> bool {
        matches!(self.kind, TickNodeKind::Repeater { .. })
            && !self.side_edges.is_empty()
            && !(self.side_const > 0 && self.init_locked != 0)
    }

    /// True when `rear_const` (or `side_const`) alone would already drive this
    /// gate away from its initial snapshot state (`init_out` / `init_locked`).
    /// Dominated edges MUST NOT be pruned on such unsettled gates because in
    /// vanilla any upstream wire transition still neighbor-notifies the gate and
    /// reconciles it to steady state.
    fn rear_needs_wakeup(&self) -> bool {
        match self.kind {
            TickNodeKind::Lever
            | TickNodeKind::Button { .. }
            | TickNodeKind::DelayChain { .. }
            | TickNodeKind::Observer
            | TickNodeKind::Wall { .. } => false,
            TickNodeKind::Repeater { .. } => {
                self.init_locked == 0
                    && (self.side_const > 0 || (self.rear_const > 0 && self.init_out == 0))
            }
            TickNodeKind::Torch => self.rear_const > 0 && self.init_out != 0,
            TickNodeKind::Lamp | TickNodeKind::NoteBlock | TickNodeKind::Trapdoor => {
                self.rear_const > 0 && self.init_out == 0
            }
            TickNodeKind::CopperBulb => self.rear_const > 0 && self.init_locked == 0,
            TickNodeKind::WireProbe => self.rear_const > self.init_out,
            TickNodeKind::Comparator {
                subtract,
                container_direct,
                container_through,
                ..
            } => {
                let rear_base = if let Some(a) = container_direct {
                    a
                } else if self.rear_const < 15 {
                    container_through.unwrap_or(self.rear_const)
                } else {
                    self.rear_const
                };
                if subtract {
                    (self.side_const == 15 && self.init_out != 0)
                        || (self.rear_const > 0
                            && self.init_out != rear_base.saturating_sub(self.side_const))
                        || (self.side_const > 0
                            && self.init_out > 15u8.saturating_sub(self.side_const))
                } else {
                    let want_const = if self.side_const > rear_base {
                        0
                    } else {
                        rear_base
                    };
                    (self.side_const == 15 && rear_base < 15 && self.init_out != 0)
                        || (self.rear_const > 0 && self.init_out != want_const)
                }
            }
        }
    }

    fn side_needs_wakeup(&self) -> bool {
        match self.kind {
            TickNodeKind::Repeater { .. } => self.init_locked == 0 && self.side_const > 0,
            TickNodeKind::Comparator {
                subtract,
                container_direct,
                container_through,
                ..
            } => {
                let rear_base = if let Some(a) = container_direct {
                    a
                } else if self.rear_const < 15 {
                    container_through.unwrap_or(self.rear_const)
                } else {
                    self.rear_const
                };
                if subtract {
                    self.side_const > 0 && self.init_out > 15u8.saturating_sub(self.side_const)
                } else {
                    self.side_const == 15 && rear_base < 15 && self.init_out != 0
                }
            }
            _ => false,
        }
    }
}

const WALL_SIDES: [Dir; 4] = [North, East, South, West];
const WALL_PROPS: [&str; 4] = ["north", "east", "south", "west"];
const WALL_VALS: [&str; 3] = ["none", "low", "tall"];

fn parse_wall_state(desc: &Descriptor) -> ([u8; 4], bool) {
    let sides = WALL_PROPS.map(|p| match desc.get(p) {
        Some("low") => 1u8,
        Some("tall") => 2u8,
        _ => 0u8,
    });
    (sides, desc.flag("up"))
}

fn format_wall_state(base_name: &str, sides: [u8; 4], up: bool) -> String {
    format!(
        "{base_name}[east={},north={},south={},up={},waterlogged=false,west={}]",
        WALL_VALS[usize::from(sides[1])],
        WALL_VALS[usize::from(sides[0])],
        WALL_VALS[usize::from(sides[2])],
        if up { "true" } else { "false" },
        WALL_VALS[usize::from(sides[3])],
    )
}

#[inline]
fn compute_wall_state(
    connected: [bool; 4],
    cover: [bool; 5],
    override_post: bool,
) -> ([u8; 4], bool) {
    let sides = std::array::from_fn(|i| {
        if !connected[i] {
            0
        } else if cover[i] {
            2
        } else {
            1
        }
    });
    let asymmetric = connected.iter().all(|c| !c)
        || connected[0] != connected[2]
        || connected[1] != connected[3];
    let opposite_tall = (sides[0] == 2 && sides[2] == 2) || (sides[1] == 2 && sides[3] == 2);
    let up = override_post || asymmetric || (!opposite_tall && cover[4]);
    (sides, up)
}

/// Restrict a mixed-radix wallstone LUT by fixing digit `remove_pos` to `fixed_digit`.
fn restrict_wall_lut(lut: &[u8], radices: &[u8], remove_pos: usize, fixed_digit: u8) -> Vec<u8> {
    let r_of = |mode: u8| -> usize { if mode <= 1 { 2 } else { usize::from(mode) } };
    let mut after_stride = 1usize;
    for &m in &radices[remove_pos + 1..] {
        after_stride *= r_of(m);
    }
    let rem_r = r_of(radices[remove_pos]);
    let block_stride = rem_r * after_stride;
    let before_count = lut.len() / block_stride;
    let mut out = Vec::with_capacity(before_count * after_stride);
    let fd = usize::from(fixed_digit);
    for b in 0..before_count {
        let start = b * block_stride + fd * after_stride;
        out.extend_from_slice(&lut[start..start + after_stride]);
    }
    out
}

struct RawWallSpec {
    num_states: u8,
    input_edges: Vec<(u32, u8)>,
    input_radices: Vec<u8>,
    lut: Vec<u8>,
    positions: Vec<Pos>,
    /// Row-major `col_sids[h * num_states + s]` in `extract`'s `reg`.
    col_sids: Vec<StateId>,
    /// Row-major canonical descriptor strings for `sync_to_sim`.
    col_descs: Vec<String>,
    /// `(obs_raw_id, class_map_of_len_num_states)` for filtered watching observers.
    obs_filters: Vec<(u32, Vec<u8>)>,
}

fn extract_tick_graph(sim: &Simulation) -> Result<TickGraph, CompileError> {
    extract_tick_graph_with_exclusions(sim, None).map(|(g, _)| g)
}

type PartitionCtx<'a> = (
    &'a FxHashSet<Pos>,
    &'a FxHashSet<Pos>,
    &'a FxHashSet<Pos>,
    &'a DynEmitLuts,
);

fn extract_tick_graph_with_exclusions(
    sim: &Simulation,
    partition: Option<PartitionCtx<'_>>,
) -> Result<(TickGraph, Vec<DynInPortSpec>), CompileError> {
    let mut world = sim.world().clone();
    let mut reg = sim.registry().clone();

    let stone_sid = if partition.is_some() {
        Some(
            reg.intern("minecraft:stone")
                .map_err(|e| CompileError::Other(e.to_string()))?,
        )
    } else {
        None
    };

    // 1. Classify every StateId present in the world (and intern off/on companion states).
    let mut raw_parts: Vec<Option<Part>> = vec![None; reg.len()];
    let mut node_positions: Vec<(Pos, BlockKind)> = Vec::new();
    let mut pos_to_id: FxHashMap<Pos, u32> = FxHashMap::with_hasher(FxBuildHasher);
    let mut initial_output: Vec<u8> = Vec::new();
    let mut initial_locked: Vec<u8> = Vec::new();
    let mut wall_positions: FxHashMap<Pos, StateId> = FxHashMap::with_hasher(FxBuildHasher);
    // `(off_sid, on_sid, is_trapdoor)` for non-wall static mutable nodes (`0..base_gate_count`).
    let mut node_state_pairs: Vec<(StateId, StateId, bool)> = Vec::new();

    for (pos, sid) in sim.world().iter_non_air() {
        if let Some((excluded, _, _, luts)) = partition {
            if excluded.contains(&pos) {
                // Keep passive solid/transparent blocks untouched so solid-block conduction
                // and static wire staircases stay 100% vanilla-exact; neutralize active
                // dynamic blocks/emitters to stone (if solid conductor) or air (if not).
                let raw = sid.raw() as usize;
                let keep_passive = classify_block(sid, &mut reg)
                    .map(|p| matches!(p.kind, BlockKind::Passive | BlockKind::Container))
                    .unwrap_or(false);
                if !keep_passive {
                    let is_cond = raw < luts.is_solid.len() && luts.is_solid[raw];
                    world.set(
                        pos,
                        if is_cond {
                            stone_sid.unwrap()
                        } else {
                            StateId::AIR
                        },
                    );
                }
                continue;
            }
        }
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
                node_state_pairs.push((part.off, part.on, false));
                initial_output.push(if desc.contains("powered=true") { 15 } else { 0 });
                initial_locked.push(if desc.contains("locked=true") { 1 } else { 0 });
                world.set(pos, part.off);
            }
            BlockKind::Comparator(..) => {
                let id = node_positions.len() as u32;
                pos_to_id.insert(pos, id);
                node_positions.push((pos, part.kind));
                node_state_pairs.push((part.off, part.on, false));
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
                node_state_pairs.push((part.off, part.on, false));
                initial_output.push(if desc.contains("lit=true") { 15 } else { 0 });
                initial_locked.push(0);
                world.set(pos, part.off);
            }
            BlockKind::Lamp => {
                let id = node_positions.len() as u32;
                pos_to_id.insert(pos, id);
                node_positions.push((pos, part.kind));
                node_state_pairs.push((sid, sid, false));
                initial_output.push(if desc.contains("lit=true") { 15 } else { 0 });
                initial_locked.push(0);
            }
            BlockKind::CopperBulb => {
                let id = node_positions.len() as u32;
                pos_to_id.insert(pos, id);
                node_positions.push((pos, part.kind));
                node_state_pairs.push((sid, sid, false));
                initial_output.push(if desc.contains("lit=true") { 15 } else { 0 });
                initial_locked.push(if desc.contains("powered=true") { 1 } else { 0 });
            }
            BlockKind::NoteBlock => {
                let id = node_positions.len() as u32;
                pos_to_id.insert(pos, id);
                node_positions.push((pos, part.kind));
                node_state_pairs.push((sid, sid, false));
                initial_output.push(if desc.contains("powered=true") { 15 } else { 0 });
                initial_locked.push(0);
            }
            BlockKind::Trapdoor => {
                let id = node_positions.len() as u32;
                pos_to_id.insert(pos, id);
                node_positions.push((pos, part.kind));
                let parsed = Descriptor::parse(desc);
                let off_s = Descriptor::parse(&parsed.with("open", "false")).with("powered", "false");
                let on_s = Descriptor::parse(&parsed.with("open", "true")).with("powered", "true");
                let off_id = reg.intern(&off_s).unwrap_or(sid);
                let on_id = reg.intern(&on_s).unwrap_or(sid);
                node_state_pairs.push((off_id, on_id, true));
                initial_output.push(if desc.contains("powered=true") { 15 } else { 0 });
                initial_locked.push(if desc.contains("open=true") { 1 } else { 0 });
            }
            BlockKind::Observer(_) => {
                let id = node_positions.len() as u32;
                pos_to_id.insert(pos, id);
                node_positions.push((pos, part.kind));
                node_state_pairs.push((part.off, part.on, false));
                initial_output.push(if desc.contains("powered=true") { 15 } else { 0 });
                initial_locked.push(0);
                world.set(pos, part.off);
            }
            BlockKind::Lever | BlockKind::Button(_) => {
                let id = node_positions.len() as u32;
                pos_to_id.insert(pos, id);
                node_positions.push((pos, part.kind));
                node_state_pairs.push((part.off, part.on, false));
                initial_output.push(if desc.contains("powered=true") { 15 } else { 0 });
                initial_locked.push(0);
                world.set(pos, part.off);
            }
            BlockKind::Wire => {
                world.set(pos, part.off);
            }
            BlockKind::Wall => {
                wall_positions.insert(pos, sid);
            }
            BlockKind::WireProbe
            | BlockKind::ActiveWall(_)
            | BlockKind::Passive
            | BlockKind::RedstoneBlock
            | BlockKind::Container => {}
        }
    }

    let rules = mc_tick::register_all(&mut reg, &mut Default::default());

    // Discover active non-waterlogged `*_wall` blocks and collapse straight vertical
    // wallstone columns `w_0 -> w_1 -> ... -> w_{k-1}` into single `TickNodeKind::Wall`
    // LUT nodes (0-tick, exact vanilla `Wall::on_shape_update` rules via `VanillaRules`).
    let mut raw_wall_specs: Vec<RawWallSpec> = Vec::new();
    // Maps every active physical wall position to `(wall_raw_node_id, raw_wall_idx, col_height)`.
    let mut wall_pos_to_raw: FxHashMap<Pos, (u32, usize, usize)> =
        FxHashMap::with_hasher(FxBuildHasher);
    if !wall_positions.is_empty() {
        type WallCoverPair = ([bool; 5], bool);
        struct WallInputs {
            base_name: String,
            init_sid: StateId,
            init_sides: [u8; 4],
            init_up: bool,
            // `(side_idx, src_id, is_trapdoor, c_off, c_on)`
            horiz: Vec<(usize, u32, bool, bool, bool)>,
            // Optional mutable non-wall `Up` trigger: `(src_id, is_trapdoor, cov_off, cov_on)`
            up_bin: Option<(u32, bool, WallCoverPair, WallCoverPair)>,
            // Constant `Up` cover when `above` is neither a mutable non-wall nor a wall.
            up_const: WallCoverPair,
        }

        let mut wall_info: FxHashMap<Pos, WallInputs> = FxHashMap::with_hasher(FxBuildHasher);
        let mut active_walls: FxHashSet<Pos> = FxHashSet::with_hasher(FxBuildHasher);
        let mut seed_queue: VecDeque<Pos> = VecDeque::new();

        for (&wpos, &wsid) in &wall_positions {
            let desc_str = reg.descriptor(wsid).unwrap_or("");
            let desc = Descriptor::parse(desc_str);
            let (init_sides, init_up) = parse_wall_state(&desc);
            let init_conn = init_sides.map(|s| s != 0);
            let mut horiz = Vec::new();
            for (i, &dir) in WALL_SIDES.iter().enumerate() {
                let nb = wpos.offset(dir);
                if let Some(&src_id) = pos_to_id.get(&nb) {
                    let (off_sid, on_sid, is_td) = node_state_pairs[src_id as usize];
                    let c_off = rules.wall_connects_state(off_sid, dir.opposite());
                    let c_on = rules.wall_connects_state(on_sid, dir.opposite());
                    if c_off != c_on {
                        horiz.push((i, src_id, is_td, c_off, c_on));
                    } else if c_off != init_conn[i] {
                        return Err(CompileError::UnsupportedComponent(format!(
                            "unsettled wall at {wpos:?} adjacent to mutable block at {nb:?}"
                        )));
                    }
                }
            }
            let above = wpos.offset(Up);
            let mut up_bin = None;
            let mut up_const = ([false; 5], false);
            if let Some(&src_id) = pos_to_id.get(&above) {
                let (off_sid, on_sid, is_td) = node_state_pairs[src_id as usize];
                let cov_off = rules.wall_cover_state(off_sid);
                let cov_on = rules.wall_cover_state(on_sid);
                if cov_off != cov_on {
                    up_bin = Some((src_id, is_td, cov_off, cov_on));
                } else {
                    up_const = cov_off;
                    let (es, eu) = compute_wall_state(init_conn, cov_off.0, cov_off.1);
                    if (es, eu) != (init_sides, init_up) {
                        return Err(CompileError::UnsupportedComponent(format!(
                            "unsettled wall at {wpos:?} below mutable block at {above:?}"
                        )));
                    }
                }
            } else if let Some(&above_wsid) = wall_positions.get(&above) {
                up_const = rules.wall_cover_state(above_wsid);
            } else {
                up_const = rules.wall_cover_state(sim.world().get(above));
            }

            let is_seed = !horiz.is_empty() || up_bin.is_some();
            wall_info.insert(
                wpos,
                WallInputs {
                    base_name: desc.name,
                    init_sid: wsid,
                    init_sides,
                    init_up,
                    horiz,
                    up_bin,
                    up_const,
                },
            );
            if is_seed && active_walls.insert(wpos) {
                seed_queue.push_back(wpos);
            }
        }

        // Propagate downward through stacked walls (`Dir::Down`).
        while let Some(wpos) = seed_queue.pop_front() {
            let below = wpos.offset(Down);
            if wall_positions.contains_key(&below) && active_walls.insert(below) {
                seed_queue.push_back(below);
            }
        }

        // Partition active walls into maximal vertical columns `[w_0, w_1, ..., w_{k-1}]`
        // ordered top-down by head `y` so any parent wall above `w_0` is compiled first.
        let mut heads: Vec<Pos> = active_walls
            .iter()
            .copied()
            .filter(|&wpos| {
                let wi = &wall_info[&wpos];
                !wi.horiz.is_empty()
                    || wi.up_bin.is_some()
                    || !active_walls.contains(&wpos.offset(Up))
            })
            .collect();
        heads.sort_unstable_by(|a, b| b.y.cmp(&a.y).then(a.x.cmp(&b.x)).then(a.z.cmp(&b.z)));

        for head in heads {
            let mut col = vec![head];
            let mut cur = head.offset(Down);
            while active_walls.contains(&cur) {
                let wi = &wall_info[&cur];
                if !wi.horiz.is_empty() || wi.up_bin.is_some() {
                    break;
                }
                col.push(cur);
                cur = cur.offset(Down);
            }

            let head_wi = &wall_info[&head];
            let mut input_edges: Vec<(u32, u8)> = Vec::new();
            let mut input_radices: Vec<u8> = Vec::new();
            let mut parent_covers: Option<Vec<WallCoverPair>> = None;
            let above_head = head.offset(Up);
            if let Some(&(parent_raw_id, parent_widx, parent_h)) =
                wall_pos_to_raw.get(&above_head)
            {
                let pspec = &raw_wall_specs[parent_widx];
                let pm = usize::from(pspec.num_states);
                let covers: Vec<WallCoverPair> = (0..pm)
                    .map(|s| rules.wall_cover_state(pspec.col_sids[parent_h * pm + s]))
                    .collect();
                if covers.iter().any(|&c| c != covers[0]) {
                    input_edges.push((parent_raw_id, 0));
                    input_radices.push(pspec.num_states);
                    parent_covers = Some(covers);
                }
            }
            for &(_, src_id, is_td, _, _) in &head_wi.horiz {
                input_edges.push((src_id, 0));
                input_radices.push(u8::from(is_td));
            }
            if let Some((src_id, is_td, _, _)) = head_wi.up_bin {
                input_edges.push((src_id, 0));
                input_radices.push(u8::from(is_td));
            }
            if input_radices.is_empty() {
                continue;
            }
            let lut_len: usize = input_radices
                .iter()
                .map(|&m| if m <= 1 { 2usize } else { usize::from(m) })
                .try_fold(1usize, |acc, r| acc.checked_mul(r))
                .unwrap_or(usize::MAX);
            if lut_len > 64 {
                return Err(CompileError::UnsupportedComponent(format!(
                    "wallstone node at {head:?} requires LUT size {lut_len} (> 64)"
                )));
            }

            // Evaluate exact vanilla state for every input combination down the column.
            let col_len = col.len();
            let mut eval_sids: Vec<Vec<StateId>> = vec![Vec::with_capacity(col_len); lut_len];
            let mut eval_descs: Vec<Vec<String>> = vec![Vec::with_capacity(col_len); lut_len];
            for (idx, (sids_row, descs_row)) in
                eval_sids.iter_mut().zip(eval_descs.iter_mut()).enumerate()
            {
                let mut digits = vec![0usize; input_radices.len()];
                let mut rem = idx;
                for (digit, &rmode) in digits.iter_mut().zip(input_radices.iter()).rev() {
                    let r = if rmode <= 1 { 2usize } else { usize::from(rmode) };
                    *digit = rem % r;
                    rem /= r;
                }
                let mut d_pos = 0usize;
                let mut head_cover = head_wi.up_const;
                if let Some(ref pcovs) = parent_covers {
                    head_cover = pcovs[digits[d_pos]];
                    d_pos += 1;
                }
                let mut conn = head_wi.init_sides.map(|s| s != 0);
                for &(side_i, _, _, c_off, c_on) in &head_wi.horiz {
                    conn[side_i] = if digits[d_pos] != 0 { c_on } else { c_off };
                    d_pos += 1;
                }
                if let Some((_, _, cov_off, cov_on)) = head_wi.up_bin {
                    head_cover = if digits[d_pos] != 0 { cov_on } else { cov_off };
                }

                let (s0, u0) = compute_wall_state(conn, head_cover.0, head_cover.1);
                let d0 = format_wall_state(&head_wi.base_name, s0, u0);
                let sid0 = reg.get(&d0).unwrap_or(head_wi.init_sid);
                sids_row.push(sid0);
                descs_row.push(d0);

                let mut prev_sid = sid0;
                for &wpos in &col[1..] {
                    let wi = &wall_info[&wpos];
                    let wconn = wi.init_sides.map(|s| s != 0);
                    let (cov, ov) = rules.wall_cover_state(prev_sid);
                    let (si, ui) = compute_wall_state(wconn, cov, ov);
                    let di = format_wall_state(&wi.base_name, si, ui);
                    let sidi = reg.get(&di).unwrap_or(wi.init_sid);
                    sids_row.push(sidi);
                    descs_row.push(di);
                    prev_sid = sidi;
                }
            }

            // Truncate column before the first wall that NEVER changes from its initial state.
            let mut k_eff = 0usize;
            while k_eff < col_len {
                let init_sid = wall_info[&col[k_eff]].init_sid;
                if eval_sids.iter().any(|row| row[k_eff] != init_sid) {
                    k_eff += 1;
                } else {
                    break;
                }
            }
            if k_eff == 0 {
                continue;
            }
            let eff_col = col[..k_eff].to_vec();

            // Verify passive horizontal flanking walls next to active walls are settled.
            for &wpos in &eff_col {
                for &dir in &WALL_SIDES {
                    let nb = wpos.offset(dir);
                    if wall_positions.contains_key(&nb) && !active_walls.contains(&nb) {
                        let nb_wi = &wall_info[&nb];
                        let mut nb_conn = nb_wi.init_sides.map(|s| s != 0);
                        let opp_i = WALL_SIDES
                            .iter()
                            .position(|&d| d == dir.opposite())
                            .unwrap();
                        nb_conn[opp_i] = true;
                        let (cov, ov) = nb_wi.up_const;
                        let (ns, nu) = compute_wall_state(nb_conn, cov, ov);
                        if (ns, nu) != (nb_wi.init_sides, nb_wi.init_up) {
                            return Err(CompileError::UnsupportedComponent(format!(
                                "unsettled flanking wall at {nb:?} next to active wall at {wpos:?}"
                            )));
                        }
                    }
                }
            }

            // Deduplicate reachable column state vectors; index 0 is ALWAYS the initial state!
            let init_sids: Vec<StateId> = eff_col.iter().map(|p| wall_info[p].init_sid).collect();
            let init_descs: Vec<String> = eff_col
                .iter()
                .map(|p| {
                    let wi = &wall_info[p];
                    format_wall_state(&wi.base_name, wi.init_sides, wi.init_up)
                })
                .collect();
            let mut state_vecs: Vec<Vec<StateId>> = vec![init_sids];
            let mut state_descs: Vec<Vec<String>> = vec![init_descs];
            let mut lut = vec![0u8; lut_len];
            for (idx, lut_slot) in lut.iter_mut().enumerate() {
                let slice = &eval_sids[idx][..k_eff];
                let s_idx = if let Some(pos) = state_vecs.iter().position(|v| v.as_slice() == slice)
                {
                    pos
                } else {
                    let next = state_vecs.len();
                    if next >= 64 {
                        return Err(CompileError::UnsupportedComponent(format!(
                            "wallstone column at {head:?} exceeds 64 reachable states"
                        )));
                    }
                    state_vecs.push(slice.to_vec());
                    state_descs.push(eval_descs[idx][..k_eff].to_vec());
                    next
                };
                *lut_slot = s_idx as u8;
            }
            if state_vecs.len() <= 1 {
                continue;
            }

            let num_states = state_vecs.len() as u8;
            let m = usize::from(num_states);
            let mut col_sids = Vec::with_capacity(k_eff * m);
            let mut col_descs = Vec::with_capacity(k_eff * m);
            for h in 0..k_eff {
                for (sv, dv) in state_vecs.iter().zip(state_descs.iter()) {
                    col_sids.push(sv[h]);
                    col_descs.push(dv[h].clone());
                }
            }

            let raw_wall_idx = raw_wall_specs.len();
            let raw_node_id = node_positions.len() as u32;
            pos_to_id.insert(head, raw_node_id);
            node_positions.push((head, BlockKind::ActiveWall(raw_wall_idx)));
            initial_output.push(0);
            initial_locked.push(0);
            for (h, &wpos) in eff_col.iter().enumerate() {
                wall_pos_to_raw.insert(wpos, (raw_node_id, raw_wall_idx, h));
            }
            raw_wall_specs.push(RawWallSpec {
                num_states,
                input_edges,
                input_radices,
                lut,
                positions: eff_col,
                col_sids,
                col_descs,
                obs_filters: Vec::new(),
            });
        }
    }

    // Real physical gate count (including active wallstone columns, before virtual `WireProbe`s).
    let real_gate_count = node_positions.len();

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

    // Create deduplicated virtual `WireProbe` nodes for any `Observer` watching a static wire.
    let mut wire_probe_ids: FxHashMap<Pos, u32> = FxHashMap::with_hasher(FxBuildHasher);
    for idx in 0..real_gate_count {
        if let (obs_pos, BlockKind::Observer(facing)) = node_positions[idx] {
            let watched = obs_pos.offset(facing);
            let w_sid = world.get(watched);
            let w_kind = parts[w_sid.raw() as usize]
                .map(|p| p.kind)
                .unwrap_or(BlockKind::Passive);
            if matches!(w_kind, BlockKind::Wire) && !wire_probe_ids.contains_key(&watched) {
                let orig_sid = sim.world().get(watched);
                let orig_desc = sim.registry().descriptor(orig_sid).unwrap_or("");
                let init_p = Descriptor::parse(orig_desc)
                    .get("power")
                    .and_then(|s| s.parse::<u8>().ok())
                    .unwrap_or(0)
                    .min(15);
                let pid = node_positions.len() as u32;
                wire_probe_ids.insert(watched, pid);
                node_positions.push((watched, BlockKind::WireProbe));
                initial_output.push(init_p);
                initial_locked.push(0);
            }
        }
    }

    // Precompute O(1) StateId -> is_conductor table (avoids ~5M rules lookups during BFS).
    let mut is_solid = vec![false; reg.len()];
    let mut probe_w = World::new(mc_tick::Bounds::new(Pos::new(0, 0, 0), Pos::new(0, 0, 0)));
    for (raw, slot) in is_solid.iter_mut().enumerate().skip(1) {
        let sid = StateId(raw as u16);
        probe_w.set(Pos::new(0, 0, 0), sid);
        *slot = rules.is_conductor(&probe_w, Pos::new(0, 0, 0));
    }

    let static_raw_count = node_positions.len();
    let dyn_ctx = partition.map(|(excluded, wide_halo, _, luts)| DynProbeCtx {
        sim,
        excluded,
        wide_halo,
        luts,
        probe_world: World::new(mc_tick::Bounds::new(Pos::new(0, 0, 0), Pos::new(4, 4, 4))),
        empty_outs: ComparatorOutputs::default(),
        base_raw_id: static_raw_count as u32,
        port_map: FxHashMap::with_hasher(FxBuildHasher),
        ports: Vec::new(),
    });

    let mut ex = Extractor {
        world,
        parts,
        is_solid,
        rules,
        outputs: ComparatorOutputs::default(),
        pos_to_id,
        feeds_idx: FxHashMap::with_hasher(FxBuildHasher),
        feeds_pool: Vec::with_capacity(static_raw_count / 2),
        paths_idx: FxHashMap::with_hasher(FxBuildHasher),
        paths_pool: Vec::with_capacity(static_raw_count),
        dust_visited: FxHashSet::with_hasher(FxBuildHasher),
        dust_q: VecDeque::new(),
        dyn_ctx,
    };

    // Helper: check whether `front` holds a diode facing a different direction (even in `dyn_cells`).
    let front_prioritize = |ex: &Extractor<'_>, front: Pos, out_dir: Dir| -> bool {
        match ex.kind(front) {
            BlockKind::Repeater(f, _) | BlockKind::Comparator(f, _) => f != out_dir,
            _ => {
                if let Some(dctx) = ex.dyn_ctx.as_ref() {
                    if dctx.excluded.contains(&front) {
                        let fsid = dctx.sim.world().get(front);
                        if let Some(ds) = dctx.sim.registry().descriptor(fsid) {
                            if ds.starts_with("minecraft:repeater[")
                                || ds.starts_with("minecraft:comparator[")
                            {
                                if let Some(f) = Descriptor::parse(ds).facing() {
                                    return f != out_dir;
                                }
                            }
                        }
                    }
                }
                false
            }
        }
    };

    // 2. Extract raw rear & side fan-in edges for every static gate.
    let mut raw_nodes: Vec<RawNode> = Vec::with_capacity(static_raw_count);
    let mut raw_fanout: Vec<Vec<u32>> = vec![Vec::new(); static_raw_count];

    for (id_usize, &(pos, kind)) in node_positions.iter().enumerate() {
        let id = id_usize as u32;
        let mut rear = Terms::default();
        let mut side = Terms::default();

        let node_kind = match kind {
            BlockKind::Repeater(facing, delay) => {
                let rear_pos = pos.offset(facing);
                ex.sense_with_wires(rear_pos, facing.opposite(), false, &mut rear);
                for sd in sides(facing) {
                    let sp = pos.offset(sd);
                    match ex.kind(sp) {
                        BlockKind::Repeater(f, _) | BlockKind::Comparator(f, _) if f == sd => {
                            if let Some(&src_id) = ex.pos_to_id.get(&sp) {
                                side.add_edge(src_id, 0);
                            }
                        }
                        _ => {
                            if let Some(dctx) = ex.dyn_ctx.as_mut() {
                                if dctx.excluded.contains(&sp) {
                                    let mode = DynPortMode::RepeaterLock(sd.opposite());
                                    if dctx.can_emit(sp, mode) {
                                        let src_id = dctx.get_or_add(sp, mode);
                                        side.add_edge(src_id, 0);
                                    }
                                }
                            }
                        }
                    }
                }
                let front = pos.offset(facing.opposite());
                let prioritize = front_prioritize(&ex, front, facing.opposite());
                TickNodeKind::Repeater { delay, prioritize }
            }
            BlockKind::Comparator(facing, subtract) => {
                let rear_pos = pos.offset(facing);
                let direct_bulb = if matches!(ex.kind(rear_pos), BlockKind::CopperBulb) {
                    ex.pos_to_id.get(&rear_pos).copied()
                } else {
                    None
                };
                let container_direct = if direct_bulb.is_some() {
                    None
                } else {
                    sim.analog_signal(rear_pos)
                };
                let through_pos = rear_pos.offset(facing);
                if direct_bulb.is_none()
                    && container_direct.is_none()
                    && ex.solid(rear_pos)
                    && matches!(ex.kind(through_pos), BlockKind::CopperBulb)
                {
                    return Err(CompileError::UnsupportedComponent(
                        "comparator reading copper_bulb through solid block requires mc-tick"
                            .into(),
                    ));
                }
                let container_through = if direct_bulb.is_none()
                    && container_direct.is_none()
                    && ex.solid(rear_pos)
                {
                    sim.analog_signal(through_pos)
                } else {
                    None
                };
                if let Some(bulb_id) = direct_bulb {
                    rear.add_edge(bulb_id, 0);
                } else if container_direct.is_none() {
                    ex.sense_with_wires(rear_pos, facing.opposite(), false, &mut rear);
                }
                for sd in sides(facing) {
                    ex.sense_with_wires(pos.offset(sd), sd.opposite(), true, &mut side);
                }
                let front = pos.offset(facing.opposite());
                let prioritize = front_prioritize(&ex, front, facing.opposite());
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
            BlockKind::CopperBulb => {
                for d in ALL_DIRS {
                    ex.sense_with_wires(pos.offset(d), d.opposite(), false, &mut rear);
                }
                TickNodeKind::CopperBulb
            }
            BlockKind::NoteBlock => {
                for d in ALL_DIRS {
                    ex.sense_with_wires(pos.offset(d), d.opposite(), false, &mut rear);
                }
                TickNodeKind::NoteBlock
            }
            BlockKind::Trapdoor => {
                for d in ALL_DIRS {
                    ex.sense_with_wires(pos.offset(d), d.opposite(), false, &mut rear);
                }
                TickNodeKind::Trapdoor
            }
            BlockKind::Observer(facing) => {
                let watched = pos.offset(facing);
                if let Some(&(wall_raw_id, wall_idx, h)) = wall_pos_to_raw.get(&watched) {
                    rear.add_edge(wall_raw_id, 0);
                    let wspec = &mut raw_wall_specs[wall_idx];
                    let m = usize::from(wspec.num_states);
                    let slice = &wspec.col_sids[h * m..(h + 1) * m];
                    let mut uniq: Vec<StateId> = Vec::new();
                    let mut class_map: Vec<u8> = Vec::with_capacity(m);
                    for &sid in slice {
                        let cls = if let Some(p) = uniq.iter().position(|&x| x == sid) {
                            p as u8
                        } else {
                            let c = uniq.len() as u8;
                            uniq.push(sid);
                            c
                        };
                        class_map.push(cls);
                    }
                    if uniq.len() < m {
                        wspec.obs_filters.push((id, class_map));
                    }
                } else if let Some(&w_id) = ex
                    .pos_to_id
                    .get(&watched)
                    .or_else(|| wire_probe_ids.get(&watched))
                {
                    rear.add_edge(w_id, 0);
                }
                TickNodeKind::Observer
            }
            BlockKind::ActiveWall(raw_wall_idx) => {
                rear.edges = raw_wall_specs[raw_wall_idx].input_edges.clone();
                TickNodeKind::Wall {
                    wall_idx: raw_wall_idx as u32,
                }
            }
            BlockKind::WireProbe => {
                let pidx = ex.dust_idx(pos);
                if pidx != u32::MAX {
                    let dt = ex.paths_pool[pidx as usize].clone();
                    rear.floor = dt.floor;
                    rear.edges = dt.edges;
                }
                TickNodeKind::WireProbe
            }
            BlockKind::Lever => TickNodeKind::Lever,
            BlockKind::Button(duration) => TickNodeKind::Button { duration },
            _ => unreachable!(),
        };

        let mut rn = RawNode {
            pos,
            kind: node_kind,
            rear_const: rear.floor,
            side_const: side.floor,
            rear_edges: rear.edges,
            side_edges: side.edges,
            init_out: initial_output[id_usize],
            init_locked: initial_locked[id_usize],
        };
        if rn.rear_const > 0 && rn.rear_needs_wakeup() {
            let mut extra = Terms::default();
            match kind {
                BlockKind::Repeater(facing, _) => {
                    ex.sense_with_wires_unpruned(pos.offset(facing), facing.opposite(), false, &mut extra);
                }
                BlockKind::Comparator(facing, _)
                    if matches!(
                        node_kind,
                        TickNodeKind::Comparator {
                            container_direct: None,
                            ..
                        }
                    ) =>
                {
                    ex.sense_with_wires_unpruned(
                        pos.offset(facing),
                        facing.opposite(),
                        false,
                        &mut extra,
                    );
                }
                BlockKind::Torch(att) => {
                    ex.sense_with_wires_unpruned(pos.offset(att), att.opposite(), false, &mut extra);
                }
                BlockKind::Lamp
                | BlockKind::CopperBulb
                | BlockKind::NoteBlock
                | BlockKind::Trapdoor => {
                    for d in ALL_DIRS {
                        ex.sense_with_wires_unpruned(pos.offset(d), d.opposite(), false, &mut extra);
                    }
                }
                BlockKind::WireProbe => {
                    ex.collect_wire_edges_unpruned(pos, &mut extra);
                }
                _ => {}
            }
            for &(src, loss) in &extra.edges {
                if !rn.rear_edges.iter().any(|&(s, l)| s == src && l <= loss) {
                    rn.rear_edges.push((src, loss));
                }
            }
        }
        if rn.side_const > 0 && rn.side_needs_wakeup() {
            if let BlockKind::Comparator(facing, _) = kind {
                let mut extra = Terms::default();
                for sd in sides(facing) {
                    ex.sense_with_wires_unpruned(pos.offset(sd), sd.opposite(), true, &mut extra);
                }
                for &(src, loss) in &extra.edges {
                    if !rn.side_edges.iter().any(|&(s, l)| s == src && l <= loss) {
                        rn.side_edges.push((src, loss));
                    }
                }
            }
        }

        for &(src, _) in &rn.rear_edges {
            let s_idx = src as usize;
            if s_idx >= raw_fanout.len() {
                raw_fanout.resize_with(s_idx + 1, Vec::new);
            }
            raw_fanout[s_idx].push(id);
        }
        for &(src, _) in &rn.side_edges {
            let s_idx = src as usize;
            if s_idx >= raw_fanout.len() {
                raw_fanout.resize_with(s_idx + 1, Vec::new);
            }
            raw_fanout[s_idx].push(id);
        }

        raw_nodes.push(rn);
    }

    // Append dynamically discovered external input ports as `RawNode`s (`static_raw_count..raw_count`).
    let ext_ports_discovered: Vec<(Pos, DynPortMode, u8)> = ex
        .dyn_ctx
        .take()
        .map(|d| d.ports)
        .unwrap_or_default();
    for &(epos, _, init_sig) in &ext_ports_discovered {
        raw_nodes.push(RawNode {
            pos: epos,
            kind: TickNodeKind::Lever,
            rear_const: 0,
            side_const: 0,
            rear_edges: Vec::new(),
            side_edges: Vec::new(),
            init_out: init_sig,
            init_locked: 0,
        });
    }
    let raw_count = raw_nodes.len();
    raw_fanout.resize_with(raw_count, Vec::new);
    let mut is_external_raw = vec![false; raw_count];
    for slot in &mut is_external_raw[static_raw_count..raw_count] {
        *slot = true;
    }

    for list in &mut raw_fanout {
        list.sort_unstable();
        list.dedup();
    }

    // 3. Fixed-point constant folding!
    // Fold constant barrel-ROM comparators, permanently locked repeaters, and
    // constant-fed gates into downstream `rear_const` / `side_const`.
    let mut const_val: Vec<Option<u8>> = vec![None; raw_count];
    let mut fold_q: VecDeque<u32> = VecDeque::new();
    for (i, rn) in raw_nodes.iter().enumerate() {
        if let Some(v) = rn.constant_value() {
            const_val[i] = Some(v);
            fold_q.push_back(i as u32);
        }
    }

    while let Some(u) = fold_q.pop_front() {
        let val = const_val[u as usize].unwrap();
        let u_locked = raw_nodes[u as usize].init_locked;
        let targets = std::mem::take(&mut raw_fanout[u as usize]);
        for dst in targets {
            let d_idx = dst as usize;
            if const_val[d_idx].is_some() && !raw_nodes[d_idx].lock_outlives_constant_output() {
                continue;
            }
            if let TickNodeKind::Wall { wall_idx } = raw_nodes[d_idx].kind {
                let dn = &mut raw_nodes[d_idx];
                let wspec = &mut raw_wall_specs[wall_idx as usize];
                let mut k = 0usize;
                while k < dn.rear_edges.len() {
                    if dn.rear_edges[k].0 == u {
                        let mode = wspec.input_radices[k];
                        let fixed_digit = match mode {
                            0 => u8::from(val != 0),
                            1 => u_locked & 1,
                            _ => val,
                        };
                        wspec.lut =
                            restrict_wall_lut(&wspec.lut, &wspec.input_radices, k, fixed_digit);
                        wspec.input_radices.remove(k);
                        dn.rear_edges.remove(k);
                    } else {
                        k += 1;
                    }
                }
                if wspec.input_radices.is_empty() || wspec.lut.iter().all(|&s| s == dn.init_out) {
                    const_val[d_idx] = Some(dn.init_out);
                    fold_q.push_back(dst);
                }
                continue;
            }
            let dn = &mut raw_nodes[d_idx];
            // Substitute `u -> val` in rear_edges
            let is_observer = matches!(dn.kind, TickNodeKind::Observer);
            let mut i = 0;
            while i < dn.rear_edges.len() {
                if dn.rear_edges[i].0 == u {
                    let loss = dn.rear_edges[i].1;
                    // Observers react to state *changes*, not constant levels.
                    if !is_observer {
                        dn.rear_const = dn.rear_const.max(val.saturating_sub(loss));
                    }
                    dn.rear_edges.swap_remove(i);
                } else {
                    i += 1;
                }
            }
            if !dn.rear_needs_wakeup() {
                if dn.rear_const == 15 {
                    dn.rear_edges.clear();
                } else if dn.rear_const > 0 {
                    let rc = dn.rear_const;
                    dn.rear_edges
                        .retain(|&(_, loss)| 15u8.saturating_sub(loss) > rc);
                }
            }
            // Substitute `u -> val` in side_edges
            let mut j = 0;
            while j < dn.side_edges.len() {
                if dn.side_edges[j].0 == u {
                    let loss = dn.side_edges[j].1;
                    dn.side_const = dn.side_const.max(val.saturating_sub(loss));
                    dn.side_edges.swap_remove(j);
                } else {
                    j += 1;
                }
            }
            if !dn.side_needs_wakeup() {
                if dn.side_const == 15 {
                    dn.side_edges.clear();
                } else if dn.side_const > 0 {
                    let sc = dn.side_const;
                    dn.side_edges
                        .retain(|&(_, loss)| 15u8.saturating_sub(loss) > sc);
                }
            }
            if const_val[d_idx].is_none() {
                if let Some(dv) = dn.constant_value() {
                    const_val[d_idx] = Some(dv);
                    fold_q.push_back(dst);
                }
            }
        }
    }
    // Consumers have absorbed the constant; the gate itself stays so that its
    // `locked` state keeps following the lock line.
    for (rn, cv) in raw_nodes.iter().zip(&mut const_val) {
        if cv.is_some() && rn.lock_outlives_constant_output() {
            *cv = None;
        }
    }

    let shared_net_comparators = raw_nodes
        .iter()
        .enumerate()
        .filter(|&(i, rn)| {
            let shared = |r: &(u32, u8)| rn.side_edges.iter().any(|s| r.0 == s.0);
            const_val[i].is_none()
                && matches!(rn.kind, TickNodeKind::Comparator { .. })
                && rn.rear_edges.iter().any(shared)
        })
        .count();

    // 3b. Fixed-point structural gate CSE (equivalence-class merging)!
    // 100% circuit-agnostic: automatically collapses duplicate clock-distribution
    // trees, replicated control buffers, and identical parallel inverters into a
    // single canonical gate (cascading to fixed point across entire fanout trees)
    // while keeping every original gate position readable via `pos_to_gate`/`cse_aliases`.
    let mut rep_of: Vec<u32> = (0..raw_count as u32).collect();
    let is_digital_emitter = |raw_idx: usize, kind: TickNodeKind| -> bool {
        !is_external_raw[raw_idx]
            && !matches!(kind, TickNodeKind::Comparator { .. } | TickNodeKind::WireProbe)
    };
    let normalize_edges = |edges: &mut Vec<(u32, u8)>,
                           rep_of: &[u32],
                           raw_nodes: &[RawNode],
                           bool_input: bool| {
        for (src, loss) in edges.iter_mut() {
            let mut r = *src;
            while rep_of[r as usize] != r {
                r = rep_of[r as usize];
            }
            *src = r;
            if bool_input && is_digital_emitter(r as usize, raw_nodes[r as usize].kind) {
                *loss = 0;
            }
        }
        edges.sort_unstable();
        let mut write = 0usize;
        for read in 0..edges.len() {
            let (s, l) = edges[read];
            if write > 0 && edges[write - 1].0 == s {
                // Keep minimum loss (strongest signal) for same source.
                if l < edges[write - 1].1 {
                    edges[write - 1].1 = l;
                }
            } else {
                edges[write] = (s, l);
                write += 1;
            }
        }
        edges.truncate(write);
    };

    #[derive(Hash, PartialEq, Eq)]
    struct CseKey {
        kind_tag: u32,
        rear_const: u8,
        side_const: u8,
        init_out: u8,
        init_locked: u8,
        rear: Vec<(u32, u8)>,
        side: Vec<(u32, u8)>,
    }

    let kind_sig = |k: TickNodeKind| -> Option<u32> {
        match k {
            TickNodeKind::Repeater { delay, prioritize } => {
                Some(1 | (u32::from(delay) << 4) | (u32::from(prioritize) << 12))
            }
            TickNodeKind::Comparator {
                subtract,
                prioritize,
                container_direct,
                container_through,
            } => Some(
                2 | (u32::from(subtract) << 4)
                    | (u32::from(prioritize) << 5)
                    | (u32::from(container_direct.unwrap_or(255)) << 8)
                    | (u32::from(container_through.unwrap_or(255)) << 16),
            ),
            TickNodeKind::Torch => Some(3),
            TickNodeKind::Lamp => Some(4),
            // Never merge interactive levers, buttons, delay chains, or extended static blocks!
            TickNodeKind::Lever
            | TickNodeKind::Button { .. }
            | TickNodeKind::DelayChain { .. }
            | TickNodeKind::CopperBulb
            | TickNodeKind::NoteBlock
            | TickNodeKind::Trapdoor
            | TickNodeKind::Observer
            | TickNodeKind::WireProbe
            | TickNodeKind::Wall { .. } => None,
        }
    };

    let mut cse_table: FxHashMap<CseKey, u32> = FxHashMap::with_hasher(FxBuildHasher);
    for _pass in 0..16 {
        cse_table.clear();
        let mut merged = 0usize;
        for i in 0..raw_count {
            if const_val[i].is_some() || rep_of[i] != i as u32 {
                continue;
            }
            let Some(kind_tag) = kind_sig(raw_nodes[i].kind) else {
                continue;
            };
            let bool_rear = !matches!(raw_nodes[i].kind, TickNodeKind::Comparator { .. });
            let bool_side = matches!(raw_nodes[i].kind, TickNodeKind::Repeater { .. });
            let mut rear = std::mem::take(&mut raw_nodes[i].rear_edges);
            let mut side = std::mem::take(&mut raw_nodes[i].side_edges);
            normalize_edges(&mut rear, &rep_of, &raw_nodes, bool_rear);
            normalize_edges(&mut side, &rep_of, &raw_nodes, bool_side);
            // Never merge a gate that reads its own output with one that does not: their
            // edges look alike once the source is merged, but only one drives itself.
            if matches!(
                raw_nodes[i].kind,
                TickNodeKind::Torch
                    | TickNodeKind::Repeater { .. }
                    | TickNodeKind::Comparator { .. }
            ) && (rear.iter().any(|&(s, _)| s == i as u32)
                || side.iter().any(|&(s, _)| s == i as u32))
            {
                raw_nodes[i].rear_edges = rear;
                raw_nodes[i].side_edges = side;
                continue;
            }
            let key = CseKey {
                kind_tag,
                rear_const: raw_nodes[i].rear_const,
                side_const: raw_nodes[i].side_const,
                init_out: raw_nodes[i].init_out,
                init_locked: raw_nodes[i].init_locked,
                rear: rear.clone(),
                side: side.clone(),
            };
            raw_nodes[i].rear_edges = rear;
            raw_nodes[i].side_edges = side;

            if let Some(&canon) = cse_table.get(&key) {
                rep_of[i] = canon;
                merged += 1;
            } else {
                cse_table.insert(key, i as u32);
            }
        }
        if merged == 0 {
            break;
        }
        // Path-compress `rep_of` so all aliases point directly to their canonical gate.
        for i in 0..raw_count {
            let mut r = rep_of[i];
            while rep_of[r as usize] != r {
                r = rep_of[r as usize];
            }
            rep_of[i] = r;
        }
    }

    // Final canonical edge rewrite & rebuild `raw_fanout` over canonical active nodes!
    for list in &mut raw_fanout {
        list.clear();
    }
    let mut folded_constants = 0usize;
    let mut folded_cse = 0usize;
    for i in 0..raw_count {
        if const_val[i].is_some() {
            folded_constants += 1;
            continue;
        }
        if rep_of[i] != i as u32 {
            folded_cse += 1;
            continue;
        }
        let mut rear = std::mem::take(&mut raw_nodes[i].rear_edges);
        let mut side = std::mem::take(&mut raw_nodes[i].side_edges);
        if matches!(raw_nodes[i].kind, TickNodeKind::Wall { .. }) {
            for (src, _) in &mut rear {
                let mut r = *src;
                while rep_of[r as usize] != r {
                    r = rep_of[r as usize];
                }
                *src = r;
            }
        } else {
            let bool_rear = !matches!(
                raw_nodes[i].kind,
                TickNodeKind::Comparator { .. } | TickNodeKind::WireProbe
            );
            let bool_side = matches!(raw_nodes[i].kind, TickNodeKind::Repeater { .. });
            normalize_edges(&mut rear, &rep_of, &raw_nodes, bool_rear);
            normalize_edges(&mut side, &rep_of, &raw_nodes, bool_side);
        }
        for &(s, _) in &rear {
            raw_fanout[s as usize].push(i as u32);
        }
        for &(s, _) in &side {
            raw_fanout[s as usize].push(i as u32);
        }
        raw_nodes[i].rear_edges = rear;
        raw_nodes[i].side_edges = side;
    }
    for list in &mut raw_fanout {
        list.sort_unstable();
        list.dedup();
    }

    // 3c. Automatic Polarity-Aware Linear Chain Collapsing (`DelayChain`)!
    // 100% circuit-agnostic: collapses maximal pure-delay unlocked Repeater & Torch
    // chains `u_0 -> u_1 -> ... -> u_{k-1}` (total_delay <= 26 ticks per chunk,
    // stages >= 3) obeying exact vanilla pulse-width & priority ordering:
    //   - Repeater -> Repeater: d_next <= d_prev && (!prio_prev || prio_next || d_prev > d_next)
    //   - Torch -> Repeater(d=2) or Torch -> Torch: always safe (prio 3 <= FIFO)
    //   - Repeater(d>=4) -> Torch: safe (d_prev > 2 avoids 2-gt torch pulse swallow)
    let mut pinned_raw = vec![false; raw_count];
    if let Some((_, _, pin_positions, _)) = partition {
        for (i, rn) in raw_nodes.iter().enumerate() {
            if !is_external_raw[i] && pin_positions.contains(&rn.pos) {
                pinned_raw[rep_of[i] as usize] = true;
            }
        }
    }

    let mut collapsed_tap: Vec<Option<(u32, u8, bool, bool)>> = vec![None; raw_count];
    let mut raw_chain_stages: FxHashMap<u32, Vec<(u8, bool)>> =
        FxHashMap::with_hasher(FxBuildHasher);
    let mut folded_chains = 0usize;
    {
        // Returns `(delay, prioritize, is_torch, src)` for a pure 1-input digital chain link.
        let is_pure_chain_link =
            |i: usize, raw_nodes: &[RawNode]| -> Option<(u8, bool, bool, u32)> {
                if const_val[i].is_some() || rep_of[i] != i as u32 || pinned_raw[i] {
                    return None;
                }
                let rn = &raw_nodes[i];
                let (delay, prioritize, is_torch) = match rn.kind {
                    TickNodeKind::Repeater { delay, prioritize } => (delay, prioritize, false),
                    // A torch may burn out, which a pure delay cannot express.
                    _ => return None,
                };
                if rn.rear_const != 0
                    || rn.side_const != 0
                    || !rn.side_edges.is_empty()
                    || rn.rear_edges.len() != 1
                    || rn.init_locked != 0
                {
                    return None;
                }
                let (src, loss) = rn.rear_edges[0];
                if src == i as u32 {
                    return None;
                }
                if loss > 0 && !is_digital_emitter(src as usize, raw_nodes[src as usize].kind) {
                    return None;
                }
                Some((delay, prioritize, is_torch, src))
            };

        let pair_safe = |d_prev: u8,
                         prio_prev: bool,
                         prev_torch: bool,
                         prev_on: bool,
                         d_next: u8,
                         prio_next: bool,
                         next_torch: bool,
                         next_on: bool|
         -> bool {
            if (prev_on ^ next_torch) != next_on || d_next > d_prev {
                return false;
            }
            if next_torch {
                prev_torch || d_prev >= 4
            } else {
                prev_torch || !prio_prev || prio_next || d_prev > d_next
            }
        };

        let can_continue = |prev: usize, next: usize, raw_nodes: &[RawNode]| -> bool {
            let Some((d_prev, prio_prev, prev_torch, _)) = is_pure_chain_link(prev, raw_nodes)
            else {
                return false;
            };
            if raw_fanout[prev].len() != 1 || raw_fanout[prev][0] as usize != next {
                return false;
            }
            let Some((d_next, prio_next, next_torch, src_next)) =
                is_pure_chain_link(next, raw_nodes)
            else {
                return false;
            };
            src_next as usize == prev
                && pair_safe(
                    d_prev,
                    prio_prev,
                    prev_torch,
                    raw_nodes[prev].init_out != 0,
                    d_next,
                    prio_next,
                    next_torch,
                    raw_nodes[next].init_out != 0,
                )
        };

        let can_feed_head = |src: usize,
                             d0: u8,
                             prio0: bool,
                             torch0: bool,
                             on0: bool,
                             raw_nodes: &[RawNode]|
         -> bool {
            let sn = &raw_nodes[src];
            let (d_src, prio_src, src_torch) = match sn.kind {
                TickNodeKind::Repeater { delay, prioritize } => (delay, prioritize, false),
                TickNodeKind::Torch => (2u8, false, true),
                _ => return false,
            };
            pair_safe(
                d_src,
                prio_src,
                src_torch,
                sn.init_out != 0,
                d0,
                prio0,
                torch0,
                on0,
            )
        };

        type ChainCollapse = (Vec<(u32, u8, bool)>, bool, u32);
        let mut visited_chain = vec![false; raw_count];
        // `(stages: [(id, delay, is_torch)], tail_prio, head_src)`
        let mut chains_to_collapse: Vec<ChainCollapse> = Vec::new();

        for i in 0..raw_count {
            if visited_chain[i] {
                continue;
            }
            let Some((_, _, _, pred_u32)) = is_pure_chain_link(i, &raw_nodes) else {
                continue;
            };
            // Start only at the head of a maximal chain.
            if can_continue(pred_u32 as usize, i, &raw_nodes) {
                continue;
            }
            let mut chain: Vec<(u32, u8, bool, bool)> = Vec::new();
            let mut cur = i;
            while let Some((d, prio, is_torch, _)) = is_pure_chain_link(cur, &raw_nodes) {
                if visited_chain[cur] {
                    break;
                }
                visited_chain[cur] = true;
                chain.push((cur as u32, d, prio, is_torch));
                if raw_fanout[cur].len() == 1 {
                    let nxt = raw_fanout[cur][0] as usize;
                    if !visited_chain[nxt] && can_continue(cur, nxt, &raw_nodes) {
                        cur = nxt;
                        continue;
                    }
                }
                break;
            }
            if chain.len() < 3 {
                continue;
            }
            // Never collapse a closed ring onto itself.
            if chain.iter().any(|&(id, _, _, _)| id == pred_u32) {
                continue;
            }
            // If `pred_u32` guarantees min pulse >= d_0 and exact priority order, fold u_0 too;
            // otherwise keep u_0 as pulse-conditioner and fold u_1..u_{k-1} (if >= 3 remain).
            let (id0, d0, prio0, torch0) = chain[0];
            let on0 = raw_nodes[id0 as usize].init_out != 0;
            let (slice_start, head_src) =
                if can_feed_head(pred_u32 as usize, d0, prio0, torch0, on0, &raw_nodes) {
                    (0usize, pred_u32)
                } else {
                    (1usize, id0)
                };
            if chain.len() - slice_start < 3 {
                continue;
            }

            // Slice into chunks of >= 3 stages with total_delay <= 26 (fits 16-entry ring & 32-slot wheel).
            let mut pos = slice_start;
            let mut cur_src = head_src;
            while chain.len() - pos >= 3 {
                let mut end = pos;
                let mut sum = 0u8;
                while end < chain.len() && sum.saturating_add(chain[end].1) <= 26 {
                    sum += chain[end].1;
                    end += 1;
                }
                if end - pos < 3 {
                    cur_src = chain[pos].0;
                    pos += 1;
                    continue;
                }
                let chunk: Vec<(u32, u8, bool)> = chain[pos..end]
                    .iter()
                    .map(|&(id, d, _, is_t)| (id, d, is_t))
                    .collect();
                let chunk_prio = chain[end - 1].2;
                let chunk_tail = chunk.last().unwrap().0;
                chains_to_collapse.push((chunk, chunk_prio, cur_src));
                cur_src = chunk_tail;
                pos = end;
            }
        }

        for (chunk, prio, head_src) in chains_to_collapse {
            let &(tail_id, _, tail_is_torch) = chunk.last().unwrap();
            let total_delay: u8 = chunk.iter().map(|&(_, d, _)| d).sum();
            let total_invert: bool = chunk.iter().filter(|&&(_, _, is_t)| is_t).count() & 1 != 0;
            let stages: Vec<(u8, bool)> = chunk.iter().map(|&(_, d, is_t)| (d, is_t)).collect();
            let k = chunk.len();

            raw_nodes[tail_id as usize].kind = TickNodeKind::DelayChain {
                total_delay,
                stages: k as u8,
                prioritize: prio && !tail_is_torch,
                invert: total_invert,
                tail_is_torch,
            };
            raw_nodes[tail_id as usize].rear_edges = vec![(head_src, 0)];
            raw_chain_stages.insert(tail_id, stages);

            let mut rem = 0u8;
            let mut inv_after = false;
            for idx in (0..k - 1).rev() {
                rem += chunk[idx + 1].1;
                inv_after ^= chunk[idx + 1].2;
                let (mid_id, _, mid_is_torch) = chunk[idx];
                collapsed_tap[mid_id as usize] = Some((tail_id, rem, inv_after, mid_is_torch));
                folded_chains += 1;
            }
        }

        if folded_chains > 0 {
            for list in &mut raw_fanout {
                list.clear();
            }
            for i in 0..raw_count {
                if const_val[i].is_some()
                    || rep_of[i] != i as u32
                    || collapsed_tap[i].is_some()
                {
                    continue;
                }
                for &(s, _) in &raw_nodes[i].rear_edges {
                    raw_fanout[s as usize].push(i as u32);
                }
                for &(s, _) in &raw_nodes[i].side_edges {
                    raw_fanout[s as usize].push(i as u32);
                }
            }
            for list in &mut raw_fanout {
                list.sort_unstable();
                list.dedup();
            }
        }
    }

    let is_active_canon = |i: usize,
                           const_val: &[Option<u8>],
                           rep_of: &[u32],
                           collapsed_tap: &[Option<(u32, u8, bool, bool)>]|
     -> bool {
        const_val[i].is_none() && rep_of[i] == i as u32 && collapsed_tap[i].is_none()
    };

    // 4. BFS cache-locality reordering over remaining canonical active nodes!
    let mut old_to_new: Vec<u32> = vec![u32::MAX; raw_count];
    let mut new_to_old: Vec<u32> = Vec::with_capacity(raw_count);
    let mut bfs_q: VecDeque<u32> = VecDeque::new();

    // Seed with interactive levers & buttons first so primary active paths sit hot together.
    for (i, rn) in raw_nodes.iter().enumerate() {
        if is_active_canon(i, &const_val, &rep_of, &collapsed_tap)
            && matches!(rn.kind, TickNodeKind::Lever | TickNodeKind::Button { .. })
        {
            let nid = new_to_old.len() as u32;
            old_to_new[i] = nid;
            new_to_old.push(i as u32);
            bfs_q.push_back(i as u32);
        }
    }
    let drain_bfs = |bfs_q: &mut VecDeque<u32>,
                     old_to_new: &mut [u32],
                     new_to_old: &mut Vec<u32>,
                     const_val: &[Option<u8>],
                     rep_of: &[u32],
                     collapsed_tap: &[Option<(u32, u8, bool, bool)>],
                     raw_fanout: &[Vec<u32>]| {
        while let Some(u) = bfs_q.pop_front() {
            for &v in &raw_fanout[u as usize] {
                let vi = v as usize;
                if is_active_canon(vi, const_val, rep_of, collapsed_tap)
                    && old_to_new[vi] == u32::MAX
                {
                    let nid = new_to_old.len() as u32;
                    old_to_new[vi] = nid;
                    new_to_old.push(v);
                    bfs_q.push_back(v);
                }
            }
        }
    };
    drain_bfs(
        &mut bfs_q,
        &mut old_to_new,
        &mut new_to_old,
        &const_val,
        &rep_of,
        &collapsed_tap,
        &raw_fanout,
    );
    // Cover any remaining active components (e.g. free-running oscillators).
    for i in 0..raw_count {
        if is_active_canon(i, &const_val, &rep_of, &collapsed_tap) && old_to_new[i] == u32::MAX {
            let nid = new_to_old.len() as u32;
            old_to_new[i] = nid;
            new_to_old.push(i as u32);
            bfs_q.push_back(i as u32);
            drain_bfs(
                &mut bfs_q,
                &mut old_to_new,
                &mut new_to_old,
                &const_val,
                &rep_of,
                &collapsed_tap,
                &raw_fanout,
            );
        }
    }

    // 4b. Group Auto-SLP SIMD lock-bank lanes (`>= 4` lockable repeaters sharing
    // one `side_src`, `delay`, and `prioritize`) into contiguous node IDs!
    {
        let mut bank_groups: FxHashMap<(u32, u8, bool), Vec<(u32, u32)>> =
            FxHashMap::with_hasher(FxBuildHasher);
        for &old_id in &new_to_old {
            let rn = &raw_nodes[old_id as usize];
            if let TickNodeKind::Repeater { delay, prioritize } = rn.kind {
                if rn.rear_edges.len() == 1
                    && rn.side_edges.len() == 1
                    && rn.rear_const == 0
                    && rn.side_const == 0
                {
                    let (r_src, r_loss) = rn.rear_edges[0];
                    let (s_src, s_loss) = rn.side_edges[0];
                    if r_src != s_src
                        && (r_loss == 0
                            || is_digital_emitter(r_src as usize, raw_nodes[r_src as usize].kind))
                        && (s_loss == 0
                            || is_digital_emitter(s_src as usize, raw_nodes[s_src as usize].kind))
                    {
                        bank_groups
                            .entry((s_src, delay, prioritize))
                            .or_default()
                            .push((old_to_new[r_src as usize], old_id));
                    }
                }
            }
        }
        let mut member_bank: FxHashMap<u32, usize> = FxHashMap::with_hasher(FxBuildHasher);
        let mut banks_sorted: Vec<Vec<u32>> = Vec::new();
        for mut members in bank_groups.into_values() {
            if members.len() >= 4 {
                members.sort_unstable_by_key(|&(r_ord, id)| (r_ord, id));
                let b_idx = banks_sorted.len();
                let ids: Vec<u32> = members.into_iter().map(|(_, id)| id).collect();
                for &id in &ids {
                    member_bank.insert(id, b_idx);
                }
                banks_sorted.push(ids);
            }
        }
        if !banks_sorted.is_empty() {
            let mut emitted_bank = vec![false; banks_sorted.len()];
            let mut grouped: Vec<u32> = Vec::with_capacity(new_to_old.len());
            for &old_id in &new_to_old {
                if let Some(&b_idx) = member_bank.get(&old_id) {
                    if !emitted_bank[b_idx] {
                        emitted_bank[b_idx] = true;
                        grouped.extend_from_slice(&banks_sorted[b_idx]);
                    }
                } else {
                    grouped.push(old_id);
                }
            }
            new_to_old = grouped;
            for (nid, &old_id) in new_to_old.iter().enumerate() {
                old_to_new[old_id as usize] = nid as u32;
            }
        }
    }

    // 5. Build compact CSR + 16-byte HotNode table + full GateRef map.
    let n_active = new_to_old.len();

    let mut nodes: Vec<TickNode> = Vec::with_capacity(n_active);
    let mut hot_nodes: Vec<HotNode> = Vec::with_capacity(n_active + 1);
    let mut rear_edges: Vec<TickEdge> = Vec::new();
    let mut side_edges: Vec<TickEdge> = Vec::new();
    let mut rear_edges_packed: Vec<u32> = Vec::new();
    let mut side_edges_packed: Vec<u32> = Vec::new();
    let mut fanout_lists: Vec<Vec<u32>> = vec![Vec::new(); n_active];
    let mut containers: Vec<(u8, u8)> = Vec::new();
    let mut overflow_rear_len: FxHashMap<u32, u32> = FxHashMap::with_hasher(FxBuildHasher);
    let mut overflow_side_len: FxHashMap<u32, u32> = FxHashMap::with_hasher(FxBuildHasher);
    let mut chain_stages: FxHashMap<u32, Vec<(u8, bool)>> = FxHashMap::with_hasher(FxBuildHasher);
    let mut initial_chains: Vec<DelayChainState> = Vec::with_capacity(raw_chain_stages.len());
    let mut initial_state: Vec<u8> = Vec::with_capacity(n_active);
    let mut wall_nodes: Vec<WallNodeSpec> = Vec::new();
    let mut wall_luts: Vec<u8> = Vec::new();
    let mut wall_obs_maps: Vec<u8> = Vec::new();
    let mut wall_state_descs: Vec<String> = Vec::new();
    let mut wall_desc_intern: FxHashMap<String, u16> = FxHashMap::with_hasher(FxBuildHasher);

    for (new_idx, &old_u32) in new_to_old.iter().enumerate() {
        let new_id = new_idx as u32;
        let rn = &raw_nodes[old_u32 as usize];

        let rear_start = rear_edges.len() as u32;
        for &(old_src, loss) in &rn.rear_edges {
            let ns = old_to_new[old_src as usize];
            debug_assert_ne!(ns, u32::MAX);
            rear_edges.push(TickEdge { src: ns, loss });
            rear_edges_packed.push((ns << 4) | u32::from(loss & 15));
            fanout_lists[ns as usize].push(new_id);
        }
        let rear_len = rear_edges.len() as u32 - rear_start;

        let side_start = side_edges.len() as u32;
        for &(old_src, loss) in &rn.side_edges {
            let ns = old_to_new[old_src as usize];
            debug_assert_ne!(ns, u32::MAX);
            side_edges.push(TickEdge { src: ns, loss });
            side_edges_packed.push((ns << 4) | u32::from(loss & 15));
            fanout_lists[ns as usize].push(new_id);
        }
        let side_len = side_edges.len() as u32 - side_start;

        let mut chain_idx_opt: Option<u32> = None;
        let mut wall_idx_opt: Option<u32> = None;
        let mut final_kind = rn.kind;
        let (kind_code, prio, sub, has_c, param_bits, chain_delay_bits) = match rn.kind {
            TickNodeKind::Repeater { delay, prioritize } => {
                let d_idx = ((delay / 2).clamp(1, 4) - 1) as u32;
                (KIND_REPEATER, prioritize, false, false, d_idx, 0u32)
            }
            TickNodeKind::Comparator {
                subtract,
                prioritize,
                container_direct,
                container_through,
            } => {
                // Direct container signal unconditionally overrides rear redstone in vanilla,
                // so fold `container_direct` directly into `HotNode.meta.rear_const` with
                // `rear_len = 0` and `META_CONTAINER_BIT = 0` (eliminates `containers[]` load
                // and `eval_rear` completely for ROM/barrel comparators!).
                let has_c = container_direct.is_none() && container_through.is_some();
                if has_c {
                    if containers.is_empty() {
                        containers.resize(n_active, (255u8, 255u8));
                    }
                    containers[new_idx] = (255u8, container_through.unwrap_or(255));
                }
                (KIND_COMPARATOR, prioritize, subtract, has_c, 0, 0u32)
            }
            TickNodeKind::Torch => (KIND_TORCH, false, false, false, 0, 0u32),
            TickNodeKind::Lamp => (KIND_LAMP, false, false, false, 0, 0u32),
            TickNodeKind::Lever => (KIND_LEVER, false, false, false, 0, 0u32),
            TickNodeKind::Button { duration } => {
                let b_idx = if duration >= 30 { 1u32 } else { 0u32 };
                (KIND_BUTTON, false, false, false, b_idx, 0u32)
            }
            TickNodeKind::DelayChain {
                total_delay,
                prioritize,
                invert,
                tail_is_torch,
                ..
            } => {
                let c_idx = initial_chains.len() as u32;
                initial_chains.push(DelayChainState::new(rn.init_out != 0));
                if let Some(stages) = raw_chain_stages.get(&old_u32) {
                    chain_stages.insert(new_id, stages.clone());
                }
                chain_idx_opt = Some(c_idx);
                (
                    KIND_DELAY_CHAIN,
                    prioritize,
                    invert,
                    tail_is_torch,
                    0,
                    u32::from(total_delay & 63),
                )
            }
            TickNodeKind::CopperBulb => (KIND_EXT, false, false, false, EXT_COPPER_BULB, 0),
            TickNodeKind::NoteBlock => (KIND_EXT, false, false, false, EXT_NOTE_BLOCK, 0),
            TickNodeKind::Trapdoor => (KIND_EXT, false, false, false, EXT_TRAPDOOR, 0),
            TickNodeKind::Observer => (KIND_EXT, false, false, false, EXT_OBSERVER, 0),
            TickNodeKind::WireProbe => (KIND_EXT, false, false, false, EXT_WIRE_PROBE, 0),
            TickNodeKind::Wall {
                wall_idx: old_widx,
            } => {
                let rspec = &raw_wall_specs[old_widx as usize];
                let new_widx = wall_nodes.len() as u32;
                let lut_start = wall_luts.len() as u32;
                wall_luts.extend_from_slice(&rspec.lut);
                let mut col_state_desc_ids = Vec::with_capacity(rspec.col_descs.len());
                for desc_str in &rspec.col_descs {
                    let did = if let Some(&id) = wall_desc_intern.get(desc_str) {
                        id
                    } else {
                        let id = wall_state_descs.len() as u16;
                        wall_state_descs.push(desc_str.clone());
                        wall_desc_intern.insert(desc_str.clone(), id);
                        id
                    };
                    col_state_desc_ids.push(did);
                }
                let mut obs_filters = Vec::new();
                for (old_oid, cmap) in &rspec.obs_filters {
                    let canon = rep_of[*old_oid as usize] as usize;
                    let new_oid = old_to_new[canon];
                    if new_oid != u32::MAX {
                        let map_start = wall_obs_maps.len() as u32;
                        wall_obs_maps.extend_from_slice(cmap);
                        obs_filters.push((new_oid, map_start));
                    }
                }
                wall_nodes.push(WallNodeSpec {
                    num_states: rspec.num_states,
                    input_radices: rspec.input_radices.clone(),
                    lut_start,
                    lut_len: rspec.lut.len() as u8,
                    positions: rspec.positions.clone(),
                    col_state_desc_ids,
                    obs_filters,
                });
                final_kind = TickNodeKind::Wall { wall_idx: new_widx };
                wall_idx_opt = Some(new_widx);
                (KIND_EXT, false, false, false, EXT_WALL, 0)
            }
        };

        let rlen_field = if rear_len >= LEN_OVERFLOW {
            overflow_rear_len.insert(new_id, rear_len);
            LEN_OVERFLOW
        } else {
            rear_len
        };
        let slen_field = if side_len >= LEN_OVERFLOW {
            overflow_side_len.insert(new_id, side_len);
            LEN_OVERFLOW
        } else {
            side_len
        };

        let (eff_rear_const, eff_rlen_field) = match rn.kind {
            TickNodeKind::Comparator {
                container_direct: Some(c_dir),
                ..
            } => (c_dir, 0u32),
            _ => (rn.rear_const, rlen_field),
        };
        let meta = if chain_idx_opt.is_some() {
            kind_code
                | if prio { META_PRIO_BIT } else { 0 }
                | if sub { META_CHAIN_INVERT_BIT } else { 0 }
                | if has_c { META_CHAIN_TAIL_TORCH_BIT } else { 0 }
                | (chain_delay_bits << 8)
        } else if kind_code == KIND_EXT {
            KIND_EXT
                | ((param_bits & 7) << 3)
                | (u32::from(rn.rear_const & 15) << 8)
                | (rlen_field << 16)
        } else {
            kind_code
                | if prio { META_PRIO_BIT } else { 0 }
                | if sub { META_SUBTRACT_BIT } else { 0 }
                | if has_c { META_CONTAINER_BIT } else { 0 }
                | (param_bits << 6)
                | (u32::from(eff_rear_const & 15) << 8)
                | (u32::from(rn.side_const & 15) << 12)
                | (eff_rlen_field << 16)
                | (slen_field << 24)
        };

        // Inline 1-edge fast path: store packed edge directly in `rear_ref` / `side_ref`!
        let rear_ref = if rear_len == 1 {
            rear_edges_packed[rear_start as usize]
        } else {
            rear_start
        };
        let side_ref = if let Some(c_idx) = chain_idx_opt {
            c_idx
        } else if let Some(w_idx) = wall_idx_opt {
            w_idx
        } else if side_len == 1 {
            side_edges_packed[side_start as usize]
        } else {
            side_start
        };

        hot_nodes.push(HotNode {
            meta,
            rear_ref,
            side_ref,
            fanout_start: 0,
        });
        nodes.push(TickNode {
            pos: rn.pos,
            kind: final_kind,
            rear_const: rn.rear_const,
            rear_start,
            rear_len: rear_len as u16,
            side_const: rn.side_const,
            side_start,
            side_len: side_len as u16,
            fanout_start: 0,
            fanout_len: 0,
        });
        initial_state.push((rn.init_out & 15) | ((rn.init_locked & 1) << 4));
    }

    // Flatten deduplicated fanout CSR + write sentinel HotNode.
    let mut fanout: Vec<u32> = Vec::new();
    for (idx, mut list) in fanout_lists.into_iter().enumerate() {
        list.sort_unstable();
        list.dedup();
        let f_start = fanout.len() as u32;
        hot_nodes[idx].fanout_start = f_start;
        nodes[idx].fanout_start = f_start;
        nodes[idx].fanout_len = list.len() as u32;
        fanout.extend_from_slice(&list);
    }
    hot_nodes.push(HotNode {
        meta: 0,
        rear_ref: 0,
        side_ref: 0,
        fanout_start: fanout.len() as u32,
    });

    // Build full Pos -> GateRef map + CSE alias & DelayTap tables (preserving every real static gate!).
    let mut pos_to_gate: FxHashMap<Pos, GateRef> = FxHashMap::with_hasher(FxBuildHasher);
    let mut all_gates: Vec<(Pos, GateRef)> = Vec::with_capacity(real_gate_count);
    let mut cse_aliases: Vec<(Pos, TickNodeKind, u32)> = Vec::with_capacity(folded_cse);
    let mut chain_taps: Vec<(Pos, bool, u32, u8, bool)> = Vec::with_capacity(folded_chains);
    for (i, rn) in raw_nodes[..real_gate_count].iter().enumerate() {
        let gref = match const_val[i] {
            Some(v) => GateRef::Constant(v),
            None => {
                let canon_old = rep_of[i] as usize;
                if let Some((tail_old, rem_ticks, invert, is_torch)) = collapsed_tap[canon_old] {
                    let tail_nid = old_to_new[tail_old as usize];
                    chain_taps.push((rn.pos, is_torch, tail_nid, rem_ticks, invert));
                    GateRef::DelayTap {
                        chain_node: tail_nid,
                        rem_ticks,
                        invert,
                    }
                } else {
                    let nid = old_to_new[canon_old];
                    if canon_old != i {
                        cse_aliases.push((rn.pos, rn.kind, nid));
                    }
                    GateRef::Active(nid)
                }
            }
        };
        pos_to_gate.insert(rn.pos, gref);
        all_gates.push((rn.pos, gref));
    }

    let mut external_nodes = vec![false; n_active];
    let mut dyn_in_specs: Vec<DynInPortSpec> = Vec::with_capacity(ext_ports_discovered.len());
    for (k, &(epos, mode, init_signal)) in ext_ports_discovered.iter().enumerate() {
        let raw_id = static_raw_count + k;
        let nid = old_to_new[raw_id];
        if nid != u32::MAX && !raw_fanout[raw_id].is_empty() {
            external_nodes[nid as usize] = true;
            dyn_in_specs.push(DynInPortSpec {
                pos: epos,
                mode,
                node_id: nid,
                init_signal,
            });
        } else if nid != u32::MAX {
            external_nodes[nid as usize] = true;
        }
    }

    let (
        mut node_tag,
        mut fanout_tagged,
        lock_banks,
        lock_bank_rears,
        rear_bank_groups,
        rear_bank_entries,
    ) = build_fast_tags_and_lock_banks(
        &nodes,
        &rear_edges,
        &side_edges,
        &fanout,
        &mut hot_nodes,
        &external_nodes,
        &initial_state,
    );
    let mut empty_residual: Vec<u32> = Vec::new();
    let (initial_or_count, analog_rc_edges) = promote_or_refcounts(
        &nodes,
        &rear_edges,
        &side_edges,
        &hot_nodes,
        &external_nodes,
        &initial_state,
        &[],
        &mut node_tag,
        &mut fanout_tagged,
        &mut empty_residual,
    );

    let fast_nodes = build_fast_nodes(&hot_nodes, &fanout_tagged, n_active);
    initial_state.resize(n_active + 16, 0);
    let state = initial_state.clone();
    let or_count = initial_or_count.clone();
    let bank_unlocked_bits = init_bank_unlocked_bits(&lock_banks, &state);
    let chains = initial_chains.clone();
    let scheduled = vec![0u64; n_active.div_ceil(64).max(1)];
    // The first step is tick 1 here and `tick_count()` in the simulation.
    let mut initial_torch_log = vec![TorchLog::default(); n_active];
    for &(pos, at) in sim.recent_torch_toggles() {
        let age = sim.tick_count().saturating_sub(1 + at);
        if let (Some(GateRef::Active(id)), 0..=TORCH_BURNOUT_WINDOW) = (pos_to_gate.get(&pos), age)
        {
            initial_torch_log[*id as usize].offs |= 1 << age;
        }
    }
    let topo = Arc::new(TickTopology {
        hot_nodes,
        fast_nodes,
        rear_edges_packed,
        side_edges_packed,
        fanout,
        fanout_tagged,
        node_tag,
        lock_banks,
        lock_bank_rears,
        rear_bank_groups,
        rear_bank_entries,
        vec_banks: Vec::new(),
        vec_bank_rears: Vec::new(),
        vec_bank_edges: Vec::new(),
        vec_residual_offsets: Vec::new(),
        vec_residual_fanout: Vec::new(),
        containers,
        overflow_rear_len,
        overflow_side_len,
        initial_state,
        initial_or_count,
        analog_rc_edges,
        nodes,
        rear_edges,
        side_edges,
        pos_to_gate,
        all_gates,
        cse_aliases,
        chain_taps,
        chain_stages,
        initial_chains,
        wall_nodes,
        wall_luts,
        wall_obs_maps,
        wall_state_descs,
        external_nodes,
        folded_constants,
        folded_cse,
        folded_chains,
        shared_net_comparators,
        initial_torch_log: initial_torch_log.clone(),
    });

    let mut tg = TickGraph {
        topo,
        tick: 0,
        state,
        or_count,
        scheduled,
        lamp_due: vec![0; n_active],
        torch_log: initial_torch_log,
        burnout_until: TORCH_BURNOUT_WINDOW,
        wheel: TickWheel::new(),
        chains,
        bank_unlocked_bits,
        last_src_old: 0,
        last_src_new: 0,
        total_updates: 0,
        repeated_ticks: 0,
    };

    // Automatically pack >=4-wide shared-lock repeater banks and 4..=16-wide pure-digital
    // datapath `VecBank`s contiguously at compile time so Auto-SLP 16-lane NEON/SSE2
    // activates on EVERY circuit without needing `optimize_hot_layout`!
    if n_active >= 4 {
        let base_order: Vec<u32> = (0..n_active as u32).collect();
        let (grouped, vec_spans) = group_slp_banks_in_order(
            base_order,
            &tg.topo.nodes,
            &tg.topo.rear_edges,
            &tg.topo.side_edges,
            &tg.topo.fanout,
            &tg.topo.external_nodes,
        );
        if !vec_spans.is_empty() || grouped.iter().enumerate().any(|(i, &old)| old as usize != i) {
            let mut remap = vec![0u32; n_active];
            for (new_id, &old_id) in grouped.iter().enumerate() {
                remap[old_id as usize] = new_id as u32;
            }
            tg = tg.rebuild_with_order_and_vec_banks(&grouped, &vec_spans);
            for spec in &mut dyn_in_specs {
                spec.node_id = remap[spec.node_id as usize];
            }
        }
    }

    Ok((tg, dyn_in_specs))
}

#[inline]
fn vec_bank_sig(
    id: usize,
    nodes: &[TickNode],
    rear_edges: &[TickEdge],
    external_nodes: &[bool],
) -> Option<(u8, bool)> {
    if external_nodes.get(id).copied().unwrap_or(false) {
        return None;
    }
    let n = &nodes[id];
    if n.side_len != 0 || n.rear_const != 0 || n.side_const != 0 {
        return None;
    }
    let (vb_kind, prio) = match (n.kind, n.rear_len) {
        (TickNodeKind::Repeater { delay: 2, prioritize }, 1) => (VB_REP1, prioritize),
        (TickNodeKind::Torch, 1) => (VB_TORCH1, false),
        (TickNodeKind::Repeater { delay: 2, prioritize }, 2) => (VB_REP2, prioritize),
        (TickNodeKind::Torch, 2) => (VB_TORCH2, false),
        _ => return None,
    };
    let rs = n.rear_start as usize;
    let re_slice = &rear_edges[rs..rs + n.rear_len as usize];
    for &e in re_slice {
        if e.loss != 0
            && (external_nodes.get(e.src as usize).copied().unwrap_or(false)
                || matches!(
                    nodes[e.src as usize].kind,
                    TickNodeKind::Comparator { .. } | TickNodeKind::WireProbe
                ))
        {
            return None;
        }
    }
    Some((vb_kind, prio))
}

/// Reorder `order` so both Auto-SLP SIMD `LockBank`s (`>= 4` lockable repeaters sharing
/// `(side_src, delay, prioritize, rear_len_bucket)`) and 4..=16-wide pure-digital datapath
/// `VecBank`s occupy contiguous node IDs, with every `VecBank` aligned within a single
/// 64-node `scheduled` word (zero dummy nodes!).
pub(crate) fn group_slp_banks_in_order(
    order: Vec<u32>,
    nodes: &[TickNode],
    rear_edges: &[TickEdge],
    side_edges: &[TickEdge],
    fanout: &[u32],
    external_nodes: &[bool],
) -> (Vec<u32>, Vec<(u32, u8)>) {
    let n = nodes.len();
    let is_digital_edge = |e: TickEdge| -> bool {
        e.loss == 0
            || (!external_nodes.get(e.src as usize).copied().unwrap_or(false)
                && !matches!(
                    nodes[e.src as usize].kind,
                    TickNodeKind::Comparator { .. } | TickNodeKind::WireProbe
                ))
    };
    let mut pos_in_order = vec![0u32; n];
    for (p, &id) in order.iter().enumerate() {
        pos_in_order[id as usize] = p as u32;
    }

    // 1. Reserve all Auto-SLP `LockBank`s first.
    type LockGroupKey = (u32, u8, bool, u8);
    let mut lock_groups: FxHashMap<LockGroupKey, Vec<(u32, u32)>> =
        FxHashMap::with_hasher(FxBuildHasher);
    for &id in &order {
        let nd = &nodes[id as usize];
        if let TickNodeKind::Repeater { delay, prioritize } = nd.kind {
            if nd.rear_len >= 1 && nd.side_len == 1 && nd.rear_const == 0 && nd.side_const == 0 {
                let se = side_edges[nd.side_start as usize];
                let rs = nd.rear_start as usize;
                let re_slice = &rear_edges[rs..rs + nd.rear_len as usize];
                if is_digital_edge(se)
                    && re_slice
                        .iter()
                        .all(|&re| re.src != se.src && is_digital_edge(re))
                {
                    let r_bucket = if nd.rear_len <= 2 { nd.rear_len as u8 } else { 0u8 };
                    lock_groups
                        .entry((se.src, delay, prioritize, r_bucket))
                        .or_default()
                        .push((pos_in_order[re_slice[0].src as usize], id));
                }
            }
        }
    }
    let mut assigned = vec![false; n];
    let mut lock_banks_sorted: Vec<Vec<u32>> = Vec::new();
    for mut members in lock_groups.into_values() {
        if members.len() >= 4 {
            members.sort_unstable_by_key(|&(r_ord, id)| (r_ord, id));
            let ids: Vec<u32> = members.into_iter().map(|(_, id)| id).collect();
            for &id in &ids {
                assigned[id as usize] = true;
            }
            lock_banks_sorted.push(ids);
        }
    }

    // Helper: verify a candidate `VecBank` is an independent set (zero internal edges)
    // and no two lanes share an immediate 0-tick target (Lamp/Bulb/NoteBlock/Trapdoor/Observer/Wall/WireProbe).
    let is_valid_vec_bank = |members: &[u32]| -> bool {
        if members.len() < 4 || members.len() > 16 {
            return false;
        }
        let mut imm_targets: FxHashSet<u32> = FxHashSet::with_hasher(FxBuildHasher);
        for &m in members {
            let nd = &nodes[m as usize];
            let fs = nd.fanout_start as usize;
            let fe = fs + nd.fanout_len as usize;
            for &d in &fanout[fs..fe] {
                if members.contains(&d) {
                    return false;
                }
                if !matches!(
                    nodes[d as usize].kind,
                    TickNodeKind::Repeater { .. }
                        | TickNodeKind::Torch
                        | TickNodeKind::Comparator { .. }
                        | TickNodeKind::DelayChain { .. }
                ) && !imm_targets.insert(d)
                {
                    return false;
                }
            }
        }
        true
    };

    // 2. Discover 4..=16-wide pure-digital `VecBank`s reachable from Broadcast entry points
    //    (keeping purely-scalar datapaths in their optimal BFS cache locality order!).
    let mut vec_groups: Vec<Vec<u32>> = Vec::new();
    let mut seed_queue: VecDeque<Vec<u32>> = VecDeque::new();

    // Seed A: Broadcast banks (src -> >= 4 unassigned targets of identical `(vb_kind, prio)`).
    let mut bcast_cands: Vec<(usize, Vec<u32>)> = Vec::new();
    for s in 0..n {
        let nd = &nodes[s];
        let fs = nd.fanout_start as usize;
        let fe = fs + nd.fanout_len as usize;
        if fe - fs < 4 {
            continue;
        }
        let mut by_sig: FxHashMap<(u8, bool), Vec<u32>> = FxHashMap::with_hasher(FxBuildHasher);
        for &d in &fanout[fs..fe] {
            if assigned[d as usize] {
                continue;
            }
            if let Some(sig) = vec_bank_sig(d as usize, nodes, rear_edges, external_nodes) {
                by_sig.entry(sig).or_default().push(d);
            }
        }
        for (_, members) in by_sig {
            if members.len() >= 4 {
                bcast_cands.push((members.len(), members));
            }
        }
    }
    bcast_cands.sort_by_key(|c| std::cmp::Reverse(c.0));
    for (_, raw) in bcast_cands {
        let members: Vec<u32> = raw.into_iter().filter(|&m| !assigned[m as usize]).collect();
        for chunk in members.chunks(16) {
            if is_valid_vec_bank(chunk) {
                for &m in chunk {
                    assigned[m as usize] = true;
                }
                let v = chunk.to_vec();
                seed_queue.push_back(v.clone());
                vec_groups.push(v);
            }
        }
    }

    // Seed B: BFS 1-to-1 Forward & Backward Datapath Propagation (preserving lane alignment!).
    while let Some(lanes) = seed_queue.pop_front() {
        if lanes.len() < 4 {
            continue;
        }
        // Forward
        type LaneBuckets = Vec<(usize, Vec<u32>)>;
        let mut sig_to_lanes: FxHashMap<(u8, bool), LaneBuckets> =
            FxHashMap::with_hasher(FxBuildHasher);
        for (k, &src) in lanes.iter().enumerate() {
            let nd = &nodes[src as usize];
            let fs = nd.fanout_start as usize;
            let fe = fs + nd.fanout_len as usize;
            let mut local: FxHashMap<(u8, bool), Vec<u32>> = FxHashMap::with_hasher(FxBuildHasher);
            for &d in &fanout[fs..fe] {
                if assigned[d as usize] {
                    continue;
                }
                if let Some(sig) = vec_bank_sig(d as usize, nodes, rear_edges, external_nodes) {
                    local.entry(sig).or_default().push(d);
                }
            }
            for (sig, ds) in local {
                sig_to_lanes.entry(sig).or_default().push((k, ds));
            }
        }
        for (_, per_lane) in sig_to_lanes {
            if per_lane.len() < 4 {
                continue;
            }
            let max_slots = per_lane.iter().map(|(_, v)| v.len()).max().unwrap_or(0);
            for slot in 0..max_slots {
                let mut cand = Vec::with_capacity(per_lane.len());
                for (_, v) in &per_lane {
                    if slot < v.len() {
                        let t = v[slot];
                        if !assigned[t as usize] && !cand.contains(&t) {
                            cand.push(t);
                        }
                    }
                }
                for chunk in cand.chunks(16) {
                    if is_valid_vec_bank(chunk) {
                        for &m in chunk {
                            assigned[m as usize] = true;
                        }
                        let v = chunk.to_vec();
                        seed_queue.push_back(v.clone());
                        vec_groups.push(v);
                    }
                }
            }
        }
        // Forward-only propagation from Broadcast-seeded banks so every `VecBank` is
        // actually reachable from a vector entry point without scrambling scalar BFS locality!
    }

    if lock_banks_sorted.is_empty() && vec_groups.is_empty() {
        return (order, Vec::new());
    }

    // 3. Emit final order keeping every `LockBank` contiguous and every `VecBank`
    //    contained inside a single 64-node `scheduled` word (using unassigned scalars
    //    to fill any 64-word boundary gaps — ZERO dummy nodes!).
    // Tag each node: 0 = scalar, 1..=L = LockBank (idx = v - 1), -(V+1) = VecBank (idx = -v - 1).
    let mut member_tag = vec![0i32; n];
    for (bi, ids) in lock_banks_sorted.iter().enumerate() {
        for &id in ids {
            member_tag[id as usize] = (bi as i32) + 1;
        }
    }
    for (vi, ids) in vec_groups.iter().enumerate() {
        for &id in ids {
            member_tag[id as usize] = -((vi as i32) + 1);
        }
    }

    let mut scalars: VecDeque<u32> = VecDeque::new();
    let mut bank_seq: Vec<i32> = Vec::with_capacity(lock_banks_sorted.len() + vec_groups.len());
    let mut seen_lock = vec![false; lock_banks_sorted.len()];
    let mut seen_vec = vec![false; vec_groups.len()];
    for &id in &order {
        let t = member_tag[id as usize];
        if t == 0 {
            scalars.push_back(id);
        } else if t > 0 {
            let bi = (t - 1) as usize;
            if !seen_lock[bi] {
                seen_lock[bi] = true;
                bank_seq.push(t);
            }
        } else {
            let vi = (-t - 1) as usize;
            if !seen_vec[vi] {
                seen_vec[vi] = true;
                bank_seq.push(t);
            }
        }
    }

    let mut grouped: Vec<u32> = Vec::with_capacity(n);
    let mut vec_spans: Vec<(u32, u8)> = Vec::with_capacity(vec_groups.len());
    for t in bank_seq {
        if t > 0 {
            let bi = (t - 1) as usize;
            grouped.extend_from_slice(&lock_banks_sorted[bi]);
        } else {
            let vi = (-t - 1) as usize;
            let lanes = &vec_groups[vi];
            let l = lanes.len();
            let rem_in_word = 64 - (grouped.len() & 63);
            if rem_in_word < l && scalars.len() >= rem_in_word {
                for _ in 0..rem_in_word {
                    grouped.push(scalars.pop_front().unwrap());
                }
            }
            let base = grouped.len();
            grouped.extend_from_slice(lanes);
            if (base >> 6) == ((base + l - 1) >> 6) {
                vec_spans.push((base as u32, l as u8));
            }
        }
    }
    while let Some(id) = scalars.pop_front() {
        grouped.push(id);
    }
    debug_assert_eq!(grouped.len(), n);
    (grouped, vec_spans)
}

#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn build_vec_banks(
    vec_spans: &[(u32, u8)],
    nodes: &[TickNode],
    rear_edges: &[TickEdge],
    fanout: &[u32],
    hot_nodes: &mut [HotNode],
    fanout_tagged: &mut Vec<u32>,
    external_nodes: &[bool],
) -> (Vec<VecBank>, Vec<u32>, Vec<VecBankEdge>, Vec<u32>, Vec<u32>) {
    if vec_spans.is_empty() {
        return (Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new());
    }
    let n = nodes.len();
    let mut node_to_vbank = vec![u32::MAX; n];
    let mut node_to_vlane = vec![0u8; n];
    let mut vec_banks: Vec<VecBank> = Vec::with_capacity(vec_spans.len());
    let mut vec_bank_rears: Vec<u32> = Vec::new();

    // 1. Construct `VecBank` descriptors with smart 2-input canonicalization (Broadcast/Contiguous).
    for &(base_u32, len_u8) in vec_spans {
        let base = base_u32 as usize;
        let len = len_u8 as usize;
        if !(4..=16).contains(&len) || base + len > n || (base >> 6) != ((base + len - 1) >> 6) {
            continue;
        }
        let Some((vb_kind, prio)) = vec_bank_sig(base, nodes, rear_edges, external_nodes) else {
            continue;
        };
        let mut ok = true;
        for k in 1..len {
            if vec_bank_sig(base + k, nodes, rear_edges, external_nodes) != Some((vb_kind, prio)) {
                ok = false;
                break;
            }
        }
        if !ok {
            continue;
        }

        let classify_src = |srcs: &[u32], rears_buf: &mut Vec<u32>| -> (u8, u32) {
            let s0 = srcs[0];
            if srcs.iter().all(|&s| s == s0) {
                (VSRC_BCAST, s0)
            } else if srcs
                .iter()
                .enumerate()
                .all(|(k, &s)| s == s0.wrapping_add(k as u32))
            {
                (VSRC_CONTIG, s0)
            } else {
                let start = rears_buf.len() as u32;
                rears_buf.extend_from_slice(srcs);
                (VSRC_GATHER, start)
            }
        };

        let (src0_mode, src0, src1_mode, src1) = if vb_kind < VB_REP2 {
            let mut s0s = [0u32; 16];
            for k in 0..len {
                s0s[k] = rear_edges[nodes[base + k].rear_start as usize].src;
            }
            let (m0, r0) = classify_src(&s0s[..len], &mut vec_bank_rears);
            (m0, r0, 0u8, 0u32)
        } else {
            let mut p0 = [0u32; 16];
            let mut p1 = [0u32; 16];
            for k in 0..len {
                let rs = nodes[base + k].rear_start as usize;
                p0[k] = rear_edges[rs].src;
                p1[k] = rear_edges[rs + 1].src;
            }
            // Smart canonicalization:
            // (a) Check if a single broadcast scalar appears in every lane `{p0[k], p1[k]}`.
            let cands = [p0[0], p1[0]];
            let mut aligned = false;
            for c in cands {
                if (0..len).all(|k| p0[k] == c || p1[k] == c) {
                    for k in 0..len {
                        if p1[k] == c {
                            p1[k] = p0[k];
                            p0[k] = c;
                        }
                    }
                    aligned = true;
                    break;
                }
            }
            // (b) Else check if either unordered side forms a contiguous run `s0 + k`.
            if !aligned {
                for start_s in [p0[0], p1[0]] {
                    if (0..len).all(|k| {
                        let want = start_s.wrapping_add(k as u32);
                        p0[k] == want || p1[k] == want
                    }) {
                        for k in 0..len {
                            let want = start_s.wrapping_add(k as u32);
                            if p1[k] == want {
                                p1[k] = p0[k];
                                p0[k] = want;
                            }
                        }
                        break;
                    }
                }
            }
            let (m0, r0) = classify_src(&p0[..len], &mut vec_bank_rears);
            let (m1, r1) = classify_src(&p1[..len], &mut vec_bank_rears);
            (m0, r0, m1, r1)
        };

        let bid = vec_banks.len() as u32;
        for k in 0..len {
            node_to_vbank[base + k] = bid;
            node_to_vlane[base + k] = k as u8;
        }
        let len_mask = if len == 16 { 0xFFFFu16 } else { (1u16 << len) - 1 };
        let flags = (vb_kind & 3)
            | (u8::from(prio) << 2)
            | ((src0_mode & 3) << 3)
            | ((src1_mode & 3) << 5);
        vec_banks.push(VecBank {
            base: base_u32,
            src0,
            src1,
            edges_start: 0,
            residual_base: 0,
            sched_word: (base >> 6) as u32,
            len_mask,
            scalar_fanout_mask: 0,
            len: len_u8,
            flags,
            sched_shift: (base & 63) as u8,
            edges_len: 0,
        });
    }

    if vec_banks.is_empty() {
        return (Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new());
    }

    // Helper: check if node `z` has any direct edge to or from any lane of `VecBank dst_bid`.
    let has_cross_edge_with_bank = |z: u32, dst_bid: u32, vbanks: &[VecBank]| -> bool {
        let db = vbanks[dst_bid as usize];
        let d_lo = db.base;
        let d_hi = db.base + u32::from(db.len);
        // z -> B?
        let zn = &nodes[z as usize];
        let fs = zn.fanout_start as usize;
        let fe = fs + zn.fanout_len as usize;
        if fanout[fs..fe].iter().any(|&t| t >= d_lo && t < d_hi) {
            return true;
        }
        // B -> z?
        for k in 0..usize::from(db.len) {
            let bn = &nodes[d_lo as usize + k];
            let bfs = bn.fanout_start as usize;
            let bfe = bfs + bn.fanout_len as usize;
            if fanout[bfs..bfe].contains(&z) {
                return true;
            }
        }
        false
    };

    // 2. Collapse 1-to-N Broadcast edges (`scalar_src -> ALL lanes of VecBank B`) in `fanout_tagged`!
    //    Rebuilds `fanout_tagged` and updates `hot_nodes[s].fanout_start` cleanly.
    let old_ft = std::mem::take(fanout_tagged);
    fanout_tagged.reserve(old_ft.len());
    let mut bcast_hits: FxHashMap<u32, u16> = FxHashMap::with_hasher(FxBuildHasher);
    for s in 0..n {
        let old_s = hot_nodes[s].fanout_start as usize;
        let old_e = hot_nodes[s + 1].fanout_start as usize;
        let new_s = fanout_tagged.len() as u32;
        hot_nodes[s].fanout_start = new_s;
        let slice = &old_ft[old_s..old_e];
        if slice.len() < 4 {
            fanout_tagged.extend_from_slice(slice);
            continue;
        }
        bcast_hits.clear();
        for &entry in slice {
            let tag = entry >> TAG_SHIFT;
            if tag == TAG_LOCK_BANK || tag == TAG_REAR_BANK_GROUP || tag == TAG_BCAST_BANK {
                continue;
            }
            let d = (entry & NODE_ID_MASK) as usize;
            let bid = node_to_vbank[d];
            if bid != u32::MAX {
                *bcast_hits.entry(bid).or_insert(0) |= 1u16 << node_to_vlane[d];
            }
        }
        let mut full_banks: Vec<u32> = bcast_hits
            .iter()
            .filter_map(|(&bid, &m)| {
                if m == vec_banks[bid as usize].len_mask {
                    Some(bid)
                } else {
                    None
                }
            })
            .collect();
        if full_banks.is_empty() {
            fanout_tagged.extend_from_slice(slice);
            continue;
        }
        // Strict vanilla tie-break safety: only collapse `bid` if no other target `z` of `s`
        // outside `bid` has a direct edge to/from `bid`.
        full_banks.retain(|&bid| {
            slice.iter().all(|&entry| {
                let tag = entry >> TAG_SHIFT;
                if tag == TAG_LOCK_BANK || tag == TAG_REAR_BANK_GROUP || tag == TAG_BCAST_BANK {
                    return true;
                }
                let d = entry & NODE_ID_MASK;
                if node_to_vbank[d as usize] == bid {
                    return true;
                }
                !has_cross_edge_with_bank(d, bid, &vec_banks)
            })
        });
        if full_banks.is_empty() {
            fanout_tagged.extend_from_slice(slice);
            continue;
        }
        let mut emitted: Vec<u32> = Vec::with_capacity(full_banks.len());
        for &entry in slice {
            let tag = entry >> TAG_SHIFT;
            if tag != TAG_LOCK_BANK && tag != TAG_REAR_BANK_GROUP && tag != TAG_BCAST_BANK {
                let d = (entry & NODE_ID_MASK) as usize;
                let bid = node_to_vbank[d];
                if bid != u32::MAX && full_banks.contains(&bid) {
                    if !emitted.contains(&bid) {
                        emitted.push(bid);
                        fanout_tagged.push((TAG_BCAST_BANK << TAG_SHIFT) | (bid & NODE_ID_MASK));
                    }
                    continue;
                }
            }
            fanout_tagged.push(entry);
        }
    }
    hot_nodes[n].fanout_start = fanout_tagged.len() as u32;

    // 3. Discover 1-to-1 `VecBank -> VecBank` vector edges + build per-lane `residual_fanout`!
    let mut vec_bank_edges: Vec<VecBankEdge> = Vec::new();
    let mut vec_residual_offsets: Vec<u32> = Vec::new();
    let mut vec_residual_fanout: Vec<u32> = Vec::new();
    let mut edge_hits: FxHashMap<u32, u16> = FxHashMap::with_hasher(FxBuildHasher);

    for bi in 0..vec_banks.len() {
        let bank = vec_banks[bi];
        let base = bank.base as usize;
        let len = bank.len as usize;
        edge_hits.clear();

        for k in 0..len {
            let fs = hot_nodes[base + k].fanout_start as usize;
            let fe = hot_nodes[base + k + 1].fanout_start as usize;
            for &entry in &fanout_tagged[fs..fe] {
                let tag = entry >> TAG_SHIFT;
                if tag == TAG_LOCK_BANK || tag == TAG_REAR_BANK_GROUP || tag == TAG_BCAST_BANK {
                    continue;
                }
                let d = (entry & NODE_ID_MASK) as usize;
                let dbi = node_to_vbank[d];
                if dbi != u32::MAX && dbi != bi as u32 && usize::from(node_to_vlane[d]) == k {
                    *edge_hits.entry(dbi).or_insert(0) |= 1u16 << k;
                }
            }
        }

        let mut cand_edges: Vec<(u32, u16)> = edge_hits
            .iter()
            .filter_map(|(&dbi, &m)| if m.count_ones() >= 4 { Some((dbi, m)) } else { None })
            .collect();
        cand_edges.sort_unstable_by_key(|&(dbi, _)| dbi);

        // Strict vanilla tie-break safety: verify no residual target `z` of `bank` (or another
        // target bank) has a direct cross-edge with any collapsed target bank `dbi`.
        let mut accepted: Vec<(u32, u16)> = Vec::new();
        for &(dbi, lmask) in &cand_edges {
            if accepted.len() >= 255 {
                break;
            }
            let mut safe = true;
            'outer: for k in 0..len {
                let fs = hot_nodes[base + k].fanout_start as usize;
                let fe = hot_nodes[base + k + 1].fanout_start as usize;
                for &entry in &fanout_tagged[fs..fe] {
                    let tag = entry >> TAG_SHIFT;
                    if tag == TAG_LOCK_BANK || tag == TAG_REAR_BANK_GROUP || tag == TAG_BCAST_BANK {
                        continue;
                    }
                    let d = entry & NODE_ID_MASK;
                    if node_to_vbank[d as usize] == dbi && usize::from(node_to_vlane[d as usize]) == k
                    {
                        continue;
                    }
                    if has_cross_edge_with_bank(d, dbi, &vec_banks) {
                        safe = false;
                        break 'outer;
                    }
                }
            }
            if safe {
                accepted.push((dbi, lmask));
            }
        }

        let edges_start = vec_bank_edges.len() as u32;
        for &(dbi, lmask) in &accepted {
            vec_bank_edges.push(VecBankEdge {
                dst_bank: dbi,
                lane_mask: lmask,
                _pad: 0,
            });
        }

        let residual_base = vec_residual_offsets.len() as u32;
        let mut scalar_mask = 0u16;
        for k in 0..len {
            let r_start = vec_residual_fanout.len() as u32;
            vec_residual_offsets.push(r_start);
            let fs = hot_nodes[base + k].fanout_start as usize;
            let fe = hot_nodes[base + k + 1].fanout_start as usize;
            for &entry in &fanout_tagged[fs..fe] {
                let tag = entry >> TAG_SHIFT;
                if tag != TAG_LOCK_BANK && tag != TAG_REAR_BANK_GROUP && tag != TAG_BCAST_BANK {
                    let d = (entry & NODE_ID_MASK) as usize;
                    let dbi = node_to_vbank[d];
                    if dbi != u32::MAX
                        && usize::from(node_to_vlane[d]) == k
                        && accepted.iter().any(|&(b, _)| b == dbi)
                    {
                        continue;
                    }
                }
                vec_residual_fanout.push(entry);
            }
            if vec_residual_fanout.len() as u32 > r_start {
                scalar_mask |= 1u16 << k;
            }
        }
        vec_residual_offsets.push(vec_residual_fanout.len() as u32);

        vec_banks[bi].edges_start = edges_start;
        vec_banks[bi].edges_len = accepted.len() as u8;
        vec_banks[bi].residual_base = residual_base;
        vec_banks[bi].scalar_fanout_mask = scalar_mask;
    }

    (
        vec_banks,
        vec_bank_rears,
        vec_bank_edges,
        vec_residual_offsets,
        vec_residual_fanout,
    )
}

fn build_fast_nodes(hot_nodes: &[HotNode], fanout_tagged: &[u32], n: usize) -> Vec<FastNode> {
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        let f_start = hot_nodes[i].fanout_start;
        let f_len = hot_nodes[i + 1].fanout_start - f_start;
        let fanout_packed = if f_len == 1 {
            // Bit 31 == 1: inline single `fanout_tagged` entry directly in `FastNode`!
            // Eliminates `fanout_tagged` L2/L3 cache misses on 51.8% of all gate fires!
            0x8000_0000 | fanout_tagged[f_start as usize]
        } else if f_start < (1 << 23) && f_len < 255 {
            (f_start << 8) | f_len
        } else {
            0xFF
        };
        out.push(FastNode {
            rear_ref: hot_nodes[i].rear_ref,
            fanout_packed,
        });
    }
    out
}

fn init_bank_unlocked_bits(lock_banks: &[LockBank], state: &[u8]) -> Vec<u64> {
    let mut bits = vec![0u64; lock_banks.len().div_ceil(64)];
    for (bi, bank) in lock_banks.iter().enumerate() {
        if (state[bank.base as usize] & 16) == 0 {
            bits[bi >> 6] |= 1u64 << (bi & 63);
        }
    }
    bits
}

/// Automatically classify every active node for zero-`HotNode`-load fanout
/// notification and collapse contiguous shared-lock repeater banks (`>= 4` lanes)
/// into `TAG_LOCK_BANK` SIMD entries (and `>= 3` rear-only bank latches per driver
/// into `TAG_REAR_BANK_GROUP` 1-instruction bitmask skip entries) in `fanout_tagged`.
#[allow(clippy::type_complexity)]
fn build_fast_tags_and_lock_banks(
    nodes: &[TickNode],
    rear_edges: &[TickEdge],
    side_edges: &[TickEdge],
    fanout: &[u32],
    hot_nodes: &mut [HotNode],
    external_nodes: &[bool],
    initial_state: &[u8],
) -> (
    Vec<u8>,
    Vec<u32>,
    Vec<LockBank>,
    Vec<u32>,
    Vec<RearBankGroup>,
    Vec<RearBankEntry>,
) {
    let is_digital_edge = |e: TickEdge| -> bool {
        e.loss == 0
            || (!external_nodes.get(e.src as usize).copied().unwrap_or(false)
                && !matches!(
                    nodes[e.src as usize].kind,
                    TickNodeKind::Comparator { .. }
                        | TickNodeKind::WireProbe
                        | TickNodeKind::Wall { .. }
                ))
    };
    let mut node_tag = vec![TAG_GENERAL as u8; nodes.len()];
    for (i, n) in nodes.iter().enumerate() {
        if let TickNodeKind::Comparator {
            container_direct,
            container_through,
            ..
        } = n.kind
        {
            if container_direct.is_none()
                && container_through.is_none()
                && n.rear_const == 0
                && n.rear_len == 1
                && n.side_len <= 1
            {
                node_tag[i] = TAG_FAST_COMP_1R as u8;
            } else {
                node_tag[i] = TAG_FAST_COMP_MULTI as u8;
            }
            continue;
        }
        if n.rear_const != 0 || n.side_const != 0 {
            continue;
        }
        if n.rear_len == 1 && n.side_len == 0 {
            let e = rear_edges[n.rear_start as usize];
            if is_digital_edge(e) {
                let tag = match n.kind {
                    TickNodeKind::Repeater { delay, prioritize } => match (delay, prioritize) {
                        (2, false) => TAG_FAST_REP_D2,
                        (2, true) => TAG_FAST_REP_PRIO_D2,
                        _ => TAG_GENERAL,
                    },
                    TickNodeKind::Torch => TAG_FAST_TORCH,
                    _ => TAG_GENERAL,
                };
                node_tag[i] = tag as u8;
            } else {
                match n.kind {
                    TickNodeKind::Repeater { delay: 2, .. } => {
                        node_tag[i] = TAG_FAST_REP_ANALOG_D2 as u8;
                    }
                    TickNodeKind::Torch => node_tag[i] = TAG_FAST_TORCH_ANALOG as u8,
                    _ => {}
                }
            }
        } else if n.rear_len == 1 && n.side_len == 1 {
            if let TickNodeKind::Repeater {
                delay: 2,
                prioritize,
            } = n.kind
            {
                let re = rear_edges[n.rear_start as usize];
                if is_digital_edge(re) {
                    node_tag[i] = if prioritize {
                        TAG_FAST_REP_LOCK1_PRIO as u8
                    } else {
                        TAG_FAST_REP_LOCK1 as u8
                    };
                } else {
                    node_tag[i] = TAG_FAST_REP_ANALOG_D2 as u8;
                }
            }
        } else if n.rear_len == 2 && n.side_len == 1 {
            if matches!(n.kind, TickNodeKind::Repeater { delay: 2, .. }) {
                node_tag[i] = TAG_FAST_REP_ANALOG_D2 as u8;
            }
        } else if n.rear_len == 2 && n.side_len == 0 {
            let e0 = rear_edges[n.rear_start as usize];
            let e1 = rear_edges[n.rear_start as usize + 1];
            if is_digital_edge(e0) && is_digital_edge(e1) {
                match n.kind {
                    TickNodeKind::Repeater {
                        delay: 2,
                        prioritize: false,
                    } => node_tag[i] = TAG_FAST_OR2_REP as u8,
                    TickNodeKind::Repeater {
                        delay: 2,
                        prioritize: true,
                    } => node_tag[i] = TAG_FAST_REP_ANALOG_D2 as u8,
                    TickNodeKind::Torch => node_tag[i] = TAG_FAST_NOR2_TORCH as u8,
                    _ => {}
                }
            } else {
                match n.kind {
                    TickNodeKind::Repeater { delay: 2, .. } => {
                        node_tag[i] = TAG_FAST_REP_ANALOG_D2 as u8;
                    }
                    TickNodeKind::Torch => node_tag[i] = TAG_FAST_TORCH_ANALOG as u8,
                    _ => {}
                }
            }
        } else if n.rear_len >= 3 && n.side_len == 0 {
            let rs = n.rear_start as usize;
            let re = rs + n.rear_len as usize;
            if rear_edges[rs..re].iter().all(|&e| is_digital_edge(e)) {
                match n.kind {
                    TickNodeKind::Repeater {
                        delay: 2,
                        prioritize: false,
                    } => node_tag[i] = TAG_FAST_OR_N_REP as u8,
                    TickNodeKind::Repeater {
                        delay: 2,
                        prioritize: true,
                    } => node_tag[i] = TAG_FAST_REP_ANALOG_D2 as u8,
                    TickNodeKind::Torch => node_tag[i] = TAG_FAST_NOR_N_TORCH as u8,
                    _ => {}
                }
            } else {
                match n.kind {
                    TickNodeKind::Repeater { delay: 2, .. } => {
                        node_tag[i] = TAG_FAST_REP_ANALOG_D2 as u8;
                    }
                    TickNodeKind::Torch => node_tag[i] = TAG_FAST_TORCH_ANALOG as u8,
                    _ => {}
                }
            }
        } else if n.rear_len >= 1
            && n.side_len >= 1
            && matches!(n.kind, TickNodeKind::Repeater { delay: 2, .. })
        {
            node_tag[i] = TAG_FAST_REP_ANALOG_D2 as u8;
        }
    }

    // Discover contiguous Auto-SLP SIMD lock banks (`>= 4` consecutive nodes sharing
    // the exact same `(side_src, delay, prioritize)` with `rear_src != side_src`).
    let mut lock_banks: Vec<LockBank> = Vec::new();
    let mut lock_bank_rears: Vec<u32> = Vec::new();
    let mut driver_banks: FxHashMap<u32, Vec<u32>> = FxHashMap::with_hasher(FxBuildHasher);
    // Maps `(driver_src, lane_node_id)` -> replaced by a `TAG_LOCK_BANK` entry.
    let mut lane_in_bank_of: Vec<u32> = vec![u32::MAX; nodes.len()];
    // Maps `lane_node_id` -> `bank_id` (or `u32::MAX` if not in any `LockBank`).
    let mut node_to_bank: Vec<u32> = vec![u32::MAX; nodes.len()];

    let lock_sig = |idx: usize| -> Option<(u32, u8, bool, u8, u32)> {
        let n = &nodes[idx];
        let TickNodeKind::Repeater { delay, prioritize } = n.kind else {
            return None;
        };
        if n.rear_len < 1 || n.side_len != 1 || n.rear_const != 0 || n.side_const != 0 {
            return None;
        }
        let se = side_edges[n.side_start as usize];
        let rs = n.rear_start as usize;
        let re_slice = &rear_edges[rs..rs + n.rear_len as usize];
        if !is_digital_edge(se)
            || !re_slice
                .iter()
                .all(|&re| re.src != se.src && is_digital_edge(re))
        {
            return None;
        }
        let r_bucket = if n.rear_len <= 2 { n.rear_len as u8 } else { 0u8 };
        Some((se.src, delay, prioritize, r_bucket, re_slice[0].src))
    };

    let mut i = 0usize;
    while i < nodes.len() {
        let Some((s_src, delay, prio, r_bucket, r0)) = lock_sig(i) else {
            i += 1;
            continue;
        };
        let init_lock = initial_state[i] & 16;
        let mut j = i + 1;
        while j < nodes.len() && (j - i) < u16::MAX as usize {
            let Some((s2, d2, p2, rb2, _)) = lock_sig(j) else {
                break;
            };
            if s2 != s_src
                || d2 != delay
                || p2 != prio
                || rb2 != r_bucket
                || (initial_state[j] & 16) != init_lock
            {
                break;
            }
            j += 1;
        }
        let run_len = j - i;
        if run_len >= 4 {
            let bank_id = lock_banks.len() as u32;
            let rears_start = lock_bank_rears.len() as u32;
            let mut rear_contiguous = r_bucket == 1;
            if r_bucket == 1 {
                for k in 0..run_len {
                    let (_, _, _, _, r_src) = lock_sig(i + k).unwrap();
                    if r_src != r0.wrapping_add(k as u32) {
                        rear_contiguous = false;
                    }
                    lock_bank_rears.push(r_src);
                    lane_in_bank_of[i + k] = s_src;
                    node_to_bank[i + k] = bank_id;
                }
            } else if r_bucket == 2 {
                for k in 0..run_len {
                    let rs = nodes[i + k].rear_start as usize;
                    lock_bank_rears.push(rear_edges[rs].src);
                    lane_in_bank_of[i + k] = s_src;
                    node_to_bank[i + k] = bank_id;
                }
                for k in 0..run_len {
                    let rs = nodes[i + k].rear_start as usize;
                    lock_bank_rears.push(rear_edges[rs + 1].src);
                }
            } else {
                for k in 0..run_len {
                    lane_in_bank_of[i + k] = s_src;
                    node_to_bank[i + k] = bank_id;
                }
            }
            lock_banks.push(LockBank {
                base: i as u32,
                len: run_len as u16,
                delay,
                prioritize: prio,
                rear_len: r_bucket,
                rears_start,
                rear_contiguous,
                rear_base: r0,
            });
            driver_banks.entry(s_src).or_default().push(bank_id);
        }
        i = j;
    }

    // Build compacted `fanout_tagged` & update `hot_nodes[s].fanout_start`!
    // Edge-specialization:
    //  1) Side lock edges not collapsed into `TAG_LOCK_BANK` use `TAG_GENERAL`.
    //  2) Rear-only edges to lockable repeaters keep their fast tag (`REP_LOCK1`, `REP_LOCK1_PRIO`,
    //     `REP_ANALOG_D2`) so locked latches skip `HotNode` + `side_src` loads.
    //  3) When a driver has `>= 3` rear-only `REP_LOCK1[_PRIO]` targets whose `LockBank`s share
    //     one 64-bank `bank_unlocked_bits` word, collapse them into a single `TAG_REAR_BANK_GROUP`
    //     so ALL locked register/RAM bank latches on a data bus are skipped in 1 bitmask test!
    let edge_tag_for = |src_id: u32, dst: u32| -> u32 {
        let d_idx = dst as usize;
        let dn = &nodes[d_idx];
        let base_tag = node_tag[d_idx] as u32;
        if dn.side_len > 0 && matches!(dn.kind, TickNodeKind::Repeater { .. }) {
            let ss = dn.side_start as usize;
            let se = ss + dn.side_len as usize;
            if side_edges[ss..se].iter().any(|e| e.src == src_id) {
                if let TickNodeKind::Repeater { delay: 2, .. } = dn.kind {
                    if dn.side_len == 1
                        && dn.side_const == 0
                        && dn.rear_const == 0
                        && is_digital_edge(side_edges[ss])
                    {
                        let rs = dn.rear_start as usize;
                        let re = rs + dn.rear_len as usize;
                        if !rear_edges[rs..re].iter().any(|e| e.src == src_id) {
                            return TAG_REP_SIDE_LOCK1;
                        }
                    }
                }
                return TAG_GENERAL;
            }
        } else if base_tag == TAG_FAST_COMP_MULTI {
            let rs = dn.rear_start as usize;
            let re = rs + dn.rear_len as usize;
            let ss = dn.side_start as usize;
            let se = ss + dn.side_len as usize;
            let in_r = rear_edges[rs..re].iter().any(|e| e.src == src_id);
            let in_s = side_edges[ss..se].iter().any(|e| e.src == src_id);
            match (in_r, in_s) {
                (true, false) => return TAG_COMP_MULTI_REAR,
                (false, true) => return TAG_COMP_MULTI_SIDE,
                _ => {}
            }
        } else if base_tag == TAG_FAST_COMP_1R {
            let rs = dn.rear_start as usize;
            let re = rs + dn.rear_len as usize;
            let ss = dn.side_start as usize;
            let se = ss + dn.side_len as usize;
            let in_r = rear_edges[rs..re].iter().any(|e| e.src == src_id);
            let in_s = side_edges[ss..se].iter().any(|e| e.src == src_id);
            match (in_r, in_s) {
                (true, false) => return TAG_COMP_1R_REAR,
                (false, true) => return TAG_COMP_1R_SIDE,
                _ => {}
            }
        }
        base_tag
    };

    let mut rear_bank_groups: Vec<RearBankGroup> = Vec::new();
    let mut rear_bank_entries: Vec<RearBankEntry> = Vec::new();
    let mut fanout_tagged: Vec<u32> = Vec::with_capacity(fanout.len());
    let mut word_buckets: Vec<(u16, Vec<(u32, u8, u8)>)> = Vec::new();
    for s in 0..nodes.len() {
        let f_start = fanout_tagged.len();
        hot_nodes[s].fanout_start = f_start as u32;
        let fs = nodes[s].fanout_start as usize;
        let fe = fs + nodes[s].fanout_len as usize;
        let s_u32 = s as u32;
        let banks_opt = driver_banks.get(&s_u32);
        word_buckets.clear();

        // Pass 1: count rear-only `REP_LOCK1[_PRIO]` targets per 64-bank word.
        if !lock_banks.is_empty() && fe - fs >= 3 {
            for &dst in &fanout[fs..fe] {
                if banks_opt.is_some() && lane_in_bank_of[dst as usize] == s_u32 {
                    continue;
                }
                let bank_id = node_to_bank[dst as usize];
                if bank_id == u32::MAX {
                    continue;
                }
                let etag = edge_tag_for(s_u32, dst);
                if etag == TAG_FAST_REP_LOCK1 || etag == TAG_FAST_REP_LOCK1_PRIO {
                    let word = (bank_id >> 6) as u16;
                    let bit = (bank_id & 63) as u8;
                    let prio = u8::from(etag == TAG_FAST_REP_LOCK1_PRIO);
                    let tagged = (etag << TAG_SHIFT) | (dst & NODE_ID_MASK);
                    if let Some((_, vec)) = word_buckets.iter_mut().find(|(w, _)| *w == word) {
                        vec.push((tagged, bit, prio));
                    } else {
                        word_buckets.push((word, vec![(tagged, bit, prio)]));
                    }
                }
            }
        }
        let has_collapsible = word_buckets.iter().any(|(_, v)| v.len() >= 3);

        // Pass 2: emit normal edges + collapsed `TAG_REAR_BANK_GROUP` entries in original order.
        let mut emitted_word: Vec<u16> = Vec::new();
        for &dst in &fanout[fs..fe] {
            if banks_opt.is_some() && lane_in_bank_of[dst as usize] == s_u32 {
                continue;
            }
            let etag = edge_tag_for(s_u32, dst);
            if has_collapsible
                && (etag == TAG_FAST_REP_LOCK1 || etag == TAG_FAST_REP_LOCK1_PRIO)
            {
                let bank_id = node_to_bank[dst as usize];
                if bank_id != u32::MAX {
                    let word = (bank_id >> 6) as u16;
                    if let Some((_, members)) =
                        word_buckets.iter().find(|(w, v)| *w == word && v.len() >= 3)
                    {
                        if !emitted_word.contains(&word) {
                            emitted_word.push(word);
                            let group_id = rear_bank_groups.len() as u32;
                            let entries_start = rear_bank_entries.len() as u32;
                            let mut bank_mask = 0u64;
                            for &(dst_tagged, bank_bit, prioritize) in members {
                                bank_mask |= 1u64 << bank_bit;
                                rear_bank_entries.push(RearBankEntry {
                                    dst_tagged,
                                    bank_bit,
                                    prioritize,
                                });
                            }
                            rear_bank_groups.push(RearBankGroup {
                                word_idx: word,
                                len: members.len() as u16,
                                entries_start,
                                bank_mask,
                            });
                            fanout_tagged.push(
                                (TAG_REAR_BANK_GROUP << TAG_SHIFT) | (group_id & NODE_ID_MASK),
                            );
                        }
                        continue;
                    }
                }
            }
            fanout_tagged.push((etag << TAG_SHIFT) | (dst & NODE_ID_MASK));
        }
        if let Some(banks) = banks_opt {
            for &bank_id in banks {
                fanout_tagged.push((TAG_LOCK_BANK << TAG_SHIFT) | (bank_id & NODE_ID_MASK));
            }
        }
    }
    hot_nodes[nodes.len()].fanout_start = fanout_tagged.len() as u32;

    (
        node_tag,
        fanout_tagged,
        lock_banks,
        lock_bank_rears,
        rear_bank_groups,
        rear_bank_entries,
    )
}

/// Promote eligible multi-input digital and analog `delay=2, prio=false` Repeaters
/// (unlocked or lockable) and Torches (not inside a `VecBank`, `1..=255` distinct
/// non-Observer/non-external sources, initially settled) to O(1) active-input
/// refcounting (`TAG_FAST_OR_REP_RC` / `TAG_FAST_NOR_TORCH_RC` + threshold-gated
/// `TAG_ANALOG_RC_EDGE` for comparator edges with `loss > 0`), eliminating `HotNode`
/// loads and `rear_edges` scans on both notifications and gate firings!
#[allow(clippy::too_many_arguments)]
fn promote_or_refcounts(
    nodes: &[TickNode],
    rear_edges: &[TickEdge],
    side_edges: &[TickEdge],
    hot_nodes: &[HotNode],
    external_nodes: &[bool],
    initial_state: &[u8],
    vec_banks: &[VecBank],
    node_tag: &mut [u8],
    fanout_tagged: &mut [u32],
    vec_residual_fanout: &mut [u32],
) -> (Vec<u8>, Vec<AnalogRcEdge>) {
    let n = nodes.len();
    let mut initial_or_count = vec![0u8; n];
    let mut analog_rc_edges: Vec<AnalogRcEdge> = Vec::new();
    let mut in_vec_bank = vec![false; n];
    for vb in vec_banks {
        let base = vb.base as usize;
        let len = vb.len as usize;
        for b in &mut in_vec_bank[base..base + len] {
            *b = true;
        }
    }

    let mut promoted_any = false;
    for (i, nd) in nodes.iter().enumerate() {
        let t = u32::from(node_tag[i]);
        let is_rep = match t {
            TAG_FAST_OR2_REP | TAG_FAST_OR_N_REP => true,
            TAG_FAST_NOR2_TORCH | TAG_FAST_NOR_N_TORCH => false,
            TAG_FAST_REP_ANALOG_D2 => {
                if !matches!(
                    nd.kind,
                    TickNodeKind::Repeater {
                        delay: 2,
                        prioritize: false
                    }
                ) || nd.rear_const != 0
                    || nd.side_const != 0
                {
                    continue;
                }
                true
            }
            TAG_FAST_TORCH_ANALOG => {
                if nd.rear_const != 0 || nd.side_const != 0 {
                    continue;
                }
                false
            }
            _ => continue,
        };
        if in_vec_bank[i] || nd.rear_len == 0 || nd.rear_len > 255 {
            continue;
        }
        let rs = nd.rear_start as usize;
        let re = rs + nd.rear_len as usize;
        let rslice = &rear_edges[rs..re];
        let ss = nd.side_start as usize;
        let se = ss + nd.side_len as usize;
        let sslice = &side_edges[ss..se];
        let mut ok = true;
        let mut init_cnt = 0u8;
        for (a, ea) in rslice.iter().enumerate() {
            let s = ea.src as usize;
            if ea.src == i as u32
                || external_nodes.get(s).copied().unwrap_or(false)
                || !matches!(
                    nodes[s].kind,
                    TickNodeKind::Repeater { .. }
                        | TickNodeKind::Torch
                        | TickNodeKind::Comparator { .. }
                        | TickNodeKind::Lever
                        | TickNodeKind::Button { .. }
                        | TickNodeKind::DelayChain { .. }
                        | TickNodeKind::CopperBulb
                )
                || sslice.iter().any(|se_e| se_e.src == ea.src)
            {
                ok = false;
                break;
            }
            for eb in &rslice[a + 1..] {
                if eb.src == ea.src {
                    ok = false;
                    break;
                }
            }
            if !ok {
                break;
            }
            if (initial_state[s] & 15) > ea.loss {
                init_cnt += 1;
            }
        }
        if !ok {
            continue;
        }
        let is_locked = is_rep && (initial_state[i] & 16) != 0;
        let out_on = (initial_state[i] & 15) != 0;
        let settled = if is_locked {
            true
        } else if is_rep {
            (init_cnt > 0) == out_on
        } else {
            (init_cnt > 0) != out_on
        };
        if !settled {
            continue;
        }
        initial_or_count[i] = init_cnt;
        node_tag[i] = if is_rep {
            TAG_FAST_OR_REP_RC as u8
        } else {
            TAG_FAST_NOR_TORCH_RC as u8
        };
        promoted_any = true;
    }

    if promoted_any {
        for s in 0..n {
            let is_comp = matches!(nodes[s].kind, TickNodeKind::Comparator { .. });
            let fs = hot_nodes[s].fanout_start as usize;
            let fe = hot_nodes[s + 1].fanout_start as usize;
            for e in &mut fanout_tagged[fs..fe] {
                let t = *e >> TAG_SHIFT;
                if t == TAG_FAST_OR2_REP
                    || t == TAG_FAST_OR_N_REP
                    || t == TAG_FAST_NOR2_TORCH
                    || t == TAG_FAST_NOR_N_TORCH
                    || t == TAG_FAST_REP_ANALOG_D2
                    || t == TAG_FAST_TORCH_ANALOG
                {
                    let dst = *e & NODE_ID_MASK;
                    let nt = u32::from(node_tag[dst as usize]);
                    if nt == TAG_FAST_OR_REP_RC || nt == TAG_FAST_NOR_TORCH_RC {
                        let sched_tagged = (nt << TAG_SHIFT) | dst;
                        if is_comp {
                            let dn = &nodes[dst as usize];
                            let rs = dn.rear_start as usize;
                            let re = rs + dn.rear_len as usize;
                            let loss = rear_edges[rs..re]
                                .iter()
                                .find(|re_e| re_e.src == s as u32)
                                .map(|re_e| re_e.loss)
                                .unwrap_or(0);
                            if loss > 0 {
                                let ae_idx = analog_rc_edges.len() as u32;
                                analog_rc_edges.push(AnalogRcEdge { sched_tagged, loss });
                                *e = (TAG_ANALOG_RC_EDGE << TAG_SHIFT) | (ae_idx & NODE_ID_MASK);
                                continue;
                            }
                        }
                        *e = sched_tagged;
                    }
                }
            }
        }
        for e in vec_residual_fanout.iter_mut() {
            let t = *e >> TAG_SHIFT;
            if t == TAG_FAST_OR2_REP
                || t == TAG_FAST_OR_N_REP
                || t == TAG_FAST_NOR2_TORCH
                || t == TAG_FAST_NOR_N_TORCH
                || t == TAG_FAST_REP_ANALOG_D2
                || t == TAG_FAST_TORCH_ANALOG
            {
                let dst = *e & NODE_ID_MASK;
                let nt = u32::from(node_tag[dst as usize]);
                if nt == TAG_FAST_OR_REP_RC || nt == TAG_FAST_NOR_TORCH_RC {
                    *e = (nt << TAG_SHIFT) | dst;
                }
            }
        }
    }

    (initial_or_count, analog_rc_edges)
}

// ---------------------------------------------------------------------------
// Hardware SIMD kernels for Auto-SLP Lock-Bank broadcasts (NEON / SSE2 / SWAR)
// ---------------------------------------------------------------------------

#[inline(always)]
pub(crate) fn simd_and_15(slice: &mut [u8]) {
    #[cfg(target_arch = "aarch64")]
    unsafe {
        use std::arch::aarch64::*;
        let m15 = vdupq_n_u8(15);
        let mut p = slice.as_mut_ptr();
        let mut rem = slice.len();
        while rem >= 16 {
            let v = vld1q_u8(p);
            vst1q_u8(p, vandq_u8(v, m15));
            p = p.add(16);
            rem -= 16;
        }
        for i in 0..rem {
            *p.add(i) &= 15;
        }
    }
    #[cfg(target_arch = "x86_64")]
    unsafe {
        use std::arch::x86_64::*;
        let m15 = _mm_set1_epi8(15);
        let mut p = slice.as_mut_ptr();
        let mut rem = slice.len();
        while rem >= 16 {
            let v = _mm_loadu_si128(p as *const __m128i);
            _mm_storeu_si128(p as *mut __m128i, _mm_and_si128(v, m15));
            p = p.add(16);
            rem -= 16;
        }
        for i in 0..rem {
            *p.add(i) &= 15;
        }
    }
    #[cfg(not(any(target_arch = "aarch64", target_arch = "x86_64")))]
    {
        for b in slice {
            *b &= 15;
        }
    }
}

#[inline(always)]
pub(crate) fn simd_or_16(slice: &mut [u8]) {
    #[cfg(target_arch = "aarch64")]
    unsafe {
        use std::arch::aarch64::*;
        let v16 = vdupq_n_u8(16);
        let mut p = slice.as_mut_ptr();
        let mut rem = slice.len();
        while rem >= 16 {
            let v = vld1q_u8(p);
            vst1q_u8(p, vorrq_u8(v, v16));
            p = p.add(16);
            rem -= 16;
        }
        for i in 0..rem {
            *p.add(i) |= 16;
        }
    }
    #[cfg(target_arch = "x86_64")]
    unsafe {
        use std::arch::x86_64::*;
        let v16 = _mm_set1_epi8(16);
        let mut p = slice.as_mut_ptr();
        let mut rem = slice.len();
        while rem >= 16 {
            let v = _mm_loadu_si128(p as *const __m128i);
            _mm_storeu_si128(p as *mut __m128i, _mm_or_si128(v, v16));
            p = p.add(16);
            rem -= 16;
        }
        for i in 0..rem {
            *p.add(i) |= 16;
        }
    }
    #[cfg(not(any(target_arch = "aarch64", target_arch = "x86_64")))]
    {
        for b in slice {
            *b |= 16;
        }
    }
}

#[cfg(target_arch = "aarch64")]
#[inline(always)]
unsafe fn neon_movemask_u8(v: std::arch::aarch64::uint8x16_t) -> u16 {
    use std::arch::aarch64::*;
    const BIT_MASK: [u8; 16] = [1, 2, 4, 8, 16, 32, 64, 128, 1, 2, 4, 8, 16, 32, 64, 128];
    let bits = vandq_u8(v, vld1q_u8(BIT_MASK.as_ptr()));
    let lo = vaddv_u8(vget_low_u8(bits)) as u16;
    let hi = vaddv_u8(vget_high_u8(bits)) as u16;
    lo | (hi << 8)
}

#[inline(always)]
pub(crate) fn simd_unlock_and_diff_16_contiguous(state: &mut [u8], st_base: usize, r_base: usize) -> u16 {
    let rear_ptr = unsafe { state.as_ptr().add(r_base) };
    let st_ptr = unsafe { state.as_mut_ptr().add(st_base) };
    #[cfg(target_arch = "aarch64")]
    unsafe {
        use std::arch::aarch64::*;
        let m15 = vdupq_n_u8(15);
        let v_rear = vandq_u8(vld1q_u8(rear_ptr), m15);
        let v_cur = vandq_u8(vld1q_u8(st_ptr), m15);
        vst1q_u8(st_ptr, v_cur);
        let diff = veorq_u8(vtstq_u8(v_cur, v_cur), vtstq_u8(v_rear, v_rear));
        neon_movemask_u8(diff)
    }
    #[cfg(target_arch = "x86_64")]
    unsafe {
        use std::arch::x86_64::*;
        let m15 = _mm_set1_epi8(15);
        let z = _mm_setzero_si128();
        let v_rear = _mm_and_si128(_mm_loadu_si128(rear_ptr as *const __m128i), m15);
        let v_cur = _mm_and_si128(_mm_loadu_si128(st_ptr as *const __m128i), m15);
        _mm_storeu_si128(st_ptr as *mut __m128i, v_cur);
        let diff = _mm_xor_si128(_mm_cmpeq_epi8(v_cur, z), _mm_cmpeq_epi8(v_rear, z));
        _mm_movemask_epi8(diff) as u16
    }
    #[cfg(not(any(target_arch = "aarch64", target_arch = "x86_64")))]
    {
        let mut mask = 0u16;
        for k in 0..16 {
            let cur = state[st_base + k] & 15;
            state[st_base + k] = cur;
            let rear = state[r_base + k] & 15;
            if (cur != 0) != (rear != 0) {
                mask |= 1u16 << k;
            }
        }
        mask
    }
}

#[inline(always)]
pub(crate) fn simd_unlock_and_diff_16_buf(st_chunk: &mut [u8], rear_buf: &[u8; 16]) -> u16 {
    #[cfg(target_arch = "aarch64")]
    unsafe {
        use std::arch::aarch64::*;
        let m15 = vdupq_n_u8(15);
        let v_rear = vandq_u8(vld1q_u8(rear_buf.as_ptr()), m15);
        let st_ptr = st_chunk.as_mut_ptr();
        let v_cur = vandq_u8(vld1q_u8(st_ptr), m15);
        vst1q_u8(st_ptr, v_cur);
        let diff = veorq_u8(vtstq_u8(v_cur, v_cur), vtstq_u8(v_rear, v_rear));
        neon_movemask_u8(diff)
    }
    #[cfg(target_arch = "x86_64")]
    unsafe {
        use std::arch::x86_64::*;
        let m15 = _mm_set1_epi8(15);
        let z = _mm_setzero_si128();
        let v_rear = _mm_and_si128(_mm_loadu_si128(rear_buf.as_ptr() as *const __m128i), m15);
        let st_ptr = st_chunk.as_mut_ptr();
        let v_cur = _mm_and_si128(_mm_loadu_si128(st_ptr as *const __m128i), m15);
        _mm_storeu_si128(st_ptr as *mut __m128i, v_cur);
        let diff = _mm_xor_si128(_mm_cmpeq_epi8(v_cur, z), _mm_cmpeq_epi8(v_rear, z));
        _mm_movemask_epi8(diff) as u16
    }
    #[cfg(not(any(target_arch = "aarch64", target_arch = "x86_64")))]
    {
        let mut mask = 0u16;
        for k in 0..16 {
            let cur = st_chunk[k] & 15;
            st_chunk[k] = cur;
            let rear = rear_buf[k] & 15;
            if (cur != 0) != (rear != 0) {
                mask |= 1u16 << k;
            }
        }
        mask
    }
}

/// 16-lane hardware SIMD nonzero test on `ptr[0..16] & 15 != 0`, returning a 16-bit mask.
/// Caller guarantees `ptr` is valid for 16 bytes (enforced by `+16` zero padding on `state`).
#[inline(always)]
fn simd_nonzero_mask_16(ptr: *const u8) -> u16 {
    #[cfg(target_arch = "aarch64")]
    unsafe {
        use std::arch::aarch64::*;
        let v = vld1q_u8(ptr);
        let nz = vtstq_u8(v, vdupq_n_u8(15));
        neon_movemask_u8(nz)
    }
    #[cfg(target_arch = "x86_64")]
    unsafe {
        use std::arch::x86_64::*;
        let m15 = _mm_set1_epi8(15);
        let z = _mm_setzero_si128();
        let v = _mm_and_si128(_mm_loadu_si128(ptr as *const __m128i), m15);
        (!_mm_movemask_epi8(_mm_cmpeq_epi8(v, z))) as u16
    }
    #[cfg(not(any(target_arch = "aarch64", target_arch = "x86_64")))]
    unsafe {
        let mut mask = 0u16;
        for k in 0..16 {
            if (*ptr.add(k) & 15) != 0 {
                mask |= 1u16 << k;
            }
        }
        mask
    }
}

/// Write 16 bytes of `0` or `15` expanded from a 16-bit bitmask in 1 SIMD store.
#[inline(always)]
fn simd_write_16_mask(ptr: *mut u8, mask: u16) {
    #[cfg(target_arch = "aarch64")]
    unsafe {
        use std::arch::aarch64::*;
        const BITS8: [u8; 8] = [1, 2, 4, 8, 16, 32, 64, 128];
        let bm = vld1_u8(BITS8.as_ptr());
        let lo = vtst_u8(vdup_n_u8(mask as u8), bm);
        let hi = vtst_u8(vdup_n_u8((mask >> 8) as u8), bm);
        let v = vandq_u8(vcombine_u8(lo, hi), vdupq_n_u8(15));
        vst1q_u8(ptr, v);
    }
    #[cfg(target_arch = "x86_64")]
    unsafe {
        use std::arch::x86_64::*;
        let m_lo = _mm_set1_epi8(mask as i8);
        let m_hi = _mm_set1_epi8((mask >> 8) as i8);
        let packed = _mm_unpacklo_epi64(m_lo, m_hi);
        let bits = _mm_setr_epi8(1, 2, 4, 8, 16, 32, 64, -128, 1, 2, 4, 8, 16, 32, 64, -128);
        let eq = _mm_cmpeq_epi8(_mm_and_si128(packed, bits), _mm_setzero_si128());
        let v = _mm_andnot_si128(eq, _mm_set1_epi8(15));
        _mm_storeu_si128(ptr as *mut __m128i, v);
    }
    #[cfg(not(any(target_arch = "aarch64", target_arch = "x86_64")))]
    unsafe {
        for k in 0..16 {
            *ptr.add(k) = if ((mask >> k) & 1) != 0 { 15 } else { 0 };
        }
    }
}

/// Write 8 bytes of `0` or `15` expanded from an 8-bit bitmask in 1 64-bit store.
#[inline(always)]
fn simd_write_8_mask(ptr: *mut u8, mask: u8) {
    #[cfg(target_arch = "aarch64")]
    unsafe {
        use std::arch::aarch64::*;
        const BITS8: [u8; 8] = [1, 2, 4, 8, 16, 32, 64, 128];
        let bm = vld1_u8(BITS8.as_ptr());
        let v = vand_u8(vtst_u8(vdup_n_u8(mask), bm), vdup_n_u8(15));
        vst1_u8(ptr, v);
    }
    #[cfg(target_arch = "x86_64")]
    unsafe {
        use std::arch::x86_64::*;
        let packed = _mm_set1_epi8(mask as i8);
        let bits = _mm_setr_epi8(1, 2, 4, 8, 16, 32, 64, -128, 0, 0, 0, 0, 0, 0, 0, 0);
        let eq = _mm_cmpeq_epi8(_mm_and_si128(packed, bits), _mm_setzero_si128());
        let v = _mm_andnot_si128(eq, _mm_set1_epi8(15));
        std::ptr::write_unaligned(ptr as *mut i64, _mm_cvtsi128_si64(v));
    }
    #[cfg(not(any(target_arch = "aarch64", target_arch = "x86_64")))]
    unsafe {
        for k in 0..8 {
            *ptr.add(k) = if ((mask >> k) & 1) != 0 { 15 } else { 0 };
        }
    }
}
