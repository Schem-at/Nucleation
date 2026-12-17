//! Instruction-level reference. The host uses this only to check the circuit.
use crate::isa::{Op, Op::*, Rom};

#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
pub struct State {
    pub regs: [u16; 4],
    pub pc: u8,
}

pub struct Step {
    pub op: Op,
    pub read_a: u16,
    pub read_b: u16,
    pub wb: u16,
    pub next: State,
}

impl State {
    pub fn step(self, width: usize, rom: &Rom) -> Step {
        let word = rom[self.pc as usize];
        let op = [Ldi, Mov, Add, Sub, Xor, Jnz, Out, Halt][(word >> 5) as usize];
        let index = usize::from((word >> 3) & 3);
        let a = self.regs[index];
        let b = self.regs[usize::from(word & 3)];
        let wb = match op {
            Ldi => u16::from(word & 7),
            Mov => b,
            Add => a.wrapping_add(b),
            Sub => a.wrapping_sub(b),
            // The idle ALU also computes XOR while writes are disabled.
            Xor | Jnz | Out | Halt => a ^ b,
        } & (u16::MAX >> (16 - width));
        let mut next = self;
        if matches!(op, Ldi | Mov | Add | Sub | Xor) {
            next.regs[index] = wb;
        }
        next.pc = match op {
            Jnz if a != 0 => word & 7,
            Halt => self.pc,
            _ => (self.pc + 1) & 7,
        };
        Step {
            op,
            read_a: a,
            read_b: b,
            wb,
            next,
        }
    }

    /// BLIF latch declaration order is four whole registers, then PC.
    pub fn packed(self, width: usize) -> u128 {
        self.regs
            .iter()
            .rev()
            .fold(u128::from(self.pc), |bits, &r| {
                (bits << width) | u128::from(r)
            })
    }
}
