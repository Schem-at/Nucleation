//! Independent architectural model used only by verification.
use crate::isa::{Op, Op::*, Rom};

#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
pub struct State {
    pub acc: u16,
    pub pc: u8,
}

impl State {
    /// Independent instruction semantics for differential tests.
    pub fn step(&mut self, width: usize, rom: &Rom) {
        let byte = rom[self.pc as usize];
        let imm = byte & 31;
        let mut pc = (self.pc + 1) & 7;
        match Op::decode(byte) {
            Ldi => self.acc = imm as u16,
            Add => self.acc = self.acc.wrapping_add_signed(((imm as i8) << 3 >> 3) as i16),
            Xor => self.acc ^= imm as u16,
            Shl => self.acc <<= 1,
            Jnz if self.acc != 0 => pc = imm & 7,
            Jmp => pc = imm & 7,
            Halt => pc = self.pc,
            _ => {}
        }
        self.pc = pc;
        self.acc &= u16::MAX >> (16 - width);
    }
}

/// The ISA state always addresses the next instruction to retire.
/// In the two-stage version, fetch is one word ahead when execute is valid.
#[derive(Debug, Clone, Copy)]
pub struct Model {
    pub arch: State,
    pub valid: bool,
    ir: Option<u8>,
}
impl Model {
    pub fn reset(pipeline: bool) -> Self {
        Self {
            arch: State::default(),
            valid: !pipeline,
            ir: pipeline.then_some(0),
        }
    }
    pub fn fetch_pc(&self) -> u8 {
        (self.arch.pc + u8::from(self.ir.is_some() && self.valid)) & 7
    }
    pub fn opcode(&self, rom: &Rom) -> Option<Op> {
        self.valid.then(|| Op::decode(rom[self.arch.pc as usize]))
    }
    pub fn next(mut self, width: usize, rom: &Rom) -> Self {
        let op = self.opcode(rom);
        if op == Some(Halt) {
            return self;
        }
        let taken = op == Some(Jmp) || op == Some(Jnz) && self.arch.acc != 0;
        let fetched = rom[self.fetch_pc() as usize];
        if self.valid {
            self.arch.step(width, rom);
        }
        if self.ir.is_some() {
            self.ir = Some(fetched);
            self.valid = !taken;
        }
        self
    }
    /// Ordered by BLIF latch declaration for checking D and Q contacts.
    pub fn latches(&self, width: usize) -> u32 {
        let mut bits = self.arch.acc as u32 | ((self.fetch_pc() as u32) << width);
        if let Some(ir) = self.ir {
            bits |= (ir as u32) << (width + 3);
            bits |= (self.valid as u32) << (width + 11);
        }
        bits
    }
}
