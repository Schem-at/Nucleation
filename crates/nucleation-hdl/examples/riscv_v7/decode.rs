//! Clean v7 3-stage pipelined RV32IM hardwired decoder and control ROMs.
//!
//! Replaces the 30->32 `imm_rom` of v6 with 5 one-hot immediate format selects
//! (`C_SEL_U..=C_SEL_S`) folded directly into `ctrl_v7_rom` (10 inputs -> 33 outputs)
//! to drive [`nucleation_hdl::InlineImmGen32`] inline on the Stage-1 instruction bus.
#![allow(dead_code)]

use nucleation_hdl::{ControlRom, HdlError};

pub type Product = (Vec<Option<bool>>, Vec<bool>);

// =========================================================================
// 1. RV32IM + InlineImmGen32 Decoder (`ctrl_v7_rom`): 10 inputs -> 33 outputs
// =========================================================================
// Inputs (10 bits):
//   0..5 : opcode[6:2] (inst[6:2])
//   5..8 : funct3[2:0] (inst[14:12])
//   8    : funct7[5]   (inst[30])
//   9    : funct7[0]   (inst[25])
pub const CTRL_V7_INPUTS: usize = 10;

// Execution control outputs (28 bits, 0..28 — latched into RF and EX pipeline registers):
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
pub const C_WB_MUL: usize = 27;
pub const CTRL_EX_OUTPUTS: usize = 28;

// Stage-1 one-hot immediate format selects for `InlineImmGen32` (5 bits, 28..33):
pub const C_SEL_U: usize = 28; // LUI, AUIPC
pub const C_SEL_J: usize = 29; // JAL
pub const C_SEL_I: usize = 30; // JALR, LOAD, OP-IMM
pub const C_SEL_B: usize = 31; // BRANCH
pub const C_SEL_S: usize = 32; // STORE
pub const CTRL_V7_OUTPUTS: usize = 33;

// Output bit indices for auxiliary v7 control ROMs:
pub const BR_OUT_REDIRECT: usize = 0;
pub const BR_OUT_SLT_WB: usize = 1;

pub const EG_OUT_FILE_WE: usize = 0;
pub const EG_OUT_NEXT_STOP: usize = 1;
pub const EG_OUT_NEXT_VALID_RF: usize = 2;
pub const EG_OUT_NEXT_VALID_EX: usize = 3;

pub const MMIO_OUT_RAM_WE: usize = 0;
pub const MMIO_OUT_DISP_WE_LO: usize = 1;
pub const MMIO_OUT_DISP_WE_HI: usize = 2;
pub const MMIO_OUT_CACHE_WE: usize = 3;
pub const MMIO_OUT_CACHE_INV: usize = 4;

pub const CACHE_OUT_L1_EN: usize = 0;
pub const CACHE_OUT_RAM_EN: usize = 1;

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

/// Product table for all 41 RV32IM instructions + 5 `InlineImmGen32` format selects
/// (10 inputs -> 33 outputs).
pub fn ctrl_v7_rows() -> Vec<Product> {
    let mut rows = Vec::new();
    let mut emit = |when: &[(usize, bool)], out: &[usize]| {
        let mut pat = vec![None; CTRL_V7_INPUTS];
        let mut val = vec![false; CTRL_V7_OUTPUTS];
        for &(i, b) in when {
            assert!(pat[i].replace(b).is_none());
        }
        for &o in out {
            val[o] = true;
        }
        rows.push((pat, val));
    };

    // LUI (0x37 -> op5 = 0b01101): ALU copy+logic passes B (imm_U)
    emit(
        &match_op5(0b01101),
        &[C_REG_WE, C_B_IS_IMM, C_ALU_COPY, C_ALU_LOGIC, C_WB_ALU, C_SEL_U],
    );

    // AUIPC (0x17 -> op5 = 0b00101): ALU add(PC, imm_U)
    emit(
        &match_op5(0b00101),
        &[C_REG_WE, C_A_IS_PC, C_B_IS_IMM, C_WB_ALU, C_SEL_U],
    );

    // JAL (0x6f -> op5 = 0b11011): rd = PC+4, target = PC + imm_J
    emit(
        &match_op5(0b11011),
        &[C_REG_WE, C_WB_LINK, C_IS_JAL, C_SEL_J],
    );

    // JALR (0x67 -> op5 = 0b11001): rd = PC+4, target = ALU add(rs1, imm_I) & ~1
    emit(
        &match_op5(0b11001),
        &[C_REG_WE, C_B_IS_IMM, C_WB_LINK, C_IS_JALR, C_SEL_I],
    );

    // BRANCH (0x63 -> op5 = 0b11000): ALU sub(rs1, rs2), pass funct3 to branch eval
    emit(&match_op5(0b11000), &[C_ALU_SUB, C_IS_BRANCH, C_SEL_B]);
    for b in 0..3 {
        let mut m = match_op5(0b11000);
        m.push((5 + b, true));
        emit(&m, &[C_BR_F3_0 + b]);
    }

    // LOAD (0x03 -> op5 = 0b00000): ALU add(rs1, imm_I), WB_LOAD, size = f3[1:0], load_u = f3[2]
    emit(&match_op5(0b00000), &[C_REG_WE, C_B_IS_IMM, C_WB_LOAD, C_SEL_I]);
    for (b, out) in [(0, C_MEM_SIZE0), (1, C_MEM_SIZE1), (2, C_LOAD_U)] {
        let mut m = match_op5(0b00000);
        m.push((5 + b, true));
        emit(&m, &[out]);
    }

    // STORE (0x23 -> op5 = 0b01000): ALU add(rs1, imm_S), MEM_WE, size = f3[1:0]
    emit(&match_op5(0b01000), &[C_B_IS_IMM, C_MEM_WE, C_SEL_S]);
    for (b, out) in [(0, C_MEM_SIZE0), (1, C_MEM_SIZE1)] {
        let mut m = match_op5(0b01000);
        m.push((5 + b, true));
        emit(&m, &[out]);
    }

    // OP-IMM (0x13 -> op5 = 0b00100): all I-format immediates assert C_SEL_I
    emit(&match_op5_f3(0b00100, 0), &[C_REG_WE, C_B_IS_IMM, C_WB_ALU, C_SEL_I]); // ADDI
    emit(&match_op5_f3(0b00100, 2), &[C_REG_WE, C_B_IS_IMM, C_ALU_SUB, C_WB_SLT, C_SEL_I]); // SLTI
    emit(&match_op5_f3(0b00100, 3), &[C_REG_WE, C_B_IS_IMM, C_ALU_SUB, C_WB_SLTU, C_SEL_I]); // SLTIU
    emit(&match_op5_f3(0b00100, 4), &[C_REG_WE, C_B_IS_IMM, C_ALU_LOGIC, C_WB_ALU, C_SEL_I]); // XORI
    emit(&match_op5_f3(0b00100, 6), &[C_REG_WE, C_B_IS_IMM, C_OR_EN, C_SEL_I]); // ORI
    emit(&match_op5_f3(0b00100, 7), &[C_REG_WE, C_B_IS_IMM, C_AND_EN, C_SEL_I]); // ANDI
    emit(&match_op5_f3(0b00100, 1), &[C_REG_WE, C_B_IS_IMM, C_WB_SHIFT, C_SEL_I]); // SLLI
    {
        let mut srli = match_op5_f3(0b00100, 5);
        srli.push((8, false));
        emit(&srli, &[C_REG_WE, C_B_IS_IMM, C_WB_SHIFT, C_SH_RIGHT, C_SEL_I]); // SRLI
        let mut srai = match_op5_f3(0b00100, 5);
        srai.push((8, true));
        emit(&srai, &[C_REG_WE, C_B_IS_IMM, C_WB_SHIFT, C_SH_RIGHT, C_SH_ARITH, C_SEL_I]); // SRAI
    }

    // OP (0x33 -> op5 = 0b01100): base RV32I requires funct7[0] (input 9) == 0
    {
        let mut add = match_op5_f3(0b01100, 0);
        add.push((8, false));
        add.push((9, false));
        emit(&add, &[C_REG_WE, C_WB_ALU]); // ADD

        let mut sub = match_op5_f3(0b01100, 0);
        sub.push((8, true));
        sub.push((9, false));
        emit(&sub, &[C_REG_WE, C_ALU_SUB, C_WB_ALU]); // SUB

        let mut mul = match_op5_f3(0b01100, 0);
        mul.push((8, false));
        mul.push((9, true));
        emit(&mul, &[C_REG_WE, C_WB_MUL]); // MUL (RV32M)
    }
    for (f3, out) in [
        (1, &[C_REG_WE, C_WB_SHIFT][..]),            // SLL
        (2, &[C_REG_WE, C_ALU_SUB, C_WB_SLT][..]),   // SLT
        (3, &[C_REG_WE, C_ALU_SUB, C_WB_SLTU][..]),  // SLTU
        (4, &[C_REG_WE, C_ALU_LOGIC, C_WB_ALU][..]), // XOR
        (6, &[C_REG_WE, C_OR_EN][..]),               // OR
        (7, &[C_REG_WE, C_AND_EN][..]),              // AND
    ] {
        let mut m = match_op5_f3(0b01100, f3);
        m.push((9, false));
        emit(&m, out);
    }
    {
        let mut srl = match_op5_f3(0b01100, 5);
        srl.push((8, false));
        srl.push((9, false));
        emit(&srl, &[C_REG_WE, C_WB_SHIFT, C_SH_RIGHT]); // SRL

        let mut sra = match_op5_f3(0b01100, 5);
        sra.push((8, true));
        sra.push((9, false));
        emit(&sra, &[C_REG_WE, C_WB_SHIFT, C_SH_RIGHT, C_SH_ARITH]); // SRA
    }

    // SYSTEM (0x73 -> op5 = 0b11100): ECALL / EBREAK -> HALT
    emit(&match_op5(0b11100), &[C_IS_HALT]);
    // FENCE (0x0f -> op5 = 0b00011): NOP (all control outputs 0)

    rows
}

/// Build the folded v7 RV32IM + `InlineImmGen32` control decoder `ControlRom`
/// (10 inputs -> 33 outputs).
pub fn ctrl_v7_rom() -> Result<ControlRom, HdlError> {
    ControlRom::patterns(CTRL_V7_INPUTS, ctrl_v7_rows())
}

// =========================================================================
// 2. Branch + SLT Evaluator (`branch_slt_rom`): 14 inputs -> 2 outputs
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
    emit(&[(0, true), (1, false), (2, true)], BR_OUT_REDIRECT); // JAL
    emit(&[(0, true), (1, false), (3, true)], BR_OUT_REDIRECT); // JALR
    emit(
        &[(0, true), (1, false), (4, true), (7, false), (6, false), (5, false), (8, true)],
        BR_OUT_REDIRECT,
    ); // BEQ
    emit(
        &[(0, true), (1, false), (4, true), (7, false), (6, false), (5, true), (8, false)],
        BR_OUT_REDIRECT,
    ); // BNE
    for (u, a, b) in lts_true {
        emit(
            &[
                (0, true),
                (1, false),
                (4, true),
                (7, true),
                (6, false),
                (5, false),
                (9, u),
                (10, a),
                (11, b),
            ],
            BR_OUT_REDIRECT,
        ); // BLT
    }
    for (u, a, b) in lts_false {
        emit(
            &[
                (0, true),
                (1, false),
                (4, true),
                (7, true),
                (6, false),
                (5, true),
                (9, u),
                (10, a),
                (11, b),
            ],
            BR_OUT_REDIRECT,
        ); // BGE
    }
    emit(
        &[(0, true), (1, false), (4, true), (7, true), (6, true), (5, false), (9, true)],
        BR_OUT_REDIRECT,
    ); // BLTU
    emit(
        &[(0, true), (1, false), (4, true), (7, true), (6, true), (5, true), (9, false)],
        BR_OUT_REDIRECT,
    ); // BGEU

    // SLT / SLTU writeback bit 0:
    for (u, a, b) in lts_true {
        emit(&[(12, true), (9, u), (10, a), (11, b)], BR_OUT_SLT_WB);
    }
    emit(&[(13, true), (9, true)], BR_OUT_SLT_WB);
    ControlRom::patterns(14, rows)
}

// =========================================================================
// 3. 3-Stage Pipeline Execution Gate (`exec_gate_v7_rom`): 7 inputs -> 4 outputs
// =========================================================================
// Inputs (7 bits):
//   0: valid_ex
//   1: stop_ex
//   2: reg_we_ex
//   3: rd_nz_ex     (rd_ex[0] | rd_ex[1] | rd_ex[2] | rd_ex[3] | rd_ex[4])
//   4: valid_rf
//   5: is_halt_ex
//   6: redirect_ex
// Outputs (4 bits):
//   0: file_we       = valid_ex & !stop_ex & reg_we_ex & rd_nz_ex (also drives REG_WE_WB)
//   1: next_stop     = stop_ex | (valid_ex & is_halt_ex)
//   2: next_valid_rf = !redirect_ex & !(stop_ex | (valid_ex & is_halt_ex))
//   3: next_valid_ex = valid_rf & !redirect_ex & !(stop_ex | (valid_ex & is_halt_ex))
pub fn exec_gate_v7_rom() -> Result<ControlRom, HdlError> {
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
    // 0: file_we (= reg_we_wb)
    emit(&[(0, true), (1, false), (2, true), (3, true)], EG_OUT_FILE_WE);
    // 1: next_stop
    emit(&[(1, true)], EG_OUT_NEXT_STOP);
    emit(&[(0, true), (5, true)], EG_OUT_NEXT_STOP);
    // 2: next_valid_rf = !redirect_ex & !stop_ex & (!valid_ex | !is_halt_ex)
    emit(&[(1, false), (0, false), (6, false)], EG_OUT_NEXT_VALID_RF);
    emit(&[(1, false), (5, false), (6, false)], EG_OUT_NEXT_VALID_RF);
    // 3: next_valid_ex = valid_rf & !redirect_ex & !stop_ex & (!valid_ex | !is_halt_ex)
    emit(&[(4, true), (1, false), (0, false), (6, false)], EG_OUT_NEXT_VALID_EX);
    emit(&[(4, true), (1, false), (5, false), (6, false)], EG_OUT_NEXT_VALID_EX);
    ControlRom::patterns(7, rows)
}

// =========================================================================
// 4. RAM / MmioBarrelDisplay64 / L1-Cache Write Demux (`mmio_demux_v7_rom`):
//    6 inputs -> 5 outputs
// =========================================================================
// Inputs (6 bits):
//   0: mem_we
//   1: stop
//   2: valid
//   3: ea8      (alu.y[8] — 0x100 top-32 hold write)
//   4: ea9      (alu.y[9] — 0x200 + 4*col random-access column write)
//   5: size1    (1 = word SW, 0 = byte/half SB/SH)
// Outputs (5 bits):
//   0: ram_we     = valid & !stop & mem_we & !ea8 & !ea9
//   1: disp_we_lo = valid & !stop & mem_we &  ea8 & !ea9
//   2: disp_we_hi = valid & !stop & mem_we &  ea9
//   3: cache_we   = valid & !stop & mem_we & !ea8 & !ea9 &  size1
//   4: cache_inv  = valid & !stop & mem_we & !ea8 & !ea9 & !size1
pub fn mmio_demux_v7_rom() -> Result<ControlRom, HdlError> {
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
    emit(&[(0, true), (1, false), (2, true), (3, false), (4, false)], MMIO_OUT_RAM_WE);
    emit(&[(0, true), (1, false), (2, true), (3, true), (4, false)], MMIO_OUT_DISP_WE_LO);
    emit(&[(0, true), (1, false), (2, true), (4, true)], MMIO_OUT_DISP_WE_HI);
    emit(
        &[(0, true), (1, false), (2, true), (3, false), (4, false), (5, true)],
        MMIO_OUT_CACHE_WE,
    );
    emit(
        &[(0, true), (1, false), (2, true), (3, false), (4, false), (5, false)],
        MMIO_OUT_CACHE_INV,
    );
    ControlRom::patterns(6, rows)
}

// =========================================================================
// 5. L1 Data Cache / RAM Read-Select ROM (`cache_ctrl_rom`): 3 inputs -> 2 outputs
// =========================================================================
// Inputs (3 bits):
//   0: wb_load
//   1: size1     (1 = LW, 0 = LB/LBU/LH/LHU)
//   2: cache_hit
// Outputs (2 bits):
//   0: cache_out_en = wb_load & size1 & cache_hit
//   1: ram_out_en   = wb_load & !(size1 & cache_hit)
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
    emit(&[(0, true), (1, true), (2, true)], CACHE_OUT_L1_EN);
    emit(&[(0, true), (1, false)], CACHE_OUT_RAM_EN);
    emit(&[(0, true), (2, false)], CACHE_OUT_RAM_EN);
    ControlRom::patterns(3, rows)
}

// =========================================================================
// 6. Pure-Rust Reference Evaluators (bit-exact match with hardware ROMs & InlineImmGen32)
// =========================================================================

/// Pack the 10 decoder input bits from a 32-bit RV32IM instruction word:
/// `0..5 = opcode[6:2]`, `5..8 = funct3[2:0]`, `8 = inst[30]`, `9 = inst[25]`.
#[inline]
pub fn ctrl_v7_addr(inst: u32) -> u16 {
    let op5 = (inst >> 2) & 0x1f;
    let f3 = (inst >> 12) & 0x7;
    let f7_5 = (inst >> 30) & 1;
    let f7_0 = (inst >> 25) & 1;
    (op5 | (f3 << 5) | (f7_5 << 8) | (f7_0 << 9)) as u16
}

/// Pure-Rust evaluation of `ctrl_v7_rom` (bit-exact across all 1024 10-bit inputs).
pub fn decode_v7_ctrl(inst: u32) -> u64 {
    let op5 = ((inst >> 2) & 0x1f) as u8;
    let f3 = ((inst >> 12) & 0x7) as u8;
    let f7_5 = ((inst >> 30) & 1) != 0;
    let f7_0 = ((inst >> 25) & 1) != 0;

    let mut out = 0u64;
    let mut set = |bit: usize| out |= 1u64 << bit;

    match op5 {
        // LUI
        0b01101 => {
            for b in [C_REG_WE, C_B_IS_IMM, C_ALU_COPY, C_ALU_LOGIC, C_WB_ALU, C_SEL_U] {
                set(b);
            }
        }
        // AUIPC
        0b00101 => {
            for b in [C_REG_WE, C_A_IS_PC, C_B_IS_IMM, C_WB_ALU, C_SEL_U] {
                set(b);
            }
        }
        // JAL
        0b11011 => {
            for b in [C_REG_WE, C_WB_LINK, C_IS_JAL, C_SEL_J] {
                set(b);
            }
        }
        // JALR
        0b11001 => {
            for b in [C_REG_WE, C_B_IS_IMM, C_WB_LINK, C_IS_JALR, C_SEL_I] {
                set(b);
            }
        }
        // BRANCH
        0b11000 => {
            for b in [C_ALU_SUB, C_IS_BRANCH, C_SEL_B] {
                set(b);
            }
            for b in 0..3 {
                if (f3 >> b) & 1 != 0 {
                    set(C_BR_F3_0 + b);
                }
            }
        }
        // LOAD
        0b00000 => {
            for b in [C_REG_WE, C_B_IS_IMM, C_WB_LOAD, C_SEL_I] {
                set(b);
            }
            if f3 & 1 != 0 {
                set(C_MEM_SIZE0);
            }
            if (f3 >> 1) & 1 != 0 {
                set(C_MEM_SIZE1);
            }
            if (f3 >> 2) & 1 != 0 {
                set(C_LOAD_U);
            }
        }
        // STORE
        0b01000 => {
            for b in [C_B_IS_IMM, C_MEM_WE, C_SEL_S] {
                set(b);
            }
            if f3 & 1 != 0 {
                set(C_MEM_SIZE0);
            }
            if (f3 >> 1) & 1 != 0 {
                set(C_MEM_SIZE1);
            }
        }
        // OP-IMM
        0b00100 => match f3 {
            0 => {
                for b in [C_REG_WE, C_B_IS_IMM, C_WB_ALU, C_SEL_I] {
                    set(b);
                }
            }
            1 => {
                for b in [C_REG_WE, C_B_IS_IMM, C_WB_SHIFT, C_SEL_I] {
                    set(b);
                }
            }
            2 => {
                for b in [C_REG_WE, C_B_IS_IMM, C_ALU_SUB, C_WB_SLT, C_SEL_I] {
                    set(b);
                }
            }
            3 => {
                for b in [C_REG_WE, C_B_IS_IMM, C_ALU_SUB, C_WB_SLTU, C_SEL_I] {
                    set(b);
                }
            }
            4 => {
                for b in [C_REG_WE, C_B_IS_IMM, C_ALU_LOGIC, C_WB_ALU, C_SEL_I] {
                    set(b);
                }
            }
            5 => {
                for b in [C_REG_WE, C_B_IS_IMM, C_WB_SHIFT, C_SH_RIGHT, C_SEL_I] {
                    set(b);
                }
                if f7_5 {
                    set(C_SH_ARITH);
                }
            }
            6 => {
                for b in [C_REG_WE, C_B_IS_IMM, C_OR_EN, C_SEL_I] {
                    set(b);
                }
            }
            7 => {
                for b in [C_REG_WE, C_B_IS_IMM, C_AND_EN, C_SEL_I] {
                    set(b);
                }
            }
            _ => unreachable!(),
        },
        // OP (RV32I + RV32M MUL)
        0b01100 => {
            if !f7_0 {
                match f3 {
                    0 => {
                        set(C_REG_WE);
                        set(C_WB_ALU);
                        if f7_5 {
                            set(C_ALU_SUB);
                        }
                    }
                    1 => {
                        set(C_REG_WE);
                        set(C_WB_SHIFT);
                    }
                    2 => {
                        set(C_REG_WE);
                        set(C_ALU_SUB);
                        set(C_WB_SLT);
                    }
                    3 => {
                        set(C_REG_WE);
                        set(C_ALU_SUB);
                        set(C_WB_SLTU);
                    }
                    4 => {
                        set(C_REG_WE);
                        set(C_ALU_LOGIC);
                        set(C_WB_ALU);
                    }
                    5 => {
                        set(C_REG_WE);
                        set(C_WB_SHIFT);
                        set(C_SH_RIGHT);
                        if f7_5 {
                            set(C_SH_ARITH);
                        }
                    }
                    6 => {
                        set(C_REG_WE);
                        set(C_OR_EN);
                    }
                    7 => {
                        set(C_REG_WE);
                        set(C_AND_EN);
                    }
                    _ => unreachable!(),
                }
            } else if f3 == 0 && !f7_5 {
                set(C_REG_WE);
                set(C_WB_MUL);
            }
        }
        // SYSTEM (ECALL / EBREAK -> HALT)
        0b11100 => set(C_IS_HALT),
        _ => {}
    }

    out
}

/// Pure-Rust bit-exact evaluator of [`nucleation_hdl::InlineImmGen32`] using the 5 format
/// select bits (`C_SEL_U..=C_SEL_S`) from `ctrl`.
pub fn eval_inline_imm(inst: u32, ctrl: u64) -> u32 {
    let sel_u = ((ctrl >> C_SEL_U) & 1) != 0;
    let sel_j = ((ctrl >> C_SEL_J) & 1) != 0;
    let sel_i = ((ctrl >> C_SEL_I) & 1) != 0;
    let sel_b = ((ctrl >> C_SEL_B) & 1) != 0;
    let sel_s = ((ctrl >> C_SEL_S) & 1) != 0;

    let bit = |k: u32| ((inst >> k) & 1) != 0;
    let sign = bit(31);
    let sel_ij = sel_i || sel_j;
    let sel_sb = sel_s || sel_b;
    let sel_is = sel_i || sel_s;
    let sel_uj = sel_u || sel_j;
    let sel_isb = sel_is || sel_b;
    let sel_isbj = sel_isb || sel_j;

    let mut imm = 0u32;
    for k in 0..32u32 {
        let v = match k {
            0 => (bit(20) && sel_i) || (bit(7) && sel_s),
            1..=4 => (bit(20 + k) && sel_ij) || (bit(7 + k) && sel_sb),
            5..=10 => bit(20 + k) && sel_isbj,
            11 => (bit(20) && sel_j) || (sign && sel_is) || (bit(7) && sel_b),
            12..=19 => (bit(k) && sel_uj) || (sign && sel_isb),
            20..=30 => (bit(k) && sel_u) || (sign && sel_isbj),
            31 => sign && (sel_isbj || sel_u),
            _ => unreachable!(),
        };
        if v {
            imm |= 1u32 << k;
        }
    }
    imm
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::isa::{encode, Inst};

    #[test]
    fn ctrl_v7_rom_matches_pure_rust_all_1024_inputs() {
        let rom = ctrl_v7_rom().unwrap();
        let mut sim = rom.simulator().unwrap();
        for addr in 0..1024u32 {
            let op5 = addr & 0x1f;
            let f3 = (addr >> 5) & 0x7;
            let f7_5 = (addr >> 8) & 1;
            let f7_0 = (addr >> 9) & 1;
            let inst = (op5 << 2) | (f3 << 12) | (f7_5 << 30) | (f7_0 << 25);
            sim.drive("addr", u64::from(addr)).unwrap();
            let hw = sim.read("q").unwrap();
            let sw = decode_v7_ctrl(inst);
            assert_eq!(
                hw, sw,
                "ctrl_v7_rom mismatch at addr={addr:#05x} (op5={op5:05b} f3={f3} f7_5={f7_5} f7_0={f7_0})"
            );
        }
    }

    #[test]
    fn inline_imm_and_ctrl_match_all_41_rv32im_instructions() {
        use Inst::*;
        let imm_cases: &[(Inst, i32)] = &[
            (Lui { rd: 5, imm: 0x1234_5000 }, 0x1234_5000),
            (Auipc { rd: 6, imm: -0x1000 }, -0x1000),
            (Jal { rd: 1, imm: -100 }, -100),
            (Jal { rd: 1, imm: 0x12344 }, 0x12344),
            (Jalr { rd: 1, rs1: 2, imm: -4 }, -4),
            (Beq { rs1: 3, rs2: 4, imm: -24 }, -24),
            (Bne { rs1: 3, rs2: 4, imm: 4092 }, 4092),
            (Blt { rs1: 5, rs2: 6, imm: -2048 }, -2048),
            (Bge { rs1: 5, rs2: 6, imm: 2046 }, 2046),
            (Bltu { rs1: 7, rs2: 8, imm: 24 }, 24),
            (Bgeu { rs1: 7, rs2: 8, imm: -24 }, -24),
            (Lb { rd: 9, rs1: 10, imm: -1 }, -1),
            (Lh { rd: 9, rs1: 10, imm: 2 }, 2),
            (Lw { rd: 9, rs1: 10, imm: -2048 }, -2048),
            (Lbu { rd: 9, rs1: 10, imm: 2047 }, 2047),
            (Lhu { rd: 9, rs1: 10, imm: 6 }, 6),
            (Sb { rs1: 10, rs2: 11, imm: 123 }, 123),
            (Sh { rs1: 10, rs2: 11, imm: -17 }, -17),
            (Sw { rs1: 10, rs2: 11, imm: -2048 }, -2048),
            (Addi { rd: 12, rs1: 13, imm: -2048 }, -2048),
            (Addi { rd: 12, rs1: 13, imm: 2047 }, 2047),
            (Slti { rd: 12, rs1: 13, imm: -1 }, -1),
            (Sltiu { rd: 12, rs1: 13, imm: 1 }, 1),
            (Xori { rd: 12, rs1: 13, imm: 0x555 }, 0x555),
            (Ori { rd: 12, rs1: 13, imm: -0x2aa }, -0x2aa),
            (Andi { rd: 12, rs1: 13, imm: 0xff }, 0xff),
            (Add { rd: 16, rs1: 17, rs2: 18 }, 0),
            (Sub { rd: 16, rs1: 17, rs2: 18 }, 0),
            (Mul { rd: 16, rs1: 17, rs2: 18 }, 0),
            (Fence, 0),
            (Ecall, 0),
            (Ebreak, 0),
        ];

        let hw_imm = nucleation_hdl::InlineImmGen32::new().build().unwrap();
        let mut hw_imm_sim = hw_imm.simulator().unwrap();

        for &(inst, want) in imm_cases {
            let w = encode(inst);
            let ctrl = decode_v7_ctrl(w);
            // At most one format select bit may be asserted
            let sel_count = (C_SEL_U..=C_SEL_S).filter(|&b| (ctrl >> b) & 1 != 0).count();
            assert!(sel_count <= 1, "multiple sel bits set for {inst:?}");
            let got = eval_inline_imm(w, ctrl) as i32;
            assert_eq!(got, want, "imm mismatch for {inst:?} ({w:#010x})");

            // Cross-check against the structural InlineImmGen32 component netlist
            hw_imm_sim.drive("inst", u64::from(w)).unwrap();
            hw_imm_sim.drive("sel_u", (ctrl >> C_SEL_U) & 1).unwrap();
            hw_imm_sim.drive("sel_j", (ctrl >> C_SEL_J) & 1).unwrap();
            hw_imm_sim.drive("sel_i", (ctrl >> C_SEL_I) & 1).unwrap();
            hw_imm_sim.drive("sel_b", (ctrl >> C_SEL_B) & 1).unwrap();
            hw_imm_sim.drive("sel_s", (ctrl >> C_SEL_S) & 1).unwrap();
            let hw_got = hw_imm_sim.read("imm").unwrap() as u32 as i32;
            assert_eq!(hw_got, want, "InlineImmGen32 mismatch for {inst:?} ({w:#010x})");
        }

        // Shift immediates: low 5 bits must match shamt
        for inst in [
            Slli { rd: 1, rs1: 2, shamt: 17 },
            Srli { rd: 1, rs1: 2, shamt: 31 },
            Srai { rd: 1, rs1: 2, shamt: 5 },
        ] {
            let w = encode(inst);
            let ctrl = decode_v7_ctrl(w);
            let imm = eval_inline_imm(w, ctrl);
            let want_shamt = match inst {
                Slli { shamt, .. } | Srli { shamt, .. } | Srai { shamt, .. } => u32::from(shamt),
                _ => unreachable!(),
            };
            assert_eq!(imm & 31, want_shamt, "shamt mismatch for {inst:?}");
        }

        // MUL vs ADD vs SUB control separation
        let mul_ctrl = decode_v7_ctrl(encode(Mul { rd: 1, rs1: 2, rs2: 3 }));
        assert_eq!(mul_ctrl, (1 << C_REG_WE) | (1 << C_WB_MUL));
        let add_ctrl = decode_v7_ctrl(encode(Add { rd: 1, rs1: 2, rs2: 3 }));
        assert_eq!(add_ctrl, (1 << C_REG_WE) | (1 << C_WB_ALU));
        let sub_ctrl = decode_v7_ctrl(encode(Sub { rd: 1, rs1: 2, rs2: 3 }));
        assert_eq!(sub_ctrl, (1 << C_REG_WE) | (1 << C_ALU_SUB) | (1 << C_WB_ALU));
    }

    #[test]
    fn aux_v7_roms_exhaustive_truth_tables() {
        // 1. exec_gate_v7_rom (7 -> 4)
        let eg_rom = exec_gate_v7_rom().unwrap();
        let mut eg = eg_rom.simulator().unwrap();
        for inp in 0..128u64 {
            eg.drive("addr", inp).unwrap();
            let got = eg.read("q").unwrap();
            let valid_ex = (inp & 1) != 0;
            let stop_ex = ((inp >> 1) & 1) != 0;
            let reg_we_ex = ((inp >> 2) & 1) != 0;
            let rd_nz_ex = ((inp >> 3) & 1) != 0;
            let valid_rf = ((inp >> 4) & 1) != 0;
            let is_halt_ex = ((inp >> 5) & 1) != 0;
            let redirect_ex = ((inp >> 6) & 1) != 0;

            let file_we = valid_ex && !stop_ex && reg_we_ex && rd_nz_ex;
            let next_stop = stop_ex || (valid_ex && is_halt_ex);
            let next_valid_rf = !redirect_ex && !next_stop;
            let next_valid_ex = valid_rf && !redirect_ex && !next_stop;
            let want = u64::from(file_we)
                | (u64::from(next_stop) << 1)
                | (u64::from(next_valid_rf) << 2)
                | (u64::from(next_valid_ex) << 3);
            assert_eq!(got, want, "exec_gate_v7_rom mismatch at inp={inp:#04x}");
        }

        // 2. mmio_demux_v7_rom (6 -> 5)
        let mm_rom = mmio_demux_v7_rom().unwrap();
        let mut mm = mm_rom.simulator().unwrap();
        for inp in 0..64u64 {
            mm.drive("addr", inp).unwrap();
            let got = mm.read("q").unwrap();
            let mem_we = (inp & 1) != 0;
            let stop = ((inp >> 1) & 1) != 0;
            let valid = ((inp >> 2) & 1) != 0;
            let ea8 = ((inp >> 3) & 1) != 0;
            let ea9 = ((inp >> 4) & 1) != 0;
            let size1 = ((inp >> 5) & 1) != 0;

            let act = valid && !stop && mem_we;
            let ram_we = act && !ea8 && !ea9;
            let disp_we_lo = act && ea8 && !ea9;
            let disp_we_hi = act && ea9;
            let cache_we = ram_we && size1;
            let cache_inv = ram_we && !size1;
            let want = u64::from(ram_we)
                | (u64::from(disp_we_lo) << 1)
                | (u64::from(disp_we_hi) << 2)
                | (u64::from(cache_we) << 3)
                | (u64::from(cache_inv) << 4);
            assert_eq!(got, want, "mmio_demux_v7_rom mismatch at inp={inp:#04x}");
        }

        // 3. cache_ctrl_rom (3 -> 2)
        let cc_rom = cache_ctrl_rom().unwrap();
        let mut cc = cc_rom.simulator().unwrap();
        for inp in 0..8u64 {
            cc.drive("addr", inp).unwrap();
            let got = cc.read("q").unwrap();
            let wb_load = (inp & 1) != 0;
            let size1 = ((inp >> 1) & 1) != 0;
            let hit = ((inp >> 2) & 1) != 0;
            let l1 = wb_load && size1 && hit;
            let ram = wb_load && !(size1 && hit);
            let want = u64::from(l1) | (u64::from(ram) << 1);
            assert_eq!(got, want, "cache_ctrl_rom mismatch at inp={inp:#03x}");
        }

        // 4. branch_slt_rom (14 -> 2) spot + full condition sweep
        let br_rom = branch_slt_rom().unwrap();
        let mut br = br_rom.simulator().unwrap();
        for f3 in 0..8u64 {
            for eq in 0..2u64 {
                for lt_u in 0..2u64 {
                    for a31 in 0..2u64 {
                        for b31 in 0..2u64 {
                            let lt_s = lt_u ^ a31 ^ b31;
                            let inp = 1
                                | (1 << 4)
                                | (f3 << 5)
                                | (eq << 8)
                                | (lt_u << 9)
                                | (a31 << 10)
                                | (b31 << 11)
                                | (1 << 12);
                            br.drive("addr", inp).unwrap();
                            let got = br.read("q").unwrap();
                            let want_redir = match f3 {
                                0 => eq == 1,
                                1 => eq == 0,
                                4 => lt_s == 1,
                                5 => lt_s == 0,
                                6 => lt_u == 1,
                                7 => lt_u == 0,
                                _ => false,
                            };
                            let want = u64::from(want_redir) | (lt_s << 1);
                            assert_eq!(
                                got, want,
                                "branch_slt_rom mismatch f3={f3} eq={eq} lt_u={lt_u} a31={a31} b31={b31}"
                            );
                        }
                    }
                }
            }
        }
    }
}
