//! A 4-bit accumulator machine, as a bare core and as a whole computer.
//!
//! An instruction is a byte: the operation in the high nibble, an address or
//! constant in the low one. Every instruction takes one clock.

use crate::circuit::{clocked, row, Circuit, Test};
use crate::compiled::{circuit, memory};
use crate::rtl::{Bus, Rtl};
use crate::{Build, Rng};
use serde_json::Value as Json;

const CATEGORY: &str = "sequential";

pub const ALL: &[(&str, Build)] = &[("toy_cpu4", toy_cpu4), ("toy_computer", toy_computer)];

#[derive(Debug, Clone, Copy, PartialEq)]
#[repr(u8)]
enum Op {
    /// acc = n
    Ldi = 1,
    /// acc = mem[n]
    Lda = 2,
    /// mem[n] = acc
    Sta = 3,
    /// acc += mem[n], carry out
    Add = 4,
    /// acc -= mem[n], carry set when nothing was borrowed
    Sub = 5,
    /// acc += n, carry out
    Addi = 6,
    /// acc &= mem[n]
    And = 7,
    /// acc ^= mem[n]
    Xor = 8,
    /// pc = n
    Jmp = 9,
    /// pc = n when acc is 0
    Jz = 10,
    /// pc = n when carry is set
    Jc = 11,
    /// out = acc
    Out = 12,
    /// stop until reset
    Hlt = 15,
}
use Op::*;

fn assemble(program: &[(Op, u64)]) -> Vec<u64> {
    let byte = |&(op, n): &(Op, u64)| (op as u64) << 4 | n;
    program.iter().map(byte).collect()
}

/// The machine in software: the reference every test compares with.
#[derive(Default)]
struct Model {
    pc: u64,
    acc: u64,
    carry: u64,
    out: u64,
    halted: bool,
    mem: [u64; 16],
}

impl Model {
    /// Execute one instruction; `size` is the number of program words.
    fn step(&mut self, instr: u64, size: u64) {
        if self.halted {
            return;
        }
        let (op, n) = (instr >> 4, instr & 15);
        let mem = self.mem[n as usize];
        let mut next = (self.pc + 1) % size;
        let mut add = |acc: u64, b: u64, cin: u64| {
            self.carry = (acc + b + cin) >> 4;
            (acc + b + cin) & 15
        };
        match op {
            1 => self.acc = n,
            2 => self.acc = mem,
            3 => self.mem[n as usize] = self.acc,
            4 => self.acc = add(self.acc, mem, 0),
            5 => self.acc = add(self.acc, 15 - mem, 1),
            6 => self.acc = add(self.acc, n, 0),
            7 => self.acc &= mem,
            8 => self.acc ^= mem,
            9 => next = n % size,
            10 if self.acc == 0 => next = n % size,
            11 if self.carry == 1 => next = n % size,
            12 => self.out = self.acc,
            15 => {
                self.halted = true;
                next = self.pc;
            }
            _ => {}
        }
        self.pc = next;
    }
}

struct Core {
    acc: Bus,
    out: Bus,
    carry: Bus,
    halted: Bus,
    write: String,
}

/// The processor, given this cycle's instruction and the word it addresses.
fn core(r: &mut Rtl, pc: &[String], instr: &[String], mem: &[String], rst: &str) -> Core {
    let (acc, out) = (r.state("acc", 4), r.state("out", 4));
    let (carry, halted) = (r.state("carry", 1), r.state("halted", 1));
    let n = &instr[..4];
    let op: Vec<&str> = instr[4..].iter().map(String::as_str).collect();
    let mut is = |ops: &[Op]| r.table(&op, |v| ops.iter().any(|&o| o as u32 == v));
    let (immediate, load, adds, subtract) = (
        is(&[Ldi, Addi]),
        is(&[Ldi, Lda]),
        is(&[Add, Sub, Addi]),
        is(&[Sub]),
    );
    let (and, xor, store, print, halt) =
        (is(&[And]), is(&[Xor]), is(&[Sta]), is(&[Out]), is(&[Hlt]));
    let (jump, jump_zero, jump_carry) = (is(&[Jmp]), is(&[Jz]), is(&[Jc]));
    let run = r.not(&halted[0]);

    let operand = r.mux(&immediate, mem, n);
    let addend: Bus = operand.iter().map(|b| r.xor(b, &subtract)).collect();
    let (sum, carry_out) = r.add(&acc, &addend, &subtract);
    let keep = r.table(&[&load, &adds, &and, &xor], |v| v == 0);
    let result: Bus = (0..4)
        .map(|i| {
            let moved = r.table(&[&load, &operand[i], &adds, &sum[i]], |v| {
                v & 3 == 3 || v & 12 == 12
            });
            let logic = r.table(&[&and, &xor, &acc[i], &operand[i]], |v| {
                let (a, b) = (v >> 2 & 1, v >> 3);
                v & 1 & a & b == 1 || v >> 1 & 1 & (a ^ b) == 1
            });
            let kept = r.and(&keep, &acc[i]);
            r.any(&[moved, logic, kept])
        })
        .collect();
    let next = r.mux(&halted[0], &result, &acc);
    r.reg_reset(&acc, &next, rst, 0);
    let update = r.and(&adds, &run);
    let next = r.mux(&update, &carry, &[carry_out]);
    r.reg_reset(&carry, &next, rst, 0);
    let update = r.and(&print, &run);
    let next = r.mux(&update, &out, &acc);
    r.reg_reset(&out, &next, rst, 0);
    let next = vec![r.or(&halted[0], &halt)];
    r.reg_reset(&halted, &next, rst, 0);

    let nonzero = r.any(&acc);
    let on_zero = r.table(&[&jump_zero, &nonzero], |v| v == 1);
    let on_carry = r.and(&jump_carry, &carry[0]);
    let taken = r.any(&[jump, on_zero, on_carry]);
    // Halting freezes the counter on the instruction that did it.
    let advance = r.table(&[&halted[0], &halt], |v| v == 0);
    let following = r.increment(pc, &advance);
    let target = r.and(&taken, &run);
    let next = r.mux(&target, &following, &n[..pc.len()]);
    r.reg_reset(pc, &next, rst, 0);
    Core {
        write: r.and(&store, &run),
        acc,
        out,
        carry,
        halted,
    }
}

fn outputs(r: &mut Rtl, pc: &[String], core: &Core) {
    r.output("pc", pc);
    r.output("acc", &core.acc);
    r.output("carry", &core.carry);
    r.output("out", &core.out);
    r.output("halted", &core.halted);
}

/// Run `program` in the model, playing the part of both memories: each row
/// feeds the core one instruction and one data word.
fn bus_trace(name: &'static str, program: &[u64], mem: [u64; 16], cycles: usize) -> Test {
    let mut model = Model {
        mem,
        ..Model::default()
    };
    let rows = (0..cycles)
        .map(|_| {
            let instr = program[model.pc as usize % program.len()];
            let read = model.mem[(instr & 15) as usize];
            let halted = model.halted;
            model.step(instr, 16);
            let write = !halted && instr >> 4 == Sta as u64;
            row(&[
                instr,
                read,
                model.pc,
                model.acc,
                model.carry,
                model.out,
                model.halted.into(),
                (write && !model.halted).into(),
            ])
        })
        .collect();
    clocked(
        name,
        &["instr", "mem_in"],
        &["pc", "acc", "carry", "out", "halted", "mem_we"],
        rows,
    )
}

fn toy_cpu4() -> Result<Circuit, String> {
    let mut r = Rtl::new("toy_cpu4");
    let (instr, mem) = (r.input("instr", 8), r.input("mem_in", 4));
    let rst = r.input("rst", 1);
    let pc = r.state("pc", 4);
    let core = core(&mut r, &pc, &instr, &mem, &rst[0]);
    outputs(&mut r, &pc, &core);
    r.output("mem_addr", &instr[..4]);
    r.output("mem_we", std::slice::from_ref(&core.write));
    // 3 x 5 by repeated addition: mem[0] counts down, mem[1] adds up.
    let multiply = assemble(&[
        (Ldi, 3),
        (Sta, 0),
        (Lda, 1),
        (Addi, 5),
        (Sta, 1),
        (Lda, 0),
        (Addi, 15),
        (Sta, 0),
        (Jz, 10),
        (Jmp, 2),
        (Lda, 1),
        (Out, 0),
        (Hlt, 0),
    ]);
    let mut rng = Rng::new(0xC4);
    let data = [7, 12, 0, 15, 1, 9, 3, 8, 5, 10, 6, 14, 2, 11, 4, 13];
    // Every operation, with random operands.
    let mut every: Vec<(Op, u64)> = Vec::new();
    for op in [
        Lda, Add, Sub, And, Xor, Addi, Sta, Out, Sub, Add, Ldi, Xor, Lda, And, Addi,
    ] {
        every.push((op, rng.below(16)));
    }
    let every = assemble(&every);
    let branches = assemble(&[
        (Ldi, 9),
        (Jz, 15),
        (Jc, 15),
        (Addi, 7), // 0, carry
        (Jz, 6),
        (Hlt, 0),
        (Jc, 8),
        (Hlt, 0),
        (Ldi, 1),
        (Jmp, 13),
        (Hlt, 0),
        (Hlt, 0),
        (Hlt, 0),
        (Out, 0),
        (Hlt, 0),
        (Hlt, 0),
    ]);
    circuit(
        CATEGORY,
        "toy_cpu4",
        "4-bit accumulator CPU; the caller plays instruction and data memory. acc is the write data.",
        r,
        vec![
            bus_trace("multiply_3_by_5", &multiply, [0; 16], 34),
            bus_trace("every_operation", &every, data, 30),
            bus_trace("branches", &branches, data, 11),
        ],
        "multiply_3_by_5",
    )
}

fn program_run(name: &'static str, program: &[(Op, u64)], cycles: usize) -> Test {
    let mut words = assemble(program);
    words.resize(8, 0);
    let packed = words.iter().rev().fold(0u64, |all, w| all << 8 | w);
    let mut model = Model::default();
    let rows = (0..cycles)
        .map(|i| {
            model.step(words[model.pc as usize], 8);
            // The program stays on the levers after the first cycle.
            let prog = if i == 0 {
                format!("{packed:#x}").into()
            } else {
                Json::Null
            };
            let mut cells = vec![prog];
            cells.extend(row(&[
                model.pc,
                model.acc,
                model.carry,
                model.out,
                model.halted.into(),
            ]));
            cells
        })
        .collect();
    clocked(
        name,
        &["prog"],
        &["pc", "acc", "carry", "out", "halted"],
        rows,
    )
}

fn toy_computer() -> Result<Circuit, String> {
    let mut r = Rtl::new("toy_computer");
    let (prog, rst) = (r.input("prog", 64), r.input("rst", 1));
    let pc = r.state("pc", 3);
    let words: Vec<Bus> = prog.chunks(8).map(<[String]>::to_vec).collect();
    let instr = r.select(&pc, &words);
    // The data memory is written by the core that reads it; name its write
    // enable before the core exists.
    let (write, addr) = ("write".to_string(), instr[..2].to_vec());
    let acc = r.state("acc", 4);
    let data = memory(&mut r, 4, &write, &addr, &acc, &rst[0]);
    let mem = r.select(&addr, &data);
    let core = core(&mut r, &pc, &instr, &mem, &rst[0]);
    r.alias(&core.write, &write);
    outputs(&mut r, &pc, &core);
    let fibonacci = [
        (Ldi, 1),
        (Add, 0),
        (Sta, 0),
        (Out, 0),
        (Add, 1),
        (Sta, 1),
        (Out, 0),
        (Jmp, 1),
    ];
    let countdown = [
        (Ldi, 5),
        (Out, 0),
        (Addi, 15),
        (Jz, 5),
        (Jmp, 1),
        (Out, 0),
        (Hlt, 0),
    ];
    let memory_test = [
        (Ldi, 6),
        (Sta, 3),
        (Ldi, 12),
        (Xor, 3),
        (Sub, 3),
        (And, 3),
        (Out, 0),
        (Hlt, 0),
    ];
    circuit(
        CATEGORY,
        "toy_computer",
        "The 4-bit CPU with four words of memory; its program is eight bytes on 64 levers.",
        r,
        vec![
            program_run("fibonacci", &fibonacci, 26),
            program_run("countdown", &countdown, 23),
            program_run("memory_and_logic", &memory_test, 10),
        ],
        "fibonacci",
    )
}
