//! Cycle-accurate RV32I-G "Teapot-1" Golden RTL Model (v1.1 — Firmware-Integrated).
//!
//! Implements the complete RV32I base integer ISA (all 37 instructions),
//! 32 × 32-bit GPRs (`x0..x31`), 4 KiB IMEM (`0x0000_0000..0x0000_0FFF`, 1,024 words),
//! 4 KiB DMEM (`0x0001_0000..0x0001_0FFF`, 1,024 words; also aliased at `0x1000_0000`),
//! and the unified Graphics & Fixed-Point Math MMIO coprocessor (`0x4000_0000..0x4000_17FF`)
//! matching `SPEC.md` v1.1 and `firmware/rvkit/platform.py` bit-for-bit.

use std::f64::consts::PI;

pub const IMEM_WORDS: usize = 1024;
pub const DMEM_WORDS: usize = 1024;
pub const IMEM_BASE: u32 = 0x0000_0000;
pub const DMEM_BASE: u32 = 0x0001_0000;
pub const DMEM_ALIAS_BASE: u32 = 0x1000_0000;
pub const MMIO_BASE: u32 = 0x4000_0000;

pub const FB_WIDTH: usize = 128;
pub const FB_HEIGHT: usize = 128;
pub const FB_PIXELS: usize = FB_WIDTH * FB_HEIGHT;

// Primary firmware-native Graphics MMIO offsets from MMIO_BASE (0x4000_0000)
pub const REG_FB_CLEAR: u32 = 0x00;
pub const REG_FB_SWAP: u32 = 0x04;
pub const REG_PLOT: u32 = 0x08;
pub const REG_DRAW_LINE: u32 = 0x0C;
pub const REG_GPU_STATUS: u32 = 0x10;
pub const REG_SIN_LUT_BASE: u32 = 0x1000;
pub const REG_COS_LUT_BASE: u32 = 0x1400;

// Extended status, color-aware drawing, & math coprocessor offsets
pub const REG_FB_INFO: u32 = 0x14;
pub const REG_FB_COLOR: u32 = 0x18;
pub const REG_FB_PLOT_COLOR: u32 = 0x1C;
pub const REG_TRIG_ANGLE: u32 = 0x20;
pub const REG_TRIG_SIN: u32 = 0x24;
pub const REG_TRIG_COS: u32 = 0x28;
pub const REG_TRIG_SINCOS: u32 = 0x2C;
pub const REG_MUL_A: u32 = 0x30;
pub const REG_MUL_B: u32 = 0x34;
pub const REG_MUL_LO: u32 = 0x38;
pub const REG_MUL_Q8: u32 = 0x3C;
pub const REG_CYCLE_LO: u32 = 0x40;
pub const REG_FRAME_COUNT: u32 = 0x44;
pub const REG_FB_LINE_COLOR: u32 = 0x48;

/// Decode a little-endian `.bin` ROM image into 32-bit RV32 words.
pub fn load_words_le(bytes: &[u8]) -> Vec<u32> {
    assert!(
        bytes.len().is_multiple_of(4),
        "ROM byte length {} is not a multiple of 4",
        bytes.len()
    );
    bytes
        .as_chunks::<4>()
        .0
        .iter()
        .map(|&c| u32::from_le_bytes(c))
        .collect()
}

/// Compute the exact Q8.8 fixed-point 256-entry sin LUT defined in `SPEC.md §4.2`.
pub fn build_sin_lut_q8() -> [i16; 256] {
    let mut lut = [0i16; 256];
    for (i, slot) in lut.iter_mut().enumerate() {
        let theta = 2.0 * PI * (i as f64) / 256.0;
        *slot = (256.0 * theta.sin()).round() as i16;
    }
    lut
}

/// Complete RV32I-G "Teapot-1" architectural & MMIO state.
#[derive(Clone)]
pub struct TeapotCpu {
    pub pc: u32,
    pub regs: [u32; 32],
    pub halted: bool,
    pub imem: Vec<u32>,
    pub dmem: Vec<u32>,
    // Graphics & Math MMIO state
    pub fb_x0: i32,
    pub fb_y0: i32,
    pub fb_x1: i32,
    pub fb_y1: i32,
    pub fb_color: u8,
    pub front_buf_idx: u8,
    pub back_buf: Vec<bool>,
    pub front_buf: Vec<bool>,
    pub trig_angle: u8,
    pub sin_lut: [i16; 256],
    pub mul_a: i32,
    pub mul_b: i32,
    pub cycle_count: u64,
    pub instr_retired: u64,
    pub gpu_pixel_cycles: u64,
    pub frame_count: u32,
}

impl Default for TeapotCpu {
    fn default() -> Self {
        Self::new()
    }
}

impl TeapotCpu {
    pub fn new() -> Self {
        Self {
            pc: 0,
            regs: [0; 32],
            halted: false,
            imem: vec![0; IMEM_WORDS],
            dmem: vec![0; DMEM_WORDS],
            fb_x0: 0,
            fb_y0: 0,
            fb_x1: 0,
            fb_y1: 0,
            fb_color: 1,
            front_buf_idx: 0,
            back_buf: vec![false; FB_PIXELS],
            front_buf: vec![false; FB_PIXELS],
            trig_angle: 0,
            sin_lut: build_sin_lut_q8(),
            mul_a: 0,
            mul_b: 0,
            cycle_count: 0,
            instr_retired: 0,
            gpu_pixel_cycles: 0,
            frame_count: 0,
        }
    }

    pub fn load_imem(&mut self, words: &[u32]) {
        let n = words.len().min(IMEM_WORDS);
        self.imem[..n].copy_from_slice(&words[..n]);
    }

    pub fn load_dmem(&mut self, words: &[u32]) {
        let n = words.len().min(DMEM_WORDS);
        self.dmem[..n].copy_from_slice(&words[..n]);
    }

    pub fn reset(&mut self) {
        self.pc = 0;
        self.regs = [0; 32];
        self.halted = false;
        self.fb_x0 = 0;
        self.fb_y0 = 0;
        self.fb_x1 = 0;
        self.fb_y1 = 0;
        self.fb_color = 1;
        self.front_buf_idx = 0;
        self.back_buf.fill(false);
        self.front_buf.fill(false);
        self.trig_angle = 0;
        self.mul_a = 0;
        self.mul_b = 0;
        self.cycle_count = 0;
        self.instr_retired = 0;
        self.gpu_pixel_cycles = 0;
        self.frame_count = 0;
    }

    #[inline]
    pub fn front_pixel(&self, x: usize, y: usize) -> bool {
        self.front_buf[y * FB_WIDTH + x]
    }

    #[inline]
    pub fn back_pixel(&self, x: usize, y: usize) -> bool {
        self.back_buf[y * FB_WIDTH + x]
    }

    pub fn front_lit_count(&self) -> usize {
        self.front_buf.iter().filter(|&&b| b).count()
    }

    #[inline]
    fn plot_back(&mut self, x: i32, y: i32, color: bool) {
        if (0..FB_WIDTH as i32).contains(&x) && (0..FB_HEIGHT as i32).contains(&y) {
            self.back_buf[(y as usize) * FB_WIDTH + (x as usize)] = color;
        }
    }

    /// Hardware Bresenham rasterizer matching `SPEC.md §4.1` and `firmware/rvkit/platform.py` bit-for-bit.
    fn exec_draw_line_with_color(&mut self, color: bool) {
        let mut x0 = self.fb_x0;
        let mut y0 = self.fb_y0;
        let x1 = self.fb_x1;
        let y1 = self.fb_y1;
        let dx = (x1 - x0).abs();
        let sx = if x0 < x1 { 1 } else { -1 };
        let dy = -(y1 - y0).abs();
        let sy = if y0 < y1 { 1 } else { -1 };
        let mut err = dx + dy;
        for _ in 0..512 {
            self.plot_back(x0, y0, color);
            self.gpu_pixel_cycles += 1;
            if x0 == x1 && y0 == y1 {
                break;
            }
            let e2 = err.saturating_mul(2);
            if e2 >= dy {
                err += dy;
                x0 += sx;
            }
            if e2 <= dx {
                err += dx;
                y0 += sy;
            }
        }
    }

    #[inline]
    fn dmem_word_index(addr: u32) -> Option<usize> {
        let size_bytes = (DMEM_WORDS as u32) * 4;
        if (DMEM_BASE..DMEM_BASE + size_bytes).contains(&addr) {
            Some(((addr - DMEM_BASE) >> 2) as usize)
        } else if (DMEM_ALIAS_BASE..DMEM_ALIAS_BASE + size_bytes).contains(&addr) {
            Some(((addr - DMEM_ALIAS_BASE) >> 2) as usize)
        } else {
            None
        }
    }

    fn read_word_mem(&self, addr: u32) -> u32 {
        if addr < IMEM_BASE + (IMEM_WORDS as u32) * 4 {
            let w = ((addr - IMEM_BASE) >> 2) as usize;
            self.imem[w]
        } else if let Some(w) = Self::dmem_word_index(addr) {
            self.dmem[w]
        } else if (MMIO_BASE..MMIO_BASE + 0x2000).contains(&addr) {
            self.read_mmio(addr - MMIO_BASE)
        } else {
            0
        }
    }

    fn read_byte(&self, addr: u32) -> u8 {
        let word = self.read_word_mem(addr & !3);
        let shift = (addr & 3) * 8;
        ((word >> shift) & 0xFF) as u8
    }

    fn read_half(&self, addr: u32) -> u16 {
        let lo = u16::from(self.read_byte(addr));
        let hi = u16::from(self.read_byte(addr.wrapping_add(1)));
        lo | (hi << 8)
    }

    fn read_word(&self, addr: u32) -> u32 {
        if (addr & 3) == 0 {
            self.read_word_mem(addr)
        } else {
            let b0 = u32::from(self.read_byte(addr));
            let b1 = u32::from(self.read_byte(addr.wrapping_add(1)));
            let b2 = u32::from(self.read_byte(addr.wrapping_add(2)));
            let b3 = u32::from(self.read_byte(addr.wrapping_add(3)));
            b0 | (b1 << 8) | (b2 << 16) | (b3 << 24)
        }
    }

    fn write_byte(&mut self, addr: u32, val: u8) {
        if let Some(w) = Self::dmem_word_index(addr) {
            let shift = (addr & 3) * 8;
            let mask = !(0xFFu32 << shift);
            self.dmem[w] = (self.dmem[w] & mask) | (u32::from(val) << shift);
        }
    }

    fn write_half(&mut self, addr: u32, val: u16) {
        self.write_byte(addr, (val & 0xFF) as u8);
        self.write_byte(addr.wrapping_add(1), ((val >> 8) & 0xFF) as u8);
    }

    fn write_word(&mut self, addr: u32, val: u32) {
        if let Some(w) = Self::dmem_word_index(addr) {
            if (addr & 3) == 0 {
                self.dmem[w] = val;
            } else {
                self.write_byte(addr, (val & 0xFF) as u8);
                self.write_byte(addr.wrapping_add(1), ((val >> 8) & 0xFF) as u8);
                self.write_byte(addr.wrapping_add(2), ((val >> 16) & 0xFF) as u8);
                self.write_byte(addr.wrapping_add(3), ((val >> 24) & 0xFF) as u8);
            }
        } else if (MMIO_BASE..MMIO_BASE + 0x2000).contains(&addr) {
            self.write_mmio(addr - MMIO_BASE, val);
        }
    }

    fn read_mmio(&self, offset: u32) -> u32 {
        if (REG_SIN_LUT_BASE..REG_SIN_LUT_BASE + 0x400).contains(&offset) {
            let idx = ((offset - REG_SIN_LUT_BASE) >> 2) as usize;
            return i32::from(self.sin_lut[idx]) as u32;
        }
        if (REG_COS_LUT_BASE..REG_COS_LUT_BASE + 0x400).contains(&offset) {
            let idx = (((offset - REG_COS_LUT_BASE) >> 2) as usize + 64) & 0xFF;
            return i32::from(self.sin_lut[idx]) as u32;
        }
        match offset {
            REG_GPU_STATUS => 0, // single-cycle / stalling GPU is immediately ready
            REG_FB_INFO => {
                (0x01u32 << 24)
                    | ((FB_HEIGHT as u32) << 16)
                    | ((FB_WIDTH as u32) << 8)
                    | (u32::from(self.front_buf_idx & 1) << 1)
            }
            REG_FB_COLOR => u32::from(self.fb_color & 1),
            REG_TRIG_ANGLE => u32::from(self.trig_angle),
            REG_TRIG_SIN => i32::from(self.sin_lut[self.trig_angle as usize]) as u32,
            REG_TRIG_COS => {
                i32::from(self.sin_lut[self.trig_angle.wrapping_add(64) as usize]) as u32
            }
            REG_TRIG_SINCOS => {
                let s = self.sin_lut[self.trig_angle as usize] as u16;
                let c = self.sin_lut[self.trig_angle.wrapping_add(64) as usize] as u16;
                (u32::from(c) << 16) | u32::from(s)
            }
            REG_MUL_A => self.mul_a as u32,
            REG_MUL_B => self.mul_b as u32,
            REG_MUL_LO => self.mul_a.wrapping_mul(self.mul_b) as u32,
            REG_MUL_Q8 => {
                (((i64::from(self.mul_a)) * (i64::from(self.mul_b))) >> 8) as i32 as u32
            }
            REG_CYCLE_LO => self.cycle_count as u32,
            REG_FRAME_COUNT => self.frame_count,
            _ => 0,
        }
    }

    fn write_mmio(&mut self, offset: u32, val: u32) {
        match offset {
            REG_FB_CLEAR => {
                self.back_buf.fill(false);
            }
            REG_FB_SWAP => {
                self.front_buf.copy_from_slice(&self.back_buf);
                self.front_buf_idx ^= 1;
                self.frame_count = self.frame_count.wrapping_add(1);
            }
            REG_PLOT => {
                let x = (val & 0x7F) as i32;
                let y = ((val >> 8) & 0x7F) as i32;
                self.fb_x0 = x;
                self.fb_y0 = y;
                self.plot_back(x, y, true);
                self.gpu_pixel_cycles += 1;
            }
            REG_DRAW_LINE => {
                self.fb_x0 = (val & 0x7F) as i32;
                self.fb_y0 = ((val >> 8) & 0x7F) as i32;
                self.fb_x1 = ((val >> 16) & 0x7F) as i32;
                self.fb_y1 = ((val >> 24) & 0x7F) as i32;
                self.exec_draw_line_with_color(true);
            }
            REG_FB_COLOR => self.fb_color = (val & 1) as u8,
            REG_FB_PLOT_COLOR => {
                let x = (val & 0x7F) as i32;
                let y = ((val >> 8) & 0x7F) as i32;
                let c = ((val >> 16) & 1) as u8;
                self.fb_x0 = x;
                self.fb_y0 = y;
                self.fb_color = c;
                self.plot_back(x, y, c != 0);
                self.gpu_pixel_cycles += 1;
            }
            REG_TRIG_ANGLE => self.trig_angle = (val & 0xFF) as u8,
            REG_MUL_A => self.mul_a = val as i32,
            REG_MUL_B => self.mul_b = val as i32,
            REG_FB_LINE_COLOR => {
                self.fb_x0 = (val & 0x7F) as i32;
                self.fb_y0 = ((val >> 8) & 0x7F) as i32;
                self.fb_x1 = ((val >> 16) & 0x7F) as i32;
                self.fb_y1 = ((val >> 24) & 0x7F) as i32;
                let c = (self.fb_color & 1) != 0;
                self.exec_draw_line_with_color(c);
            }
            _ => {}
        }
    }

    /// Execute exactly one single-cycle RV32I instruction (`CPI = 1.0`).
    /// Returns `true` if an instruction retired, `false` if already halted.
    pub fn step(&mut self) -> bool {
        if self.halted {
            return false;
        }
        let instr = self.imem[((self.pc >> 2) as usize) % IMEM_WORDS];
        let opcode = instr & 0x7F;
        let rd = ((instr >> 7) & 0x1F) as usize;
        let funct3 = (instr >> 12) & 0x07;
        let rs1 = ((instr >> 15) & 0x1F) as usize;
        let rs2 = ((instr >> 20) & 0x1F) as usize;
        let funct7 = (instr >> 25) & 0x7F;

        let v1 = self.regs[rs1];
        let v2 = self.regs[rs2];
        let pc = self.pc;
        let mut next_pc = pc.wrapping_add(4);
        let mut wb: Option<u32> = None;

        match opcode {
            // LUI
            0x37 => {
                wb = Some(instr & 0xFFFF_F000);
            }
            // AUIPC
            0x17 => {
                wb = Some(pc.wrapping_add(instr & 0xFFFF_F000));
            }
            // JAL
            0x6F => {
                let imm = sign_extend(
                    (((instr >> 31) & 1) << 20)
                        | (((instr >> 12) & 0xFF) << 12)
                        | (((instr >> 20) & 1) << 11)
                        | (((instr >> 21) & 0x3FF) << 1),
                    21,
                );
                wb = Some(next_pc);
                next_pc = pc.wrapping_add(imm as u32);
            }
            // JALR
            0x67 => {
                let imm = sign_extend(instr >> 20, 12);
                wb = Some(next_pc);
                next_pc = v1.wrapping_add(imm as u32) & !1;
            }
            // BRANCH
            0x63 => {
                let imm = sign_extend(
                    (((instr >> 31) & 1) << 12)
                        | (((instr >> 7) & 1) << 11)
                        | (((instr >> 25) & 0x3F) << 5)
                        | (((instr >> 8) & 0x0F) << 1),
                    13,
                );
                let take = match funct3 {
                    0x0 => v1 == v2,                   // BEQ
                    0x1 => v1 != v2,                   // BNE
                    0x4 => (v1 as i32) < (v2 as i32),  // BLT
                    0x5 => (v1 as i32) >= (v2 as i32), // BGE
                    0x6 => v1 < v2,                    // BLTU
                    0x7 => v1 >= v2,                   // BGEU
                    _ => false,
                };
                if take {
                    next_pc = pc.wrapping_add(imm as u32);
                }
            }
            // LOAD
            0x03 => {
                let imm = sign_extend(instr >> 20, 12);
                let addr = v1.wrapping_add(imm as u32);
                let loaded = match funct3 {
                    0x0 => (self.read_byte(addr) as i8) as i32 as u32, // LB
                    0x1 => (self.read_half(addr) as i16) as i32 as u32, // LH
                    0x2 => self.read_word(addr),                       // LW
                    0x4 => u32::from(self.read_byte(addr)),            // LBU
                    0x5 => u32::from(self.read_half(addr)),            // LHU
                    _ => 0,
                };
                wb = Some(loaded);
            }
            // STORE
            0x23 => {
                let imm = sign_extend(((instr >> 25) << 5) | ((instr >> 7) & 0x1F), 12);
                let addr = v1.wrapping_add(imm as u32);
                match funct3 {
                    0x0 => self.write_byte(addr, (v2 & 0xFF) as u8),
                    0x1 => self.write_half(addr, (v2 & 0xFFFF) as u16),
                    0x2 => self.write_word(addr, v2),
                    _ => {}
                }
            }
            // OP-IMM
            0x13 => {
                let imm = sign_extend(instr >> 20, 12) as u32;
                let shamt = (instr >> 20) & 0x1F;
                let res = match funct3 {
                    0x0 => v1.wrapping_add(imm),                                 // ADDI
                    0x2 => u32::from((v1 as i32) < (imm as i32)),                // SLTI
                    0x3 => u32::from(v1 < imm),                                  // SLTIU
                    0x4 => v1 ^ imm,                                             // XORI
                    0x6 => v1 | imm,                                             // ORI
                    0x7 => v1 & imm,                                             // ANDI
                    0x1 => v1.wrapping_shl(shamt),                               // SLLI
                    0x5 if (funct7 & 0x20) != 0 => ((v1 as i32) >> shamt) as u32, // SRAI
                    0x5 => v1.wrapping_shr(shamt),                               // SRLI
                    _ => 0,
                };
                wb = Some(res);
            }
            // OP
            0x33 => {
                let shamt = v2 & 0x1F;
                let res = match (funct3, funct7) {
                    (0x0, 0x00) => v1.wrapping_add(v2),                        // ADD
                    (0x0, 0x20) => v1.wrapping_sub(v2),                        // SUB
                    (0x1, 0x00) => v1.wrapping_shl(shamt),                     // SLL
                    (0x2, 0x00) => u32::from((v1 as i32) < (v2 as i32)),       // SLT
                    (0x3, 0x00) => u32::from(v1 < v2),                         // SLTU
                    (0x4, 0x00) => v1 ^ v2,                                    // XOR
                    (0x5, 0x00) => v1.wrapping_shr(shamt),                     // SRL
                    (0x5, 0x20) => ((v1 as i32) >> shamt) as u32,              // SRA
                    (0x6, 0x00) => v1 | v2,                                    // OR
                    (0x7, 0x00) => v1 & v2,                                    // AND
                    _ => 0,
                };
                wb = Some(res);
            }
            // FENCE (NOP)
            0x0F => {}
            // SYSTEM: ECALL / EBREAK -> halt cleanly
            0x73 => {
                self.halted = true;
                self.cycle_count += 1;
                self.instr_retired += 1;
                return true;
            }
            _ => {}
        }

        if let Some(val) = wb {
            if rd != 0 {
                self.regs[rd] = val;
            }
        }
        self.regs[0] = 0;
        if next_pc == pc {
            // Self-jump (`j .`, e.g. `selftest.S` completion spin) halts cleanly.
            self.halted = true;
        }
        self.pc = next_pc;
        self.cycle_count += 1;
        self.instr_retired += 1;
        true
    }

    pub fn run(&mut self, max_steps: usize) -> usize {
        let mut steps = 0;
        while steps < max_steps && !self.halted {
            self.step();
            steps += 1;
        }
        steps
    }

    /// Run until `target_frames` `FB_SWAP` presentations have completed (or `halted` / `max_steps`).
    pub fn run_until_frame(&mut self, target_frames: u32, max_steps: usize) -> usize {
        let mut steps = 0;
        while steps < max_steps && !self.halted && self.frame_count < target_frames {
            self.step();
            steps += 1;
        }
        steps
    }

    pub fn cpi(&self) -> f64 {
        if self.instr_retired == 0 {
            0.0
        } else {
            (self.cycle_count as f64) / (self.instr_retired as f64)
        }
    }
}

#[inline]
fn sign_extend(val: u32, bits: u32) -> i32 {
    let shift = 32 - bits;
    ((val << shift) as i32) >> shift
}

// ============================================================================
// Minimal RV32I Instruction Encoders (for built-in hardware self-tests)
// ============================================================================

pub mod enc {
    pub const fn r_type(funct7: u32, rs2: u32, rs1: u32, funct3: u32, rd: u32, opcode: u32) -> u32 {
        (funct7 << 25) | (rs2 << 20) | (rs1 << 15) | (funct3 << 12) | (rd << 7) | opcode
    }
    pub const fn i_type(imm: i32, rs1: u32, funct3: u32, rd: u32, opcode: u32) -> u32 {
        (((imm as u32) & 0xFFF) << 20) | (rs1 << 15) | (funct3 << 12) | (rd << 7) | opcode
    }
    pub const fn s_type(imm: i32, rs2: u32, rs1: u32, funct3: u32) -> u32 {
        let u = (imm as u32) & 0xFFF;
        ((u >> 5) << 25) | (rs2 << 20) | (rs1 << 15) | (funct3 << 12) | ((u & 0x1F) << 7) | 0x23
    }
    pub const fn b_type(imm: i32, rs2: u32, rs1: u32, funct3: u32) -> u32 {
        let u = imm as u32;
        (((u >> 12) & 1) << 31)
            | (((u >> 5) & 0x3F) << 25)
            | (rs2 << 20)
            | (rs1 << 15)
            | (funct3 << 12)
            | (((u >> 1) & 0xF) << 8)
            | (((u >> 11) & 1) << 7)
            | 0x63
    }
    pub const fn u_type(imm: u32, rd: u32, opcode: u32) -> u32 {
        (imm & 0xFFFF_F000) | (rd << 7) | opcode
    }
    pub const fn j_type(imm: i32, rd: u32) -> u32 {
        let u = imm as u32;
        (((u >> 20) & 1) << 31)
            | (((u >> 1) & 0x3FF) << 21)
            | (((u >> 11) & 1) << 20)
            | (((u >> 12) & 0xFF) << 12)
            | (rd << 7)
            | 0x6F
    }

    pub const fn lui(rd: u32, imm20_shifted: u32) -> u32 { u_type(imm20_shifted, rd, 0x37) }
    pub const fn auipc(rd: u32, imm20_shifted: u32) -> u32 { u_type(imm20_shifted, rd, 0x17) }
    pub const fn jal(rd: u32, off: i32) -> u32 { j_type(off, rd) }
    pub const fn jalr(rd: u32, rs1: u32, off: i32) -> u32 { i_type(off, rs1, 0, rd, 0x67) }
    pub const fn beq(rs1: u32, rs2: u32, off: i32) -> u32 { b_type(off, rs2, rs1, 0) }
    pub const fn bne(rs1: u32, rs2: u32, off: i32) -> u32 { b_type(off, rs2, rs1, 1) }
    pub const fn blt(rs1: u32, rs2: u32, off: i32) -> u32 { b_type(off, rs2, rs1, 4) }
    pub const fn bge(rs1: u32, rs2: u32, off: i32) -> u32 { b_type(off, rs2, rs1, 5) }
    pub const fn bltu(rs1: u32, rs2: u32, off: i32) -> u32 { b_type(off, rs2, rs1, 6) }
    pub const fn bgeu(rs1: u32, rs2: u32, off: i32) -> u32 { b_type(off, rs2, rs1, 7) }
    pub const fn lb(rd: u32, rs1: u32, off: i32) -> u32 { i_type(off, rs1, 0, rd, 0x03) }
    pub const fn lh(rd: u32, rs1: u32, off: i32) -> u32 { i_type(off, rs1, 1, rd, 0x03) }
    pub const fn lw(rd: u32, rs1: u32, off: i32) -> u32 { i_type(off, rs1, 2, rd, 0x03) }
    pub const fn lbu(rd: u32, rs1: u32, off: i32) -> u32 { i_type(off, rs1, 4, rd, 0x03) }
    pub const fn lhu(rd: u32, rs1: u32, off: i32) -> u32 { i_type(off, rs1, 5, rd, 0x03) }
    pub const fn sb(rs2: u32, rs1: u32, off: i32) -> u32 { s_type(off, rs2, rs1, 0) }
    pub const fn sh(rs2: u32, rs1: u32, off: i32) -> u32 { s_type(off, rs2, rs1, 1) }
    pub const fn sw(rs2: u32, rs1: u32, off: i32) -> u32 { s_type(off, rs2, rs1, 2) }
    pub const fn addi(rd: u32, rs1: u32, imm: i32) -> u32 { i_type(imm, rs1, 0, rd, 0x13) }
    pub const fn slti(rd: u32, rs1: u32, imm: i32) -> u32 { i_type(imm, rs1, 2, rd, 0x13) }
    pub const fn sltiu(rd: u32, rs1: u32, imm: i32) -> u32 { i_type(imm, rs1, 3, rd, 0x13) }
    pub const fn xori(rd: u32, rs1: u32, imm: i32) -> u32 { i_type(imm, rs1, 4, rd, 0x13) }
    pub const fn ori(rd: u32, rs1: u32, imm: i32) -> u32 { i_type(imm, rs1, 6, rd, 0x13) }
    pub const fn andi(rd: u32, rs1: u32, imm: i32) -> u32 { i_type(imm, rs1, 7, rd, 0x13) }
    pub const fn slli(rd: u32, rs1: u32, sh: u32) -> u32 { r_type(0x00, sh, rs1, 1, rd, 0x13) }
    pub const fn srli(rd: u32, rs1: u32, sh: u32) -> u32 { r_type(0x00, sh, rs1, 5, rd, 0x13) }
    pub const fn srai(rd: u32, rs1: u32, sh: u32) -> u32 { r_type(0x20, sh, rs1, 5, rd, 0x13) }
    pub const fn add(rd: u32, rs1: u32, rs2: u32) -> u32 { r_type(0x00, rs2, rs1, 0, rd, 0x33) }
    pub const fn sub(rd: u32, rs1: u32, rs2: u32) -> u32 { r_type(0x20, rs2, rs1, 0, rd, 0x33) }
    pub const fn sll(rd: u32, rs1: u32, rs2: u32) -> u32 { r_type(0x00, rs2, rs1, 1, rd, 0x33) }
    pub const fn slt(rd: u32, rs1: u32, rs2: u32) -> u32 { r_type(0x00, rs2, rs1, 2, rd, 0x33) }
    pub const fn sltu(rd: u32, rs1: u32, rs2: u32) -> u32 { r_type(0x00, rs2, rs1, 3, rd, 0x33) }
    pub const fn xor(rd: u32, rs1: u32, rs2: u32) -> u32 { r_type(0x00, rs2, rs1, 4, rd, 0x33) }
    pub const fn srl(rd: u32, rs1: u32, rs2: u32) -> u32 { r_type(0x00, rs2, rs1, 5, rd, 0x33) }
    pub const fn sra(rd: u32, rs1: u32, rs2: u32) -> u32 { r_type(0x20, rs2, rs1, 5, rd, 0x33) }
    pub const fn or(rd: u32, rs1: u32, rs2: u32) -> u32 { r_type(0x00, rs2, rs1, 6, rd, 0x33) }
    pub const fn and(rd: u32, rs1: u32, rs2: u32) -> u32 { r_type(0x00, rs2, rs1, 7, rd, 0x33) }
    pub const fn fence() -> u32 { 0x0000_000F }
    pub const fn ecall() -> u32 { 0x0000_0073 }
    pub const fn ebreak() -> u32 { 0x0010_0073 }
}
