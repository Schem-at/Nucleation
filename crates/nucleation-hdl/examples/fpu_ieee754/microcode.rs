//! Complete microcode and Constant ROM generator for all 8 IEEE-754 `binary32` FPU operations:
//! `FADD`, `FSUB`, `FMUL`, `FDIV`, `FEXP`, `FLOG`, `FSIN`, `FCOS`.
//!
//! # Key Algorithms
//! - `FADD`/`FSUB`: Exact 64-bit aligned significand add/sub + shared `pack_rne` (0 ULP).
//! - `FMUL`: Shared `unpack_norm` + 32x32->64 `mul64` + `pack_rne` (0 ULP).
//! - `FDIV`: Shared `unpack_norm` + 4x-unrolled 25-bit restoring `div_bits` + exact sticky + `pack_rne` (0 ULP).
//! - `FEXP`: Exact Q25 Cody-Waite mod-2^32 `ln(2)/2` reduction + degree-5 Q30 minimax Horner + `pack_rne` (<= 1 ULP).
//! - `FLOG`: Tang's 23-entry reciprocal/log table + degree-3 Q30 minimax Horner + 64-bit Q32 `k*ln(2)` + `pack_rne` (<= 1 ULP).
//! - `FSIN`/`FCOS`: Universal 192-bit Payne-Hanek `2/pi` reduction (exact to 62 fractional bits up to `f32::MAX`)
//!   + degree-4 Q30 minimax Horner for `sin(pi/2*t)/t` and `cos(pi/2*t)` + `pack_rne` (<= 1 ULP).

use crate::isa::{reg::*, Asm, MAX_CROM_WORDS, MAX_UROM_WORDS};

/// Assembled microcode ROM (`urom`) and Constant ROM (`crom`).
#[derive(Debug, Clone)]
pub struct FpuRom {
    /// 32-bit micro-instruction words (length <= 1024).
    pub urom: Vec<u32>,
    /// 32-bit constant ROM words (length <= 256).
    pub crom: Vec<u32>,
}

/// Canonical IEEE-754 quiet NaN (`binary32`).
pub const QNAN_F32: u32 = 0x7FC0_0000;

/// Build the complete microcode ROM and Constant ROM for all 8 FPU operations.
pub fn build_fpu_rom() -> FpuRom {
    let mut a = Asm::new();

    // ---- Constant ROM Tables ----
    // Minimax Q30 coefficients stored from highest degree down to degree 0 for Horner evaluation.

    // exp(r) on [-ln(2)/4, +ln(2)/4], degree 5 (6 words, max error 2.46 LSBs Q30 = 0.04 ULP)
    let exp_poly_base = a.const_table(&[
        0x0088_AE09, // c5
        0x02AB_B137, // c4
        0x0AAA_AA3F, // c3
        0x1FFF_FD0B, // c2
        0x4000_0000, // c1
        0x4000_0001, // c0
    ]);

    // (ln(1+r)/r - 1) / r on [-0.023, +0.023], degree 3 (4 words, max error 0.01 LSBs Q32)
    let log_poly_base = a.const_table(&[
        0x0CCE_09E0, // c3 (~+1/5)
        0xEFFE_8E13, // c2 (~-1/4)
        0x1555_5550, // c1 (~+1/3)
        0xE000_0006, // c0 (~-1/2)
    ]);

    // sin(pi/2 * t) / t as polynomial in u = t^2 on [0, 0.25], degree 4 (5 words, max error 0.94 LSB Q30)
    let sin_poly_base = a.const_table(&[
        0x0002_9791, // s4
        0xFFB3_4D59, // s3
        0x0519_AEEB, // s2
        0xD6A8_8635, // s1
        0x6487_ED51, // s0 = (pi/2) * 2^30
    ]);

    // cos(pi/2 * t) as polynomial in u = t^2 on [0, 0.25], degree 4 (5 words, max error 1.19 LSB Q30)
    let cos_poly_base = a.const_table(&[
        0x000E_CE17, // c4
        0xFEAA_3A87, // c3
        0x103C_1DC1, // c2
        0xB10B_0CE3, // c1
        0x4000_0000, // c0 = 1.0 * 2^30
    ]);

    // Payne-Hanek 2/pi table: 2 leading zero words (bits +63..0) + 224 bits of 2/pi (bits -1..-224)
    let inv_pi2_base = a.const_table(&[
        0x0000_0000, // bits +63 .. +32
        0x0000_0000, // bits +31 ..   0
        0xA2F9_836E, // bits  -1 .. -32
        0x4E44_1529, // bits -33 .. -64
        0xFC27_57D1, // bits -65 .. -96
        0xF534_DDC0, // bits -97 .. -128
        0xDB62_9599, // bits -129 .. -160
        0x3C43_9041, // bits -161 .. -192
        0xFE51_63AB, // bits -193 .. -224
    ]);

    // Tang FLOG tables for slots 23..=45 (c = slot / 32 covering [sqrt(2)/2, sqrt(2)])
    // inv_c[i] = round(2^31 / c_i) in Q31
    let log_inv_c_base = a.const_table(&[
        0xB216_42C8, // slot 23
        0xAAAA_AAAB, // slot 24
        0xA3D7_0A3D, // slot 25
        0x9D89_D89E, // slot 26
        0x97B4_25ED, // slot 27
        0x9249_2492, // slot 28
        0x8D3D_CB09, // slot 29
        0x8888_8889, // slot 30
        0x8421_0842, // slot 31
        0x8000_0000, // slot 32 (c = 1.0)
        0x7C1F_07C2, // slot 33
        0x7878_7878, // slot 34
        0x7507_5075, // slot 35
        0x71C7_1C72, // slot 36
        0x6EB3_E453, // slot 37
        0x6BCA_1AF3, // slot 38
        0x6906_9069, // slot 39
        0x6666_6666, // slot 40
        0x63E7_063E, // slot 41
        0x6186_1862, // slot 42
        0x5F41_7D06, // slot 43
        0x5D17_45D1, // slot 44
        0x5B05_B05B, // slot 45
    ]);

    // ln_c[i] = round(-ln(inv_c[i] / 2^31) * 2^32) in signed Q32 (zero table quantization error!)
    let log_ln_c_base = a.const_table(&[
        0xAB75_47E4, // slot 23
        0xB65A_77BB, // slot 24
        0xC0CD_C727, // slot 25
        0xCAD8_2586, // slot 26
        0xD481_7F29, // slot 27
        0xDDD0_E2FC, // slot 28
        0xE6CC_A1A2, // slot 29
        0xEF7A_674A, // slot 30
        0xF7DF_513B, // slot 31
        0x0000_0000, // slot 32
        0x07E0_A6C3, // slot 33
        0x0F85_1861, // slot 34
        0x16F0_D28B, // slot 35
        0x1E27_076E, // slot 36
        0x252A_A5F0, // slot 37
        0x2BFE_60E0, // slot 38
        0x32A4_B53A, // slot 39
        0x391F_EF90, // slot 40
        0x3F72_30DC, // slot 41
        0x459D_72AD, // slot 42
        0x4BA3_8AEB, // slot 43
        0x5186_2F0A, // slot 44
        0x5746_F6FD, // slot 45
    ]);

    // =========================================================================
    // 0. ENTRY & OPERATION DISPATCH (PC = 0)
    // =========================================================================
    a.inp(R1, 0); // R1 = a
    a.inp(R2, 1); // R2 = b
    a.inp(R3, 2); // R3 = op
    // Three-bit opcode indexes the eight jump slots immediately after JR.
    a.addi(R4, R3, a.pc() + 2);
    a.jr(R4);
    for target in [
        "op_fadd", "op_fsub", "op_fmul", "op_fdiv", "op_fexp", "op_flog", "op_trig", "op_trig",
    ] {
        a.jmp(target);
    }

    // Common fast exits
    a.label("ret_qnan");
    a.ldc_val(R1, QNAN_F32);
    a.label("ret_r1");
    a.halt(R1);

    // =========================================================================
    // 1. SHARED SUBROUTINES
    // =========================================================================

    // -------------------------------------------------------------------------
    // mul64(R1 = a, R2 = b) -> (R1 = lo, R2 = hi)
    // Link: R15. Clobbers: R1..R7. Preserves: R8..R14.
    // mul_q30 uses signed upper limbs and returns (a*b + 2^29) >> 30 via R13.
    // Specialize at assembly time so polynomial evaluation needs no sign fixups.
    // -------------------------------------------------------------------------
    for signed in [false, true] {
        a.label(if signed { "mul_q30" } else { "mul64" });
        let upper = if signed { Asm::srai } else { Asm::srli };
        a.ldc_val(R7, 0xFFFF);
        upper(&mut a, R3, R1, 16);
        upper(&mut a, R4, R2, 16);
        a.and(R1, R1, R7);
        a.and(R2, R2, R7);
        a.mul(R5, R1, R2); // low * low
        a.mul(R6, R3, R2); // high * low
        a.mul(R1, R1, R4); // low * high
        a.mul(R2, R3, R4); // high * high

        // Propagate one limb at a time. Each cross product plus a 16-bit
        // carry fits its signed or unsigned word, even at the endpoints.
        a.srli(R3, R5, 16);
        a.add(R6, R6, R3);
        a.and(R3, R6, R7);
        a.add(R1, R1, R3);
        upper(&mut a, R6, R6, 16);
        upper(&mut a, R3, R1, 16);
        a.add(R2, R2, R6);
        a.add(R2, R2, R3);
        if signed {
            a.slli(R2, R2, 2);
            a.and(R1, R1, R7);
            a.srli(R1, R1, 13); // product bits 31..29, including guard
            a.addi(R1, R1, 1);
            a.srli(R1, R1, 1);
            a.add(R1, R2, R1); // include carry into bit 32
            a.jr(R13);
        } else {
            a.slli(R1, R1, 16);
            a.and(R5, R5, R7);
            a.or(R1, R1, R5);
            a.jr(R15);
        }
    }

    // -------------------------------------------------------------------------
    // horner(R9 = (degree << 8) | crom_ptr, R11 = x_q30) -> R1 = P(x)_q30
    // Link: R14. Clobbers: R1..R9, R13, R15. Preserves: R10, R11, R12.
    // -------------------------------------------------------------------------
    a.label("horner");
    a.ldc(R1, R9, 0); // acc = c_deg (LDC masks R9 & 0xFF)
    a.label("horner_loop");
    a.subi(R9, R9, 255); // degree -= 1, ptr += 1
    a.mov(R2, R11);
    a.jal(R13, "mul_q30");
    a.ldc(R2, R9, 0);
    a.add(R1, R1, R2);
    a.srli(R3, R9, 8);
    a.bne(R3, R0, "horner_loop");
    a.jr(R14);

    // -------------------------------------------------------------------------
    // unpack_norm(R1 = abs_x != 0, finite) -> (R1 = exp_biased: i32, R2 = sig_bit31)
    // Link: R15. Clobbers: R1..R4. Preserves: R5..R14.
    // -------------------------------------------------------------------------
    a.label("unpack_norm");
    a.srli(R3, R1, 23);
    a.beq(R3, R0, "unpack_sub");
    a.slli(R2, R1, 8); // only exponent bit 0 remains, overwritten below
    a.ldc_val(R4, 0x8000_0000);
    a.or(R2, R2, R4);
    a.mov(R1, R3);
    a.jr(R15);
    a.label("unpack_sub");
    a.clz(R4, R1); // 9..=31
    a.sll(R2, R1, R4);
    a.li(R1, 9);
    a.sub(R1, R1, R4); // exp_biased = 9 - lz (-22..=0)
    a.jr(R15);

    // -------------------------------------------------------------------------
    // div_bits(R1 = rem, R2 = div, R3 = nbits (mult of 4), R4 = q_init) -> (R1 = rem, R4 = q)
    // Requires rem < div < 0x8000_0000. 4x unrolled restoring division.
    // Link: R15. Clobbers: R1..R4. Preserves: R5..R14.
    // -------------------------------------------------------------------------
    a.label("div_bits");
    for step in 0..4 {
        let lbl = format!("div_s{step}");
        a.slli(R1, R1, 1);
        a.slli(R4, R4, 1);
        a.bltu(R1, R2, &lbl);
        a.sub(R1, R1, R2);
        a.ori(R4, R4, 1);
        a.label(&lbl);
    }
    a.subi(R3, R3, 4);
    a.bne(R3, R0, "div_bits");
    a.jr(R15);

    // -------------------------------------------------------------------------
    // pack_rne(R1 = sign, R2 = exp_biased: i32, R3 = hi, R4 = lo) -> HALT
    // Represents (-1)^sign * ((hi + lo/2^32) / 2^31) * 2^(exp_biased - 127).
    // Performs exact IEEE-754 RNE normalization, gradual underflow, carry-out, and overflow.
    // -------------------------------------------------------------------------
    a.label("pack_rne");
    a.bne(R3, R0, "pack_has_hi");
    a.beq(R4, R0, "ret_r1"); // exact zero -> sign
    a.mov(R3, R4);
    a.mov(R4, R0);
    a.subi(R2, R2, 32);

    a.label("pack_has_hi");
    a.clz(R5, R3);
    a.beq(R5, R0, "pack_normed");
    a.sll(R3, R3, R5);
    a.li(R6, 32);
    a.sub(R6, R6, R5);
    a.srl(R7, R4, R6);
    a.or(R3, R3, R7);
    a.sll(R4, R4, R5);
    a.sub(R2, R2, R5);

    a.label("pack_normed");
    a.subi(R5, R2, 1); // exp - 1
    a.li(R6, 254);
    a.bltu(R5, R6, "pack_round"); // 1 <= exp <= 254
    a.ldc_val(R6, 0x8000_0000);
    a.bgeu(R5, R6, "pack_subnormal"); // exp <= 0
    // Overflow (exp >= 255) -> sign | Inf
    a.ldc_val(R6, 0x7F80_0000);
    a.or(R1, R1, R6);
    a.halt(R1);

    a.label("pack_subnormal");
    a.li(R5, 1);
    a.sub(R5, R5, R2); // sh = 1 - exp (>= 1)
    a.li(R6, 25);
    a.bgeu(R5, R6, "ret_r1"); // sh >= 25 -> strictly < 0.5*2^-149 -> sign | 0
    a.li(R6, 32);
    a.sub(R6, R6, R5); // 32 - sh (8..=31)
    a.sll(R7, R3, R6); // bits shifted out of hi
    a.or(R4, R4, R7); // combine with lo for exact sticky
    a.srl(R3, R3, R5); // hi_sub
    a.li(R2, 1); // exp_eff = 1 so (exp_eff - 1) == 0

    a.label("pack_round");
    a.srli(R5, R3, 8); // m24
    a.andi(R6, R3, 0xFF); // low 8 bits (bit 7 = G, bits 6..0 = R|S)
    // Only a half-way high byte needs the low word and parity.
    a.li(R7, 128);
    a.bltu(R6, R7, "pack_no_inc");
    a.bltu(R7, R6, "pack_inc");
    a.bne(R4, R0, "pack_inc");
    a.andi(R6, R5, 1);
    a.beq(R6, R0, "pack_no_inc");
    a.label("pack_inc");
    a.addi(R5, R5, 1);
    a.label("pack_no_inc");
    a.subi(R2, R2, 1);
    a.slli(R2, R2, 23);
    a.add(R2, R2, R5);
    a.or(R1, R1, R2);
    a.halt(R1);

    // =========================================================================
    // 2. FSUB (op=1) & FADD (op=0)
    // =========================================================================
    a.label("op_fsub");
    a.ldc_val(R5, 0x8000_0000);
    a.xor(R2, R2, R5); // flip sign of b

    a.label("op_fadd");
    a.ldc_val(R5, 0x7FFF_FFFF);
    a.and(R3, R1, R5); // abs_a
    a.and(R4, R2, R5); // abs_b
    a.ldc_val(R6, 0x7F80_0000); // inf

    // NaN checks: abs > inf
    a.bltu(R6, R3, "ret_qnan");
    a.bltu(R6, R4, "ret_qnan");

    // Inf checks
    a.bne(R3, R6, "fadd_a_not_inf");
    a.bne(R4, R6, "ret_r1"); // inf + finite = a
    a.xor(R7, R1, R2);
    a.ldc_val(R8, 0x8000_0000);
    a.bgeu(R7, R8, "ret_qnan"); // +inf + -inf = qNaN
    a.halt(R1);
    a.label("fadd_a_not_inf");
    a.bne(R4, R6, "fadd_both_fin");
    a.halt(R2); // finite + inf = b

    a.label("fadd_both_fin");
    // Swap so abs_a >= abs_b
    a.bgeu(R3, R4, "fadd_ordered");
    a.mov(R7, R1);
    a.mov(R1, R2);
    a.mov(R2, R7);
    a.mov(R7, R3);
    a.mov(R3, R4);
    a.mov(R4, R7);
    a.label("fadd_ordered");

    // Zero fast paths
    a.bne(R3, R0, "fadd_a_nz");
    a.and(R1, R1, R2); // (-0)+(-0)=-0, else +0
    a.halt(R1);
    a.label("fadd_a_nz");
    a.beq(R4, R0, "ret_r1"); // a + 0 = a

    // A raw exponent gap >= 26 means an effective gap >= 25 even
    // for subnormal b. Then |b| < 2^(e_a-25), strictly less than half
    // the spacing even toward the predecessor of a power of two.
    a.srli(R7, R3, 23);
    a.srli(R11, R4, 23);
    a.sub(R13, R7, R11);
    a.li(R14, 26);
    a.bgeu(R13, R14, "ret_r1");

    // Unpack a -> (exp_a in R7, sig_a_b30 in R8)
    a.ldc_val(R9, 0x007F_FFFF);
    a.ldc_val(R10, 0x0080_0000);
    a.and(R8, R3, R9); // frac_a
    a.bne(R7, R0, "fadd_a_norm");
    a.li(R7, 1);
    a.jmp("fadd_a_sh");
    a.label("fadd_a_norm");
    a.or(R8, R8, R10);
    a.label("fadd_a_sh");
    a.slli(R8, R8, 7); // bit 30 = implicit 1

    // Unpack b -> (exp_b in R11, sig_b_b30 in R12)
    a.and(R12, R4, R9);
    a.bne(R11, R0, "fadd_b_norm");
    a.li(R11, 1);
    a.jmp("fadd_b_sh");
    a.label("fadd_b_norm");
    a.or(R12, R12, R10);
    a.label("fadd_b_sh");
    a.slli(R12, R12, 7);

    // Align b by diff = exp_a - exp_b -> (hi_b in R5, lo_b in R6)
    a.sub(R11, R7, R11); // diff >= 0
    a.bne(R11, R0, "fadd_diff_nz");
    a.mov(R5, R12);
    a.mov(R6, R0);
    a.jmp("fadd_aligned");
    a.label("fadd_diff_nz");
    a.li(R13, 32);
    a.srl(R5, R12, R11);
    a.sub(R13, R13, R11); // 32 - diff
    a.sll(R6, R12, R13);

    a.label("fadd_aligned");
    a.ldc_val(R13, 0x8000_0000);
    a.xor(R14, R1, R2);
    a.and(R1, R1, R13); // result sign = sign(a)
    a.addi(R2, R7, 1); // res_exp = exp_a + 1
    a.bgeu(R14, R13, "fadd_do_sub");
    // Same sign: add
    a.add(R3, R8, R5); // res_hi
    a.mov(R4, R6); // res_lo
    a.jmp("pack_rne");

    a.label("fadd_do_sub");
    // Opposite sign: 64-bit (sig_a, 0) - (hi_b, lo_b)
    a.sltu(R14, R0, R6); // borrow = (lo_b != 0)
    a.neg(R4, R6); // res_lo = -lo_b
    a.sub(R3, R8, R5);
    a.sub(R3, R3, R14); // res_hi
    a.bne(R3, R0, "pack_rne");
    a.bne(R4, R0, "pack_rne");
    // Exact cancellation -> +0.0
    a.halt(R0);

    // =========================================================================
    // 3. FMUL (op=2)
    // =========================================================================
    a.label("op_fmul");
    a.xor(R9, R1, R2);
    a.ldc_val(R5, 0x8000_0000);
    a.and(R9, R9, R5); // R9 = sign
    a.ldc_val(R5, 0x7FFF_FFFF);
    a.and(R10, R1, R5); // R10 = abs_a
    a.and(R11, R2, R5); // R11 = abs_b
    a.ldc_val(R6, 0x7F80_0000);

    a.bltu(R6, R10, "ret_qnan");
    a.bltu(R6, R11, "ret_qnan");
    a.bne(R10, R6, "fmul_a_fin");
    a.beq(R11, R0, "ret_qnan"); // inf * 0 = qNaN
    a.or(R1, R9, R6);
    a.halt(R1);
    a.label("fmul_a_fin");
    a.bne(R11, R6, "fmul_both_fin");
    a.beq(R10, R0, "ret_qnan"); // 0 * inf = qNaN
    a.or(R1, R9, R6);
    a.halt(R1);
    a.label("fmul_both_fin");
    a.beq(R10, R0, "fmul_zero");
    a.beq(R11, R0, "fmul_zero");

    a.mov(R1, R10);
    a.jal(R15, "unpack_norm"); // R1 = exp_a, R2 = sig_a
    a.mov(R12, R1);
    a.mov(R13, R2);
    a.mov(R1, R11);
    a.jal(R15, "unpack_norm"); // R1 = exp_b, R2 = sig_b
    a.add(R10, R12, R1);
    a.subi(R10, R10, 126); // res_exp = exp_a + exp_b - 126
    a.mov(R1, R13); // sig_a
    // R2 is already sig_b
    a.jal(R15, "mul64"); // R1 = lo, R2 = hi
    a.mov(R4, R1); // lo
    a.mov(R3, R2); // hi
    a.mov(R2, R10); // exp
    a.mov(R1, R9); // sign
    a.jmp("pack_rne");

    a.label("fmul_zero");
    a.halt(R9);

    // =========================================================================
    // 4. FDIV (op=3)
    // =========================================================================
    a.label("op_fdiv");
    a.xor(R9, R1, R2);
    a.ldc_val(R5, 0x8000_0000);
    a.and(R9, R9, R5); // R9 = sign
    a.ldc_val(R5, 0x7FFF_FFFF);
    a.and(R10, R1, R5); // R10 = abs_a
    a.and(R11, R2, R5); // R11 = abs_b
    a.ldc_val(R6, 0x7F80_0000);

    a.bltu(R6, R10, "ret_qnan");
    a.bltu(R6, R11, "ret_qnan");
    a.bne(R10, R6, "fdiv_a_fin");
    a.beq(R11, R6, "ret_qnan"); // inf / inf = qNaN
    a.or(R1, R9, R6);
    a.halt(R1);
    a.label("fdiv_a_fin");
    a.beq(R11, R6, "fmul_zero"); // finite / inf = +/-0
    a.bne(R11, R0, "fdiv_b_nz");
    a.beq(R10, R0, "ret_qnan"); // 0 / 0 = qNaN
    a.or(R1, R9, R6); // nz / 0 = +/-Inf
    a.halt(R1);
    a.label("fdiv_b_nz");
    a.beq(R10, R0, "fmul_zero"); // 0 / nz = +/-0

    a.mov(R1, R10);
    a.jal(R15, "unpack_norm"); // R1 = exp_a, R2 = sig_a
    a.mov(R12, R1);
    a.srli(R13, R2, 1); // sig_a >> 1 (< 0x8000_0000)
    a.mov(R1, R11);
    a.jal(R15, "unpack_norm"); // R1 = exp_b, R2 = sig_b
    a.sub(R10, R12, R1);
    a.addi(R10, R10, 127); // exp_q = exp_a - exp_b + 127
    a.srli(R2, R2, 1); // div = sig_b >> 1

    a.mov(R1, R13); // num = sig_a >> 1
    a.bgeu(R1, R2, "fdiv_ge");
    a.slli(R1, R1, 1);
    a.subi(R10, R10, 1);
    a.label("fdiv_ge");
    a.sub(R1, R1, R2); // rem = num - div (< div), first quotient bit = 1
    a.beq(R1, R0, "fdiv_exact");
    a.li(R3, 24); // 24 more bits -> 25 total bits (bit 24..1 = m24, bit 0 = Guard)
    a.li(R4, 1);
    a.jal(R15, "div_bits"); // R1 = final rem (exact sticky), R4 = q (25 bits)
    a.slli(R3, R4, 7); // hi: bit 31 = implicit 1, bit 7 = Guard
    a.mov(R4, R1); // lo = rem
    a.label("fdiv_pack");
    a.mov(R2, R10); // exp_q
    a.mov(R1, R9); // sign
    a.jmp("pack_normed"); // quotient already has its leading one in bit 31

    a.label("fdiv_exact");
    a.ldc_val(R3, 0x8000_0000);
    a.mov(R4, R0);
    a.jmp("fdiv_pack");

    // =========================================================================
    // 5. FEXP (op=4): ln(2)/2 Reduction + Degree-5 Minimax
    // =========================================================================
    a.label("op_fexp");
    a.ldc_val(R5, 0x8000_0000);
    a.and(R9, R1, R5); // R9 = sign_a
    a.ldc_val(R5, 0x7FFF_FFFF);
    a.and(R10, R1, R5); // R10 = abs_a
    a.ldc_val(R6, 0x7F80_0000);

    a.bltu(R6, R10, "ret_qnan"); // NaN
    a.bne(R10, R6, "fexp_fin");
    // +/-Inf
    a.bne(R9, R0, "fexp_ret_zero");
    a.halt(R6); // +Inf
    a.label("fexp_ret_zero");
    a.halt(R0); // +0.0

    a.label("fexp_fin");
    // Tiny shortcut: |a| <= 2^-25 -> 1.0
    a.ldc_val(R7, 0x3300_0001);
    a.bgeu(R10, R7, "fexp_not_tiny");
    a.ldc_val(R1, 0x3F80_0000);
    a.halt(R1);

    a.label("fexp_not_tiny");
    // Overflow / deep underflow bounds
    a.bne(R9, R0, "fexp_chk_under");
    a.ldc_val(R7, 0x42B1_7218); // +88.72284 -> +Inf
    a.bltu(R10, R7, "fexp_in_range");
    a.halt(R6); // +Inf
    a.label("fexp_chk_under");
    a.ldc_val(R7, 0x42CF_F1B5); // -103.97208 -> +0.0
    a.bgeu(R10, R7, "fexp_ret_zero");

    a.label("fexp_in_range");
    a.srli(R3, R10, 23); // exp_a
    a.ldc_val(R4, 0x007F_FFFF);
    a.and(R1, R10, R4);
    a.ldc_val(R4, 0x0080_0000);
    a.or(R1, R1, R4); // m24

    // Case 1: |a| < ln(2)/4 (~0.173287, 0x3E31_7218) -> k_half = 0, exact Q30
    a.ldc_val(R7, 0x3E31_7218);
    a.bgeu(R10, R7, "fexp_ge_ln2q");
    a.li(R4, 120);
    a.bltu(R3, R4, "fexp_small_rsh");
    a.sub(R4, R3, R4); // exp_a - 120 (0..=4)
    a.sll(R11, R1, R4);
    a.jmp("fexp_small_sign");
    a.label("fexp_small_rsh");
    a.sub(R4, R4, R3); // sh = 120 - exp_a (1..=18)
    a.subi(R5, R4, 1);
    a.li(R6, 1);
    a.sll(R6, R6, R5);
    a.add(R1, R1, R6);
    a.srl(R11, R1, R4); // |r|_q30
    a.label("fexp_small_sign");
    a.beq(R9, R0, "fexp_small_pos");
    a.neg(R11, R11);
    a.label("fexp_small_pos");
    a.mov(R10, R0); // k_half = 0
    a.jmp("fexp_eval");

    a.label("fexp_ge_ln2q");
    // Case 2: ln(2)/4 <= |a| < 0.25 (exp_a == 124) -> k_half = 1, x_q32 = m24 << 6 (exact!)
    a.ldc_val(R7, 0x3E80_0000); // 0.25
    a.bgeu(R10, R7, "fexp_ge_quarter");
    a.li(R10, 1); // k_half = 1
    a.slli(R4, R1, 6); // x_q32_mod = m24 << 6 (exact!)
    a.ldc_val(R6, 0x58B9_0BFC); // round((ln2/2) * 2^32)
    a.sub(R11, R4, R6); // r_q32
    a.jmp("fexp_apply_sign");

    a.label("fexp_ge_quarter");
    // Case 3: 0.25 <= |a| < 104: exp_a in 125..=133, x_u25 = m24 << (exp_a - 125)
    a.subi(R3, R3, 125);
    a.sll(R12, R1, R3); // R12 = x_u25 (exact!)
    a.mov(R1, R12);
    a.ldc_val(R2, 0xB8AA_3B29); // (2/ln2) * 2^30
    a.jal(R15, "mul64"); // R2 = hi = (2*|a|/ln2) * 2^23
    a.ldc_val(R3, 0x0040_0000);
    a.add(R2, R2, R3);
    a.srli(R10, R2, 23); // R10 = k_half (1..=300)

    // Cody-Waite mod 2^32 with ln(2)/2:
    // r_q32 = (x_u25 << 7) - (k_half * 0x58B9_0BFB + ((k_half * 0x3A39EF + 0x20_0000) >> 22))
    a.slli(R4, R12, 7); // x_q32_mod
    a.ldc_val(R5, 0x003A_39EF); // (ln2/2 frac) * 2^22
    a.mul(R5, R10, R5);
    a.ldc_val(R3, 0x0020_0000);
    a.add(R5, R5, R3);
    a.srli(R5, R5, 22); // corr
    a.ldc_val(R6, 0x58B9_0BFB); // floor((ln2/2) * 2^32)
    a.mul(R6, R10, R6);
    a.add(R6, R6, R5); // k_half * (ln2/2) mod 2^32
    a.sub(R11, R4, R6); // r_q32 (exact signed Q32)

    a.label("fexp_apply_sign");
    a.beq(R9, R0, "fexp_pos_r");
    a.neg(R10, R10); // k_half = -k_half
    a.neg(R11, R11); // r_q32 = -r_q32
    a.label("fexp_pos_r");
    a.addi(R11, R11, 2);
    a.srai(R11, R11, 2); // R11 = r_q30

    a.label("fexp_eval");
    // Evaluate exp(r) degree-5 polynomial in Q30; R10 = k_half is preserved!
    a.ldc_val(R9, (5u32 << 8) | (exp_poly_base as u32));
    a.jal(R14, "horner"); // R1 = exp(r) * 2^30
    a.srai(R2, R10, 1); // k_int = floor(k_half / 2)
    a.andi(R5, R10, 1); // k_odd
    a.bne(R5, R0, "fexp_odd");
    // Even k_half: exp(a) = exp(r) * 2^k_int
    a.slli(R3, R1, 1); // hi = exp(r) * 2^31
    a.mov(R4, R0); // lo = 0
    a.addi(R2, R2, 127); // exp_biased = k_int + 127
    a.mov(R1, R0); // sign = +
    a.jmp("pack_rne");

    a.label("fexp_odd");
    // Odd k_half: multiply exp(r)_q30 by sqrt(2)_q31
    a.mov(R10, R2); // save k_int across mul64
    a.ldc_val(R2, 0xB504_F334); // sqrt(2) * 2^31
    a.jal(R15, "mul64"); // (R2:R1) = sqrt(2)*exp(r) * 2^61
    a.mov(R4, R1); // lo
    a.mov(R3, R2); // hi
    a.addi(R2, R10, 129); // exp_biased = k_int + 129
    a.mov(R1, R0); // sign = +
    a.jmp("pack_rne");

    // =========================================================================
    // 6. FLOG (op=5): Tang 23-Entry Table + Degree-3 Minimax
    // =========================================================================
    a.label("op_flog");
    a.ldc_val(R5, 0x7FFF_FFFF);
    a.and(R10, R1, R5); // abs_a
    a.ldc_val(R6, 0x7F80_0000);
    a.bltu(R6, R10, "ret_qnan"); // NaN
    a.bne(R10, R0, "flog_nz");
    a.ldc_val(R1, 0xFF80_0000); // log(+/-0.0) = -Inf
    a.halt(R1);
    a.label("flog_nz");
    a.ldc_val(R5, 0x8000_0000);
    a.bgeu(R1, R5, "ret_qnan"); // negative (including -Inf) -> qNaN
    a.beq(R1, R6, "ret_r1"); // +Inf -> +Inf
    a.ldc_val(R5, 0x3F80_0000);
    a.bne(R1, R5, "flog_not_one");
    a.halt(R0); // log(1.0) = +0.0

    a.label("flog_not_one");
    a.jal(R15, "unpack_norm"); // R1 = exp_biased (-22..=254), R2 = sig_bit31
    a.subi(R10, R1, 127); // R10 = k (-149..=127)
    a.ldc_val(R3, 0xB504_F334); // sqrt(2) * 2^31
    a.bltu(R2, R3, "flog_no_half");
    a.srli(R2, R2, 1); // m /= 2 -> [sqrt(2)/2, 1.0)
    a.addi(R10, R10, 1); // k += 1
    a.label("flog_no_half");

    // slot = (sig_m + 0x0200_0000) >> 26 (23..=45), idx = slot - 23 (0..=22)
    a.ldc_val(R3, 0x0200_0000);
    a.add(R3, R2, R3);
    a.srli(R3, R3, 26);
    a.subi(R3, R3, 23); // idx (0..=22; idx == 9 <=> c = 1.0)

    // Near-1.0 exact path: k == 0 && idx == 9
    a.bne(R10, R0, "flog_general");
    a.li(R4, 9);
    a.bne(R3, R4, "flog_general");

    // r_q31 = sig_m - 0x8000_0000 (exact signed Q31, nonzero!)
    a.ldc_val(R5, 0x8000_0000);
    a.sub(R1, R2, R5); // r_q31
    a.and(R10, R1, R5); // R10 = sign_r (preserved across horner!)
    a.beq(R10, R0, "flog_n1_pos");
    a.neg(R12, R1); // R12 = |r|_q31 (preserved across horner!)
    a.jmp("flog_n1_eval");
    a.label("flog_n1_pos");
    a.mov(R12, R1);
    a.label("flog_n1_eval");
    a.srai(R11, R1, 1); // R11 = r_q30
    a.ldc_val(R9, (3u32 << 8) | (log_poly_base as u32));
    a.jal(R14, "horner"); // R1 = P(r)_q30
    a.mov(R2, R11); // r_q30
    a.jal(R13, "mul_q30"); // R1 = r * P(r)_q30
    a.ldc_val(R2, 0x4000_0000);
    a.add(R2, R1, R2); // factor = (1 + r*P(r)) * 2^30
    a.mov(R1, R12); // |r|_q31
    a.jal(R15, "mul64"); // (R2:R1) = |ln(m)| * 2^61
    a.mov(R4, R1); // lo
    a.mov(R3, R2); // hi
    a.li(R2, 129); // exp = 127 + 2
    a.mov(R1, R10); // sign_r
    a.jmp("pack_rne");

    // General Tang path: ln(a) = k*ln(2) + ln_c[idx] + r + r^2 * P(r)
    a.label("flog_general");
    // Save idx in R13? No, mul_q30 clobbers R13! Load ln_c[idx] or pack idx with k in R10!
    // R10 = ((k + 256) << 8) | idx (preserved across mul64, mul_q30, horner!)
    a.addi(R10, R10, 256);
    a.slli(R10, R10, 8);
    a.or(R10, R10, R3);

    a.mov(R1, R2); // sig_m (Q31)
    a.ldc(R2, R3, log_inv_c_base); // inv_c[idx] (Q31)
    a.jal(R15, "mul64"); // (R2:R1) = m * g_i * 2^62

    // r = (hi - 0x4000_0000) : lo (exact signed 62-bit Q62 -> round to signed Q32)
    a.ldc_val(R3, 0x4000_0000);
    a.sub(R2, R2, R3); // r_hi
    a.ldc_val(R3, 0x2000_0000);
    a.add(R3, R1, R3); // lo_r = lo + 2^29
    a.sltu(R4, R3, R1); // carry
    a.add(R2, R2, R4); // r_hi_r
    a.slli(R2, R2, 2);
    a.srli(R3, R3, 30);
    a.or(R12, R2, R3); // R12 = r_q32 (preserved across horner!)
    a.srai(R11, R12, 2); // R11 = r_q30

    // Evaluate P(r) degree 3 -> r2P_q32 = mul_q30(r_q32, mul_q30(r_q30, P(r)))
    a.ldc_val(R9, (3u32 << 8) | (log_poly_base as u32));
    a.jal(R14, "horner"); // R1 = P(r)_q30
    a.mov(R2, R11); // r_q30
    a.jal(R13, "mul_q30"); // R1 = r * P(r)_q30
    a.mov(R2, R12); // r_q32
    a.jal(R13, "mul_q30"); // R1 = r^2 * P(r)_q32 (exact signed Q32!)

    // ln_m_q32 = ln_c[idx] + r_q32 + r2P_q32
    a.ldc(R2, R10, log_ln_c_base); // LDC masks R10 & 0xFF = idx!
    a.add(R11, R12, R1); // r_q32 + r2P_q32
    a.add(R11, R11, R2); // R11 = ln(m)_q32 (signed Q32)

    // Unpack signed k from R10
    a.srli(R10, R10, 8);
    a.subi(R10, R10, 256); // k (signed)

    // Sign-extend ln(m)_q32 -> 64-bit (R3:R4)
    a.mov(R4, R11);
    a.srai(R3, R11, 31);
    a.beq(R10, R0, "flog_have_sum64"); // k == 0 -> skip k*ln(2)!

    // Compute k * ln(2) in 64-bit signed Q32 and add to (R3:R4)
    a.mov(R12, R3); // save lm_hi across mul64
    // R11 already holds lm_lo (preserved across mul64!)
    a.ldc_val(R5, 0x8000_0000);
    a.bltu(R10, R5, "flog_k_pos");
    a.neg(R10, R10); // |k|
    a.li(R9, 1); // k_neg = 1
    a.jmp("flog_mul_kln2");
    a.label("flog_k_pos");
    a.mov(R9, R0); // k_neg = 0

    a.label("flog_mul_kln2");
    a.mov(R1, R10);
    a.ldc_val(R2, 0xB172_17F7); // ln2 * 2^32
    a.jal(R15, "mul64"); // (R2:R1) = |k| * LN2_HI
    a.ldc_val(R3, 0x00D1_CF7A);
    a.mul(R3, R10, R3);
    a.ldc_val(R4, 0x0080_0000);
    a.add(R3, R3, R4);
    a.srli(R3, R3, 24);
    a.add(R4, R1, R3); // lo_ln2
    a.sltu(R5, R4, R1); // carry
    a.add(R3, R2, R5); // hi_ln2

    // If k_neg != 0, negate 64-bit (R3:R4)
    a.beq(R9, R0, "flog_add_lm");
    a.sltu(R5, R0, R4);
    a.neg(R4, R4);
    a.neg(R3, R3);
    a.sub(R3, R3, R5);

    a.label("flog_add_lm");
    // 64-bit add (R3:R4) + (R12:R11) -> (R3:R4)
    a.add(R5, R4, R11);
    a.sltu(R6, R5, R4);
    a.mov(R4, R5);
    a.add(R3, R3, R12);
    a.add(R3, R3, R6);

    a.label("flog_have_sum64");
    // Take abs and sign of 64-bit Q32 (R3:R4)
    a.ldc_val(R5, 0x8000_0000);
    a.bltu(R3, R5, "flog_res_pos");
    a.sltu(R6, R0, R4);
    a.neg(R4, R4);
    a.neg(R3, R3);
    a.sub(R3, R3, R6);
    a.mov(R1, R5); // sign = -
    a.jmp("flog_pack");
    a.label("flog_res_pos");
    a.mov(R1, R0); // sign = +
    a.label("flog_pack");
    a.li(R2, 158); // exp = 127 + 31 for 64-bit Q32
    a.jmp("pack_rne");

    // =========================================================================
    // 7. FSIN (op=6) & FCOS (op=7) with Universal 192-bit Payne-Hanek Reduction
    // =========================================================================
    a.label("op_trig");
    // R1 = a, R3 = op (6=FSIN, 7=FCOS)
    a.ldc_val(R5, 0x8000_0000);
    a.and(R9, R1, R5); // R9 = sign_a
    a.ldc_val(R5, 0x7FFF_FFFF);
    a.and(R10, R1, R5); // R10 = abs_a
    a.ldc_val(R6, 0x7F80_0000);
    a.bgeu(R10, R6, "ret_qnan"); // Inf or NaN -> qNaN

    // Small-angle shortcut: |a| <= 2^-12 (0x3980_0000) -> sin(a)=a, cos(a)=1.0
    a.ldc_val(R7, 0x3980_0001);
    a.bgeu(R10, R7, "trig_reduce");
    a.li(R4, 7);
    a.beq(R3, R4, "trig_ret_one");
    a.halt(R1); // sin(a) = a (exact +/-0 and subnormals!)
    a.label("trig_ret_one");
    a.ldc_val(R1, 0x3F80_0000);
    a.halt(R1);

    a.label("trig_reduce");
    a.andi(R4, R3, 1); // 0 for FSIN (6), 1 for FCOS (7)
    a.or(R14, R9, R4); // R14 = sign_a | is_cos (preserved across mul64)

    // Extract M (24-bit significand) and E (exp_biased - 127, in -12..=127)
    a.srli(R5, R10, 23); // exp_biased (115..=254)
    a.ldc_val(R6, 0x007F_FFFF);
    a.and(R9, R10, R6);
    a.ldc_val(R6, 0x0080_0000);
    a.or(R9, R9, R6); // R9 = M (preserved across mul64!)

    // bit_pos = E + 39 = exp_biased - 88 (27..=166)
    a.subi(R5, R5, 88);
    a.srli(R6, R5, 5); // word_idx (0..=5)
    a.addi(R6, R6, inv_pi2_base as u16); // cROM pointer to W[word_idx]
    a.andi(R5, R5, 31); // bit_sh (0..=31)

    // Load 4 words W0..W3 and extract 96-bit window (X0=R10, X1=R11, X2=R12)
    a.ldc(R10, R6, 0);
    a.ldc(R11, R6, 1);
    a.ldc(R12, R6, 2);
    a.beq(R5, R0, "trig_have_x");
    a.ldc(R7, R6, 3);
    a.li(R8, 32);
    a.sub(R8, R8, R5); // 32 - bit_sh
    a.sll(R10, R10, R5);
    a.srl(R1, R11, R8);
    a.or(R10, R10, R1); // X0
    a.sll(R11, R11, R5);
    a.srl(R1, R12, R8);
    a.or(R11, R11, R1); // X1
    a.sll(R12, R12, R5);
    a.srl(R1, R7, R8);
    a.or(R12, R12, R1); // X2

    a.label("trig_have_x");
    // Multiply M (R9) * (X0=R10, X1=R11, X2=R12)
    a.mul(R10, R9, R10); // R10 = p0_lo (high bits are 0 mod 4!)
    a.mov(R1, R9);
    a.mov(R2, R12);
    a.jal(R15, "mul64");
    a.mov(R12, R2); // R12 = p2_hi
    a.mov(R1, R9);
    a.mov(R2, R11);
    a.jal(R15, "mul64");

    // Combine: lo62 = p1_lo + p2_hi, hi30 = p0_lo + p1_hi + carry
    a.add(R4, R1, R12); // lo62
    a.sltu(R5, R4, R1); // carry
    a.add(R3, R10, R2);
    a.add(R3, R3, R5); // hi30

    // Extract quadrant q = hi30 >> 30, and 62-bit fraction (frac_hi:frac_lo)
    a.srli(R6, R3, 30); // q (0..=3)
    a.slli(R3, R3, 2);
    a.srli(R5, R4, 30);
    a.or(R3, R3, R5); // frac_hi
    a.slli(R4, R4, 2); // frac_lo

    // Round to nearest quadrant: if frac_hi >= 0x8000_0000 -> q++, t = -(1 - f)
    a.ldc_val(R5, 0x8000_0000);
    a.bltu(R3, R5, "trig_t_pos");
    a.addi(R6, R6, 1);
    a.andi(R6, R6, 3);
    a.sltu(R7, R0, R4);
    a.neg(R4, R4);
    a.neg(R3, R3);
    a.sub(R3, R3, R7);
    a.li(R7, 1); // t_neg = 1
    a.jmp("trig_quad");
    a.label("trig_t_pos");
    a.mov(R7, R0); // t_neg = 0

    a.label("trig_quad");
    a.andi(R8, R14, 1); // is_cos
    a.and(R9, R14, R5); // sign_a
    a.beq(R8, R0, "trig_is_sin");
    a.addi(R6, R6, 1);
    a.andi(R6, R6, 3);
    a.mov(R9, R0);
    a.label("trig_is_sin");

    a.andi(R8, R6, 2);
    a.slli(R8, R8, 30);
    a.xor(R10, R9, R8); // R10 = out_sign (bit 31)
    a.andi(R8, R6, 1); // use_cos (0 or 1)
    a.bne(R8, R0, "trig_do_cos");

    // ---- SIN polynomial branch ----
    a.slli(R7, R7, 31);
    a.xor(R10, R10, R7); // R10 = final out_sign (bit 31)

    a.bne(R3, R0, "trig_sin_nz");
    a.beq(R4, R0, "trig_ret_r10");
    a.mov(R3, R4);
    a.mov(R4, R0);
    a.li(R6, 32); // t_shift = 32
    a.jmp("trig_sin_norm");
    a.label("trig_sin_nz");
    a.mov(R6, R0); // t_shift = 0
    a.label("trig_sin_norm");
    a.mov(R11, R0); // default u_q30 = 0 (if t_shift == 32)
    a.bne(R6, R0, "trig_sin_clz");
    a.mov(R12, R3); // save t_hi
    a.mov(R13, R4); // save t_lo
    a.srli(R1, R3, 1);
    a.mov(R2, R1);
    a.jal(R15, "mul64"); // R2 = u_q30 = t^2 * 2^30
    a.mov(R11, R2); // R11 = u_q30
    a.mov(R3, R12);
    a.mov(R4, R13);
    a.mov(R6, R0);

    a.label("trig_sin_clz");
    a.clz(R5, R3);
    a.beq(R5, R0, "trig_sin_normed");
    a.sll(R3, R3, R5);
    a.li(R7, 32);
    a.sub(R7, R7, R5);
    a.srl(R8, R4, R7);
    a.or(R3, R3, R8);
    a.add(R6, R6, R5); // total t_shift
    a.label("trig_sin_normed");
    a.mov(R12, R3); // R12 = t_norm (bit 31 = 1, preserved across horner!)
    a.or(R10, R10, R6); // R10 = out_sign (bit 31) | t_shift (bits 5:0)

    a.ldc_val(R9, (4u32 << 8) | (sin_poly_base as u32));
    a.jal(R14, "horner"); // R1 = P_sin_q30
    a.mov(R2, R12); // t_norm
    a.jal(R15, "mul64"); // (R2:R1) = |sin| * 2^(62 + t_shift)
    a.mov(R4, R1); // lo
    a.mov(R3, R2); // hi
    a.andi(R6, R10, 0x7F); // t_shift
    a.li(R2, 128);
    a.sub(R2, R2, R6); // exp = 128 - t_shift
    a.ldc_val(R5, 0x8000_0000);
    a.and(R1, R10, R5); // out_sign
    a.jmp("pack_rne");

    a.label("trig_ret_r10");
    a.halt(R10);

    // ---- COS polynomial branch ----
    a.label("trig_do_cos");
    a.srli(R1, R3, 1); // t_q31
    a.mov(R2, R1);
    a.jal(R15, "mul64"); // R2 = u_q30 = t^2 * 2^30
    a.mov(R11, R2);
    a.ldc_val(R9, (4u32 << 8) | (cos_poly_base as u32));
    a.jal(R14, "horner"); // R1 = cos * 2^30
    a.slli(R3, R1, 1); // hi = cos * 2^31
    a.mov(R4, R0); // lo = 0
    a.li(R2, 127); // exp = 127
    a.mov(R1, R10); // out_sign
    a.jmp("pack_rne");

    let (urom, crom) = a.finish();
    assert!(urom.len() <= MAX_UROM_WORDS);
    assert!(crom.len() <= MAX_CROM_WORDS);
    FpuRom { urom, crom }
}
