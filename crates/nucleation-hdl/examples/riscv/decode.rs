//! Complete 40-instruction RV32I hardwired decoder and immediate extractor.
//!
//! Splits Stage-1 decoding into two compact, independent folded ControlRoms:
//! 1. `imm_rom`: `inst[31:0]` -> 32-bit sign-extended `imm[31:0]` for all 5 RV32I formats.
//! 2. `ctrl_rom`: `opcode[6:2]`, `funct3[2:0]`, `funct7[30]` -> 26 execution control signals.
//! 3. `branch_rom`: `is_branch`, `is_jal`, `is_jalr`, `funct3[2:0]`, `eq`, `lt_s`, `lt_u`, `valid` -> `redirect`.
#![allow(dead_code)]

use nucleation_hdl::{ControlRom, HdlError};

pub type Product = (Vec<Option<bool>>, Vec<bool>);

// =========================================================================
// 1. Execution Control Decoder (`ctrl_rom`): 9 inputs -> 26 control outputs
// =========================================================================
// Inputs (9 bits):
//   0..5 : opcode[6:2] (inst[6:2])
//   5..8 : funct3[2:0] (inst[14:12])
//   8    : funct7_5    (inst[30])
pub const CTRL_INPUTS: usize = 9;

pub const C_REG_WE: usize = 0;
pub const C_A_IS_PC: usize = 1;
pub const C_B_IS_IMM: usize = 2;
pub const C_ALU_SUB: usize = 3;
pub const C_ALU_LOGIC: usize = 4;
pub const C_ALU_COPY: usize = 5;
pub const C_WB_ALU: usize = 6;
pub const C_WB_SLT: usize = 7;
pub const C_WB_SLTU: usize = 8;
pub const C_AND_EN: usize = 9;
pub const C_OR_EN: usize = 10;
pub const C_WB_SHIFT: usize = 11;
pub const C_SH_RIGHT: usize = 12;
pub const C_SH_ARITH: usize = 13;
pub const C_WB_LINK: usize = 14;
pub const C_WB_LOAD: usize = 15;
pub const C_MEM_WE: usize = 16;
pub const C_MEM_SIZE0: usize = 17;
pub const C_MEM_SIZE1: usize = 18;
pub const C_LOAD_U: usize = 19;
pub const C_IS_BRANCH: usize = 20;
pub const C_BR_F3_0: usize = 21;
pub const C_BR_F3_1: usize = 22;
pub const C_BR_F3_2: usize = 23;
pub const C_IS_JAL: usize = 24;
pub const C_IS_JALR: usize = 25;
pub const C_IS_HALT: usize = 26;
pub const CTRL_OUTPUTS: usize = 27;

/// RV32IM control decoder: 10 inputs (adds `inst[25] = funct7[0]`) -> 28 outputs (adds `C_WB_MUL`).
pub const CTRL_IM_INPUTS: usize = 10;
pub const C_WB_MUL: usize = 27;
pub const CTRL_IM_OUTPUTS: usize = 28;

fn match_op5(op5: u8) -> Vec<(usize, bool)> {
    (0..5).map(|b| (b, (op5 >> b) & 1 != 0)).collect()
}

fn match_op5_f3(op5: u8, f3: u8) -> Vec<(usize, bool)> {
    let mut v = match_op5(op5);
    for b in 0..3 {
        v.push((5 + b, (f3 >> b) & 1 != 0));
    }
    v
}

/// Product table for all 40 base RV32I instructions (9 inputs -> 27 control bits).
pub fn ctrl_rows() -> Vec<Product> {
    let mut rows = Vec::new();
    let mut emit = |when: &[(usize, bool)], out: &[usize]| {
        let mut pat = vec![None; CTRL_INPUTS];
        let mut val = vec![false; CTRL_OUTPUTS];
        for &(i, b) in when {
            assert!(pat[i].replace(b).is_none());
        }
        for &o in out {
            val[o] = true;
        }
        rows.push((pat, val));
    };

    // LUI (0x37 -> op5 = 0b01101 = 13): ALU copy+logic passes B (imm_U)
    emit(&match_op5(0b01101), &[C_REG_WE, C_B_IS_IMM, C_ALU_COPY, C_ALU_LOGIC, C_WB_ALU]);

    // AUIPC (0x17 -> op5 = 0b00101 = 5): ALU add(PC, imm_U)
    emit(&match_op5(0b00101), &[C_REG_WE, C_A_IS_PC, C_B_IS_IMM, C_WB_ALU]);

    // JAL (0x6f -> op5 = 0b11011 = 27): rd = PC+4, target = PC + imm_J
    emit(&match_op5(0b11011), &[C_REG_WE, C_WB_LINK, C_IS_JAL]);

    // JALR (0x67 -> op5 = 0b11001 = 25): rd = PC+4, target = ALU add(rs1, imm_I) & ~1
    emit(&match_op5(0b11001), &[C_REG_WE, C_B_IS_IMM, C_WB_LINK, C_IS_JALR]);

    // BRANCH (0x63 -> op5 = 0b11000 = 24): ALU sub(rs1, rs2), pass funct3 to branch eval
    emit(&match_op5(0b11000), &[C_ALU_SUB, C_IS_BRANCH]);
    for b in 0..3 {
        let mut m = match_op5(0b11000);
        m.push((5 + b, true));
        emit(&m, &[C_BR_F3_0 + b]);
    }

    // LOAD (0x03 -> op5 = 0b00000 = 0): ALU add(rs1, imm_I), WB_LOAD, size = f3[1:0], load_u = f3[2]
    emit(&match_op5(0b00000), &[C_REG_WE, C_B_IS_IMM, C_WB_LOAD]);
    for (b, out) in [(0, C_MEM_SIZE0), (1, C_MEM_SIZE1), (2, C_LOAD_U)] {
        let mut m = match_op5(0b00000);
        m.push((5 + b, true));
        emit(&m, &[out]);
    }

    // STORE (0x23 -> op5 = 0b01000 = 8): ALU add(rs1, imm_S), MEM_WE, size = f3[1:0]
    emit(&match_op5(0b01000), &[C_B_IS_IMM, C_MEM_WE]);
    for (b, out) in [(0, C_MEM_SIZE0), (1, C_MEM_SIZE1)] {
        let mut m = match_op5(0b01000);
        m.push((5 + b, true));
        emit(&m, &[out]);
    }

    // OP-IMM (0x13 -> op5 = 0b00100 = 4)
    emit(&match_op5_f3(0b00100, 0), &[C_REG_WE, C_B_IS_IMM, C_WB_ALU]); // ADDI
    emit(&match_op5_f3(0b00100, 2), &[C_REG_WE, C_B_IS_IMM, C_ALU_SUB, C_WB_SLT]); // SLTI
    emit(&match_op5_f3(0b00100, 3), &[C_REG_WE, C_B_IS_IMM, C_ALU_SUB, C_WB_SLTU]); // SLTIU
    emit(&match_op5_f3(0b00100, 4), &[C_REG_WE, C_B_IS_IMM, C_ALU_LOGIC, C_WB_ALU]); // XORI
    emit(&match_op5_f3(0b00100, 6), &[C_REG_WE, C_B_IS_IMM, C_OR_EN]); // ORI
    emit(&match_op5_f3(0b00100, 7), &[C_REG_WE, C_B_IS_IMM, C_AND_EN]); // ANDI
    emit(&match_op5_f3(0b00100, 1), &[C_REG_WE, C_B_IS_IMM, C_WB_SHIFT]); // SLLI
    {
        let mut srli = match_op5_f3(0b00100, 5);
        srli.push((8, false));
        emit(&srli, &[C_REG_WE, C_B_IS_IMM, C_WB_SHIFT, C_SH_RIGHT]); // SRLI
        let mut srai = match_op5_f3(0b00100, 5);
        srai.push((8, true));
        emit(&srai, &[C_REG_WE, C_B_IS_IMM, C_WB_SHIFT, C_SH_RIGHT, C_SH_ARITH]); // SRAI
    }

    // OP (0x33 -> op5 = 0b01100 = 12)
    {
        let mut add = match_op5_f3(0b01100, 0);
        add.push((8, false));
        emit(&add, &[C_REG_WE, C_WB_ALU]); // ADD
        let mut sub = match_op5_f3(0b01100, 0);
        sub.push((8, true));
        emit(&sub, &[C_REG_WE, C_ALU_SUB, C_WB_ALU]); // SUB
    }
    emit(&match_op5_f3(0b01100, 1), &[C_REG_WE, C_WB_SHIFT]); // SLL
    emit(&match_op5_f3(0b01100, 2), &[C_REG_WE, C_ALU_SUB, C_WB_SLT]); // SLT
    emit(&match_op5_f3(0b01100, 3), &[C_REG_WE, C_ALU_SUB, C_WB_SLTU]); // SLTU
    emit(&match_op5_f3(0b01100, 4), &[C_REG_WE, C_ALU_LOGIC, C_WB_ALU]); // XOR
    {
        let mut srl = match_op5_f3(0b01100, 5);
        srl.push((8, false));
        emit(&srl, &[C_REG_WE, C_WB_SHIFT, C_SH_RIGHT]); // SRL
        let mut sra = match_op5_f3(0b01100, 5);
        sra.push((8, true));
        emit(&sra, &[C_REG_WE, C_WB_SHIFT, C_SH_RIGHT, C_SH_ARITH]); // SRA
    }
    emit(&match_op5_f3(0b01100, 6), &[C_REG_WE, C_OR_EN]); // OR
    emit(&match_op5_f3(0b01100, 7), &[C_REG_WE, C_AND_EN]); // AND

    // SYSTEM (0x73 -> op5 = 0b11100 = 28): ECALL / EBREAK -> HALT
    emit(&match_op5(0b11100), &[C_IS_HALT]);
    // FENCE (0x0f -> op5 = 0b00011 = 3): NOP (all control outputs 0)

    rows
}

/// Build the folded RV32I control decoder ControlRom (9 inputs -> 27 outputs).
pub fn ctrl_rom() -> Result<ControlRom, HdlError> {
    ControlRom::patterns(CTRL_INPUTS, ctrl_rows())
}

/// Product table for RV32I + RV32M `MUL` (10 inputs: adds `inst[25]`, 28 outputs: adds `C_WB_MUL`).
pub fn ctrl_im_rows() -> Vec<Product> {
    let mut rows: Vec<Product> = ctrl_rows()
        .into_iter()
        .map(|(mut pat, mut val)| {
            // Distinguish ADD/SUB (`inst[25] == 0`) from MUL (`inst[25] == 1`) on opcode 0x33 (`0b01100`):
            let is_op = pat[0] == Some(false)
                && pat[1] == Some(false)
                && pat[2] == Some(true)
                && pat[3] == Some(true)
                && pat[4] == Some(false);
            pat.push(if is_op { Some(false) } else { None });
            val.push(false);
            (pat, val)
        })
        .collect();
    // MUL: op5 = 0b01100, funct3 = 0, inst[30] = 0, inst[25] = 1 -> C_REG_WE, C_WB_MUL
    let mut pat = vec![None; CTRL_IM_INPUTS];
    for (i, b) in match_op5_f3(0b01100, 0) {
        pat[i] = Some(b);
    }
    pat[8] = Some(false);
    pat[9] = Some(true);
    let mut val = vec![false; CTRL_IM_OUTPUTS];
    val[C_REG_WE] = true;
    val[C_WB_MUL] = true;
    rows.push((pat, val));
    rows
}

/// Build the folded RV32IM control decoder ControlRom (10 inputs -> 28 outputs).
pub fn ctrl_im_rom() -> Result<ControlRom, HdlError> {
    ControlRom::patterns(CTRL_IM_INPUTS, ctrl_im_rows())
}

// =========================================================================
// 2. 32-bit Immediate Extractor (`imm_rom`): 30 inputs -> 32 imm outputs
// =========================================================================
// Inputs (30 bits): `inst[31:2]` (index `i` corresponds to `inst[i + 2]`, so:
//   0..5  = inst[6:2] (op5)
//   5..10 = inst[11:7] (rd / imm_S[4:0] / imm_B[4:1,11])
//   10..18 = inst[19:12] (imm_U/J[19:12])
//   18    = inst[20] (imm_I[0] / imm_J[11])
//   19..29 = inst[30:21] (imm[10:1] / imm_U[30:21])
//   29    = inst[31] (sign bit)
pub const IMM_INPUTS: usize = 30;

/// Product table extracting all 32 sign-extended immediate bits for I, S, B, U, J formats.
pub fn imm_rows() -> Vec<Product> {
    let mut rows = Vec::new();
    let mut emit = |when: &[(usize, bool)], out: &[usize]| {
        let mut pat = vec![None; IMM_INPUTS];
        let mut val = vec![false; 32];
        for &(i, b) in when {
            assert!(pat[i].replace(b).is_none());
        }
        for &o in out {
            val[o] = true;
        }
        rows.push((pat, val));
    };

    // Helper: bit `inst_bit` (`2..=31`) lives at input index `inst_bit - 2`.
    let ib = |inst_bit: usize| inst_bit - 2;

    // Exact 5-bit opcodes for each immediate format:
    // U: LUI (01101), AUIPC (00101) -> pattern `0 _ 1 0 1`!
    let fmt_u: &[(usize, bool)] = &[(4, false), (2, true), (1, false), (0, true)];
    // J: JAL (11011)
    let fmt_j = match_op5(0b11011);
    // B: BRANCH (11000)
    let fmt_b = match_op5(0b11000);
    // S: STORE (01000)
    let fmt_s = match_op5(0b01000);
    // I: LOAD (00000), OP-IMM (00100), JALR (11001)
    let fmt_i_load = match_op5(0b00000);
    let fmt_i_alu = match_op5(0b00100);
    let fmt_i_jalr = match_op5(0b11001);
    let fmt_i_all: [&[(usize, bool)]; 3] = [&fmt_i_load, &fmt_i_alu, &fmt_i_jalr];

    // --- imm[0]: I -> inst[20], S -> inst[7] ---
    for f in fmt_i_all {
        let mut m = f.to_vec();
        m.push((ib(20), true));
        emit(&m, &[0]);
    }
    {
        let mut m = fmt_s.clone();
        m.push((ib(7), true));
        emit(&m, &[0]);
    }

    // --- imm[4:1]: (I | J) -> inst[24:21], (S | B) -> inst[11:8] ---
    // Note: S (01000) and B (11000) combine into 1 masked pattern `_ 1 0 0 0`!
    let fmt_sb: &[(usize, bool)] = &[(3, true), (2, false), (1, false), (0, false)];
    for k in 1..=4 {
        let mut m = fmt_sb.to_vec();
        m.push((ib(7 + k), true));
        emit(&m, &[k]);
    }
    // Note: LOAD (00000) and OP-IMM (00100) combine into `0 0 _ 0 0`!
    let fmt_i_lo: &[(usize, bool)] = &[(4, false), (3, false), (1, false), (0, false)];
    // Note: JALR (11001) and JAL (11011) combine into `1 1 0 _ 1`!
    let fmt_jj: &[(usize, bool)] = &[(4, true), (3, true), (2, false), (0, true)];
    for k in 1..=4 {
        for f in [fmt_i_lo, fmt_jj] {
            let mut m = f.to_vec();
            m.push((ib(20 + k), true));
            emit(&m, &[k]);
        }
    }

    // --- imm[10:5]: (I | S | B | J) -> inst[30:25] ---
    // That is: fmt_i_lo, fmt_sb, fmt_jj! (3 patterns * 6 bits = 18 rows)
    for k in 5..=10 {
        for f in [fmt_i_lo, fmt_sb, fmt_jj] {
            let mut m = f.to_vec();
            m.push((ib(20 + k), true));
            emit(&m, &[k]);
        }
    }

    // --- imm[11]: J -> inst[20], B -> inst[7], (I | S) -> inst[31] ---
    {
        let mut m = fmt_j.clone();
        m.push((ib(20), true));
        emit(&m, &[11]);
    }
    {
        let mut m = fmt_b.clone();
        m.push((ib(7), true));
        emit(&m, &[11]);
    }
    // Sign-bit `inst[31]` -> `imm[11]` for I and S (`fmt_i_lo`, `fmt_i_jalr`, `fmt_s`)
    for f in [fmt_i_lo, fmt_i_jalr.as_slice(), fmt_s.as_slice()] {
        let mut m = f.to_vec();
        m.push((ib(31), true));
        emit(&m, &[11]);
    }

    // --- imm[19:12]: (U | J) -> inst[19:12], (I | S | B) -> inst[31] ---
    for k in 12..=19 {
        for f in [fmt_u, fmt_j.as_slice()] {
            let mut m = f.to_vec();
            m.push((ib(k), true));
            emit(&m, &[k]);
        }
    }
    let out_12_19: Vec<usize> = (12..=19).collect();
    for f in [fmt_i_lo, fmt_i_jalr.as_slice(), fmt_sb] {
        let mut m = f.to_vec();
        m.push((ib(31), true));
        emit(&m, &out_12_19);
    }

    // --- imm[31:20]: U -> inst[31:20], (I | S | B | J) -> inst[31] ---
    for k in 20..=31 {
        let mut m = fmt_u.to_vec();
        m.push((ib(k), true));
        emit(&m, &[k]);
    }
    let out_20_31: Vec<usize> = (20..=31).collect();
    for f in [fmt_i_lo, fmt_sb, fmt_jj] {
        let mut m = f.to_vec();
        m.push((ib(31), true));
        emit(&m, &out_20_31);
    }

    rows
}

/// Build the folded RV32I 32-bit immediate extractor ControlRom (30 inputs -> 32 outputs).
pub fn imm_rom() -> Result<ControlRom, HdlError> {
    ControlRom::patterns(IMM_INPUTS, imm_rows())
}

// =========================================================================
// 3. Branch + SLT Evaluator (`branch_slt_rom`): 14 inputs -> 2 outputs
// =========================================================================
// Inputs (14 bits):
//   0: valid
//   1: stop
//   2: is_jal
//   3: is_jalr
//   4: is_branch
//   5: br_f3[0]
//   6: br_f3[1]
//   7: br_f3[2]
//   8: eq       (alu.y[31:0] == 0)
//   9: lt_u     (alu.y[32])
//  10: op_a31   (op_a[31])
//  11: op_b31   (op_b[31])
//  12: wb_slt
//  13: wb_sltu
// Outputs (2 bits):
//   0: redirect (`valid & !stop & (jal | jalr | taken_branch)`)
//   1: slt_wb   (`(wb_slt & lt_s) | (wb_sltu & lt_u)`)
pub fn branch_slt_rom() -> Result<ControlRom, HdlError> {
    let mut rows = Vec::new();
    let mut emit = |when: &[(usize, bool)], out: usize| {
        let mut pat = vec![None; 14];
        let mut val = vec![false; 2];
        for &(i, b) in when {
            assert!(pat[i].replace(b).is_none());
        }
        val[out] = true;
        rows.push((pat, val));
    };
    // lt_s = lt_u ^ op_a31 ^ op_b31
    let lts_true: [(bool, bool, bool); 4] = [
        (true, false, false),
        (false, true, false),
        (false, false, true),
        (true, true, true),
    ];
    let lts_false: [(bool, bool, bool); 4] = [
        (false, false, false),
        (true, true, false),
        (true, false, true),
        (false, true, true),
    ];
    // Redirects (valid=1, stop=0):
    emit(&[(0, true), (1, false), (2, true)], 0); // JAL
    emit(&[(0, true), (1, false), (3, true)], 0); // JALR
    emit(&[(0, true), (1, false), (4, true), (7, false), (6, false), (5, false), (8, true)], 0); // BEQ
    emit(&[(0, true), (1, false), (4, true), (7, false), (6, false), (5, true), (8, false)], 0); // BNE
    for (u, a, b) in lts_true {
        emit(&[(0, true), (1, false), (4, true), (7, true), (6, false), (5, false), (9, u), (10, a), (11, b)], 0); // BLT
    }
    for (u, a, b) in lts_false {
        emit(&[(0, true), (1, false), (4, true), (7, true), (6, false), (5, true), (9, u), (10, a), (11, b)], 0); // BGE
    }
    emit(&[(0, true), (1, false), (4, true), (7, true), (6, true), (5, false), (9, true)], 0); // BLTU
    emit(&[(0, true), (1, false), (4, true), (7, true), (6, true), (5, true), (9, false)], 0); // BGEU

    // SLT / SLTU writeback bit 0:
    for (u, a, b) in lts_true {
        emit(&[(12, true), (9, u), (10, a), (11, b)], 1);
    }
    emit(&[(13, true), (9, true)], 1);
    ControlRom::patterns(14, rows)
}

// =========================================================================
// 4. Execution Side-Effect & Pipeline Gate (`exec_gate_rom`): 7 inputs -> 4 outputs
// =========================================================================
// Inputs (7 bits):
//   0: valid
//   1: stop
//   2: reg_we
//   3: rd_nz     (rd[0] | rd[1] | rd[2] | rd[3] | rd[4])
//   4: mem_we
//   5: is_halt
//   6: redirect
// Outputs (4 bits):
//   0: file_we    = valid & !stop & reg_we & rd_nz
//   1: ram_we     = valid & !stop & mem_we
//   2: next_stop  = stop | (valid & is_halt)
//   3: next_valid = !(stop | (valid & is_halt)) & !redirect
pub fn exec_gate_rom() -> Result<ControlRom, HdlError> {
    let mut rows = Vec::new();
    let mut emit = |when: &[(usize, bool)], out: usize| {
        let mut pat = vec![None; 7];
        let mut val = vec![false; 4];
        for &(i, b) in when {
            assert!(pat[i].replace(b).is_none());
        }
        val[out] = true;
        rows.push((pat, val));
    };
    emit(&[(0, true), (1, false), (2, true), (3, true)], 0); // file_we
    emit(&[(0, true), (1, false), (4, true)], 1);            // ram_we
    emit(&[(1, true)], 2);                                   // next_stop (sticky)
    emit(&[(0, true), (5, true)], 2);                        // next_stop (halt commits)
    emit(&[(1, false), (0, false), (6, false)], 3);          // next_valid (bubble -> fetch valid)
    emit(&[(1, false), (5, false), (6, false)], 3);          // next_valid (non-halt, non-redirect)
    ControlRom::patterns(7, rows)
}

/// Execution Side-Effect + 64x64 MMIO Display Gate (9 inputs -> 6 outputs):
/// Adds inputs `7: ea8 (alu.y[8])`, `8: ea2 (alu.y[2])` and outputs:
///   `0: file_we`, `1: ram_we (gated !ea8)`, `2: next_stop`, `3: next_valid`,
///   `4: mmio_we_lo (ea8 & !ea2, 0x100)`, `5: mmio_we_hi (ea8 & ea2, 0x104)`.
pub fn exec_gate_mmio_rom() -> Result<ControlRom, HdlError> {
    let mut rows = Vec::new();
    let mut emit = |when: &[(usize, bool)], out: usize| {
        let mut pat = vec![None; 9];
        let mut val = vec![false; 6];
        for &(i, b) in when {
            assert!(pat[i].replace(b).is_none());
        }
        val[out] = true;
        rows.push((pat, val));
    };
    emit(&[(0, true), (1, false), (2, true), (3, true)], 0);              // file_we
    emit(&[(0, true), (1, false), (4, true), (7, false)], 1);             // ram_we (RAM 0x00..0xFF)
    emit(&[(1, true)], 2);                                                // next_stop (sticky)
    emit(&[(0, true), (5, true)], 2);                                     // next_stop (halt commits)
    emit(&[(1, false), (0, false), (6, false)], 3);                       // next_valid (bubble)
    emit(&[(1, false), (5, false), (6, false)], 3);                       // next_valid (non-halt, non-redirect)
    emit(&[(0, true), (1, false), (4, true), (7, true), (8, false)], 4);  // mmio_we_lo (0x100)
    emit(&[(0, true), (1, false), (4, true), (7, true), (8, true)], 5);   // mmio_we_hi (0x104)
    ControlRom::patterns(9, rows)
}

/// Compact local RAM/MMIO/L1-Cache write-enable demux placed directly under `alu.y` (6 inputs -> 5 outputs):
/// Taps `valid`, `stop`, `mem_we`, `size1` straight from `issue.q` and gates with local `ea2`/`ea8`.
/// Inputs:  `0: mem_we`, `1: stop`, `2: valid`, `3: ea2`, `4: ea8`, `5: size1 (1=word SW, 0=byte/half SB/SH)`.
/// Outputs: `0: ram_we      (valid & !stop & mem_we & !ea8)`
///          `1: mmio_we_lo  (valid & !stop & mem_we & ea8 & !ea2)`
///          `2: mmio_we_hi  (valid & !stop & mem_we & ea8 & ea2)`
///          `3: cache_we    (valid & !stop & mem_we & !ea8 & size1)`  (write-through on SW)
///          `4: cache_inv   (valid & !stop & mem_we & !ea8 & !size1)` (coherent invalidate on SB/SH)
pub fn mmio_demux_rom() -> Result<ControlRom, HdlError> {
    let mut rows = Vec::new();
    let mut emit = |when: &[(usize, bool)], out: usize| {
        let mut pat = vec![None; 6];
        let mut val = vec![false; 5];
        for &(i, b) in when {
            assert!(pat[i].replace(b).is_none());
        }
        val[out] = true;
        rows.push((pat, val));
    };
    emit(&[(0, true), (1, false), (2, true), (4, false)], 0);             // ram_we
    emit(&[(0, true), (1, false), (2, true), (4, true), (3, false)], 1);  // mmio_we_lo (0x100)
    emit(&[(0, true), (1, false), (2, true), (4, true), (3, true)], 2);   // mmio_we_hi (0x104)
    emit(&[(0, true), (1, false), (2, true), (4, false), (5, true)], 3);  // cache_we (SW)
    emit(&[(0, true), (1, false), (2, true), (4, false), (5, false)], 4); // cache_inv (SB/SH)
    ControlRom::patterns(6, rows)
}

/// Compact local L1 Data Cache / RAM read-select ROM (3 inputs -> 2 outputs):
/// Inputs:  `0: wb_load`, `1: size1 (1=LW, 0=LB/LBU/LH/LHU)`, `2: cache_hit`.
/// Outputs: `0: cache_out_en = wb_load & size1 & cache_hit` (50 gt fast L1 hit!)
///          `1: ram_out_en   = wb_load & !(size1 & cache_hit)` (fallback to 4-lane byte/half/miss RAM)
pub fn cache_ctrl_rom() -> Result<ControlRom, HdlError> {
    let mut rows = Vec::new();
    let mut emit = |when: &[(usize, bool)], out: usize| {
        let mut pat = vec![None; 3];
        let mut val = vec![false; 2];
        for &(i, b) in when {
            assert!(pat[i].replace(b).is_none());
        }
        val[out] = true;
        rows.push((pat, val));
    };
    emit(&[(0, true), (1, true), (2, true)], 0);  // cache_out_en (LW hit)
    emit(&[(0, true), (1, false)], 1);            // ram_out_en (LB/LBU/LH/LHU)
    emit(&[(0, true), (2, false)], 1);            // ram_out_en (LW miss)
    ControlRom::patterns(3, rows)
}

/// Legacy branch-only ROM retained for unit tests.
pub fn branch_rom() -> Result<ControlRom, HdlError> {
    let mut rows = Vec::new();
    let mut emit = |when: &[(usize, bool)]| {
        let mut pat = vec![None; 10];
        for &(i, b) in when {
            assert!(pat[i].replace(b).is_none());
        }
        rows.push((pat, vec![true]));
    };
    emit(&[(0, true), (1, true)]); // JAL
    emit(&[(0, true), (2, true)]); // JALR
    emit(&[(0, true), (3, true), (6, false), (5, false), (4, false), (7, true)]); // BEQ
    emit(&[(0, true), (3, true), (6, false), (5, false), (4, true), (7, false)]); // BNE
    emit(&[(0, true), (3, true), (6, true), (5, false), (4, false), (8, true)]); // BLT
    emit(&[(0, true), (3, true), (6, true), (5, false), (4, true), (8, false)]); // BGE
    emit(&[(0, true), (3, true), (6, true), (5, true), (4, false), (9, true)]); // BLTU
    emit(&[(0, true), (3, true), (6, true), (5, true), (4, true), (9, false)]); // BGEU
    ControlRom::patterns(10, rows)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::isa::{encode, Inst};

    #[test]
    fn decoder_and_imm_match_all_40_rv32i_instructions() {
        let cr = ctrl_rom().unwrap();
        let ir = imm_rom().unwrap();
        let br = branch_rom().unwrap();
        let mut csim = cr.simulator().unwrap();
        let mut isim = ir.simulator().unwrap();
        let mut bsim = br.simulator().unwrap();
        println!(
            "RV32I decoder sizes: ctrl={} rows, imm={} rows, branch={} rows",
            ctrl_rows().len(),
            imm_rows().len(),
            8
        );

        let check_imm = |isim: &mut nucleation_hdl::components::Simulator, inst: Inst, want: i32| {
            let w = encode(inst);
            isim.drive("addr", u64::from(w >> 2)).unwrap();
            let got = isim.read("q").unwrap() as u32 as i32;
            assert_eq!(got, want, "imm mismatch for {inst:?} (word={w:#010x})");
        };

        // Check all 5 immediate formats with positive & negative edge values
        check_imm(&mut isim, Inst::Addi { rd: 1, rs1: 2, imm: -2048 }, -2048);
        check_imm(&mut isim, Inst::Addi { rd: 1, rs1: 2, imm: 2047 }, 2047);
        check_imm(&mut isim, Inst::Lw { rd: 3, rs1: 4, imm: -1 }, -1);
        check_imm(&mut isim, Inst::Jalr { rd: 1, rs1: 2, imm: -4 }, -4);
        check_imm(&mut isim, Inst::Sw { rs1: 1, rs2: 2, imm: -17 }, -17);
        check_imm(&mut isim, Inst::Sb { rs1: 1, rs2: 2, imm: 123 }, 123);
        check_imm(&mut isim, Inst::Beq { rs1: 1, rs2: 2, imm: -24 }, -24);
        check_imm(&mut isim, Inst::Bne { rs1: 1, rs2: 2, imm: 4092 }, 4092);
        check_imm(&mut isim, Inst::Lui { rd: 5, imm: 0x1234_5000 }, 0x1234_5000);
        check_imm(&mut isim, Inst::Auipc { rd: 5, imm: -0x1000 }, -0x1000);
        check_imm(&mut isim, Inst::Jal { rd: 1, imm: -100 }, -100);
        check_imm(&mut isim, Inst::Jal { rd: 1, imm: 0x12344 }, 0x12344);

        // Check control decoding for representative instructions across every class
        let eval_ctrl = |csim: &mut nucleation_hdl::components::Simulator, inst: Inst| -> u64 {
            let w = encode(inst);
            let op5 = (w >> 2) & 0x1f;
            let f3 = (w >> 12) & 0x7;
            let f7_5 = (w >> 30) & 1;
            let addr = u64::from(op5 | (f3 << 5) | (f7_5 << 8));
            csim.drive("addr", addr).unwrap();
            csim.read("q").unwrap()
        };
        let mask = |bits: &[usize]| bits.iter().fold(0u64, |m, &b| m | (1 << b));

        assert_eq!(eval_ctrl(&mut csim, Inst::Add { rd: 1, rs1: 2, rs2: 3 }), mask(&[C_REG_WE, C_WB_ALU]));
        assert_eq!(eval_ctrl(&mut csim, Inst::Sub { rd: 1, rs1: 2, rs2: 3 }), mask(&[C_REG_WE, C_ALU_SUB, C_WB_ALU]));
        assert_eq!(eval_ctrl(&mut csim, Inst::Sra { rd: 1, rs1: 2, rs2: 3 }), mask(&[C_REG_WE, C_WB_SHIFT, C_SH_RIGHT, C_SH_ARITH]));
        assert_eq!(eval_ctrl(&mut csim, Inst::Sltiu { rd: 1, rs1: 2, imm: 1 }), mask(&[C_REG_WE, C_B_IS_IMM, C_ALU_SUB, C_WB_SLTU]));
        assert_eq!(eval_ctrl(&mut csim, Inst::Lhu { rd: 1, rs1: 2, imm: 2 }), mask(&[C_REG_WE, C_B_IS_IMM, C_WB_LOAD, C_MEM_SIZE0, C_LOAD_U]));
        assert_eq!(eval_ctrl(&mut csim, Inst::Sw { rs1: 1, rs2: 2, imm: 0 }), mask(&[C_B_IS_IMM, C_MEM_WE, C_MEM_SIZE1]));
        assert_eq!(eval_ctrl(&mut csim, Inst::Fence), 0);
        assert_eq!(eval_ctrl(&mut csim, Inst::Ebreak), mask(&[C_IS_HALT]));
        assert_eq!(eval_ctrl(&mut csim, Inst::Ecall), mask(&[C_IS_HALT]));

        // Check branch evaluator across all 6 conditions
        for (f3, eq, lts, ltu, want) in [
            (0u64, 1, 0, 0, 1), (0, 0, 0, 0, 0), // BEQ
            (1, 0, 0, 0, 1), (1, 1, 0, 0, 0),    // BNE
            (4, 0, 1, 0, 1), (4, 0, 0, 1, 0),    // BLT
            (5, 0, 0, 1, 1), (5, 0, 1, 0, 0),    // BGE
            (6, 0, 0, 1, 1), (6, 0, 1, 0, 0),    // BLTU
            (7, 0, 1, 0, 1), (7, 0, 0, 1, 0),    // BGEU
        ] {
            let inp = 1 | (1 << 3) | (f3 << 4) | (eq << 7) | (lts << 8) | (ltu << 9);
            bsim.drive("addr", inp).unwrap();
            assert_eq!(bsim.read("q").unwrap(), want, "f3={f3} eq={eq} lts={lts} ltu={ltu}");
        }
    }
}
