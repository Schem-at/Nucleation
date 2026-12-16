//! Complete RV32I base instruction set: binary codec, assembler, and
//! cycle-accurate two-stage architectural reference model.
#![allow(dead_code)]

use std::collections::BTreeMap;

/// Number of 32-bit words in the fixed instruction ROM (1 KB = 256 words).
pub const ROM_WORDS: usize = 256;
/// Byte size of the instruction ROM address space.
pub const ROM_BYTES: u32 = (ROM_WORDS as u32) * 4;
/// Byte size of the data RAM address space (256 bytes = 64 words).
pub const RAM_BYTES: usize = 256;
/// Address of the 64-bit (two-word) redstone lamp readout window.
pub const READOUT_ADDR: usize = 0xf0;
/// MMIO address latching the top 32 pixels of a 64x64 display column (`we_lo`).
pub const MMIO_DISP_LO: u32 = 0x100;
/// MMIO address combining `disp_lo` + bottom 32 pixels and shifting the 64x64 display (`we_hi`).
pub const MMIO_DISP_HI: u32 = 0x104;

/// Decoded RV32I base instruction (all 40 unprivileged base instructions).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Inst {
    // U-type
    Lui { rd: u8, imm: i32 },
    Auipc { rd: u8, imm: i32 },
    // J-type
    Jal { rd: u8, imm: i32 },
    // I-type jump
    Jalr { rd: u8, rs1: u8, imm: i32 },
    // B-type branches
    Beq { rs1: u8, rs2: u8, imm: i32 },
    Bne { rs1: u8, rs2: u8, imm: i32 },
    Blt { rs1: u8, rs2: u8, imm: i32 },
    Bge { rs1: u8, rs2: u8, imm: i32 },
    Bltu { rs1: u8, rs2: u8, imm: i32 },
    Bgeu { rs1: u8, rs2: u8, imm: i32 },
    // I-type loads
    Lb { rd: u8, rs1: u8, imm: i32 },
    Lh { rd: u8, rs1: u8, imm: i32 },
    Lw { rd: u8, rs1: u8, imm: i32 },
    Lbu { rd: u8, rs1: u8, imm: i32 },
    Lhu { rd: u8, rs1: u8, imm: i32 },
    // S-type stores
    Sb { rs1: u8, rs2: u8, imm: i32 },
    Sh { rs1: u8, rs2: u8, imm: i32 },
    Sw { rs1: u8, rs2: u8, imm: i32 },
    // I-type ALU
    Addi { rd: u8, rs1: u8, imm: i32 },
    Slti { rd: u8, rs1: u8, imm: i32 },
    Sltiu { rd: u8, rs1: u8, imm: i32 },
    Xori { rd: u8, rs1: u8, imm: i32 },
    Ori { rd: u8, rs1: u8, imm: i32 },
    Andi { rd: u8, rs1: u8, imm: i32 },
    Slli { rd: u8, rs1: u8, shamt: u8 },
    Srli { rd: u8, rs1: u8, shamt: u8 },
    Srai { rd: u8, rs1: u8, shamt: u8 },
    // R-type ALU
    Add { rd: u8, rs1: u8, rs2: u8 },
    Sub { rd: u8, rs1: u8, rs2: u8 },
    Sll { rd: u8, rs1: u8, rs2: u8 },
    Slt { rd: u8, rs1: u8, rs2: u8 },
    Sltu { rd: u8, rs1: u8, rs2: u8 },
    Xor { rd: u8, rs1: u8, rs2: u8 },
    Srl { rd: u8, rs1: u8, rs2: u8 },
    Sra { rd: u8, rs1: u8, rs2: u8 },
    Or { rd: u8, rs1: u8, rs2: u8 },
    And { rd: u8, rs1: u8, rs2: u8 },
    // RV32M hardware multiply
    Mul { rd: u8, rs1: u8, rs2: u8 },
    // System / memory ordering
    Fence,
    Ecall,
    Ebreak,
}

#[inline]
fn sign_extend(val: u32, bits: u32) -> i32 {
    let shift = 32 - bits;
    ((val << shift) as i32) >> shift
}

/// Decode one 32-bit RV32I instruction word.
pub fn decode(word: u32) -> Result<Inst, String> {
    let opcode = word & 0x7f;
    let rd = ((word >> 7) & 0x1f) as u8;
    let funct3 = (word >> 12) & 0x7;
    let rs1 = ((word >> 15) & 0x1f) as u8;
    let rs2 = ((word >> 20) & 0x1f) as u8;
    let funct7 = (word >> 25) & 0x7f;

    let imm_i = sign_extend(word >> 20, 12);
    let imm_s = sign_extend(((word >> 25) << 5) | ((word >> 7) & 0x1f), 12);
    let imm_b = sign_extend(
        (((word >> 31) & 1) << 12)
            | (((word >> 7) & 1) << 11)
            | (((word >> 25) & 0x3f) << 5)
            | (((word >> 8) & 0xf) << 1),
        13,
    );
    let imm_u = (word & 0xffff_f000) as i32;
    let imm_j = sign_extend(
        (((word >> 31) & 1) << 20)
            | (((word >> 12) & 0xff) << 12)
            | (((word >> 20) & 1) << 11)
            | (((word >> 21) & 0x3ff) << 1),
        21,
    );

    use Inst::*;
    match opcode {
        0x37 => Ok(Lui { rd, imm: imm_u }),
        0x17 => Ok(Auipc { rd, imm: imm_u }),
        0x6f => Ok(Jal { rd, imm: imm_j }),
        0x67 => {
            if funct3 != 0 {
                return Err(format!("invalid JALR funct3={funct3} in {word:#010x}"));
            }
            Ok(Jalr { rd, rs1, imm: imm_i })
        }
        0x63 => match funct3 {
            0 => Ok(Beq { rs1, rs2, imm: imm_b }),
            1 => Ok(Bne { rs1, rs2, imm: imm_b }),
            4 => Ok(Blt { rs1, rs2, imm: imm_b }),
            5 => Ok(Bge { rs1, rs2, imm: imm_b }),
            6 => Ok(Bltu { rs1, rs2, imm: imm_b }),
            7 => Ok(Bgeu { rs1, rs2, imm: imm_b }),
            _ => Err(format!("invalid BRANCH funct3={funct3} in {word:#010x}")),
        },
        0x03 => match funct3 {
            0 => Ok(Lb { rd, rs1, imm: imm_i }),
            1 => Ok(Lh { rd, rs1, imm: imm_i }),
            2 => Ok(Lw { rd, rs1, imm: imm_i }),
            4 => Ok(Lbu { rd, rs1, imm: imm_i }),
            5 => Ok(Lhu { rd, rs1, imm: imm_i }),
            _ => Err(format!("invalid LOAD funct3={funct3} in {word:#010x}")),
        },
        0x23 => match funct3 {
            0 => Ok(Sb { rs1, rs2, imm: imm_s }),
            1 => Ok(Sh { rs1, rs2, imm: imm_s }),
            2 => Ok(Sw { rs1, rs2, imm: imm_s }),
            _ => Err(format!("invalid STORE funct3={funct3} in {word:#010x}")),
        },
        0x13 => match funct3 {
            0 => Ok(Addi { rd, rs1, imm: imm_i }),
            2 => Ok(Slti { rd, rs1, imm: imm_i }),
            3 => Ok(Sltiu { rd, rs1, imm: imm_i }),
            4 => Ok(Xori { rd, rs1, imm: imm_i }),
            6 => Ok(Ori { rd, rs1, imm: imm_i }),
            7 => Ok(Andi { rd, rs1, imm: imm_i }),
            1 if funct7 == 0x00 => Ok(Slli { rd, rs1, shamt: rs2 }),
            5 if funct7 == 0x00 => Ok(Srli { rd, rs1, shamt: rs2 }),
            5 if funct7 == 0x20 => Ok(Srai { rd, rs1, shamt: rs2 }),
            _ => Err(format!("invalid OP-IMM {word:#010x}")),
        },
        0x33 => match (funct3, funct7) {
            (0, 0x00) => Ok(Add { rd, rs1, rs2 }),
            (0, 0x20) => Ok(Sub { rd, rs1, rs2 }),
            (1, 0x00) => Ok(Sll { rd, rs1, rs2 }),
            (2, 0x00) => Ok(Slt { rd, rs1, rs2 }),
            (3, 0x00) => Ok(Sltu { rd, rs1, rs2 }),
            (4, 0x00) => Ok(Xor { rd, rs1, rs2 }),
            (5, 0x00) => Ok(Srl { rd, rs1, rs2 }),
            (5, 0x20) => Ok(Sra { rd, rs1, rs2 }),
            (6, 0x00) => Ok(Or { rd, rs1, rs2 }),
            (7, 0x00) => Ok(And { rd, rs1, rs2 }),
            (0, 0x01) => Ok(Mul { rd, rs1, rs2 }),
            _ => Err(format!("invalid OP {word:#010x}")),
        },
        0x0f if funct3 == 0 => Ok(Fence),
        0x73 if word == 0x0000_0073 => Ok(Ecall),
        0x73 if word == 0x0010_0073 => Ok(Ebreak),
        _ => Err(format!("unknown RV32I instruction {word:#010x}")),
    }
}

fn enc_r(opcode: u32, rd: u8, f3: u32, rs1: u8, rs2: u8, f7: u32) -> u32 {
    (f7 << 25)
        | (u32::from(rs2 & 31) << 20)
        | (u32::from(rs1 & 31) << 15)
        | (f3 << 12)
        | (u32::from(rd & 31) << 7)
        | opcode
}

fn enc_i(opcode: u32, rd: u8, f3: u32, rs1: u8, imm: i32) -> u32 {
    (((imm as u32) & 0xfff) << 20)
        | (u32::from(rs1 & 31) << 15)
        | (f3 << 12)
        | (u32::from(rd & 31) << 7)
        | opcode
}

fn enc_s(opcode: u32, f3: u32, rs1: u8, rs2: u8, imm: i32) -> u32 {
    let u = (imm as u32) & 0xfff;
    ((u >> 5) << 25)
        | (u32::from(rs2 & 31) << 20)
        | (u32::from(rs1 & 31) << 15)
        | (f3 << 12)
        | ((u & 0x1f) << 7)
        | opcode
}

fn enc_b(opcode: u32, f3: u32, rs1: u8, rs2: u8, imm: i32) -> u32 {
    let u = imm as u32;
    (((u >> 12) & 1) << 31)
        | (((u >> 5) & 0x3f) << 25)
        | (u32::from(rs2 & 31) << 20)
        | (u32::from(rs1 & 31) << 15)
        | (f3 << 12)
        | (((u >> 1) & 0xf) << 8)
        | (((u >> 11) & 1) << 7)
        | opcode
}

fn enc_u(opcode: u32, rd: u8, imm: i32) -> u32 {
    ((imm as u32) & 0xffff_f000) | (u32::from(rd & 31) << 7) | opcode
}

fn enc_j(opcode: u32, rd: u8, imm: i32) -> u32 {
    let u = imm as u32;
    (((u >> 20) & 1) << 31)
        | (((u >> 1) & 0x3ff) << 21)
        | (((u >> 11) & 1) << 20)
        | (((u >> 12) & 0xff) << 12)
        | (u32::from(rd & 31) << 7)
        | opcode
}

/// Encode one RV32I instruction into its standard 32-bit machine word.
pub fn encode(inst: Inst) -> u32 {
    use Inst::*;
    match inst {
        Lui { rd, imm } => enc_u(0x37, rd, imm),
        Auipc { rd, imm } => enc_u(0x17, rd, imm),
        Jal { rd, imm } => enc_j(0x6f, rd, imm),
        Jalr { rd, rs1, imm } => enc_i(0x67, rd, 0, rs1, imm),
        Beq { rs1, rs2, imm } => enc_b(0x63, 0, rs1, rs2, imm),
        Bne { rs1, rs2, imm } => enc_b(0x63, 1, rs1, rs2, imm),
        Blt { rs1, rs2, imm } => enc_b(0x63, 4, rs1, rs2, imm),
        Bge { rs1, rs2, imm } => enc_b(0x63, 5, rs1, rs2, imm),
        Bltu { rs1, rs2, imm } => enc_b(0x63, 6, rs1, rs2, imm),
        Bgeu { rs1, rs2, imm } => enc_b(0x63, 7, rs1, rs2, imm),
        Lb { rd, rs1, imm } => enc_i(0x03, rd, 0, rs1, imm),
        Lh { rd, rs1, imm } => enc_i(0x03, rd, 1, rs1, imm),
        Lw { rd, rs1, imm } => enc_i(0x03, rd, 2, rs1, imm),
        Lbu { rd, rs1, imm } => enc_i(0x03, rd, 4, rs1, imm),
        Lhu { rd, rs1, imm } => enc_i(0x03, rd, 5, rs1, imm),
        Sb { rs1, rs2, imm } => enc_s(0x23, 0, rs1, rs2, imm),
        Sh { rs1, rs2, imm } => enc_s(0x23, 1, rs1, rs2, imm),
        Sw { rs1, rs2, imm } => enc_s(0x23, 2, rs1, rs2, imm),
        Addi { rd, rs1, imm } => enc_i(0x13, rd, 0, rs1, imm),
        Slti { rd, rs1, imm } => enc_i(0x13, rd, 2, rs1, imm),
        Sltiu { rd, rs1, imm } => enc_i(0x13, rd, 3, rs1, imm),
        Xori { rd, rs1, imm } => enc_i(0x13, rd, 4, rs1, imm),
        Ori { rd, rs1, imm } => enc_i(0x13, rd, 6, rs1, imm),
        Andi { rd, rs1, imm } => enc_i(0x13, rd, 7, rs1, imm),
        Slli { rd, rs1, shamt } => enc_r(0x13, rd, 1, rs1, shamt & 31, 0x00),
        Srli { rd, rs1, shamt } => enc_r(0x13, rd, 5, rs1, shamt & 31, 0x00),
        Srai { rd, rs1, shamt } => enc_r(0x13, rd, 5, rs1, shamt & 31, 0x20),
        Add { rd, rs1, rs2 } => enc_r(0x33, rd, 0, rs1, rs2, 0x00),
        Sub { rd, rs1, rs2 } => enc_r(0x33, rd, 0, rs1, rs2, 0x20),
        Sll { rd, rs1, rs2 } => enc_r(0x33, rd, 1, rs1, rs2, 0x00),
        Slt { rd, rs1, rs2 } => enc_r(0x33, rd, 2, rs1, rs2, 0x00),
        Sltu { rd, rs1, rs2 } => enc_r(0x33, rd, 3, rs1, rs2, 0x00),
        Xor { rd, rs1, rs2 } => enc_r(0x33, rd, 4, rs1, rs2, 0x00),
        Srl { rd, rs1, rs2 } => enc_r(0x33, rd, 5, rs1, rs2, 0x00),
        Sra { rd, rs1, rs2 } => enc_r(0x33, rd, 5, rs1, rs2, 0x20),
        Or { rd, rs1, rs2 } => enc_r(0x33, rd, 6, rs1, rs2, 0x00),
        And { rd, rs1, rs2 } => enc_r(0x33, rd, 7, rs1, rs2, 0x00),
        Mul { rd, rs1, rs2 } => enc_r(0x33, rd, 0, rs1, rs2, 0x01),
        Fence => 0x0000_000f,
        Ecall => 0x0000_0073,
        Ebreak => 0x0010_0073,
    }
}

/// Architectural state of the RV32I processor.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Machine {
    /// Byte PC (always word-aligned, wraps modulo `ROM_BYTES`).
    pub pc: u32,
    /// 32 architectural registers (`regs[0]` is always 0).
    pub regs: [u32; 32],
    /// 256 bytes of byte-addressable RAM (wraps modulo `RAM_BYTES`).
    pub mem: [u8; RAM_BYTES],
    /// True after `ECALL` or `EBREAK` commits.
    pub halted: bool,
    /// Total retired instructions (including `ECALL`/`EBREAK`).
    pub retired: usize,
    /// Pipeline flushes (1 per taken branch, `JAL`, or `JALR`).
    pub flushes: usize,
    /// Latched top 32 rows (`MMIO_DISP_LO` = `0x100`) for the 64x64 MMIO display.
    pub disp_lo: u32,
    /// 64-pixel columns `(top_32, bot_32)` shifted onto the 64x64 MMIO display via `0x104`.
    pub disp_cols: Vec<[u32; 2]>,
}

impl Default for Machine {
    fn default() -> Self {
        Self {
            pc: 0,
            regs: [0; 32],
            mem: [0; RAM_BYTES],
            halted: false,
            retired: 0,
            flushes: 0,
            disp_lo: 0,
            disp_cols: Vec::new(),
        }
    }
}

impl Machine {
    /// Total two-stage pipelined clocks from reset through `HALT`.
    pub fn clocks(&self) -> usize {
        self.retired + self.flushes
    }

    /// Read the 64-bit little-endian readout at `0xF0..0xF7` as two 32-bit words.
    pub fn readout(&self) -> [u32; 2] {
        [
            u32::from_le_bytes(self.mem[READOUT_ADDR..READOUT_ADDR + 4].try_into().unwrap()),
            u32::from_le_bytes(
                self.mem[READOUT_ADDR + 4..READOUT_ADDR + 8]
                    .try_into()
                    .unwrap(),
            ),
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
        self.mem[(addr as usize) & (RAM_BYTES - 1)]
    }

    #[inline]
    fn store_u8(&mut self, addr: u32, val: u8) {
        self.mem[(addr as usize) & (RAM_BYTES - 1)] = val;
    }

    /// Execute one architectural instruction from `rom` (unused slots hold `EBREAK`).
    pub fn step(&mut self, rom: &[u32]) -> Result<(), String> {
        if self.halted {
            return Ok(());
        }
        let idx = ((self.pc >> 2) as usize) & (ROM_WORDS - 1);
        let word = rom.get(idx).copied().unwrap_or(0x0010_0073);
        let inst = decode(word)?;
        let pc_plus4 = self.pc.wrapping_add(4) & (ROM_BYTES - 1);
        let mut next_pc = pc_plus4;
        let mut redirected = false;

        use Inst::*;
        match inst {
            Lui { rd, imm } => self.write_reg(rd, imm as u32),
            Auipc { rd, imm } => self.write_reg(rd, self.pc.wrapping_add(imm as u32)),
            Jal { rd, imm } => {
                self.write_reg(rd, pc_plus4);
                next_pc = self.pc.wrapping_add(imm as u32) & (ROM_BYTES - 1);
                redirected = true;
            }
            Jalr { rd, rs1, imm } => {
                let target = (self.regs[rs1 as usize].wrapping_add(imm as u32)) & !1;
                self.write_reg(rd, pc_plus4);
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
                let lo = self.load_u8(base);
                let hi = self.load_u8(base + 1);
                let v = i16::from_le_bytes([lo, hi]);
                self.write_reg(rd, v as i32 as u32);
            }
            Lhu { rd, rs1, imm } => {
                let base = self.regs[rs1 as usize].wrapping_add(imm as u32) & !1;
                let lo = self.load_u8(base);
                let hi = self.load_u8(base + 1);
                let v = u16::from_le_bytes([lo, hi]);
                self.write_reg(rd, u32::from(v));
            }
            Lw { rd, rs1, imm } => {
                let base = self.regs[rs1 as usize].wrapping_add(imm as u32) & !3;
                let bytes = [
                    self.load_u8(base),
                    self.load_u8(base + 1),
                    self.load_u8(base + 2),
                    self.load_u8(base + 3),
                ];
                self.write_reg(rd, u32::from_le_bytes(bytes));
            }
            Sb { rs1, rs2, imm } => {
                let addr = self.regs[rs1 as usize].wrapping_add(imm as u32);
                self.store_u8(addr, self.regs[rs2 as usize] as u8);
            }
            Sh { rs1, rs2, imm } => {
                let base = self.regs[rs1 as usize].wrapping_add(imm as u32) & !1;
                let [lo, hi] = (self.regs[rs2 as usize] as u16).to_le_bytes();
                self.store_u8(base, lo);
                self.store_u8(base + 1, hi);
            }
            Sw { rs1, rs2, imm } => {
                let base = self.regs[rs1 as usize].wrapping_add(imm as u32) & !3;
                if (base & 0x100) != 0 {
                    let val = self.regs[rs2 as usize];
                    if (base & 4) == 0 {
                        self.disp_lo = val;
                    } else {
                        self.disp_cols.push([self.disp_lo, val]);
                    }
                } else {
                    let bytes = self.regs[rs2 as usize].to_le_bytes();
                    for (i, b) in bytes.into_iter().enumerate() {
                        self.store_u8(base + i as u32, b);
                    }
                }
            }
            Addi { rd, rs1, imm } => {
                self.write_reg(rd, self.regs[rs1 as usize].wrapping_add(imm as u32));
            }
            Slti { rd, rs1, imm } => {
                let v = u32::from((self.regs[rs1 as usize] as i32) < imm);
                self.write_reg(rd, v);
            }
            Sltiu { rd, rs1, imm } => {
                let v = u32::from(self.regs[rs1 as usize] < imm as u32);
                self.write_reg(rd, v);
            }
            Xori { rd, rs1, imm } => {
                self.write_reg(rd, self.regs[rs1 as usize] ^ imm as u32);
            }
            Ori { rd, rs1, imm } => {
                self.write_reg(rd, self.regs[rs1 as usize] | imm as u32);
            }
            Andi { rd, rs1, imm } => {
                self.write_reg(rd, self.regs[rs1 as usize] & imm as u32);
            }
            Slli { rd, rs1, shamt } => {
                self.write_reg(rd, self.regs[rs1 as usize] << (shamt & 31));
            }
            Srli { rd, rs1, shamt } => {
                self.write_reg(rd, self.regs[rs1 as usize] >> (shamt & 31));
            }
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

    /// Run until `ECALL`/`EBREAK` or fail if `limit` instructions are exceeded.
    pub fn run(&mut self, rom: &[u32], limit: usize) -> Result<usize, String> {
        for _ in 0..limit {
            self.step(rom)?;
            if self.halted {
                return Ok(self.retired);
            }
        }
        Err(format!("program did not halt within {limit} instructions (pc={:#x})", self.pc))
    }
}

fn parse_reg(tok: &str) -> Result<u8, String> {
    let t = tok.trim().to_ascii_lowercase();
    if let Some(n) = t.strip_prefix('x') {
        if let Ok(v) = n.parse::<u8>() {
            if v < 32 {
                return Ok(v);
            }
        }
    }
    let idx = match t.as_str() {
        "zero" => 0,
        "ra" => 1,
        "sp" => 2,
        "gp" => 3,
        "tp" => 4,
        "t0" => 5,
        "t1" => 6,
        "t2" => 7,
        "s0" | "fp" => 8,
        "s1" => 9,
        "a0" => 10,
        "a1" => 11,
        "a2" => 12,
        "a3" => 13,
        "a4" => 14,
        "a5" => 15,
        "a6" => 16,
        "a7" => 17,
        "s2" => 18,
        "s3" => 19,
        "s4" => 20,
        "s5" => 21,
        "s6" => 22,
        "s7" => 23,
        "s8" => 24,
        "s9" => 25,
        "s10" => 26,
        "s11" => 27,
        "t3" => 28,
        "t4" => 29,
        "t5" => 30,
        "t6" => 31,
        _ => return Err(format!("unknown register {tok:?}")),
    };
    Ok(idx)
}

fn parse_int(tok: &str) -> Result<i64, String> {
    let t = tok.trim();
    let (neg, rest) = if let Some(r) = t.strip_prefix('-') {
        (true, r)
    } else if let Some(r) = t.strip_prefix('+') {
        (false, r)
    } else {
        (false, t)
    };
    let mag = if let Some(h) = rest.strip_prefix("0x").or_else(|| rest.strip_prefix("0X")) {
        i64::from_str_radix(h, 16)
    } else if let Some(b) = rest.strip_prefix("0b").or_else(|| rest.strip_prefix("0B")) {
        i64::from_str_radix(b, 2)
    } else {
        rest.parse::<i64>()
    }
    .map_err(|_| format!("invalid integer literal {tok:?}"))?;
    Ok(if neg { -mag } else { mag })
}

fn parse_mem_op(tok: &str) -> Result<(i32, u8), String> {
    let t = tok.trim();
    let open = t.find('(').ok_or_else(|| format!("expected imm(rs1), got {tok:?}"))?;
    let close = t.rfind(')').ok_or_else(|| format!("expected imm(rs1), got {tok:?}"))?;
    let imm_str = t[..open].trim();
    let imm = if imm_str.is_empty() { 0 } else { parse_int(imm_str)? as i32 };
    let rs1 = parse_reg(&t[open + 1..close])?;
    Ok((imm, rs1))
}

fn check_range(v: i64, lo: i64, hi: i64, kind: &str) -> Result<i32, String> {
    if !(lo..=hi).contains(&v) {
        return Err(format!("{kind} {v} out of range {lo}..={hi}"));
    }
    Ok(v as i32)
}

/// Assemble RV32I source (with standard ABI register names and common
/// pseudo-instructions) into 32-bit machine words.
pub fn assemble(source: &str) -> Result<Vec<u32>, String> {
    // Pass 1: strip comments, expand multi-word pseudo-instructions (LI) and record labels.
    let mut labels = BTreeMap::<String, u32>::new();
    let mut expanded: Vec<(usize, u32, String)> = Vec::new();
    let mut pc: u32 = 0;

    for (line_idx, raw) in source.lines().enumerate() {
        let line_no = line_idx + 1;
        let no_comment = raw.split('#').next().unwrap().split(';').next().unwrap().trim();
        if no_comment.is_empty() {
            continue;
        }
        let mut rest = no_comment;
        while let Some((label, after)) = rest.split_once(':') {
            let lbl = label.trim();
            if lbl.is_empty() || lbl.contains(char::is_whitespace) {
                return Err(format!("line {line_no}: invalid label {lbl:?}"));
            }
            if labels.insert(lbl.to_string(), pc).is_some() {
                return Err(format!("line {line_no}: duplicate label {lbl:?}"));
            }
            rest = after.trim();
        }
        if rest.is_empty() {
            continue;
        }
        let (mnem, args_str) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
        if mnem.eq_ignore_ascii_case("li") {
            let args: Vec<_> = args_str.split(',').map(str::trim).collect();
            if args.len() != 2 {
                return Err(format!("line {line_no}: li expects rd, imm"));
            }
            let val = parse_int(args[1])? as i32;
            if (-2048..=2047).contains(&val) {
                expanded.push((line_no, pc, format!("addi {}, zero, {}", args[0], val)));
                pc += 4;
            } else {
                let lo = (val << 20) >> 20;
                let hi = val.wrapping_sub(lo);
                expanded.push((line_no, pc, format!("lui {}, {}", args[0], (hi as u32) >> 12)));
                pc += 4;
                if lo != 0 {
                    expanded.push((line_no, pc, format!("addi {}, {}, {}", args[0], args[0], lo)));
                    pc += 4;
                }
            }
        } else {
            expanded.push((line_no, pc, rest.to_string()));
            pc += 4;
        }
        if (pc / 4) as usize > ROM_WORDS {
            return Err(format!("line {line_no}: program exceeds {ROM_WORDS} words"));
        }
    }

    if expanded.is_empty() {
        return Err("empty RV32I program".into());
    }

    // Pass 2: resolve labels & encode every instruction.
    let mut words = Vec::with_capacity(expanded.len());
    for (line_no, cur_pc, text) in expanded {
        let (mnem, args_str) = text.split_once(char::is_whitespace).unwrap_or((&text, ""));
        let op = mnem.to_ascii_lowercase();
        let args: Vec<&str> = if args_str.trim().is_empty() {
            vec![]
        } else {
            args_str.split(',').map(str::trim).collect()
        };
        let resolve_rel = |tok: &str| -> Result<i32, String> {
            if let Some(&target) = labels.get(tok) {
                Ok(target as i32 - cur_pc as i32)
            } else {
                Ok(parse_int(tok)? as i32)
            }
        };

        use Inst::*;
        let inst = match op.as_str() {
            "nop" => Addi { rd: 0, rs1: 0, imm: 0 },
            "mv" => {
                if args.len() != 2 { return Err(format!("line {line_no}: mv rd, rs")); }
                Addi { rd: parse_reg(args[0])?, rs1: parse_reg(args[1])?, imm: 0 }
            }
            "not" => {
                if args.len() != 2 { return Err(format!("line {line_no}: not rd, rs")); }
                Xori { rd: parse_reg(args[0])?, rs1: parse_reg(args[1])?, imm: -1 }
            }
            "neg" => {
                if args.len() != 2 { return Err(format!("line {line_no}: neg rd, rs")); }
                Sub { rd: parse_reg(args[0])?, rs1: 0, rs2: parse_reg(args[1])? }
            }
            "seqz" => {
                if args.len() != 2 { return Err(format!("line {line_no}: seqz rd, rs")); }
                Sltiu { rd: parse_reg(args[0])?, rs1: parse_reg(args[1])?, imm: 1 }
            }
            "snez" => {
                if args.len() != 2 { return Err(format!("line {line_no}: snez rd, rs")); }
                Sltu { rd: parse_reg(args[0])?, rs1: 0, rs2: parse_reg(args[1])? }
            }
            "j" => {
                if args.len() != 1 { return Err(format!("line {line_no}: j target")); }
                Jal { rd: 0, imm: resolve_rel(args[0])? }
            }
            "jr" => {
                if args.len() != 1 { return Err(format!("line {line_no}: jr rs1")); }
                Jalr { rd: 0, rs1: parse_reg(args[0])?, imm: 0 }
            }
            "ret" => Jalr { rd: 0, rs1: 1, imm: 0 },
            "call" => {
                if args.len() != 1 { return Err(format!("line {line_no}: call target")); }
                Jal { rd: 1, imm: resolve_rel(args[0])? }
            }
            "beqz" => Beq { rs1: parse_reg(args[0])?, rs2: 0, imm: resolve_rel(args[1])? },
            "bnez" => Bne { rs1: parse_reg(args[0])?, rs2: 0, imm: resolve_rel(args[1])? },
            "blez" => Bge { rs1: 0, rs2: parse_reg(args[0])?, imm: resolve_rel(args[1])? },
            "bgez" => Bge { rs1: parse_reg(args[0])?, rs2: 0, imm: resolve_rel(args[1])? },
            "bltz" => Blt { rs1: parse_reg(args[0])?, rs2: 0, imm: resolve_rel(args[1])? },
            "bgtz" => Blt { rs1: 0, rs2: parse_reg(args[0])?, imm: resolve_rel(args[1])? },
            "bgt" => Blt { rs1: parse_reg(args[1])?, rs2: parse_reg(args[0])?, imm: resolve_rel(args[2])? },
            "ble" => Bge { rs1: parse_reg(args[1])?, rs2: parse_reg(args[0])?, imm: resolve_rel(args[2])? },
            "bgtu" => Bltu { rs1: parse_reg(args[1])?, rs2: parse_reg(args[0])?, imm: resolve_rel(args[2])? },
            "bleu" => Bgeu { rs1: parse_reg(args[1])?, rs2: parse_reg(args[0])?, imm: resolve_rel(args[2])? },
            "lui" => {
                let v = parse_int(args[1])?;
                let imm = if (0..=0xfffff).contains(&v) { (v as u32) << 12 } else { (v as u32) & 0xffff_f000 };
                Lui { rd: parse_reg(args[0])?, imm: imm as i32 }
            }
            "auipc" => {
                let v = parse_int(args[1])?;
                let imm = if (0..=0xfffff).contains(&v) { (v as u32) << 12 } else { (v as u32) & 0xffff_f000 };
                Auipc { rd: parse_reg(args[0])?, imm: imm as i32 }
            }
            "jal" => {
                if args.len() == 1 {
                    Jal { rd: 1, imm: resolve_rel(args[0])? }
                } else {
                    Jal { rd: parse_reg(args[0])?, imm: resolve_rel(args[1])? }
                }
            }
            "jalr" => {
                if args.len() == 1 {
                    Jalr { rd: 1, rs1: parse_reg(args[0])?, imm: 0 }
                } else if args.len() == 2 {
                    let (imm, rs1) = parse_mem_op(args[1])?;
                    Jalr { rd: parse_reg(args[0])?, rs1, imm: check_range(imm as i64, -2048, 2047, "jalr imm")? }
                } else {
                    Jalr {
                        rd: parse_reg(args[0])?,
                        rs1: parse_reg(args[1])?,
                        imm: check_range(parse_int(args[2])?, -2048, 2047, "jalr imm")?,
                    }
                }
            }
            "beq" => Beq { rs1: parse_reg(args[0])?, rs2: parse_reg(args[1])?, imm: resolve_rel(args[2])? },
            "bne" => Bne { rs1: parse_reg(args[0])?, rs2: parse_reg(args[1])?, imm: resolve_rel(args[2])? },
            "blt" => Blt { rs1: parse_reg(args[0])?, rs2: parse_reg(args[1])?, imm: resolve_rel(args[2])? },
            "bge" => Bge { rs1: parse_reg(args[0])?, rs2: parse_reg(args[1])?, imm: resolve_rel(args[2])? },
            "bltu" => Bltu { rs1: parse_reg(args[0])?, rs2: parse_reg(args[1])?, imm: resolve_rel(args[2])? },
            "bgeu" => Bgeu { rs1: parse_reg(args[0])?, rs2: parse_reg(args[1])?, imm: resolve_rel(args[2])? },
            "lb" | "lh" | "lw" | "lbu" | "lhu" => {
                let rd = parse_reg(args[0])?;
                let (imm, rs1) = parse_mem_op(args[1])?;
                let imm = check_range(imm as i64, -2048, 2047, "load offset")?;
                match op.as_str() {
                    "lb" => Lb { rd, rs1, imm },
                    "lh" => Lh { rd, rs1, imm },
                    "lw" => Lw { rd, rs1, imm },
                    "lbu" => Lbu { rd, rs1, imm },
                    _ => Lhu { rd, rs1, imm },
                }
            }
            "sb" | "sh" | "sw" => {
                let rs2 = parse_reg(args[0])?;
                let (imm, rs1) = parse_mem_op(args[1])?;
                let imm = check_range(imm as i64, -2048, 2047, "store offset")?;
                match op.as_str() {
                    "sb" => Sb { rs1, rs2, imm },
                    "sh" => Sh { rs1, rs2, imm },
                    _ => Sw { rs1, rs2, imm },
                }
            }
            "addi" => Addi { rd: parse_reg(args[0])?, rs1: parse_reg(args[1])?, imm: check_range(parse_int(args[2])?, -2048, 2047, "imm12")? },
            "slti" => Slti { rd: parse_reg(args[0])?, rs1: parse_reg(args[1])?, imm: check_range(parse_int(args[2])?, -2048, 2047, "imm12")? },
            "sltiu" => Sltiu { rd: parse_reg(args[0])?, rs1: parse_reg(args[1])?, imm: check_range(parse_int(args[2])?, -2048, 2047, "imm12")? },
            "xori" => Xori { rd: parse_reg(args[0])?, rs1: parse_reg(args[1])?, imm: check_range(parse_int(args[2])?, -2048, 2047, "imm12")? },
            "ori" => Ori { rd: parse_reg(args[0])?, rs1: parse_reg(args[1])?, imm: check_range(parse_int(args[2])?, -2048, 2047, "imm12")? },
            "andi" => Andi { rd: parse_reg(args[0])?, rs1: parse_reg(args[1])?, imm: check_range(parse_int(args[2])?, -2048, 2047, "imm12")? },
            "slli" => Slli { rd: parse_reg(args[0])?, rs1: parse_reg(args[1])?, shamt: check_range(parse_int(args[2])?, 0, 31, "shamt")? as u8 },
            "srli" => Srli { rd: parse_reg(args[0])?, rs1: parse_reg(args[1])?, shamt: check_range(parse_int(args[2])?, 0, 31, "shamt")? as u8 },
            "srai" => Srai { rd: parse_reg(args[0])?, rs1: parse_reg(args[1])?, shamt: check_range(parse_int(args[2])?, 0, 31, "shamt")? as u8 },
            "add" => Add { rd: parse_reg(args[0])?, rs1: parse_reg(args[1])?, rs2: parse_reg(args[2])? },
            "sub" => Sub { rd: parse_reg(args[0])?, rs1: parse_reg(args[1])?, rs2: parse_reg(args[2])? },
            "sll" => Sll { rd: parse_reg(args[0])?, rs1: parse_reg(args[1])?, rs2: parse_reg(args[2])? },
            "slt" => Slt { rd: parse_reg(args[0])?, rs1: parse_reg(args[1])?, rs2: parse_reg(args[2])? },
            "sltu" => Sltu { rd: parse_reg(args[0])?, rs1: parse_reg(args[1])?, rs2: parse_reg(args[2])? },
            "xor" => Xor { rd: parse_reg(args[0])?, rs1: parse_reg(args[1])?, rs2: parse_reg(args[2])? },
            "srl" => Srl { rd: parse_reg(args[0])?, rs1: parse_reg(args[1])?, rs2: parse_reg(args[2])? },
            "sra" => Sra { rd: parse_reg(args[0])?, rs1: parse_reg(args[1])?, rs2: parse_reg(args[2])? },
            "or" => Or { rd: parse_reg(args[0])?, rs1: parse_reg(args[1])?, rs2: parse_reg(args[2])? },
            "and" => And { rd: parse_reg(args[0])?, rs1: parse_reg(args[1])?, rs2: parse_reg(args[2])? },
            "mul" => Mul { rd: parse_reg(args[0])?, rs1: parse_reg(args[1])?, rs2: parse_reg(args[2])? },
            "fence" => Fence,
            "ecall" => Ecall,
            "ebreak" | "halt" => Ebreak,
            _ => return Err(format!("line {line_no}: unknown RV32I mnemonic {mnem:?}")),
        };
        words.push(encode(inst));
    }
    Ok(words)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_all_40_rv32i_instructions() {
        use Inst::*;
        let all = [
            Lui { rd: 5, imm: 0x1234_5000 },
            Auipc { rd: 6, imm: -0x1000 },
            Jal { rd: 1, imm: -16 },
            Jalr { rd: 1, rs1: 2, imm: -4 },
            Beq { rs1: 3, rs2: 4, imm: 12 },
            Bne { rs1: 3, rs2: 4, imm: -8 },
            Blt { rs1: 5, rs2: 6, imm: 20 },
            Bge { rs1: 5, rs2: 6, imm: -20 },
            Bltu { rs1: 7, rs2: 8, imm: 24 },
            Bgeu { rs1: 7, rs2: 8, imm: -24 },
            Lb { rd: 9, rs1: 10, imm: -1 },
            Lh { rd: 9, rs1: 10, imm: 2 },
            Lw { rd: 9, rs1: 10, imm: 4 },
            Lbu { rd: 9, rs1: 10, imm: 3 },
            Lhu { rd: 9, rs1: 10, imm: 6 },
            Sb { rs1: 10, rs2: 11, imm: -1 },
            Sh { rs1: 10, rs2: 11, imm: 2 },
            Sw { rs1: 10, rs2: 11, imm: 8 },
            Addi { rd: 12, rs1: 13, imm: -2048 },
            Slti { rd: 12, rs1: 13, imm: 2047 },
            Sltiu { rd: 12, rs1: 13, imm: -1 },
            Xori { rd: 12, rs1: 13, imm: 0x555 },
            Ori { rd: 12, rs1: 13, imm: 0x2aa },
            Andi { rd: 12, rs1: 13, imm: 0xff },
            Slli { rd: 14, rs1: 15, shamt: 17 },
            Srli { rd: 14, rs1: 15, shamt: 31 },
            Srai { rd: 14, rs1: 15, shamt: 5 },
            Add { rd: 16, rs1: 17, rs2: 18 },
            Sub { rd: 16, rs1: 17, rs2: 18 },
            Sll { rd: 16, rs1: 17, rs2: 18 },
            Slt { rd: 16, rs1: 17, rs2: 18 },
            Sltu { rd: 16, rs1: 17, rs2: 18 },
            Xor { rd: 16, rs1: 17, rs2: 18 },
            Srl { rd: 16, rs1: 17, rs2: 18 },
            Sra { rd: 16, rs1: 17, rs2: 18 },
            Or { rd: 16, rs1: 17, rs2: 18 },
            And { rd: 16, rs1: 17, rs2: 18 },
            Fence,
            Ecall,
            Ebreak,
        ];
        assert_eq!(all.len(), 40);
        for inst in all {
            let word = encode(inst);
            assert_eq!(decode(word).unwrap(), inst, "failed round trip for {inst:?}");
        }
    }
}
