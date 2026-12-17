//! An accumulator machine. The ROM word is a 3-bit opcode and a 5-bit operand.
use std::fmt::Write;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Op {
    Ldi,
    Add,
    Xor,
    Shl,
    Jnz,
    Jmp,
    Out,
    Halt,
}
impl Op {
    #[cfg(any(feature = "mc-tick", test))]
    pub fn decode(byte: u8) -> Self {
        [
            Self::Ldi,
            Self::Add,
            Self::Xor,
            Self::Shl,
            Self::Jnz,
            Self::Jmp,
            Self::Out,
            Self::Halt,
        ][(byte >> 5) as usize]
    }
    pub const fn word(self, operand: i8) -> u8 {
        ((self as u8) << 5) | ((operand as u8) & 31)
    }
}

pub type Rom = [u8; 8];
use Op::*;
pub const COUNTDOWN: Rom = [
    Ldi.word(5),
    Add.word(-1),
    Jnz.word(1),
    Ldi.word(15),
    Shl.word(0),
    Add.word(12),
    Out.word(0),
    Halt.word(0),
];
pub const WALK: Rom = [
    Ldi.word(1),
    Out.word(0),
    Shl.word(0),
    Jnz.word(1),
    Jmp.word(7),
    Ldi.word(31),
    Out.word(0),
    Halt.word(0),
];
pub const WRAP: Rom = [
    Add.word(-1),
    Out.word(0),
    Add.word(1),
    Jnz.word(0),
    Xor.word(21),
    Jmp.word(6),
    Out.word(0),
    Halt.word(0),
];

struct Circuit(String);
impl Circuit {
    fn lut(&mut self, inputs: &str, name: &str, rows: &str) {
        writeln!(self.0, ".names {inputs} {name}").unwrap();
        for row in rows.split_whitespace() {
            writeln!(self.0, "{row} 1").unwrap();
        }
    }
}

/// The address and instruction decoder are physical logic. With a fixed ROM
/// each data column is a 3-input lookup table. With switches each ROM bit
/// is a primary input and the read path consists of actual multiplexers.
pub fn blif(width: usize, rom: Option<&Rom>, pipeline: bool) -> String {
    assert!(width == 8 || width == 16);
    let mut text = format!(".model cpu{width}\n.inputs clk");
    if rom.is_none() {
        for bit in 0..64 {
            write!(text, " rom[{bit}]").unwrap();
        }
    }
    text.push_str("\n.outputs");
    for i in 0..width {
        write!(text, " acc[{i}]").unwrap();
    }
    text.push_str(" pc[0] pc[1] pc[2] halted emit");
    if pipeline {
        text.push_str(" valid");
    }
    text.push('\n');
    let word = if pipeline { "fetch" } else { "ir" };
    let mut c = Circuit(text);
    for bit in 0..8 {
        if let Some(rom) = rom {
            let mut rows = String::new();
            for (address, word) in rom.iter().enumerate() {
                if word & (1 << bit) != 0 {
                    write!(rows, " {address:03b}").unwrap();
                }
            }
            c.lut("pc[2] pc[1] pc[0]", &format!("{word}{bit}"), &rows);
        } else {
            let mut bank = (0..8)
                .map(|word| format!("rom[{}]", word * 8 + bit))
                .collect::<Vec<_>>();
            for level in 0..3 {
                bank = bank
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .enumerate()
                    .map(|(k, pair)| {
                        let name = if level == 2 {
                            format!("{word}{bit}")
                        } else {
                            format!("rom{bit}_{level}_{k}")
                        };
                        c.lut(
                            &format!("pc[{level}] {} {}", pair[0], pair[1]),
                            &name,
                            "01- 1-1",
                        );
                        name
                    })
                    .collect();
            }
        }
    }
    for (op, name) in ["ldi", "add", "xor", "shl", "jnz", "jmp", "emit", "halted"]
        .iter()
        .enumerate()
    {
        if pipeline {
            // An invalid prefetched word must have no architectural effects.
            c.lut("ir7 ir6 ir5 valid", name, &format!("{op:03b}1"));
        } else {
            c.lut("ir7 ir6 ir5", name, &format!("{op:03b}"));
        }
    }
    // Bit-sliced ALU. Only ADD enables carries. LDI clears the old value.
    // A shift selects the previous bit, and a branch leaves all bits alone.
    for bit in 0..width {
        let a = format!("acc[{bit}]");
        let lhs = format!("x{bit}");
        let rhs = format!("y{bit}");
        c.lut(&format!("{a} ldi"), &lhs, "10");
        if bit < 5 {
            c.lut(&format!("ir{bit} ldi add xor"), &rhs, "11-- 1-1- 1--1");
        } else {
            c.lut("ir4 add", &rhs, "11");
        }
        let result = format!("s{bit}");
        if bit == 0 {
            c.lut("x0 y0", &result, "01 10");
            c.lut("x0 y0 add", "c1", "111");
        } else {
            let args = format!("{lhs} {rhs} c{bit}");
            c.lut(&args, &result, "001 010 100 111");
            if bit + 1 < width {
                c.lut(
                    &format!("{args} add"),
                    &format!("c{}", bit + 1),
                    "11-1 1-11 -111",
                );
            }
        }
        let next = format!("da{bit}");
        if bit == 0 {
            c.lut("shl s0", &next, "01");
        } else {
            c.lut(&format!("shl {result} acc[{}]", bit - 1), &next, "01- 1-1");
        }
        writeln!(c.0, ".latch {next} {a} re clk 0").unwrap();
    }
    let mut nz = (0..width).map(|i| format!("acc[{i}]")).collect::<Vec<_>>();
    let mut level = 0;
    while nz.len() > 1 {
        nz = nz
            .as_chunks::<2>()
            .0
            .iter()
            .enumerate()
            .map(|(k, pair)| {
                let name = format!("nz{level}_{k}");
                c.lut(&pair.join(" "), &name, "1- -1");
                name
            })
            .collect();
        level += 1;
    }
    c.lut(&format!("jmp jnz {}", nz[0]), "jump", "1-- -11");
    c.lut("pc[0]", "inc0", "0");
    c.lut("pc[1] pc[0]", "inc1", "10 01");
    c.lut("pc[2] pc[1] pc[0]", "inc2", "011 10- 1-0");
    for bit in 0..3 {
        c.lut(
            &format!("jump inc{bit} ir{bit}"),
            &format!("target{bit}"),
            "01- 1-1",
        );
        c.lut(
            &format!("halted target{bit} pc[{bit}]"),
            &format!("dp{bit}"),
            "01- 1-1",
        );
        writeln!(c.0, ".latch dp{bit} pc[{bit}] re clk 0").unwrap();
    }
    if pipeline {
        // Execute reads the current accumulator. No bypass is necessary
        // because the fetch stage only accesses the instruction ROM.
        // Taken branches flush the fall-through word for exactly one cycle.
        for bit in 0..8 {
            c.lut(
                &format!("halted fetch{bit} ir{bit}"),
                &format!("di{bit}"),
                "01- 1-1",
            );
            writeln!(c.0, ".latch di{bit} ir{bit} re clk 0").unwrap();
        }
        c.lut("jump", "dv", "0");
        c.0.push_str(".latch dv valid re clk 0\n");
    }
    c.0.push_str(".end\n");
    c.0
}
