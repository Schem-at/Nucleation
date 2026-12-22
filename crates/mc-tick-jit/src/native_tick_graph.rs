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
//! - Rust `Vec::push` overhead via a flat fixed-stride 128-bucket timing wheel
//!   driven by 5 shared 12-instruction Cranelift scheduling helpers (keeping
//!   generated code ~10-15x smaller so it stays inside L1 I-cache).
//!
//! Cold gates (`>= K`), collapsed [`TickNodeKind::DelayChain`]s, and Auto-SLP
//! SIMD [`LockBank`]s seamlessly invoke shared runtime helpers operating on the
//! exact same live `state`, `scheduled`, and flat timing wheel — preserving
//! 100.0000% tick-for-tick exactness with `mc-tick` on every circuit.

use std::mem::offset_of;
use std::time::Instant;

use cranelift_codegen::ir::condcodes::IntCC;
use cranelift_codegen::ir::{
    types, AbiParam, Block, InstBuilder, JumpTableData, MemFlags, UserFuncName, Value,
};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext};
use cranelift_jit::{ArenaMemoryProvider, JITBuilder, JITModule};
use cranelift_module::{default_libcall_names, FuncId, Linkage, Module};
use mc_tick::{Pos, Simulation};

use crate::tick_graph::{
    simd_or_16, simd_unlock_and_diff_16_buf, simd_unlock_and_diff_16_contiguous, GateRef,
    TickEdge, TickGraph, TickNode, TickNodeKind, KIND_BUTTON, KIND_COMPARATOR, KIND_DELAY_CHAIN,
    KIND_LAMP, KIND_LEVER, KIND_REPEATER, KIND_TORCH, META_CHAIN_INVERT_BIT,
    META_CHAIN_TAIL_TORCH_BIT, META_PRIO_BIT, NODE_ID_MASK, PRIO_EXTREMELY_HIGH, PRIO_HIGH,
    PRIO_NORMAL, PRIO_VERY_HIGH, TAG_LOCK_BANK, TAG_SHIFT, WHEEL_MASK, WHEEL_SIZE,
};
use crate::CompileError;

/// Number of hottest gates (`0..INLINE_LIMIT`) dispatched directly inside `fire_batch`
/// with zero function-call overhead across the entire priority bucket.
const INLINE_LIMIT: usize = 512;
/// Number of gates per out-of-line native chunk function for gates `INLINE_LIMIT..jit_limit`.
const CHUNK_SIZE: usize = 256;
/// Initial capacity per `(slot, prio)` bucket in the flat 128-bucket timing wheel.
const INIT_BUCKET_CAP: usize = 512;
const NUM_BUCKETS: usize = WHEEL_SIZE * 4;

type FireBatchFn = unsafe extern "C" fn(*mut JitCtx, *const u32, u32);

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
    _pad: u32,
    host: *mut NativeHost,
    chunks: *const usize,
}

/// Heap-pinned runtime storage owned by [`NativeTickGraph`] and accessed by
/// both native Cranelift code and cold/SIMD/DelayChain runtime callbacks.
struct NativeHost {
    graph: TickGraph,
    wheel_data: Vec<u32>,
    wheel_len: [u32; NUM_BUCKETS],
    prio_mask: [u8; WHEEL_SIZE],
    bucket_cap: usize,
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
        self.wheel_data = new_data;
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
        let mut offset = 0usize;
        while offset < len {
            let chunk_len = (len - offset).min(16);
            let st_base = base + offset;
            let diff_mask: u16 = if chunk_len == 16 {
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
                        rear_buf[k] = unsafe { *self.graph.state.get_unchecked(rears[k] as usize) };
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
                    let rear_on = (unsafe { *self.graph.state.get_unchecked(r_idx) } & 15) != 0;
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
            } else {
                self.notify_one_generic(ctx, dst);
            }
        }
    }

    fn notify_one_generic(&mut self, ctx: &mut JitCtx, id: u32) {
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
                } else if !sig && lit && !self.graph.is_scheduled(idx) {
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
            _ => {}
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
                let lit = (unsafe { *self.graph.state.get_unchecked(idx) } & 15) != 0;
                let powered = self.graph.eval_rear(idx, &hn) > 0;
                if lit == powered {
                    unsafe {
                        *self.graph.state.get_unchecked_mut(idx) = if powered { 0 } else { 15 };
                    }
                    ctx.total_updates += 1;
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
                    self.notify_fanout_generic(ctx, id, want > 0);
                }
            }
            KIND_LAMP => {
                if (unsafe { *self.graph.state.get_unchecked(idx) } & 15) != 0
                    && self.graph.eval_rear(idx, &hn) == 0
                {
                    unsafe {
                        *self.graph.state.get_unchecked_mut(idx) = 0;
                    }
                    ctx.total_updates += 1;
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
                    if ch.head != ch.tail {
                        let next_item = ch.ring[(ch.head & 15) as usize];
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
                    self.notify_fanout_generic(ctx, id, next_on);
                }
            }
            _ => {}
        }
    }
}

unsafe extern "C" fn host_cold_fire(ctx: *mut JitCtx, id: u32) {
    let ctx_ref = &mut *ctx;
    let host = &mut *ctx_ref.host;
    host.fire_one_generic(ctx_ref, id);
}

unsafe extern "C" fn host_cold_notify(ctx: *mut JitCtx, dst: u32) {
    let ctx_ref = &mut *ctx;
    let host = &mut *ctx_ref.host;
    host.notify_one_generic(ctx_ref, dst);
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
    tick: u64,
    wheel_mask: u32,
    total_updates: u64,
    fire_batch_fn: FireBatchFn,
    chunk_fns: Vec<usize>,
    jit_limit: u32,
    code_bytes: usize,
    compile_ms: f64,
    module: Option<JITModule>,
}

impl Drop for NativeTickGraph {
    fn drop(&mut self) {
        if let Some(m) = self.module.take() {
            // SAFETY: all function pointers belong solely to `self` and are never
            // invoked after `drop`.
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

impl NativeTickGraph {
    /// Compile a [`TickGraph`] to native host machine code (compiling up to
    /// `max_jit_nodes` hot gates starting from node ID `0`).
    pub fn compile(mut graph: TickGraph, max_jit_nodes: usize) -> Result<Self, CompileError> {
        graph.reset();
        let t0 = Instant::now();
        let n = graph.node_count();
        let jit_limit = n.min(max_jit_nodes);
        let inline_limit = jit_limit.min(INLINE_LIMIT);

        let mut jit_builder =
            JITBuilder::with_flags(&[("opt_level", "speed")], default_libcall_names())
                .map_err(|e| CompileError::Other(e.to_string()))?;
        // Reserve a single contiguous 16 MiB virtual arena (pages are demand-committed
        // by the OS so RSS stays tiny) so colocated `Linkage::Local` helper calls
        // (`X86CallPCRel4` ±2 GiB / `Arm64Call` ±128 MiB) can never overflow even inside
        // a JVM with fragmented virtual address space on Linux x86_64.
        if let Ok(arena) = ArenaMemoryProvider::new_with_size(16 << 20) {
            jit_builder.memory_provider(Box::new(arena));
        }
        jit_builder.symbol("host_cold_fire", host_cold_fire as *const u8);
        jit_builder.symbol("host_cold_notify", host_cold_notify as *const u8);
        jit_builder.symbol("host_cold_fanout", host_cold_fanout as *const u8);
        jit_builder.symbol("host_lock_bank", host_lock_bank as *const u8);
        jit_builder.symbol("host_push_overflow", host_push_overflow as *const u8);
        let mut module = JITModule::new(jit_builder);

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
        let sig_fire_batch = {
            let mut s = module.make_signature();
            s.params.push(AbiParam::new(ptr_ty));
            s.params.push(AbiParam::new(ptr_ty));
            s.params.push(AbiParam::new(types::I32));
            s
        };

        let cold_fire_id = module
            .declare_function("host_cold_fire", Linkage::Import, &sig_void_ptr_u32)
            .map_err(|e| CompileError::Other(e.to_string()))?;
        let cold_notify_id = module
            .declare_function("host_cold_notify", Linkage::Import, &sig_void_ptr_u32)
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
        let mut code_bytes = 0usize;

        // 0. Compile 5 ultra-compact shared native scheduling helpers (~250 bytes total!)
        //    so every gate's fanout edge emits a single 4-byte `bl` instead of 140 bytes!
        let mut sched_d2_ids = [cold_fire_id; 4];
        for (prio, slot) in sched_d2_ids.iter_mut().enumerate() {
            let name = format!("tg_sched_d2_p{prio}");
            let fid = module
                .declare_function(&name, Linkage::Local, &sig_void_ptr_u32)
                .map_err(|e| CompileError::Other(e.to_string()))?;
            ctx_cl.func.signature = sig_void_ptr_u32.clone();
            ctx_cl.func.name = UserFuncName::user(1, prio as u32);
            compile_sched_d2_helper(
                &mut module,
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
                code_bytes += comp.code_buffer().len();
            }
            module.clear_context(&mut ctx_cl);
            *slot = fid;
        }
        let sched_any_id = module
            .declare_function("tg_sched_any", Linkage::Local, &sig_void_ptr_u32_u32)
            .map_err(|e| CompileError::Other(e.to_string()))?;
        ctx_cl.func.signature = sig_void_ptr_u32_u32.clone();
        ctx_cl.func.name = UserFuncName::user(1, 4);
        compile_sched_any_helper(
            &mut module,
            &mut ctx_cl.func,
            &mut fb_ctx,
            ptr_ty,
            overflow_id,
        );
        module
            .define_function(sched_any_id, &mut ctx_cl)
            .map_err(|e| CompileError::Other(e.to_string()))?;
        if let Some(comp) = ctx_cl.compiled_code() {
            code_bytes += comp.code_buffer().len();
        }
        module.clear_context(&mut ctx_cl);

        let imports = Imports {
            cold_fire: cold_fire_id,
            cold_notify: cold_notify_id,
            cold_fanout: cold_fanout_id,
            lock_bank: lock_bank_id,
            sched_d2: sched_d2_ids,
            sched_any: sched_any_id,
            chunk_sig: sig_void_ptr_u32.clone(),
        };

        // 1. Compile out-of-line native chunk functions for `inline_limit..jit_limit`.
        let mut chunk_ids = Vec::new();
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
                jit_limit,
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
            chunk_ids.push(fid);
            start = end;
            chunk_idx += 1;
        }

        // 2. Compile main `fire_batch` function with `0..inline_limit` directly inlined!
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
            jit_limit,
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

        module
            .finalize_definitions()
            .map_err(|e| CompileError::Other(e.to_string()))?;

        let fire_batch_fn: FireBatchFn =
            unsafe { std::mem::transmute(module.get_finalized_function(fire_batch_id)) };
        let chunk_fns: Vec<usize> = chunk_ids
            .into_iter()
            .map(|fid| module.get_finalized_function(fid) as usize)
            .collect();

        let compile_ms = t0.elapsed().as_secs_f64() * 1e3;
        let host = Box::new(NativeHost {
            graph,
            wheel_data: vec![0u32; NUM_BUCKETS * INIT_BUCKET_CAP],
            wheel_len: [0u32; NUM_BUCKETS],
            prio_mask: [0u8; WHEEL_SIZE],
            bucket_cap: INIT_BUCKET_CAP,
        });

        Ok(Self {
            host,
            due_scratch: Vec::with_capacity(256),
            track_fired: false,
            fired_nodes: Vec::new(),
            tick: 0,
            wheel_mask: 0,
            total_updates: 0,
            fire_batch_fn,
            chunk_fns,
            jit_limit: jit_limit as u32,
            code_bytes,
            compile_ms,
            module: Some(module),
        })
    }

    pub fn jit_node_count(&self) -> usize {
        self.jit_limit as usize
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
        self.host.graph.sync_to_sim(sim)
    }

    pub fn reset(&mut self) {
        self.tick = 0;
        self.wheel_mask = 0;
        self.total_updates = 0;
        self.fired_nodes.clear();
        self.host.graph.reset();
        self.host.wheel_len.fill(0);
        self.host.prio_mask.fill(0);
    }

    pub(crate) fn enable_fired_tracking(&mut self) {
        self.track_fired = true;
    }

    pub(crate) fn take_fired_nodes(&mut self, out: &mut Vec<u32>) {
        out.append(&mut self.fired_nodes);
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
            _pad: 0,
            host: host_ptr,
            chunks: self.chunk_fns.as_ptr(),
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
        true
    }

    #[inline(always)]
    fn fire_slot(&mut self, slot_idx: usize) {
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
    }

    pub fn run(&mut self, ticks: u64) {
        let target = self.tick + ticks;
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
            self.fire_slot((due_tick as usize) & WHEEL_MASK);
        }
    }

    pub fn run_until_quiescent(&mut self, max_ticks: u64) -> u64 {
        let start = self.tick;
        let target = start + max_ticks;
        while self.tick < target && self.wheel_mask != 0 {
            let next_slot = ((self.tick + 1) as u32) & (WHEEL_MASK as u32);
            let skip = self.wheel_mask.rotate_right(next_slot).trailing_zeros() as u64;
            let due_tick = self.tick + 1 + skip;
            if due_tick > target {
                self.tick = target;
                break;
            }
            self.tick = due_tick;
            self.fire_slot((due_tick as usize) & WHEEL_MASK);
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
    emit_flat_push_helper(&mut b, ptr_ty, ctx, dst, slot, bucket, prio as i64, overflow_ref, ret_blk);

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
    let base_idx = b.ins().imul(bucket, cap);
    let elem_idx = b.ins().iadd(base_idx, cur_len);
    let elem_ext = b.ins().uextend(ptr_ty, elem_idx);
    let elem_off = b.ins().ishl_imm(elem_ext, 2);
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
    let base_idx = b.ins().imul(bucket, cap);
    let elem_idx = b.ins().iadd(base_idx, cur_len);
    let elem_ext = b.ins().uextend(ptr_ty, elem_idx);
    let elem_off = b.ins().ishl_imm(elem_ext, 2);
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

struct Imports {
    cold_fire: FuncId,
    cold_notify: FuncId,
    cold_fanout: FuncId,
    lock_bank: FuncId,
    sched_d2: [FuncId; 4],
    sched_any: FuncId,
    chunk_sig: cranelift_codegen::ir::Signature,
}

struct FuncRefs {
    cold_fire: cranelift_codegen::ir::FuncRef,
    cold_notify: cranelift_codegen::ir::FuncRef,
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
        Self { ctx, state, sched }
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
    jit_limit: usize,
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
            emit_gate_fire(
                &mut b,
                &regs,
                &refs,
                graph,
                gate_id as u32,
                jit_limit,
                loop_next,
            );
        }
    } else {
        b.ins().jump(out_of_inline, &[]);
    }

    b.switch_to_block(out_of_inline);
    b.seal_block(out_of_inline);
    if jit_limit > inline_limit {
        let chunk_blk = b.create_block();
        let cold_blk = b.create_block();
        let jit_lim_v = b.ins().iconst(types::I32, jit_limit as i64);
        let in_chunks = b.ins().icmp(IntCC::UnsignedLessThan, id, jit_lim_v);
        b.ins().brif(in_chunks, chunk_blk, &[], cold_blk, &[]);

        b.switch_to_block(chunk_blk);
        b.seal_block(chunk_blk);
        let rel = b.ins().iadd_imm(id, -(inline_limit as i64));
        let c_idx32 = b.ins().ushr_imm(rel, 8);
        let c_idx = b.ins().uextend(ptr_ty, c_idx32);
        let c_off = b.ins().ishl_imm(c_idx, 3);
        let fn_addr = b.ins().iadd(chunks_ptr, c_off);
        let fn_ptr = b.ins().load(ptr_ty, flags, fn_addr, 0);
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
    jit_limit: usize,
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
        emit_gate_fire(
            &mut b,
            &regs,
            &refs,
            graph,
            (start + offset) as u32,
            jit_limit,
            exit_blk,
        );
    }

    b.switch_to_block(exit_blk);
    b.seal_block(exit_blk);
    b.ins().return_(&[]);
    b.finalize();
}

// ---------------------------------------------------------------------------
// Compact per-gate native IR emission helpers (~16-24 bytes per fanout edge!)
// ---------------------------------------------------------------------------

#[inline]
fn is_digital_edge(graph: &TickGraph, e: TickEdge) -> bool {
    e.loss == 0
        || !matches!(
            graph.topo.nodes[e.src as usize].kind,
            TickNodeKind::Comparator { .. }
        )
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
    let mut acc = b.ins().iconst(types::I32, i64::from(const_floor));
    if const_floor == 15 || edges.is_empty() {
        return acc;
    }
    let zero = b.ins().iconst(types::I32, 0);
    for &e in edges {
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

fn emit_notify_fanout(
    b: &mut FunctionBuilder,
    regs: &Regs,
    refs: &FuncRefs,
    graph: &TickGraph,
    src_id: u32,
    src_on: bool,
    jit_limit: usize,
) {
    let s_idx = src_id as usize;
    let f_start = graph.topo.hot_nodes[s_idx].fanout_start as usize;
    let f_end = graph.topo.hot_nodes[s_idx + 1].fanout_start as usize;
    let f_len = f_end - f_start;
    if f_len == 0 {
        return;
    }
    if f_len > 12 {
        let sid_v = b.ins().iconst(types::I32, i64::from(src_id));
        let on_v = b.ins().iconst(types::I32, i64::from(u8::from(src_on)));
        b.ins().call(refs.cold_fanout, &[regs.ctx, sid_v, on_v]);
        return;
    }

    for pos in f_start..f_end {
        let entry = graph.topo.fanout_tagged[pos];
        let tag = entry >> TAG_SHIFT;
        let dst = entry & NODE_ID_MASK;

        if tag == TAG_LOCK_BANK {
            let bid_v = b.ins().iconst(types::I32, i64::from(dst));
            let on_v = b.ins().iconst(types::I32, i64::from(u8::from(src_on)));
            b.ins().call(refs.lock_bank, &[regs.ctx, bid_v, on_v]);
            continue;
        }

        let dn = &graph.topo.nodes[dst as usize];
        let too_complex = (dst as usize) >= jit_limit
            || usize::from(dn.rear_len) + usize::from(dn.side_len) > 6
            || matches!(dn.kind, TickNodeKind::DelayChain { .. });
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
            TickNodeKind::Comparator { prioritize, .. } => {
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
                        emit_schedule_call(b, regs, refs, dst, 4, PRIO_NORMAL);
                        b.ins().jump(next_blk, &[]);
                        b.switch_to_block(next_blk);
                        b.seal_block(next_blk);
                    }
                } else {
                    let dst_v = b.ins().iconst(types::I32, i64::from(dst));
                    b.ins().call(refs.cold_notify, &[regs.ctx, dst_v]);
                }
            }
            _ => {}
        }
    }
}

fn emit_gate_fire(
    b: &mut FunctionBuilder,
    regs: &Regs,
    refs: &FuncRefs,
    graph: &TickGraph,
    id: u32,
    jit_limit: usize,
    done_blk: Block,
) {
    let n = &graph.topo.nodes[id as usize];
    if usize::from(n.rear_len) + usize::from(n.side_len) > 10
        || matches!(n.kind, TickNodeKind::DelayChain { .. })
    {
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
            emit_notify_fanout(b, regs, refs, graph, id, false, jit_limit);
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
            emit_notify_fanout(b, regs, refs, graph, id, true, jit_limit);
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
            let toggle = b.ins().icmp(IntCC::Equal, lit, powered);
            let do_toggle = b.create_block();
            b.ins().brif(toggle, do_toggle, &[], done_blk, &[]);
            b.switch_to_block(do_toggle);
            b.seal_block(do_toggle);

            let turn_off = b.create_block();
            let turn_on = b.create_block();
            b.ins().brif(powered, turn_off, &[], turn_on, &[]);

            b.switch_to_block(turn_off);
            b.seal_block(turn_off);
            let v0 = b.ins().iconst(types::I32, 0);
            store_state_byte(b, regs, id, v0);
            regs.inc_updates(b);
            emit_notify_fanout(b, regs, refs, graph, id, false, jit_limit);
            b.ins().jump(done_blk, &[]);

            b.switch_to_block(turn_on);
            b.seal_block(turn_on);
            let v15 = b.ins().iconst(types::I32, 15);
            store_state_byte(b, regs, id, v15);
            regs.inc_updates(b);
            emit_notify_fanout(b, regs, refs, graph, id, true, jit_limit);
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

            let want_nz = b.ins().icmp_imm(IntCC::NotEqual, want, 0);
            let on_blk = b.create_block();
            let off_blk = b.create_block();
            b.ins().brif(want_nz, on_blk, &[], off_blk, &[]);

            b.switch_to_block(on_blk);
            b.seal_block(on_blk);
            emit_notify_fanout(b, regs, refs, graph, id, true, jit_limit);
            b.ins().jump(done_blk, &[]);

            b.switch_to_block(off_blk);
            b.seal_block(off_blk);
            emit_notify_fanout(b, regs, refs, graph, id, false, jit_limit);
            b.ins().jump(done_blk, &[]);
        }
        TickNodeKind::Lamp => {
            let st = load_state_byte(b, regs, id);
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
            emit_notify_fanout(b, regs, refs, graph, id, false, jit_limit);
            b.ins().jump(done_blk, &[]);
        }
        TickNodeKind::Lever | TickNodeKind::DelayChain { .. } => {
            b.ins().jump(done_blk, &[]);
        }
    }
}
