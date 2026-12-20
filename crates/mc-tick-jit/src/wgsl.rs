//! Portable WGSL compute shader code generation for [`Circuit`].
//!
//! Lowers the 5-op branchless signal IR into one or more straight-line WGSL
//! `@compute` shaders using Structure-of-Arrays (SoA) coalesced memory access:
//!
//! - **Pure-digital circuits (`WgslMode::DigitalBitSliced32`):** Each `u32`
//!   lane packs **32 independent circuit evaluations** (`Max -> |`, `Not -> ~`,
//!   `Sub -> a & ~b`, `Bool/Compare -> identity`). Every GPU thread evaluates
//!   32 redstone circuits simultaneously with 1-cycle bitwise ALU ops.
//! - **Analog circuits (`WgslMode::AnalogScalar32`):** Each `u32` lane carries
//!   a vanilla signal strength `0..=15` (`max`, saturating sub, compare, bool,
//!   not) with zero control-flow divergence.
//!
//! Large circuits (e.g. 32k-op neural networks) are partitioned into bounded
//! straight-line chunks with linear-scan slot compaction across chunk
//! boundaries, matching [`crate::Native`]'s chunking strategy so shader
//! compilation stays fast and GPU registers never spill.

use std::fmt::Write as _;

use crate::{Circuit, IrOp, SlotId};

/// Execution encoding selected for a compiled [`WgslProgram`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WgslMode {
    /// Pure `{0, 15}` Boolean circuit bit-sliced across 32 evaluations per `u32` thread.
    DigitalBitSliced32,
    /// Full `0..=15` analog redstone signal strengths, 1 evaluation per `u32` thread.
    AnalogScalar32,
}

/// One bounded WGSL compute shader stage in a [`WgslProgram`].
#[derive(Debug, Clone)]
pub struct WgslKernel {
    /// Entry-point function name (always `"main"`).
    pub entry_point: &'static str,
    /// Complete, valid WGSL source module.
    pub source: String,
    /// Number of IR operations lowered into this stage.
    pub op_count: usize,
}

/// Complete portable WGSL compute program lowered from a [`Circuit`].
#[derive(Debug, Clone)]
pub struct WgslProgram {
    pub mode: WgslMode,
    pub workgroup_size: u32,
    pub inputs: usize,
    pub outputs: usize,
    pub ops: usize,
    /// Number of compacted intermediate `u32` slots per thread in the shared
    /// scratch storage buffer (`>= 1` so bind groups always have a non-zero buffer).
    pub scratch_slots: usize,
    /// Ordered compute shader stages (1 stage for circuits up to 1,024 ops).
    pub kernels: Vec<WgslKernel>,
}

/// Constant outputs or direct input pass-throughs for a zero-op circuit.
pub(crate) const WORKGROUP_SIZE: u32 = 64;
const CHUNK_OPS: usize = 1024;

impl WgslProgram {
    /// Lower `circuit` into a coalesced SoA WGSL compute program, automatically
    /// selecting 32-wide bit-slicing for pure-digital circuits.
    pub fn lower(circuit: &Circuit) -> Self {
        let mode = if circuit.is_pure_digital() {
            WgslMode::DigitalBitSliced32
        } else {
            WgslMode::AnalogScalar32
        };
        Self::lower_with_mode(circuit, mode)
    }

    /// Lower `circuit` using an explicit [`WgslMode`] (note: `DigitalBitSliced32`
    /// is only valid when `circuit.is_pure_digital()` is true; passing an analog
    /// circuit falls back to `AnalogScalar32`).
    pub fn lower_with_mode(circuit: &Circuit, requested: WgslMode) -> Self {
        let mode = if requested == WgslMode::DigitalBitSliced32 && circuit.is_pure_digital() {
            WgslMode::DigitalBitSliced32
        } else {
            WgslMode::AnalogScalar32
        };

        let inputs = circuit.inputs();
        let ops = circuit.ops();
        let outputs = circuit.outputs();
        let start = 16 + inputs;
        let total_logical = start + ops.len();
        let num_chunks = ops.len().div_ceil(CHUNK_OPS).max(1);

        // Liveness analysis across chunks for cross-chunk scratch slot compaction.
        let mut last_use_chunk = vec![0usize; total_logical];
        let mut read_cross_chunk = vec![false; total_logical];
        for (i, &op) in ops.iter().enumerate() {
            let ci = i / CHUNK_OPS;
            let mut touch = |k: SlotId| {
                if k >= start {
                    if ci > last_use_chunk[k] {
                        last_use_chunk[k] = ci;
                    }
                    if k < start + ci * CHUNK_OPS {
                        read_cross_chunk[k] = true;
                    }
                }
            };
            match op {
                IrOp::Bool(a) | IrOp::Not(a) => touch(a),
                IrOp::Max(a, b) | IrOp::Sub(a, b) | IrOp::Compare(a, b) => {
                    touch(a);
                    touch(b);
                }
            }
        }
        // Any op output needed by the final output gather stage must survive to the last chunk.
        let last_chunk = num_chunks - 1;
        for &o in outputs {
            if o >= start {
                last_use_chunk[o] = usize::MAX;
                if o < start + last_chunk * CHUNK_OPS {
                    read_cross_chunk[o] = true;
                }
            }
        }

        // Linear-scan scratch slot allocation for op results that cross chunk boundaries.
        const NO_SLOT: usize = usize::MAX;
        let mut scratch_slot = vec![NO_SLOT; total_logical];
        let mut next_slot = 0usize;
        let mut free_slots: Vec<usize> = Vec::new();
        let mut expires_at: Vec<Vec<usize>> = vec![Vec::new(); num_chunks];

        for ci in 0..num_chunks {
            let lo = ci * CHUNK_OPS;
            let hi = (lo + CHUNK_OPS).min(ops.len());
            for i in lo..hi {
                let logical = start + i;
                if read_cross_chunk[logical] {
                    let s = free_slots.pop().unwrap_or_else(|| {
                        let id = next_slot;
                        next_slot += 1;
                        id
                    });
                    scratch_slot[logical] = s;
                    let last = last_use_chunk[logical];
                    if last < num_chunks {
                        expires_at[last].push(s);
                    }
                }
            }
            for s in std::mem::take(&mut expires_at[ci]) {
                free_slots.push(s);
            }
        }

        let mut kernels = Vec::with_capacity(num_chunks);
        for ci in 0..num_chunks {
            let lo = ci * CHUNK_OPS;
            let hi = (lo + CHUNK_OPS).min(ops.len());
            let is_last = ci == last_chunk;
            let source = emit_chunk_wgsl(
                mode,
                inputs,
                ops,
                outputs,
                lo,
                hi,
                is_last,
                &scratch_slot,
            );
            kernels.push(WgslKernel {
                entry_point: "main",
                source,
                op_count: hi - lo,
            });
        }

        Self {
            mode,
            workgroup_size: WORKGROUP_SIZE,
            inputs,
            outputs: outputs.len(),
            ops: ops.len(),
            scratch_slots: next_slot.max(1),
            kernels,
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn emit_chunk_wgsl(
    mode: WgslMode,
    inputs: usize,
    ops: &[IrOp],
    outputs: &[SlotId],
    lo: usize,
    hi: usize,
    is_last: bool,
    scratch_slot: &[usize],
) -> String {
    const NO_SLOT: usize = usize::MAX;
    let start = 16 + inputs;
    let digital = mode == WgslMode::DigitalBitSliced32;

    let mut s = String::with_capacity((hi - lo) * 48 + 512);
    let _ = writeln!(
        s,
        "struct Params {{\n  count: u32,\n  stride: u32,\n  _pad0: u32,\n  _pad1: u32,\n}}\n"
    );
    let _ = writeln!(s, "@group(0) @binding(0) var<uniform> params: Params;");
    let _ = writeln!(
        s,
        "@group(0) @binding(1) var<storage, read> inputs_buf: array<u32>;"
    );
    let _ = writeln!(
        s,
        "@group(0) @binding(2) var<storage, read_write> scratch_buf: array<u32>;"
    );
    let _ = writeln!(
        s,
        "@group(0) @binding(3) var<storage, read_write> outputs_buf: array<u32>;\n"
    );
    let _ = writeln!(
        s,
        "@compute @workgroup_size({WORKGROUP_SIZE}, 1, 1)\nfn main(@builtin(global_invocation_id) gid: vec3<u32>) {{"
    );
    let _ = writeln!(s, "  let tid: u32 = gid.x;");
    let _ = writeln!(s, "  if (tid >= params.count) {{ return; }}");
    let _ = writeln!(s, "  let stride: u32 = params.stride;");

    // Cache loaded inputs and cross-chunk scratch values into local SSA `let`s
    // so each external slot is read at most once per chunk!
    let mut loaded_inputs = vec![false; inputs];
    let mut loaded_scratch = std::collections::HashSet::new();

    let mut ensure_loaded = |k: SlotId, out: &mut String| {
        if k < 16 {
            return;
        }
        if k < start {
            let inp = k - 16;
            if !loaded_inputs[inp] {
                loaded_inputs[inp] = true;
                let _ = writeln!(out, "  let i{inp}: u32 = inputs_buf[{inp}u * stride + tid];");
            }
        } else if k < start + lo {
            let slot = scratch_slot[k];
            debug_assert_ne!(slot, NO_SLOT, "cross-chunk read of unallocated slot {k}");
            if loaded_scratch.insert(slot) {
                let _ = writeln!(
                    out,
                    "  let s{slot}: u32 = scratch_buf[{slot}u * stride + tid];"
                );
            }
        }
    };

    let operand = |k: SlotId| -> String {
        if k < 16 {
            if digital {
                if k == 0 {
                    "0u".to_string()
                } else {
                    "0xffffffffu".to_string()
                }
            } else {
                format!("{k}u")
            }
        } else if k < start {
            format!("i{}", k - 16)
        } else if k < start + lo {
            format!("s{}", scratch_slot[k])
        } else {
            format!("v{}", k - start - lo)
        }
    };

    for i in lo..hi {
        let op = ops[i];
        match op {
            IrOp::Bool(a) | IrOp::Not(a) => ensure_loaded(a, &mut s),
            IrOp::Max(a, b) | IrOp::Sub(a, b) | IrOp::Compare(a, b) => {
                ensure_loaded(a, &mut s);
                ensure_loaded(b, &mut s);
            }
        }
        let local = i - lo;
        let expr = if digital {
            match op {
                IrOp::Max(a, b) => format!("({} | {})", operand(a), operand(b)),
                IrOp::Sub(a, b) => format!("({} & (~{}))", operand(a), operand(b)),
                IrOp::Compare(a, _) | IrOp::Bool(a) => operand(a),
                IrOp::Not(a) => format!("(~{})", operand(a)),
            }
        } else {
            match op {
                IrOp::Max(a, b) => format!("max({}, {})", operand(a), operand(b)),
                IrOp::Sub(a, b) => {
                    let oa = operand(a);
                    let ob = operand(b);
                    format!("select(0u, {oa} - {ob}, {oa} > {ob})")
                }
                IrOp::Compare(a, b) => {
                    let oa = operand(a);
                    let ob = operand(b);
                    format!("select(0u, {oa}, {oa} >= {ob})")
                }
                IrOp::Bool(a) => format!("select(0u, 15u, {} != 0u)", operand(a)),
                IrOp::Not(a) => format!("select(0u, 15u, {} == 0u)", operand(a)),
            }
        };
        let _ = writeln!(s, "  let v{local}: u32 = {expr};");
        let slot = scratch_slot[start + i];
        if slot != NO_SLOT {
            let _ = writeln!(s, "  scratch_buf[{slot}u * stride + tid] = v{local};");
        }
    }

    if is_last {
        for (out_idx, &k) in outputs.iter().enumerate() {
            ensure_loaded(k, &mut s);
            let _ = writeln!(
                s,
                "  outputs_buf[{out_idx}u * stride + tid] = {};",
                operand(k)
            );
        }
    }

    s.push_str("}\n");
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Builder;

    #[test]
    fn wgsl_lowers_digital_and_analog_and_chunks_cleanly() {
        // Pure digital circuit: y = !(a | b)
        let mut b = Builder::new_for_test(2);
        let or_ab = b.emit(IrOp::Max(16, 17));
        let nor_ab = b.emit(IrOp::Not(or_ab));
        let dig_circuit = b.finish_for_test(vec![nor_ab]);
        let prog = dig_circuit.to_wgsl();
        assert_eq!(prog.mode, WgslMode::DigitalBitSliced32);
        assert_eq!(prog.kernels.len(), 1);
        assert!(prog.kernels[0].source.contains("|"), "{}", prog.kernels[0].source);
        assert!(prog.kernels[0].source.contains("~"), "{}", prog.kernels[0].source);

        // Analog circuit: y = max(0, a - 3)
        let mut b2 = Builder::new_for_test(1);
        let sub = b2.emit(IrOp::Sub(16, 3));
        let ana_circuit = b2.finish_for_test(vec![sub]);
        let prog2 = ana_circuit.to_wgsl();
        assert_eq!(prog2.mode, WgslMode::AnalogScalar32);
        assert_eq!(prog2.kernels.len(), 1);
        assert!(
            prog2.kernels[0].source.contains("select(0u,"),
            "{}",
            prog2.kernels[0].source
        );

        // Multi-chunk circuit (> 1024 ops) compacts scratch slots and spans multiple stages
        let mut b3 = Builder::new_for_test(2);
        let mut cur = 16usize;
        for step in 0..1500 {
            let rhs = if step % 2 == 0 { 17 } else { 16 };
            cur = b3.emit(IrOp::Sub(cur, rhs));
            cur = b3.emit(IrOp::Not(cur));
        }
        let big = b3.finish_for_test(vec![cur]);
        let prog3 = big.to_wgsl();
        assert!(prog3.kernels.len() >= 2, "expected chunked shaders");
        assert!(prog3.scratch_slots <= 8, "compacted scratch_slots={}", prog3.scratch_slots);
    }
}
