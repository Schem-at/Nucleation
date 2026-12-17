//! Cycle-accurate 3-stage pipeline model (`IF+ID | RF | EX+MEM+WB`) for RV32IM v7.
//!
//! Mirrors the exact rising-edge register-transfer semantics of the v7 hardware:
//! - Stage 1 (`IF+ID`): fetches `rom[pc_if]`, evaluates `ctrl_v7_rom` + `InlineImmGen32`,
//!   and latches `pc_rf`, `pc_p4_rf`, `valid_rf`, `rs1_rf`, `rs2_rf`, `rd_rf`, `ctrl_rf`, `imm_rf`.
//! - Stage 2 (`RF`): reads `regs[rs1_rf]` and `regs[rs2_rf]` and latches `pc_ex`, `pc_p4_ex`,
//!   `valid_ex`, `rs1_ex`, `rs2_ex`, `rd_ex`, `ctrl_ex`, `ex_a`, `ex_b`, `ex_imm`.
//! - Stage 3 (`EX+MEM+WB`): forwards `wb_last` via `FwdMux32` when
//!   `reg_we_wb && rd_wb != 0 && rs == rd_wb`, executes ALU/shift/MUL/branch/RAM/MMIO,
//!   commits `regs[rd_ex]`, `ram`, and `MmioBarrelDisplay64` (`0x100` hold / `0x200+4*col`),
//!   latches `(wb_last, rd_wb, reg_we_wb)`, and performs 2-cycle flush on taken branches/jumps
//!   or sticky halt on `ECALL`/`EBREAK`.
#![allow(dead_code)]

use crate::decode::{
    decode_v7_ctrl, eval_inline_imm, CTRL_EX_OUTPUTS, C_ALU_COPY, C_ALU_LOGIC, C_ALU_SUB, C_AND_EN,
    C_A_IS_PC, C_BR_F3_0, C_B_IS_IMM, C_IS_BRANCH, C_IS_HALT, C_IS_JAL, C_IS_JALR, C_LOAD_U,
    C_MEM_SIZE0, C_MEM_SIZE1, C_MEM_WE, C_OR_EN, C_REG_WE, C_SH_ARITH, C_SH_RIGHT, C_WB_ALU,
    C_WB_LINK, C_WB_LOAD, C_WB_MUL, C_WB_SHIFT, C_WB_SLT, C_WB_SLTU,
};
use crate::isa::{self, RAM_BYTES, READOUT_ADDR, ROM_BYTES, ROM_WORDS};

/// Exact cycle-accurate 3-stage pipeline model (`IF+ID | RF | EX+MEM+WB`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PipeModel {
    // Architectural + MMIO state
    pub regs: [u32; 32],
    pub ram: [u8; RAM_BYTES],
    /// Holding register for top 32 display rows (`0x100` / `disp_we_lo`).
    pub disp_hold_top: u32,
    /// 64 random-access display columns (`bit 0` = top row `0`, `bit 63` = bottom row `63`).
    pub disp_cols: [u64; 64],
    /// Total random-access column writes (`disp_we_hi`) committed.
    pub disp_writes: usize,

    // Stage 1 (IF+ID) PC register (word address, `byte_pc >> 2`)
    pub pc_if: u8,

    // Stage 1 -> Stage 2 (`IF/RF`) pipeline registers
    pub pc_rf: u8,
    pub pc_p4_rf: u8,
    pub valid_rf: bool,
    pub rs1_rf: u8,
    pub rs2_rf: u8,
    pub rd_rf: u8,
    pub ctrl_rf: u64,
    pub imm_rf: u32,

    // Stage 2 -> Stage 3 (`RF/EX`) pipeline registers
    pub pc_ex: u8,
    pub pc_p4_ex: u8,
    pub valid_ex: bool,
    pub stop_ex: bool,
    pub rs1_ex: u8,
    pub rs2_ex: u8,
    pub rd_ex: u8,
    pub ctrl_ex: u64,
    pub ex_a: u32,
    pub ex_b: u32,
    pub ex_imm: u32,

    // Stage 3 -> Stage 3 (`WB -> EX`) forwarding latch
    pub wb_last: u32,
    pub rd_wb: u8,
    pub reg_we_wb: bool,

    // Telemetry counters
    pub cycles: usize,
    pub retired: usize,
    pub flushes: usize,
}

impl Default for PipeModel {
    fn default() -> Self {
        Self::new()
    }
}

impl PipeModel {
    /// Reset state matching hardware power-on (all registers and pipeline valids cleared).
    pub fn new() -> Self {
        Self {
            regs: [0; 32],
            ram: [0; RAM_BYTES],
            disp_hold_top: 0,
            disp_cols: [0; 64],
            disp_writes: 0,
            pc_if: 0,
            pc_rf: 0,
            pc_p4_rf: 0,
            valid_rf: false,
            rs1_rf: 0,
            rs2_rf: 0,
            rd_rf: 0,
            ctrl_rf: 0,
            imm_rf: 0,
            pc_ex: 0,
            pc_p4_ex: 0,
            valid_ex: false,
            stop_ex: false,
            rs1_ex: 0,
            rs2_ex: 0,
            rd_ex: 0,
            ctrl_ex: 0,
            ex_a: 0,
            ex_b: 0,
            ex_imm: 0,
            wb_last: 0,
            rd_wb: 0,
            reg_we_wb: false,
            cycles: 0,
            retired: 0,
            flushes: 0,
        }
    }

    /// True once `ECALL`/`EBREAK` has committed and latched sticky `stop_ex`.
    #[inline]
    pub fn halted(&self) -> bool {
        self.stop_ex
    }

    /// Read the 64-bit little-endian readout window at `RAM[0xF0..0xF7]`.
    pub fn readout(&self) -> [u32; 2] {
        [
            u32::from_le_bytes(self.ram[READOUT_ADDR..READOUT_ADDR + 4].try_into().unwrap()),
            u32::from_le_bytes(self.ram[READOUT_ADDR + 4..READOUT_ADDR + 8].try_into().unwrap()),
        ]
    }

    #[inline]
    fn ctrl_bit(&self, bit: usize) -> bool {
        ((self.ctrl_ex >> bit) & 1) != 0
    }

    #[inline]
    fn load_u8(&self, addr: u32) -> u8 {
        self.ram[(addr as usize) & (RAM_BYTES - 1)]
    }

    #[inline]
    fn store_u8(&mut self, addr: u32, val: u8) {
        self.ram[(addr as usize) & (RAM_BYTES - 1)] = val;
    }

    /// Advance the 3-stage pipeline by one rising clock edge.
    pub fn step_cycle(&mut self, rom: &[u32]) {
        // =====================================================================
        // Combinational Stage 1 (IF+ID): ROM lookup + ctrl_v7_rom + InlineImmGen32
        // =====================================================================
        let inst_if = rom.get(self.pc_if as usize).copied().unwrap_or(0);
        let ctrl_if_full = decode_v7_ctrl(inst_if);
        let ctrl_if_ex = ctrl_if_full & ((1u64 << CTRL_EX_OUTPUTS) - 1);
        let imm_if = eval_inline_imm(inst_if, ctrl_if_full);
        let rs1_if = ((inst_if >> 15) & 0x1f) as u8;
        let rs2_if = ((inst_if >> 20) & 0x1f) as u8;
        let rd_if = ((inst_if >> 7) & 0x1f) as u8;
        let pc_p4_if = self.pc_if.wrapping_add(1);

        // =====================================================================
        // Combinational Stage 2 (RF): Register file read (x0 hardwired 0)
        // =====================================================================
        let rf_a = if self.rs1_rf == 0 { 0 } else { self.regs[self.rs1_rf as usize] };
        let rf_b = if self.rs2_rf == 0 { 0 } else { self.regs[self.rs2_rf as usize] };

        // =====================================================================
        // Combinational Stage 3 (EX+MEM+WB): FwdMux32 + Execute + Branch + Memory
        // =====================================================================
        let fwd_a = self.reg_we_wb && self.rd_wb != 0 && self.rs1_ex == self.rd_wb;
        let fwd_b = self.reg_we_wb && self.rd_wb != 0 && self.rs2_ex == self.rd_wb;
        let val_a = if fwd_a { self.wb_last } else { self.ex_a };
        let val_b = if fwd_b { self.wb_last } else { self.ex_b };

        let op_a = if self.ctrl_bit(C_A_IS_PC) {
            u32::from(self.pc_ex) << 2
        } else {
            val_a
        };
        let op_b = if self.ctrl_bit(C_B_IS_IMM) {
            self.ex_imm
        } else {
            val_b
        };

        // Primary 32-bit ALU (add / sub / xor / copy-B) + unsigned borrow `lt_u`
        let alu_sub = self.ctrl_bit(C_ALU_SUB);
        let alu_logic = self.ctrl_bit(C_ALU_LOGIC);
        let alu_copy = self.ctrl_bit(C_ALU_COPY);
        let (alu_y, lt_u) = if alu_logic {
            if alu_copy {
                (op_b, false)
            } else {
                (op_a ^ op_b, false)
            }
        } else if alu_sub {
            let (diff, borrow) = op_a.overflowing_sub(op_b);
            (diff, borrow)
        } else {
            (op_a.wrapping_add(op_b), false)
        };

        let eq = alu_y == 0;
        let op_a31 = (op_a >> 31) != 0;
        let op_b31 = (op_b >> 31) != 0;
        let lt_s = lt_u ^ op_a31 ^ op_b31;

        // Branch + SLT ROM (`branch_slt_rom`)
        let is_jal = self.ctrl_bit(C_IS_JAL);
        let is_jalr = self.ctrl_bit(C_IS_JALR);
        let is_branch = self.ctrl_bit(C_IS_BRANCH);
        let br_f3 = ((self.ctrl_ex >> C_BR_F3_0) & 0x7) as u8;
        let taken_branch = is_branch
            && match br_f3 {
                0 => eq,    // BEQ
                1 => !eq,   // BNE
                4 => lt_s,  // BLT
                5 => !lt_s, // BGE
                6 => lt_u,  // BLTU
                7 => !lt_u, // BGEU
                _ => false,
            };
        let redirect_ex = self.valid_ex && !self.stop_ex && (is_jal || is_jalr || taken_branch);
        let slt_wb = (self.ctrl_bit(C_WB_SLT) && lt_s) || (self.ctrl_bit(C_WB_SLTU) && lt_u);

        // Barrel shifter
        let shamt = op_b & 31;
        let sh_out = if self.ctrl_bit(C_SH_RIGHT) {
            if self.ctrl_bit(C_SH_ARITH) {
                ((op_a as i32) >> shamt) as u32
            } else {
                op_a >> shamt
            }
        } else {
            op_a << shamt
        };

        // 32x32 -> low-32 hardware multiplier
        let mul_out = op_a.wrapping_mul(op_b);

        // Data load read (L1 hit + RAM fallback are architecturally coherent)
        let ea = alu_y;
        let size0 = self.ctrl_bit(C_MEM_SIZE0);
        let size1 = self.ctrl_bit(C_MEM_SIZE1);
        let load_u = self.ctrl_bit(C_LOAD_U);
        let load_val = if size1 {
            let base = ea & !3;
            u32::from_le_bytes([
                self.load_u8(base),
                self.load_u8(base + 1),
                self.load_u8(base + 2),
                self.load_u8(base + 3),
            ])
        } else if size0 {
            let base = ea & !1;
            let lo = self.load_u8(base);
            let hi = self.load_u8(base + 1);
            if load_u {
                u32::from(u16::from_le_bytes([lo, hi]))
            } else {
                i16::from_le_bytes([lo, hi]) as i32 as u32
            }
        } else {
            let b = self.load_u8(ea);
            if load_u {
                u32::from(b)
            } else {
                b as i8 as i32 as u32
            }
        };

        // Writeback mux (wire-OR across mutually exclusive functional unit enables)
        let mut wb_val = 0u32;
        if self.ctrl_bit(C_WB_ALU) {
            wb_val |= alu_y;
        }
        if slt_wb {
            wb_val |= 1;
        }
        if self.ctrl_bit(C_AND_EN) {
            wb_val |= op_a & op_b;
        }
        if self.ctrl_bit(C_OR_EN) {
            wb_val |= op_a | op_b;
        }
        if self.ctrl_bit(C_WB_SHIFT) {
            wb_val |= sh_out;
        }
        if self.ctrl_bit(C_WB_LINK) {
            wb_val |= u32::from(self.pc_p4_ex) << 2;
        }
        if self.ctrl_bit(C_WB_LOAD) {
            wb_val |= load_val;
        }
        if self.ctrl_bit(C_WB_MUL) {
            wb_val |= mul_out;
        }

        // Execution gate (`exec_gate_v7_rom`)
        let reg_we_ex = self.ctrl_bit(C_REG_WE);
        let rd_nz_ex = self.rd_ex != 0;
        let is_halt_ex = self.ctrl_bit(C_IS_HALT);
        let file_we = self.valid_ex && !self.stop_ex && reg_we_ex && rd_nz_ex;
        let next_stop = self.stop_ex || (self.valid_ex && is_halt_ex);
        let next_valid_rf = !redirect_ex && !next_stop;
        let next_valid_ex = self.valid_rf && !redirect_ex && !next_stop;

        // RAM / MmioBarrelDisplay64 demux (`mmio_demux_v7_rom`)
        let mem_we = self.ctrl_bit(C_MEM_WE);
        let ea8 = ((ea >> 8) & 1) != 0;
        let ea9 = ((ea >> 9) & 1) != 0;
        let store_act = self.valid_ex && !self.stop_ex && mem_we;
        let ram_we = store_act && !ea8 && !ea9;
        let disp_we_lo = store_act && ea8 && !ea9;
        let disp_we_hi = store_act && ea9;

        // Next PC calculation (8-bit word PC)
        let target_pc = if is_jalr {
            ((alu_y >> 2) & 0xff) as u8
        } else {
            self.pc_ex.wrapping_add((self.ex_imm >> 2) as u8)
        };
        let next_pc_if = if redirect_ex { target_pc } else { pc_p4_if };

        // Telemetry before updating state
        if self.valid_ex && !self.stop_ex {
            self.retired += 1;
            if redirect_ex {
                self.flushes += 1;
            }
        }
        self.cycles += 1;

        // =====================================================================
        // Rising Clock Edge Commits (all state latches simultaneously)
        // =====================================================================
        if file_we {
            self.regs[self.rd_ex as usize] = wb_val;
        }
        if ram_we {
            if size1 {
                let base = ea & !3;
                for (i, b) in val_b.to_le_bytes().into_iter().enumerate() {
                    self.store_u8(base + i as u32, b);
                }
            } else if size0 {
                let base = ea & !1;
                let [lo, hi] = (val_b as u16).to_le_bytes();
                self.store_u8(base, lo);
                self.store_u8(base + 1, hi);
            } else {
                self.store_u8(ea, val_b as u8);
            }
        }
        if disp_we_lo {
            self.disp_hold_top = val_b;
        }
        if disp_we_hi {
            let col = ((ea >> 2) & 0x3f) as usize;
            self.disp_cols[col] = u64::from(self.disp_hold_top) | (u64::from(val_b) << 32);
            self.disp_writes += 1;
        }

        // WB -> EX forwarding latch
        self.wb_last = wb_val;
        self.rd_wb = self.rd_ex;
        self.reg_we_wb = file_we;

        // RF -> EX pipeline registers
        self.pc_ex = self.pc_rf;
        self.pc_p4_ex = self.pc_p4_rf;
        self.valid_ex = next_valid_ex;
        self.stop_ex = next_stop;
        self.rs1_ex = self.rs1_rf;
        self.rs2_ex = self.rs2_rf;
        self.rd_ex = self.rd_rf;
        self.ctrl_ex = self.ctrl_rf;
        self.ex_a = rf_a;
        self.ex_b = rf_b;
        self.ex_imm = self.imm_rf;

        // IF -> RF pipeline registers
        self.pc_rf = self.pc_if;
        self.pc_p4_rf = pc_p4_if;
        self.valid_rf = next_valid_rf;
        self.rs1_rf = rs1_if;
        self.rs2_rf = rs2_if;
        self.rd_rf = rd_if;
        self.ctrl_rf = ctrl_if_ex;
        self.imm_rf = imm_if;

        // IF PC register
        self.pc_if = next_pc_if;
    }

    /// Run until `stop_ex` asserts or fail if `max_cycles` is exceeded.
    pub fn run(&mut self, rom: &[u32], max_cycles: usize) -> Result<usize, String> {
        for _ in 0..max_cycles {
            self.step_cycle(rom);
            if self.stop_ex {
                return Ok(self.cycles);
            }
        }
        Err(format!(
            "v7 pipeline did not halt within {max_cycles} cycles (pc_if={:#x}, pc_ex={:#x})",
            u32::from(self.pc_if) << 2,
            u32::from(self.pc_ex) << 2
        ))
    }
}

/// Unpipelined architectural RV32IM + `MmioBarrelDisplay64` reference runner
/// built directly on [`isa::decode`] for bit-exact cross-checking against [`PipeModel`]
/// (including `0x100` / `0x200 + 4*col` random-access display columns).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ArchRef {
    pub pc: u32,
    pub regs: [u32; 32],
    pub ram: [u8; RAM_BYTES],
    pub disp_hold_top: u32,
    pub disp_cols: [u64; 64],
    pub disp_writes: usize,
    pub halted: bool,
    pub retired: usize,
    pub flushes: usize,
}

impl Default for ArchRef {
    fn default() -> Self {
        Self::new()
    }
}

impl ArchRef {
    pub fn new() -> Self {
        Self {
            pc: 0,
            regs: [0; 32],
            ram: [0; RAM_BYTES],
            disp_hold_top: 0,
            disp_cols: [0; 64],
            disp_writes: 0,
            halted: false,
            retired: 0,
            flushes: 0,
        }
    }

    pub fn readout(&self) -> [u32; 2] {
        [
            u32::from_le_bytes(self.ram[READOUT_ADDR..READOUT_ADDR + 4].try_into().unwrap()),
            u32::from_le_bytes(self.ram[READOUT_ADDR + 4..READOUT_ADDR + 8].try_into().unwrap()),
        ]
    }

    #[inline]
    fn write_reg(&mut self, rd: u8, val: u32) {
        if rd != 0 {
            self.regs[rd as usize] = val;
        }
    }

    #[inline]
    fn load_u8(&self, addr: u32) -> u8 {
        self.ram[(addr as usize) & (RAM_BYTES - 1)]
    }

    #[inline]
    fn store_u8(&mut self, addr: u32, val: u8) {
        self.ram[(addr as usize) & (RAM_BYTES - 1)] = val;
    }

    fn store_mem(&mut self, ea: u32, val: u32, size: u8) {
        let ea8 = ((ea >> 8) & 1) != 0;
        let ea9 = ((ea >> 9) & 1) != 0;
        if ea9 {
            let col = ((ea >> 2) & 0x3f) as usize;
            self.disp_cols[col] = u64::from(self.disp_hold_top) | (u64::from(val) << 32);
            self.disp_writes += 1;
        } else if ea8 {
            self.disp_hold_top = val;
        } else {
            match size {
                0 => self.store_u8(ea, val as u8),
                1 => {
                    let base = ea & !1;
                    let [lo, hi] = (val as u16).to_le_bytes();
                    self.store_u8(base, lo);
                    self.store_u8(base + 1, hi);
                }
                2 => {
                    let base = ea & !3;
                    for (i, b) in val.to_le_bytes().into_iter().enumerate() {
                        self.store_u8(base + i as u32, b);
                    }
                }
                _ => unreachable!(),
            }
        }
    }

    pub fn step(&mut self, rom: &[u32]) -> Result<(), String> {
        if self.halted {
            return Ok(());
        }
        let idx = ((self.pc >> 2) as usize) & (ROM_WORDS - 1);
        let word = rom.get(idx).copied().unwrap_or(0x0010_0073);
        let inst = isa::decode(word)?;
        let pc_p4 = self.pc.wrapping_add(4) & (ROM_BYTES - 1);
        let mut next_pc = pc_p4;
        let mut redirected = false;

        use isa::Inst::*;
        match inst {
            Lui { rd, imm } => self.write_reg(rd, imm as u32),
            Auipc { rd, imm } => self.write_reg(rd, self.pc.wrapping_add(imm as u32)),
            Jal { rd, imm } => {
                self.write_reg(rd, pc_p4);
                next_pc = self.pc.wrapping_add(imm as u32) & (ROM_BYTES - 1);
                redirected = true;
            }
            Jalr { rd, rs1, imm } => {
                let target = self.regs[rs1 as usize].wrapping_add(imm as u32) & !1;
                self.write_reg(rd, pc_p4);
                next_pc = target & (ROM_BYTES - 1);
                redirected = true;
            }
            Beq { rs1, rs2, imm } => {
                if self.regs[rs1 as usize] == self.regs[rs2 as usize] {
                    next_pc = self.pc.wrapping_add(imm as u32) & (ROM_BYTES - 1);
                    redirected = true;
                }
            }
            Bne { rs1, rs2, imm } => {
                if self.regs[rs1 as usize] != self.regs[rs2 as usize] {
                    next_pc = self.pc.wrapping_add(imm as u32) & (ROM_BYTES - 1);
                    redirected = true;
                }
            }
            Blt { rs1, rs2, imm } => {
                if (self.regs[rs1 as usize] as i32) < (self.regs[rs2 as usize] as i32) {
                    next_pc = self.pc.wrapping_add(imm as u32) & (ROM_BYTES - 1);
                    redirected = true;
                }
            }
            Bge { rs1, rs2, imm } => {
                if (self.regs[rs1 as usize] as i32) >= (self.regs[rs2 as usize] as i32) {
                    next_pc = self.pc.wrapping_add(imm as u32) & (ROM_BYTES - 1);
                    redirected = true;
                }
            }
            Bltu { rs1, rs2, imm } => {
                if self.regs[rs1 as usize] < self.regs[rs2 as usize] {
                    next_pc = self.pc.wrapping_add(imm as u32) & (ROM_BYTES - 1);
                    redirected = true;
                }
            }
            Bgeu { rs1, rs2, imm } => {
                if self.regs[rs1 as usize] >= self.regs[rs2 as usize] {
                    next_pc = self.pc.wrapping_add(imm as u32) & (ROM_BYTES - 1);
                    redirected = true;
                }
            }
            Lb { rd, rs1, imm } => {
                let addr = self.regs[rs1 as usize].wrapping_add(imm as u32);
                self.write_reg(rd, self.load_u8(addr) as i8 as i32 as u32);
            }
            Lbu { rd, rs1, imm } => {
                let addr = self.regs[rs1 as usize].wrapping_add(imm as u32);
                self.write_reg(rd, u32::from(self.load_u8(addr)));
            }
            Lh { rd, rs1, imm } => {
                let base = self.regs[rs1 as usize].wrapping_add(imm as u32) & !1;
                let v = i16::from_le_bytes([self.load_u8(base), self.load_u8(base + 1)]);
                self.write_reg(rd, v as i32 as u32);
            }
            Lhu { rd, rs1, imm } => {
                let base = self.regs[rs1 as usize].wrapping_add(imm as u32) & !1;
                let v = u16::from_le_bytes([self.load_u8(base), self.load_u8(base + 1)]);
                self.write_reg(rd, u32::from(v));
            }
            Lw { rd, rs1, imm } => {
                let base = self.regs[rs1 as usize].wrapping_add(imm as u32) & !3;
                let v = u32::from_le_bytes([
                    self.load_u8(base),
                    self.load_u8(base + 1),
                    self.load_u8(base + 2),
                    self.load_u8(base + 3),
                ]);
                self.write_reg(rd, v);
            }
            Sb { rs1, rs2, imm } => {
                let ea = self.regs[rs1 as usize].wrapping_add(imm as u32);
                self.store_mem(ea, self.regs[rs2 as usize], 0);
            }
            Sh { rs1, rs2, imm } => {
                let ea = self.regs[rs1 as usize].wrapping_add(imm as u32);
                self.store_mem(ea, self.regs[rs2 as usize], 1);
            }
            Sw { rs1, rs2, imm } => {
                let ea = self.regs[rs1 as usize].wrapping_add(imm as u32);
                self.store_mem(ea, self.regs[rs2 as usize], 2);
            }
            Addi { rd, rs1, imm } => {
                self.write_reg(rd, self.regs[rs1 as usize].wrapping_add(imm as u32));
            }
            Slti { rd, rs1, imm } => {
                self.write_reg(rd, u32::from((self.regs[rs1 as usize] as i32) < imm));
            }
            Sltiu { rd, rs1, imm } => {
                self.write_reg(rd, u32::from(self.regs[rs1 as usize] < imm as u32));
            }
            Xori { rd, rs1, imm } => self.write_reg(rd, self.regs[rs1 as usize] ^ imm as u32),
            Ori { rd, rs1, imm } => self.write_reg(rd, self.regs[rs1 as usize] | imm as u32),
            Andi { rd, rs1, imm } => self.write_reg(rd, self.regs[rs1 as usize] & imm as u32),
            Slli { rd, rs1, shamt } => self.write_reg(rd, self.regs[rs1 as usize] << (shamt & 31)),
            Srli { rd, rs1, shamt } => self.write_reg(rd, self.regs[rs1 as usize] >> (shamt & 31)),
            Srai { rd, rs1, shamt } => {
                self.write_reg(rd, ((self.regs[rs1 as usize] as i32) >> (shamt & 31)) as u32);
            }
            Add { rd, rs1, rs2 } => {
                self.write_reg(rd, self.regs[rs1 as usize].wrapping_add(self.regs[rs2 as usize]));
            }
            Sub { rd, rs1, rs2 } => {
                self.write_reg(rd, self.regs[rs1 as usize].wrapping_sub(self.regs[rs2 as usize]));
            }
            Sll { rd, rs1, rs2 } => {
                let s = self.regs[rs2 as usize] & 31;
                self.write_reg(rd, self.regs[rs1 as usize] << s);
            }
            Slt { rd, rs1, rs2 } => {
                let v = u32::from((self.regs[rs1 as usize] as i32) < (self.regs[rs2 as usize] as i32));
                self.write_reg(rd, v);
            }
            Sltu { rd, rs1, rs2 } => {
                let v = u32::from(self.regs[rs1 as usize] < self.regs[rs2 as usize]);
                self.write_reg(rd, v);
            }
            Xor { rd, rs1, rs2 } => {
                self.write_reg(rd, self.regs[rs1 as usize] ^ self.regs[rs2 as usize]);
            }
            Srl { rd, rs1, rs2 } => {
                let s = self.regs[rs2 as usize] & 31;
                self.write_reg(rd, self.regs[rs1 as usize] >> s);
            }
            Sra { rd, rs1, rs2 } => {
                let s = self.regs[rs2 as usize] & 31;
                self.write_reg(rd, ((self.regs[rs1 as usize] as i32) >> s) as u32);
            }
            Or { rd, rs1, rs2 } => {
                self.write_reg(rd, self.regs[rs1 as usize] | self.regs[rs2 as usize]);
            }
            And { rd, rs1, rs2 } => {
                self.write_reg(rd, self.regs[rs1 as usize] & self.regs[rs2 as usize]);
            }
            Mul { rd, rs1, rs2 } => {
                self.write_reg(rd, self.regs[rs1 as usize].wrapping_mul(self.regs[rs2 as usize]));
            }
            Fence => {}
            Ecall | Ebreak => {
                self.halted = true;
                self.retired += 1;
                return Ok(());
            }
        }

        self.pc = next_pc;
        self.retired += 1;
        if redirected {
            self.flushes += 1;
        }
        Ok(())
    }

    pub fn run(&mut self, rom: &[u32], limit: usize) -> Result<usize, String> {
        for _ in 0..limit {
            self.step(rom)?;
            if self.halted {
                return Ok(self.retired);
            }
        }
        Err(format!("ArchRef did not halt within {limit} instructions (pc={:#x})", self.pc))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::isa::{assemble, Machine};
    use crate::programs::{expected_readout, PROGRAMS};

    #[test]
    fn three_stage_pipeline_matches_architectural_reference_on_all_programs() {
        for &(name, src) in PROGRAMS {
            let rom = assemble(src).unwrap_or_else(|e| panic!("assemble {name} failed: {e}"));
            assert!(
                rom.len() <= ROM_WORDS,
                "{name} exceeds ROM_WORDS ({} > {ROM_WORDS})",
                rom.len()
            );

            // 1. Run cycle-accurate 3-stage pipeline model
            let mut pipe = PipeModel::new();
            let cycles = pipe
                .run(&rom, 20_000)
                .unwrap_or_else(|e| panic!("PipeModel {name} failed: {e}"));

            // 2. Run unpipelined architectural reference with MmioBarrelDisplay64 semantics
            let mut arch = ArchRef::new();
            arch.run(&rom, 20_000)
                .unwrap_or_else(|e| panic!("ArchRef {name} failed: {e}"));

            // 3. Bit-exact equivalence: registers, RAM, 64x64 display columns, counts
            assert_eq!(pipe.regs, arch.regs, "{name}: register file mismatch");
            assert_eq!(pipe.ram, arch.ram, "{name}: RAM mismatch");
            assert_eq!(pipe.disp_hold_top, arch.disp_hold_top, "{name}: disp_hold_top mismatch");
            assert_eq!(pipe.disp_cols, arch.disp_cols, "{name}: 64x64 display columns mismatch");
            assert_eq!(pipe.disp_writes, arch.disp_writes, "{name}: disp_writes mismatch");
            assert_eq!(pipe.retired, arch.retired, "{name}: retired count mismatch");
            assert_eq!(pipe.flushes, arch.flushes, "{name}: flush count mismatch");
            assert_eq!(
                cycles,
                pipe.retired + 2 * pipe.flushes + 2,
                "{name}: 3-stage cycle equation mismatch"
            );

            // 4. Check expected readout signature
            if let Some(want) = expected_readout(name) {
                assert_eq!(
                    pipe.readout(),
                    want,
                    "{name}: readout mismatch (got {:08x?}, want {:08x?})",
                    pipe.readout(),
                    want
                );
            }

            // 5. Cross-check directly against isa::Machine::run on all non-0x200-MMIO programs
            if name != "rv32im_barrel_mmio" {
                let mut isa_m = Machine::default();
                isa_m
                    .run(&rom, 20_000)
                    .unwrap_or_else(|e| panic!("isa::Machine {name} failed: {e}"));
                assert_eq!(pipe.regs, isa_m.regs, "{name}: regs mismatch vs isa::Machine");
                assert_eq!(pipe.ram, isa_m.mem, "{name}: RAM mismatch vs isa::Machine");
                assert_eq!(pipe.retired, isa_m.retired, "{name}: retired mismatch vs isa::Machine");
                assert_eq!(pipe.flushes, isa_m.flushes, "{name}: flushes mismatch vs isa::Machine");
            } else {
                // Verify exact random-access 64x64 barrel display state for rv32im_barrel_mmio
                assert_eq!(pipe.disp_writes, 5);
                assert_eq!(pipe.disp_cols[0], 0x5555_5555_AAAA_AAAA);
                assert_eq!(pipe.disp_cols[17], 0x0001_8000_8000_0001);
                assert_eq!(pipe.disp_cols[32], 0x0F0F_0F0F_F0F0_F0F0);
                assert_eq!(pipe.disp_cols[63], 0x9ABC_DEF0_1234_5678);
                for col in 0..64 {
                    if !matches!(col, 0 | 17 | 32 | 63) {
                        assert_eq!(pipe.disp_cols[col], 0, "unexpected write to column {col}");
                    }
                }
            }

            // 6. Verify sticky halt: extra clock edges after halt must not alter any state
            let snapshot_regs = pipe.regs;
            let snapshot_ram = pipe.ram;
            let snapshot_cols = pipe.disp_cols;
            for _ in 0..5 {
                pipe.step_cycle(&rom);
            }
            assert!(pipe.halted());
            assert_eq!(pipe.regs, snapshot_regs, "{name}: regs changed after halt");
            assert_eq!(pipe.ram, snapshot_ram, "{name}: RAM changed after halt");
            assert_eq!(pipe.disp_cols, snapshot_cols, "{name}: disp_cols changed after halt");
        }
    }
}
