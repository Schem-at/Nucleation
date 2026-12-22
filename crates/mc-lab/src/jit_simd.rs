//! Native Cranelift JIT compiler for [`SimdCircuit`]'s 64-lane and 256-lane
//! bit-sliced SIMD circuit evaluators (both combinational and tick-accurate
//! sequential).
//!
//! Compiles the static redstone gate DAG directly into straight-line native
//! ARM64 NEON / x86_64 SSE2 machine code via `cranelift-jit`:
//!
//! - **256-lane combinational native kernel**: lowers the flattened
//!   combinational DAG straight into SSA `I64X2` × 2 (256 parallel lanes per
//!   loop iteration) so all intermediate gates live in hardware SIMD registers
//!   with zero bytecode dispatch and zero intermediate scratch buffer traffic.
//! - **64-lane (`I64`) and 256-lane (`I64X2` × 2) sequential native kernels**:
//!   bakes all gate kinds, fan-in edges, fan-out lists, repeater priorities,
//!   comparator container signals, and side-lock masks directly into native
//!   machine code, running the entire tick loop natively with O(1) `ctz`
//!   empty-tick fast-forwarding and early quiescence exit.
//! - **Arena-backed code memory**: every [`JITBuilder`] uses
//!   [`ArenaMemoryProvider::new_with_size`] (16 MiB) so PC-relative local calls
//!   never overflow on fragmented 64-bit address spaces (e.g. inside a JVM).

use std::mem::offset_of;
use std::sync::atomic::{AtomicUsize, Ordering};

use cranelift_codegen::ir::condcodes::IntCC;
use cranelift_codegen::ir::{types, AbiParam, InstBuilder, MemFlags, UserFuncName, Value};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext};
use cranelift_jit::{ArenaMemoryProvider, JITBuilder, JITModule};
use cranelift_module::{default_libcall_names, FuncId, Linkage, Module};
use mc_tick::Pos;

use crate::evolve::{GeneKind, GeneSpace, Genome};
use crate::simd_batch::{
    bit_u4_extract_lane, bit_u4_max, bit_u4_nonzero, bit_u4_splat, bit_u4_sub, CombOp, CombProgram,
    OutputProbe, SimdCircuit, SimdEdge, SimdNode, SimdNodeKind,
};

const RING_SLOTS: usize = 16;
const PRIO_EXTREMELY_HIGH: usize = 0;
const PRIO_VERY_HIGH: usize = 1;
const PRIO_HIGH: usize = 2;
const PRIO_NORMAL: usize = 3;

/// Inline `notify_one` directly into `fire_node` when total fanout edges are at
/// or below this threshold; emit `Linkage::Local` per-node notify helpers above
/// it so generated code stays strictly O(N + E).
const INLINE_FANOUT_LIMIT: usize = 256;

/// 16 MiB contiguous JIT code arena (demand-paged by the OS) to prevent
/// reloc32 overflow on x86_64 JVM processes.
const JIT_ARENA_BYTES: usize = 16 << 20;

type EvalComb256Fn = unsafe extern "C" fn(*const u64, *mut u64, usize);
type EvalCombAnalog64Fn = unsafe extern "C" fn(*const u64, *mut u64);
type StepSeq64Fn = unsafe extern "C" fn(*mut JitSeqHeader) -> u64;
type RunSeq64Fn = unsafe extern "C" fn(*mut JitSeqHeader, u64, *mut u64, u64) -> u64;
type SetInput64Fn = unsafe extern "C" fn(*mut JitSeqHeader, u32, u64);
type StepSeq256Fn = unsafe extern "C" fn(*mut JitSeqHeader) -> u64;
type RunSeq256Fn = unsafe extern "C" fn(*mut JitSeqHeader, u64, *mut u64, u64) -> u64;
type SetInput256Fn = unsafe extern "C" fn(*mut JitSeqHeader, u32, *const u64);

/// Flat C-ABI state header passed on the stack into native sequential JIT
/// kernels (both 64-lane and 256-lane).
#[repr(C)]
struct JitSeqHeader {
    tick: u64,
    dig_out: *mut u64,
    ana_out: *mut u64,
    delay_masks: *mut u64,
    subtract_masks: *mut u64,
    pending: *mut u64,
    pending_any: *mut u64,
    slot_occupied: u16,
    _pad: [u8; 6],
    prio_occupied: [u8; RING_SLOTS],
    /// Output slot populated by `step_seq_256` with the 256-lane active mask.
    last_step_active: [u64; 4],
    /// Scratch slot used to pass 256-bit `changed` masks to out-of-line
    /// `Linkage::Local` notify helpers without platform-dependent vector ABIs.
    scratch_mask: [u64; 4],
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum LaneWidth {
    W64,
    W256,
}

impl LaneWidth {
    #[inline]
    const fn word_bytes(self) -> usize {
        match self {
            Self::W64 => 8,
            Self::W256 => 32,
        }
    }
}

#[derive(Clone, Copy)]
enum MaskVal {
    W64(Value),
    W256(Value, Value),
}

type BitU4Val = [MaskVal; 4];

#[derive(Clone, Copy)]
struct ConstMasks {
    zero: MaskVal,
    ones: MaskVal,
}

impl ConstMasks {
    fn new(f: &mut FunctionBuilder, width: LaneWidth) -> Self {
        match width {
            LaneWidth::W64 => Self {
                zero: MaskVal::W64(f.ins().iconst(types::I64, 0)),
                ones: MaskVal::W64(f.ins().iconst(types::I64, -1)),
            },
            LaneWidth::W256 => {
                let z = f.ins().iconst(types::I64, 0);
                let zv = f.ins().splat(types::I64X2, z);
                let o = f.ins().iconst(types::I64, -1);
                let ov = f.ins().splat(types::I64X2, o);
                Self {
                    zero: MaskVal::W256(zv, zv),
                    ones: MaskVal::W256(ov, ov),
                }
            }
        }
    }
}

#[inline]
fn m_bor(f: &mut FunctionBuilder, a: MaskVal, b: MaskVal) -> MaskVal {
    match (a, b) {
        (MaskVal::W64(x), MaskVal::W64(y)) => MaskVal::W64(f.ins().bor(x, y)),
        (MaskVal::W256(x0, x1), MaskVal::W256(y0, y1)) => {
            MaskVal::W256(f.ins().bor(x0, y0), f.ins().bor(x1, y1))
        }
        _ => unreachable!(),
    }
}

#[inline]
fn m_band(f: &mut FunctionBuilder, a: MaskVal, b: MaskVal) -> MaskVal {
    match (a, b) {
        (MaskVal::W64(x), MaskVal::W64(y)) => MaskVal::W64(f.ins().band(x, y)),
        (MaskVal::W256(x0, x1), MaskVal::W256(y0, y1)) => {
            MaskVal::W256(f.ins().band(x0, y0), f.ins().band(x1, y1))
        }
        _ => unreachable!(),
    }
}

#[inline]
fn m_band_not(f: &mut FunctionBuilder, a: MaskVal, b: MaskVal) -> MaskVal {
    match (a, b) {
        (MaskVal::W64(x), MaskVal::W64(y)) => MaskVal::W64(f.ins().band_not(x, y)),
        (MaskVal::W256(x0, x1), MaskVal::W256(y0, y1)) => {
            MaskVal::W256(f.ins().band_not(x0, y0), f.ins().band_not(x1, y1))
        }
        _ => unreachable!(),
    }
}

#[inline]
fn m_bxor(f: &mut FunctionBuilder, a: MaskVal, b: MaskVal) -> MaskVal {
    match (a, b) {
        (MaskVal::W64(x), MaskVal::W64(y)) => MaskVal::W64(f.ins().bxor(x, y)),
        (MaskVal::W256(x0, x1), MaskVal::W256(y0, y1)) => {
            MaskVal::W256(f.ins().bxor(x0, y0), f.ins().bxor(x1, y1))
        }
        _ => unreachable!(),
    }
}

#[inline]
fn m_bnot(f: &mut FunctionBuilder, a: MaskVal) -> MaskVal {
    match a {
        MaskVal::W64(x) => MaskVal::W64(f.ins().bnot(x)),
        MaskVal::W256(x0, x1) => MaskVal::W256(f.ins().bnot(x0), f.ins().bnot(x1)),
    }
}

#[inline]
fn m_is_nonzero(f: &mut FunctionBuilder, a: MaskVal) -> Value {
    match a {
        MaskVal::W64(x) => f.ins().icmp_imm(IntCC::NotEqual, x, 0),
        MaskVal::W256(x0, x1) => {
            let o = f.ins().bor(x0, x1);
            let lo = f.ins().extractlane(o, 0);
            let hi = f.ins().extractlane(o, 1);
            let any = f.ins().bor(lo, hi);
            f.ins().icmp_imm(IntCC::NotEqual, any, 0)
        }
    }
}

#[inline]
fn m_load(f: &mut FunctionBuilder, width: LaneWidth, ptr: Value, byte_off: i32) -> MaskVal {
    match width {
        LaneWidth::W64 => MaskVal::W64(f.ins().load(types::I64, MemFlags::new(), ptr, byte_off)),
        LaneWidth::W256 => {
            let v0 = f.ins().load(types::I64X2, MemFlags::new(), ptr, byte_off);
            let v1 = f
                .ins()
                .load(types::I64X2, MemFlags::new(), ptr, byte_off + 16);
            MaskVal::W256(v0, v1)
        }
    }
}

#[inline]
fn m_store(f: &mut FunctionBuilder, val: MaskVal, ptr: Value, byte_off: i32) {
    match val {
        MaskVal::W64(x) => {
            f.ins().store(MemFlags::new(), x, ptr, byte_off);
        }
        MaskVal::W256(v0, v1) => {
            f.ins().store(MemFlags::new(), v0, ptr, byte_off);
            f.ins().store(MemFlags::new(), v1, ptr, byte_off + 16);
        }
    }
}

#[inline]
fn m_or_store(f: &mut FunctionBuilder, width: LaneWidth, val: MaskVal, ptr: Value, byte_off: i32) {
    let cur = m_load(f, width, ptr, byte_off);
    let next = m_bor(f, cur, val);
    m_store(f, next, ptr, byte_off);
}

#[inline]
fn m_and_not_store(
    f: &mut FunctionBuilder,
    width: LaneWidth,
    clear_mask: MaskVal,
    ptr: Value,
    byte_off: i32,
) {
    let cur = m_load(f, width, ptr, byte_off);
    let next = m_band_not(f, cur, clear_mask);
    m_store(f, next, ptr, byte_off);
}

/* ==================== 4-bit Analog Bit-Sliced IR Ops ====================== */

#[inline]
fn u4_splat(v: u8, c: ConstMasks) -> BitU4Val {
    [
        if (v & 1) != 0 { c.ones } else { c.zero },
        if (v & 2) != 0 { c.ones } else { c.zero },
        if (v & 4) != 0 { c.ones } else { c.zero },
        if (v & 8) != 0 { c.ones } else { c.zero },
    ]
}

#[inline]
fn u4_from_bool(m: MaskVal) -> BitU4Val {
    [m, m, m, m]
}

#[inline]
fn u4_nonzero(f: &mut FunctionBuilder, a: BitU4Val) -> MaskVal {
    let o01 = m_bor(f, a[0], a[1]);
    let o23 = m_bor(f, a[2], a[3]);
    m_bor(f, o01, o23)
}

#[inline]
fn u4_ne(f: &mut FunctionBuilder, a: BitU4Val, b: BitU4Val) -> MaskVal {
    let x0 = m_bxor(f, a[0], b[0]);
    let x1 = m_bxor(f, a[1], b[1]);
    let x2 = m_bxor(f, a[2], b[2]);
    let x3 = m_bxor(f, a[3], b[3]);
    let o01 = m_bor(f, x0, x1);
    let o23 = m_bor(f, x2, x3);
    m_bor(f, o01, o23)
}

#[inline]
fn u4_ge(f: &mut FunctionBuilder, a: BitU4Val, b: BitU4Val) -> MaskVal {
    let gt3 = m_band_not(f, a[3], b[3]);
    let x3 = m_bxor(f, a[3], b[3]);
    let eq3 = m_bnot(f, x3);
    let gt2 = m_band_not(f, a[2], b[2]);
    let x2 = m_bxor(f, a[2], b[2]);
    let eq2 = m_bnot(f, x2);
    let gt1 = m_band_not(f, a[1], b[1]);
    let x1 = m_bxor(f, a[1], b[1]);
    let eq1 = m_bnot(f, x1);
    let nb0 = m_bnot(f, b[0]);
    let ge0 = m_bor(f, a[0], nb0);

    let e1_ge0 = m_band(f, eq1, ge0);
    let t1 = m_bor(f, gt1, e1_ge0);
    let e2_t1 = m_band(f, eq2, t1);
    let t2 = m_bor(f, gt2, e2_t1);
    let e3_t2 = m_band(f, eq3, t2);
    m_bor(f, gt3, e3_t2)
}

#[inline]
fn u4_select(f: &mut FunctionBuilder, mask: MaskVal, when_one: BitU4Val, when_zero: BitU4Val) -> BitU4Val {
    let sel = |f: &mut FunctionBuilder, x: MaskVal, y: MaskVal| {
        let a = m_band(f, x, mask);
        let b = m_band_not(f, y, mask);
        m_bor(f, a, b)
    };
    [
        sel(f, when_one[0], when_zero[0]),
        sel(f, when_one[1], when_zero[1]),
        sel(f, when_one[2], when_zero[2]),
        sel(f, when_one[3], when_zero[3]),
    ]
}

#[inline]
fn u4_max(f: &mut FunctionBuilder, a: BitU4Val, b: BitU4Val) -> BitU4Val {
    let m = u4_ge(f, a, b);
    u4_select(f, m, a, b)
}

#[inline]
fn u4_sub(f: &mut FunctionBuilder, a: BitU4Val, b: BitU4Val) -> BitU4Val {
    let d0 = m_bxor(f, a[0], b[0]);
    let br0 = m_band_not(f, b[0], a[0]);

    let x1 = m_bxor(f, a[1], b[1]);
    let d1 = m_bxor(f, x1, br0);
    let b1_a = m_band_not(f, b[1], a[1]);
    let b1_b = m_band_not(f, br0, x1);
    let br1 = m_bor(f, b1_a, b1_b);

    let x2 = m_bxor(f, a[2], b[2]);
    let d2 = m_bxor(f, x2, br1);
    let b2_a = m_band_not(f, b[2], a[2]);
    let b2_b = m_band_not(f, br1, x2);
    let br2 = m_bor(f, b2_a, b2_b);

    let x3 = m_bxor(f, a[3], b[3]);
    let d3 = m_bxor(f, x3, br2);
    let b3_a = m_band_not(f, b[3], a[3]);
    let b3_b = m_band_not(f, br2, x3);
    let br3 = m_bor(f, b3_a, b3_b);

    [
        m_band_not(f, d0, br3),
        m_band_not(f, d1, br3),
        m_band_not(f, d2, br3),
        m_band_not(f, d3, br3),
    ]
}

#[inline]
fn u4_compare(f: &mut FunctionBuilder, a: BitU4Val, b: BitU4Val) -> BitU4Val {
    let m = u4_ge(f, a, b);
    [
        m_band(f, a[0], m),
        m_band(f, a[1], m),
        m_band(f, a[2], m),
        m_band(f, a[3], m),
    ]
}

#[inline]
fn u4_load(f: &mut FunctionBuilder, width: LaneWidth, ana_ptr: Value, nid: usize) -> BitU4Val {
    let wb = width.word_bytes() as i32;
    let base = (nid as i32) * 4 * wb;
    [
        m_load(f, width, ana_ptr, base),
        m_load(f, width, ana_ptr, base + wb),
        m_load(f, width, ana_ptr, base + 2 * wb),
        m_load(f, width, ana_ptr, base + 3 * wb),
    ]
}

#[inline]
fn u4_store(f: &mut FunctionBuilder, width: LaneWidth, val: BitU4Val, ana_ptr: Value, nid: usize) {
    let wb = width.word_bytes() as i32;
    let base = (nid as i32) * 4 * wb;
    m_store(f, val[0], ana_ptr, base);
    m_store(f, val[1], ana_ptr, base + wb);
    m_store(f, val[2], ana_ptr, base + 2 * wb);
    m_store(f, val[3], ana_ptr, base + 3 * wb);
}

/* ==================== Native Compiled Circuit Metadata ==================== */

/// Static per-circuit indexing metadata shared between compiled kernels and
/// caller-owned [`JitSeqState64`] / [`JitSeqState256`] instances.
struct SeqLayout {
    n_nodes: usize,
    pure_digital: bool,
    repeater_idx: Vec<Option<usize>>,
    num_repeaters: usize,
    comparator_idx: Vec<Option<usize>>,
    num_comparators: usize,
    bucket_nodes: [Vec<usize>; 4],
    total_fanout_edges: usize,
}

impl SeqLayout {
    fn from_circuit(circuit: &SimdCircuit) -> Self {
        let nodes = circuit.nodes();
        let n_nodes = nodes.len();
        let mut repeater_idx = vec![None; n_nodes];
        let mut num_repeaters = 0usize;
        let mut comparator_idx = vec![None; n_nodes];
        let mut num_comparators = 0usize;
        let mut bucket_nodes: [Vec<usize>; 4] = Default::default();
        let mut total_fanout_edges = 0usize;

        for (nid, node) in nodes.iter().enumerate() {
            total_fanout_edges += node.fanout.len();
            match node.kind {
                SimdNodeKind::Repeater { prioritize, .. } => {
                    repeater_idx[nid] = Some(num_repeaters);
                    num_repeaters += 1;
                    if prioritize {
                        bucket_nodes[PRIO_EXTREMELY_HIGH].push(nid);
                    } else {
                        bucket_nodes[PRIO_HIGH].push(nid);
                    }
                    // Pulse stretching can schedule ANY repeater at PRIO_VERY_HIGH.
                    bucket_nodes[PRIO_VERY_HIGH].push(nid);
                }
                SimdNodeKind::Comparator { prioritize, .. } => {
                    comparator_idx[nid] = Some(num_comparators);
                    num_comparators += 1;
                    if prioritize {
                        bucket_nodes[PRIO_HIGH].push(nid);
                    } else {
                        bucket_nodes[PRIO_NORMAL].push(nid);
                    }
                }
                SimdNodeKind::Torch | SimdNodeKind::Lamp => {
                    bucket_nodes[PRIO_NORMAL].push(nid);
                }
                SimdNodeKind::Lever => {}
            }
        }

        Self {
            n_nodes,
            pure_digital: circuit.is_pure_digital(),
            repeater_idx,
            num_repeaters,
            comparator_idx,
            num_comparators,
            bucket_nodes,
            total_fanout_edges,
        }
    }
}

/// Native Cranelift JIT-compiled version of [`SimdCircuit`].
///
/// Owns immutable finalized machine code pages freed automatically on [`Drop`].
/// Thread-safe (`Send + Sync`): multiple worker threads can invoke all compiled
/// combinational and sequential kernels concurrently on their own caller-owned
/// scratch buffers ([`JitSeqState64`] / [`JitSeqState256`]).
pub struct JitSimdCircuit {
    circuit: SimdCircuit,
    layout: SeqLayout,
    module: Option<JITModule>,
    code_bytes: usize,
    eval_comb_256_fn: Option<EvalComb256Fn>,
    eval_comb_analog_64_fn: Option<EvalCombAnalog64Fn>,
    step_seq_64_fn: StepSeq64Fn,
    run_seq_64_fn: RunSeq64Fn,
    set_input_64_fn: SetInput64Fn,
    step_seq_256_fn: StepSeq256Fn,
    run_seq_256_fn: RunSeq256Fn,
    set_input_256_fn: SetInput256Fn,
}

// SAFETY: After `JITModule::finalize_definitions()`, the compiled machine code
// pages are immutable and read/executed only. Every compiled function operates
// exclusively on caller-supplied buffers / stack headers with zero shared
// mutable state. `free_memory()` only runs in `Drop` with exclusive `&mut self`.
#[allow(unsafe_code)]
unsafe impl Send for JitSimdCircuit {}
#[allow(unsafe_code)]
unsafe impl Sync for JitSimdCircuit {}

impl Drop for JitSimdCircuit {
    #[allow(unsafe_code)]
    fn drop(&mut self) {
        if let Some(m) = self.module.take() {
            // SAFETY: No compiled function pointers can outlive `&self`.
            unsafe { m.free_memory() };
        }
    }
}

impl JitSimdCircuit {
    /// Compile a [`SimdCircuit`] into native host machine code (256-lane
    /// combinational + 64-lane & 256-lane sequential bit-sliced SIMD kernels).
    #[allow(unsafe_code)]
    pub fn compile(circuit: &SimdCircuit) -> Result<Self, String> {
        let layout = SeqLayout::from_circuit(circuit);

        // Guard byte offsets against i32 overflow (would require >16M gates).
        let max_slot_stride = 4usize
            .checked_mul(layout.n_nodes.max(1))
            .and_then(|v| v.checked_mul(LaneWidth::W256.word_bytes()))
            .ok_or_else(|| "circuit state exceeds address limit".to_string())?;
        if max_slot_stride > i32::MAX as usize {
            return Err("circuit state exceeds 32-bit offset limit".to_string());
        }

        let mut jit_builder =
            JITBuilder::with_flags(&[("opt_level", "speed")], default_libcall_names())
                .map_err(|e| e.to_string())?;
        let arena =
            ArenaMemoryProvider::new_with_size(JIT_ARENA_BYTES).map_err(|e| e.to_string())?;
        jit_builder.memory_provider(Box::new(arena));
        let mut module = JITModule::new(jit_builder);

        let mut ctx = module.make_context();
        let mut fctx = FunctionBuilderContext::new();
        let mut code_bytes = 0usize;

        // 1. Combinational 256-lane kernel (if combinational)
        let eval_comb_256_id = if let Some(prog) = circuit.comb_program() {
            let (id, bytes) =
                compile_comb_256_digital(&mut module, &mut ctx, &mut fctx, prog)?;
            code_bytes += bytes;
            Some(id)
        } else if let Some(topo) = circuit.topo_order() {
            let (id, bytes) =
                compile_comb_256_analog(&mut module, &mut ctx, &mut fctx, circuit, topo)?;
            code_bytes += bytes;
            Some(id)
        } else {
            None
        };

        // 2. Combinational 64-lane exact 4-bit analog kernel (if combinational)
        let eval_comb_analog_64_id = if let Some(topo) = circuit.topo_order() {
            let (id, bytes) =
                compile_comb_analog_64(&mut module, &mut ctx, &mut fctx, circuit, topo)?;
            code_bytes += bytes;
            Some(id)
        } else {
            None
        };

        // 3. Sequential 64-lane kernels
        let (step_64_id, run_64_id, set_in_64_id, bytes_64) = compile_seq_kernels(
            &mut module,
            &mut ctx,
            &mut fctx,
            circuit,
            &layout,
            LaneWidth::W64,
        )?;
        code_bytes += bytes_64;

        // 4. Sequential 256-lane kernels
        let (step_256_id, run_256_id, set_in_256_id, bytes_256) = compile_seq_kernels(
            &mut module,
            &mut ctx,
            &mut fctx,
            circuit,
            &layout,
            LaneWidth::W256,
        )?;
        code_bytes += bytes_256;

        module.finalize_definitions().map_err(|e| e.to_string())?;

        // SAFETY: Every function pointer was declared and finalized in `module`
        // with the exact matching C ABI signature.
        let eval_comb_256_fn = eval_comb_256_id.map(|id| unsafe {
            std::mem::transmute::<*const u8, EvalComb256Fn>(module.get_finalized_function(id))
        });
        let eval_comb_analog_64_fn = eval_comb_analog_64_id.map(|id| unsafe {
            std::mem::transmute::<*const u8, EvalCombAnalog64Fn>(module.get_finalized_function(id))
        });
        let step_seq_64_fn = unsafe {
            std::mem::transmute::<*const u8, StepSeq64Fn>(module.get_finalized_function(step_64_id))
        };
        let run_seq_64_fn = unsafe {
            std::mem::transmute::<*const u8, RunSeq64Fn>(module.get_finalized_function(run_64_id))
        };
        let set_input_64_fn = unsafe {
            std::mem::transmute::<*const u8, SetInput64Fn>(
                module.get_finalized_function(set_in_64_id),
            )
        };
        let step_seq_256_fn = unsafe {
            std::mem::transmute::<*const u8, StepSeq256Fn>(
                module.get_finalized_function(step_256_id),
            )
        };
        let run_seq_256_fn = unsafe {
            std::mem::transmute::<*const u8, RunSeq256Fn>(module.get_finalized_function(run_256_id))
        };
        let set_input_256_fn = unsafe {
            std::mem::transmute::<*const u8, SetInput256Fn>(
                module.get_finalized_function(set_in_256_id),
            )
        };

        Ok(Self {
            circuit: circuit.clone(),
            layout,
            module: Some(module),
            code_bytes,
            eval_comb_256_fn,
            eval_comb_analog_64_fn,
            step_seq_64_fn,
            run_seq_64_fn,
            set_input_64_fn,
            step_seq_256_fn,
            run_seq_256_fn,
            set_input_256_fn,
        })
    }

    /// Underlying [`SimdCircuit`] metadata.
    pub fn circuit(&self) -> &SimdCircuit {
        &self.circuit
    }

    /// Total generated machine-code size in bytes across all compiled kernels.
    pub fn code_bytes(&self) -> usize {
        self.code_bytes
    }

    /// Number of declared input levers.
    pub fn num_inputs(&self) -> usize {
        self.circuit.num_inputs()
    }

    /// Number of declared output probes.
    pub fn num_outputs(&self) -> usize {
        self.circuit.num_outputs()
    }

    /// `true` iff the circuit has a compiled single-pass combinational kernel.
    pub fn is_combinational(&self) -> bool {
        self.eval_comb_256_fn.is_some()
    }

    /// `true` iff every gate and signal is strictly digital `{0, 15}`.
    pub fn is_pure_digital(&self) -> bool {
        self.layout.pure_digital
    }

    /// Allocate a reusable 64-lane native sequential simulation state.
    pub fn new_seq_state_64(&self) -> JitSeqState64 {
        JitSeqState64::new(self)
    }

    /// Allocate a reusable 256-lane native sequential simulation state.
    pub fn new_seq_state_256(&self) -> JitSeqState256 {
        JitSeqState256::new(self)
    }

    /// Evaluate **256 distinct input vectors** in a single native SIMD call.
    ///
    /// Matches [`SimdCircuit::eval_combinational_256`] bit-for-bit.
    pub fn eval_combinational_256(
        &self,
        inputs: &[[u64; 4]],
        outputs: &mut [[u64; 4]],
    ) -> Result<(), &'static str> {
        self.eval_combinational_256_flat(inputs, outputs, 1)
    }

    /// Evaluate `num_blocks` contiguous 256-lane input blocks (`num_blocks * 256`
    /// distinct vectors) inside a **single** native JIT loop with zero per-block
    /// call overhead!
    ///
    /// - `inputs` must have length `num_blocks * num_inputs()`.
    /// - `outputs` must have length `num_blocks * num_outputs()`.
    #[allow(unsafe_code)]
    pub fn eval_combinational_256_flat(
        &self,
        inputs: &[[u64; 4]],
        outputs: &mut [[u64; 4]],
        num_blocks: usize,
    ) -> Result<(), &'static str> {
        let Some(func) = self.eval_comb_256_fn else {
            return Err("circuit is not combinational");
        };
        if inputs.len() != num_blocks * self.num_inputs()
            || outputs.len() != num_blocks * self.num_outputs()
        {
            return Err("input/output slice width mismatch");
        }
        if num_blocks == 0 {
            return Ok(());
        }
        let in_ptr = inputs.as_ptr().cast::<u64>();
        let out_ptr = outputs.as_mut_ptr().cast::<u64>();
        // SAFETY: `inputs` has `num_blocks * num_inputs * 4` valid `u64`s and
        // `outputs` has `num_blocks * num_outputs * 4` writable `u64`s.
        unsafe { func(in_ptr, out_ptr, num_blocks) };
        Ok(())
    }

    /// Evaluate `num_blocks` contiguous 256-lane blocks across `threads` CPU
    /// cores (`0` = all available hardware threads) with zero intermediate
    /// copies or allocations.
    pub fn eval_combinational_256_flat_parallel(
        &self,
        inputs: &[[u64; 4]],
        outputs: &mut [[u64; 4]],
        num_blocks: usize,
        threads: usize,
    ) -> Result<(), &'static str> {
        if self.eval_comb_256_fn.is_none() {
            return Err("circuit is not combinational");
        }
        let n_in = self.num_inputs();
        let n_out = self.num_outputs();
        if inputs.len() != num_blocks * n_in || outputs.len() != num_blocks * n_out {
            return Err("input/output slice width mismatch");
        }
        if num_blocks == 0 {
            return Ok(());
        }
        let hw = std::thread::available_parallelism()
            .map(|x| x.get())
            .unwrap_or(1);
        let workers = if threads == 0 { hw } else { threads }
            .min(num_blocks)
            .max(1);
        if workers == 1 {
            return self.eval_combinational_256_flat(inputs, outputs, num_blocks);
        }

        let blocks_per_worker = num_blocks.div_ceil(workers);
        std::thread::scope(|scope| {
            let mut rem_in = inputs;
            let mut rem_out = outputs;
            let mut rem_blocks = num_blocks;
            while rem_blocks > 0 {
                let take = blocks_per_worker.min(rem_blocks);
                let (in_chunk, in_rest) = rem_in.split_at(take * n_in);
                let (out_chunk, out_rest) = rem_out.split_at_mut(take * n_out);
                rem_in = in_rest;
                rem_out = out_rest;
                rem_blocks -= take;
                scope.spawn(move || {
                    let _ = self.eval_combinational_256_flat(in_chunk, out_chunk, take);
                });
            }
        });
        Ok(())
    }

    /// Evaluate `batches.len()` 256-lane combinational input packs in parallel
    /// across `threads` CPU cores (`0` = all available hardware threads).
    ///
    /// Drop-in native JIT replacement for
    /// [`SimdCircuit::eval_combinational_256_parallel`].
    pub fn eval_combinational_256_parallel(
        &self,
        batches: &[Vec<[u64; 4]>],
        threads: usize,
    ) -> Result<Vec<Vec<[u64; 4]>>, &'static str> {
        if self.eval_comb_256_fn.is_none() {
            return Err("circuit is not combinational");
        }
        let n = batches.len();
        if n == 0 {
            return Ok(Vec::new());
        }
        let n_in = self.num_inputs();
        let n_out = self.num_outputs();
        for b in batches {
            if b.len() != n_in {
                return Err("batch input width mismatch");
            }
        }
        let mut results: Vec<Vec<[u64; 4]>> = vec![vec![[0u64; 4]; n_out]; n];
        let hw = std::thread::available_parallelism()
            .map(|x| x.get())
            .unwrap_or(1);
        let workers = if threads == 0 { hw } else { threads }.min(n).max(1);
        let per_worker = n.div_ceil(workers);

        std::thread::scope(|scope| {
            let mut rem_in = batches;
            let mut rem_out = results.as_mut_slice();
            while !rem_in.is_empty() {
                let take = per_worker.min(rem_in.len());
                let (in_slice, in_rest) = rem_in.split_at(take);
                let (out_slice, out_rest) = rem_out.split_at_mut(take);
                rem_in = in_rest;
                rem_out = out_rest;
                scope.spawn(move || {
                    for (inp, out) in in_slice.iter().zip(out_slice.iter_mut()) {
                        let _ = self.eval_combinational_256(inp, out);
                    }
                });
            }
        });

        Ok(results)
    }

    /// Evaluate **64 distinct input vectors** natively returning exact 4-bit
    /// bit-sliced analog signal strengths (`0..=15`) per output probe.
    ///
    /// Matches [`SimdCircuit::eval_combinational_analog_64`] bit-for-bit.
    #[allow(unsafe_code)]
    pub fn eval_combinational_analog_64(
        &self,
        inputs: &[u64],
        outputs: &mut [[u64; 4]],
    ) -> Result<(), &'static str> {
        let Some(func) = self.eval_comb_analog_64_fn else {
            return Err("circuit is not combinational");
        };
        if inputs.len() != self.num_inputs() || outputs.len() != self.num_outputs() {
            return Err("input/output slice width mismatch");
        }
        // SAFETY: `inputs` has `num_inputs` `u64`s and `outputs` has
        // `num_outputs * 4` writable `u64`s.
        unsafe { func(inputs.as_ptr(), outputs.as_mut_ptr().cast::<u64>()) };
        Ok(())
    }

    /// Pre-resolve a [`GeneSpace`] against this compiled circuit so hot
    /// `load_genomes` calls perform zero `HashMap` lookups.
    pub(crate) fn bind_gene_space(&self, space: &GeneSpace) -> Vec<BoundGene> {
        space
            .genes
            .iter()
            .enumerate()
            .filter_map(|(gene_idx, gene)| {
                let nid = self
                    .circuit
                    .node_at(Pos::new(gene.pos[0], gene.pos[1], gene.pos[2]))?
                    as usize;
                match gene.kind {
                    GeneKind::RepeaterDelay => {
                        let r_idx = self.layout.repeater_idx[nid]?;
                        Some(BoundGene {
                            gene_idx,
                            target: BoundGeneTarget::Repeater(r_idx),
                            original: gene.original.min(3) as u8,
                        })
                    }
                    GeneKind::ComparatorMode => {
                        let c_idx = self.layout.comparator_idx[nid]?;
                        Some(BoundGene {
                            gene_idx,
                            target: BoundGeneTarget::Comparator(c_idx),
                            original: u8::from(gene.original != 0),
                        })
                    }
                }
            })
            .collect()
    }
}

#[derive(Clone, Copy)]
pub(crate) enum BoundGeneTarget {
    Repeater(usize),
    Comparator(usize),
}

#[derive(Clone, Copy)]
pub(crate) struct BoundGene {
    gene_idx: usize,
    target: BoundGeneTarget,
    original: u8,
}

/* =========================== 64-Lane JIT State ============================ */

/// Reusable 64-lane tick-accurate sequential simulation state driven by
/// [`JitSimdCircuit`]'s native Cranelift machine code.
#[derive(Debug, Clone)]
pub struct JitSeqState64 {
    tick: u64,
    dig_out: Vec<u64>,
    ana_out: Vec<[u64; 4]>,
    delay_masks: Vec<[u64; 4]>,
    subtract_masks: Vec<u64>,
    pending: Vec<u64>,
    pending_any: Vec<u64>,
    slot_occupied: u16,
    prio_occupied: [u8; RING_SLOTS],
}

impl JitSeqState64 {
    /// Allocate a fresh 64-lane state initialized to `jit`'s starting world.
    pub fn new(jit: &JitSimdCircuit) -> Self {
        let n = jit.layout.n_nodes;
        let mut s = Self {
            tick: 0,
            dig_out: vec![0u64; n],
            ana_out: if jit.layout.pure_digital {
                Vec::new()
            } else {
                vec![[0u64; 4]; n]
            },
            delay_masks: vec![[0u64; 4]; jit.layout.num_repeaters],
            subtract_masks: vec![0u64; jit.layout.num_comparators],
            pending: vec![0u64; RING_SLOTS * 4 * n],
            pending_any: vec![0u64; n],
            slot_occupied: 0,
            prio_occupied: [0u8; RING_SLOTS],
        };
        s.reset(jit);
        s
    }

    /// Reset all 64 lanes back to `jit`'s initial state and default repeater
    /// delays / comparator modes (zero heap allocations, O(occupied slots)).
    pub fn reset(&mut self, jit: &JitSimdCircuit) {
        self.reset_keep_mutations(jit);
        for (nid, node) in jit.circuit.nodes().iter().enumerate() {
            match node.kind {
                SimdNodeKind::Repeater { delay_ticks, .. } => {
                    if let Some(r_idx) = jit.layout.repeater_idx[nid] {
                        let mut m = [0u64; 4];
                        m[((delay_ticks / 2).clamp(1, 4) - 1) as usize] = !0u64;
                        self.delay_masks[r_idx] = m;
                    }
                }
                SimdNodeKind::Comparator { subtract, .. } => {
                    if let Some(c_idx) = jit.layout.comparator_idx[nid] {
                        self.subtract_masks[c_idx] = if subtract { !0u64 } else { 0u64 };
                    }
                }
                _ => {}
            }
        }
    }

    /// Reset outputs and timing wheel while preserving currently loaded per-lane
    /// repeater delays and comparator modes.
    pub fn reset_keep_mutations(&mut self, jit: &JitSimdCircuit) {
        let n = jit.layout.n_nodes;
        self.tick = 0;
        if self.slot_occupied != 0 {
            let mut occ = self.slot_occupied;
            let stride = 4 * n;
            while occ != 0 {
                let s = occ.trailing_zeros() as usize;
                occ &= occ - 1;
                self.pending[s * stride..(s + 1) * stride].fill(0);
                self.prio_occupied[s] = 0;
            }
            self.slot_occupied = 0;
            self.pending_any.fill(0);
        }
        let nodes = jit.circuit.nodes();
        if jit.layout.pure_digital {
            for (dst, node) in self.dig_out.iter_mut().zip(nodes) {
                *dst = if node.init_output > 0 { !0u64 } else { 0u64 };
            }
        } else {
            for ((dst_d, dst_a), node) in self
                .dig_out
                .iter_mut()
                .zip(self.ana_out.iter_mut())
                .zip(nodes)
            {
                *dst_d = if node.init_output > 0 { !0u64 } else { 0u64 };
                *dst_a = bit_u4_splat(node.init_output);
            }
        }
    }

    /// Current simulation tick counter.
    pub fn tick_count(&self) -> u64 {
        self.tick
    }

    /// `true` iff no lane has any pending scheduled ticks in the timing wheel.
    pub fn is_all_quiescent(&self) -> bool {
        self.slot_occupied == 0
    }

    /// 64-lane bitmask where bit `lane` is `1` iff that lane still has at least
    /// one pending scheduled tick.
    pub fn pending_lanes(&self) -> u64 {
        if self.slot_occupied == 0 {
            return 0;
        }
        let mut mask = 0u64;
        for &w in &self.pending_any {
            mask |= w;
        }
        mask
    }

    /// Override per-lane repeater delays (`1..=4`) for gate node `node_idx`.
    pub fn set_repeater_delays(
        &mut self,
        jit: &JitSimdCircuit,
        node_idx: usize,
        delays_1_to_4: &[u8; 64],
    ) {
        let Some(r_idx) = jit.layout.repeater_idx.get(node_idx).copied().flatten() else {
            return;
        };
        let mut masks = [0u64; 4];
        for (lane, &d) in delays_1_to_4.iter().enumerate() {
            masks[(d.clamp(1, 4) - 1) as usize] |= 1u64 << lane;
        }
        self.delay_masks[r_idx] = masks;
    }

    /// Override per-lane comparator subtract mode (`bit lane = 1` => subtract).
    pub fn set_comparator_subtract_mask(
        &mut self,
        jit: &JitSimdCircuit,
        node_idx: usize,
        subtract_mask: u64,
    ) {
        let Some(c_idx) = jit.layout.comparator_idx.get(node_idx).copied().flatten() else {
            return;
        };
        self.subtract_masks[c_idx] = subtract_mask;
    }

    /// Load up to 64 [`Genome`]s from a [`GeneSpace`] into the 64 SIMD lanes.
    pub fn load_genomes(&mut self, jit: &JitSimdCircuit, space: &GeneSpace, genomes: &[Genome]) {
        let bound = jit.bind_gene_space(space);
        self.load_genomes_bound(&bound, genomes);
    }

    pub(crate) fn load_genomes_bound(&mut self, bound: &[BoundGene], genomes: &[Genome]) {
        let active = genomes.len().min(64);
        let unused_mask = if active == 64 {
            0u64
        } else {
            !((1u64 << active) - 1)
        };
        for bg in bound {
            match bg.target {
                BoundGeneTarget::Repeater(r_idx) => {
                    let mut masks = [0u64; 4];
                    masks[usize::from(bg.original)] = unused_mask;
                    self.delay_masks[r_idx] = masks;
                }
                BoundGeneTarget::Comparator(c_idx) => {
                    self.subtract_masks[c_idx] = if bg.original != 0 { unused_mask } else { 0u64 };
                }
            }
        }
        for (lane, genome) in genomes.iter().take(active).enumerate() {
            let bit = 1u64 << lane;
            let alleles = &genome.alleles;
            for bg in bound {
                let raw = alleles.get(bg.gene_idx).copied().unwrap_or(bg.original);
                match bg.target {
                    BoundGeneTarget::Repeater(r_idx) => {
                        self.delay_masks[r_idx][usize::from(raw).min(3)] |= bit;
                    }
                    BoundGeneTarget::Comparator(c_idx) => {
                        if raw != 0 {
                            self.subtract_masks[c_idx] |= bit;
                        }
                    }
                }
            }
        }
    }

    #[inline]
    fn make_header(&mut self) -> JitSeqHeader {
        JitSeqHeader {
            tick: self.tick,
            dig_out: self.dig_out.as_mut_ptr(),
            ana_out: self.ana_out.as_mut_ptr().cast::<u64>(),
            delay_masks: self.delay_masks.as_mut_ptr().cast::<u64>(),
            subtract_masks: self.subtract_masks.as_mut_ptr(),
            pending: self.pending.as_mut_ptr(),
            pending_any: self.pending_any.as_mut_ptr(),
            slot_occupied: self.slot_occupied,
            _pad: [0; 6],
            prio_occupied: self.prio_occupied,
            last_step_active: [0; 4],
            scratch_mask: [0; 4],
        }
    }

    #[inline]
    fn commit_header(&mut self, hdr: &JitSeqHeader) {
        self.tick = hdr.tick;
        self.slot_occupied = hdr.slot_occupied;
        self.prio_occupied = hdr.prio_occupied;
    }

    /// Set input lever `input_idx` across all 64 lanes, firing vanilla-exact
    /// boundary fanout notifications in native machine code.
    #[allow(unsafe_code)]
    pub fn set_input_mask(&mut self, jit: &JitSimdCircuit, input_idx: usize, new_mask: u64) {
        debug_assert!(input_idx < jit.num_inputs());
        let mut hdr = self.make_header();
        // SAFETY: `hdr` points exclusively into `self`'s owned buffers sized for `jit`.
        unsafe { (jit.set_input_64_fn)(&mut hdr, input_idx as u32, new_mask) };
        self.commit_header(&hdr);
    }

    /// Toggle input lever `input_idx` on lanes where `toggle_mask` has bit `1`.
    pub fn toggle_input_mask(&mut self, jit: &JitSimdCircuit, input_idx: usize, toggle_mask: u64) {
        let nid = jit.circuit.input_nodes()[input_idx] as usize;
        let new_mask = self.dig_out[nid] ^ toggle_mask;
        self.set_input_mask(jit, input_idx, new_mask);
    }

    /// Advance all 64 lanes by exactly 1 game tick in native machine code.
    #[allow(unsafe_code)]
    pub fn step(&mut self, jit: &JitSimdCircuit) -> u64 {
        let mut hdr = self.make_header();
        // SAFETY: `hdr` points exclusively into `self`'s owned buffers sized for `jit`.
        let active = unsafe { (jit.step_seq_64_fn)(&mut hdr) };
        self.commit_header(&hdr);
        active
    }

    /// Advance all 64 lanes by exact `ticks` game ticks (fast-forwarding empty
    /// ticks and breaking early on quiescence while advancing `tick_count()`).
    #[allow(unsafe_code)]
    pub fn run(&mut self, jit: &JitSimdCircuit, ticks: u64) {
        if ticks == 0 {
            return;
        }
        let mut hdr = self.make_header();
        // SAFETY: `last_active` is null so native code skips per-lane tracking.
        let steps_run = unsafe { (jit.run_seq_64_fn)(&mut hdr, ticks, std::ptr::null_mut(), 0) };
        self.commit_header(&hdr);
        if steps_run < ticks {
            self.tick = self.tick.wrapping_add(ticks - steps_run);
        }
    }

    /// Advance all 64 lanes up to `max_ticks` game ticks (stopping early when
    /// all 64 lanes become quiescent), returning per-lane settle ticks.
    pub fn run_until_quiescent(&mut self, jit: &JitSimdCircuit, max_ticks: u64) -> [u64; 64] {
        let mut last_active = [0u64; 64];
        let _ = self.run_until_quiescent_into(jit, max_ticks, 0, &mut last_active);
        last_active
    }

    /// Native multi-tick settle loop writing per-lane `last_active` tick values
    /// offset by `tick_base`, returning exact `steps_run` (`<= max_ticks`).
    #[allow(unsafe_code)]
    pub fn run_until_quiescent_into(
        &mut self,
        jit: &JitSimdCircuit,
        max_ticks: u64,
        tick_base: u64,
        last_active: &mut [u64; 64],
    ) -> u64 {
        if max_ticks == 0 {
            return 0;
        }
        let mut hdr = self.make_header();
        // SAFETY: `last_active` has 64 writable `u64` elements.
        let steps_run =
            unsafe { (jit.run_seq_64_fn)(&mut hdr, max_ticks, last_active.as_mut_ptr(), tick_base) };
        self.commit_header(&hdr);
        steps_run
    }

    /// Advance exactly `ticks` game ticks while recording per-lane `last_active`
    /// tick values offset by `tick_base` (fast-forwarding quiescent suffix).
    pub fn run_exact_into(
        &mut self,
        jit: &JitSimdCircuit,
        ticks: u64,
        tick_base: u64,
        last_active: &mut [u64; 64],
    ) {
        let steps_run = self.run_until_quiescent_into(jit, ticks, tick_base, last_active);
        if steps_run < ticks {
            self.tick = self.tick.wrapping_add(ticks - steps_run);
        }
    }

    /// Read output probe `out_idx` as a 64-lane Boolean bitmask (`bit lane = 1`
    /// iff signal strength `> 0` in `lane`).
    pub fn output_mask(&self, jit: &JitSimdCircuit, out_idx: usize) -> u64 {
        match &jit.circuit.output_probes()[out_idx] {
            OutputProbe::Node(nid) => {
                if jit.layout.pure_digital {
                    self.dig_out[*nid as usize]
                } else {
                    bit_u4_nonzero(self.ana_out[*nid as usize])
                }
            }
            OutputProbe::Const(c) => {
                if *c > 0 {
                    !0u64
                } else {
                    0u64
                }
            }
            OutputProbe::Wire { floor, edges } => {
                if jit.layout.pure_digital {
                    if *floor > 0 {
                        return !0u64;
                    }
                    let mut acc = 0u64;
                    for e in edges {
                        acc |= self.dig_out[e.src as usize];
                    }
                    acc
                } else {
                    bit_u4_nonzero(eval_edges_analog_64(*floor, edges, &self.ana_out))
                }
            }
        }
    }

    /// Read exact `0..=15` analog signal strength of output probe `out_idx` in
    /// `lane` (`0..64`).
    pub fn output_analog(&self, jit: &JitSimdCircuit, out_idx: usize, lane: usize) -> u8 {
        debug_assert!(lane < 64);
        match &jit.circuit.output_probes()[out_idx] {
            OutputProbe::Node(nid) => {
                if jit.layout.pure_digital {
                    if ((self.dig_out[*nid as usize] >> lane) & 1) != 0 {
                        15
                    } else {
                        0
                    }
                } else {
                    bit_u4_extract_lane(self.ana_out[*nid as usize], lane)
                }
            }
            OutputProbe::Const(c) => *c,
            OutputProbe::Wire { floor, edges } => {
                if jit.layout.pure_digital {
                    let mut best = *floor;
                    for e in edges {
                        if ((self.dig_out[e.src as usize] >> lane) & 1) != 0 {
                            best = best.max(15u8.saturating_sub(e.loss));
                        }
                    }
                    best
                } else {
                    let a = eval_edges_analog_64(*floor, edges, &self.ana_out);
                    bit_u4_extract_lane(a, lane)
                }
            }
        }
    }
}

/* =========================== 256-Lane JIT State =========================== */

/// Reusable **256-lane** (`2 × I64X2` NEON/SSE2 vector-sliced) tick-accurate
/// sequential simulation state driven by [`JitSimdCircuit`]'s native Cranelift
/// machine code.
#[derive(Debug, Clone)]
pub struct JitSeqState256 {
    tick: u64,
    dig_out: Vec<[u64; 4]>,
    ana_out: Vec<[[u64; 4]; 4]>,
    delay_masks: Vec<[[u64; 4]; 4]>,
    subtract_masks: Vec<[u64; 4]>,
    pending: Vec<[u64; 4]>,
    pending_any: Vec<[u64; 4]>,
    slot_occupied: u16,
    prio_occupied: [u8; RING_SLOTS],
}

impl JitSeqState256 {
    /// Allocate a fresh 256-lane state initialized to `jit`'s starting world.
    pub fn new(jit: &JitSimdCircuit) -> Self {
        let n = jit.layout.n_nodes;
        let mut s = Self {
            tick: 0,
            dig_out: vec![[0u64; 4]; n],
            ana_out: if jit.layout.pure_digital {
                Vec::new()
            } else {
                vec![[[0u64; 4]; 4]; n]
            },
            delay_masks: vec![[[0u64; 4]; 4]; jit.layout.num_repeaters],
            subtract_masks: vec![[0u64; 4]; jit.layout.num_comparators],
            pending: vec![[0u64; 4]; RING_SLOTS * 4 * n],
            pending_any: vec![[0u64; 4]; n],
            slot_occupied: 0,
            prio_occupied: [0u8; RING_SLOTS],
        };
        s.reset(jit);
        s
    }

    /// Reset all 256 lanes back to `jit`'s initial state and default repeater
    /// delays / comparator modes (zero heap allocations, O(occupied slots)).
    pub fn reset(&mut self, jit: &JitSimdCircuit) {
        self.reset_keep_mutations(jit);
        for (nid, node) in jit.circuit.nodes().iter().enumerate() {
            match node.kind {
                SimdNodeKind::Repeater { delay_ticks, .. } => {
                    if let Some(r_idx) = jit.layout.repeater_idx[nid] {
                        let mut m = [[0u64; 4]; 4];
                        m[((delay_ticks / 2).clamp(1, 4) - 1) as usize] = [!0u64; 4];
                        self.delay_masks[r_idx] = m;
                    }
                }
                SimdNodeKind::Comparator { subtract, .. } => {
                    if let Some(c_idx) = jit.layout.comparator_idx[nid] {
                        self.subtract_masks[c_idx] = if subtract { [!0u64; 4] } else { [0u64; 4] };
                    }
                }
                _ => {}
            }
        }
    }

    /// Reset outputs and timing wheel while preserving currently loaded per-lane
    /// repeater delays and comparator modes.
    pub fn reset_keep_mutations(&mut self, jit: &JitSimdCircuit) {
        let n = jit.layout.n_nodes;
        self.tick = 0;
        if self.slot_occupied != 0 {
            let mut occ = self.slot_occupied;
            let stride = 4 * n;
            while occ != 0 {
                let s = occ.trailing_zeros() as usize;
                occ &= occ - 1;
                self.pending[s * stride..(s + 1) * stride].fill([0u64; 4]);
                self.prio_occupied[s] = 0;
            }
            self.slot_occupied = 0;
            self.pending_any.fill([0u64; 4]);
        }
        let nodes = jit.circuit.nodes();
        if jit.layout.pure_digital {
            for (dst, node) in self.dig_out.iter_mut().zip(nodes) {
                *dst = if node.init_output > 0 {
                    [!0u64; 4]
                } else {
                    [0u64; 4]
                };
            }
        } else {
            for ((dst_d, dst_a), node) in self
                .dig_out
                .iter_mut()
                .zip(self.ana_out.iter_mut())
                .zip(nodes)
            {
                *dst_d = if node.init_output > 0 {
                    [!0u64; 4]
                } else {
                    [0u64; 4]
                };
                let b = bit_u4_splat(node.init_output);
                *dst_a = [[b[0]; 4], [b[1]; 4], [b[2]; 4], [b[3]; 4]];
            }
        }
    }

    /// Current simulation tick counter.
    pub fn tick_count(&self) -> u64 {
        self.tick
    }

    /// `true` iff no lane across all 256 lanes has any pending scheduled ticks.
    pub fn is_all_quiescent(&self) -> bool {
        self.slot_occupied == 0
    }

    /// 256-lane bitmask (`[u64; 4]`) of lanes that still have pending ticks.
    pub fn pending_lanes(&self) -> [u64; 4] {
        if self.slot_occupied == 0 {
            return [0u64; 4];
        }
        let mut acc = [0u64; 4];
        for w in &self.pending_any {
            acc[0] |= w[0];
            acc[1] |= w[1];
            acc[2] |= w[2];
            acc[3] |= w[3];
        }
        acc
    }

    /// Override per-lane repeater delays (`1..=4`) across all 256 lanes.
    pub fn set_repeater_delays(
        &mut self,
        jit: &JitSimdCircuit,
        node_idx: usize,
        delays_1_to_4: &[u8; 256],
    ) {
        let Some(r_idx) = jit.layout.repeater_idx.get(node_idx).copied().flatten() else {
            return;
        };
        let mut masks = [[0u64; 4]; 4];
        for (lane, &d) in delays_1_to_4.iter().enumerate() {
            masks[(d.clamp(1, 4) - 1) as usize][lane >> 6] |= 1u64 << (lane & 63);
        }
        self.delay_masks[r_idx] = masks;
    }

    /// Override per-lane comparator subtract mode across all 256 lanes.
    pub fn set_comparator_subtract_mask(
        &mut self,
        jit: &JitSimdCircuit,
        node_idx: usize,
        subtract_mask: [u64; 4],
    ) {
        let Some(c_idx) = jit.layout.comparator_idx.get(node_idx).copied().flatten() else {
            return;
        };
        self.subtract_masks[c_idx] = subtract_mask;
    }

    /// Load up to 256 [`Genome`]s from a [`GeneSpace`] into all 256 SIMD lanes.
    pub fn load_genomes(&mut self, jit: &JitSimdCircuit, space: &GeneSpace, genomes: &[Genome]) {
        let bound = jit.bind_gene_space(space);
        self.load_genomes_bound(&bound, genomes);
    }

    pub(crate) fn load_genomes_bound(&mut self, bound: &[BoundGene], genomes: &[Genome]) {
        let active = genomes.len().min(256);
        let mut unused = [0u64; 4];
        for (bank, slot) in unused.iter_mut().enumerate() {
            let bank_start = bank * 64;
            if active <= bank_start {
                *slot = !0u64;
            } else if active < bank_start + 64 {
                *slot = !((1u64 << (active - bank_start)) - 1);
            }
        }
        for bg in bound {
            match bg.target {
                BoundGeneTarget::Repeater(r_idx) => {
                    let mut masks = [[0u64; 4]; 4];
                    masks[usize::from(bg.original)] = unused;
                    self.delay_masks[r_idx] = masks;
                }
                BoundGeneTarget::Comparator(c_idx) => {
                    self.subtract_masks[c_idx] = if bg.original != 0 { unused } else { [0u64; 4] };
                }
            }
        }
        for (lane, genome) in genomes.iter().take(active).enumerate() {
            let bank = lane >> 6;
            let bit = 1u64 << (lane & 63);
            let alleles = &genome.alleles;
            for bg in bound {
                let raw = alleles.get(bg.gene_idx).copied().unwrap_or(bg.original);
                match bg.target {
                    BoundGeneTarget::Repeater(r_idx) => {
                        self.delay_masks[r_idx][usize::from(raw).min(3)][bank] |= bit;
                    }
                    BoundGeneTarget::Comparator(c_idx) => {
                        if raw != 0 {
                            self.subtract_masks[c_idx][bank] |= bit;
                        }
                    }
                }
            }
        }
    }

    #[inline]
    fn make_header(&mut self) -> JitSeqHeader {
        JitSeqHeader {
            tick: self.tick,
            dig_out: self.dig_out.as_mut_ptr().cast::<u64>(),
            ana_out: self.ana_out.as_mut_ptr().cast::<u64>(),
            delay_masks: self.delay_masks.as_mut_ptr().cast::<u64>(),
            subtract_masks: self.subtract_masks.as_mut_ptr().cast::<u64>(),
            pending: self.pending.as_mut_ptr().cast::<u64>(),
            pending_any: self.pending_any.as_mut_ptr().cast::<u64>(),
            slot_occupied: self.slot_occupied,
            _pad: [0; 6],
            prio_occupied: self.prio_occupied,
            last_step_active: [0; 4],
            scratch_mask: [0; 4],
        }
    }

    #[inline]
    fn commit_header(&mut self, hdr: &JitSeqHeader) {
        self.tick = hdr.tick;
        self.slot_occupied = hdr.slot_occupied;
        self.prio_occupied = hdr.prio_occupied;
    }

    /// Set input lever `input_idx` across all 256 lanes (`[u64; 4]`), firing
    /// vanilla-exact boundary fanout notifications in native machine code.
    #[allow(unsafe_code)]
    pub fn set_input_256(&mut self, jit: &JitSimdCircuit, input_idx: usize, new_mask: [u64; 4]) {
        debug_assert!(input_idx < jit.num_inputs());
        let mut hdr = self.make_header();
        // SAFETY: `hdr` points into `self`'s owned buffers; `new_mask` has 4 `u64`s.
        unsafe { (jit.set_input_256_fn)(&mut hdr, input_idx as u32, new_mask.as_ptr()) };
        self.commit_header(&hdr);
    }

    /// Advance all 256 lanes by exactly 1 game tick in native machine code.
    #[allow(unsafe_code)]
    pub fn step(&mut self, jit: &JitSimdCircuit) -> [u64; 4] {
        let mut hdr = self.make_header();
        // SAFETY: `hdr` points into `self`'s owned buffers sized for `jit`.
        let _ = unsafe { (jit.step_seq_256_fn)(&mut hdr) };
        self.commit_header(&hdr);
        hdr.last_step_active
    }

    /// Advance all 256 lanes by exact `ticks` game ticks (fast-forwarding empty
    /// ticks and breaking early on quiescence while advancing `tick_count()`).
    #[allow(unsafe_code)]
    pub fn run(&mut self, jit: &JitSimdCircuit, ticks: u64) {
        if ticks == 0 {
            return;
        }
        let mut hdr = self.make_header();
        // SAFETY: `last_active` is null so native code skips per-lane tracking.
        let steps_run = unsafe { (jit.run_seq_256_fn)(&mut hdr, ticks, std::ptr::null_mut(), 0) };
        self.commit_header(&hdr);
        if steps_run < ticks {
            self.tick = self.tick.wrapping_add(ticks - steps_run);
        }
    }

    /// Advance all 256 lanes up to `max_ticks` game ticks (stopping early when
    /// all 256 lanes become quiescent), returning per-lane settle ticks.
    pub fn run_until_quiescent(&mut self, jit: &JitSimdCircuit, max_ticks: u64) -> [u64; 256] {
        let mut last_active = [0u64; 256];
        let _ = self.run_until_quiescent_into(jit, max_ticks, 0, &mut last_active);
        last_active
    }

    /// Native multi-tick settle loop writing per-lane `last_active` tick values
    /// offset by `tick_base`, returning exact `steps_run` (`<= max_ticks`).
    #[allow(unsafe_code)]
    pub fn run_until_quiescent_into(
        &mut self,
        jit: &JitSimdCircuit,
        max_ticks: u64,
        tick_base: u64,
        last_active: &mut [u64; 256],
    ) -> u64 {
        if max_ticks == 0 {
            return 0;
        }
        let mut hdr = self.make_header();
        // SAFETY: `last_active` has 256 writable `u64` elements.
        let steps_run = unsafe {
            (jit.run_seq_256_fn)(&mut hdr, max_ticks, last_active.as_mut_ptr(), tick_base)
        };
        self.commit_header(&hdr);
        steps_run
    }

    /// Advance exactly `ticks` game ticks across all 256 lanes while recording
    /// per-lane `last_active` tick values offset by `tick_base`.
    pub fn run_exact_into(
        &mut self,
        jit: &JitSimdCircuit,
        ticks: u64,
        tick_base: u64,
        last_active: &mut [u64; 256],
    ) {
        let steps_run = self.run_until_quiescent_into(jit, ticks, tick_base, last_active);
        if steps_run < ticks {
            self.tick = self.tick.wrapping_add(ticks - steps_run);
        }
    }

    /// Read output probe `out_idx` across all 256 lanes (`[u64; 4]`).
    pub fn output_256(&self, jit: &JitSimdCircuit, out_idx: usize) -> [u64; 4] {
        match &jit.circuit.output_probes()[out_idx] {
            OutputProbe::Node(nid) => {
                if jit.layout.pure_digital {
                    self.dig_out[*nid as usize]
                } else {
                    let a = self.ana_out[*nid as usize];
                    [
                        a[0][0] | a[1][0] | a[2][0] | a[3][0],
                        a[0][1] | a[1][1] | a[2][1] | a[3][1],
                        a[0][2] | a[1][2] | a[2][2] | a[3][2],
                        a[0][3] | a[1][3] | a[2][3] | a[3][3],
                    ]
                }
            }
            OutputProbe::Const(c) => {
                if *c > 0 {
                    [!0u64; 4]
                } else {
                    [0u64; 4]
                }
            }
            OutputProbe::Wire { floor, edges } => {
                if jit.layout.pure_digital {
                    if *floor > 0 {
                        return [!0u64; 4];
                    }
                    let mut acc = [0u64; 4];
                    for e in edges {
                        let v = self.dig_out[e.src as usize];
                        acc[0] |= v[0];
                        acc[1] |= v[1];
                        acc[2] |= v[2];
                        acc[3] |= v[3];
                    }
                    acc
                } else {
                    let mut out = [0u64; 4];
                    for (bank, dst) in out.iter_mut().enumerate() {
                        let a = eval_edges_analog_bank(*floor, edges, &self.ana_out, bank);
                        *dst = bit_u4_nonzero(a);
                    }
                    out
                }
            }
        }
    }

    /// Read exact `0..=15` analog signal strength of output probe `out_idx` in
    /// `lane` (`0..256`).
    pub fn output_analog(&self, jit: &JitSimdCircuit, out_idx: usize, lane: usize) -> u8 {
        debug_assert!(lane < 256);
        let bank = lane >> 6;
        let bit = lane & 63;
        match &jit.circuit.output_probes()[out_idx] {
            OutputProbe::Node(nid) => {
                if jit.layout.pure_digital {
                    if ((self.dig_out[*nid as usize][bank] >> bit) & 1) != 0 {
                        15
                    } else {
                        0
                    }
                } else {
                    let a = self.ana_out[*nid as usize];
                    bit_u4_extract_lane([a[0][bank], a[1][bank], a[2][bank], a[3][bank]], bit)
                }
            }
            OutputProbe::Const(c) => *c,
            OutputProbe::Wire { floor, edges } => {
                if jit.layout.pure_digital {
                    let mut best = *floor;
                    for e in edges {
                        if ((self.dig_out[e.src as usize][bank] >> bit) & 1) != 0 {
                            best = best.max(15u8.saturating_sub(e.loss));
                        }
                    }
                    best
                } else {
                    let a = eval_edges_analog_bank(*floor, edges, &self.ana_out, bank);
                    bit_u4_extract_lane(a, bit)
                }
            }
        }
    }
}

/* ======================== Parallel Genome Helpers ========================= */

/// Evaluate a slice of arbitrary `genomes` in parallel across CPU cores,
/// packing **64 distinct mutated genomes per native JIT batch** with zero
/// inner-loop mutex contention or HashMap lookups.
pub fn eval_genomes_jit_simd_parallel<T, F>(
    jit: &JitSimdCircuit,
    space: &GeneSpace,
    genomes: &[Genome],
    threads: usize,
    eval_chunk: F,
) -> Vec<T>
where
    T: Send,
    F: Fn(&JitSimdCircuit, &mut JitSeqState64, usize) -> Vec<T> + Sync,
{
    let n = genomes.len();
    if n == 0 {
        return Vec::new();
    }
    let bound = jit.bind_gene_space(space);
    let num_chunks = n.div_ceil(64);
    let hw = std::thread::available_parallelism()
        .map(|x| x.get())
        .unwrap_or(1);
    let workers = if threads == 0 { hw } else { threads }
        .min(num_chunks)
        .max(1);
    let next = AtomicUsize::new(0);
    let grab = if num_chunks >= workers * 8 { 4 } else { 1 };

    let per_worker: Vec<Vec<(usize, Vec<T>)>> = std::thread::scope(|scope| {
        let handles: Vec<_> = (0..workers)
            .map(|_| {
                let bound_ref = &bound;
                let eval_ref = &eval_chunk;
                let next_ref = &next;
                scope.spawn(move || {
                    let mut state = jit.new_seq_state_64();
                    let mut local = Vec::new();
                    loop {
                        let base = next_ref.fetch_add(grab, Ordering::Relaxed);
                        if base >= num_chunks {
                            break;
                        }
                        let end_c = (base + grab).min(num_chunks);
                        for cidx in base..end_c {
                            let start = cidx * 64;
                            let end = (start + 64).min(n);
                            let active = end - start;
                            state.reset(jit);
                            state.load_genomes_bound(bound_ref, &genomes[start..end]);
                            let res = eval_ref(jit, &mut state, active);
                            debug_assert_eq!(res.len(), active);
                            local.push((cidx, res));
                        }
                    }
                    local
                })
            })
            .collect();
        handles
            .into_iter()
            .map(|h| h.join().expect("jit simd64 worker panicked"))
            .collect()
    });

    let mut ordered: Vec<Option<Vec<T>>> = (0..num_chunks).map(|_| None).collect();
    for worker_vec in per_worker {
        for (cidx, res) in worker_vec {
            ordered[cidx] = Some(res);
        }
    }
    let mut out = Vec::with_capacity(n);
    for slot in ordered {
        out.extend(slot.expect("missing jit simd64 chunk"));
    }
    out
}

/// Evaluate a slice of arbitrary `genomes` in parallel across CPU cores,
/// packing **256 distinct mutated genomes per native `2 × I64X2` NEON/SSE2
/// JIT batch** with zero inner-loop mutex contention or HashMap lookups!
pub fn eval_genomes_jit_simd256_parallel<T, F>(
    jit: &JitSimdCircuit,
    space: &GeneSpace,
    genomes: &[Genome],
    threads: usize,
    eval_chunk: F,
) -> Vec<T>
where
    T: Send,
    F: Fn(&JitSimdCircuit, &mut JitSeqState256, usize) -> Vec<T> + Sync,
{
    let n = genomes.len();
    if n == 0 {
        return Vec::new();
    }
    let bound = jit.bind_gene_space(space);
    let num_chunks = n.div_ceil(256);
    let hw = std::thread::available_parallelism()
        .map(|x| x.get())
        .unwrap_or(1);
    let workers = if threads == 0 { hw } else { threads }
        .min(num_chunks)
        .max(1);
    let next = AtomicUsize::new(0);
    let grab = if num_chunks >= workers * 8 { 4 } else { 1 };

    let per_worker: Vec<Vec<(usize, Vec<T>)>> = std::thread::scope(|scope| {
        let handles: Vec<_> = (0..workers)
            .map(|_| {
                let bound_ref = &bound;
                let eval_ref = &eval_chunk;
                let next_ref = &next;
                scope.spawn(move || {
                    let mut state = jit.new_seq_state_256();
                    let mut local = Vec::new();
                    loop {
                        let base = next_ref.fetch_add(grab, Ordering::Relaxed);
                        if base >= num_chunks {
                            break;
                        }
                        let end_c = (base + grab).min(num_chunks);
                        for cidx in base..end_c {
                            let start = cidx * 256;
                            let end = (start + 256).min(n);
                            let active = end - start;
                            state.reset(jit);
                            state.load_genomes_bound(bound_ref, &genomes[start..end]);
                            let res = eval_ref(jit, &mut state, active);
                            debug_assert_eq!(res.len(), active);
                            local.push((cidx, res));
                        }
                    }
                    local
                })
            })
            .collect();
        handles
            .into_iter()
            .map(|h| h.join().expect("jit simd256 worker panicked"))
            .collect()
    });

    let mut ordered: Vec<Option<Vec<T>>> = (0..num_chunks).map(|_| None).collect();
    for worker_vec in per_worker {
        for (cidx, res) in worker_vec {
            ordered[cidx] = Some(res);
        }
    }
    let mut out = Vec::with_capacity(n);
    for slot in ordered {
        out.extend(slot.expect("missing jit simd256 chunk"));
    }
    out
}

#[inline]
fn eval_edges_analog_64(floor: u8, edges: &[SimdEdge], state: &[[u64; 4]]) -> [u64; 4] {
    let mut acc = bit_u4_splat(floor);
    if floor == 15 {
        return acc;
    }
    for e in edges {
        let mut src = state[e.src as usize];
        if e.loss > 0 {
            src = bit_u4_sub(src, bit_u4_splat(e.loss));
        }
        acc = bit_u4_max(acc, src);
    }
    acc
}

#[inline]
fn eval_edges_analog_bank(
    floor: u8,
    edges: &[SimdEdge],
    state: &[[[u64; 4]; 4]],
    bank: usize,
) -> [u64; 4] {
    let mut acc = bit_u4_splat(floor);
    if floor == 15 {
        return acc;
    }
    for e in edges {
        let raw = state[e.src as usize];
        let mut src = [raw[0][bank], raw[1][bank], raw[2][bank], raw[3][bank]];
        if e.loss > 0 {
            src = bit_u4_sub(src, bit_u4_splat(e.loss));
        }
        acc = bit_u4_max(acc, src);
    }
    acc
}

/* ==================== Combinational Cranelift Lowering ==================== */

fn compile_comb_256_digital(
    module: &mut JITModule,
    ctx: &mut cranelift_codegen::Context,
    fctx: &mut FunctionBuilderContext,
    prog: &CombProgram,
) -> Result<(FuncId, usize), String> {
    let ptr_ty = module.target_config().pointer_type();
    ctx.func.signature = module.make_signature();
    ctx.func.signature.params.push(AbiParam::new(ptr_ty)); // in_ptr
    ctx.func.signature.params.push(AbiParam::new(ptr_ty)); // out_ptr
    ctx.func.signature.params.push(AbiParam::new(ptr_ty)); // num_blocks

    let id = module
        .declare_anonymous_function(&ctx.func.signature)
        .map_err(|e| e.to_string())?;
    ctx.func.name = UserFuncName::user(0, id.as_u32());

    {
        let mut f = FunctionBuilder::new(&mut ctx.func, fctx);
        let entry = f.create_block();
        let loop_blk = f.create_block();
        let exit_blk = f.create_block();
        f.append_block_params_for_function_params(entry);
        f.switch_to_block(entry);

        let in_ptr = f.block_params(entry)[0];
        let out_ptr = f.block_params(entry)[1];
        let num_blocks = f.block_params(entry)[2];

        let cur_in_var = f.declare_var(ptr_ty);
        let cur_out_var = f.declare_var(ptr_ty);
        let rem_var = f.declare_var(ptr_ty);
        f.def_var(cur_in_var, in_ptr);
        f.def_var(cur_out_var, out_ptr);
        f.def_var(rem_var, num_blocks);

        // Hoist SIMD constants outside the block loop.
        let c = ConstMasks::new(&mut f, LaneWidth::W256);

        let has_work = f.ins().icmp_imm(IntCC::NotEqual, num_blocks, 0);
        f.ins().brif(has_work, loop_blk, &[], exit_blk, &[]);

        f.switch_to_block(loop_blk);
        let cur_in = f.use_var(cur_in_var);
        let cur_out = f.use_var(cur_out_var);

        let total_slots = 2 + prog.inputs + prog.ops.len();
        let mut slots: Vec<Option<MaskVal>> = vec![None; total_slots];
        slots[0] = Some(c.zero);
        slots[1] = Some(c.ones);

        let get_slot = |f: &mut FunctionBuilder,
                        slots: &mut [Option<MaskVal>],
                        idx: usize|
         -> MaskVal {
            if let Some(v) = slots[idx] {
                return v;
            }
            debug_assert!((2..2 + prog.inputs).contains(&idx));
            let in_idx = idx - 2;
            let v = m_load(f, LaneWidth::W256, cur_in, (in_idx * 32) as i32);
            slots[idx] = Some(v);
            v
        };

        let base = 2 + prog.inputs;
        for (i, &op) in prog.ops.iter().enumerate() {
            let val = match op {
                CombOp::Or(a, b) => {
                    let va = get_slot(&mut f, &mut slots, a);
                    let vb = get_slot(&mut f, &mut slots, b);
                    m_bor(&mut f, va, vb)
                }
                CombOp::AndNot(a, b) => {
                    let va = get_slot(&mut f, &mut slots, a);
                    let vb = get_slot(&mut f, &mut slots, b);
                    m_band_not(&mut f, va, vb)
                }
                CombOp::Not(a) => {
                    let va = get_slot(&mut f, &mut slots, a);
                    m_bnot(&mut f, va)
                }
                CombOp::Copy(a) => get_slot(&mut f, &mut slots, a),
            };
            slots[base + i] = Some(val);
        }

        for (o, &slot_idx) in prog.outputs.iter().enumerate() {
            let v = get_slot(&mut f, &mut slots, slot_idx);
            m_store(&mut f, v, cur_out, (o * 32) as i32);
        }

        let in_stride = (prog.inputs * 32) as i64;
        let out_stride = (prog.outputs.len() * 32) as i64;
        let next_in = f.ins().iadd_imm(cur_in, in_stride);
        let next_out = f.ins().iadd_imm(cur_out, out_stride);
        let rem = f.use_var(rem_var);
        let next_rem = f.ins().iadd_imm(rem, -1);
        f.def_var(cur_in_var, next_in);
        f.def_var(cur_out_var, next_out);
        f.def_var(rem_var, next_rem);
        let cont = f.ins().icmp_imm(IntCC::NotEqual, next_rem, 0);
        f.ins().brif(cont, loop_blk, &[], exit_blk, &[]);

        f.switch_to_block(exit_blk);
        f.ins().return_(&[]);
        f.seal_all_blocks();
        f.finalize();
    }

    module
        .define_function(id, ctx)
        .map_err(|e| e.to_string())?;
    let bytes = ctx.compiled_code().unwrap().code_buffer().len();
    module.clear_context(ctx);
    Ok((id, bytes))
}

fn emit_analog_comb_dag(
    f: &mut FunctionBuilder,
    circuit: &SimdCircuit,
    topo: &[u32],
    width: LaneWidth,
    c: ConstMasks,
    input_vals: &[MaskVal],
) -> Vec<BitU4Val> {
    let nodes = circuit.nodes();
    let mut vals: Vec<BitU4Val> = vec![u4_splat(0, c); nodes.len()];
    for (i, node) in nodes.iter().enumerate() {
        if matches!(node.kind, SimdNodeKind::Lever) {
            vals[i] = u4_splat(node.init_output, c);
        }
    }
    for (&nid, &in_m) in circuit.input_nodes().iter().zip(input_vals) {
        vals[nid as usize] = u4_from_bool(in_m);
    }

    let eval_edges = |f: &mut FunctionBuilder,
                      floor: u8,
                      edges: &[SimdEdge],
                      vals: &[BitU4Val]|
     -> BitU4Val {
        let mut acc = u4_splat(floor, c);
        if floor == 15 {
            return acc;
        }
        for e in edges {
            let mut src = vals[e.src as usize];
            if e.loss > 0 {
                src = u4_sub(f, src, u4_splat(e.loss, c));
            }
            acc = u4_max(f, acc, src);
        }
        acc
    };

    for &nid in topo {
        let node = &nodes[nid as usize];
        let v = match node.kind {
            SimdNodeKind::Lever => vals[nid as usize],
            SimdNodeKind::Repeater { .. } | SimdNodeKind::Lamp => {
                let r = eval_edges(f, node.rear_const, &node.rear_edges, &vals);
                u4_from_bool(u4_nonzero(f, r))
            }
            SimdNodeKind::Torch => {
                let r = eval_edges(f, node.rear_const, &node.rear_edges, &vals);
                let nz = u4_nonzero(f, r);
                u4_from_bool(m_bnot(f, nz))
            }
            SimdNodeKind::Comparator {
                subtract,
                container_direct,
                container_through,
                ..
            } => {
                let rear = if let Some(cd) = container_direct {
                    u4_splat(cd, c)
                } else {
                    let r = eval_edges(f, node.rear_const, &node.rear_edges, &vals);
                    if let Some(ct) = container_through {
                        let a01 = m_band(f, r[0], r[1]);
                        let a23 = m_band(f, r[2], r[3]);
                        let is_15 = m_band(f, a01, a23);
                        u4_select(f, is_15, u4_splat(15, c), u4_splat(ct, c))
                    } else {
                        r
                    }
                };
                let side = eval_edges(f, node.side_const, &node.side_edges, &vals);
                if subtract {
                    u4_sub(f, rear, side)
                } else {
                    u4_compare(f, rear, side)
                }
            }
        };
        vals[nid as usize] = v;
    }

    let _ = width;
    circuit
        .output_probes()
        .iter()
        .map(|probe| match probe {
            OutputProbe::Node(nid) => vals[*nid as usize],
            OutputProbe::Const(cv) => u4_splat(*cv, c),
            OutputProbe::Wire { floor, edges } => eval_edges(f, *floor, edges, &vals),
        })
        .collect()
}

fn compile_comb_256_analog(
    module: &mut JITModule,
    ctx: &mut cranelift_codegen::Context,
    fctx: &mut FunctionBuilderContext,
    circuit: &SimdCircuit,
    topo: &[u32],
) -> Result<(FuncId, usize), String> {
    let ptr_ty = module.target_config().pointer_type();
    ctx.func.signature = module.make_signature();
    ctx.func.signature.params.push(AbiParam::new(ptr_ty)); // in_ptr
    ctx.func.signature.params.push(AbiParam::new(ptr_ty)); // out_ptr
    ctx.func.signature.params.push(AbiParam::new(ptr_ty)); // num_blocks

    let id = module
        .declare_anonymous_function(&ctx.func.signature)
        .map_err(|e| e.to_string())?;
    ctx.func.name = UserFuncName::user(0, id.as_u32());

    {
        let mut f = FunctionBuilder::new(&mut ctx.func, fctx);
        let entry = f.create_block();
        let loop_blk = f.create_block();
        let exit_blk = f.create_block();
        f.append_block_params_for_function_params(entry);
        f.switch_to_block(entry);

        let in_ptr = f.block_params(entry)[0];
        let out_ptr = f.block_params(entry)[1];
        let num_blocks = f.block_params(entry)[2];

        let cur_in_var = f.declare_var(ptr_ty);
        let cur_out_var = f.declare_var(ptr_ty);
        let rem_var = f.declare_var(ptr_ty);
        f.def_var(cur_in_var, in_ptr);
        f.def_var(cur_out_var, out_ptr);
        f.def_var(rem_var, num_blocks);

        // Process 256 lanes as 4 sequential 64-lane passes inside the native
        // block loop to keep 4-bit analog register pressure minimal.
        let c = ConstMasks::new(&mut f, LaneWidth::W64);
        let has_work = f.ins().icmp_imm(IntCC::NotEqual, num_blocks, 0);
        f.ins().brif(has_work, loop_blk, &[], exit_blk, &[]);

        f.switch_to_block(loop_blk);
        let cur_in = f.use_var(cur_in_var);
        let cur_out = f.use_var(cur_out_var);

        let n_in = circuit.num_inputs();
        let n_out = circuit.num_outputs();

        for w in 0..4i32 {
            let mut in_vals = Vec::with_capacity(n_in);
            for i in 0..n_in {
                in_vals.push(m_load(
                    &mut f,
                    LaneWidth::W64,
                    cur_in,
                    (i as i32) * 32 + w * 8,
                ));
            }
            let out_u4 = emit_analog_comb_dag(&mut f, circuit, topo, LaneWidth::W64, c, &in_vals);
            for (o, val) in out_u4.into_iter().enumerate() {
                let nz = u4_nonzero(&mut f, val);
                m_store(&mut f, nz, cur_out, (o as i32) * 32 + w * 8);
            }
        }

        let next_in = f.ins().iadd_imm(cur_in, (n_in * 32) as i64);
        let next_out = f.ins().iadd_imm(cur_out, (n_out * 32) as i64);
        let rem = f.use_var(rem_var);
        let next_rem = f.ins().iadd_imm(rem, -1);
        f.def_var(cur_in_var, next_in);
        f.def_var(cur_out_var, next_out);
        f.def_var(rem_var, next_rem);
        let cont = f.ins().icmp_imm(IntCC::NotEqual, next_rem, 0);
        f.ins().brif(cont, loop_blk, &[], exit_blk, &[]);

        f.switch_to_block(exit_blk);
        f.ins().return_(&[]);
        f.seal_all_blocks();
        f.finalize();
    }

    module
        .define_function(id, ctx)
        .map_err(|e| e.to_string())?;
    let bytes = ctx.compiled_code().unwrap().code_buffer().len();
    module.clear_context(ctx);
    Ok((id, bytes))
}

fn compile_comb_analog_64(
    module: &mut JITModule,
    ctx: &mut cranelift_codegen::Context,
    fctx: &mut FunctionBuilderContext,
    circuit: &SimdCircuit,
    topo: &[u32],
) -> Result<(FuncId, usize), String> {
    let ptr_ty = module.target_config().pointer_type();
    ctx.func.signature = module.make_signature();
    ctx.func.signature.params.push(AbiParam::new(ptr_ty)); // in_ptr (*const u64)
    ctx.func.signature.params.push(AbiParam::new(ptr_ty)); // out_ptr (*mut [u64; 4])

    let id = module
        .declare_anonymous_function(&ctx.func.signature)
        .map_err(|e| e.to_string())?;
    ctx.func.name = UserFuncName::user(0, id.as_u32());

    {
        let mut f = FunctionBuilder::new(&mut ctx.func, fctx);
        let entry = f.create_block();
        f.append_block_params_for_function_params(entry);
        f.switch_to_block(entry);

        let in_ptr = f.block_params(entry)[0];
        let out_ptr = f.block_params(entry)[1];
        let c = ConstMasks::new(&mut f, LaneWidth::W64);

        let n_in = circuit.num_inputs();
        let mut in_vals = Vec::with_capacity(n_in);
        for i in 0..n_in {
            in_vals.push(m_load(&mut f, LaneWidth::W64, in_ptr, (i * 8) as i32));
        }

        let out_u4 = emit_analog_comb_dag(&mut f, circuit, topo, LaneWidth::W64, c, &in_vals);
        for (o, val) in out_u4.into_iter().enumerate() {
            let base = (o * 32) as i32;
            m_store(&mut f, val[0], out_ptr, base);
            m_store(&mut f, val[1], out_ptr, base + 8);
            m_store(&mut f, val[2], out_ptr, base + 16);
            m_store(&mut f, val[3], out_ptr, base + 24);
        }

        f.ins().return_(&[]);
        f.seal_all_blocks();
        f.finalize();
    }

    module
        .define_function(id, ctx)
        .map_err(|e| e.to_string())?;
    let bytes = ctx.compiled_code().unwrap().code_buffer().len();
    module.clear_context(ctx);
    Ok((id, bytes))
}

/* ==================== Sequential Cranelift Lowering ======================= */

struct SeqEmitEnv<'a> {
    circuit: &'a SimdCircuit,
    layout: &'a SeqLayout,
    width: LaneWidth,
    c: ConstMasks,
    hdr: Value,
    tick: Value,
    dig_out_ptr: Value,
    ana_out_ptr: Value,
    delay_ptr: Value,
    sub_ptr: Value,
    pending_ptr: Value,
    pending_any_ptr: Value,
    /// Shared compact `Linkage::Local` `schedule_lanes` helper to keep
    /// generated code inside L1 I-cache.
    sched_fref: cranelift_codegen::ir::FuncRef,
    /// Optional out-of-line `Linkage::Local` notify helpers (used when total
    /// fanout edges exceed [`INLINE_FANOUT_LIMIT`]).
    notify_helpers: Option<&'a [Option<FuncId>]>,
    notify_boundary_helpers: Option<&'a [Option<FuncId>]>,
}

impl<'a> SeqEmitEnv<'a> {
    #[allow(clippy::too_many_arguments)]
    fn load_from_header(
        module: &mut JITModule,
        f: &mut FunctionBuilder,
        circuit: &'a SimdCircuit,
        layout: &'a SeqLayout,
        width: LaneWidth,
        ptr_ty: types::Type,
        hdr: Value,
        sched_id: FuncId,
        notify_helpers: Option<&'a [Option<FuncId>]>,
        notify_boundary_helpers: Option<&'a [Option<FuncId>]>,
    ) -> Self {
        let sched_fref = module.declare_func_in_func(sched_id, f.func);
        let c = ConstMasks::new(f, width);
        let tick = f
            .ins()
            .load(types::I64, MemFlags::new(), hdr, offset_of!(JitSeqHeader, tick) as i32);
        let dig_out_ptr = f.ins().load(
            ptr_ty,
            MemFlags::new(),
            hdr,
            offset_of!(JitSeqHeader, dig_out) as i32,
        );
        let ana_out_ptr = if !layout.pure_digital {
            f.ins().load(
                ptr_ty,
                MemFlags::new(),
                hdr,
                offset_of!(JitSeqHeader, ana_out) as i32,
            )
        } else {
            dig_out_ptr
        };
        let delay_ptr = if layout.num_repeaters > 0 {
            f.ins().load(
                ptr_ty,
                MemFlags::new(),
                hdr,
                offset_of!(JitSeqHeader, delay_masks) as i32,
            )
        } else {
            dig_out_ptr
        };
        let sub_ptr = if layout.num_comparators > 0 {
            f.ins().load(
                ptr_ty,
                MemFlags::new(),
                hdr,
                offset_of!(JitSeqHeader, subtract_masks) as i32,
            )
        } else {
            dig_out_ptr
        };
        let pending_ptr = f.ins().load(
            ptr_ty,
            MemFlags::new(),
            hdr,
            offset_of!(JitSeqHeader, pending) as i32,
        );
        let pending_any_ptr = f.ins().load(
            ptr_ty,
            MemFlags::new(),
            hdr,
            offset_of!(JitSeqHeader, pending_any) as i32,
        );

        Self {
            circuit,
            layout,
            width,
            c,
            hdr,
            tick,
            dig_out_ptr,
            ana_out_ptr,
            delay_ptr,
            sub_ptr,
            pending_ptr,
            pending_any_ptr,
            sched_fref,
            notify_helpers,
            notify_boundary_helpers,
        }
    }

    #[inline]
    fn wb(&self) -> i32 {
        self.width.word_bytes() as i32
    }
}

fn emit_eval_edges_digital(
    f: &mut FunctionBuilder,
    env: &SeqEmitEnv<'_>,
    floor: u8,
    edges: &[SimdEdge],
) -> MaskVal {
    if floor > 0 {
        return env.c.ones;
    }
    if edges.is_empty() {
        return env.c.zero;
    }
    let wb = env.wb();
    let mut acc = m_load(f, env.width, env.dig_out_ptr, (edges[0].src as i32) * wb);
    for e in &edges[1..] {
        let v = m_load(f, env.width, env.dig_out_ptr, (e.src as i32) * wb);
        acc = m_bor(f, acc, v);
    }
    acc
}

fn emit_eval_edges_analog(
    f: &mut FunctionBuilder,
    env: &SeqEmitEnv<'_>,
    floor: u8,
    edges: &[SimdEdge],
) -> BitU4Val {
    let mut acc = u4_splat(floor, env.c);
    if floor == 15 || edges.is_empty() {
        return acc;
    }
    let mut started = floor > 0;
    for e in edges {
        let mut src = u4_load(f, env.width, env.ana_out_ptr, e.src as usize);
        if e.loss > 0 {
            src = u4_sub(f, src, u4_splat(e.loss, env.c));
        }
        if !started {
            acc = src;
            started = true;
        } else {
            acc = u4_max(f, acc, src);
        }
    }
    acc
}

fn emit_eval_bool_input(
    f: &mut FunctionBuilder,
    env: &SeqEmitEnv<'_>,
    floor: u8,
    edges: &[SimdEdge],
) -> MaskVal {
    if env.layout.pure_digital {
        emit_eval_edges_digital(f, env, floor, edges)
    } else if floor > 0 {
        env.c.ones
    } else if edges.is_empty() {
        env.c.zero
    } else {
        let a = emit_eval_edges_analog(f, env, floor, edges);
        u4_nonzero(f, a)
    }
}

fn emit_eval_cmp_rear_analog(
    f: &mut FunctionBuilder,
    env: &SeqEmitEnv<'_>,
    node: &SimdNode,
    container_direct: Option<u8>,
    container_through: Option<u8>,
) -> BitU4Val {
    if let Some(cd) = container_direct {
        return u4_splat(cd, env.c);
    }
    let rear = emit_eval_edges_analog(f, env, node.rear_const, &node.rear_edges);
    if let Some(ct) = container_through {
        let a01 = m_band(f, rear[0], rear[1]);
        let a23 = m_band(f, rear[2], rear[3]);
        let is_15 = m_band(f, a01, a23);
        u4_select(f, is_15, u4_splat(15, env.c), u4_splat(ct, env.c))
    } else {
        rear
    }
}

fn compile_sched_helper(
    module: &mut JITModule,
    ctx: &mut cranelift_codegen::Context,
    fctx: &mut FunctionBuilderContext,
    layout: &SeqLayout,
    width: LaneWidth,
) -> Result<(FuncId, usize), String> {
    let ptr_ty = module.target_config().pointer_type();
    ctx.func.signature = module.make_signature();
    ctx.func.signature.params.push(AbiParam::new(ptr_ty)); // hdr
    ctx.func.signature.params.push(AbiParam::new(types::I32)); // entry_off
    ctx.func.signature.params.push(AbiParam::new(types::I32)); // any_off
    ctx.func.signature.params.push(AbiParam::new(types::I32)); // (delay << 4) | prio
    match width {
        LaneWidth::W64 => ctx.func.signature.params.push(AbiParam::new(types::I64)),
        LaneWidth::W256 => {
            ctx.func.signature.params.push(AbiParam::new(types::I64X2));
            ctx.func.signature.params.push(AbiParam::new(types::I64X2));
        }
    }
    let name = match width {
        LaneWidth::W64 => "sched_lanes_64",
        LaneWidth::W256 => "sched_lanes_256",
    };
    let fid = module
        .declare_function(name, Linkage::Local, &ctx.func.signature)
        .map_err(|e| e.to_string())?;
    ctx.func.name = UserFuncName::user(0, fid.as_u32());

    {
        let mut f = FunctionBuilder::new(&mut ctx.func, fctx);
        let entry = f.create_block();
        f.append_block_params_for_function_params(entry);
        f.switch_to_block(entry);

        let hdr = f.block_params(entry)[0];
        let entry_off32 = f.block_params(entry)[1];
        let any_off32 = f.block_params(entry)[2];
        let dp32 = f.block_params(entry)[3];
        let mask = match width {
            LaneWidth::W64 => MaskVal::W64(f.block_params(entry)[4]),
            LaneWidth::W256 => MaskVal::W256(f.block_params(entry)[4], f.block_params(entry)[5]),
        };

        let tick = f.ins().load(
            types::I64,
            MemFlags::new(),
            hdr,
            offset_of!(JitSeqHeader, tick) as i32,
        );
        let pending_ptr = f.ins().load(
            ptr_ty,
            MemFlags::new(),
            hdr,
            offset_of!(JitSeqHeader, pending) as i32,
        );
        let pending_any_ptr = f.ins().load(
            ptr_ty,
            MemFlags::new(),
            hdr,
            offset_of!(JitSeqHeader, pending_any) as i32,
        );

        let delay32 = f.ins().ushr_imm(dp32, 4);
        let prio32 = f.ins().band_imm(dp32, 3);
        let delay64 = f.ins().uextend(types::I64, delay32);
        let due_tick = f.ins().iadd(tick, delay64);
        let due_slot64 = f.ins().band_imm(due_tick, (RING_SLOTS - 1) as i64);
        let due_slot_ptr = if ptr_ty == types::I64 {
            due_slot64
        } else {
            f.ins().ireduce(ptr_ty, due_slot64)
        };

        let slot_stride = (4 * layout.n_nodes * width.word_bytes()) as i64;
        let slot_off = f.ins().imul_imm(due_slot_ptr, slot_stride);
        let entry_off_ptr = if ptr_ty == types::I64 {
            f.ins().uextend(types::I64, entry_off32)
        } else {
            entry_off32
        };
        let slot_base = f.ins().iadd(pending_ptr, slot_off);
        let entry_addr = f.ins().iadd(slot_base, entry_off_ptr);
        m_or_store(&mut f, width, mask, entry_addr, 0);

        let any_off_ptr = if ptr_ty == types::I64 {
            f.ins().uextend(types::I64, any_off32)
        } else {
            any_off32
        };
        let any_addr = f.ins().iadd(pending_any_ptr, any_off_ptr);
        m_or_store(&mut f, width, mask, any_addr, 0);

        // slot_occupied |= 1u16 << due_slot
        let due_slot32 = f.ins().ireduce(types::I32, due_slot64);
        let one32 = f.ins().iconst(types::I32, 1);
        let bit16 = f.ins().ishl(one32, due_slot32);
        let occ = f.ins().uload16(
            types::I32,
            MemFlags::new(),
            hdr,
            offset_of!(JitSeqHeader, slot_occupied) as i32,
        );
        let occ_new = f.ins().bor(occ, bit16);
        f.ins().istore16(
            MemFlags::new(),
            occ_new,
            hdr,
            offset_of!(JitSeqHeader, slot_occupied) as i32,
        );

        // prio_occupied[due_slot] |= 1u8 << prio
        let p_bit = f.ins().ishl(one32, prio32);
        let p_ptr = f.ins().iadd(hdr, due_slot_ptr);
        let p_occ = f.ins().uload8(
            types::I32,
            MemFlags::new(),
            p_ptr,
            offset_of!(JitSeqHeader, prio_occupied) as i32,
        );
        let p_new = f.ins().bor(p_occ, p_bit);
        f.ins().istore8(
            MemFlags::new(),
            p_new,
            p_ptr,
            offset_of!(JitSeqHeader, prio_occupied) as i32,
        );

        f.ins().return_(&[]);
        f.seal_all_blocks();
        f.finalize();
    }

    module
        .define_function(fid, ctx)
        .map_err(|e| e.to_string())?;
    let bytes = ctx.compiled_code().unwrap().code_buffer().len();
    module.clear_context(ctx);
    Ok((fid, bytes))
}

fn emit_schedule_lanes(
    f: &mut FunctionBuilder,
    env: &SeqEmitEnv<'_>,
    dst: usize,
    delay: u64,
    prio: usize,
    mask: MaskVal,
) {
    let wb = env.width.word_bytes();
    let entry_off = f
        .ins()
        .iconst(types::I32, ((prio * env.layout.n_nodes + dst) * wb) as i64);
    let any_off = f.ins().iconst(types::I32, (dst * wb) as i64);
    let dp = f.ins().iconst(types::I32, ((delay << 4) | (prio as u64)) as i64);
    match mask {
        MaskVal::W64(m) => {
            f.ins()
                .call(env.sched_fref, &[env.hdr, entry_off, any_off, dp, m]);
        }
        MaskVal::W256(v0, v1) => {
            f.ins()
                .call(env.sched_fref, &[env.hdr, entry_off, any_off, dp, v0, v1]);
        }
    }
}

fn emit_schedule_if_nonzero(
    f: &mut FunctionBuilder,
    env: &SeqEmitEnv<'_>,
    dst: usize,
    delay: u64,
    prio: usize,
    mask: MaskVal,
) {
    let nz = m_is_nonzero(f, mask);
    let then_blk = f.create_block();
    let cont_blk = f.create_block();
    f.ins().brif(nz, then_blk, &[], cont_blk, &[]);
    f.switch_to_block(then_blk);
    emit_schedule_lanes(f, env, dst, delay, prio, mask);
    f.ins().jump(cont_blk, &[]);
    f.switch_to_block(cont_blk);
}

fn emit_notify_one_inline(
    f: &mut FunctionBuilder,
    env: &SeqEmitEnv<'_>,
    dst: usize,
    changed: MaskVal,
    boundary: bool,
) {
    let node = &env.circuit.nodes()[dst];
    let wb = env.wb();
    let dst_off = (dst as i32) * wb;

    match node.kind {
        SimdNodeKind::Repeater { prioritize, .. } => {
            let pend = m_load(f, env.width, env.pending_any_ptr, dst_off);
            let eligible = m_band_not(f, changed, pend);
            let has_el = m_is_nonzero(f, eligible);
            let body_blk = f.create_block();
            let done_blk = f.create_block();
            f.ins().brif(has_el, body_blk, &[], done_blk, &[]);

            f.switch_to_block(body_blk);
            let unlocked_el = if node.side_const > 0 {
                f.ins().jump(done_blk, &[]);
                f.switch_to_block(done_blk);
                return;
            } else if node.side_edges.is_empty() {
                eligible
            } else {
                let locked = emit_eval_bool_input(f, env, node.side_const, &node.side_edges);
                m_band_not(f, eligible, locked)
            };

            let input = emit_eval_bool_input(f, env, node.rear_const, &node.rear_edges);
            let cur = m_load(f, env.width, env.dig_out_ptr, dst_off);
            let diff = m_bxor(f, cur, input);
            let want = m_band(f, unlocked_el, diff);
            let has_want = m_is_nonzero(f, want);
            let sched_blk = f.create_block();
            f.ins().brif(has_want, sched_blk, &[], done_blk, &[]);

            f.switch_to_block(sched_blk);
            let r_idx = env.layout.repeater_idx[dst].unwrap();
            let r_base = (r_idx as i32) * 4 * wb;
            for d in 0..4usize {
                let dm = m_load(f, env.width, env.delay_ptr, r_base + (d as i32) * wb);
                let m = m_band(f, want, dm);
                let base_delay = ((d + 1) * 2) as u64;
                let delay = if boundary {
                    base_delay.saturating_sub(1)
                } else {
                    base_delay
                };
                if prioritize {
                    emit_schedule_if_nonzero(f, env, dst, delay, PRIO_EXTREMELY_HIGH, m);
                } else {
                    let has_m = m_is_nonzero(f, m);
                    let split_blk = f.create_block();
                    let next_d_blk = f.create_block();
                    f.ins().brif(has_m, split_blk, &[], next_d_blk, &[]);
                    f.switch_to_block(split_blk);
                    let off = m_band(f, m, cur);
                    let on = m_band_not(f, m, cur);
                    emit_schedule_if_nonzero(f, env, dst, delay, PRIO_VERY_HIGH, off);
                    emit_schedule_if_nonzero(f, env, dst, delay, PRIO_HIGH, on);
                    f.ins().jump(next_d_blk, &[]);
                    f.switch_to_block(next_d_blk);
                }
            }
            f.ins().jump(done_blk, &[]);
            f.switch_to_block(done_blk);
        }
        SimdNodeKind::Torch => {
            let pend = m_load(f, env.width, env.pending_any_ptr, dst_off);
            let eligible = m_band_not(f, changed, pend);
            let has_el = m_is_nonzero(f, eligible);
            let body_blk = f.create_block();
            let done_blk = f.create_block();
            f.ins().brif(has_el, body_blk, &[], done_blk, &[]);

            f.switch_to_block(body_blk);
            let powered = emit_eval_bool_input(f, env, node.rear_const, &node.rear_edges);
            let cur_lit = m_load(f, env.width, env.dig_out_ptr, dst_off);
            let x = m_bxor(f, cur_lit, powered);
            let want = m_band_not(f, eligible, x);
            let delay = if boundary { 1 } else { 2 };
            emit_schedule_if_nonzero(f, env, dst, delay, PRIO_NORMAL, want);
            f.ins().jump(done_blk, &[]);
            f.switch_to_block(done_blk);
        }
        SimdNodeKind::Comparator {
            prioritize,
            container_direct,
            container_through,
            ..
        } => {
            let pend = m_load(f, env.width, env.pending_any_ptr, dst_off);
            let eligible = m_band_not(f, changed, pend);
            let has_el = m_is_nonzero(f, eligible);
            let body_blk = f.create_block();
            let done_blk = f.create_block();
            f.ins().brif(has_el, body_blk, &[], done_blk, &[]);

            f.switch_to_block(body_blk);
            let c_idx = env.layout.comparator_idx[dst].unwrap();
            let sub_mask = m_load(f, env.width, env.sub_ptr, (c_idx as i32) * wb);
            let want = if env.layout.pure_digital {
                let rear = if let Some(cd) = container_direct {
                    if cd > 0 { env.c.ones } else { env.c.zero }
                } else {
                    emit_eval_edges_digital(f, env, node.rear_const, &node.rear_edges)
                };
                let side = emit_eval_edges_digital(f, env, node.side_const, &node.side_edges);
                let sub_side = m_band(f, side, sub_mask);
                let desired = m_band_not(f, rear, sub_side);
                let cur = m_load(f, env.width, env.dig_out_ptr, dst_off);
                let diff = m_bxor(f, cur, desired);
                m_band(f, eligible, diff)
            } else {
                let rear =
                    emit_eval_cmp_rear_analog(f, env, node, container_direct, container_through);
                let side = emit_eval_edges_analog(f, env, node.side_const, &node.side_edges);
                let cmp_out = u4_compare(f, rear, side);
                let sub_out = u4_sub(f, rear, side);
                let desired = u4_select(f, sub_mask, sub_out, cmp_out);
                let cur = u4_load(f, env.width, env.ana_out_ptr, dst);
                let ne = u4_ne(f, cur, desired);
                m_band(f, eligible, ne)
            };
            let delay = if boundary { 1 } else { 2 };
            let prio = if prioritize { PRIO_HIGH } else { PRIO_NORMAL };
            emit_schedule_if_nonzero(f, env, dst, delay, prio, want);
            f.ins().jump(done_blk, &[]);
            f.switch_to_block(done_blk);
        }
        SimdNodeKind::Lamp => {
            let signal = emit_eval_bool_input(f, env, node.rear_const, &node.rear_edges);
            let cur_lit = m_load(f, env.width, env.dig_out_ptr, dst_off);
            let chg_unlit = m_band_not(f, changed, cur_lit);
            let turn_on = m_band(f, chg_unlit, signal);
            let has_on = m_is_nonzero(f, turn_on);
            let on_blk = f.create_block();
            let off_check_blk = f.create_block();
            f.ins().brif(has_on, on_blk, &[], off_check_blk, &[]);

            f.switch_to_block(on_blk);
            let next = m_bor(f, cur_lit, turn_on);
            m_store(f, next, env.dig_out_ptr, dst_off);
            if !env.layout.pure_digital {
                u4_store(f, env.width, u4_from_bool(next), env.ana_out_ptr, dst);
            }
            f.ins().jump(off_check_blk, &[]);

            f.switch_to_block(off_check_blk);
            let pend = m_load(f, env.width, env.pending_any_ptr, dst_off);
            let chg_lit = m_band(f, changed, cur_lit);
            let off_raw = m_band_not(f, chg_lit, signal);
            let turn_off = m_band_not(f, off_raw, pend);
            let delay = if boundary { 3 } else { 4 };
            emit_schedule_if_nonzero(f, env, dst, delay, PRIO_NORMAL, turn_off);
        }
        SimdNodeKind::Lever => {}
    }
}

fn emit_notify_fanout(
    module: &mut JITModule,
    f: &mut FunctionBuilder,
    env: &SeqEmitEnv<'_>,
    src: usize,
    changed: MaskVal,
    boundary: bool,
) {
    let fanout = &env.circuit.nodes()[src].fanout;
    if fanout.is_empty() {
        return;
    }
    let helpers = if boundary {
        env.notify_boundary_helpers
    } else {
        env.notify_helpers
    };
    if let Some(table) = helpers {
        if matches!(env.width, LaneWidth::W256) {
            m_store(
                f,
                changed,
                env.hdr,
                offset_of!(JitSeqHeader, scratch_mask) as i32,
            );
        }
        for &dst_u32 in fanout {
            let dst = dst_u32 as usize;
            if let Some(fid) = table[dst] {
                let fref = module.declare_func_in_func(fid, f.func);
                match changed {
                    MaskVal::W64(m) => {
                        f.ins().call(fref, &[env.hdr, m]);
                    }
                    MaskVal::W256(..) => {
                        f.ins().call(fref, &[env.hdr]);
                    }
                }
            }
        }
    } else {
        for &dst_u32 in fanout {
            emit_notify_one_inline(f, env, dst_u32 as usize, changed, boundary);
        }
    }
}

fn emit_fire_node(
    module: &mut JITModule,
    f: &mut FunctionBuilder,
    env: &SeqEmitEnv<'_>,
    nid: usize,
    fire: MaskVal,
) {
    let node = &env.circuit.nodes()[nid];
    let wb = env.wb();
    let nid_off = (nid as i32) * wb;

    match node.kind {
        SimdNodeKind::Repeater { .. } => {
            if node.side_const > 0 {
                return;
            }
            let active = if node.side_edges.is_empty() {
                fire
            } else {
                let locked = emit_eval_bool_input(f, env, node.side_const, &node.side_edges);
                m_band_not(f, fire, locked)
            };
            let done_blk = f.create_block();
            if !node.side_edges.is_empty() {
                let has_act = m_is_nonzero(f, active);
                let act_blk = f.create_block();
                f.ins().brif(has_act, act_blk, &[], done_blk, &[]);
                f.switch_to_block(act_blk);
            }

            let input = emit_eval_bool_input(f, env, node.rear_const, &node.rear_edges);
            let cur = m_load(f, env.width, env.dig_out_ptr, nid_off);
            let act_cur = m_band(f, active, cur);
            let turn_off = m_band_not(f, act_cur, input);
            let turn_on = m_band_not(f, active, cur);
            let changed = m_bor(f, turn_off, turn_on);

            let has_chg = m_is_nonzero(f, changed);
            let chg_blk = f.create_block();
            let stretch_chk_blk = f.create_block();
            f.ins().brif(has_chg, chg_blk, &[], stretch_chk_blk, &[]);

            f.switch_to_block(chg_blk);
            let cur_kept = m_band_not(f, cur, turn_off);
            let next = m_bor(f, cur_kept, turn_on);
            m_store(f, next, env.dig_out_ptr, nid_off);
            if !env.layout.pure_digital {
                u4_store(f, env.width, u4_from_bool(next), env.ana_out_ptr, nid);
            }
            emit_notify_fanout(module, f, env, nid, changed, false);
            f.ins().jump(stretch_chk_blk, &[]);

            f.switch_to_block(stretch_chk_blk);
            let stretch = m_band_not(f, turn_on, input);
            let has_stretch = m_is_nonzero(f, stretch);
            let stretch_blk = f.create_block();
            f.ins().brif(has_stretch, stretch_blk, &[], done_blk, &[]);

            f.switch_to_block(stretch_blk);
            let r_idx = env.layout.repeater_idx[nid].unwrap();
            let r_base = (r_idx as i32) * 4 * wb;
            for d in 0..4usize {
                let dm = m_load(f, env.width, env.delay_ptr, r_base + (d as i32) * wb);
                let m = m_band(f, stretch, dm);
                let delay = ((d + 1) * 2) as u64;
                emit_schedule_if_nonzero(f, env, nid, delay, PRIO_VERY_HIGH, m);
            }
            f.ins().jump(done_blk, &[]);
            f.switch_to_block(done_blk);
        }
        SimdNodeKind::Torch => {
            let powered = emit_eval_bool_input(f, env, node.rear_const, &node.rear_edges);
            let cur_lit = m_load(f, env.width, env.dig_out_ptr, nid_off);
            let x = m_bxor(f, cur_lit, powered);
            let flip = m_band_not(f, fire, x);
            let has_flip = m_is_nonzero(f, flip);
            let flip_blk = f.create_block();
            let done_blk = f.create_block();
            f.ins().brif(has_flip, flip_blk, &[], done_blk, &[]);

            f.switch_to_block(flip_blk);
            let next = m_bxor(f, cur_lit, flip);
            m_store(f, next, env.dig_out_ptr, nid_off);
            if !env.layout.pure_digital {
                u4_store(f, env.width, u4_from_bool(next), env.ana_out_ptr, nid);
            }
            emit_notify_fanout(module, f, env, nid, flip, false);
            f.ins().jump(done_blk, &[]);
            f.switch_to_block(done_blk);
        }
        SimdNodeKind::Comparator {
            container_direct,
            container_through,
            ..
        } => {
            let c_idx = env.layout.comparator_idx[nid].unwrap();
            let sub_mask = m_load(f, env.width, env.sub_ptr, (c_idx as i32) * wb);
            if env.layout.pure_digital {
                let rear = if let Some(cd) = container_direct {
                    if cd > 0 { env.c.ones } else { env.c.zero }
                } else {
                    emit_eval_edges_digital(f, env, node.rear_const, &node.rear_edges)
                };
                let side = emit_eval_edges_digital(f, env, node.side_const, &node.side_edges);
                let sub_side = m_band(f, side, sub_mask);
                let desired = m_band_not(f, rear, sub_side);
                let cur = m_load(f, env.width, env.dig_out_ptr, nid_off);
                let diff = m_bxor(f, cur, desired);
                let changed = m_band(f, fire, diff);
                let has_chg = m_is_nonzero(f, changed);
                let chg_blk = f.create_block();
                let done_blk = f.create_block();
                f.ins().brif(has_chg, chg_blk, &[], done_blk, &[]);

                f.switch_to_block(chg_blk);
                let cur_kept = m_band_not(f, cur, fire);
                let des_fire = m_band(f, desired, fire);
                let next = m_bor(f, cur_kept, des_fire);
                m_store(f, next, env.dig_out_ptr, nid_off);
                emit_notify_fanout(module, f, env, nid, changed, false);
                f.ins().jump(done_blk, &[]);
                f.switch_to_block(done_blk);
            } else {
                let rear =
                    emit_eval_cmp_rear_analog(f, env, node, container_direct, container_through);
                let side = emit_eval_edges_analog(f, env, node.side_const, &node.side_edges);
                let cmp_out = u4_compare(f, rear, side);
                let sub_out = u4_sub(f, rear, side);
                let desired = u4_select(f, sub_mask, sub_out, cmp_out);
                let cur = u4_load(f, env.width, env.ana_out_ptr, nid);
                let ne = u4_ne(f, cur, desired);
                let diff = m_band(f, ne, fire);
                let has_diff = m_is_nonzero(f, diff);
                let chg_blk = f.create_block();
                let done_blk = f.create_block();
                f.ins().brif(has_diff, chg_blk, &[], done_blk, &[]);

                f.switch_to_block(chg_blk);
                let next = u4_select(f, fire, desired, cur);
                u4_store(f, env.width, next, env.ana_out_ptr, nid);
                let nz = u4_nonzero(f, next);
                m_store(f, nz, env.dig_out_ptr, nid_off);
                emit_notify_fanout(module, f, env, nid, diff, false);
                f.ins().jump(done_blk, &[]);
                f.switch_to_block(done_blk);
            }
        }
        SimdNodeKind::Lamp => {
            let signal = emit_eval_bool_input(f, env, node.rear_const, &node.rear_edges);
            let cur_lit = m_load(f, env.width, env.dig_out_ptr, nid_off);
            let fire_lit = m_band(f, fire, cur_lit);
            let turn_off = m_band_not(f, fire_lit, signal);
            let has_off = m_is_nonzero(f, turn_off);
            let off_blk = f.create_block();
            let done_blk = f.create_block();
            f.ins().brif(has_off, off_blk, &[], done_blk, &[]);

            f.switch_to_block(off_blk);
            let next = m_band_not(f, cur_lit, turn_off);
            m_store(f, next, env.dig_out_ptr, nid_off);
            if !env.layout.pure_digital {
                u4_store(f, env.width, u4_from_bool(next), env.ana_out_ptr, nid);
            }
            f.ins().jump(done_blk, &[]);
            f.switch_to_block(done_blk);
        }
        SimdNodeKind::Lever => {}
    }
}

#[allow(clippy::too_many_arguments)]
fn compile_notify_helpers(
    module: &mut JITModule,
    ctx: &mut cranelift_codegen::Context,
    fctx: &mut FunctionBuilderContext,
    circuit: &SimdCircuit,
    layout: &SeqLayout,
    width: LaneWidth,
    sched_id: FuncId,
    boundary: bool,
) -> Result<(Vec<Option<FuncId>>, usize), String> {
    let ptr_ty = module.target_config().pointer_type();
    let mut ids = vec![None; layout.n_nodes];
    let mut bytes = 0usize;

    // Only emit helpers for nodes that are actually targets of at least one fanout edge.
    let mut is_target = vec![false; layout.n_nodes];
    for node in circuit.nodes() {
        for &dst in &node.fanout {
            is_target[dst as usize] = true;
        }
    }

    for (dst, &needed) in is_target.iter().enumerate() {
        if !needed || matches!(circuit.nodes()[dst].kind, SimdNodeKind::Lever) {
            continue;
        }
        ctx.func.signature = module.make_signature();
        ctx.func.signature.params.push(AbiParam::new(ptr_ty)); // hdr
        if matches!(width, LaneWidth::W64) {
            ctx.func.signature.params.push(AbiParam::new(types::I64)); // changed
        }
        let tag = match (width, boundary) {
            (LaneWidth::W64, false) => "n64",
            (LaneWidth::W64, true) => "nb64",
            (LaneWidth::W256, false) => "n256",
            (LaneWidth::W256, true) => "nb256",
        };
        let fid = module
            .declare_function(&format!("{tag}_{dst}"), Linkage::Local, &ctx.func.signature)
            .map_err(|e| e.to_string())?;
        ctx.func.name = UserFuncName::user(0, fid.as_u32());

        {
            let mut f = FunctionBuilder::new(&mut ctx.func, fctx);
            let entry = f.create_block();
            f.append_block_params_for_function_params(entry);
            f.switch_to_block(entry);
            let hdr = f.block_params(entry)[0];
            let changed = match width {
                LaneWidth::W64 => MaskVal::W64(f.block_params(entry)[1]),
                LaneWidth::W256 => m_load(
                    &mut f,
                    LaneWidth::W256,
                    hdr,
                    offset_of!(JitSeqHeader, scratch_mask) as i32,
                ),
            };
            let env = SeqEmitEnv::load_from_header(
                module, &mut f, circuit, layout, width, ptr_ty, hdr, sched_id, None, None,
            );
            emit_notify_one_inline(&mut f, &env, dst, changed, boundary);
            f.ins().return_(&[]);
            f.seal_all_blocks();
            f.finalize();
        }
        module
            .define_function(fid, ctx)
            .map_err(|e| e.to_string())?;
        bytes += ctx.compiled_code().unwrap().code_buffer().len();
        module.clear_context(ctx);
        ids[dst] = Some(fid);
    }

    Ok((ids, bytes))
}

fn compile_seq_kernels(
    module: &mut JITModule,
    ctx: &mut cranelift_codegen::Context,
    fctx: &mut FunctionBuilderContext,
    circuit: &SimdCircuit,
    layout: &SeqLayout,
    width: LaneWidth,
) -> Result<(FuncId, FuncId, FuncId, usize), String> {
    let ptr_ty = module.target_config().pointer_type();
    let mut total_bytes = 0usize;

    let (sched_id, sched_bytes) = compile_sched_helper(module, ctx, fctx, layout, width)?;
    total_bytes += sched_bytes;

    let (notify_helpers, notify_boundary_helpers) = if layout.total_fanout_edges > INLINE_FANOUT_LIMIT
    {
        let (h, b1) =
            compile_notify_helpers(module, ctx, fctx, circuit, layout, width, sched_id, false)?;
        let (hb, b2) =
            compile_notify_helpers(module, ctx, fctx, circuit, layout, width, sched_id, true)?;
        total_bytes += b1 + b2;
        (Some(h), Some(hb))
    } else {
        (None, None)
    };

    // 1. `step_one_tick`: `extern "C" fn(hdr: *mut JitSeqHeader) -> u64`
    ctx.func.signature = module.make_signature();
    ctx.func.signature.params.push(AbiParam::new(ptr_ty));
    ctx.func.signature.returns.push(AbiParam::new(types::I64));
    let step_name = match width {
        LaneWidth::W64 => "step_seq_64",
        LaneWidth::W256 => "step_seq_256",
    };
    let step_id = module
        .declare_function(step_name, Linkage::Local, &ctx.func.signature)
        .map_err(|e| e.to_string())?;
    ctx.func.name = UserFuncName::user(0, step_id.as_u32());

    {
        let mut f = FunctionBuilder::new(&mut ctx.func, fctx);
        let entry = f.create_block();
        f.append_block_params_for_function_params(entry);
        f.switch_to_block(entry);

        let hdr = f.block_params(entry)[0];
        let env = SeqEmitEnv::load_from_header(
            module,
            &mut f,
            circuit,
            layout,
            width,
            ptr_ty,
            hdr,
            sched_id,
            notify_helpers.as_deref(),
            notify_boundary_helpers.as_deref(),
        );

        let act64_var = f.declare_var(types::I64);
        let act_v0_var = f.declare_var(types::I64X2);
        let act_v1_var = f.declare_var(types::I64X2);
        match env.c.zero {
            MaskVal::W64(z) => f.def_var(act64_var, z),
            MaskVal::W256(z0, z1) => {
                f.def_var(act_v0_var, z0);
                f.def_var(act_v1_var, z1);
            }
        }

        let slot64 = f.ins().band_imm(env.tick, (RING_SLOTS - 1) as i64);
        let slot_ptr = if ptr_ty == types::I64 {
            slot64
        } else {
            f.ins().ireduce(ptr_ty, slot64)
        };
        let p_ptr = f.ins().iadd(hdr, slot_ptr);
        let p_occ = f.ins().uload8(
            types::I32,
            MemFlags::new(),
            p_ptr,
            offset_of!(JitSeqHeader, prio_occupied) as i32,
        );

        let active_slot_blk = f.create_block();
        let finish_blk = f.create_block();
        let slot_has_work = f.ins().icmp_imm(IntCC::NotEqual, p_occ, 0);
        f.ins()
            .brif(slot_has_work, active_slot_blk, &[], finish_blk, &[]);

        f.switch_to_block(active_slot_blk);
        // Clear prio_occupied[slot] = 0 and clear bit `slot` in slot_occupied.
        let zero32 = f.ins().iconst(types::I32, 0);
        f.ins().istore8(
            MemFlags::new(),
            zero32,
            p_ptr,
            offset_of!(JitSeqHeader, prio_occupied) as i32,
        );
        let slot32 = f.ins().ireduce(types::I32, slot64);
        let one32 = f.ins().iconst(types::I32, 1);
        let bit16 = f.ins().ishl(one32, slot32);
        let occ = f.ins().uload16(
            types::I32,
            MemFlags::new(),
            hdr,
            offset_of!(JitSeqHeader, slot_occupied) as i32,
        );
        let occ_clr = f.ins().band_not(occ, bit16);
        f.ins().istore16(
            MemFlags::new(),
            occ_clr,
            hdr,
            offset_of!(JitSeqHeader, slot_occupied) as i32,
        );

        let slot_stride = (4 * layout.n_nodes * width.word_bytes()) as i64;
        let slot_off = f.ins().imul_imm(slot_ptr, slot_stride);
        let slot_base = f.ins().iadd(env.pending_ptr, slot_off);
        let wb = env.wb();

        for (prio, bucket) in layout.bucket_nodes.iter().enumerate() {
            if bucket.is_empty() {
                continue;
            }
            let prio_blk = f.create_block();
            let next_prio_blk = f.create_block();
            let has_p = f.ins().band_imm(p_occ, 1i64 << prio);
            let p_nz = f.ins().icmp_imm(IntCC::NotEqual, has_p, 0);
            f.ins().brif(p_nz, prio_blk, &[], next_prio_blk, &[]);

            f.switch_to_block(prio_blk);
            let prio_base = (prio * layout.n_nodes) as i32;
            for &nid in bucket {
                let entry_off = (prio_base + nid as i32) * wb;
                let fire = m_load(&mut f, width, slot_base, entry_off);
                let fire_nz = m_is_nonzero(&mut f, fire);
                let fire_blk = f.create_block();
                let next_node_blk = f.create_block();
                f.ins().brif(fire_nz, fire_blk, &[], next_node_blk, &[]);

                f.switch_to_block(fire_blk);
                m_store(&mut f, env.c.zero, slot_base, entry_off);
                match fire {
                    MaskVal::W64(m) => {
                        let cur_act = f.use_var(act64_var);
                        let new_act = f.ins().bor(cur_act, m);
                        f.def_var(act64_var, new_act);
                    }
                    MaskVal::W256(m0, m1) => {
                        let c0 = f.use_var(act_v0_var);
                        let c1 = f.use_var(act_v1_var);
                        let n0 = f.ins().bor(c0, m0);
                        let n1 = f.ins().bor(c1, m1);
                        f.def_var(act_v0_var, n0);
                        f.def_var(act_v1_var, n1);
                    }
                }
                m_and_not_store(&mut f, width, fire, env.pending_any_ptr, (nid as i32) * wb);
                emit_fire_node(module, &mut f, &env, nid, fire);
                f.ins().jump(next_node_blk, &[]);
                f.switch_to_block(next_node_blk);
            }
            f.ins().jump(next_prio_blk, &[]);
            f.switch_to_block(next_prio_blk);
        }

        f.ins().jump(finish_blk, &[]);
        f.switch_to_block(finish_blk);

        // Advance tick += 1
        let next_tick = f.ins().iadd_imm(env.tick, 1);
        f.ins().store(
            MemFlags::new(),
            next_tick,
            hdr,
            offset_of!(JitSeqHeader, tick) as i32,
        );

        let ret_val = match width {
            LaneWidth::W64 => f.use_var(act64_var),
            LaneWidth::W256 => {
                let v0 = f.use_var(act_v0_var);
                let v1 = f.use_var(act_v1_var);
                m_store(
                    &mut f,
                    MaskVal::W256(v0, v1),
                    hdr,
                    offset_of!(JitSeqHeader, last_step_active) as i32,
                );
                let o = f.ins().bor(v0, v1);
                let lo = f.ins().extractlane(o, 0);
                let hi = f.ins().extractlane(o, 1);
                f.ins().bor(lo, hi)
            }
        };
        f.ins().return_(&[ret_val]);
        f.seal_all_blocks();
        f.finalize();
    }

    module
        .define_function(step_id, ctx)
        .map_err(|e| e.to_string())?;
    total_bytes += ctx.compiled_code().unwrap().code_buffer().len();
    module.clear_context(ctx);

    // 2. `run_seq`: `extern "C" fn(hdr, max_ticks, last_active, tick_base) -> u64`
    ctx.func.signature = module.make_signature();
    ctx.func.signature.params.push(AbiParam::new(ptr_ty)); // hdr
    ctx.func.signature.params.push(AbiParam::new(types::I64)); // max_ticks
    ctx.func.signature.params.push(AbiParam::new(ptr_ty)); // last_active (*mut u64 or null)
    ctx.func.signature.params.push(AbiParam::new(types::I64)); // tick_base
    ctx.func.signature.returns.push(AbiParam::new(types::I64)); // steps_run

    let run_id = module
        .declare_anonymous_function(&ctx.func.signature)
        .map_err(|e| e.to_string())?;
    ctx.func.name = UserFuncName::user(0, run_id.as_u32());

    {
        let mut f = FunctionBuilder::new(&mut ctx.func, fctx);
        let entry = f.create_block();
        let loop_hdr = f.create_block();
        let check_occ_blk = f.create_block();
        let check_skip_blk = f.create_block();
        let do_skip_blk = f.create_block();
        let do_step_blk = f.create_block();
        let record_blk = f.create_block();
        let exit_blk = f.create_block();

        f.append_block_params_for_function_params(entry);
        f.switch_to_block(entry);

        let hdr = f.block_params(entry)[0];
        let max_ticks = f.block_params(entry)[1];
        let last_active = f.block_params(entry)[2];
        let tick_base = f.block_params(entry)[3];

        let steps_var = f.declare_var(types::I64);
        let zero64 = f.ins().iconst(types::I64, 0);
        f.def_var(steps_var, zero64);

        let step_fref = module.declare_func_in_func(step_id, f.func);
        f.ins().jump(loop_hdr, &[]);

        f.switch_to_block(loop_hdr);
        let steps_run = f.use_var(steps_var);
        let done_ticks = f
            .ins()
            .icmp(IntCC::UnsignedGreaterThanOrEqual, steps_run, max_ticks);
        f.ins().brif(done_ticks, exit_blk, &[], check_occ_blk, &[]);

        f.switch_to_block(check_occ_blk);
        let occ = f.ins().uload16(
            types::I32,
            MemFlags::new(),
            hdr,
            offset_of!(JitSeqHeader, slot_occupied) as i32,
        );
        let is_quiescent = f.ins().icmp_imm(IntCC::Equal, occ, 0);
        f.ins()
            .brif(is_quiescent, exit_blk, &[], check_skip_blk, &[]);

        f.switch_to_block(check_skip_blk);
        let tick = f.ins().load(
            types::I64,
            MemFlags::new(),
            hdr,
            offset_of!(JitSeqHeader, tick) as i32,
        );
        let tick32 = f.ins().ireduce(types::I32, tick);
        let slot32 = f.ins().band_imm(tick32, 15);
        let occ_hi = f.ins().ishl_imm(occ, 16);
        let dup = f.ins().bor(occ, occ_hi);
        let shifted = f.ins().ushr(dup, slot32);
        let dist32 = f.ins().ctz(shifted);
        let has_skip = f.ins().icmp_imm(IntCC::NotEqual, dist32, 0);
        f.ins().brif(has_skip, do_skip_blk, &[], do_step_blk, &[]);

        f.switch_to_block(do_skip_blk);
        let dist64 = f.ins().uextend(types::I64, dist32);
        let rem = f.ins().isub(max_ticks, steps_run);
        let skip = f.ins().umin(dist64, rem);
        let new_tick = f.ins().iadd(tick, skip);
        f.ins().store(
            MemFlags::new(),
            new_tick,
            hdr,
            offset_of!(JitSeqHeader, tick) as i32,
        );
        let new_steps = f.ins().iadd(steps_run, skip);
        f.def_var(steps_var, new_steps);
        f.ins().jump(loop_hdr, &[]);

        f.switch_to_block(do_step_blk);
        let call = f.ins().call(step_fref, &[hdr]);
        let any_active = f.inst_results(call)[0];
        let next_steps = f.ins().iadd_imm(steps_run, 1);
        f.def_var(steps_var, next_steps);

        let has_act = f.ins().icmp_imm(IntCC::NotEqual, any_active, 0);
        let has_ptr = f.ins().icmp_imm(IntCC::NotEqual, last_active, 0);
        let need_rec = f.ins().band(has_act, has_ptr);
        f.ins().brif(need_rec, record_blk, &[], loop_hdr, &[]);

        f.switch_to_block(record_blk);
        let elapsed = f.ins().iadd(tick_base, next_steps);
        match width {
            LaneWidth::W64 => {
                emit_record_active_bits(&mut f, ptr_ty, any_active, last_active, 0, elapsed);
            }
            LaneWidth::W256 => {
                for bank in 0..4usize {
                    let word = f.ins().load(
                        types::I64,
                        MemFlags::new(),
                        hdr,
                        (offset_of!(JitSeqHeader, last_step_active) + bank * 8) as i32,
                    );
                    emit_record_active_bits(
                        &mut f,
                        ptr_ty,
                        word,
                        last_active,
                        (bank * 64 * 8) as i32,
                        elapsed,
                    );
                }
            }
        }
        f.ins().jump(loop_hdr, &[]);

        f.switch_to_block(exit_blk);
        let final_steps = f.use_var(steps_var);
        f.ins().return_(&[final_steps]);
        f.seal_all_blocks();
        f.finalize();
    }

    module
        .define_function(run_id, ctx)
        .map_err(|e| e.to_string())?;
    total_bytes += ctx.compiled_code().unwrap().code_buffer().len();
    module.clear_context(ctx);

    // 3. `set_input`:
    //    W64 : extern "C" fn(hdr: *mut JitSeqHeader, input_idx: u32, new_mask: u64)
    //    W256: extern "C" fn(hdr: *mut JitSeqHeader, input_idx: u32, new_mask_ptr: *const u64)
    ctx.func.signature = module.make_signature();
    ctx.func.signature.params.push(AbiParam::new(ptr_ty)); // hdr
    ctx.func.signature.params.push(AbiParam::new(types::I32)); // input_idx
    match width {
        LaneWidth::W64 => ctx.func.signature.params.push(AbiParam::new(types::I64)),
        LaneWidth::W256 => ctx.func.signature.params.push(AbiParam::new(ptr_ty)),
    }

    let set_in_id = module
        .declare_anonymous_function(&ctx.func.signature)
        .map_err(|e| e.to_string())?;
    ctx.func.name = UserFuncName::user(0, set_in_id.as_u32());

    {
        let mut f = FunctionBuilder::new(&mut ctx.func, fctx);
        let entry = f.create_block();
        let exit_blk = f.create_block();
        f.append_block_params_for_function_params(entry);
        f.switch_to_block(entry);

        let hdr = f.block_params(entry)[0];
        let input_idx = f.block_params(entry)[1];
        let arg2 = f.block_params(entry)[2];

        let new_mask = match width {
            LaneWidth::W64 => MaskVal::W64(arg2),
            LaneWidth::W256 => m_load(&mut f, LaneWidth::W256, arg2, 0),
        };
        let env = SeqEmitEnv::load_from_header(
            module,
            &mut f,
            circuit,
            layout,
            width,
            ptr_ty,
            hdr,
            sched_id,
            notify_helpers.as_deref(),
            notify_boundary_helpers.as_deref(),
        );
        let wb = env.wb();

        for (i, &nid_u32) in circuit.input_nodes().iter().enumerate() {
            let match_blk = f.create_block();
            let next_blk = f.create_block();
            let eq = f.ins().icmp_imm(IntCC::Equal, input_idx, i as i64);
            f.ins().brif(eq, match_blk, &[], next_blk, &[]);

            f.switch_to_block(match_blk);
            let nid = nid_u32 as usize;
            let nid_off = (nid as i32) * wb;
            let old = m_load(&mut f, width, env.dig_out_ptr, nid_off);
            let changed = m_bxor(&mut f, old, new_mask);
            let has_chg = m_is_nonzero(&mut f, changed);
            let apply_blk = f.create_block();
            f.ins().brif(has_chg, apply_blk, &[], exit_blk, &[]);

            f.switch_to_block(apply_blk);
            m_store(&mut f, new_mask, env.dig_out_ptr, nid_off);
            if !layout.pure_digital {
                u4_store(&mut f, width, u4_from_bool(new_mask), env.ana_out_ptr, nid);
            }
            emit_notify_fanout(module, &mut f, &env, nid, changed, true);
            f.ins().jump(exit_blk, &[]);

            f.switch_to_block(next_blk);
        }
        f.ins().jump(exit_blk, &[]);

        f.switch_to_block(exit_blk);
        f.ins().return_(&[]);
        f.seal_all_blocks();
        f.finalize();
    }

    module
        .define_function(set_in_id, ctx)
        .map_err(|e| e.to_string())?;
    total_bytes += ctx.compiled_code().unwrap().code_buffer().len();
    module.clear_context(ctx);

    Ok((step_id, run_id, set_in_id, total_bytes))
}

fn emit_record_active_bits(
    f: &mut FunctionBuilder,
    ptr_ty: types::Type,
    bits_init: Value,
    base_ptr: Value,
    bank_byte_off: i32,
    elapsed: Value,
) {
    let bits_var = f.declare_var(types::I64);
    f.def_var(bits_var, bits_init);

    let chk_blk = f.create_block();
    let body_blk = f.create_block();
    let done_blk = f.create_block();
    f.ins().jump(chk_blk, &[]);

    f.switch_to_block(chk_blk);
    let bits = f.use_var(bits_var);
    let nz = f.ins().icmp_imm(IntCC::NotEqual, bits, 0);
    f.ins().brif(nz, body_blk, &[], done_blk, &[]);

    f.switch_to_block(body_blk);
    let lane = f.ins().ctz(bits);
    let lane_ptr = if ptr_ty == types::I64 {
        lane
    } else {
        f.ins().ireduce(ptr_ty, lane)
    };
    let byte_off = f.ins().ishl_imm(lane_ptr, 3);
    let addr = f.ins().iadd(base_ptr, byte_off);
    f.ins().store(MemFlags::new(), elapsed, addr, bank_byte_off);
    let minus_one = f.ins().iadd_imm(bits, -1);
    let next_bits = f.ins().band(bits, minus_one);
    f.def_var(bits_var, next_bits);
    f.ins().jump(chk_blk, &[]);

    f.switch_to_block(done_blk);
}

/* ================================ Tests =================================== */

#[cfg(test)]
mod tests {
    use super::*;
    use crate::evolve::{
        EvolutionConfig, EvolutionEngine, GeneSpace, Genome, SimdEvalScenario,
        SimdOutputExpectation, SimdTimedInput,
    };
    use mc_tick::{intern_companions, register_all, Bounds, Pos, Simulation};

    fn make_sim(max_x: i32, max_y: i32, max_z: i32) -> Simulation {
        Simulation::new(Bounds::new(Pos::new(0, 0, 0), Pos::new(max_x, max_y, max_z)))
    }

    fn finalize_sim(sim: &mut Simulation) {
        intern_companions(sim.registry_mut());
        let mut table = std::mem::take(sim.behaviours_mut());
        register_all(sim.registry_mut(), &mut table);
        *sim.behaviours_mut() = table;
        sim.discard_recording();
    }

    fn make_combinational_logic_rig() -> (Simulation, Vec<Pos>, Vec<Pos>) {
        let mut sim = make_sim(14, 3, 12);
        let stone = sim.registry_mut().intern("minecraft:stone").unwrap();
        let lever = sim
            .registry_mut()
            .intern("minecraft:lever[face=floor,facing=east,powered=false]")
            .unwrap();
        let rep = sim
            .registry_mut()
            .intern("minecraft:repeater[delay=1,facing=west,locked=false,powered=false]")
            .unwrap();
        let torch = sim
            .registry_mut()
            .intern("minecraft:redstone_wall_torch[facing=east,lit=true]")
            .unwrap();
        let wire = sim
            .registry_mut()
            .intern("minecraft:redstone_wire[east=none,north=none,power=0,south=none,west=none]")
            .unwrap();
        let lamp = sim
            .registry_mut()
            .intern("minecraft:redstone_lamp[lit=false]")
            .unwrap();
        finalize_sim(&mut sim);

        for x in 0..=13 {
            for z in 0..=11 {
                sim.world_mut().set(Pos::new(x, 0, z), stone);
            }
        }

        let inputs = vec![
            Pos::new(1, 1, 1),
            Pos::new(1, 1, 3),
            Pos::new(1, 1, 5),
            Pos::new(1, 1, 7),
            Pos::new(1, 1, 9),
            Pos::new(1, 1, 11),
        ];
        for &p in &inputs {
            sim.world_mut().set(p, lever);
        }

        // Output 0: AND(A, B) = NOR(NOT(A), NOT(B))
        sim.place_block(Pos::new(2, 1, 1), rep);
        sim.place_block(Pos::new(3, 1, 1), stone);
        sim.place_block(Pos::new(4, 1, 1), torch);
        sim.place_block(Pos::new(2, 1, 3), rep);
        sim.place_block(Pos::new(3, 1, 3), stone);
        sim.place_block(Pos::new(4, 1, 3), torch);
        for z in 1..=3 {
            sim.place_block(Pos::new(5, 1, z), wire);
        }
        sim.place_block(Pos::new(6, 1, 2), rep);
        sim.place_block(Pos::new(7, 1, 2), stone);
        sim.place_block(Pos::new(8, 1, 2), torch);
        sim.place_block(Pos::new(9, 1, 2), lamp);

        // Output 1: OR(C, D)
        sim.place_block(Pos::new(2, 1, 5), rep);
        sim.place_block(Pos::new(2, 1, 7), rep);
        for z in 5..=7 {
            sim.place_block(Pos::new(3, 1, z), wire);
        }
        sim.place_block(Pos::new(4, 1, 6), rep);
        sim.place_block(Pos::new(5, 1, 6), lamp);

        // Output 2: NOT(E) OR F
        sim.place_block(Pos::new(2, 1, 9), rep);
        sim.place_block(Pos::new(3, 1, 9), stone);
        sim.place_block(Pos::new(4, 1, 9), torch);
        sim.place_block(Pos::new(2, 1, 11), rep);
        sim.place_block(Pos::new(3, 1, 11), rep);
        sim.place_block(Pos::new(4, 1, 11), rep);
        for z in 9..=11 {
            sim.place_block(Pos::new(5, 1, z), wire);
        }
        sim.place_block(Pos::new(6, 1, 10), rep);
        sim.place_block(Pos::new(7, 1, 10), lamp);

        sim.run_until_quiescent(40);
        let outputs = vec![Pos::new(9, 1, 2), Pos::new(5, 1, 6), Pos::new(7, 1, 10)];
        (sim, inputs, outputs)
    }

    #[test]
    fn jit_combinational_256_matches_interpreter_and_mc_tick_bit_exact() {
        let (base_sim, inputs, outputs) = make_combinational_logic_rig();
        let circuit = SimdCircuit::compile(&base_sim, &inputs, &outputs).unwrap();
        let jit = circuit.compile_jit().unwrap();
        assert!(jit.is_combinational());
        assert!(jit.is_pure_digital());
        assert!(jit.code_bytes() > 0);

        // Test 4 blocks = 1,024 input vectors (first 64 are exhaustive truth table).
        let mut in64 = [0u64; 6];
        for vec_idx in 0..64usize {
            for (bit, slot) in in64.iter_mut().enumerate() {
                if ((vec_idx >> bit) & 1) != 0 {
                    *slot |= 1u64 << vec_idx;
                }
            }
        }
        let mut seed = 0x1234_5678_9ABC_DEF0u64;
        let mut next_u64 = || {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            seed
        };

        let mut flat_in = Vec::with_capacity(4 * 6);
        for &w in &in64 {
            flat_in.push([w, !w, w.rotate_left(13), w.reverse_bits()]);
        }
        for _ in 1..4 {
            for _ in 0..6 {
                flat_in.push([next_u64(), next_u64(), next_u64(), next_u64()]);
            }
        }

        let mut jit_out = vec![[0u64; 4]; 4 * 3];
        jit.eval_combinational_256_flat(&flat_in, &mut jit_out, 4)
            .unwrap();

        let mut jit_par_out = vec![[0u64; 4]; 4 * 3];
        jit.eval_combinational_256_flat_parallel(&flat_in, &mut jit_par_out, 4, 4)
            .unwrap();
        assert_eq!(jit_out, jit_par_out);

        // Compare all 1,024 vectors bit-for-bit against the Rust SIMD interpreter.
        let mut interp_out = vec![[0u64; 4]; 3];
        for blk in 0..4 {
            circuit
                .eval_combinational_256(&flat_in[blk * 6..(blk + 1) * 6], &mut interp_out)
                .unwrap();
            assert_eq!(
                &jit_out[blk * 3..(blk + 1) * 3],
                interp_out.as_slice(),
                "JIT vs interpreter mismatch on block {blk}"
            );
        }

        // Cross-check all 64 truth-table vectors against vanilla mc-tick!
        let cp = base_sim.checkpoint();
        let mut sim = base_sim;
        for vec_idx in 0..64usize {
            sim.restore(&cp);
            for (bit, &pos) in inputs.iter().enumerate() {
                if ((vec_idx >> bit) & 1) != 0 {
                    sim.use_block(pos);
                }
            }
            sim.run_until_quiescent(40);
            for (o, &pos) in outputs.iter().enumerate() {
                let mc_lit = sim
                    .registry()
                    .descriptor(sim.world().get(pos))
                    .unwrap()
                    .contains("lit=true");
                let jit_lit = ((jit_out[o][0] >> vec_idx) & 1) != 0;
                assert_eq!(
                    jit_lit, mc_lit,
                    "JIT vs mc-tick mismatch at vec={vec_idx:06b} out={o}"
                );
            }
        }
    }

    #[test]
    fn jit_analog_4bit_comparator_compare_and_subtract_match_interpreter_and_mc_tick() {
        let mut sim = make_sim(8, 2, 7);
        let stone = sim.registry_mut().intern("minecraft:stone").unwrap();
        let lever = sim
            .registry_mut()
            .intern("minecraft:lever[face=floor,facing=east,powered=false]")
            .unwrap();
        let wire = sim
            .registry_mut()
            .intern("minecraft:redstone_wire[east=none,north=none,power=0,south=none,west=none]")
            .unwrap();
        let cmp = sim
            .registry_mut()
            .intern("minecraft:comparator[facing=west,mode=compare,powered=false]")
            .unwrap();
        finalize_sim(&mut sim);
        for x in 0..=7 {
            for z in 0..=6 {
                sim.world_mut().set(Pos::new(x, 0, z), stone);
            }
        }
        let rear_lever = Pos::new(1, 1, 2);
        let side_hi = Pos::new(5, 1, 0);
        let side_lo = Pos::new(5, 1, 6);
        let cmp_pos = Pos::new(5, 1, 2);

        sim.world_mut().set(rear_lever, lever);
        for x in 2..=4 {
            sim.world_mut().set(Pos::new(x, 1, 2), wire);
        }
        sim.world_mut().set(cmp_pos, cmp);
        sim.world_mut().set(Pos::new(6, 1, 2), wire);
        sim.world_mut().set(side_hi, lever);
        sim.world_mut().set(Pos::new(5, 1, 1), wire);
        sim.world_mut().set(side_lo, lever);
        for z in 3..=5 {
            sim.world_mut().set(Pos::new(5, 1, z), wire);
        }
        sim.run_until_quiescent(10);

        let space = GeneSpace::discover(&sim, true);
        let resolved = space.prepare_simulation(&mut sim, [0, 0, 0]);
        let circuit =
            SimdCircuit::compile(&sim, &[rear_lever, side_hi, side_lo], &[cmp_pos]).unwrap();
        assert!(!circuit.is_pure_digital());
        let jit = circuit.compile_jit().unwrap();

        // 1. Combinational 4-bit analog kernel check (compare mode)
        let mut in64 = [0u64; 3];
        for lane in 0..8usize {
            for (bit, slot) in in64.iter_mut().enumerate() {
                if ((lane >> bit) & 1) != 0 {
                    *slot |= 1u64 << lane;
                }
            }
        }
        let mut interp_comb = [[0u64; 4]; 1];
        let mut jit_comb = [[0u64; 4]; 1];
        circuit
            .eval_combinational_analog_64(&in64, &mut interp_comb)
            .unwrap();
        jit.eval_combinational_analog_64(&in64, &mut jit_comb)
            .unwrap();
        assert_eq!(jit_comb, interp_comb, "analog combinational 64 mismatch");

        let in256 = [
            [in64[0], !in64[0], in64[0] << 8, in64[0] << 16],
            [in64[1], !in64[1], in64[1] << 8, in64[1] << 16],
            [in64[2], !in64[2], in64[2] << 8, in64[2] << 16],
        ];
        let mut interp_c256 = [[0u64; 4]; 1];
        let mut jit_c256 = [[0u64; 4]; 1];
        circuit
            .eval_combinational_256(&in256, &mut interp_c256)
            .unwrap();
        jit.eval_combinational_256(&in256, &mut jit_c256).unwrap();
        assert_eq!(jit_c256, interp_c256, "analog combinational 256 mismatch");

        // 2. Sequential 64-lane AND 256-lane compare + subtract check against mc-tick!
        let cmp_nid = circuit.node_at(cmp_pos).unwrap() as usize;
        let mut sub_mask = 0u64;
        let mut in_masks = [0u64; 3];
        for lane in 0..16usize {
            if ((lane >> 3) & 1) != 0 {
                sub_mask |= 1u64 << lane;
            }
            for (bit, slot) in in_masks.iter_mut().enumerate() {
                if ((lane >> bit) & 1) != 0 {
                    *slot |= 1u64 << lane;
                }
            }
        }

        let mut jit64 = jit.new_seq_state_64();
        jit64.set_comparator_subtract_mask(&jit, cmp_nid, sub_mask);
        for (i, &m) in in_masks.iter().enumerate() {
            jit64.set_input_mask(&jit, i, m);
        }
        let settle64 = jit64.run_until_quiescent(&jit, 20);

        let mut interp64 = circuit.new_seq_state();
        interp64.set_comparator_subtract_mask(cmp_nid, sub_mask);
        for (i, &m) in in_masks.iter().enumerate() {
            interp64.set_input_mask(&circuit, i, m);
        }
        let interp_settle64 = interp64.run_until_quiescent(&circuit, 20);
        assert_eq!(settle64, interp_settle64);

        let mut jit256 = jit.new_seq_state_256();
        jit256.set_comparator_subtract_mask(&jit, cmp_nid, [sub_mask; 4]);
        for (i, &m) in in_masks.iter().enumerate() {
            jit256.set_input_256(&jit, i, [m; 4]);
        }
        let settle256 = jit256.run_until_quiescent(&jit, 20);

        let base_cp = sim.checkpoint();
        for lane in 0..16usize {
            let mode_sub = ((lane >> 3) & 1) != 0;
            sim.restore(&base_cp);
            space.apply_resolved(
                &mut sim,
                &resolved,
                &Genome {
                    alleles: vec![u8::from(mode_sub)],
                },
            );
            for (bit, &lp) in [rear_lever, side_hi, side_lo].iter().enumerate() {
                if ((lane >> bit) & 1) != 0 {
                    sim.use_block(lp);
                }
            }
            sim.run_until_quiescent(20);
            let mc_out = sim.comparator_outputs().get(&cmp_pos).copied().unwrap_or(0);
            assert_eq!(jit64.output_analog(&jit, 0, lane), mc_out);
            for bank in 0..4 {
                assert_eq!(jit256.output_analog(&jit, 0, bank * 64 + lane), mc_out);
                assert_eq!(settle256[bank * 64 + lane], settle64[lane]);
            }
        }
    }

    #[test]
    fn jit_sequential_side_locked_repeater_latch_matches_mc_tick_every_tick() {
        let mut sim = make_sim(5, 2, 4);
        let stone = sim.registry_mut().intern("minecraft:stone").unwrap();
        let lever = sim
            .registry_mut()
            .intern("minecraft:lever[face=floor,facing=east,powered=false]")
            .unwrap();
        let data_rep = sim
            .registry_mut()
            .intern("minecraft:repeater[delay=1,facing=west,locked=false,powered=false]")
            .unwrap();
        let lock_rep = sim
            .registry_mut()
            .intern("minecraft:repeater[delay=1,facing=north,locked=false,powered=false]")
            .unwrap();
        let lamp = sim
            .registry_mut()
            .intern("minecraft:redstone_lamp[lit=false]")
            .unwrap();
        finalize_sim(&mut sim);
        for x in 0..=4 {
            for z in 0..=3 {
                sim.world_mut().set(Pos::new(x, 0, z), stone);
            }
        }
        let data_lever = Pos::new(1, 1, 2);
        let lock_lever = Pos::new(2, 1, 0);
        let lamp_pos = Pos::new(3, 1, 2);
        sim.world_mut().set(data_lever, lever);
        sim.world_mut().set(Pos::new(2, 1, 2), data_rep);
        sim.world_mut().set(lamp_pos, lamp);
        sim.world_mut().set(lock_lever, lever);
        sim.world_mut().set(Pos::new(2, 1, 1), lock_rep);
        sim.run_until_quiescent(10);

        let circuit = SimdCircuit::compile(&sim, &[data_lever, lock_lever], &[lamp_pos]).unwrap();
        let jit = circuit.compile_jit().unwrap();
        assert!(!jit.is_combinational());

        let mut jit64 = jit.new_seq_state_64();
        let mut jit256 = jit.new_seq_state_256();
        let mut interp = circuit.new_seq_state();

        for t in 0..24 {
            match t {
                0 => {
                    sim.use_block(data_lever);
                    jit64.set_input_mask(&jit, 0, !0u64);
                    jit256.set_input_256(&jit, 0, [!0u64; 4]);
                    interp.set_input_mask(&circuit, 0, !0u64);
                }
                4 => {
                    sim.use_block(lock_lever);
                    jit64.set_input_mask(&jit, 1, !0u64);
                    jit256.set_input_256(&jit, 1, [!0u64; 4]);
                    interp.set_input_mask(&circuit, 1, !0u64);
                }
                8 => {
                    sim.use_block(data_lever);
                    jit64.set_input_mask(&jit, 0, 0u64);
                    jit256.set_input_256(&jit, 0, [0u64; 4]);
                    interp.set_input_mask(&circuit, 0, 0u64);
                }
                14 => {
                    sim.use_block(lock_lever);
                    jit64.set_input_mask(&jit, 1, 0u64);
                    jit256.set_input_256(&jit, 1, [0u64; 4]);
                    interp.set_input_mask(&circuit, 1, 0u64);
                }
                _ => {}
            }
            sim.step();
            let act64 = jit64.step(&jit);
            let act256 = jit256.step(&jit);
            let act_interp = interp.step(&circuit);
            assert_eq!(act64, act_interp, "active mask 64 mismatch at tick {t}");
            assert_eq!(act256, [act_interp; 4], "active mask 256 mismatch at tick {t}");

            let mc_lit = sim
                .registry()
                .descriptor(sim.world().get(lamp_pos))
                .unwrap()
                .contains("lit=true");
            let out64 = jit64.output_mask(&jit, 0);
            let out256 = jit256.output_256(&jit, 0);
            assert_eq!((out64 & 1) != 0, mc_lit, "jit64 latch mismatch at tick {t}");
            assert_eq!(out256, [out64; 4], "jit256 latch mismatch at tick {t}");
        }
    }

    #[test]
    fn jit_sequential_mutated_4delay_64_and_256_match_mc_tick_every_tick() {
        let mut sim = make_sim(8, 2, 2);
        let stone = sim.registry_mut().intern("minecraft:stone").unwrap();
        let lever = sim
            .registry_mut()
            .intern("minecraft:lever[face=floor,facing=east,powered=false]")
            .unwrap();
        let rep = sim
            .registry_mut()
            .intern("minecraft:repeater[delay=1,facing=west,locked=false,powered=false]")
            .unwrap();
        let lamp = sim
            .registry_mut()
            .intern("minecraft:redstone_lamp[lit=false]")
            .unwrap();
        finalize_sim(&mut sim);
        for x in 1..=6 {
            sim.world_mut().set(Pos::new(x, 0, 1), stone);
        }
        sim.world_mut().set(Pos::new(1, 1, 1), lever);
        for x in 2..=5 {
            sim.world_mut().set(Pos::new(x, 1, 1), rep);
        }
        sim.world_mut().set(Pos::new(6, 1, 1), lamp);
        sim.run_until_quiescent(10);

        let space = GeneSpace::discover(&sim, false);
        assert_eq!(space.len(), 4);
        let resolved = space.prepare_simulation(&mut sim, [0, 0, 0]);
        let circuit =
            SimdCircuit::compile(&sim, &[Pos::new(1, 1, 1)], &[Pos::new(6, 1, 1)]).unwrap();
        let jit = circuit.compile_jit().unwrap();

        // Exhaustively test ALL 4^4 = 256 possible 4-repeater delay genomes in ONE 256-lane batch!
        let genomes: Vec<Genome> = (0..256usize)
            .map(|k| Genome {
                alleles: vec![
                    (k & 3) as u8,
                    ((k >> 2) & 3) as u8,
                    ((k >> 4) & 3) as u8,
                    ((k >> 6) & 3) as u8,
                ],
            })
            .collect();

        // Trace 256-lane JIT every tick (with lever ON at t=0, OFF at t=5).
        let mut jit256 = jit.new_seq_state_256();
        jit256.load_genomes(&jit, &space, &genomes);
        jit256.set_input_256(&jit, 0, [!0u64; 4]);
        let mut trace256 = vec![[0u64; 4]; 48];
        for (t, slot) in trace256.iter_mut().enumerate() {
            if t == 5 {
                jit256.set_input_256(&jit, 0, [0u64; 4]);
            }
            jit256.step(&jit);
            *slot = jit256.output_256(&jit, 0);
        }

        // Compare all 4 banks against 64-lane JIT AND 64-lane Rust interpreter!
        for bank in 0..4usize {
            let slice = &genomes[bank * 64..(bank + 1) * 64];
            let mut jit64 = jit.new_seq_state_64();
            jit64.load_genomes(&jit, &space, slice);
            jit64.set_input_mask(&jit, 0, !0u64);

            let mut interp64 = circuit.new_seq_state();
            interp64.load_genomes(&circuit, &space, slice);
            interp64.set_input_mask(&circuit, 0, !0u64);

            for (t, tr256) in trace256.iter().enumerate() {
                if t == 5 {
                    jit64.set_input_mask(&jit, 0, 0u64);
                    interp64.set_input_mask(&circuit, 0, 0u64);
                }
                let a_j = jit64.step(&jit);
                let a_i = interp64.step(&circuit);
                assert_eq!(a_j, a_i, "bank {bank} active mismatch at tick {t}");
                let o_j = jit64.output_mask(&jit, 0);
                let o_i = interp64.output_mask(&circuit, 0);
                assert_eq!(o_j, o_i, "bank {bank} jit64 vs interp64 mismatch at tick {t}");
                assert_eq!(
                    tr256[bank], o_i,
                    "bank {bank} jit256 vs interp64 mismatch at tick {t}"
                );
            }

            // Also verify `run_until_quiescent` fast-forward matches interpreter bit-for-bit!
            jit64.reset(&jit);
            jit64.load_genomes(&jit, &space, slice);
            jit64.set_input_mask(&jit, 0, !0u64);
            let s_jit = jit64.run_until_quiescent(&jit, 48);

            interp64.reset(&circuit);
            interp64.load_genomes(&circuit, &space, slice);
            interp64.set_input_mask(&circuit, 0, !0u64);
            let s_interp = interp64.run_until_quiescent(&circuit, 48);
            assert_eq!(s_jit, s_interp, "run_until_quiescent mismatch on bank {bank}");
            assert_eq!(
                jit64.output_mask(&jit, 0),
                interp64.output_mask(&circuit, 0)
            );
        }

        // Cross-check a 32-genome stratified sample against vanilla mc-tick every single tick!
        let base_cp = sim.checkpoint();
        for lane in (0..256usize).step_by(8) {
            sim.restore(&base_cp);
            space.apply_resolved(&mut sim, &resolved, &genomes[lane]);
            sim.use_block(Pos::new(1, 1, 1));
            for (t, tr) in trace256.iter().enumerate() {
                if t == 5 {
                    sim.use_block(Pos::new(1, 1, 1));
                }
                sim.step();
                let mc_lit = sim
                    .registry()
                    .descriptor(sim.world().get(Pos::new(6, 1, 1)))
                    .unwrap()
                    .contains("lit=true");
                let jit_lit = ((tr[lane >> 6] >> (lane & 63)) & 1) != 0;
                assert_eq!(
                    jit_lit, mc_lit,
                    "mc-tick mismatch at genome={lane} alleles={:?} tick={t}",
                    genomes[lane].alleles
                );
            }
        }
    }

    #[test]
    fn jit_evolve_simd_champion_passes_vanilla_mc_tick() {
        let mut sim = make_sim(7, 2, 2);
        let stone = sim.registry_mut().intern("minecraft:stone").unwrap();
        let lever = sim
            .registry_mut()
            .intern("minecraft:lever[face=floor,facing=east,powered=false]")
            .unwrap();
        let rep4 = sim
            .registry_mut()
            .intern("minecraft:repeater[delay=4,facing=west,locked=false,powered=false]")
            .unwrap();
        let lamp = sim
            .registry_mut()
            .intern("minecraft:redstone_lamp[lit=false]")
            .unwrap();
        finalize_sim(&mut sim);
        for x in 1..=6 {
            sim.world_mut().set(Pos::new(x, 0, 1), stone);
        }
        sim.world_mut().set(Pos::new(1, 1, 1), lever);
        for x in 2..=5 {
            sim.world_mut().set(Pos::new(x, 1, 1), rep4);
        }
        sim.world_mut().set(Pos::new(6, 1, 1), lamp);

        let space = GeneSpace::discover(&sim, false);
        let circuit =
            SimdCircuit::compile(&sim, &[Pos::new(1, 1, 1)], &[Pos::new(6, 1, 1)]).unwrap();
        let scenario = SimdEvalScenario {
            inputs: vec![SimdTimedInput {
                tick: 0,
                input_index: 0,
                powered: true,
            }],
            settle_ticks: 14,
            require_settle: true,
            expected_outputs: vec![SimdOutputExpectation {
                output_index: 0,
                expected_on: true,
            }],
        };
        let engine = EvolutionEngine::new(EvolutionConfig {
            population: 64,
            generations: 8,
            threads: 4,
            ..EvolutionConfig::default()
        });
        let report = engine.evolve_simd(&circuit, &space, std::slice::from_ref(&scenario));
        let interp_report =
            engine.evolve_simd_interpreter(&circuit, &space, std::slice::from_ref(&scenario));
        assert!(!report.baseline.all_passed());
        assert!(report.best.all_passed());
        assert_eq!(report.best.delay_sum, 4);
        assert_eq!(report.best_genome, interp_report.best_genome);
        assert_eq!(
            report.best.total_settle_ticks,
            interp_report.best.total_settle_ticks
        );
        assert_eq!(report.total_evaluations, interp_report.total_evaluations);

        let resolved = space.prepare_simulation(&mut sim, [0, 0, 0]);
        space.apply_resolved(&mut sim, &resolved, &report.best_genome);
        sim.use_block(Pos::new(1, 1, 1));
        assert_eq!(sim.run_until_quiescent(14), mc_tick::StopReason::Quiescent);
        assert!(sim
            .registry()
            .descriptor(sim.world().get(Pos::new(6, 1, 1)))
            .unwrap()
            .contains("lit=true"));
    }
}
