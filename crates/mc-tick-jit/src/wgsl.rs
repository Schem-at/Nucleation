//! Portable WGSL compute shader code generation for [`Circuit`].
//!
//! Lowers the 5-op branchless signal IR into one or more straight-line WGSL
//! `@compute` shaders using 128-bit `vec4<u32>` Structure-of-Arrays (SoA)
//! coalesced memory access:
//!
//! - **Pure-digital circuits (`WgslMode::DigitalBitSliced128`):** Each
//!   `vec4<u32>` lane packs **128 independent circuit evaluations** (`Max -> |`,
//!   `Not -> ~`, `Sub -> a & ~b`, `Bool/Compare -> identity`). Every GPU thread
//!   evaluates **128 redstone circuits simultaneously** in 1-cycle bitwise vector ALU ops.
//! - **Analog circuits (`WgslMode::AnalogSwar16x8`):** Each `vec4<u32>` packs
//!   **16 independent `0..=15` analog evaluations** (4 packed `u8` lanes per
//!   `u32`, zero cross-lane carry/borrow SWAR arithmetic). Every GPU thread
//!   evaluates **16 analog redstone circuits simultaneously** at 4× lower VRAM
//!   bandwidth than scalar `u32`.
//!
//! Large circuits (e.g. 32,926-op MNIST-NN) are partitioned into bounded
//! straight-line chunks with linear-scan slot compaction across chunk
//! boundaries, keeping shader compile times fast and GPU registers hot.

use std::fmt::Write as _;

use crate::{Circuit, IrOp, SlotId};

/// Execution encoding selected for a compiled [`WgslProgram`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WgslMode {
    /// Pure `{0, 15}` Boolean circuit bit-sliced across **128 evaluations per `vec4<u32>` thread**.
    DigitalBitSliced128,
    /// Full `0..=15` analog signal strengths SWAR-packed across **16 evaluations per `vec4<u32>` thread**.
    AnalogSwar16x8,
}

impl WgslMode {
    /// How many independent circuit evaluations each `vec4<u32>` GPU thread lane computes.
    pub const fn evals_per_lane(self) -> usize {
        match self {
            Self::DigitalBitSliced128 => 128,
            Self::AnalogSwar16x8 => 16,
        }
    }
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
    /// Number of compacted intermediate `vec4<u32>` slots per thread in the
    /// shared scratch storage buffer (`>= 1` so bind groups always have a non-zero buffer).
    pub scratch_slots: usize,
    /// Ordered compute shader stages (1 stage for circuits up to 1,024 ops).
    pub kernels: Vec<WgslKernel>,
}

pub(crate) const WORKGROUP_SIZE: u32 = 64;
const CHUNK_OPS: usize = 512;

impl WgslProgram {
    /// Lower `circuit` into a 128-bit coalesced SoA WGSL compute program,
    /// automatically selecting 128-wide bit-slicing for pure-digital circuits
    /// and 16-wide SWAR for analog circuits.
    pub fn lower(circuit: &Circuit) -> Self {
        let mode = if circuit.is_pure_digital() {
            WgslMode::DigitalBitSliced128
        } else {
            WgslMode::AnalogSwar16x8
        };
        Self::lower_with_mode(circuit, mode)
    }

    /// Lower `circuit` using an explicit [`WgslMode`] (passing `DigitalBitSliced128`
    /// on an analog circuit safely falls back to `AnalogSwar16x8`).
    pub fn lower_with_mode(circuit: &Circuit, requested: WgslMode) -> Self {
        let mode = if requested == WgslMode::DigitalBitSliced128 && circuit.is_pure_digital() {
            WgslMode::DigitalBitSliced128
        } else {
            WgslMode::AnalogSwar16x8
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

const SWAR_HELPERS: &str = r#"
const SWAR_HI: vec4<u32> = vec4<u32>(0x10101010u);
const SWAR_LO: vec4<u32> = vec4<u32>(0x0f0f0f0fu);
const SWAR_SH: vec4<u32> = vec4<u32>(4u);

fn swar_sub(a: vec4<u32>, b: vec4<u32>) -> vec4<u32> {
  let d = (a | SWAR_HI) - b;
  let m = ((d & SWAR_HI) >> SWAR_SH) * 15u;
  return d & m;
}

fn swar_cmp(a: vec4<u32>, b: vec4<u32>) -> vec4<u32> {
  let d = (a | SWAR_HI) - b;
  let m = ((d & SWAR_HI) >> SWAR_SH) * 15u;
  return a & m;
}

fn swar_max(a: vec4<u32>, b: vec4<u32>) -> vec4<u32> {
  let d = (a | SWAR_HI) - b;
  let m = ((d & SWAR_HI) >> SWAR_SH) * 15u;
  return b ^ ((a ^ b) & m);
}

fn swar_bool(a: vec4<u32>) -> vec4<u32> {
  return (((a + SWAR_LO) & SWAR_HI) >> SWAR_SH) * 15u;
}

fn swar_not(a: vec4<u32>) -> vec4<u32> {
  return (((SWAR_HI - a) & SWAR_HI) >> SWAR_SH) * 15u;
}
"#;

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
    let digital = mode == WgslMode::DigitalBitSliced128;

    let mut s = String::with_capacity((hi - lo) * 48 + 1024);
    let _ = writeln!(
        s,
        "struct Params {{\n  count: u32,\n  stride: u32,\n  _pad0: u32,\n  _pad1: u32,\n}}\n"
    );
    let _ = writeln!(s, "@group(0) @binding(0) var<uniform> params: Params;");
    let _ = writeln!(
        s,
        "@group(0) @binding(1) var<storage, read> inputs_buf: array<vec4<u32>>;"
    );
    let _ = writeln!(
        s,
        "@group(0) @binding(2) var<storage, read_write> scratch_buf: array<vec4<u32>>;"
    );
    let _ = writeln!(
        s,
        "@group(0) @binding(3) var<storage, read_write> outputs_buf: array<vec4<u32>>;"
    );
    if !digital {
        s.push_str(SWAR_HELPERS);
    }
    let _ = writeln!(
        s,
        "\n@compute @workgroup_size({WORKGROUP_SIZE}, 1, 1)\nfn main(@builtin(global_invocation_id) gid: vec3<u32>) {{"
    );
    let _ = writeln!(s, "  let tid: u32 = gid.x;");
    let _ = writeln!(s, "  if (tid >= params.count) {{ return; }}");
    let _ = writeln!(s, "  let stride: u32 = params.stride;");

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
                let _ = writeln!(
                    out,
                    "  let i{inp}: vec4<u32> = inputs_buf[{inp}u * stride + tid];"
                );
            }
        } else if k < start + lo {
            let slot = scratch_slot[k];
            debug_assert_ne!(slot, NO_SLOT, "cross-chunk read of unallocated slot {k}");
            if loaded_scratch.insert(slot) {
                let _ = writeln!(
                    out,
                    "  let s{slot}: vec4<u32> = scratch_buf[{slot}u * stride + tid];"
                );
            }
        }
    };

    let operand = |k: SlotId| -> String {
        if k < 16 {
            if digital {
                if k == 0 {
                    "vec4<u32>(0u)".to_string()
                } else {
                    "vec4<u32>(0xffffffffu)".to_string()
                }
            } else {
                let packed = 0x0101_0101u32 * (k as u32);
                format!("vec4<u32>({packed:#010x}u)")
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
                IrOp::Max(a, b) => format!("swar_max({}, {})", operand(a), operand(b)),
                IrOp::Sub(a, b) => format!("swar_sub({}, {})", operand(a), operand(b)),
                IrOp::Compare(a, b) => format!("swar_cmp({}, {})", operand(a), operand(b)),
                IrOp::Bool(a) => format!("swar_bool({})", operand(a)),
                IrOp::Not(a) => format!("swar_not({})", operand(a)),
            }
        };
        let _ = writeln!(s, "  let v{local}: vec4<u32> = {expr};");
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
    fn swar_4x8_ops_are_exact_across_all_256_pairs_and_all_4_byte_lanes() {
        const HI: u32 = 0x1010_1010;
        const LO: u32 = 0x0f0f_0f0f;
        let swar_sub = |a: u32, b: u32| -> u32 {
            let d = (a | HI).wrapping_sub(b);
            let m = ((d & HI) >> 4).wrapping_mul(15);
            d & m
        };
        let swar_cmp = |a: u32, b: u32| -> u32 {
            let d = (a | HI).wrapping_sub(b);
            let m = ((d & HI) >> 4).wrapping_mul(15);
            a & m
        };
        let swar_max = |a: u32, b: u32| -> u32 {
            let d = (a | HI).wrapping_sub(b);
            let m = ((d & HI) >> 4).wrapping_mul(15);
            b ^ ((a ^ b) & m)
        };
        let swar_bool = |a: u32| -> u32 { (((a.wrapping_add(LO)) & HI) >> 4).wrapping_mul(15) };
        let swar_not = |a: u32| -> u32 { ((HI.wrapping_sub(a) & HI) >> 4).wrapping_mul(15) };

        for a0 in 0u8..=15 {
            for b0 in 0u8..=15 {
                let a_bytes = [a0, 15 - a0, (a0 + 5) & 15, (a0 * 3) & 15];
                let b_bytes = [b0, (b0 + 7) & 15, 15 - b0, (b0 * 5) & 15];
                let a = u32::from_le_bytes(a_bytes);
                let b = u32::from_le_bytes(b_bytes);

                let got_sub = swar_sub(a, b).to_le_bytes();
                let got_cmp = swar_cmp(a, b).to_le_bytes();
                let got_max = swar_max(a, b).to_le_bytes();
                let got_bool = swar_bool(a).to_le_bytes();
                let got_not = swar_not(a).to_le_bytes();

                for lane in 0..4 {
                    let x = a_bytes[lane];
                    let y = b_bytes[lane];
                    assert_eq!(got_sub[lane], x.saturating_sub(y));
                    assert_eq!(got_cmp[lane], if x >= y { x } else { 0 });
                    assert_eq!(got_max[lane], x.max(y));
                    assert_eq!(got_bool[lane], if x != 0 { 15 } else { 0 });
                    assert_eq!(got_not[lane], if x == 0 { 15 } else { 0 });
                }
            }
        }
    }

    #[test]
    fn wgsl_lowers_digital_128_and_analog_swar16_and_chunks_cleanly() {
        let mut b = Builder::new_for_test(2);
        let or_ab = b.emit(IrOp::Max(16, 17));
        let nor_ab = b.emit(IrOp::Not(or_ab));
        let dig_circuit = b.finish_for_test(vec![nor_ab]);
        let prog = dig_circuit.to_wgsl();
        assert_eq!(prog.mode, WgslMode::DigitalBitSliced128);
        assert_eq!(prog.kernels.len(), 1);
        assert!(prog.kernels[0].source.contains("vec4<u32>"));

        let mut b2 = Builder::new_for_test(1);
        let sub = b2.emit(IrOp::Sub(16, 3));
        let ana_circuit = b2.finish_for_test(vec![sub]);
        let prog2 = ana_circuit.to_wgsl();
        assert_eq!(prog2.mode, WgslMode::AnalogSwar16x8);
        assert_eq!(prog2.kernels.len(), 1);
        assert!(prog2.kernels[0].source.contains("swar_sub("));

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
