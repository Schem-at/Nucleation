//! Profile-guided native Cranelift JIT compiler for [`TickGraph`].
//!
//! Compiles the hot active working set (`0..K`, typically after
//! [`TickGraph::optimize_hot_layout`]) directly into compact L1-I-cache-resident
//! native ARM64 / x86_64 machine code via `cranelift-jit`, eliminating:
//! - `HotNode` and `fanout_tagged` CSR memory loads (all source IDs, fanout
//!   targets, container analog levels, delays, and priorities are baked into
//!   machine-code immediates),
//! - `match tag` jump tables in both gate firing and fanout notification,
//! - comparator `containers` HashMap lookups and `eval_rear`/`eval_side` loops,
//! - Rust `Vec::push` and per-tick FFI overhead via a native Cranelift outer
//!   tick-wheel loop (`tg_run_ticks`) driving a flat fixed-stride 128-bucket
//!   timing wheel and 5 shared 12-instruction Cranelift scheduling helpers,
//! - C-ABI callbacks for collapsed [`TickNodeKind::DelayChain`]s and Auto-SLP
//!   SIMD [`LockBank`]s via inline Cranelift IR (`types::I8X16` vector ops),
//! - cold-gate fallback cliffs above `DEFAULT_MAX_JIT_NODES` via tiered lazy
//!   hot-chunk promotion into arena-backed native `JITModule`s.
//!
//! Preserves 100.0000% tick-for-tick exactness with `mc-tick` on every circuit,
//! including static-geometry blocks (`CopperBulb`, `NoteBlock`, `Trapdoor` /
//! `FenceGate`, static `Observer`, and observed `redstone_wire` probes).

use std::mem::{offset_of, size_of};
use std::time::Instant;

use cranelift_codegen::ir::condcodes::IntCC;
use cranelift_codegen::ir::{
    types, AbiParam, Block, InstBuilder, JumpTableData, MemFlags, UserFuncName, Value,
};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext};
use cranelift_jit::{ArenaMemoryProvider, JITBuilder, JITModule};
use cranelift_module::{default_libcall_names, FuncId, Linkage, Module};
use mc_tick::components::{MAX_RECENT_TOGGLES, TORCH_BURNOUT_WINDOW};
use mc_tick::{Pos, Simulation, TickPriority};

use crate::tick_graph::{
    simd_or_16, simd_unlock_and_diff_16_buf, simd_unlock_and_diff_16_contiguous, DelayChainState,
    GateRef, SyncStateCache, TickEdge, TickGraph, TickNode, TickNodeKind, TorchLog, EXT_COPPER_BULB,
    EXT_NOTE_BLOCK, EXT_OBSERVER, EXT_TRAPDOOR, EXT_WALL, EXT_WIRE_PROBE, KIND_BUTTON,
    KIND_COMPARATOR, KIND_DELAY_CHAIN, KIND_EXT, KIND_LAMP, KIND_LEVER, KIND_REPEATER, KIND_TORCH,
    LAMP_REQUEUED, META_CHAIN_INVERT_BIT, META_CHAIN_TAIL_TORCH_BIT, META_PRIO_BIT, NODE_ID_MASK,
    PRIO_EXTREMELY_HIGH, PRIO_HIGH, PRIO_NORMAL, PRIO_VERY_HIGH, TAG_ANALOG_RC_EDGE,
    TAG_BCAST_BANK, TAG_LOCK_BANK, TAG_REAR_BANK_GROUP, TAG_SHIFT, WHEEL_MASK, WHEEL_SIZE,
};
use crate::CompileError;

/// Number of hottest gates (`0..INLINE_LIMIT`) dispatched directly inside `fire_batch`
/// with zero function-call overhead across the entire priority bucket.
const INLINE_LIMIT: usize = 512;
/// Number of gates per out-of-line native chunk function for gates `>= INLINE_LIMIT`.
const CHUNK_SIZE: usize = 256;
/// Initial capacity per `(slot, prio)` bucket in the flat 128-bucket timing wheel.
const INIT_BUCKET_CAP: usize = 512;
const NUM_BUCKETS: usize = WHEEL_SIZE * 4;
/// Number of cold gate fires in a 256-gate chunk before lazy native JIT promotion
/// for pure `NativeTickGraph` (`2.0` fires/gate average — skips 1-shot cold waves
/// while immediately promoting any repeatedly active or oscillating chunk).
const HOT_CHUNK_THRESHOLD: u32 = 512;
/// Higher promotion threshold when `HybridTickGraph` runs with `track_fired`,
/// avoiding JIT compile pauses during short interactive bursts on huge circuits.
const HOT_CHUNK_THRESHOLD_HYBRID: u32 = 2_048;
/// Upper cap on lazily promoted 256-gate chunks (~65K extra native gates).
const MAX_LAZY_CHUNKS: usize = 256;
/// Maximum inline 0-tick cascade recursion depth in Cranelift IR.
const MAX_INLINE_NOTIFY_DEPTH: usize = 3;
/// Maximum `LockBank` lane count emitted inline with `I8X16` Cranelift IR.
const MAX_INLINE_LOCK_BANK_LANES: usize = 64;

type FireBatchFn = unsafe extern "C" fn(*mut JitCtx, *const u32, u32);
type RunTicksFn = unsafe extern "C" fn(*mut JitCtx, u64);

/// Flat ABI context shared between Rust driver and Cranelift native machine code.
#[repr(C)]
struct JitCtx {
    state: *mut u8,
    scheduled: *mut u64,
    wheel_data: *mut u32,
    wheel_len: *mut u32,
    prio_mask: *mut u8,
    wheel_mask: u32,
    bucket_cap: u32,
    tick: u64,
    total_updates: u64,
    slot_d2: u32,
    has_pending_promote: u32,
    host: *mut NativeHost,
    chunks: *const usize,
    chains: *mut DelayChainState,
    wall_luts: *const u8,
    wall_obs_maps: *const u8,
    outport_nodes: *const u32,
    outport_last: *const u8,
    outport_count: u32,
    torch_log: *mut TorchLog,
    burnout_until: *mut u64,
}

/// Heap-pinned runtime storage owned by [`NativeTickGraph`] and accessed by
/// both native Cranelift code and cold/SIMD/DelayChain runtime callbacks.
struct NativeHost {
    graph: TickGraph,
    wheel_data: Vec<u32>,
    /// Old `wheel_data` allocations kept alive until the active `tg_run_ticks` /
    /// `tg_fire_batch` call returns so zero-copy bucket slices can never dangle.
    retired_wheels: Vec<Vec<u32>>,
    wheel_len: [u32; NUM_BUCKETS],
    prio_mask: [u8; WHEEL_SIZE],
    bucket_cap: usize,
    inline_limit: usize,
    cold_chunk_fires: Vec<u32>,
    chunk_queued_or_compiled: Vec<bool>,
    pending_promote_chunks: Vec<u32>,
    lazy_chunks_promoted: usize,
    hot_chunk_threshold: u32,
    /// Watched static->dynamic out-port node IDs & last observed state bytes
    /// checked inline inside native Cranelift `tg_run_ticks` (~1ns/port/tick).
    outport_nodes: Vec<u32>,
    outport_last: Vec<u8>,
}

impl NativeHost {
    #[inline(always)]
    fn schedule_flat(&mut self, ctx: &mut JitCtx, id: u32, delay: u64, prio: usize) {
        let idx = id as usize;
        let word = unsafe { self.graph.scheduled.get_unchecked_mut(idx >> 6) };
        let bit = 1u64 << (idx & 63);
        if (*word & bit) != 0 {
            return;
        }
        *word |= bit;
        let slot = ((ctx.tick + delay) as usize) & WHEEL_MASK;
        let bucket = (slot << 2) | prio;
        let len = self.wheel_len[bucket] as usize;
        if len >= self.bucket_cap {
            self.grow_wheel(ctx);
        }
        let base = bucket * self.bucket_cap;
        unsafe {
            *self.wheel_data.get_unchecked_mut(base + len) = id;
        }
        self.wheel_len[bucket] = (len + 1) as u32;
        self.prio_mask[slot] |= 1u8 << prio;
        ctx.wheel_mask |= 1u32 << slot;
    }

    /// [`TickGraph::torch_held_back`] on this wheel.
    fn torch_held_back(&mut self, ctx: &mut JitCtx, id: u32) -> bool {
        let again = self.graph.torch_held_back(id as usize, ctx.tick);
        if let Some(ticks @ 1..) = again {
            self.schedule_flat(ctx, id, ticks, PRIO_NORMAL);
        }
        again.is_some()
    }

    /// [`TickGraph::torch_burns_out`] on this wheel.
    fn torch_burns_out(&mut self, ctx: &mut JitCtx, id: u32) {
        let ticks = self.graph.torch_burns_out(id as usize, ctx.tick);
        if ticks > 0 {
            self.schedule_flat(ctx, id, ticks, PRIO_NORMAL);
        }
    }

    #[cold]
    #[inline(never)]
    fn grow_wheel(&mut self, ctx: &mut JitCtx) {
        let old_cap = self.bucket_cap;
        let new_cap = (old_cap * 2).max(64);
        let mut new_data = vec![0u32; NUM_BUCKETS * new_cap];
        for b in 0..NUM_BUCKETS {
            let len = self.wheel_len[b] as usize;
            if len > 0 {
                let src = b * old_cap;
                let dst = b * new_cap;
                new_data[dst..dst + len].copy_from_slice(&self.wheel_data[src..src + len]);
            }
        }
        let old = std::mem::replace(&mut self.wheel_data, new_data);
        self.retired_wheels.push(old);
        self.bucket_cap = new_cap;
        ctx.wheel_data = self.wheel_data.as_mut_ptr();
        ctx.bucket_cap = new_cap as u32;
    }

    fn notify_lock_bank(&mut self, ctx: &mut JitCtx, bank_id: u32, locked: bool) {
        let bank = unsafe { *self.graph.topo.lock_banks.get_unchecked(bank_id as usize) };
        let base = bank.base as usize;
        let len = bank.len as usize;
        if locked {
            simd_or_16(&mut self.graph.state[base..base + len]);
            return;
        }
        let delay = u64::from(bank.delay);
        let rears_start = bank.rears_start as usize;
        if bank.rear_len == 0 {
            crate::tick_graph::simd_and_15(&mut self.graph.state[base..base + len]);
            for k in 0..len {
                let d_idx = base + k;
                if !self.graph.is_scheduled(d_idx) {
                    let cur_on = unsafe { *self.graph.state.get_unchecked(d_idx) } != 0;
                    let hn = unsafe { *self.graph.topo.hot_nodes.get_unchecked(d_idx) };
                    if self.graph.eval_rear_bool(d_idx, &hn) != cur_on {
                        let prio = if bank.prioritize {
                            PRIO_EXTREMELY_HIGH
                        } else if cur_on {
                            PRIO_VERY_HIGH
                        } else {
                            PRIO_HIGH
                        };
                        self.schedule_flat(ctx, d_idx as u32, delay, prio);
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
                        simd_unlock_and_diff_16_contiguous(&mut self.graph.state, st_base, r_base)
                    } else {
                        let mut rear_buf = [0u8; 16];
                        let rears = unsafe {
                            self.graph
                                .topo
                                .lock_bank_rears
                                .get_unchecked(rears_start + offset..rears_start + offset + 16)
                        };
                        for k in 0..16 {
                            rear_buf[k] =
                                unsafe { *self.graph.state.get_unchecked(rears[k] as usize) };
                        }
                        simd_unlock_and_diff_16_buf(
                            &mut self.graph.state[st_base..st_base + 16],
                            &rear_buf,
                        )
                    }
                } else {
                    let mut rear_buf = [0u8; 16];
                    let r0s = unsafe {
                        self.graph
                            .topo
                            .lock_bank_rears
                            .get_unchecked(rears_start + offset..rears_start + offset + 16)
                    };
                    let r1s = unsafe {
                        self.graph.topo.lock_bank_rears.get_unchecked(
                            rears_start + len + offset..rears_start + len + offset + 16,
                        )
                    };
                    for k in 0..16 {
                        rear_buf[k] = unsafe {
                            *self.graph.state.get_unchecked(r0s[k] as usize)
                                | *self.graph.state.get_unchecked(r1s[k] as usize)
                        };
                    }
                    simd_unlock_and_diff_16_buf(
                        &mut self.graph.state[st_base..st_base + 16],
                        &rear_buf,
                    )
                }
            } else {
                let mut mask = 0u16;
                for k in 0..chunk_len {
                    let d_idx = st_base + k;
                    let cur_out = unsafe { *self.graph.state.get_unchecked(d_idx) } & 15;
                    unsafe {
                        *self.graph.state.get_unchecked_mut(d_idx) = cur_out;
                    }
                    let rear_on = if bank.rear_len == 1 {
                        let r_idx = if bank.rear_contiguous {
                            bank.rear_base as usize + offset + k
                        } else {
                            unsafe {
                                *self
                                    .graph
                                    .topo
                                    .lock_bank_rears
                                    .get_unchecked(rears_start + offset + k)
                                    as usize
                            }
                        };
                        (unsafe { *self.graph.state.get_unchecked(r_idx) } & 15) != 0
                    } else {
                        let r0 = unsafe {
                            *self
                                .graph
                                .topo
                                .lock_bank_rears
                                .get_unchecked(rears_start + offset + k)
                                as usize
                        };
                        let r1 = unsafe {
                            *self
                                .graph
                                .topo
                                .lock_bank_rears
                                .get_unchecked(rears_start + len + offset + k)
                                as usize
                        };
                        ((unsafe {
                            *self.graph.state.get_unchecked(r0)
                                | *self.graph.state.get_unchecked(r1)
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
                if !self.graph.is_scheduled(d_idx) {
                    let cur_on = unsafe { *self.graph.state.get_unchecked(d_idx) } != 0;
                    let prio = if bank.prioritize {
                        PRIO_EXTREMELY_HIGH
                    } else if cur_on {
                        PRIO_VERY_HIGH
                    } else {
                        PRIO_HIGH
                    };
                    self.schedule_flat(ctx, d_idx as u32, delay, prio);
                }
            }
            offset += chunk_len;
        }
    }

    fn notify_fanout_generic(&mut self, ctx: &mut JitCtx, src: u32, src_on: bool) {
        self.notify_fanout_generic_ext(ctx, src, src_on, true);
    }

    fn notify_fanout_generic_ext(
        &mut self,
        ctx: &mut JitCtx,
        src: u32,
        src_on: bool,
        shape_changed: bool,
    ) {
        let s_idx = src as usize;
        let f_start =
            unsafe { self.graph.topo.hot_nodes.get_unchecked(s_idx).fanout_start } as usize;
        let f_end =
            unsafe { self.graph.topo.hot_nodes.get_unchecked(s_idx + 1).fanout_start } as usize;
        for pos in f_start..f_end {
            let entry = unsafe { *self.graph.topo.fanout_tagged.get_unchecked(pos) };
            let tag = entry >> TAG_SHIFT;
            let dst = entry & NODE_ID_MASK;
            if tag == TAG_LOCK_BANK {
                self.notify_lock_bank(ctx, dst, src_on);
            } else if tag == TAG_REAR_BANK_GROUP {
                let g = unsafe { *self.graph.topo.rear_bank_groups.get_unchecked(dst as usize) };
                let start = g.entries_start as usize;
                let end = start + usize::from(g.len);
                let want_st = if src_on { 0u8 } else { 15u8 };
                for i in start..end {
                    let e = unsafe { *self.graph.topo.rear_bank_entries.get_unchecked(i) };
                    let d_idx = (e.dst_tagged & NODE_ID_MASK) as usize;
                    if unsafe { *self.graph.state.get_unchecked(d_idx) } == want_st {
                        let prio = if e.prioritize != 0 {
                            PRIO_EXTREMELY_HIGH
                        } else if src_on {
                            PRIO_HIGH
                        } else {
                            PRIO_VERY_HIGH
                        };
                        self.schedule_flat(ctx, d_idx as u32, 2, prio);
                    }
                }
            } else if tag == TAG_BCAST_BANK {
                let b = unsafe { *self.graph.topo.vec_banks.get_unchecked(dst as usize) };
                for k in 0..u32::from(b.len) {
                    self.notify_one_generic_ext(ctx, b.base + k, shape_changed);
                }
            } else if tag == TAG_ANALOG_RC_EDGE {
                let ae = unsafe { *self.graph.topo.analog_rc_edges.get_unchecked(dst as usize) };
                self.notify_one_generic_ext(ctx, ae.sched_tagged & NODE_ID_MASK, shape_changed);
            } else {
                self.notify_one_generic_ext(ctx, dst, shape_changed);
            }
        }
    }

    fn notify_observer_watchers_generic(&mut self, ctx: &mut JitCtx, src: u32) {
        let s_idx = src as usize;
        let f_start =
            unsafe { self.graph.topo.hot_nodes.get_unchecked(s_idx).fanout_start } as usize;
        let f_end =
            unsafe { self.graph.topo.hot_nodes.get_unchecked(s_idx + 1).fanout_start } as usize;
        for pos in f_start..f_end {
            let entry = unsafe { *self.graph.topo.fanout_tagged.get_unchecked(pos) };
            let tag = entry >> TAG_SHIFT;
            if tag == TAG_LOCK_BANK
                || tag == TAG_REAR_BANK_GROUP
                || tag == TAG_BCAST_BANK
                || tag == TAG_ANALOG_RC_EDGE
            {
                continue;
            }
            let dst = entry & NODE_ID_MASK;
            let m = unsafe { self.graph.topo.hot_nodes.get_unchecked(dst as usize).meta };
            if (m & 7) == KIND_EXT
                && ((m >> 3) & 7) == EXT_OBSERVER
                && unsafe { *self.graph.state.get_unchecked(dst as usize) } == 0
            {
                self.schedule_flat(ctx, dst, 2, PRIO_NORMAL);
            }
        }
    }

    fn notify_one_generic(&mut self, ctx: &mut JitCtx, id: u32) {
        self.notify_one_generic_ext(ctx, id, true);
    }

    fn notify_one_generic_ext(&mut self, ctx: &mut JitCtx, id: u32, shape_changed: bool) {
        let idx = id as usize;
        let hn = unsafe { *self.graph.topo.hot_nodes.get_unchecked(idx) };
        let m = hn.meta;
        match m & 7 {
            KIND_REPEATER => {
                let st = unsafe { *self.graph.state.get_unchecked(idx) };
                let powered = (st & 15) != 0;
                if (m >> 24) != 0 || ((m >> 12) & 15) != 0 {
                    let locked = self.graph.eval_side(idx, &hn) > 0;
                    unsafe {
                        *self.graph.state.get_unchecked_mut(idx) =
                            (st & 15) | (u8::from(locked) << 4);
                    }
                    if locked {
                        return;
                    }
                }
                if self.graph.is_scheduled(idx) {
                    return;
                }
                let should_power = self.graph.eval_rear(idx, &hn) > 0;
                if should_power != powered {
                    let prio = if (m & META_PRIO_BIT) != 0 {
                        PRIO_EXTREMELY_HIGH
                    } else if powered {
                        PRIO_VERY_HIGH
                    } else {
                        PRIO_HIGH
                    };
                    let delay = (((m >> 6) & 3) + 1) * 2;
                    self.schedule_flat(ctx, id, u64::from(delay), prio);
                }
            }
            KIND_TORCH => {
                if self.graph.is_scheduled(idx) {
                    return;
                }
                let lit = (unsafe { *self.graph.state.get_unchecked(idx) } & 15) != 0;
                let powered = self.graph.eval_rear(idx, &hn) > 0;
                if lit == powered {
                    self.schedule_flat(ctx, id, 2, PRIO_NORMAL);
                }
            }
            KIND_COMPARATOR => {
                if self.graph.is_scheduled(idx) {
                    return;
                }
                let want = self.graph.comparator_target(idx, &hn);
                let cur = unsafe { *self.graph.state.get_unchecked(idx) } & 15;
                if want != cur {
                    let prio = if (m & META_PRIO_BIT) != 0 {
                        PRIO_HIGH
                    } else {
                        PRIO_NORMAL
                    };
                    self.schedule_flat(ctx, id, 2, prio);
                }
            }
            KIND_LAMP => {
                let lit = (unsafe { *self.graph.state.get_unchecked(idx) } & 15) != 0;
                let sig = self.graph.eval_rear(idx, &hn) > 0;
                if sig && !lit {
                    unsafe {
                        *self.graph.state.get_unchecked_mut(idx) = 15;
                    }
                    ctx.total_updates += 1;
                    self.notify_fanout_generic(ctx, id, true);
                } else if !sig && lit && self.graph.lamp_requeue(idx, ctx.tick) {
                    self.schedule_flat(ctx, id, 4, PRIO_NORMAL);
                }
            }
            KIND_DELAY_CHAIN => {
                let src = (hn.rear_ref >> 4) as usize;
                let src_on = (unsafe { *self.graph.state.get_unchecked(src) } & 15) != 0;
                let c_idx = hn.side_ref as usize;
                let total_delay = ((m >> 8) & 63) as u64;
                let tail_on = src_on ^ ((m & META_CHAIN_INVERT_BIT) != 0);
                let bit = u8::from(tail_on);
                let ch = unsafe { self.graph.chains.get_unchecked_mut(c_idx) };
                if bit != ch.last_in {
                    ch.last_in = bit;
                    let was_empty = ch.head == ch.tail;
                    let due = ctx.tick + total_delay;
                    ch.ring[(ch.tail & 15) as usize] =
                        (((due as u16) & 0x7FFF) << 1) | u16::from(bit);
                    ch.tail = ch.tail.wrapping_add(1);
                    if was_empty {
                        let prio = if (m & META_CHAIN_TAIL_TORCH_BIT) != 0 {
                            PRIO_NORMAL
                        } else if (m & META_PRIO_BIT) != 0 {
                            PRIO_EXTREMELY_HIGH
                        } else if tail_on {
                            PRIO_HIGH
                        } else {
                            PRIO_VERY_HIGH
                        };
                        self.schedule_flat(ctx, id, total_delay, prio);
                    }
                }
            }
            KIND_EXT => match (m >> 3) & 7 {
                EXT_COPPER_BULB => {
                    let st = unsafe { *self.graph.state.get_unchecked(idx) };
                    let old_powered = (st & 16) != 0;
                    let new_powered = self.graph.eval_rear(idx, &hn) > 0;
                    if new_powered != old_powered {
                        let old_lit = (st & 15) != 0;
                        let new_lit = if new_powered { !old_lit } else { old_lit };
                        unsafe {
                            *self.graph.state.get_unchecked_mut(idx) =
                                (if new_lit { 15 } else { 0 }) | (u8::from(new_powered) << 4);
                        }
                        ctx.total_updates += 1;
                        self.notify_fanout_generic(ctx, id, new_lit);
                    }
                }
                EXT_NOTE_BLOCK => {
                    let old_powered = (unsafe { *self.graph.state.get_unchecked(idx) } & 15) != 0;
                    let new_powered = self.graph.eval_rear(idx, &hn) > 0;
                    if new_powered != old_powered {
                        unsafe {
                            *self.graph.state.get_unchecked_mut(idx) =
                                if new_powered { 15 } else { 0 };
                        }
                        ctx.total_updates += 1;
                        self.notify_fanout_generic(ctx, id, new_powered);
                    }
                }
                EXT_TRAPDOOR => {
                    let old_powered = (unsafe { *self.graph.state.get_unchecked(idx) } & 15) != 0;
                    let new_powered = self.graph.eval_rear(idx, &hn) > 0;
                    if new_powered != old_powered {
                        unsafe {
                            *self.graph.state.get_unchecked_mut(idx) =
                                if new_powered { 15 | 16 } else { 0 };
                        }
                        ctx.total_updates += 1;
                        self.notify_fanout_generic(ctx, id, new_powered);
                    }
                }
                EXT_OBSERVER => {
                    if shape_changed && unsafe { *self.graph.state.get_unchecked(idx) } == 0 {
                        self.schedule_flat(ctx, id, 2, PRIO_NORMAL);
                    }
                }
                EXT_WIRE_PROBE => {
                    let old_p = unsafe { *self.graph.state.get_unchecked(idx) } & 15;
                    let new_p = self.graph.eval_rear(idx, &hn);
                    if new_p != old_p {
                        unsafe {
                            *self.graph.state.get_unchecked_mut(idx) = new_p;
                        }
                        self.notify_fanout_generic(ctx, id, new_p > 0);
                    }
                }
                EXT_WALL => {
                    self.notify_wall_generic(ctx, id, hn.side_ref);
                }
                _ => {}
            },
            _ => {}
        }
    }

    fn notify_wall_generic(&mut self, ctx: &mut JitCtx, id: u32, wall_idx: u32) {
        let idx = id as usize;
        let rs = self.graph.topo.nodes[idx].rear_start as usize;
        let (new_s, old_s) = {
            let spec = &self.graph.topo.wall_nodes[wall_idx as usize];
            let mut lut_idx = 0usize;
            for (k, &mode) in spec.input_radices.iter().enumerate() {
                let src = self.graph.topo.rear_edges[rs + k].src as usize;
                let sv = unsafe { *self.graph.state.get_unchecked(src) };
                let (digit, radix) = match mode {
                    0 => (usize::from((sv & 15) != 0), 2usize),
                    1 => (usize::from((sv & 16) != 0), 2usize),
                    r => (usize::from(sv), usize::from(r)),
                };
                lut_idx = lut_idx * radix + digit;
            }
            let new_s = self.graph.topo.wall_luts[spec.lut_start as usize + lut_idx];
            let old_s = unsafe { *self.graph.state.get_unchecked(idx) };
            (new_s, old_s)
        };
        if new_s == old_s {
            return;
        }
        unsafe {
            *self.graph.state.get_unchecked_mut(idx) = new_s;
        }
        ctx.total_updates += 1;

        let f_start =
            unsafe { self.graph.topo.hot_nodes.get_unchecked(idx).fanout_start } as usize;
        let f_end =
            unsafe { self.graph.topo.hot_nodes.get_unchecked(idx + 1).fanout_start } as usize;
        for pos in f_start..f_end {
            let entry = unsafe { *self.graph.topo.fanout_tagged.get_unchecked(pos) };
            let dst = entry & NODE_ID_MASK;
            let d_idx = dst as usize;
            let m = unsafe { self.graph.topo.hot_nodes.get_unchecked(d_idx).meta };
            if (m & 7) == KIND_EXT && ((m >> 3) & 7) == EXT_OBSERVER {
                let obs_changed = self.graph.topo.wall_nodes[wall_idx as usize]
                    .obs_filters
                    .iter()
                    .find(|&&(oid, _)| oid == dst)
                    .is_none_or(|&(_, map_start)| {
                        let base = map_start as usize;
                        self.graph.topo.wall_obs_maps[base + usize::from(new_s)]
                            != self.graph.topo.wall_obs_maps[base + usize::from(old_s)]
                    });
                if obs_changed && unsafe { *self.graph.state.get_unchecked(d_idx) } == 0 {
                    self.schedule_flat(ctx, dst, 2, PRIO_NORMAL);
                }
            } else {
                self.notify_one_generic_ext(ctx, dst, true);
            }
        }
    }

    fn fire_one_generic(&mut self, ctx: &mut JitCtx, id: u32) {
        let idx = id as usize;
        let hn = unsafe { *self.graph.topo.hot_nodes.get_unchecked(idx) };
        let m = hn.meta;
        match m & 7 {
            KIND_REPEATER => {
                let st = unsafe { *self.graph.state.get_unchecked(idx) };
                if (st & 16) != 0 {
                    return;
                }
                let powered = (st & 15) != 0;
                let should_on = self.graph.eval_rear(idx, &hn) > 0;
                if powered && !should_on {
                    unsafe {
                        *self.graph.state.get_unchecked_mut(idx) = st & !15;
                    }
                    ctx.total_updates += 1;
                    self.notify_fanout_generic(ctx, id, false);
                } else if !powered {
                    unsafe {
                        *self.graph.state.get_unchecked_mut(idx) = (st & !15) | 15;
                    }
                    ctx.total_updates += 1;
                    if !should_on {
                        let delay = (((m >> 6) & 3) + 1) * 2;
                        self.schedule_flat(ctx, id, u64::from(delay), PRIO_VERY_HIGH);
                    }
                    self.notify_fanout_generic(ctx, id, true);
                }
            }
            KIND_TORCH => {
                let lit = self.graph.state[idx] != 0;
                if !lit && ctx.tick <= self.graph.burnout_until && self.torch_held_back(ctx, id) {
                    return;
                }
                let powered = self.graph.eval_rear(idx, &hn) > 0;
                if lit == powered {
                    self.graph.state[idx] = if powered { 0 } else { 15 };
                    ctx.total_updates += 1;
                    if powered && self.graph.torch_went_dark(idx, ctx.tick) {
                        self.torch_burns_out(ctx, id);
                    }
                    self.notify_fanout_generic(ctx, id, !powered);
                }
            }
            KIND_COMPARATOR => {
                let want = self.graph.comparator_target(idx, &hn);
                let cur = unsafe { *self.graph.state.get_unchecked(idx) } & 15;
                if want != cur {
                    unsafe {
                        *self.graph.state.get_unchecked_mut(idx) = want;
                    }
                    ctx.total_updates += 1;
                    let powered_changed = (want > 0) != (cur > 0);
                    self.notify_fanout_generic_ext(ctx, id, want > 0, powered_changed);
                }
            }
            KIND_LAMP => {
                if self.graph.fire_lamp(idx, &hn) {
                    ctx.total_updates += 1;
                    self.notify_fanout_generic(ctx, id, false);
                }
            }
            KIND_BUTTON => {
                if (unsafe { *self.graph.state.get_unchecked(idx) } & 15) != 0 {
                    unsafe {
                        *self.graph.state.get_unchecked_mut(idx) = 0;
                    }
                    ctx.total_updates += 1;
                    self.notify_fanout_generic(ctx, id, false);
                }
            }
            KIND_DELAY_CHAIN => {
                let c_idx = hn.side_ref as usize;
                let ch = unsafe { self.graph.chains.get_unchecked_mut(c_idx) };
                if ch.head != ch.tail {
                    let item = ch.ring[(ch.head & 15) as usize];
                    ch.head = ch.head.wrapping_add(1);
                    let next_on = (item & 1) != 0;
                    unsafe {
                        *self.graph.state.get_unchecked_mut(idx) = if next_on { 15 } else { 0 };
                    }
                    ctx.total_updates += 1;
                    let next = (ch.head != ch.tail).then(|| ch.ring[(ch.head & 15) as usize]);
                    // Re-arm only after telling the readers, see `TickGraph::fire_delay_chain`.
                    self.notify_fanout_generic(ctx, id, next_on);
                    if let Some(next_item) = next {
                        let next_due15 = next_item >> 1;
                        let next_bit = (next_item & 1) != 0;
                        let prio = if (m & META_CHAIN_TAIL_TORCH_BIT) != 0 {
                            PRIO_NORMAL
                        } else if (m & META_PRIO_BIT) != 0 {
                            PRIO_EXTREMELY_HIGH
                        } else if next_bit {
                            PRIO_HIGH
                        } else {
                            PRIO_VERY_HIGH
                        };
                        let rem =
                            ((next_due15.wrapping_sub(ctx.tick as u16)) & 0x7FFF).max(1) as u64;
                        self.schedule_flat(ctx, id, rem, prio);
                    }
                }
            }
            KIND_EXT if ((m >> 3) & 7) == EXT_OBSERVER => {
                let powered = (unsafe { *self.graph.state.get_unchecked(idx) } & 15) != 0;
                if powered {
                    unsafe {
                        *self.graph.state.get_unchecked_mut(idx) = 0;
                    }
                    ctx.total_updates += 1;
                    self.notify_fanout_generic(ctx, id, false);
                } else {
                    unsafe {
                        *self.graph.state.get_unchecked_mut(idx) = 15;
                    }
                    ctx.total_updates += 1;
                    self.notify_observer_watchers_generic(ctx, id);
                    self.schedule_flat(ctx, id, 2, PRIO_NORMAL);
                    self.notify_fanout_generic_ext(ctx, id, true, false);
                }
            }
            _ => {}
        }
    }

    #[inline]
    fn record_cold_fire(&mut self, ctx: &mut JitCtx, id: u32) {
        let idx = id as usize;
        if idx < self.inline_limit {
            return;
        }
        let c_idx = (idx - self.inline_limit) >> 8;
        if c_idx >= self.cold_chunk_fires.len() || self.chunk_queued_or_compiled[c_idx] {
            return;
        }
        let cnt = self.cold_chunk_fires[c_idx].saturating_add(1);
        self.cold_chunk_fires[c_idx] = cnt;
        if cnt >= self.hot_chunk_threshold
            && self.lazy_chunks_promoted + self.pending_promote_chunks.len() < MAX_LAZY_CHUNKS
        {
            self.chunk_queued_or_compiled[c_idx] = true;
            self.pending_promote_chunks.push(c_idx as u32);
            ctx.has_pending_promote = 1;
        }
    }
}

unsafe extern "C" fn host_cold_fire(ctx: *mut JitCtx, id: u32) {
    let ctx_ref = &mut *ctx;
    let host = &mut *ctx_ref.host;
    host.fire_one_generic(ctx_ref, id);
    host.record_cold_fire(ctx_ref, id);
}

unsafe extern "C" fn host_cold_notify(ctx: *mut JitCtx, dst: u32) {
    let ctx_ref = &mut *ctx;
    let host = &mut *ctx_ref.host;
    host.notify_one_generic(ctx_ref, dst);
}

unsafe extern "C" fn host_torch_held_back(ctx: *mut JitCtx, id: u32) -> u32 {
    let ctx_ref = &mut *ctx;
    let host = &mut *ctx_ref.host;
    u32::from(host.torch_held_back(ctx_ref, id))
}

unsafe extern "C" fn host_torch_burns_out(ctx: *mut JitCtx, id: u32) {
    let ctx_ref = &mut *ctx;
    let host = &mut *ctx_ref.host;
    host.torch_burns_out(ctx_ref, id);
}

unsafe extern "C" fn host_cold_fanout(ctx: *mut JitCtx, src: u32, src_on: u32) {
    let ctx_ref = &mut *ctx;
    let host = &mut *ctx_ref.host;
    host.notify_fanout_generic(ctx_ref, src, src_on != 0);
}

unsafe extern "C" fn host_lock_bank(ctx: *mut JitCtx, bank_id: u32, locked: u32) {
    let ctx_ref = &mut *ctx;
    let host = &mut *ctx_ref.host;
    host.notify_lock_bank(ctx_ref, bank_id, locked != 0);
}

unsafe extern "C" fn host_push_overflow(ctx: *mut JitCtx, dst: u32, bucket: u32) {
    let ctx_ref = &mut *ctx;
    let host = &mut *ctx_ref.host;
    let b = bucket as usize;
    let len = host.wheel_len[b] as usize;
    if len >= host.bucket_cap {
        host.grow_wheel(ctx_ref);
    }
    let base = b * host.bucket_cap;
    *host.wheel_data.get_unchecked_mut(base + len) = dst;
    host.wheel_len[b] = (len + 1) as u32;
    let slot = b >> 2;
    let prio = b & 3;
    host.prio_mask[slot] |= 1u8 << prio;
    ctx_ref.wheel_mask |= 1u32 << slot;
}

/// Cranelift native JIT runtime wrapping a compiled [`TickGraph`].
pub struct NativeTickGraph {
    host: Box<NativeHost>,
    due_scratch: Vec<u32>,
    track_fired: bool,
    fired_nodes: Vec<u32>,
    sync_cache: SyncStateCache,
    tick: u64,
    wheel_mask: u32,
    total_updates: u64,
    fire_batch_fn: FireBatchFn,
    run_ticks_fn: RunTicksFn,
    /// Fixed-length table covering ALL chunks `inline_limit..n`. Uncompiled cold
    /// chunks hold `0`; lazily promoted chunks store their native function pointer.
    chunk_fns: Vec<usize>,
    jit_nodes_compiled: usize,
    code_bytes: usize,
    compile_ms: f64,
    module: Option<JITModule>,
    extra_modules: Vec<JITModule>,
}

impl Drop for NativeTickGraph {
    fn drop(&mut self) {
        if let Some(m) = self.module.take() {
            // SAFETY: all function pointers belong solely to `self` and are never
            // invoked after `drop`.
            unsafe { m.free_memory() };
        }
        for m in self.extra_modules.drain(..) {
            // SAFETY: same ownership invariant as primary `module`.
            unsafe { m.free_memory() };
        }
    }
}

impl TickGraph {
    /// Compile up to `max_jit_nodes` hot active gates (`0..K`, typically after
    /// [`TickGraph::optimize_hot_layout`]) directly into compact L1-resident
    /// native ARM64/x86_64 machine code via Cranelift JIT.
    pub fn compile_native(&self, max_jit_nodes: usize) -> Result<NativeTickGraph, CompileError> {
        NativeTickGraph::compile(self.clone(), max_jit_nodes)
    }
}

fn new_arena_jit_module() -> Result<JITModule, CompileError> {
    let mut jit_builder =
        JITBuilder::with_flags(&[("opt_level", "speed")], default_libcall_names())
            .map_err(|e| CompileError::Other(e.to_string()))?;
    // Reserve a single contiguous 64 MiB virtual arena (pages are demand-committed
    // by the OS so RSS stays tiny) so colocated `Linkage::Local` helper calls
    // (`X86CallPCRel4` ±2 GiB / `Arm64Call` ±128 MiB) can never overflow even for
    // multi-million-block redstone computers or fragmented JVM address spaces.
    if let Ok(arena) = ArenaMemoryProvider::new_with_size(64 << 20) {
        jit_builder.memory_provider(Box::new(arena));
    }
    jit_builder.symbol("host_cold_fire", host_cold_fire as *const u8);
    jit_builder.symbol("host_cold_notify", host_cold_notify as *const u8);
    jit_builder.symbol("host_torch_held_back", host_torch_held_back as *const u8);
    jit_builder.symbol("host_torch_burns_out", host_torch_burns_out as *const u8);
    jit_builder.symbol("host_cold_fanout", host_cold_fanout as *const u8);
    jit_builder.symbol("host_lock_bank", host_lock_bank as *const u8);
    jit_builder.symbol("host_push_overflow", host_push_overflow as *const u8);
    Ok(JITModule::new(jit_builder))
}

fn build_module_imports(
    module: &mut JITModule,
    code_bytes: &mut usize,
) -> Result<(Imports, cranelift_codegen::ir::Signature), CompileError> {
    let ptr_ty = module.target_config().pointer_type();
    let sig_void_ptr_u32 = {
        let mut s = module.make_signature();
        s.params.push(AbiParam::new(ptr_ty));
        s.params.push(AbiParam::new(types::I32));
        s
    };
    let sig_void_ptr_u32_u32 = {
        let mut s = module.make_signature();
        s.params.push(AbiParam::new(ptr_ty));
        s.params.push(AbiParam::new(types::I32));
        s.params.push(AbiParam::new(types::I32));
        s
    };

    let cold_fire_id = module
        .declare_function("host_cold_fire", Linkage::Import, &sig_void_ptr_u32)
        .map_err(|e| CompileError::Other(e.to_string()))?;
    let cold_notify_id = module
        .declare_function("host_cold_notify", Linkage::Import, &sig_void_ptr_u32)
        .map_err(|e| CompileError::Other(e.to_string()))?;
    let sig_torch = {
        let mut s = sig_void_ptr_u32.clone();
        s.returns.push(AbiParam::new(types::I32));
        s
    };
    let torch_held_back_id = module
        .declare_function("host_torch_held_back", Linkage::Import, &sig_torch)
        .map_err(|e| CompileError::Other(e.to_string()))?;
    let torch_burns_out_id = module
        .declare_function("host_torch_burns_out", Linkage::Import, &sig_void_ptr_u32)
        .map_err(|e| CompileError::Other(e.to_string()))?;
    let cold_fanout_id = module
        .declare_function("host_cold_fanout", Linkage::Import, &sig_void_ptr_u32_u32)
        .map_err(|e| CompileError::Other(e.to_string()))?;
    let lock_bank_id = module
        .declare_function("host_lock_bank", Linkage::Import, &sig_void_ptr_u32_u32)
        .map_err(|e| CompileError::Other(e.to_string()))?;
    let overflow_id = module
        .declare_function("host_push_overflow", Linkage::Import, &sig_void_ptr_u32_u32)
        .map_err(|e| CompileError::Other(e.to_string()))?;

    let mut ctx_cl = module.make_context();
    let mut fb_ctx = FunctionBuilderContext::new();

    let mut sched_d2_ids = [cold_fire_id; 4];
    for (prio, slot) in sched_d2_ids.iter_mut().enumerate() {
        let name = format!("tg_sched_d2_p{prio}");
        let fid = module
            .declare_function(&name, Linkage::Local, &sig_void_ptr_u32)
            .map_err(|e| CompileError::Other(e.to_string()))?;
        ctx_cl.func.signature = sig_void_ptr_u32.clone();
        ctx_cl.func.name = UserFuncName::user(1, prio as u32);
        compile_sched_d2_helper(
            module,
            &mut ctx_cl.func,
            &mut fb_ctx,
            ptr_ty,
            prio,
            overflow_id,
        );
        module
            .define_function(fid, &mut ctx_cl)
            .map_err(|e| CompileError::Other(e.to_string()))?;
        if let Some(comp) = ctx_cl.compiled_code() {
            *code_bytes += comp.code_buffer().len();
        }
        module.clear_context(&mut ctx_cl);
        *slot = fid;
    }

    let sched_any_id = module
        .declare_function("tg_sched_any", Linkage::Local, &sig_void_ptr_u32_u32)
        .map_err(|e| CompileError::Other(e.to_string()))?;
    ctx_cl.func.signature = sig_void_ptr_u32_u32;
    ctx_cl.func.name = UserFuncName::user(1, 4);
    compile_sched_any_helper(module, &mut ctx_cl.func, &mut fb_ctx, ptr_ty, overflow_id);
    module
        .define_function(sched_any_id, &mut ctx_cl)
        .map_err(|e| CompileError::Other(e.to_string()))?;
    if let Some(comp) = ctx_cl.compiled_code() {
        *code_bytes += comp.code_buffer().len();
    }
    module.clear_context(&mut ctx_cl);

    let imports = Imports {
        cold_fire: cold_fire_id,
        cold_notify: cold_notify_id,
        torch_held_back: torch_held_back_id,
        torch_burns_out: torch_burns_out_id,
        cold_fanout: cold_fanout_id,
        lock_bank: lock_bank_id,
        sched_d2: sched_d2_ids,
        sched_any: sched_any_id,
        chunk_sig: sig_void_ptr_u32.clone(),
    };
    Ok((imports, sig_void_ptr_u32))
}

/// Stack size (8 MiB) reserved for Cranelift IR optimization and code emission.
///
/// JVM threads (Fabric/Spigot/Paper server threads and Gradle test executors)
/// default to `-Xss1m`, which unoptimized debug builds of Cranelift's ISLE
/// egraph optimizer (`constructor_simplify`) can exceed on Linux x86_64.
const JIT_COMPILE_STACK_BYTES: usize = 8 * 1024 * 1024;

/// Wrapper allowing a synchronous scoped thread to receive/return `!Send`
/// Cranelift compilation state (such as a freshly constructed `JITModule`
/// whose raw pointers are exclusively owned and never accessed concurrently).
struct SyncBridge<T>(T);
// SAFETY: Used strictly inside `run_on_jit_stack`, where the caller blocks
// on `ScopedJoinHandle::join()` for the entire lifetime of the worker thread
// so no value is ever accessed from two threads concurrently.
unsafe impl<T> Send for SyncBridge<T> {}

/// Run a Cranelift compilation closure on a dedicated 8 MiB native stack so
/// JNI callers running on small JVM thread stacks (`-Xss1m` or smaller) can
/// never hit a native stack overflow.
fn run_on_jit_stack<F, R>(f: F) -> R
where
    F: FnOnce() -> R,
{
    let mut f_slot = Some(f);
    let slot_ptr = SyncBridge(&mut f_slot as *mut Option<F>);
    let spawned = std::thread::scope(|scope| {
        match std::thread::Builder::new()
            .name("mc-tick-jit".to_string())
            .stack_size(JIT_COMPILE_STACK_BYTES)
            .spawn_scoped(scope, move || {
                // SAFETY: `f_slot` lives on the parent stack for the entire
                // duration of `std::thread::scope` and is only accessed here
                // once `spawn_scoped` succeeds.
                let slot_ptr = slot_ptr;
                let func = unsafe { (*slot_ptr.0).take().expect("jit closure taken once") };
                SyncBridge(func())
            }) {
            Ok(handle) => match handle.join() {
                Ok(SyncBridge(res)) => Some(res),
                Err(payload) => std::panic::resume_unwind(payload),
            },
            Err(_) => None,
        }
    });
    match spawned {
        Some(res) => res,
        None => f_slot.take().expect("jit closure available on fallback")(),
    }
}

impl NativeTickGraph {
    /// Compile a [`TickGraph`] to native host machine code (eagerly compiling up
    /// to `max_jit_nodes` hot gates starting from node ID `0`, and lazily promoting
    /// any cold 256-gate chunk that crosses [`HOT_CHUNK_THRESHOLD`] fires).
    pub fn compile(graph: TickGraph, max_jit_nodes: usize) -> Result<Self, CompileError> {
        run_on_jit_stack(|| Self::compile_inner(graph, max_jit_nodes))
    }

    fn compile_inner(mut graph: TickGraph, max_jit_nodes: usize) -> Result<Self, CompileError> {
        graph.reset();
        let t0 = Instant::now();
        let n = graph.node_count();
        let jit_limit = n.min(max_jit_nodes);
        let inline_limit = jit_limit.min(INLINE_LIMIT);
        let total_chunks = n.saturating_sub(inline_limit).div_ceil(CHUNK_SIZE);

        let mut module = new_arena_jit_module()?;
        let ptr_ty = module.target_config().pointer_type();
        let sig_fire_batch = {
            let mut s = module.make_signature();
            s.params.push(AbiParam::new(ptr_ty));
            s.params.push(AbiParam::new(ptr_ty));
            s.params.push(AbiParam::new(types::I32));
            s
        };
        let sig_run_ticks = {
            let mut s = module.make_signature();
            s.params.push(AbiParam::new(ptr_ty));
            s.params.push(AbiParam::new(types::I64));
            s
        };

        let mut code_bytes = 0usize;
        let (imports, sig_void_ptr_u32) = build_module_imports(&mut module, &mut code_bytes)?;

        let mut ctx_cl = module.make_context();
        let mut fb_ctx = FunctionBuilderContext::new();

        // 1. Eagerly compile out-of-line native chunk functions for `inline_limit..jit_limit`.
        let mut chunk_ids: Vec<(usize, FuncId)> = Vec::new();
        let mut chunk_queued_or_compiled = vec![false; total_chunks];
        let mut start = inline_limit;
        let mut chunk_idx = 0usize;
        while start < jit_limit {
            let end = (start + CHUNK_SIZE).min(jit_limit);
            let name = format!("tg_chunk_{chunk_idx}");
            let fid = module
                .declare_function(&name, Linkage::Local, &sig_void_ptr_u32)
                .map_err(|e| CompileError::Other(e.to_string()))?;
            ctx_cl.func.signature = sig_void_ptr_u32.clone();
            ctx_cl.func.name = UserFuncName::user(0, (chunk_idx + 1) as u32);
            compile_chunk_fn(
                &mut module,
                &mut ctx_cl.func,
                &mut fb_ctx,
                &graph,
                start,
                end,
                ptr_ty,
                &imports,
            );
            module
                .define_function(fid, &mut ctx_cl)
                .map_err(|e| CompileError::Other(e.to_string()))?;
            if let Some(comp) = ctx_cl.compiled_code() {
                code_bytes += comp.code_buffer().len();
            }
            module.clear_context(&mut ctx_cl);
            chunk_ids.push((chunk_idx, fid));
            chunk_queued_or_compiled[chunk_idx] = true;
            start = end;
            chunk_idx += 1;
        }

        // 2. Compile main `fire_batch` function with `0..inline_limit` directly inlined
        //    and null-checked indirect dispatch into `chunk_fns` for `inline_limit..n`.
        let fire_batch_id = module
            .declare_function("tg_fire_batch", Linkage::Local, &sig_fire_batch)
            .map_err(|e| CompileError::Other(e.to_string()))?;
        ctx_cl.func.signature = sig_fire_batch;
        ctx_cl.func.name = UserFuncName::user(0, 0);
        compile_fire_batch_fn(
            &mut module,
            &mut ctx_cl.func,
            &mut fb_ctx,
            &graph,
            inline_limit,
            total_chunks > 0,
            ptr_ty,
            &imports,
        );
        module
            .define_function(fire_batch_id, &mut ctx_cl)
            .map_err(|e| CompileError::Other(e.to_string()))?;
        if let Some(comp) = ctx_cl.compiled_code() {
            code_bytes += comp.code_buffer().len();
        }
        module.clear_context(&mut ctx_cl);

        // 3. Compile native outer tick-wheel loop `tg_run_ticks(ctx, target_tick)`.
        let run_ticks_id = module
            .declare_function("tg_run_ticks", Linkage::Local, &sig_run_ticks)
            .map_err(|e| CompileError::Other(e.to_string()))?;
        ctx_cl.func.signature = sig_run_ticks;
        ctx_cl.func.name = UserFuncName::user(2, 0);
        compile_run_ticks_fn(
            &mut module,
            &mut ctx_cl.func,
            &mut fb_ctx,
            ptr_ty,
            fire_batch_id,
        );
        module
            .define_function(run_ticks_id, &mut ctx_cl)
            .map_err(|e| CompileError::Other(e.to_string()))?;
        if let Some(comp) = ctx_cl.compiled_code() {
            code_bytes += comp.code_buffer().len();
        }
        module.clear_context(&mut ctx_cl);

        module
            .finalize_definitions()
            .map_err(|e| CompileError::Other(e.to_string()))?;

        let fire_batch_fn: FireBatchFn =
            unsafe { std::mem::transmute(module.get_finalized_function(fire_batch_id)) };
        let run_ticks_fn: RunTicksFn =
            unsafe { std::mem::transmute(module.get_finalized_function(run_ticks_id)) };
        let mut chunk_fns = vec![0usize; total_chunks];
        for (c_idx, fid) in chunk_ids {
            chunk_fns[c_idx] = module.get_finalized_function(fid) as usize;
        }

        let compile_ms = t0.elapsed().as_secs_f64() * 1e3;
        let host = Box::new(NativeHost {
            graph,
            wheel_data: vec![0u32; NUM_BUCKETS * INIT_BUCKET_CAP],
            retired_wheels: Vec::new(),
            wheel_len: [0u32; NUM_BUCKETS],
            prio_mask: [0u8; WHEEL_SIZE],
            bucket_cap: INIT_BUCKET_CAP,
            inline_limit,
            cold_chunk_fires: vec![0u32; total_chunks],
            chunk_queued_or_compiled,
            pending_promote_chunks: Vec::new(),
            lazy_chunks_promoted: 0,
            hot_chunk_threshold: HOT_CHUNK_THRESHOLD,
            outport_nodes: Vec::new(),
            outport_last: Vec::new(),
        });

        Ok(Self {
            host,
            due_scratch: Vec::with_capacity(256),
            track_fired: false,
            fired_nodes: Vec::new(),
            sync_cache: SyncStateCache::default(),
            tick: 0,
            wheel_mask: 0,
            total_updates: 0,
            fire_batch_fn,
            run_ticks_fn,
            chunk_fns,
            jit_nodes_compiled: jit_limit,
            code_bytes,
            compile_ms,
            module: Some(module),
            extra_modules: Vec::new(),
        })
    }

    /// Lazily compile all warm 256-gate chunks queued in `pending_promote_chunks`
    /// into one arena-backed `JITModule` and publish their pointers into `chunk_fns`.
    #[cold]
    fn promote_hot_chunks(&mut self) {
        if self.host.pending_promote_chunks.is_empty() {
            return;
        }
        run_on_jit_stack(|| self.promote_hot_chunks_inner());
    }

    fn promote_hot_chunks_inner(&mut self) {
        let pending = std::mem::take(&mut self.host.pending_promote_chunks);
        let n = self.host.graph.node_count();
        let inline_limit = self.host.inline_limit;

        let Ok(mut extra) = new_arena_jit_module() else {
            return;
        };
        let ptr_ty = extra.target_config().pointer_type();
        let mut added_bytes = 0usize;
        let Ok((imports, sig_void_ptr_u32)) = build_module_imports(&mut extra, &mut added_bytes)
        else {
            return;
        };

        let mut ctx_cl = extra.make_context();
        let mut fb_ctx = FunctionBuilderContext::new();
        let mut compiled: Vec<(usize, FuncId, usize)> = Vec::with_capacity(pending.len());

        for c_u32 in pending {
            let c_idx = c_u32 as usize;
            if c_idx >= self.chunk_fns.len() || self.chunk_fns[c_idx] != 0 {
                continue;
            }
            let start = inline_limit + c_idx * CHUNK_SIZE;
            let end = (start + CHUNK_SIZE).min(n);
            if start >= end {
                continue;
            }
            let name = format!("tg_lazy_chunk_{c_idx}");
            let Ok(fid) = extra.declare_function(&name, Linkage::Local, &sig_void_ptr_u32) else {
                continue;
            };
            ctx_cl.func.signature = sig_void_ptr_u32.clone();
            ctx_cl.func.name = UserFuncName::user(3, c_u32);
            compile_chunk_fn(
                &mut extra,
                &mut ctx_cl.func,
                &mut fb_ctx,
                &self.host.graph,
                start,
                end,
                ptr_ty,
                &imports,
            );
            if extra.define_function(fid, &mut ctx_cl).is_err() {
                extra.clear_context(&mut ctx_cl);
                continue;
            }
            if let Some(comp) = ctx_cl.compiled_code() {
                added_bytes += comp.code_buffer().len();
            }
            extra.clear_context(&mut ctx_cl);
            compiled.push((c_idx, fid, end - start));
        }

        if compiled.is_empty() || extra.finalize_definitions().is_err() {
            unsafe { extra.free_memory() };
            return;
        }
        for (c_idx, fid, count) in compiled {
            self.chunk_fns[c_idx] = extra.get_finalized_function(fid) as usize;
            self.jit_nodes_compiled += count;
            self.host.lazy_chunks_promoted += 1;
        }
        self.code_bytes += added_bytes;
        self.extra_modules.push(extra);
    }

    pub fn jit_node_count(&self) -> usize {
        self.jit_nodes_compiled
    }

    /// Number of cold 256-gate chunks lazily promoted into native machine code at runtime.
    pub fn lazy_promoted_chunks(&self) -> usize {
        self.host.lazy_chunks_promoted
    }

    pub fn code_bytes(&self) -> usize {
        self.code_bytes
    }

    pub fn compile_ms(&self) -> f64 {
        self.compile_ms
    }

    pub fn tick_count(&self) -> u64 {
        self.tick
    }

    pub fn total_updates(&self) -> u64 {
        self.total_updates
    }

    pub fn is_quiescent(&self) -> bool {
        self.wheel_mask == 0
    }

    pub fn node_count(&self) -> usize {
        self.host.graph.node_count()
    }

    pub fn total_gate_count(&self) -> usize {
        self.host.graph.total_gate_count()
    }

    pub fn all_gates(&self) -> &[(Pos, GateRef)] {
        self.host.graph.all_gates()
    }

    #[inline]
    pub fn output_of(&self, id: u32) -> u8 {
        self.host.graph.output_of(id)
    }

    /// Every scheduled tick as `(ticks from now, position, priority)`, in firing order.
    pub fn pending_ticks(&self) -> Vec<(u64, Pos, TickPriority)> {
        let host = &self.host;
        let mut ids = Vec::new();
        for bucket in 0..NUM_BUCKETS {
            if host.prio_mask[bucket >> 2] & (1 << (bucket & 3)) != 0 {
                let due = &host.wheel_data[bucket * host.bucket_cap..];
                let due = &due[..host.wheel_len[bucket] as usize];
                ids.extend(due.iter().map(|&entry| (bucket, entry & NODE_ID_MASK)));
            }
        }
        host.graph.locate_pending(self.tick, &ids)
    }

    pub(crate) fn torch_history(&self) -> Vec<(u64, Pos)> {
        self.host.graph.torch_history(self.tick)
    }

    #[inline]
    pub(crate) fn is_chain_active(&self, chain_node: u32) -> bool {
        let c_idx = self.host.graph.topo.hot_nodes[chain_node as usize].side_ref as usize;
        let ch = &self.host.graph.chains[c_idx];
        ch.head != ch.tail
    }

    #[inline]
    pub fn node_at(&self, pos: Pos) -> Option<u32> {
        self.host.graph.node_at(pos)
    }

    #[inline]
    pub fn read_pos(&self, pos: Pos) -> Option<u8> {
        Some(self.read_gate(self.host.graph.topo.pos_to_gate.get(&pos).copied()?))
    }

    #[inline]
    pub fn read_gate(&self, g: GateRef) -> u8 {
        match g {
            GateRef::Active(id) => self.host.graph.state[id as usize] & 15,
            GateRef::Constant(v) => v,
            GateRef::DelayTap {
                chain_node,
                rem_ticks,
                invert,
            } => {
                let mut v = self.host.graph.state[chain_node as usize] & 15;
                let c_idx = self.host.graph.topo.hot_nodes[chain_node as usize].side_ref as usize;
                let ch = &self.host.graph.chains[c_idx];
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

    pub fn sync_to_sim(&mut self, sim: &mut Simulation) -> usize {
        self.host.graph.tick = self.tick;
        self.host
            .graph
            .sync_to_sim_with_cache(sim, &mut self.sync_cache, false, |_| {})
    }

    pub(crate) fn sync_to_sim_hybrid_with_cb(
        &mut self,
        sim: &mut Simulation,
        on_changed_node: impl FnMut(usize),
    ) -> usize {
        self.host.graph.tick = self.tick;
        self.host
            .graph
            .sync_to_sim_with_cache(sim, &mut self.sync_cache, true, on_changed_node)
    }

    pub fn reset(&mut self) {
        self.tick = 0;
        self.wheel_mask = 0;
        self.total_updates = 0;
        self.fired_nodes.clear();
        self.sync_cache.invalidate_synced_state();
        self.host.graph.reset();
        self.host.wheel_len.fill(0);
        self.host.prio_mask.fill(0);
        self.host.retired_wheels.clear();
        for (i, &nid) in self.host.outport_nodes.iter().enumerate() {
            self.host.outport_last[i] = self.host.graph.state[nid as usize];
        }
    }

    /// Configure inline out-port change watches for [`crate::HybridTickGraph`]
    /// so native `tg_run_ticks` runs multi-tick bursts with zero per-tick FFI
    /// and exits on the exact tick any watched seam node changes state.
    pub(crate) fn set_hybrid_outport_watch(&mut self, nodes: &[u32]) {
        self.track_fired = false;
        self.fired_nodes.clear();
        self.host.hot_chunk_threshold = HOT_CHUNK_THRESHOLD_HYBRID;
        self.host.outport_nodes.clear();
        self.host.outport_nodes.extend_from_slice(nodes);
        self.host.outport_last.clear();
        self.host.outport_last.reserve(nodes.len());
        for &nid in nodes {
            self.host.outport_last.push(self.host.graph.state[nid as usize]);
        }
    }

    #[inline]
    pub(crate) fn raw_state(&self, id: u32) -> u8 {
        self.host.graph.state[id as usize]
    }

    #[inline]
    pub(crate) fn update_outport_last(&mut self, watch_idx: usize, st: u8) {
        self.host.outport_last[watch_idx] = st;
    }

    #[inline]
    fn any_outport_changed(&self) -> bool {
        let states = &self.host.graph.state;
        for (&nid, &last) in self
            .host
            .outport_nodes
            .iter()
            .zip(self.host.outport_last.iter())
        {
            if states[nid as usize] != last {
                return true;
            }
        }
        false
    }

    /// Execute up to `max_ticks` inside native Cranelift `tg_run_ticks` while the
    /// dynamic pocket is idle, automatically promoting hot chunks and returning
    /// immediately on the exact tick any watched out-port changes state (or wheel empties).
    pub(crate) fn run_burst_until_outport(&mut self, max_ticks: u64) -> u64 {
        let start = self.tick;
        let target = start + max_ticks;
        let run_fn = self.run_ticks_fn;
        while self.tick < target && self.wheel_mask != 0 {
            if !self.host.pending_promote_chunks.is_empty() {
                self.promote_hot_chunks();
            }
            let mut ctx = self.make_ctx();
            unsafe {
                run_fn(&mut ctx, target);
            }
            self.tick = ctx.tick;
            self.wheel_mask = ctx.wheel_mask;
            self.total_updates = ctx.total_updates;
            self.host.retired_wheels.clear();
            if !self.host.pending_promote_chunks.is_empty() {
                self.promote_hot_chunks();
                if self.any_outport_changed() {
                    break;
                }
                continue;
            }
            break;
        }
        self.tick - start
    }

    #[inline(always)]
    fn make_ctx(&mut self) -> JitCtx {
        let host_ptr: *mut NativeHost = &mut *self.host;
        JitCtx {
            state: self.host.graph.state.as_mut_ptr(),
            scheduled: self.host.graph.scheduled.as_mut_ptr(),
            wheel_data: self.host.wheel_data.as_mut_ptr(),
            wheel_len: self.host.wheel_len.as_mut_ptr(),
            prio_mask: self.host.prio_mask.as_mut_ptr(),
            wheel_mask: self.wheel_mask,
            bucket_cap: self.host.bucket_cap as u32,
            tick: self.tick,
            total_updates: self.total_updates,
            slot_d2: ((self.tick + 2) as u32) & (WHEEL_MASK as u32),
            has_pending_promote: u32::from(!self.host.pending_promote_chunks.is_empty()),
            host: host_ptr,
            chunks: self.chunk_fns.as_ptr(),
            chains: self.host.graph.chains.as_mut_ptr(),
            wall_luts: self.host.graph.topo.wall_luts.as_ptr(),
            wall_obs_maps: self.host.graph.topo.wall_obs_maps.as_ptr(),
            outport_nodes: self.host.outport_nodes.as_ptr(),
            outport_last: self.host.outport_last.as_ptr(),
            outport_count: self.host.outport_nodes.len() as u32,
            torch_log: self.host.graph.torch_log.as_mut_ptr(),
            burnout_until: &mut self.host.graph.burnout_until,
        }
    }

    pub fn use_block(&mut self, pos: Pos) -> Result<(), CompileError> {
        let Some(id) = self.host.graph.node_at(pos) else {
            return Err(CompileError::InvalidPin(format!(
                "no interactive lever or button at {pos:?}"
            )));
        };
        let idx = id as usize;
        let meta = self.host.graph.topo.hot_nodes[idx].meta;
        let mut ctx = self.make_ctx();
        let host = unsafe { &mut *ctx.host };
        let res = match meta & 7 {
            KIND_LEVER => {
                let next_on = (host.graph.state[idx] & 15) == 0;
                host.graph.state[idx] = if next_on { 15 } else { 0 };
                ctx.total_updates += 1;
                host.notify_fanout_generic(&mut ctx, id, next_on);
                Ok(())
            }
            KIND_BUTTON => {
                if (host.graph.state[idx] & 15) == 0 {
                    let duration = if ((meta >> 6) & 3) == 0 { 20u64 } else { 30u64 };
                    host.graph.state[idx] = 15;
                    ctx.total_updates += 1;
                    host.schedule_flat(&mut ctx, id, duration, PRIO_NORMAL);
                    host.notify_fanout_generic(&mut ctx, id, true);
                }
                Ok(())
            }
            _ => Err(CompileError::InvalidPin(format!(
                "block at {pos:?} is {:?}, not a lever or button",
                host.graph.topo.nodes[idx].kind
            ))),
        };
        self.wheel_mask = ctx.wheel_mask;
        self.total_updates = ctx.total_updates;
        self.host.retired_wheels.clear();
        if res.is_ok() && self.track_fired {
            self.fired_nodes.push(id);
        }
        res
    }

    /// Drive an external boundary port node (`TickNodeKind::Lever`) at `pos` to
    /// an arbitrary analog signal strength (`0..=15`) and schedule its static
    /// fanout in the Cranelift JIT timing wheel. Returns `true` if changed.
    pub fn set_external_signal(&mut self, pos: Pos, strength: u8) -> bool {
        let Some(id) = self.host.graph.node_at(pos) else {
            return false;
        };
        self.set_external_signal_by_id(id, strength)
    }

    /// O(1) direct drive of an external boundary port node by its active `id`.
    #[inline]
    pub(crate) fn set_external_signal_by_id(&mut self, id: u32, strength: u8) -> bool {
        let idx = id as usize;
        let next = strength.min(15);
        let cur = self.host.graph.state[idx] & 15;
        if cur == next {
            return false;
        }
        let mut ctx = self.make_ctx();
        let host = unsafe { &mut *ctx.host };
        host.graph.state[idx] = next;
        ctx.total_updates += 1;
        host.notify_fanout_generic(&mut ctx, id, next > 0);
        self.wheel_mask = ctx.wheel_mask;
        self.total_updates = ctx.total_updates;
        self.host.retired_wheels.clear();
        true
    }

    #[inline(always)]
    fn fire_slot_tracked(&mut self, slot_idx: usize) {
        let mut pmask = unsafe { *self.host.prio_mask.get_unchecked(slot_idx) };
        unsafe {
            *self.host.prio_mask.get_unchecked_mut(slot_idx) = 0;
        }
        self.wheel_mask &= !(1u32 << slot_idx);

        let mut ctx = self.make_ctx();
        let fire_fn = self.fire_batch_fn;
        while pmask != 0 {
            let prio = pmask.trailing_zeros() as usize;
            pmask &= pmask - 1;
            let bucket = (slot_idx << 2) | prio;
            let len = unsafe { *self.host.wheel_len.get_unchecked(bucket) } as usize;
            unsafe {
                *self.host.wheel_len.get_unchecked_mut(bucket) = 0;
            }
            if len == 0 {
                continue;
            }
            let base = bucket * self.host.bucket_cap;
            self.due_scratch.clear();
            self.due_scratch
                .extend_from_slice(&self.host.wheel_data[base..base + len]);
            let due_ptr = self.due_scratch.as_ptr();
            unsafe {
                fire_fn(&mut ctx, due_ptr, len as u32);
            }
            if self.track_fired {
                self.fired_nodes.extend_from_slice(&self.due_scratch);
            }
        }
        self.wheel_mask = ctx.wheel_mask;
        self.total_updates = ctx.total_updates;
        self.host.retired_wheels.clear();
        if !self.host.pending_promote_chunks.is_empty() {
            self.promote_hot_chunks();
        }
    }

    #[inline]
    pub fn step(&mut self) {
        self.advance_tick();
        self.fire_current_tick_prios(0b1111);
    }

    #[inline]
    pub(crate) fn advance_tick(&mut self) {
        self.tick += 1;
    }

    #[inline]
    pub(crate) fn fire_current_tick_prios(&mut self, prio_bitmask: u8) {
        let slot_idx = (self.tick as usize) & WHEEL_MASK;
        if (self.wheel_mask & (1u32 << slot_idx)) == 0 {
            return;
        }
        let avail = unsafe { *self.host.prio_mask.get_unchecked(slot_idx) };
        let mut pmask = avail & prio_bitmask;
        if pmask == 0 {
            return;
        }
        let remain = avail & !prio_bitmask;
        unsafe {
            *self.host.prio_mask.get_unchecked_mut(slot_idx) = remain;
        }
        if remain == 0 {
            self.wheel_mask &= !(1u32 << slot_idx);
        }

        let mut ctx = self.make_ctx();
        let fire_fn = self.fire_batch_fn;
        while pmask != 0 {
            let prio = pmask.trailing_zeros() as usize;
            pmask &= pmask - 1;
            let bucket = (slot_idx << 2) | prio;
            let len = unsafe { *self.host.wheel_len.get_unchecked(bucket) } as usize;
            unsafe {
                *self.host.wheel_len.get_unchecked_mut(bucket) = 0;
            }
            if len == 0 {
                continue;
            }
            let base = bucket * self.host.bucket_cap;
            self.due_scratch.clear();
            self.due_scratch
                .extend_from_slice(&self.host.wheel_data[base..base + len]);
            let due_ptr = self.due_scratch.as_ptr();
            unsafe {
                fire_fn(&mut ctx, due_ptr, len as u32);
            }
            if self.track_fired {
                self.fired_nodes.extend_from_slice(&self.due_scratch);
            }
        }
        self.wheel_mask = ctx.wheel_mask;
        self.total_updates = ctx.total_updates;
        self.host.retired_wheels.clear();
        if !self.host.pending_promote_chunks.is_empty() {
            self.promote_hot_chunks();
        }
    }

    pub fn run(&mut self, ticks: u64) {
        let target = self.tick + ticks;
        if self.track_fired {
            while self.tick < target {
                if self.wheel_mask == 0 {
                    self.tick = target;
                    break;
                }
                let next_slot = ((self.tick + 1) as u32) & (WHEEL_MASK as u32);
                let skip = self.wheel_mask.rotate_right(next_slot).trailing_zeros() as u64;
                let due_tick = self.tick + 1 + skip;
                if due_tick > target {
                    self.tick = target;
                    break;
                }
                self.tick = due_tick;
                self.fire_slot_tracked((due_tick as usize) & WHEEL_MASK);
            }
            return;
        }
        let run_fn = self.run_ticks_fn;
        while self.tick < target {
            if self.wheel_mask == 0 {
                self.tick = target;
                break;
            }
            if !self.host.pending_promote_chunks.is_empty() {
                self.promote_hot_chunks();
            }
            let mut ctx = self.make_ctx();
            unsafe {
                run_fn(&mut ctx, target);
            }
            self.tick = ctx.tick;
            self.wheel_mask = ctx.wheel_mask;
            self.total_updates = ctx.total_updates;
            self.host.retired_wheels.clear();
            if !self.host.pending_promote_chunks.is_empty() {
                self.promote_hot_chunks();
            }
        }
    }

    pub fn run_until_quiescent(&mut self, max_ticks: u64) -> u64 {
        let start = self.tick;
        let target = start + max_ticks;
        if self.track_fired {
            while self.tick < target && self.wheel_mask != 0 {
                let next_slot = ((self.tick + 1) as u32) & (WHEEL_MASK as u32);
                let skip = self.wheel_mask.rotate_right(next_slot).trailing_zeros() as u64;
                let due_tick = self.tick + 1 + skip;
                if due_tick > target {
                    self.tick = target;
                    break;
                }
                self.tick = due_tick;
                self.fire_slot_tracked((due_tick as usize) & WHEEL_MASK);
            }
            return self.tick - start;
        }
        let run_fn = self.run_ticks_fn;
        while self.tick < target && self.wheel_mask != 0 {
            if !self.host.pending_promote_chunks.is_empty() {
                self.promote_hot_chunks();
            }
            let mut ctx = self.make_ctx();
            unsafe {
                run_fn(&mut ctx, target);
            }
            self.tick = ctx.tick;
            self.wheel_mask = ctx.wheel_mask;
            self.total_updates = ctx.total_updates;
            self.host.retired_wheels.clear();
            if !self.host.pending_promote_chunks.is_empty() {
                self.promote_hot_chunks();
            }
        }
        self.tick - start
    }
}

// ---------------------------------------------------------------------------
// Compact shared native scheduling helpers + Cranelift IR codegen
// ---------------------------------------------------------------------------

fn compile_sched_d2_helper(
    module: &mut JITModule,
    func: &mut cranelift_codegen::ir::Function,
    fb_ctx: &mut FunctionBuilderContext,
    ptr_ty: types::Type,
    prio: usize,
    overflow_id: FuncId,
) {
    let overflow_ref = module.declare_func_in_func(overflow_id, func);
    let mut b = FunctionBuilder::new(func, fb_ctx);
    let entry = b.create_block();
    b.append_block_params_for_function_params(entry);
    b.switch_to_block(entry);
    b.seal_block(entry);

    let ctx = b.block_params(entry)[0];
    let dst = b.block_params(entry)[1];
    let flags = MemFlags::trusted();

    let sched = b
        .ins()
        .load(ptr_ty, flags, ctx, offset_of!(JitCtx, scheduled) as i32);
    let w_idx32 = b.ins().ushr_imm(dst, 6);
    let w_idx = b.ins().uextend(ptr_ty, w_idx32);
    let w_off = b.ins().ishl_imm(w_idx, 3);
    let w_addr = b.ins().iadd(sched, w_off);
    let word = b.ins().load(types::I64, flags, w_addr, 0);
    let bit_i = b.ins().band_imm(dst, 63);
    let one64 = b.ins().iconst(types::I64, 1);
    let mask = b.ins().ishl(one64, bit_i);
    let test = b.ins().band(word, mask);
    let already = b.ins().icmp_imm(IntCC::NotEqual, test, 0);

    let ret_blk = b.create_block();
    let do_blk = b.create_block();
    b.ins().brif(already, ret_blk, &[], do_blk, &[]);

    b.switch_to_block(do_blk);
    b.seal_block(do_blk);
    let new_word = b.ins().bor(word, mask);
    b.ins().store(flags, new_word, w_addr, 0);

    let slot = b
        .ins()
        .load(types::I32, flags, ctx, offset_of!(JitCtx, slot_d2) as i32);
    let slot_shl2 = b.ins().ishl_imm(slot, 2);
    let bucket = if prio == 0 {
        slot_shl2
    } else {
        b.ins().bor_imm(slot_shl2, prio as i64)
    };
    emit_flat_push_helper(
        &mut b,
        ptr_ty,
        ctx,
        dst,
        slot,
        bucket,
        prio as i64,
        overflow_ref,
        ret_blk,
    );

    b.switch_to_block(ret_blk);
    b.seal_block(ret_blk);
    b.ins().return_(&[]);
    b.finalize();
}

/// Generic native schedule helper: `packed = (delay << 2) | prio`.
fn compile_sched_any_helper(
    module: &mut JITModule,
    func: &mut cranelift_codegen::ir::Function,
    fb_ctx: &mut FunctionBuilderContext,
    ptr_ty: types::Type,
    overflow_id: FuncId,
) {
    let overflow_ref = module.declare_func_in_func(overflow_id, func);
    let mut b = FunctionBuilder::new(func, fb_ctx);
    let entry = b.create_block();
    b.append_block_params_for_function_params(entry);
    b.switch_to_block(entry);
    b.seal_block(entry);

    let ctx = b.block_params(entry)[0];
    let dst = b.block_params(entry)[1];
    let packed = b.block_params(entry)[2];
    let flags = MemFlags::trusted();

    let sched = b
        .ins()
        .load(ptr_ty, flags, ctx, offset_of!(JitCtx, scheduled) as i32);
    let w_idx32 = b.ins().ushr_imm(dst, 6);
    let w_idx = b.ins().uextend(ptr_ty, w_idx32);
    let w_off = b.ins().ishl_imm(w_idx, 3);
    let w_addr = b.ins().iadd(sched, w_off);
    let word = b.ins().load(types::I64, flags, w_addr, 0);
    let bit_i = b.ins().band_imm(dst, 63);
    let one64 = b.ins().iconst(types::I64, 1);
    let mask = b.ins().ishl(one64, bit_i);
    let test = b.ins().band(word, mask);
    let already = b.ins().icmp_imm(IntCC::NotEqual, test, 0);

    let ret_blk = b.create_block();
    let do_blk = b.create_block();
    b.ins().brif(already, ret_blk, &[], do_blk, &[]);

    b.switch_to_block(do_blk);
    b.seal_block(do_blk);
    let new_word = b.ins().bor(word, mask);
    b.ins().store(flags, new_word, w_addr, 0);

    let delay32 = b.ins().ushr_imm(packed, 2);
    let delay64 = b.ins().uextend(types::I64, delay32);
    let prio = b.ins().band_imm(packed, 3);
    let tick = b
        .ins()
        .load(types::I64, flags, ctx, offset_of!(JitCtx, tick) as i32);
    let due = b.ins().iadd(tick, delay64);
    let slot64 = b.ins().band_imm(due, WHEEL_MASK as i64);
    let slot = b.ins().ireduce(types::I32, slot64);
    let slot_shl2 = b.ins().ishl_imm(slot, 2);
    let bucket = b.ins().bor(slot_shl2, prio);

    let wlen = b
        .ins()
        .load(ptr_ty, flags, ctx, offset_of!(JitCtx, wheel_len) as i32);
    let b_ext = b.ins().uextend(ptr_ty, bucket);
    let b_off4 = b.ins().ishl_imm(b_ext, 2);
    let len_addr = b.ins().iadd(wlen, b_off4);
    let cur_len = b.ins().load(types::I32, flags, len_addr, 0);
    let cap = b
        .ins()
        .load(types::I32, flags, ctx, offset_of!(JitCtx, bucket_cap) as i32);
    let is_full = b
        .ins()
        .icmp(IntCC::UnsignedGreaterThanOrEqual, cur_len, cap);

    let fast_blk = b.create_block();
    let slow_blk = b.create_block();
    b.ins().brif(is_full, slow_blk, &[], fast_blk, &[]);

    b.switch_to_block(fast_blk);
    b.seal_block(fast_blk);
    let next_len = b.ins().iadd_imm(cur_len, 1);
    b.ins().store(flags, next_len, len_addr, 0);
    let wdata = b
        .ins()
        .load(ptr_ty, flags, ctx, offset_of!(JitCtx, wheel_data) as i32);
    let cap_ext = b.ins().uextend(ptr_ty, cap);
    let base_idx = b.ins().imul(b_ext, cap_ext);
    let cur_ext = b.ins().uextend(ptr_ty, cur_len);
    let elem_idx = b.ins().iadd(base_idx, cur_ext);
    let elem_off = b.ins().ishl_imm(elem_idx, 2);
    let dst_addr = b.ins().iadd(wdata, elem_off);
    b.ins().store(flags, dst, dst_addr, 0);

    let pmask_ptr = b
        .ins()
        .load(ptr_ty, flags, ctx, offset_of!(JitCtx, prio_mask) as i32);
    let s_ext = b.ins().uextend(ptr_ty, slot);
    let pm_addr = b.ins().iadd(pmask_ptr, s_ext);
    let pm_old = b.ins().uload8(types::I32, flags, pm_addr, 0);
    let one32 = b.ins().iconst(types::I32, 1);
    let p_bit = b.ins().ishl(one32, prio);
    let pm_new = b.ins().bor(pm_old, p_bit);
    b.ins().istore8(flags, pm_new, pm_addr, 0);

    let wm = b
        .ins()
        .load(types::I32, flags, ctx, offset_of!(JitCtx, wheel_mask) as i32);
    let s_bit = b.ins().ishl(one32, slot);
    let wm_new = b.ins().bor(wm, s_bit);
    b.ins()
        .store(flags, wm_new, ctx, offset_of!(JitCtx, wheel_mask) as i32);
    b.ins().jump(ret_blk, &[]);

    b.switch_to_block(slow_blk);
    b.seal_block(slow_blk);
    b.ins().call(overflow_ref, &[ctx, dst, bucket]);
    b.ins().jump(ret_blk, &[]);

    b.switch_to_block(ret_blk);
    b.seal_block(ret_blk);
    b.ins().return_(&[]);
    b.finalize();
}

#[allow(clippy::too_many_arguments)]
fn emit_flat_push_helper(
    b: &mut FunctionBuilder,
    ptr_ty: types::Type,
    ctx: Value,
    dst: Value,
    slot: Value,
    bucket: Value,
    prio_const: i64,
    overflow_ref: cranelift_codegen::ir::FuncRef,
    ret_blk: Block,
) {
    let flags = MemFlags::trusted();
    let wlen = b
        .ins()
        .load(ptr_ty, flags, ctx, offset_of!(JitCtx, wheel_len) as i32);
    let b_ext = b.ins().uextend(ptr_ty, bucket);
    let b_off4 = b.ins().ishl_imm(b_ext, 2);
    let len_addr = b.ins().iadd(wlen, b_off4);
    let cur_len = b.ins().load(types::I32, flags, len_addr, 0);
    let cap = b
        .ins()
        .load(types::I32, flags, ctx, offset_of!(JitCtx, bucket_cap) as i32);
    let is_full = b
        .ins()
        .icmp(IntCC::UnsignedGreaterThanOrEqual, cur_len, cap);

    let fast_blk = b.create_block();
    let slow_blk = b.create_block();
    b.ins().brif(is_full, slow_blk, &[], fast_blk, &[]);

    b.switch_to_block(fast_blk);
    b.seal_block(fast_blk);
    let next_len = b.ins().iadd_imm(cur_len, 1);
    b.ins().store(flags, next_len, len_addr, 0);
    let wdata = b
        .ins()
        .load(ptr_ty, flags, ctx, offset_of!(JitCtx, wheel_data) as i32);
    let cap_ext = b.ins().uextend(ptr_ty, cap);
    let base_idx = b.ins().imul(b_ext, cap_ext);
    let cur_ext = b.ins().uextend(ptr_ty, cur_len);
    let elem_idx = b.ins().iadd(base_idx, cur_ext);
    let elem_off = b.ins().ishl_imm(elem_idx, 2);
    let dst_addr = b.ins().iadd(wdata, elem_off);
    b.ins().store(flags, dst, dst_addr, 0);

    let pmask_ptr = b
        .ins()
        .load(ptr_ty, flags, ctx, offset_of!(JitCtx, prio_mask) as i32);
    let s_ext = b.ins().uextend(ptr_ty, slot);
    let pm_addr = b.ins().iadd(pmask_ptr, s_ext);
    let pm_old = b.ins().uload8(types::I32, flags, pm_addr, 0);
    let pm_new = b.ins().bor_imm(pm_old, 1i64 << prio_const);
    b.ins().istore8(flags, pm_new, pm_addr, 0);

    let wm = b
        .ins()
        .load(types::I32, flags, ctx, offset_of!(JitCtx, wheel_mask) as i32);
    let one32 = b.ins().iconst(types::I32, 1);
    let s_bit = b.ins().ishl(one32, slot);
    let wm_new = b.ins().bor(wm, s_bit);
    b.ins()
        .store(flags, wm_new, ctx, offset_of!(JitCtx, wheel_mask) as i32);
    b.ins().jump(ret_blk, &[]);

    b.switch_to_block(slow_blk);
    b.seal_block(slow_blk);
    b.ins().call(overflow_ref, &[ctx, dst, bucket]);
    b.ins().jump(ret_blk, &[]);
}

/// Native Cranelift outer tick-wheel loop `tg_run_ticks(ctx, target_tick)`:
/// skips empty slots via `rotr` + `ctz`, drains priority buckets directly from
/// `wheel_data` without copying (safe across `grow_wheel` via `retired_wheels`),
/// and calls `tg_fire_batch` with zero Rust FFI transitions per tick.
fn compile_run_ticks_fn(
    module: &mut JITModule,
    func: &mut cranelift_codegen::ir::Function,
    fb_ctx: &mut FunctionBuilderContext,
    ptr_ty: types::Type,
    fire_batch_id: FuncId,
) {
    let fire_batch_ref = module.declare_func_in_func(fire_batch_id, func);
    let mut b = FunctionBuilder::new(func, fb_ctx);
    let entry = b.create_block();
    b.append_block_params_for_function_params(entry);
    b.switch_to_block(entry);
    b.seal_block(entry);

    let ctx = b.block_params(entry)[0];
    let target = b.block_params(entry)[1];
    let flags = MemFlags::trusted();

    let wlen_ptr = b
        .ins()
        .load(ptr_ty, flags, ctx, offset_of!(JitCtx, wheel_len) as i32);
    let pmask_ptr = b
        .ins()
        .load(ptr_ty, flags, ctx, offset_of!(JitCtx, prio_mask) as i32);
    let state_ptr = b
        .ins()
        .load(ptr_ty, flags, ctx, offset_of!(JitCtx, state) as i32);
    let out_nodes_ptr = b
        .ins()
        .load(ptr_ty, flags, ctx, offset_of!(JitCtx, outport_nodes) as i32);
    let out_last_ptr = b
        .ins()
        .load(ptr_ty, flags, ctx, offset_of!(JitCtx, outport_last) as i32);
    let out_cnt = b
        .ins()
        .load(types::I32, flags, ctx, offset_of!(JitCtx, outport_count) as i32);
    let zero32 = b.ins().iconst(types::I32, 0);
    let one32 = b.ins().iconst(types::I32, 1);

    let tick_var = b.declare_var(types::I64);
    let out_idx_var = b.declare_var(types::I32);
    b.def_var(out_idx_var, zero32);
    let init_tick = b
        .ins()
        .load(types::I64, flags, ctx, offset_of!(JitCtx, tick) as i32);
    b.def_var(tick_var, init_tick);

    let outer_hdr = b.create_block();
    let check_wm = b.create_block();
    let skip_blk = b.create_block();
    let clamp_exit = b.create_block();
    let fire_slot_blk = b.create_block();
    let prio_hdr = b.create_block();
    let prio_body = b.create_block();
    let prio_call = b.create_block();
    let prio_next = b.create_block();
    let after_slot = b.create_block();
    let out_check_hdr = b.create_block();
    let out_loop_hdr = b.create_block();
    let out_loop_body = b.create_block();
    let exit_blk = b.create_block();

    b.ins().jump(outer_hdr, &[]);

    b.switch_to_block(outer_hdr);
    let cur_tick = b.use_var(tick_var);
    let not_done = b.ins().icmp(IntCC::UnsignedLessThan, cur_tick, target);
    b.ins().brif(not_done, check_wm, &[], exit_blk, &[]);

    b.switch_to_block(check_wm);
    let wm = b
        .ins()
        .load(types::I32, flags, ctx, offset_of!(JitCtx, wheel_mask) as i32);
    let wm_nz = b.ins().icmp_imm(IntCC::NotEqual, wm, 0);
    b.ins().brif(wm_nz, skip_blk, &[], exit_blk, &[]);

    b.switch_to_block(skip_blk);
    b.seal_block(skip_blk);
    let tick_p1 = b.ins().iadd_imm(cur_tick, 1);
    let next_slot64 = b.ins().band_imm(tick_p1, WHEEL_MASK as i64);
    let next_slot32 = b.ins().ireduce(types::I32, next_slot64);
    let rot = b.ins().rotr(wm, next_slot32);
    let skip32 = b.ins().ctz(rot);
    let skip64 = b.ins().uextend(types::I64, skip32);
    let due_tick = b.ins().iadd(tick_p1, skip64);
    let past_target = b.ins().icmp(IntCC::UnsignedGreaterThan, due_tick, target);
    b.ins().brif(past_target, clamp_exit, &[], fire_slot_blk, &[]);

    b.switch_to_block(clamp_exit);
    b.seal_block(clamp_exit);
    b.ins()
        .store(flags, target, ctx, offset_of!(JitCtx, tick) as i32);
    b.ins().jump(exit_blk, &[]);

    b.switch_to_block(fire_slot_blk);
    b.seal_block(fire_slot_blk);
    b.def_var(tick_var, due_tick);
    b.ins()
        .store(flags, due_tick, ctx, offset_of!(JitCtx, tick) as i32);
    let due_p2 = b.ins().iadd_imm(due_tick, 2);
    let slot_d2_64 = b.ins().band_imm(due_p2, WHEEL_MASK as i64);
    let slot_d2 = b.ins().ireduce(types::I32, slot_d2_64);
    b.ins()
        .store(flags, slot_d2, ctx, offset_of!(JitCtx, slot_d2) as i32);

    let slot64 = b.ins().band_imm(due_tick, WHEEL_MASK as i64);
    let slot32 = b.ins().ireduce(types::I32, slot64);
    let slot_ext = b.ins().uextend(ptr_ty, slot32);
    let pm_addr = b.ins().iadd(pmask_ptr, slot_ext);
    let pm_init = b.ins().uload8(types::I32, flags, pm_addr, 0);
    b.ins().istore8(flags, zero32, pm_addr, 0);

    let s_bit = b.ins().ishl(one32, slot32);
    let inv_s_bit = b.ins().bnot(s_bit);
    let wm_cleared = b.ins().band(wm, inv_s_bit);
    b.ins()
        .store(flags, wm_cleared, ctx, offset_of!(JitCtx, wheel_mask) as i32);

    let pm_var = b.declare_var(types::I32);
    b.def_var(pm_var, pm_init);
    let slot_shl2 = b.ins().ishl_imm(slot32, 2);
    b.ins().jump(prio_hdr, &[]);

    b.switch_to_block(prio_hdr);
    let pm_cur = b.use_var(pm_var);
    let pm_nz = b.ins().icmp_imm(IntCC::NotEqual, pm_cur, 0);
    b.ins().brif(pm_nz, prio_body, &[], after_slot, &[]);

    b.switch_to_block(prio_body);
    let prio = b.ins().ctz(pm_cur);
    let pm_m1 = b.ins().iadd_imm(pm_cur, -1);
    let pm_rem = b.ins().band(pm_cur, pm_m1);
    b.def_var(pm_var, pm_rem);

    let bucket = b.ins().bor(slot_shl2, prio);
    let b_ext = b.ins().uextend(ptr_ty, bucket);
    let b_off4 = b.ins().ishl_imm(b_ext, 2);
    let len_addr = b.ins().iadd(wlen_ptr, b_off4);
    let len = b.ins().load(types::I32, flags, len_addr, 0);
    b.ins().store(flags, zero32, len_addr, 0);
    let len_nz = b.ins().icmp_imm(IntCC::NotEqual, len, 0);
    b.ins().brif(len_nz, prio_call, &[], prio_next, &[]);

    b.switch_to_block(prio_call);
    b.seal_block(prio_call);
    let wdata = b
        .ins()
        .load(ptr_ty, flags, ctx, offset_of!(JitCtx, wheel_data) as i32);
    let cap = b
        .ins()
        .load(types::I32, flags, ctx, offset_of!(JitCtx, bucket_cap) as i32);
    let cap_ext = b.ins().uextend(ptr_ty, cap);
    let base_idx = b.ins().imul(b_ext, cap_ext);
    let base_off = b.ins().ishl_imm(base_idx, 2);
    let due_ptr = b.ins().iadd(wdata, base_off);
    b.ins().call(fire_batch_ref, &[ctx, due_ptr, len]);
    b.ins().jump(prio_next, &[]);

    b.switch_to_block(prio_next);
    b.seal_block(prio_next);
    b.ins().jump(prio_hdr, &[]);

    b.seal_block(prio_body);
    b.seal_block(prio_hdr);

    b.switch_to_block(after_slot);
    b.seal_block(after_slot);
    let pend = b.ins().load(
        types::I32,
        flags,
        ctx,
        offset_of!(JitCtx, has_pending_promote) as i32,
    );
    let has_pend = b.ins().icmp_imm(IntCC::NotEqual, pend, 0);
    b.ins().brif(has_pend, exit_blk, &[], out_check_hdr, &[]);

    b.switch_to_block(out_check_hdr);
    b.seal_block(out_check_hdr);
    let has_out = b.ins().icmp_imm(IntCC::NotEqual, out_cnt, 0);
    b.def_var(out_idx_var, zero32);
    b.ins().brif(has_out, out_loop_hdr, &[], outer_hdr, &[]);

    b.switch_to_block(out_loop_hdr);
    let oi = b.use_var(out_idx_var);
    let more_out = b.ins().icmp(IntCC::UnsignedLessThan, oi, out_cnt);
    b.ins().brif(more_out, out_loop_body, &[], outer_hdr, &[]);

    b.switch_to_block(out_loop_body);
    b.seal_block(out_loop_body);
    let oi_ext = b.ins().uextend(ptr_ty, oi);
    let nid_off = b.ins().ishl_imm(oi_ext, 2);
    let nid_addr = b.ins().iadd(out_nodes_ptr, nid_off);
    let nid = b.ins().load(types::I32, flags, nid_addr, 0);
    let nid_ext = b.ins().uextend(ptr_ty, nid);
    let st_addr = b.ins().iadd(state_ptr, nid_ext);
    let cur_st = b.ins().uload8(types::I32, flags, st_addr, 0);
    let last_addr = b.ins().iadd(out_last_ptr, oi_ext);
    let prev_st = b.ins().uload8(types::I32, flags, last_addr, 0);
    let out_changed = b.ins().icmp(IntCC::NotEqual, cur_st, prev_st);
    let oi_next = b.ins().iadd_imm(oi, 1);
    b.def_var(out_idx_var, oi_next);
    b.ins().brif(out_changed, exit_blk, &[], out_loop_hdr, &[]);
    b.seal_block(out_loop_hdr);

    b.seal_block(check_wm);
    b.seal_block(outer_hdr);

    b.switch_to_block(exit_blk);
    b.seal_block(exit_blk);
    b.ins().return_(&[]);
    b.finalize();
}

struct Imports {
    cold_fire: FuncId,
    cold_notify: FuncId,
    torch_held_back: FuncId,
    torch_burns_out: FuncId,
    cold_fanout: FuncId,
    lock_bank: FuncId,
    sched_d2: [FuncId; 4],
    sched_any: FuncId,
    chunk_sig: cranelift_codegen::ir::Signature,
}

struct FuncRefs {
    cold_fire: cranelift_codegen::ir::FuncRef,
    cold_notify: cranelift_codegen::ir::FuncRef,
    torch_held_back: cranelift_codegen::ir::FuncRef,
    torch_burns_out: cranelift_codegen::ir::FuncRef,
    cold_fanout: cranelift_codegen::ir::FuncRef,
    lock_bank: cranelift_codegen::ir::FuncRef,
    sched_d2: [cranelift_codegen::ir::FuncRef; 4],
    sched_any: cranelift_codegen::ir::FuncRef,
    chunk_sig_ref: cranelift_codegen::ir::SigRef,
}

/// Lean register set: ONLY `ctx`, `state`, and `sched` stay pinned across the
/// entire function (zero register pressure, zero `flush_to_ctx` / `reload_from_ctx`!).
struct Regs {
    ctx: Value,
    state: Value,
    sched: Value,
    ptr_ty: types::Type,
}

impl Regs {
    fn load_entry(b: &mut FunctionBuilder, ctx: Value, ptr_ty: types::Type) -> Self {
        let flags = MemFlags::trusted();
        let state = b
            .ins()
            .load(ptr_ty, flags, ctx, offset_of!(JitCtx, state) as i32);
        let sched = b
            .ins()
            .load(ptr_ty, flags, ctx, offset_of!(JitCtx, scheduled) as i32);
        Self {
            ctx,
            state,
            sched,
            ptr_ty,
        }
    }

    fn load_ctx(&self, b: &mut FunctionBuilder, ty: types::Type, offset: usize) -> Value {
        b.ins().load(ty, MemFlags::trusted(), self.ctx, offset as i32)
    }

    #[inline]
    fn inc_updates(&self, b: &mut FunctionBuilder) {
        let flags = MemFlags::trusted();
        let u = b
            .ins()
            .load(types::I64, flags, self.ctx, offset_of!(JitCtx, total_updates) as i32);
        let u1 = b.ins().iadd_imm(u, 1);
        b.ins()
            .store(flags, u1, self.ctx, offset_of!(JitCtx, total_updates) as i32);
    }
}

fn declare_refs(
    module: &mut JITModule,
    func: &mut cranelift_codegen::ir::Function,
    imports: &Imports,
) -> FuncRefs {
    FuncRefs {
        cold_fire: module.declare_func_in_func(imports.cold_fire, func),
        cold_notify: module.declare_func_in_func(imports.cold_notify, func),
        torch_held_back: module.declare_func_in_func(imports.torch_held_back, func),
        torch_burns_out: module.declare_func_in_func(imports.torch_burns_out, func),
        cold_fanout: module.declare_func_in_func(imports.cold_fanout, func),
        lock_bank: module.declare_func_in_func(imports.lock_bank, func),
        sched_d2: [
            module.declare_func_in_func(imports.sched_d2[0], func),
            module.declare_func_in_func(imports.sched_d2[1], func),
            module.declare_func_in_func(imports.sched_d2[2], func),
            module.declare_func_in_func(imports.sched_d2[3], func),
        ],
        sched_any: module.declare_func_in_func(imports.sched_any, func),
        chunk_sig_ref: func.import_signature(imports.chunk_sig.clone()),
    }
}

#[allow(clippy::too_many_arguments)]
fn compile_fire_batch_fn(
    module: &mut JITModule,
    func: &mut cranelift_codegen::ir::Function,
    fb_ctx: &mut FunctionBuilderContext,
    graph: &TickGraph,
    inline_limit: usize,
    has_chunks: bool,
    ptr_ty: types::Type,
    imports: &Imports,
) {
    let refs = declare_refs(module, func, imports);
    let mut b = FunctionBuilder::new(func, fb_ctx);
    let entry = b.create_block();
    b.append_block_params_for_function_params(entry);
    b.switch_to_block(entry);
    b.seal_block(entry);

    let ctx = b.block_params(entry)[0];
    let due_ptr = b.block_params(entry)[1];
    let due_len = b.block_params(entry)[2];

    let regs = Regs::load_entry(&mut b, ctx, ptr_ty);
    let flags = MemFlags::trusted();
    let chunks_ptr = b
        .ins()
        .load(ptr_ty, flags, ctx, offset_of!(JitCtx, chunks) as i32);

    let i_var = b.declare_var(types::I32);
    let zero32 = b.ins().iconst(types::I32, 0);
    b.def_var(i_var, zero32);

    let loop_hdr = b.create_block();
    let loop_body = b.create_block();
    let loop_next = b.create_block();
    let exit_blk = b.create_block();

    b.ins().jump(loop_hdr, &[]);

    b.switch_to_block(loop_hdr);
    let i_cur = b.use_var(i_var);
    let has_more = b.ins().icmp(IntCC::UnsignedLessThan, i_cur, due_len);
    b.ins().brif(has_more, loop_body, &[], exit_blk, &[]);

    b.switch_to_block(loop_body);
    let i_ext = b.ins().uextend(ptr_ty, i_cur);
    let i_off = b.ins().ishl_imm(i_ext, 2);
    let elem_addr = b.ins().iadd(due_ptr, i_off);
    let id = b.ins().load(types::I32, flags, elem_addr, 0);

    // Clear scheduled bit: `sched[id >> 6] &= !(1u64 << (id & 63))`
    let word_idx32 = b.ins().ushr_imm(id, 6);
    let word_idx = b.ins().uextend(ptr_ty, word_idx32);
    let word_off = b.ins().ishl_imm(word_idx, 3);
    let word_addr = b.ins().iadd(regs.sched, word_off);
    let word_val = b.ins().load(types::I64, flags, word_addr, 0);
    let bit_idx = b.ins().band_imm(id, 63);
    let one64 = b.ins().iconst(types::I64, 1);
    let bit_mask = b.ins().ishl(one64, bit_idx);
    let inv_mask = b.ins().bnot(bit_mask);
    let cleared = b.ins().band(word_val, inv_mask);
    b.ins().store(flags, cleared, word_addr, 0);

    let out_of_inline = b.create_block();
    if inline_limit > 0 {
        let mut targets = Vec::with_capacity(inline_limit);
        for _ in 0..inline_limit {
            targets.push(b.create_block());
        }
        let jt_calls: Vec<_> = targets
            .iter()
            .map(|&blk| b.func.dfg.block_call(blk, &[]))
            .collect();
        let default_call = b.func.dfg.block_call(out_of_inline, &[]);
        let jt = b.create_jump_table(JumpTableData::new(default_call, &jt_calls));
        b.ins().br_table(id, jt);

        for (gate_id, &blk) in targets.iter().enumerate() {
            b.switch_to_block(blk);
            b.seal_block(blk);
            emit_gate_fire(&mut b, &regs, &refs, graph, gate_id as u32, loop_next);
        }
    } else {
        b.ins().jump(out_of_inline, &[]);
    }

    b.switch_to_block(out_of_inline);
    b.seal_block(out_of_inline);
    if has_chunks {
        let chunk_blk = b.create_block();
        let cold_blk = b.create_block();
        let rel = b.ins().iadd_imm(id, -(inline_limit as i64));
        let c_idx32 = b.ins().ushr_imm(rel, 8);
        let c_idx = b.ins().uextend(ptr_ty, c_idx32);
        let c_off = b.ins().ishl_imm(c_idx, 3);
        let fn_addr = b.ins().iadd(chunks_ptr, c_off);
        let fn_ptr = b.ins().load(ptr_ty, flags, fn_addr, 0);
        let has_fn = b.ins().icmp_imm(IntCC::NotEqual, fn_ptr, 0);
        b.ins().brif(has_fn, chunk_blk, &[], cold_blk, &[]);

        b.switch_to_block(chunk_blk);
        b.seal_block(chunk_blk);
        b.ins()
            .call_indirect(refs.chunk_sig_ref, fn_ptr, &[ctx, id]);
        b.ins().jump(loop_next, &[]);

        b.switch_to_block(cold_blk);
        b.seal_block(cold_blk);
        b.ins().call(refs.cold_fire, &[ctx, id]);
        b.ins().jump(loop_next, &[]);
    } else {
        b.ins().call(refs.cold_fire, &[ctx, id]);
        b.ins().jump(loop_next, &[]);
    }

    b.switch_to_block(loop_next);
    let i_inc = b.ins().iadd_imm(i_cur, 1);
    b.def_var(i_var, i_inc);
    b.ins().jump(loop_hdr, &[]);

    b.seal_block(loop_body);
    b.seal_block(loop_next);
    b.seal_block(loop_hdr);

    b.switch_to_block(exit_blk);
    b.seal_block(exit_blk);
    b.ins().return_(&[]);
    b.finalize();
}

#[allow(clippy::too_many_arguments)]
fn compile_chunk_fn(
    module: &mut JITModule,
    func: &mut cranelift_codegen::ir::Function,
    fb_ctx: &mut FunctionBuilderContext,
    graph: &TickGraph,
    start: usize,
    end: usize,
    ptr_ty: types::Type,
    imports: &Imports,
) {
    let refs = declare_refs(module, func, imports);
    let mut b = FunctionBuilder::new(func, fb_ctx);
    let entry = b.create_block();
    b.append_block_params_for_function_params(entry);
    b.switch_to_block(entry);
    b.seal_block(entry);

    let ctx = b.block_params(entry)[0];
    let id = b.block_params(entry)[1];
    let regs = Regs::load_entry(&mut b, ctx, ptr_ty);
    let exit_blk = b.create_block();
    let count = end - start;
    let rel = b.ins().iadd_imm(id, -(start as i64));

    let mut targets = Vec::with_capacity(count);
    for _ in 0..count {
        targets.push(b.create_block());
    }
    let jt_calls: Vec<_> = targets
        .iter()
        .map(|&blk| b.func.dfg.block_call(blk, &[]))
        .collect();
    let default_call = b.func.dfg.block_call(exit_blk, &[]);
    let jt = b.create_jump_table(JumpTableData::new(default_call, &jt_calls));
    b.ins().br_table(rel, jt);

    for (offset, &blk) in targets.iter().enumerate() {
        b.switch_to_block(blk);
        b.seal_block(blk);
        emit_gate_fire(&mut b, &regs, &refs, graph, (start + offset) as u32, exit_blk);
    }

    b.switch_to_block(exit_blk);
    b.seal_block(exit_blk);
    b.ins().return_(&[]);
    b.finalize();
}

// ---------------------------------------------------------------------------
// Compact per-gate native IR emission helpers
// ---------------------------------------------------------------------------

#[inline]
fn is_digital_edge(graph: &TickGraph, e: TickEdge) -> bool {
    e.loss == 0
        || (!graph
            .topo
            .external_nodes
            .get(e.src as usize)
            .copied()
            .unwrap_or(false)
            && !matches!(
                graph.topo.nodes[e.src as usize].kind,
                TickNodeKind::Comparator { .. } | TickNodeKind::WireProbe
            ))
}

#[inline]
fn load_state_byte(b: &mut FunctionBuilder, regs: &Regs, node_id: u32) -> Value {
    b.ins()
        .uload8(types::I32, MemFlags::trusted(), regs.state, node_id as i32)
}

#[inline]
fn store_state_byte(b: &mut FunctionBuilder, regs: &Regs, node_id: u32, val: Value) {
    b.ins()
        .istore8(MemFlags::trusted(), val, regs.state, node_id as i32);
}

#[inline]
fn unaligned_notrap() -> MemFlags {
    let mut f = MemFlags::new();
    f.set_notrap();
    f
}

#[inline]
fn emit_schedule_call(
    b: &mut FunctionBuilder,
    regs: &Regs,
    refs: &FuncRefs,
    dst: u32,
    delay: u8,
    prio: usize,
) {
    let dst_v = b.ins().iconst(types::I32, i64::from(dst));
    if delay == 2 {
        b.ins().call(refs.sched_d2[prio], &[regs.ctx, dst_v]);
    } else {
        let packed = b
            .ins()
            .iconst(types::I32, (i64::from(delay) << 2) | (prio as i64));
        b.ins().call(refs.sched_any, &[regs.ctx, dst_v, packed]);
    }
}

fn emit_eval_bool(
    b: &mut FunctionBuilder,
    regs: &Regs,
    graph: &TickGraph,
    const_floor: u8,
    edges: &[TickEdge],
) -> Value {
    if const_floor > 0 {
        return b.ins().iconst(types::I32, 1);
    }
    if edges.is_empty() {
        return b.ins().iconst(types::I32, 0);
    }
    let all_digital = edges.iter().all(|&e| is_digital_edge(graph, e));
    if all_digital {
        let mut acc = load_state_byte(b, regs, edges[0].src);
        for &e in &edges[1..] {
            let v = load_state_byte(b, regs, e.src);
            acc = b.ins().bor(acc, v);
        }
        return b.ins().band_imm(acc, 15);
    }
    let zero = b.ins().iconst(types::I32, 0);
    let one = b.ins().iconst(types::I32, 1);
    let mut acc = zero;
    for &e in edges {
        let v = load_state_byte(b, regs, e.src);
        let out = b.ins().band_imm(v, 15);
        let active = if e.loss == 0 || is_digital_edge(graph, e) {
            b.ins().icmp_imm(IntCC::NotEqual, out, 0)
        } else {
            b.ins()
                .icmp_imm(IntCC::UnsignedGreaterThan, out, i64::from(e.loss))
        };
        let bit = b.ins().select(active, one, zero);
        acc = b.ins().bor(acc, bit);
    }
    acc
}

fn emit_eval_analog(
    b: &mut FunctionBuilder,
    regs: &Regs,
    const_floor: u8,
    edges: &[TickEdge],
) -> Value {
    if const_floor == 15 || edges.is_empty() {
        return b.ins().iconst(types::I32, i64::from(const_floor));
    }
    let zero = b.ins().iconst(types::I32, 0);
    let mut acc = if const_floor == 0 {
        let e0 = edges[0];
        let v = load_state_byte(b, regs, e0.src);
        let out = b.ins().band_imm(v, 15);
        if e0.loss == 0 {
            out
        } else {
            let gt = b
                .ins()
                .icmp_imm(IntCC::UnsignedGreaterThan, out, i64::from(e0.loss));
            let diff = b.ins().iadd_imm(out, -i64::from(e0.loss));
            b.ins().select(gt, diff, zero)
        }
    } else {
        b.ins().iconst(types::I32, i64::from(const_floor))
    };
    let rest = if const_floor == 0 { &edges[1..] } else { edges };
    for &e in rest {
        let v = load_state_byte(b, regs, e.src);
        let out = b.ins().band_imm(v, 15);
        let sig = if e.loss == 0 {
            out
        } else {
            let gt = b
                .ins()
                .icmp_imm(IntCC::UnsignedGreaterThan, out, i64::from(e.loss));
            let diff = b.ins().iadd_imm(out, -i64::from(e.loss));
            b.ins().select(gt, diff, zero)
        };
        acc = b.ins().umax(acc, sig);
    }
    acc
}

fn emit_eval_comparator(
    b: &mut FunctionBuilder,
    regs: &Regs,
    graph: &TickGraph,
    node: &TickNode,
) -> Value {
    let TickNodeKind::Comparator {
        subtract,
        container_direct,
        container_through,
        ..
    } = node.kind
    else {
        unreachable!();
    };
    let rs = node.rear_start as usize;
    let re = rs + node.rear_len as usize;
    let ss = node.side_start as usize;
    let se = ss + node.side_len as usize;

    let rear = if let Some(c_dir) = container_direct {
        b.ins().iconst(types::I32, i64::from(c_dir))
    } else {
        let r = emit_eval_analog(b, regs, node.rear_const, &graph.topo.rear_edges[rs..re]);
        if let Some(c_thr) = container_through {
            let lt15 = b.ins().icmp_imm(IntCC::UnsignedLessThan, r, 15);
            let cv = b.ins().iconst(types::I32, i64::from(c_thr));
            b.ins().select(lt15, cv, r)
        } else {
            r
        }
    };

    if node.side_const == 0 && node.side_len == 0 {
        return rear;
    }
    let side = emit_eval_analog(b, regs, node.side_const, &graph.topo.side_edges[ss..se]);
    let zero = b.ins().iconst(types::I32, 0);
    if subtract {
        let gt = b.ins().icmp(IntCC::UnsignedGreaterThan, rear, side);
        let diff = b.ins().isub(rear, side);
        b.ins().select(gt, diff, zero)
    } else {
        let s_gt_r = b.ins().icmp(IntCC::UnsignedGreaterThan, side, rear);
        b.ins().select(s_gt_r, zero, rear)
    }
}

/// Inline [`TickGraph::torch_went_dark`], after the torch's state was stored.
fn emit_torch_went_dark(b: &mut FunctionBuilder, regs: &Regs, refs: &FuncRefs, id: u32) {
    let flags = MemFlags::trusted();
    let tick = regs.load_ctx(b, types::I64, offset_of!(JitCtx, tick));
    let log = regs.load_ctx(b, regs.ptr_ty, offset_of!(JitCtx, torch_log));
    let entry = id as usize * size_of::<TorchLog>();
    let offs_at = (entry + offset_of!(TorchLog, offs)) as i32;
    let last_at = (entry + offset_of!(TorchLog, last)) as i32;
    let offs = b.ins().load(types::I64, flags, log, offs_at);
    let last = b.ins().load(types::I64, flags, log, last_at);
    let age = b.ins().isub(tick, last);
    let shifted = b.ins().ishl(offs, age);
    let kept = b.ins().band_imm(shifted, TorchLog::WINDOW_BITS as i64);
    let in_window =
        b.ins().icmp_imm(IntCC::UnsignedLessThanOrEqual, age, TORCH_BURNOUT_WINDOW as i64);
    let zero = b.ins().iconst(types::I64, 0);
    let kept = b.ins().select(in_window, kept, zero);
    let offs = b.ins().bor_imm(kept, 1);
    b.ins().store(flags, offs, log, offs_at);
    b.ins().store(flags, tick, log, last_at);
    let count = b.ins().popcnt(offs);
    let hot =
        b.ins().icmp_imm(IntCC::UnsignedGreaterThanOrEqual, count, MAX_RECENT_TOGGLES as i64);
    let hot_blk = b.create_block();
    let next_blk = b.create_block();
    b.ins().brif(hot, hot_blk, &[], next_blk, &[]);
    b.switch_to_block(hot_blk);
    b.seal_block(hot_blk);
    let id_v = b.ins().iconst(types::I32, i64::from(id));
    b.ins().call(refs.torch_burns_out, &[regs.ctx, id_v]);
    b.ins().jump(next_blk, &[]);
    b.switch_to_block(next_blk);
    b.seal_block(next_blk);
}

fn emit_if_not_scheduled(
    b: &mut FunctionBuilder,
    regs: &Regs,
    dst: u32,
    body: impl FnOnce(&mut FunctionBuilder),
) {
    let flags = MemFlags::trusted();
    let word_byte_off = ((dst as usize) >> 6) * 8;
    let bit_mask = 1u64 << (dst & 63);
    let word_val = b
        .ins()
        .load(types::I64, flags, regs.sched, word_byte_off as i32);
    let masked = b.ins().band_imm(word_val, bit_mask as i64);
    let is_sched = b.ins().icmp_imm(IntCC::NotEqual, masked, 0);
    let run_blk = b.create_block();
    let skip_blk = b.create_block();
    b.ins().brif(is_sched, skip_blk, &[], run_blk, &[]);
    b.switch_to_block(run_blk);
    b.seal_block(run_blk);
    body(b);
    b.ins().jump(skip_blk, &[]);
    b.switch_to_block(skip_blk);
    b.seal_block(skip_blk);
}

/// Emit inline Cranelift `I8X16` SIMD LockBank broadcast (zero `host_lock_bank` C-ABI call!).
fn emit_lock_bank_inline(
    b: &mut FunctionBuilder,
    regs: &Regs,
    refs: &FuncRefs,
    graph: &TickGraph,
    bank_id: u32,
    locked: bool,
) {
    let bank = graph.topo.lock_banks[bank_id as usize];
    let base = bank.base as usize;
    let len = bank.len as usize;
    if len > MAX_INLINE_LOCK_BANK_LANES || (!locked && bank.rear_len != 1) {
        let bid_v = b.ins().iconst(types::I32, i64::from(bank_id));
        let on_v = b.ins().iconst(types::I32, i64::from(u8::from(locked)));
        b.ins().call(refs.lock_bank, &[regs.ctx, bid_v, on_v]);
        return;
    }

    let unaligned = unaligned_notrap();
    let trusted = MemFlags::trusted();

    if locked {
        let mut off = 0usize;
        if len >= 16 {
            let c16 = b.ins().iconst(types::I8, 16);
            let v16 = b.ins().splat(types::I8X16, c16);
            while off + 16 <= len {
                let disp = (base + off) as i32;
                let v = b.ins().load(types::I8X16, unaligned, regs.state, disp);
                let v_or = b.ins().bor(v, v16);
                b.ins().store(unaligned, v_or, regs.state, disp);
                off += 16;
            }
        }
        while off + 8 <= len {
            let disp = (base + off) as i32;
            let v = b.ins().load(types::I64, unaligned, regs.state, disp);
            let c = b.ins().iconst(types::I64, 0x1010_1010_1010_1010u64 as i64);
            let v_or = b.ins().bor(v, c);
            b.ins().store(unaligned, v_or, regs.state, disp);
            off += 8;
        }
        while off + 4 <= len {
            let disp = (base + off) as i32;
            let v = b.ins().load(types::I32, unaligned, regs.state, disp);
            let c = b.ins().iconst(types::I32, 0x1010_1010u32 as i64);
            let v_or = b.ins().bor(v, c);
            b.ins().store(unaligned, v_or, regs.state, disp);
            off += 4;
        }
        while off < len {
            let disp = (base + off) as i32;
            let v = b.ins().uload8(types::I32, trusted, regs.state, disp);
            let v_or = b.ins().bor_imm(v, 16);
            b.ins().istore8(trusted, v_or, regs.state, disp);
            off += 1;
        }
        return;
    }

    // Unlocking: clear bit 4 across `base..base+len`, diff against rear inputs in
    // 16-lane `I8X16` SIMD chunks (`vhigh_bits` + `ctz` bit-scan), and schedule changes!
    let rears_start = bank.rears_start as usize;
    let delay = bank.delay;
    let prioritize = bank.prioritize;
    let mut off = 0usize;

    if len >= 16 {
        let c15 = b.ins().iconst(types::I8, 15);
        let v15 = b.ins().splat(types::I8X16, c15);
        let c0 = b.ins().iconst(types::I8, 0);
        let vzero = b.ins().splat(types::I8X16, c0);
        let prio_vh = b.ins().iconst(types::I32, PRIO_VERY_HIGH as i64);
        let prio_h = b.ins().iconst(types::I32, PRIO_HIGH as i64);

        while off + 16 <= len {
            let st_base = base + off;
            let v_cur_raw = b
                .ins()
                .load(types::I8X16, unaligned, regs.state, st_base as i32);
            let v_cur = b.ins().band(v_cur_raw, v15);
            b.ins().store(unaligned, v_cur, regs.state, st_base as i32);

            let v_rear_raw = if bank.rear_contiguous {
                let r_base = bank.rear_base as usize + off;
                b.ins()
                    .load(types::I8X16, unaligned, regs.state, r_base as i32)
            } else {
                let mut acc = vzero;
                for k in 0..16 {
                    let r_id = graph.topo.lock_bank_rears[rears_start + off + k];
                    let rv = b.ins().load(types::I8, trusted, regs.state, r_id as i32);
                    acc = b.ins().insertlane(acc, rv, k as u8);
                }
                acc
            };
            let v_rear = b.ins().band(v_rear_raw, v15);
            let cur_z = b.ins().icmp(IntCC::Equal, v_cur, vzero);
            let rear_z = b.ins().icmp(IntCC::Equal, v_rear, vzero);
            let diff = b.ins().bxor(cur_z, rear_z);
            let mask = b.ins().vhigh_bits(types::I32, diff);
            let any_diff = b.ins().icmp_imm(IntCC::NotEqual, mask, 0);

            let loop_hdr = b.create_block();
            let loop_body = b.create_block();
            let done_chunk = b.create_block();
            let m_var = b.declare_var(types::I32);
            b.def_var(m_var, mask);
            b.ins().brif(any_diff, loop_hdr, &[], done_chunk, &[]);

            b.switch_to_block(loop_hdr);
            let m_cur = b.use_var(m_var);
            let m_nz = b.ins().icmp_imm(IntCC::NotEqual, m_cur, 0);
            b.ins().brif(m_nz, loop_body, &[], done_chunk, &[]);

            b.switch_to_block(loop_body);
            let lane = b.ins().ctz(m_cur);
            let m_m1 = b.ins().iadd_imm(m_cur, -1);
            let m_rem = b.ins().band(m_cur, m_m1);
            b.def_var(m_var, m_rem);

            let d_idx = b.ins().iadd_imm(lane, st_base as i64);
            if prioritize {
                if delay == 2 {
                    b.ins()
                        .call(refs.sched_d2[PRIO_EXTREMELY_HIGH], &[regs.ctx, d_idx]);
                } else {
                    let packed = b.ins().iconst(
                        types::I32,
                        (i64::from(delay) << 2) | (PRIO_EXTREMELY_HIGH as i64),
                    );
                    b.ins().call(refs.sched_any, &[regs.ctx, d_idx, packed]);
                }
            } else {
                let d_ext = b.ins().uextend(regs.ptr_ty, d_idx);
                let st_addr = b.ins().iadd(regs.state, d_ext);
                let cur_b = b.ins().uload8(types::I32, trusted, st_addr, 0);
                let cur_on = b.ins().icmp_imm(IntCC::NotEqual, cur_b, 0);
                let prio = b.ins().select(cur_on, prio_vh, prio_h);
                let packed = b.ins().bor_imm(prio, i64::from(delay) << 2);
                b.ins().call(refs.sched_any, &[regs.ctx, d_idx, packed]);
            }
            b.ins().jump(loop_hdr, &[]);

            b.seal_block(loop_body);
            b.seal_block(loop_hdr);
            b.switch_to_block(done_chunk);
            b.seal_block(done_chunk);

            off += 16;
        }
    }

    // Scalar inline tail for remaining `< 16` lanes.
    while off < len {
        let d_id = (base + off) as u32;
        let r_id = if bank.rear_contiguous {
            bank.rear_base + off as u32
        } else {
            graph.topo.lock_bank_rears[rears_start + off]
        };
        let st = load_state_byte(b, regs, d_id);
        let cur_out = b.ins().band_imm(st, 15);
        store_state_byte(b, regs, d_id, cur_out);

        let r_st = load_state_byte(b, regs, r_id);
        let r_out = b.ins().band_imm(r_st, 15);
        let cur_on = b.ins().icmp_imm(IntCC::NotEqual, cur_out, 0);
        let r_on = b.ins().icmp_imm(IntCC::NotEqual, r_out, 0);
        let diff = b.ins().icmp(IntCC::NotEqual, cur_on, r_on);

        let s_blk = b.create_block();
        let next_blk = b.create_block();
        b.ins().brif(diff, s_blk, &[], next_blk, &[]);
        b.switch_to_block(s_blk);
        b.seal_block(s_blk);
        if prioritize {
            emit_schedule_call(b, regs, refs, d_id, delay, PRIO_EXTREMELY_HIGH);
            b.ins().jump(next_blk, &[]);
        } else {
            let off_blk = b.create_block();
            let on_blk = b.create_block();
            b.ins().brif(cur_on, off_blk, &[], on_blk, &[]);
            b.switch_to_block(off_blk);
            b.seal_block(off_blk);
            emit_schedule_call(b, regs, refs, d_id, delay, PRIO_VERY_HIGH);
            b.ins().jump(next_blk, &[]);
            b.switch_to_block(on_blk);
            b.seal_block(on_blk);
            emit_schedule_call(b, regs, refs, d_id, delay, PRIO_HIGH);
            b.ins().jump(next_blk, &[]);
        }
        b.switch_to_block(next_blk);
        b.seal_block(next_blk);
        off += 1;
    }
}

/// Emit inline Cranelift IR for notifying a collapsed [`TickNodeKind::DelayChain`].
#[allow(clippy::too_many_arguments)]
fn emit_delay_chain_notify(
    b: &mut FunctionBuilder,
    regs: &Regs,
    refs: &FuncRefs,
    graph: &TickGraph,
    dst: u32,
    src_on: bool,
    total_delay: u8,
    prioritize: bool,
    invert: bool,
    tail_is_torch: bool,
) {
    let flags = MemFlags::trusted();
    let c_idx = graph.topo.hot_nodes[dst as usize].side_ref as usize;
    let ch_off = (c_idx * size_of::<DelayChainState>()) as i64;
    let chains_ptr = b
        .ins()
        .load(regs.ptr_ty, flags, regs.ctx, offset_of!(JitCtx, chains) as i32);
    let ch_base = b.ins().iadd_imm(chains_ptr, ch_off);

    let tail_on = src_on ^ invert;
    let bit = i64::from(u8::from(tail_on));
    let last_in = b.ins().uload8(
        types::I32,
        flags,
        ch_base,
        offset_of!(DelayChainState, last_in) as i32,
    );
    let changed = b.ins().icmp_imm(IntCC::NotEqual, last_in, bit);
    let push_blk = b.create_block();
    let done_blk = b.create_block();
    b.ins().brif(changed, push_blk, &[], done_blk, &[]);

    b.switch_to_block(push_blk);
    b.seal_block(push_blk);
    let bit_v = b.ins().iconst(types::I32, bit);
    b.ins().istore8(
        flags,
        bit_v,
        ch_base,
        offset_of!(DelayChainState, last_in) as i32,
    );
    let head = b.ins().uload8(
        types::I32,
        flags,
        ch_base,
        offset_of!(DelayChainState, head) as i32,
    );
    let tail = b.ins().uload8(
        types::I32,
        flags,
        ch_base,
        offset_of!(DelayChainState, tail) as i32,
    );
    let was_empty = b.ins().icmp(IntCC::Equal, head, tail);

    let tick = b
        .ins()
        .load(types::I64, flags, regs.ctx, offset_of!(JitCtx, tick) as i32);
    let due = b.ins().iadd_imm(tick, i64::from(total_delay));
    let due32 = b.ins().ireduce(types::I32, due);
    let due15 = b.ins().band_imm(due32, 0x7FFF);
    let item_hi = b.ins().ishl_imm(due15, 1);
    let item = if bit != 0 {
        b.ins().bor_imm(item_hi, 1)
    } else {
        item_hi
    };
    let slot = b.ins().band_imm(tail, 15);
    let slot_ext = b.ins().uextend(regs.ptr_ty, slot);
    let slot_off = b.ins().ishl_imm(slot_ext, 1);
    let ring_addr = b.ins().iadd(ch_base, slot_off);
    b.ins().istore16(
        flags,
        item,
        ring_addr,
        offset_of!(DelayChainState, ring) as i32,
    );
    let tail_next = b.ins().iadd_imm(tail, 1);
    b.ins().istore8(
        flags,
        tail_next,
        ch_base,
        offset_of!(DelayChainState, tail) as i32,
    );

    let sched_blk = b.create_block();
    b.ins().brif(was_empty, sched_blk, &[], done_blk, &[]);
    b.switch_to_block(sched_blk);
    b.seal_block(sched_blk);
    let prio = if tail_is_torch {
        PRIO_NORMAL
    } else if prioritize {
        PRIO_EXTREMELY_HIGH
    } else if tail_on {
        PRIO_HIGH
    } else {
        PRIO_VERY_HIGH
    };
    emit_schedule_call(b, regs, refs, dst, total_delay, prio);
    b.ins().jump(done_blk, &[]);

    b.switch_to_block(done_blk);
    b.seal_block(done_blk);
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FanoutFilter {
    All,
    ObserversOnly,
    NonObserversOnly,
    /// Only targets that do NOT depend on compile-time `src_on` (general Comparators).
    GeneralComparatorsOnly,
    /// Everything except general Comparators (used in split `on`/`off` branches to avoid
    /// duplicating large `emit_eval_comparator` blocks twice).
    ExceptGeneralComparators,
}

#[inline]
fn is_general_comparator_target(graph: &TickGraph, src_id: u32, dst: u32) -> bool {
    let dn = &graph.topo.nodes[dst as usize];
    let TickNodeKind::Comparator {
        container_direct,
        container_through,
        ..
    } = dn.kind
    else {
        return false;
    };
    let fast_digital_cmp = dn.rear_len == 1
        && dn.side_len == 0
        && dn.rear_const == 0
        && dn.side_const == 0
        && container_direct.is_none()
        && container_through.is_none()
        && !graph
            .topo
            .external_nodes
            .get(src_id as usize)
            .copied()
            .unwrap_or(false)
        && !matches!(
            graph.topo.nodes[src_id as usize].kind,
            TickNodeKind::Comparator { .. } | TickNodeKind::WireProbe
        );
    !fast_digital_cmp
}

#[allow(clippy::too_many_arguments)]
fn emit_notify_fanout(
    b: &mut FunctionBuilder,
    regs: &Regs,
    refs: &FuncRefs,
    graph: &TickGraph,
    src_id: u32,
    src_on: bool,
    filter: FanoutFilter,
    depth: usize,
) {
    let s_idx = src_id as usize;
    let f_start = graph.topo.hot_nodes[s_idx].fanout_start as usize;
    let f_end = graph.topo.hot_nodes[s_idx + 1].fanout_start as usize;
    let f_len = f_end - f_start;
    if f_len == 0 {
        return;
    }
    let small_graph = graph.node_count() <= INLINE_LIMIT;
    let max_fanout_inline = if small_graph { 36 } else { 12 };
    let has_rear_bank_group = (f_start..f_end).any(|p| {
        let t = graph.topo.fanout_tagged[p] >> TAG_SHIFT;
        t == TAG_REAR_BANK_GROUP || t == TAG_BCAST_BANK || t == TAG_ANALOG_RC_EDGE
    });
    if (f_len > max_fanout_inline || has_rear_bank_group) && filter == FanoutFilter::All {
        let sid_v = b.ins().iconst(types::I32, i64::from(src_id));
        let on_v = b.ins().iconst(types::I32, i64::from(u8::from(src_on)));
        b.ins().call(refs.cold_fanout, &[regs.ctx, sid_v, on_v]);
        return;
    }

    let max_notify_inputs = if small_graph { 20 } else { 6 };
    for pos in f_start..f_end {
        let entry = graph.topo.fanout_tagged[pos];
        let tag = entry >> TAG_SHIFT;
        let dst = entry & NODE_ID_MASK;

        if tag == TAG_REAR_BANK_GROUP {
            if matches!(
                filter,
                FanoutFilter::ObserversOnly | FanoutFilter::GeneralComparatorsOnly
            ) {
                continue;
            }
            let g = graph.topo.rear_bank_groups[dst as usize];
            let es = g.entries_start as usize;
            let ee = es + usize::from(g.len);
            for bank_entry in &graph.topo.rear_bank_entries[es..ee] {
                let target_id = bank_entry.dst_tagged & NODE_ID_MASK;
                let dst_v = b.ins().iconst(types::I32, i64::from(target_id));
                b.ins().call(refs.cold_notify, &[regs.ctx, dst_v]);
            }
            continue;
        }

        if tag == TAG_BCAST_BANK {
            if matches!(
                filter,
                FanoutFilter::ObserversOnly | FanoutFilter::GeneralComparatorsOnly
            ) {
                continue;
            }
            let vb = graph.topo.vec_banks[dst as usize];
            for k in 0..u32::from(vb.len) {
                let dst_v = b.ins().iconst(types::I32, i64::from(vb.base + k));
                b.ins().call(refs.cold_notify, &[regs.ctx, dst_v]);
            }
            continue;
        }

        if tag == TAG_ANALOG_RC_EDGE {
            if matches!(
                filter,
                FanoutFilter::ObserversOnly | FanoutFilter::GeneralComparatorsOnly
            ) {
                continue;
            }
            let ae = graph.topo.analog_rc_edges[dst as usize];
            let dst_v = b
                .ins()
                .iconst(types::I32, i64::from(ae.sched_tagged & NODE_ID_MASK));
            b.ins().call(refs.cold_notify, &[regs.ctx, dst_v]);
            continue;
        }

        if tag == TAG_LOCK_BANK {
            if matches!(
                filter,
                FanoutFilter::ObserversOnly | FanoutFilter::GeneralComparatorsOnly
            ) {
                continue;
            }
            emit_lock_bank_inline(b, regs, refs, graph, dst, src_on);
            continue;
        }

        let dn = &graph.topo.nodes[dst as usize];
        let is_obs = matches!(dn.kind, TickNodeKind::Observer);
        match filter {
            FanoutFilter::All => {}
            FanoutFilter::ObserversOnly if !is_obs => continue,
            FanoutFilter::NonObserversOnly if is_obs => continue,
            FanoutFilter::GeneralComparatorsOnly
                if !is_general_comparator_target(graph, src_id, dst) =>
            {
                continue;
            }
            FanoutFilter::ExceptGeneralComparators
                if is_general_comparator_target(graph, src_id, dst) =>
            {
                continue;
            }
            _ => {}
        }

        let too_complex = usize::from(dn.rear_len) + usize::from(dn.side_len) > max_notify_inputs
            || (depth >= MAX_INLINE_NOTIFY_DEPTH
                && matches!(
                    dn.kind,
                    TickNodeKind::CopperBulb
                        | TickNodeKind::NoteBlock
                        | TickNodeKind::Trapdoor
                        | TickNodeKind::WireProbe
                        | TickNodeKind::Wall { .. }
                ));
        if too_complex {
            let dst_v = b.ins().iconst(types::I32, i64::from(dst));
            b.ins().call(refs.cold_notify, &[regs.ctx, dst_v]);
            continue;
        }

        let rs = dn.rear_start as usize;
        let re = rs + dn.rear_len as usize;
        let ss = dn.side_start as usize;
        let se = ss + dn.side_len as usize;

        match dn.kind {
            TickNodeKind::Repeater { delay, prioritize } => {
                if dn.rear_len == 1
                    && dn.side_len == 0
                    && dn.rear_const == 0
                    && dn.side_const == 0
                    && is_digital_edge(graph, graph.topo.rear_edges[rs])
                {
                    let cur = load_state_byte(b, regs, dst);
                    let need_sched = if src_on {
                        b.ins().icmp_imm(IntCC::Equal, cur, 0)
                    } else {
                        b.ins().icmp_imm(IntCC::NotEqual, cur, 0)
                    };
                    let s_blk = b.create_block();
                    let next_blk = b.create_block();
                    b.ins().brif(need_sched, s_blk, &[], next_blk, &[]);
                    b.switch_to_block(s_blk);
                    b.seal_block(s_blk);
                    let prio = if prioritize {
                        PRIO_EXTREMELY_HIGH
                    } else if src_on {
                        PRIO_HIGH
                    } else {
                        PRIO_VERY_HIGH
                    };
                    emit_schedule_call(b, regs, refs, dst, delay, prio);
                    b.ins().jump(next_blk, &[]);
                    b.switch_to_block(next_blk);
                    b.seal_block(next_blk);
                } else if dn.side_len == 0 && dn.side_const == 0 {
                    emit_if_not_scheduled(b, regs, dst, |b| {
                        let cur = load_state_byte(b, regs, dst);
                        let cur_on = b.ins().icmp_imm(IntCC::NotEqual, cur, 0);
                        let r_val = emit_eval_bool(
                            b,
                            regs,
                            graph,
                            dn.rear_const,
                            &graph.topo.rear_edges[rs..re],
                        );
                        let should_on = b.ins().icmp_imm(IntCC::NotEqual, r_val, 0);
                        let diff = b.ins().icmp(IntCC::NotEqual, cur_on, should_on);
                        let s_blk = b.create_block();
                        let done_blk = b.create_block();
                        b.ins().brif(diff, s_blk, &[], done_blk, &[]);
                        b.switch_to_block(s_blk);
                        b.seal_block(s_blk);
                        if prioritize {
                            emit_schedule_call(b, regs, refs, dst, delay, PRIO_EXTREMELY_HIGH);
                            b.ins().jump(done_blk, &[]);
                        } else {
                            let off_blk = b.create_block();
                            let on_blk = b.create_block();
                            b.ins().brif(cur_on, off_blk, &[], on_blk, &[]);
                            b.switch_to_block(off_blk);
                            b.seal_block(off_blk);
                            emit_schedule_call(b, regs, refs, dst, delay, PRIO_VERY_HIGH);
                            b.ins().jump(done_blk, &[]);
                            b.switch_to_block(on_blk);
                            b.seal_block(on_blk);
                            emit_schedule_call(b, regs, refs, dst, delay, PRIO_HIGH);
                            b.ins().jump(done_blk, &[]);
                        }
                        b.switch_to_block(done_blk);
                        b.seal_block(done_blk);
                    });
                } else {
                    let st = load_state_byte(b, regs, dst);
                    let cur_out = b.ins().band_imm(st, 15);
                    let side_v = emit_eval_bool(
                        b,
                        regs,
                        graph,
                        dn.side_const,
                        &graph.topo.side_edges[ss..se],
                    );
                    let is_locked = b.ins().icmp_imm(IntCC::NotEqual, side_v, 0);
                    let bit16 = b.ins().iconst(types::I32, 16);
                    let zero32 = b.ins().iconst(types::I32, 0);
                    let lock_bit = b.ins().select(is_locked, bit16, zero32);
                    let new_st = b.ins().bor(cur_out, lock_bit);
                    store_state_byte(b, regs, dst, new_st);

                    let unlocked_blk = b.create_block();
                    let next_blk = b.create_block();
                    b.ins().brif(is_locked, next_blk, &[], unlocked_blk, &[]);
                    b.switch_to_block(unlocked_blk);
                    b.seal_block(unlocked_blk);
                    emit_if_not_scheduled(b, regs, dst, |b| {
                        let r_val = emit_eval_bool(
                            b,
                            regs,
                            graph,
                            dn.rear_const,
                            &graph.topo.rear_edges[rs..re],
                        );
                        let should_on = b.ins().icmp_imm(IntCC::NotEqual, r_val, 0);
                        let cur_on = b.ins().icmp_imm(IntCC::NotEqual, cur_out, 0);
                        let diff = b.ins().icmp(IntCC::NotEqual, cur_on, should_on);
                        let s_blk = b.create_block();
                        let done_blk = b.create_block();
                        b.ins().brif(diff, s_blk, &[], done_blk, &[]);
                        b.switch_to_block(s_blk);
                        b.seal_block(s_blk);
                        if prioritize {
                            emit_schedule_call(b, regs, refs, dst, delay, PRIO_EXTREMELY_HIGH);
                            b.ins().jump(done_blk, &[]);
                        } else {
                            let off_blk = b.create_block();
                            let on_blk = b.create_block();
                            b.ins().brif(cur_on, off_blk, &[], on_blk, &[]);
                            b.switch_to_block(off_blk);
                            b.seal_block(off_blk);
                            emit_schedule_call(b, regs, refs, dst, delay, PRIO_VERY_HIGH);
                            b.ins().jump(done_blk, &[]);
                            b.switch_to_block(on_blk);
                            b.seal_block(on_blk);
                            emit_schedule_call(b, regs, refs, dst, delay, PRIO_HIGH);
                            b.ins().jump(done_blk, &[]);
                        }
                        b.switch_to_block(done_blk);
                        b.seal_block(done_blk);
                    });
                    b.ins().jump(next_blk, &[]);
                    b.switch_to_block(next_blk);
                    b.seal_block(next_blk);
                }
            }
            TickNodeKind::Torch => {
                if dn.rear_len == 1
                    && dn.rear_const == 0
                    && is_digital_edge(graph, graph.topo.rear_edges[rs])
                {
                    let cur = load_state_byte(b, regs, dst);
                    let need_sched = if src_on {
                        b.ins().icmp_imm(IntCC::NotEqual, cur, 0)
                    } else {
                        b.ins().icmp_imm(IntCC::Equal, cur, 0)
                    };
                    let s_blk = b.create_block();
                    let next_blk = b.create_block();
                    b.ins().brif(need_sched, s_blk, &[], next_blk, &[]);
                    b.switch_to_block(s_blk);
                    b.seal_block(s_blk);
                    emit_schedule_call(b, regs, refs, dst, 2, PRIO_NORMAL);
                    b.ins().jump(next_blk, &[]);
                    b.switch_to_block(next_blk);
                    b.seal_block(next_blk);
                } else {
                    emit_if_not_scheduled(b, regs, dst, |b| {
                        let cur = load_state_byte(b, regs, dst);
                        let lit = b.ins().icmp_imm(IntCC::NotEqual, cur, 0);
                        let r_val = emit_eval_bool(
                            b,
                            regs,
                            graph,
                            dn.rear_const,
                            &graph.topo.rear_edges[rs..re],
                        );
                        let powered = b.ins().icmp_imm(IntCC::NotEqual, r_val, 0);
                        let same = b.ins().icmp(IntCC::Equal, lit, powered);
                        let s_blk = b.create_block();
                        let done_blk = b.create_block();
                        b.ins().brif(same, s_blk, &[], done_blk, &[]);
                        b.switch_to_block(s_blk);
                        b.seal_block(s_blk);
                        emit_schedule_call(b, regs, refs, dst, 2, PRIO_NORMAL);
                        b.ins().jump(done_blk, &[]);
                        b.switch_to_block(done_blk);
                        b.seal_block(done_blk);
                    });
                }
            }
            TickNodeKind::Comparator {
                prioritize,
                container_direct,
                container_through,
                ..
            } => {
                // Ultra-compact 16-byte fast path when a 1-input comparator has no side/container
                // and is driven directly by a digital gate (output known at compile time: 15 or 0!).
                let fast_digital_cmp = dn.rear_len == 1
                    && dn.side_len == 0
                    && dn.rear_const == 0
                    && dn.side_const == 0
                    && container_direct.is_none()
                    && container_through.is_none()
                    && !graph
                        .topo
                        .external_nodes
                        .get(src_id as usize)
                        .copied()
                        .unwrap_or(false)
                    && !matches!(
                        graph.topo.nodes[src_id as usize].kind,
                        TickNodeKind::Comparator { .. } | TickNodeKind::WireProbe
                    );
                if fast_digital_cmp {
                    let loss = graph.topo.rear_edges[rs].loss;
                    let want_const = if src_on {
                        i64::from(15u8.saturating_sub(loss))
                    } else {
                        0i64
                    };
                    let cur = load_state_byte(b, regs, dst);
                    let diff = b.ins().icmp_imm(IntCC::NotEqual, cur, want_const);
                    let s_blk = b.create_block();
                    let next_blk = b.create_block();
                    b.ins().brif(diff, s_blk, &[], next_blk, &[]);
                    b.switch_to_block(s_blk);
                    b.seal_block(s_blk);
                    let prio = if prioritize { PRIO_HIGH } else { PRIO_NORMAL };
                    emit_schedule_call(b, regs, refs, dst, 2, prio);
                    b.ins().jump(next_blk, &[]);
                    b.switch_to_block(next_blk);
                    b.seal_block(next_blk);
                } else {
                    emit_if_not_scheduled(b, regs, dst, |b| {
                        let want = emit_eval_comparator(b, regs, graph, dn);
                        let cur = load_state_byte(b, regs, dst);
                        let cur_out = b.ins().band_imm(cur, 15);
                        let diff = b.ins().icmp(IntCC::NotEqual, want, cur_out);
                        let s_blk = b.create_block();
                        let done_blk = b.create_block();
                        b.ins().brif(diff, s_blk, &[], done_blk, &[]);
                        b.switch_to_block(s_blk);
                        b.seal_block(s_blk);
                        let prio = if prioritize { PRIO_HIGH } else { PRIO_NORMAL };
                        emit_schedule_call(b, regs, refs, dst, 2, prio);
                        b.ins().jump(done_blk, &[]);
                        b.switch_to_block(done_blk);
                        b.seal_block(done_blk);
                    });
                }
            }
            TickNodeKind::Lamp => {
                if dn.rear_len == 1
                    && dn.rear_const == 0
                    && is_digital_edge(graph, graph.topo.rear_edges[rs])
                {
                    let cur = load_state_byte(b, regs, dst);
                    if src_on {
                        let is_off = b.ins().icmp_imm(IntCC::Equal, cur, 0);
                        let on_blk = b.create_block();
                        let next_blk = b.create_block();
                        b.ins().brif(is_off, on_blk, &[], next_blk, &[]);
                        b.switch_to_block(on_blk);
                        b.seal_block(on_blk);
                        let v15 = b.ins().iconst(types::I32, 15);
                        store_state_byte(b, regs, dst, v15);
                        regs.inc_updates(b);
                        if dn.fanout_len > 0 && depth < MAX_INLINE_NOTIFY_DEPTH {
                            emit_notify_fanout(
                                b,
                                regs,
                                refs,
                                graph,
                                dst,
                                true,
                                FanoutFilter::All,
                                depth + 1,
                            );
                        } else if dn.fanout_len > 0 {
                            let d_v = b.ins().iconst(types::I32, i64::from(dst));
                            let one = b.ins().iconst(types::I32, 1);
                            b.ins().call(refs.cold_fanout, &[regs.ctx, d_v, one]);
                        }
                        b.ins().jump(next_blk, &[]);
                        b.switch_to_block(next_blk);
                        b.seal_block(next_blk);
                    } else {
                        let is_on = b.ins().icmp_imm(IntCC::NotEqual, cur, 0);
                        let s_blk = b.create_block();
                        let next_blk = b.create_block();
                        b.ins().brif(is_on, s_blk, &[], next_blk, &[]);
                        b.switch_to_block(s_blk);
                        b.seal_block(s_blk);
                        let dst_v = b.ins().iconst(types::I32, i64::from(dst));
                        b.ins().call(refs.cold_notify, &[regs.ctx, dst_v]);
                        b.ins().jump(next_blk, &[]);
                        b.switch_to_block(next_blk);
                        b.seal_block(next_blk);
                    }
                } else {
                    let dst_v = b.ins().iconst(types::I32, i64::from(dst));
                    b.ins().call(refs.cold_notify, &[regs.ctx, dst_v]);
                }
            }
            TickNodeKind::DelayChain {
                total_delay,
                prioritize,
                invert,
                tail_is_torch,
                ..
            } => {
                emit_delay_chain_notify(
                    b,
                    regs,
                    refs,
                    graph,
                    dst,
                    src_on,
                    total_delay,
                    prioritize,
                    invert,
                    tail_is_torch,
                );
            }
            TickNodeKind::Observer => {
                let cur = load_state_byte(b, regs, dst);
                let is_off = b.ins().icmp_imm(IntCC::Equal, cur, 0);
                let s_blk = b.create_block();
                let next_blk = b.create_block();
                b.ins().brif(is_off, s_blk, &[], next_blk, &[]);
                b.switch_to_block(s_blk);
                b.seal_block(s_blk);
                emit_schedule_call(b, regs, refs, dst, 2, PRIO_NORMAL);
                b.ins().jump(next_blk, &[]);
                b.switch_to_block(next_blk);
                b.seal_block(next_blk);
            }
            TickNodeKind::CopperBulb => {
                let st = load_state_byte(b, regs, dst);
                let old_pow_b = b.ins().band_imm(st, 16);
                let old_pow = b.ins().icmp_imm(IntCC::NotEqual, old_pow_b, 0);
                let new_pow = if dn.rear_len == 1
                    && dn.rear_const == 0
                    && is_digital_edge(graph, graph.topo.rear_edges[rs])
                {
                    b.ins().iconst(types::I8, i64::from(u8::from(src_on)))
                } else {
                    let r_val = emit_eval_bool(
                        b,
                        regs,
                        graph,
                        dn.rear_const,
                        &graph.topo.rear_edges[rs..re],
                    );
                    b.ins().icmp_imm(IntCC::NotEqual, r_val, 0)
                };
                let pow_changed = b.ins().icmp(IntCC::NotEqual, old_pow, new_pow);
                let flip_blk = b.create_block();
                let next_blk = b.create_block();
                b.ins().brif(pow_changed, flip_blk, &[], next_blk, &[]);

                b.switch_to_block(flip_blk);
                b.seal_block(flip_blk);
                let old_lit_v = b.ins().band_imm(st, 15);
                let old_lit = b.ins().icmp_imm(IntCC::NotEqual, old_lit_v, 0);
                // Rising edge toggles `lit`; falling edge preserves `lit`.
                let toggled_lit = b.ins().bxor(old_lit, new_pow);
                let v15 = b.ins().iconst(types::I32, 15);
                let v16 = b.ins().iconst(types::I32, 16);
                let v0 = b.ins().iconst(types::I32, 0);
                let lit_bits = b.ins().select(toggled_lit, v15, v0);
                let pow_bits = b.ins().select(new_pow, v16, v0);
                let new_st = b.ins().bor(lit_bits, pow_bits);
                store_state_byte(b, regs, dst, new_st);
                regs.inc_updates(b);
                if dn.fanout_len > 0 {
                    let lit_on_blk = b.create_block();
                    let lit_off_blk = b.create_block();
                    b.ins().brif(toggled_lit, lit_on_blk, &[], lit_off_blk, &[]);
                    b.switch_to_block(lit_on_blk);
                    b.seal_block(lit_on_blk);
                    emit_notify_fanout(
                        b,
                        regs,
                        refs,
                        graph,
                        dst,
                        true,
                        FanoutFilter::All,
                        depth + 1,
                    );
                    b.ins().jump(next_blk, &[]);
                    b.switch_to_block(lit_off_blk);
                    b.seal_block(lit_off_blk);
                    emit_notify_fanout(
                        b,
                        regs,
                        refs,
                        graph,
                        dst,
                        false,
                        FanoutFilter::All,
                        depth + 1,
                    );
                    b.ins().jump(next_blk, &[]);
                } else {
                    b.ins().jump(next_blk, &[]);
                }
                b.switch_to_block(next_blk);
                b.seal_block(next_blk);
            }
            TickNodeKind::NoteBlock | TickNodeKind::Trapdoor => {
                let on_val = if matches!(dn.kind, TickNodeKind::Trapdoor) {
                    15 | 16
                } else {
                    15
                };
                let st = load_state_byte(b, regs, dst);
                let old_pow_v = b.ins().band_imm(st, 15);
                let old_pow = b.ins().icmp_imm(IntCC::NotEqual, old_pow_v, 0);
                if dn.rear_len == 1
                    && dn.rear_const == 0
                    && is_digital_edge(graph, graph.topo.rear_edges[rs])
                {
                    let changed = if src_on {
                        b.ins().icmp_imm(IntCC::Equal, old_pow_v, 0)
                    } else {
                        b.ins().icmp_imm(IntCC::NotEqual, old_pow_v, 0)
                    };
                    let flip_blk = b.create_block();
                    let next_blk = b.create_block();
                    b.ins().brif(changed, flip_blk, &[], next_blk, &[]);
                    b.switch_to_block(flip_blk);
                    b.seal_block(flip_blk);
                    let nv = b
                        .ins()
                        .iconst(types::I32, if src_on { on_val } else { 0 });
                    store_state_byte(b, regs, dst, nv);
                    regs.inc_updates(b);
                    emit_notify_fanout(
                        b,
                        regs,
                        refs,
                        graph,
                        dst,
                        src_on,
                        FanoutFilter::All,
                        depth + 1,
                    );
                    b.ins().jump(next_blk, &[]);
                    b.switch_to_block(next_blk);
                    b.seal_block(next_blk);
                } else {
                    let r_val = emit_eval_bool(
                        b,
                        regs,
                        graph,
                        dn.rear_const,
                        &graph.topo.rear_edges[rs..re],
                    );
                    let new_pow = b.ins().icmp_imm(IntCC::NotEqual, r_val, 0);
                    let changed = b.ins().icmp(IntCC::NotEqual, old_pow, new_pow);
                    let flip_blk = b.create_block();
                    let next_blk = b.create_block();
                    b.ins().brif(changed, flip_blk, &[], next_blk, &[]);
                    b.switch_to_block(flip_blk);
                    b.seal_block(flip_blk);
                    let von = b.ins().iconst(types::I32, on_val);
                    let v0 = b.ins().iconst(types::I32, 0);
                    let nv = b.ins().select(new_pow, von, v0);
                    store_state_byte(b, regs, dst, nv);
                    regs.inc_updates(b);
                    if dn.fanout_len > 0 {
                        let on_blk = b.create_block();
                        let off_blk = b.create_block();
                        b.ins().brif(new_pow, on_blk, &[], off_blk, &[]);
                        b.switch_to_block(on_blk);
                        b.seal_block(on_blk);
                        emit_notify_fanout(
                            b,
                            regs,
                            refs,
                            graph,
                            dst,
                            true,
                            FanoutFilter::All,
                            depth + 1,
                        );
                        b.ins().jump(next_blk, &[]);
                        b.switch_to_block(off_blk);
                        b.seal_block(off_blk);
                        emit_notify_fanout(
                            b,
                            regs,
                            refs,
                            graph,
                            dst,
                            false,
                            FanoutFilter::All,
                            depth + 1,
                        );
                        b.ins().jump(next_blk, &[]);
                    } else {
                        b.ins().jump(next_blk, &[]);
                    }
                    b.switch_to_block(next_blk);
                    b.seal_block(next_blk);
                }
            }
            TickNodeKind::WireProbe => {
                let old_p = load_state_byte(b, regs, dst);
                let new_p = emit_eval_analog(
                    b,
                    regs,
                    dn.rear_const,
                    &graph.topo.rear_edges[rs..re],
                );
                let changed = b.ins().icmp(IntCC::NotEqual, old_p, new_p);
                let flip_blk = b.create_block();
                let next_blk = b.create_block();
                b.ins().brif(changed, flip_blk, &[], next_blk, &[]);
                b.switch_to_block(flip_blk);
                b.seal_block(flip_blk);
                store_state_byte(b, regs, dst, new_p);
                emit_notify_fanout(
                    b,
                    regs,
                    refs,
                    graph,
                    dst,
                    true,
                    FanoutFilter::ObserversOnly,
                    depth + 1,
                );
                b.ins().jump(next_blk, &[]);
                b.switch_to_block(next_blk);
                b.seal_block(next_blk);
            }
            TickNodeKind::Wall { wall_idx } => {
                let spec = &graph.topo.wall_nodes[wall_idx as usize];
                let lut_start = spec.lut_start as usize;
                let lut_end = lut_start + usize::from(spec.lut_len);
                let lut = &graph.topo.wall_luts[lut_start..lut_end];

                // Fast path A: 1 binary input, 2 reachable states, no per-observer filtering
                // (e.g., 32-block vertical wallstone bus driven by 1 trapdoor) -> 4 CPU instructions!
                if dn.rear_len == 1
                    && spec.num_states == 2
                    && lut.len() == 2
                    && spec.input_radices[0] <= 1
                    && spec.obs_filters.is_empty()
                {
                    let new_s_const = lut[usize::from(src_on)];
                    let old_s = load_state_byte(b, regs, dst);
                    let changed = b
                        .ins()
                        .icmp_imm(IntCC::NotEqual, old_s, i64::from(new_s_const));
                    let flip_blk = b.create_block();
                    let next_blk = b.create_block();
                    b.ins().brif(changed, flip_blk, &[], next_blk, &[]);
                    b.switch_to_block(flip_blk);
                    b.seal_block(flip_blk);
                    let nv = b.ins().iconst(types::I32, i64::from(new_s_const));
                    store_state_byte(b, regs, dst, nv);
                    regs.inc_updates(b);
                    emit_notify_fanout(
                        b,
                        regs,
                        refs,
                        graph,
                        dst,
                        new_s_const != 0,
                        FanoutFilter::All,
                        depth + 1,
                    );
                    b.ins().jump(next_blk, &[]);
                    b.switch_to_block(next_blk);
                    b.seal_block(next_blk);
                } else {
                    // General multi-input / multi-state wallstone LUT (<= 64 entries)
                    let mut lut_idx = b.ins().iconst(types::I32, 0);
                    for (k, &mode) in spec.input_radices.iter().enumerate() {
                        let src = graph.topo.rear_edges[rs + k].src;
                        let sv = load_state_byte(b, regs, src);
                        let (digit, radix) = match mode {
                            0 => {
                                let m = b.ins().band_imm(sv, 15);
                                let nz = b.ins().icmp_imm(IntCC::NotEqual, m, 0);
                                (b.ins().uextend(types::I32, nz), 2i64)
                            }
                            1 => {
                                let m = b.ins().band_imm(sv, 16);
                                let nz = b.ins().icmp_imm(IntCC::NotEqual, m, 0);
                                (b.ins().uextend(types::I32, nz), 2i64)
                            }
                            r => (sv, i64::from(r)),
                        };
                        if k == 0 {
                            lut_idx = digit;
                        } else if radix == 2 {
                            let sh = b.ins().ishl_imm(lut_idx, 1);
                            lut_idx = b.ins().bor(sh, digit);
                        } else {
                            let mul = b.ins().imul_imm(lut_idx, radix);
                            lut_idx = b.ins().iadd(mul, digit);
                        }
                    }

                    let is_identity = lut
                        .iter()
                        .enumerate()
                        .all(|(k, &v)| usize::from(v) == k);
                    let new_s = if is_identity {
                        lut_idx
                    } else {
                        let luts_ptr = b.ins().load(
                            regs.ptr_ty,
                            MemFlags::trusted(),
                            regs.ctx,
                            offset_of!(JitCtx, wall_luts) as i32,
                        );
                        let base_ptr = b.ins().iadd_imm(luts_ptr, i64::from(spec.lut_start));
                        let idx_ext = if regs.ptr_ty == types::I64 {
                            b.ins().uextend(types::I64, lut_idx)
                        } else {
                            lut_idx
                        };
                        let addr = b.ins().iadd(base_ptr, idx_ext);
                        b.ins().uload8(types::I32, MemFlags::trusted(), addr, 0)
                    };

                    let old_s = load_state_byte(b, regs, dst);
                    let changed = b.ins().icmp(IntCC::NotEqual, old_s, new_s);
                    let flip_blk = b.create_block();
                    let next_blk = b.create_block();
                    b.ins().brif(changed, flip_blk, &[], next_blk, &[]);
                    b.switch_to_block(flip_blk);
                    b.seal_block(flip_blk);
                    store_state_byte(b, regs, dst, new_s);
                    regs.inc_updates(b);

                    let df_start = graph.topo.hot_nodes[dst as usize].fanout_start as usize;
                    let df_end = graph.topo.hot_nodes[dst as usize + 1].fanout_start as usize;
                    let mut obs_maps_ptr: Option<Value> = None;
                    for &fentry in &graph.topo.fanout_tagged[df_start..df_end] {
                        let fan_dst = fentry & NODE_ID_MASK;
                        if matches!(
                            graph.topo.nodes[fan_dst as usize].kind,
                            TickNodeKind::Observer
                        ) {
                            if let Some(&(_, map_start)) =
                                spec.obs_filters.iter().find(|&&(oid, _)| oid == fan_dst)
                            {
                                let ptr = *obs_maps_ptr.get_or_insert_with(|| {
                                    b.ins().load(
                                        regs.ptr_ty,
                                        MemFlags::trusted(),
                                        regs.ctx,
                                        offset_of!(JitCtx, wall_obs_maps) as i32,
                                    )
                                });
                                let mbase = b.ins().iadd_imm(ptr, i64::from(map_start));
                                let old_ext = if regs.ptr_ty == types::I64 {
                                    b.ins().uextend(types::I64, old_s)
                                } else {
                                    old_s
                                };
                                let new_ext = if regs.ptr_ty == types::I64 {
                                    b.ins().uextend(types::I64, new_s)
                                } else {
                                    new_s
                                };
                                let oaddr = b.ins().iadd(mbase, old_ext);
                                let naddr = b.ins().iadd(mbase, new_ext);
                                let ocls =
                                    b.ins().uload8(types::I32, MemFlags::trusted(), oaddr, 0);
                                let ncls =
                                    b.ins().uload8(types::I32, MemFlags::trusted(), naddr, 0);
                                let cdiff = b.ins().icmp(IntCC::NotEqual, ocls, ncls);
                                let check_obs_blk = b.create_block();
                                let skip_obs_blk = b.create_block();
                                b.ins().brif(cdiff, check_obs_blk, &[], skip_obs_blk, &[]);
                                b.switch_to_block(check_obs_blk);
                                b.seal_block(check_obs_blk);
                                let cur_o = load_state_byte(b, regs, fan_dst);
                                let o_off = b.ins().icmp_imm(IntCC::Equal, cur_o, 0);
                                let sched_blk = b.create_block();
                                b.ins().brif(o_off, sched_blk, &[], skip_obs_blk, &[]);
                                b.switch_to_block(sched_blk);
                                b.seal_block(sched_blk);
                                emit_schedule_call(b, regs, refs, fan_dst, 2, PRIO_NORMAL);
                                b.ins().jump(skip_obs_blk, &[]);
                                b.switch_to_block(skip_obs_blk);
                                b.seal_block(skip_obs_blk);
                            } else {
                                let cur_o = load_state_byte(b, regs, fan_dst);
                                let o_off = b.ins().icmp_imm(IntCC::Equal, cur_o, 0);
                                let sched_blk = b.create_block();
                                let skip_obs_blk = b.create_block();
                                b.ins().brif(o_off, sched_blk, &[], skip_obs_blk, &[]);
                                b.switch_to_block(sched_blk);
                                b.seal_block(sched_blk);
                                emit_schedule_call(b, regs, refs, fan_dst, 2, PRIO_NORMAL);
                                b.ins().jump(skip_obs_blk, &[]);
                                b.switch_to_block(skip_obs_blk);
                                b.seal_block(skip_obs_blk);
                            }
                        } else {
                            let fd_v = b.ins().iconst(types::I32, i64::from(fan_dst));
                            b.ins().call(refs.cold_notify, &[regs.ctx, fd_v]);
                        }
                    }
                    b.ins().jump(next_blk, &[]);
                    b.switch_to_block(next_blk);
                    b.seal_block(next_blk);
                }
            }
            TickNodeKind::Lever | TickNodeKind::Button { .. } => {}
        }
    }
}

fn fanout_has_observer(graph: &TickGraph, src_id: u32) -> bool {
    let s_idx = src_id as usize;
    let f_start = graph.topo.hot_nodes[s_idx].fanout_start as usize;
    let f_end = graph.topo.hot_nodes[s_idx + 1].fanout_start as usize;
    for pos in f_start..f_end {
        let entry = graph.topo.fanout_tagged[pos];
        if (entry >> TAG_SHIFT) == TAG_LOCK_BANK
            || (entry >> TAG_SHIFT) == TAG_REAR_BANK_GROUP
            || (entry >> TAG_SHIFT) == TAG_BCAST_BANK
            || (entry >> TAG_SHIFT) == TAG_ANALOG_RC_EDGE
        {
            continue;
        }
        let dst = (entry & NODE_ID_MASK) as usize;
        if matches!(graph.topo.nodes[dst].kind, TickNodeKind::Observer) {
            return true;
        }
    }
    false
}

fn emit_gate_fire(
    b: &mut FunctionBuilder,
    regs: &Regs,
    refs: &FuncRefs,
    graph: &TickGraph,
    id: u32,
    done_blk: Block,
) {
    let n = &graph.topo.nodes[id as usize];
    let max_fire_inputs = if (id as usize) < INLINE_LIMIT && graph.node_count() <= 16_384 {
        24
    } else {
        10
    };
    if usize::from(n.rear_len) + usize::from(n.side_len) > max_fire_inputs {
        let id_v = b.ins().iconst(types::I32, i64::from(id));
        b.ins().call(refs.cold_fire, &[regs.ctx, id_v]);
        b.ins().jump(done_blk, &[]);
        return;
    }

    let rs = n.rear_start as usize;
    let re = rs + n.rear_len as usize;

    match n.kind {
        TickNodeKind::Repeater { delay, .. } => {
            let st = load_state_byte(b, regs, id);
            let has_lock = n.side_len > 0 || n.side_const > 0;
            if has_lock {
                let locked = b.ins().band_imm(st, 16);
                let is_locked = b.ins().icmp_imm(IntCC::NotEqual, locked, 0);
                let run_blk = b.create_block();
                b.ins().brif(is_locked, done_blk, &[], run_blk, &[]);
                b.switch_to_block(run_blk);
                b.seal_block(run_blk);
            }
            let r_val = emit_eval_bool(
                b,
                regs,
                graph,
                n.rear_const,
                &graph.topo.rear_edges[rs..re],
            );
            let should_on = b.ins().icmp_imm(IntCC::NotEqual, r_val, 0);
            let cur_out = if has_lock {
                b.ins().band_imm(st, 15)
            } else {
                st
            };
            let powered = b.ins().icmp_imm(IntCC::NotEqual, cur_out, 0);

            let is_on_blk = b.create_block();
            let is_off_blk = b.create_block();
            b.ins().brif(powered, is_on_blk, &[], is_off_blk, &[]);

            b.switch_to_block(is_on_blk);
            b.seal_block(is_on_blk);
            let turn_off_blk = b.create_block();
            b.ins().brif(should_on, done_blk, &[], turn_off_blk, &[]);
            b.switch_to_block(turn_off_blk);
            b.seal_block(turn_off_blk);
            let v0 = b.ins().iconst(types::I32, 0);
            store_state_byte(b, regs, id, v0);
            regs.inc_updates(b);
            emit_notify_fanout(b, regs, refs, graph, id, false, FanoutFilter::All, 0);
            b.ins().jump(done_blk, &[]);

            b.switch_to_block(is_off_blk);
            b.seal_block(is_off_blk);
            let v15 = b.ins().iconst(types::I32, 15);
            store_state_byte(b, regs, id, v15);
            regs.inc_updates(b);
            let stretch_blk = b.create_block();
            let notify_on_blk = b.create_block();
            b.ins()
                .brif(should_on, notify_on_blk, &[], stretch_blk, &[]);
            b.switch_to_block(stretch_blk);
            b.seal_block(stretch_blk);
            emit_schedule_call(b, regs, refs, id, delay, PRIO_VERY_HIGH);
            b.ins().jump(notify_on_blk, &[]);
            b.switch_to_block(notify_on_blk);
            b.seal_block(notify_on_blk);
            emit_notify_fanout(b, regs, refs, graph, id, true, FanoutFilter::All, 0);
            b.ins().jump(done_blk, &[]);
        }
        TickNodeKind::Torch => {
            let st = load_state_byte(b, regs, id);
            let lit = b.ins().icmp_imm(IntCC::NotEqual, st, 0);
            let r_val = emit_eval_bool(
                b,
                regs,
                graph,
                n.rear_const,
                &graph.topo.rear_edges[rs..re],
            );
            let powered = b.ins().icmp_imm(IntCC::NotEqual, r_val, 0);
            let lit_blk = b.create_block();
            let dark_blk = b.create_block();
            b.ins().brif(lit, lit_blk, &[], dark_blk, &[]);

            b.switch_to_block(lit_blk);
            b.seal_block(lit_blk);
            let turn_off = b.create_block();
            b.ins().brif(powered, turn_off, &[], done_blk, &[]);
            b.switch_to_block(turn_off);
            b.seal_block(turn_off);
            regs.inc_updates(b);
            let v0 = b.ins().iconst(types::I32, 0);
            store_state_byte(b, regs, id, v0);
            emit_torch_went_dark(b, regs, refs, id);
            emit_notify_fanout(b, regs, refs, graph, id, false, FanoutFilter::All, 0);
            b.ins().jump(done_blk, &[]);

            b.switch_to_block(dark_blk);
            b.seal_block(dark_blk);
            let flags = MemFlags::trusted();
            let tick = regs.load_ctx(b, types::I64, offset_of!(JitCtx, tick));
            let until_ptr = regs.load_ctx(b, regs.ptr_ty, offset_of!(JitCtx, burnout_until));
            let until = b.ins().load(types::I64, flags, until_ptr, 0);
            let maybe = b.ins().icmp(IntCC::UnsignedLessThanOrEqual, tick, until);
            let check_blk = b.create_block();
            let free_blk = b.create_block();
            b.ins().brif(maybe, check_blk, &[], free_blk, &[]);
            b.switch_to_block(check_blk);
            b.seal_block(check_blk);
            let id_v = b.ins().iconst(types::I32, i64::from(id));
            let call = b.ins().call(refs.torch_held_back, &[regs.ctx, id_v]);
            let held_back = b.inst_results(call)[0];
            b.ins().brif(held_back, done_blk, &[], free_blk, &[]);
            b.switch_to_block(free_blk);
            b.seal_block(free_blk);
            let light_blk = b.create_block();
            b.ins().brif(powered, done_blk, &[], light_blk, &[]);
            b.switch_to_block(light_blk);
            b.seal_block(light_blk);
            regs.inc_updates(b);
            let v15 = b.ins().iconst(types::I32, 15);
            store_state_byte(b, regs, id, v15);
            emit_notify_fanout(b, regs, refs, graph, id, true, FanoutFilter::All, 0);
            b.ins().jump(done_blk, &[]);
        }
        TickNodeKind::Comparator { .. } => {
            let want = emit_eval_comparator(b, regs, graph, n);
            let cur = load_state_byte(b, regs, id);
            let cur_out = b.ins().band_imm(cur, 15);
            let changed = b.ins().icmp(IntCC::NotEqual, want, cur_out);
            let do_change = b.create_block();
            b.ins().brif(changed, do_change, &[], done_blk, &[]);
            b.switch_to_block(do_change);
            b.seal_block(do_change);
            store_state_byte(b, regs, id, want);
            regs.inc_updates(b);

            let has_obs = fanout_has_observer(graph, id);
            let f_start = graph.topo.hot_nodes[id as usize].fanout_start as usize;
            let f_end = graph.topo.hot_nodes[id as usize + 1].fanout_start as usize;
            let f_len = f_end - f_start;
            let small_graph = graph.node_count() <= INLINE_LIMIT;
            let max_fanout_inline = if small_graph { 36 } else { 12 };
            let split_gen_cmps = !has_obs
                && f_len > 2
                && f_len <= max_fanout_inline
                && (f_start..f_end).any(|p| {
                    let e = graph.topo.fanout_tagged[p];
                    (e >> TAG_SHIFT) != TAG_LOCK_BANK
                        && (e >> TAG_SHIFT) != TAG_REAR_BANK_GROUP
                        && (e >> TAG_SHIFT) != TAG_BCAST_BANK
                        && (e >> TAG_SHIFT) != TAG_ANALOG_RC_EDGE
                        && is_general_comparator_target(graph, id, e & NODE_ID_MASK)
                });
            let want_nz = b.ins().icmp_imm(IntCC::NotEqual, want, 0);
            let on_blk = b.create_block();
            let off_blk = b.create_block();
            b.ins().brif(want_nz, on_blk, &[], off_blk, &[]);

            if split_gen_cmps {
                let shared_cmp_blk = b.create_block();
                b.switch_to_block(on_blk);
                b.seal_block(on_blk);
                emit_notify_fanout(
                    b,
                    regs,
                    refs,
                    graph,
                    id,
                    true,
                    FanoutFilter::ExceptGeneralComparators,
                    0,
                );
                b.ins().jump(shared_cmp_blk, &[]);

                b.switch_to_block(off_blk);
                b.seal_block(off_blk);
                emit_notify_fanout(
                    b,
                    regs,
                    refs,
                    graph,
                    id,
                    false,
                    FanoutFilter::ExceptGeneralComparators,
                    0,
                );
                b.ins().jump(shared_cmp_blk, &[]);

                b.switch_to_block(shared_cmp_blk);
                b.seal_block(shared_cmp_blk);
                emit_notify_fanout(
                    b,
                    regs,
                    refs,
                    graph,
                    id,
                    true,
                    FanoutFilter::GeneralComparatorsOnly,
                    0,
                );
                b.ins().jump(done_blk, &[]);
            } else {
                b.switch_to_block(on_blk);
                b.seal_block(on_blk);
                if has_obs {
                    // Only notify watching observers if `powered` transitioned `false -> true`.
                    let was_off = b.ins().icmp_imm(IntCC::Equal, cur_out, 0);
                    let obs_blk = b.create_block();
                    let rest_blk = b.create_block();
                    b.ins().brif(was_off, obs_blk, &[], rest_blk, &[]);
                    b.switch_to_block(obs_blk);
                    b.seal_block(obs_blk);
                    emit_notify_fanout(
                        b,
                        regs,
                        refs,
                        graph,
                        id,
                        true,
                        FanoutFilter::ObserversOnly,
                        0,
                    );
                    b.ins().jump(rest_blk, &[]);
                    b.switch_to_block(rest_blk);
                    b.seal_block(rest_blk);
                    emit_notify_fanout(
                        b,
                        regs,
                        refs,
                        graph,
                        id,
                        true,
                        FanoutFilter::NonObserversOnly,
                        0,
                    );
                } else {
                    emit_notify_fanout(b, regs, refs, graph, id, true, FanoutFilter::All, 0);
                }
                b.ins().jump(done_blk, &[]);

                b.switch_to_block(off_blk);
                b.seal_block(off_blk);
                emit_notify_fanout(b, regs, refs, graph, id, false, FanoutFilter::All, 0);
                b.ins().jump(done_blk, &[]);
            }
        }
        TickNodeKind::Lamp => {
            let raw = load_state_byte(b, regs, id);
            let requeued = b.ins().band_imm(raw, i64::from(LAMP_REQUEUED));
            let requeued_blk = b.create_block();
            let fire_blk = b.create_block();
            b.ins().brif(requeued, requeued_blk, &[], fire_blk, &[]);
            b.switch_to_block(requeued_blk);
            b.seal_block(requeued_blk);
            // The later check is still queued: undo the caller's clear.
            let lit = b.ins().band_imm(raw, 15);
            store_state_byte(b, regs, id, lit);
            let flags = MemFlags::trusted();
            let word_off = ((id >> 6) * 8) as i32;
            let word = b.ins().load(types::I64, flags, regs.sched, word_off);
            let bit = b.ins().iconst(types::I64, (1u64 << (id & 63)) as i64);
            let word = b.ins().bor(word, bit);
            b.ins().store(flags, word, regs.sched, word_off);
            b.ins().jump(fire_blk, &[]);
            b.switch_to_block(fire_blk);
            b.seal_block(fire_blk);
            let st = b.ins().band_imm(raw, 15);
            let is_on = b.ins().icmp_imm(IntCC::NotEqual, st, 0);
            let check_r = b.create_block();
            b.ins().brif(is_on, check_r, &[], done_blk, &[]);
            b.switch_to_block(check_r);
            b.seal_block(check_r);
            let r_val = emit_eval_bool(
                b,
                regs,
                graph,
                n.rear_const,
                &graph.topo.rear_edges[rs..re],
            );
            let r_zero = b.ins().icmp_imm(IntCC::Equal, r_val, 0);
            let off_blk = b.create_block();
            b.ins().brif(r_zero, off_blk, &[], done_blk, &[]);
            b.switch_to_block(off_blk);
            b.seal_block(off_blk);
            let v0 = b.ins().iconst(types::I32, 0);
            store_state_byte(b, regs, id, v0);
            regs.inc_updates(b);
            emit_notify_fanout(b, regs, refs, graph, id, false, FanoutFilter::All, 0);
            b.ins().jump(done_blk, &[]);
        }
        TickNodeKind::Button { .. } => {
            let st = load_state_byte(b, regs, id);
            let is_on = b.ins().icmp_imm(IntCC::NotEqual, st, 0);
            let off_blk = b.create_block();
            b.ins().brif(is_on, off_blk, &[], done_blk, &[]);
            b.switch_to_block(off_blk);
            b.seal_block(off_blk);
            let v0 = b.ins().iconst(types::I32, 0);
            store_state_byte(b, regs, id, v0);
            regs.inc_updates(b);
            emit_notify_fanout(b, regs, refs, graph, id, false, FanoutFilter::All, 0);
            b.ins().jump(done_blk, &[]);
        }
        TickNodeKind::Observer => {
            let st = load_state_byte(b, regs, id);
            let is_on = b.ins().icmp_imm(IntCC::NotEqual, st, 0);
            regs.inc_updates(b);
            let fall_blk = b.create_block();
            let rise_blk = b.create_block();
            b.ins().brif(is_on, fall_blk, &[], rise_blk, &[]);

            b.switch_to_block(fall_blk);
            b.seal_block(fall_blk);
            let v0 = b.ins().iconst(types::I32, 0);
            store_state_byte(b, regs, id, v0);
            emit_notify_fanout(b, regs, refs, graph, id, false, FanoutFilter::All, 0);
            b.ins().jump(done_blk, &[]);

            b.switch_to_block(rise_blk);
            b.seal_block(rise_blk);
            let v15 = b.ins().iconst(types::I32, 15);
            store_state_byte(b, regs, id, v15);
            // Match vanilla `ObserverBlock.tick`: watchers schedule BEFORE self turn-off!
            emit_notify_fanout(
                b,
                regs,
                refs,
                graph,
                id,
                true,
                FanoutFilter::ObserversOnly,
                0,
            );
            emit_schedule_call(b, regs, refs, id, 2, PRIO_NORMAL);
            emit_notify_fanout(
                b,
                regs,
                refs,
                graph,
                id,
                true,
                FanoutFilter::NonObserversOnly,
                0,
            );
            b.ins().jump(done_blk, &[]);
        }
        TickNodeKind::DelayChain {
            prioritize,
            tail_is_torch,
            ..
        } => {
            let flags = MemFlags::trusted();
            let c_idx = graph.topo.hot_nodes[id as usize].side_ref as usize;
            let ch_off = (c_idx * size_of::<DelayChainState>()) as i64;
            let chains_ptr = b.ins().load(
                regs.ptr_ty,
                flags,
                regs.ctx,
                offset_of!(JitCtx, chains) as i32,
            );
            let ch_base = b.ins().iadd_imm(chains_ptr, ch_off);
            let head = b.ins().uload8(
                types::I32,
                flags,
                ch_base,
                offset_of!(DelayChainState, head) as i32,
            );
            let tail = b.ins().uload8(
                types::I32,
                flags,
                ch_base,
                offset_of!(DelayChainState, tail) as i32,
            );
            let is_empty = b.ins().icmp(IntCC::Equal, head, tail);
            let pop_blk = b.create_block();
            b.ins().brif(is_empty, done_blk, &[], pop_blk, &[]);

            b.switch_to_block(pop_blk);
            b.seal_block(pop_blk);
            let slot = b.ins().band_imm(head, 15);
            let slot_ext = b.ins().uextend(regs.ptr_ty, slot);
            let slot_off = b.ins().ishl_imm(slot_ext, 1);
            let ring_addr = b.ins().iadd(ch_base, slot_off);
            let item = b.ins().uload16(
                types::I32,
                flags,
                ring_addr,
                offset_of!(DelayChainState, ring) as i32,
            );
            let head_next_raw = b.ins().iadd_imm(head, 1);
            let head_next = b.ins().band_imm(head_next_raw, 255);
            b.ins().istore8(
                flags,
                head_next,
                ch_base,
                offset_of!(DelayChainState, head) as i32,
            );

            regs.inc_updates(b);
            let next_bit = b.ins().band_imm(item, 1);
            let next_on = b.ins().icmp_imm(IntCC::NotEqual, next_bit, 0);
            let on_blk = b.create_block();
            let off_blk = b.create_block();
            let told_blk = b.create_block();
            b.ins().brif(next_on, on_blk, &[], off_blk, &[]);

            b.switch_to_block(on_blk);
            b.seal_block(on_blk);
            let v15 = b.ins().iconst(types::I32, 15);
            store_state_byte(b, regs, id, v15);
            emit_notify_fanout(b, regs, refs, graph, id, true, FanoutFilter::All, 0);
            b.ins().jump(told_blk, &[]);

            b.switch_to_block(off_blk);
            b.seal_block(off_blk);
            let v0 = b.ins().iconst(types::I32, 0);
            store_state_byte(b, regs, id, v0);
            emit_notify_fanout(b, regs, refs, graph, id, false, FanoutFilter::All, 0);
            b.ins().jump(told_blk, &[]);

            // Re-arm only after telling the readers, see `TickGraph::fire_delay_chain`.
            b.switch_to_block(told_blk);
            b.seal_block(told_blk);
            let has_more = b.ins().icmp(IntCC::NotEqual, head_next, tail);
            let resched_blk = b.create_block();
            b.ins().brif(has_more, resched_blk, &[], done_blk, &[]);

            b.switch_to_block(resched_blk);
            b.seal_block(resched_blk);
            let nslot = b.ins().band_imm(head_next, 15);
            let nslot_ext = b.ins().uextend(regs.ptr_ty, nslot);
            let nslot_off = b.ins().ishl_imm(nslot_ext, 1);
            let nring_addr = b.ins().iadd(ch_base, nslot_off);
            let next_item = b.ins().uload16(
                types::I32,
                flags,
                nring_addr,
                offset_of!(DelayChainState, ring) as i32,
            );
            let next_due15 = b.ins().ushr_imm(next_item, 1);
            let tick = b
                .ins()
                .load(types::I64, flags, regs.ctx, offset_of!(JitCtx, tick) as i32);
            let tick32 = b.ins().ireduce(types::I32, tick);
            let diff = b.ins().isub(next_due15, tick32);
            let rem_raw = b.ins().band_imm(diff, 0x7FFF);
            let one32 = b.ins().iconst(types::I32, 1);
            let rem = b.ins().umax(rem_raw, one32);
            let prio = if tail_is_torch {
                b.ins().iconst(types::I32, PRIO_NORMAL as i64)
            } else if prioritize {
                b.ins().iconst(types::I32, PRIO_EXTREMELY_HIGH as i64)
            } else {
                let nb = b.ins().band_imm(next_item, 1);
                let nb_nz = b.ins().icmp_imm(IntCC::NotEqual, nb, 0);
                let ph = b.ins().iconst(types::I32, PRIO_HIGH as i64);
                let pvh = b.ins().iconst(types::I32, PRIO_VERY_HIGH as i64);
                b.ins().select(nb_nz, ph, pvh)
            };
            let rem_shl2 = b.ins().ishl_imm(rem, 2);
            let packed = b.ins().bor(rem_shl2, prio);
            let id_v = b.ins().iconst(types::I32, i64::from(id));
            b.ins().call(refs.sched_any, &[regs.ctx, id_v, packed]);
            b.ins().jump(done_blk, &[]);
        }
        TickNodeKind::Lever
        | TickNodeKind::CopperBulb
        | TickNodeKind::NoteBlock
        | TickNodeKind::Trapdoor
        | TickNodeKind::WireProbe
        | TickNodeKind::Wall { .. } => {
            b.ins().jump(done_blk, &[]);
        }
    }
}
