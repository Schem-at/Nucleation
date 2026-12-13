//! Eight one-byte instructions. Bits 7..5 select the operation, 4..3 the
//! A register and write address, and 2..0 a literal, jump target or B index.
use std::fmt::Write;

pub type Rom = [u8; 8];

#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Op {
    Ldi,
    Mov,
    Add,
    Sub,
    Xor,
    Jnz,
    Out,
    Halt,
}

impl Op {
    pub const fn word(self, a: u8, b: u8) -> u8 {
        assert!(a < 4 && b < 8);
        ((self as u8) << 5) | (a << 3) | b
    }
}

use Op::*;
pub const PRODUCT: Rom = [
    Ldi.word(0, 4),
    Ldi.word(1, 5),
    Ldi.word(2, 1),
    Add.word(3, 1),
    Out.word(3, 0),
    Sub.word(0, 2),
    Jnz.word(0, 3),
    Halt.word(0, 0),
];

pub const PREFIX: Rom = [
    Ldi.word(0, 5),
    Ldi.word(1, 1),
    Mov.word(2, 0),
    Xor.word(3, 2),
    Out.word(3, 0),
    Sub.word(2, 1),
    Jnz.word(2, 3),
    Halt.word(0, 0),
];

struct Netlist(String);

impl Netlist {
    fn lut(&mut self, name: &str, args: &str, terms: &str) {
        writeln!(self.0, ".names {args} {name}").unwrap();
        for term in terms.split_whitespace() {
            writeln!(self.0, "{term} 1").unwrap();
        }
    }

    fn register(&mut self, q: &str, d: &str) {
        writeln!(self.0, ".latch {d} {q} re clk 0").unwrap();
    }

    fn fetch(&mut self, rom: Option<&Rom>) {
        for bit in 0..8 {
            let output = format!("ir{bit}");
            if let Some(rom) = rom {
                let mut terms = String::new();
                for (addr, word) in rom.iter().enumerate() {
                    if word & (1 << bit) != 0 {
                        write!(terms, " {addr:03b}").unwrap();
                    }
                }
                self.lut(&output, "pc2 pc1 pc0", &terms);
            } else {
                let mut bank = (0..8)
                    .map(|i| format!("sw{}", 8 * i + bit))
                    .collect::<Vec<_>>();
                for level in 0..3 {
                    bank = bank
                        .as_chunks::<2>()
                        .0
                        .iter()
                        .enumerate()
                        .map(|(k, pair)| {
                            let name = if level == 2 {
                                output.clone()
                            } else {
                                format!("rom{bit}_{level}_{k}")
                            };
                            self.lut(
                                &name,
                                &format!("pc{level} {} {}", pair[0], pair[1]),
                                "01- 1-1",
                            );
                            name
                        })
                        .collect();
                }
            }
        }
    }

    fn decode(&mut self) {
        self.lut("ldi", "ir7 ir6 ir5", "000");
        self.lut("copy", "ir7 ir6", "00");
        self.lut("arith", "ir7 ir6", "01");
        self.lut("sub", "ir7 ir6 ir5", "011");
        self.lut("jnz", "ir7 ir6 ir5", "101");
        self.lut("emit", "ir7 ir6 ir5", "110");
        self.lut("halted", "ir7 ir6 ir5", "111");
        self.lut("write", "ir7 ir6 ir5", "0-- 100");
        for r in 0..4 {
            self.lut(&format!("we{r}"), "write ir4 ir3", &format!("1{r:02b}"));
        }
    }

    fn bank(&mut self, width: usize) {
        for r in 0..4 {
            for i in 0..width {
                let q = format!("r{r}[{i}]");
                let d = format!("d{r}[{i}]");
                self.lut(&d, &format!("we{r} {q} wb[{i}]"), "01- 1-1");
                self.register(&q, &d);
            }
        }
        for i in 0..width {
            for (bus, lo, hi) in [("a", 3, 4), ("b", 0, 1)] {
                self.lut(
                    &format!("r{bus}0[{i}]"),
                    &format!("ir{lo} r0[{i}] r1[{i}]"),
                    "01- 1-1",
                );
                self.lut(
                    &format!("r{bus}1[{i}]"),
                    &format!("ir{lo} r2[{i}] r3[{i}]"),
                    "01- 1-1",
                );
                self.lut(
                    &format!("read_{bus}[{i}]"),
                    &format!("ir{hi} r{bus}0[{i}] r{bus}1[{i}]"),
                    "01- 1-1",
                );
            }
            self.lut(&format!("out[{i}]"), &format!("read_a[{i}]"), "1");
        }
    }

    fn alu(&mut self, width: usize) {
        // ADD carries and SUB borrows share the recurrence G | (P & C).
        // For a borrow replace A with !A only in G and P. The result bit
        // is always A XOR B XOR incoming. Neither operation needs a seed
        // of one, so the first outgoing bit is just gen[0].
        let incoming = |i: usize| {
            if i == 1 {
                "gen[0]".to_owned()
            } else {
                format!("carry[{}]", i - 2)
            }
        };
        for i in 0..width - 1 {
            self.lut(&format!("sense[{i}]"), &format!("read_a[{i}] sub"), "01 10");
            self.lut(
                &format!("gen[{i}]"),
                &format!("sense[{i}] read_b[{i}] arith"),
                "111",
            );
            if i > 0 {
                // The repeated chain begins at operand bit 1.
                let j = i - 1;
                self.lut(
                    &format!("prop[{j}]"),
                    &format!("sense[{i}] read_b[{i}]"),
                    "01 10",
                );
                let prev = incoming(i);
                self.lut(
                    &format!("carry[{j}]"),
                    &format!("gen[{i}] prop[{j}] {prev}"),
                    "1-- -11",
                );
            }
        }
        // Non-arithmetic instructions suppress generate across the word.
        // Bit zero has no incoming carry, so its final gate can insert
        // the low literal bit without a separate selector.
        for i in 0..width {
            self.lut(&format!("lhs[{i}]"), &format!("read_a[{i}] copy"), "10");
            if i == 1 || i == 2 {
                self.lut(
                    &format!("rhs[{i}]"),
                    &format!("ldi read_b[{i}] ir{i}"),
                    "01- 1-1",
                );
            } else {
                self.lut(&format!("rhs[{i}]"), &format!("read_b[{i}] ldi"), "10");
            }
            self.lut(
                &format!("partial[{i}]"),
                &format!("lhs[{i}] rhs[{i}]"),
                "01 10",
            );
            if i == 0 {
                self.lut("wb[0]", "partial[0] ldi ir0", "1-- -11");
            } else {
                let prev = incoming(i);
                self.lut(
                    &format!("wb[{i}]"),
                    &format!("partial[{i}] {prev}"),
                    "01 10",
                );
            }
        }
    }

    fn branch(&mut self, width: usize) {
        let mut nz = (0..width)
            .map(|i| format!("read_a[{i}]"))
            .collect::<Vec<_>>();
        let mut level = 0;
        while nz.len() > 1 {
            nz = nz
                .chunks(2)
                .enumerate()
                .map(|(k, pair)| {
                    if pair.len() == 1 {
                        return pair[0].clone();
                    }
                    let name = format!("nz{level}_{k}");
                    self.lut(&name, &pair.join(" "), "1- -1");
                    name
                })
                .collect();
            level += 1;
        }
        self.lut("jump", &format!("jnz {}", nz[0]), "11");
        self.lut("inc0", "pc0", "0");
        self.lut("inc1", "pc1 pc0", "01 10");
        self.lut("inc2", "pc2 pc1 pc0", "011 10- 1-0");
        for i in 0..3 {
            self.lut(
                &format!("target{i}"),
                &format!("jump inc{i} ir{i}"),
                "01- 1-1",
            );
            self.lut(
                &format!("dp{i}"),
                &format!("halted target{i} pc{i}"),
                "01- 1-1",
            );
            self.register(&format!("pc{i}"), &format!("dp{i}"));
        }
    }
}

pub fn blif(width: usize, rom: Option<&Rom>) -> String {
    assert!((8..=16).contains(&width));
    let mut text = String::from(".model datapath\n.inputs clk");
    if rom.is_none() {
        for i in 0..64 {
            write!(text, " sw{i}").unwrap();
        }
    }
    text.push_str("\n.outputs");
    for i in 0..width {
        write!(text, " out[{i}]").unwrap();
    }
    text.push_str(" pc0 pc1 pc2 emit halted\n");
    let mut net = Netlist(text);
    net.fetch(rom);
    net.decode();
    net.bank(width);
    net.alu(width);
    net.branch(width);
    net.0.push_str(".end\n");
    net.0
}
