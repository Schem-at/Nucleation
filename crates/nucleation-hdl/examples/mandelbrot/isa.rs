//! Assembler and instruction-level reference for the eight-bit example.
//! The device under test consumes the encoded instructions separately.
use std::collections::BTreeMap;

pub const SOURCE: &str = include_str!("mandelbrot.asm");

#[derive(Debug, Copy, Eq, PartialEq, Clone, Ord, PartialOrd)]
#[repr(u8)]
pub enum Op {
    Ldi,
    Mov,
    Add,
    Sub,
    And,
    Or,
    Xor,
    Not,
    Shl,
    Shr,
    Sqr,
    Ld,
    St,
    Jmp,
    Jz,
    Jnz,
    Jc,
    Jnc,
    Jn,
    Jv,
    Call,
    Ret,
    Halt,
    Cmp,
    Ldr,
    Str,
}

#[derive(Debug, Copy, Eq, PartialEq, Clone, Ord, PartialOrd)]
pub struct Ins {
    pub op: Op,
    pub a: u8,
    pub b: u8,
}

fn number(token: &str, signed: bool) -> Result<u8, String> {
    let (digits, radix) = if let Some(d) = token
        .strip_prefix("0x")
        .or_else(|| token.strip_prefix("0X"))
    {
        (d, 16)
    } else if let Some(d) = token
        .strip_prefix("0b")
        .or_else(|| token.strip_prefix("0B"))
    {
        (d, 2)
    } else {
        (token, 10)
    };
    if radix != 10 && !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(format!("invalid radix literal {token:?}"));
    }
    let low = if signed { -128 } else { 0 };
    i16::from_str_radix(digits, radix)
        .ok()
        .filter(|v| (low..=255).contains(v))
        .map(|v| v as u8)
        .ok_or_else(|| format!("invalid byte {token:?}, expected {low}..255"))
}

fn register(token: &str) -> Result<u8, String> {
    token
        .strip_prefix(['r', 'R'])
        .filter(|s| s.bytes().all(|b| b.is_ascii_digit()))
        .and_then(|s| s.parse::<u8>().ok())
        .filter(|&v| v < 16)
        .ok_or_else(|| format!("expected R0 through R15, found {token:?}"))
}

fn instruction(line: &str, labels: &BTreeMap<&str, u8>, size: usize) -> Result<Ins, String> {
    use Op::*;
    let (name, args) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
    let op = match name.to_ascii_uppercase().as_str() {
        "LDI" => Ldi,
        "MOV" => Mov,
        "ADD" => Add,
        "SUB" => Sub,
        "AND" => And,
        "OR" => Or,
        "XOR" => Xor,
        "NOT" => Not,
        "SHL" => Shl,
        "SHR" => Shr,
        "SQR" => Sqr,
        "LDR" => Ldr,
        "STR" => Str,
        "LD" => Ld,
        "ST" => St,
        "JMP" => Jmp,
        "JZ" => Jz,
        "JNZ" => Jnz,
        "JC" => Jc,
        "JNC" => Jnc,
        "JN" => Jn,
        "JV" => Jv,
        "CALL" => Call,
        "RET" => Ret,
        "HALT" => Halt,
        "CMP" => Cmp,
        _ => return Err(format!("unknown instruction {name}")),
    };
    let args = if args.trim().is_empty() {
        vec![]
    } else {
        args.split(',').map(str::trim).collect::<Vec<_>>()
    };
    let (a, b) = match (op, args.as_slice()) {
        (Ret | Halt, []) => (0, 0),
        (Not | Shl | Shr | Sqr, [a]) => (register(a)?, 0),
        (Mov | Add | Sub | Cmp | And | Or | Xor | Ldr | Str, [a, b]) => {
            (register(a)?, register(b)?)
        }
        (Ldi | Ld | St, [a, b]) => (register(a)?, number(b, op == Ldi)?),
        (Jmp | Jz | Jnz | Jc | Jnc | Jn | Jv | Call, [target]) => {
            let addr = if let Some(&v) = labels.get(target) {
                v
            } else {
                number(target, false).map_err(|_| format!("unknown target {target:?}"))?
            };
            if addr as usize >= size {
                return Err(format!("target {target} outside program"));
            }
            (0, addr)
        }
        _ => return Err(format!("wrong operands for {name}")),
    };
    Ok(Ins { op, a, b })
}

/// Assemble one instruction per line. Labels are case-sensitive. A
/// semicolon starts a comment. Only LDI accepts signed byte literals.
pub fn assemble(source: &str) -> Result<Vec<Ins>, String> {
    let mut labels = BTreeMap::new();
    let mut lines = Vec::new();
    for (n, raw) in source.lines().enumerate() {
        let n = n + 1;
        let mut code = raw.split(';').next().unwrap().trim();
        if code.is_empty() {
            continue;
        }
        let pc = u8::try_from(lines.len())
            .map_err(|_| format!("line {n} exceeds the 256-instruction ROM"))?;
        if let Some((label, rest)) = code.split_once(':') {
            let label = label.trim();
            if label.is_empty()
                || !label.bytes().enumerate().all(|(i, b)| {
                    b == b'_' || b.is_ascii_alphabetic() || i > 0 && b.is_ascii_digit()
                })
            {
                return Err(format!("line {n} has invalid label {label:?}"));
            }
            if labels.insert(label, pc).is_some() {
                return Err(format!("line {n} repeats label {label}"));
            }
            code = rest.trim();
        }
        if !code.is_empty() {
            lines.push((n, code));
        }
    }
    if lines.is_empty() {
        return Err("empty program".into());
    }
    lines
        .iter()
        .map(|(n, line)| {
            instruction(line, &labels, lines.len()).map_err(|e| format!("line {n} {e}"))
        })
        .collect()
}

/// Independent Q3.4 arithmetic. Widen before squaring and keep the orbit
/// in signed integers. The escaped norm can reach 254. For accepted
/// samples the next x and y stay in the signed byte range.
pub fn golden() -> [u8; 8] {
    let square = |a: i32| ((a * a + 8) / 16).min(127);
    std::array::from_fn(|row| {
        let cy = 15 - 5 * row as i32;
        let mut pixels = 0;
        for col in 0..8 {
            let cx = -32 + 6 * col;
            let (mut x, mut y) = (cx, cy);
            let inside = (0..9).all(|_| {
                let xx = square(x);
                let yy = square(y);
                if xx + yy > 64 {
                    return false;
                }
                (x, y) = (xx - yy + cx, square(x + y) - xx - yy + cy);
                true
            });
            pixels = pixels * 2 + u8::from(inside);
        }
        pixels
    })
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Machine {
    pub pc: u8,
    pub regs: [u8; 16],
    pub mem: [u8; 256],
    pub z: bool,
    pub c: bool,
    pub n: bool,
    pub v: bool,
    pub halted: bool,
    multiplier: bool,
    square: Option<u8>,
}

impl Default for Machine {
    fn default() -> Self {
        Self {
            pc: 0,
            regs: [0; 16],
            mem: [0; 256],
            z: false,
            c: false,
            n: false,
            v: false,
            halted: false,
            multiplier: false,
            square: None,
        }
    }
}

impl Machine {
    pub fn with_square(address: u8) -> Self {
        Self {
            square: Some(address),
            ..Self::default()
        }
    }

    fn read(&self, address: u8) -> u8 {
        let data = self.mem[address as usize];
        if Some(address) == self.square {
            let v = i32::from(data as i8);
            ((v * v + 8) / 16).min(127) as u8
        } else {
            data
        }
    }
    pub fn with_multiplier() -> Self {
        Self {
            multiplier: true,
            ..Self::default()
        }
    }

    // Independent instruction model. The circuit computes this value
    // from latched operand bits using a structural multiplier.
    fn store(&mut self, address: usize, data: u8) {
        if self.multiplier && (0xec..=0xef).contains(&address) {
            if address < 0xee {
                self.mem[address] = data;
                let a = i16::from(self.mem[0xec] as i8);
                let b = i16::from(self.mem[0xed] as i8);
                self.mem[0xee..=0xef].copy_from_slice(&(a * b).to_le_bytes());
            }
        } else {
            self.mem[address] = data;
        }
    }

    pub fn step(&mut self, rom: &[Ins]) {
        use Op::*;
        if self.halted {
            return;
        }
        // Unused instruction addresses contain HALT.
        let Some(&Ins { op, a, b }) = rom.get(self.pc as usize) else {
            self.halted = true;
            return;
        };
        let dst = a as usize;
        let src = b as usize;
        let x = self.regs[dst];
        let mut next = self.pc.wrapping_add(1);
        match op {
            Halt => {
                self.halted = true;
                return;
            }
            Ldi => self.regs[dst] = b,
            Mov => self.regs[dst] = self.regs[src],
            Ld => self.regs[dst] = self.read(b),
            St => self.store(src, x),
            Ldr => self.regs[dst] = self.read(self.regs[src]),
            Str => self.store(self.regs[src] as usize, x),
            Ret => next = self.regs[15],
            Call => {
                self.regs[15] = next;
                next = b;
            }
            Jmp => next = b,
            Jz | Jnz | Jc | Jnc | Jn | Jv => {
                let taken = match op {
                    Jz => self.z,
                    Jnz => !self.z,
                    Jc => self.c,
                    Jnc => !self.c,
                    Jn => self.n,
                    Jv => self.v,
                    _ => unreachable!(),
                };
                if taken {
                    next = b;
                }
            }
            Add | Sub | Cmp | Shl | Shr | Sqr | And | Or | Xor | Not => {
                self.c = false;
                self.v = false;
                let value = match op {
                    Add => {
                        let rhs = self.regs[src];
                        self.v = (x as i8).overflowing_add(rhs as i8).1;
                        let (sum, carry) = x.overflowing_add(rhs);
                        self.c = carry;
                        sum
                    }
                    Sub | Cmp => {
                        let rhs = self.regs[src];
                        self.v = (x as i8).overflowing_sub(rhs as i8).1;
                        self.c = x >= rhs;
                        x.wrapping_sub(rhs)
                    }
                    Shl => {
                        self.c = x & 128 != 0;
                        x << 1
                    }
                    Shr => {
                        self.c = x & 1 != 0;
                        x >> 1
                    }
                    Sqr => {
                        let raw = i16::from(x as i8);
                        ((raw * raw + 8) >> 4).min(127) as u8
                    }
                    And => x & self.regs[src],
                    Or => x | self.regs[src],
                    Xor => x ^ self.regs[src],
                    Not => !x,
                    _ => unreachable!(),
                };
                self.n = value & 128 != 0;
                self.z = value == 0;
                if op != Cmp {
                    self.regs[dst] = value
                }
            }
        }
        self.pc = next;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Compute the mathematical recurrence directly. No square instruction,
    // rounding, saturation, or (x+y)^2 identity is involved in this check.
    fn floating_reference() -> [u8; 8] {
        std::array::from_fn(|row| {
            let ci = 0.9375 - 0.3125 * row as f64;
            let mut byte = 0;
            'pixel: for col in 0..8 {
                let cr = -2.0 + 0.375 * col as f64;
                let (mut re, mut im) = (0.0, 0.0);
                for _ in 0..9 {
                    (re, im) = (re * re - im * im + cr, 2.0 * re * im + ci);
                    if re * re + im * im > 4.0 {
                        continue 'pixel;
                    }
                }
                byte |= 128 >> col;
            }
            byte
        })
    }

    #[test]
    fn render_matches_fixed_and_floating_point() {
        let rom = assemble(SOURCE).unwrap();
        let mut machine = Machine::default();
        let mut written = [false; 2];
        let mut reads = [0usize; 2];
        let mut rows = 0;
        for _ in 0..10_000 {
            if machine.halted {
                break;
            }
            let ins = rom[machine.pc as usize];
            let addr = ins.b as usize;
            match ins.op {
                Op::St if addr < 2 => written[addr] = true,
                Op::St => {
                    assert_eq!(addr, 0xf0 + rows);
                    rows += 1;
                }
                Op::Ld => {
                    assert!(written[addr]);
                    reads[addr] += 1;
                }
                _ => (),
            }
            machine.step(&rom);
        }
        assert!(machine.halted);
        assert_eq!(rows, 8);
        assert!(reads.iter().all(|&n| n >= 64));
        assert_eq!(golden(), floating_reference());
        assert_eq!(machine.mem[0xf0..0xf8], golden());
        let held = machine.clone();
        machine.step(&rom);
        assert_eq!(machine, held);
    }

    #[test]
    fn assembler_addresses_and_diagnostics() {
        let text =
            "start: ldi r4, -1 ; signed literal\n call line\n jmp start\nline: st R4, 0xff\n ret";
        let rom = assemble(text).unwrap();
        assert_eq!(
            rom[0],
            Ins {
                op: Op::Ldi,
                a: 4,
                b: 255
            }
        );
        assert_eq!(rom[1].b, 3);
        let mut m = Machine::default();
        for _ in 0..5 {
            m.step(&rom)
        }
        assert_eq!((m.pc, m.regs[15], m.mem[255]), (0, 2, 255));
        for bad in [
            "",
            "ldi r1, -129",
            "ld r1,-1",
            "st r16,0",
            "xor r1,4",
            "sqr r0,r1",
            "jmp unknown",
            "jmp 1",
            "ret extra",
            "q: halt\nq: halt",
        ] {
            assert!(assemble(bad).is_err(), "{bad}");
        }
        assert!(assemble(&"halt\n".repeat(256)).is_ok());
        assert!(assemble(&"halt\n".repeat(257)).is_err());
    }

    #[test]
    fn flags_match_wide_signed_and_unsigned_arithmetic() {
        for op in [Op::Add, Op::Sub, Op::Cmp] {
            for x in 0..=u8::MAX {
                for y in 0..=u8::MAX {
                    let mut m = Machine::default();
                    m.regs[0] = x;
                    m.regs[1] = y;
                    let calc = |a: i16, b: i16| if op == Op::Add { a + b } else { a - b };
                    let unsigned = calc(x.into(), y.into());
                    let signed = calc(i16::from(x as i8), i16::from(y as i8));
                    let result = unsigned as u8;
                    m.step(&[Ins { op, a: 0, b: 1 }]);
                    assert_eq!(m.regs[0], if op == Op::Cmp { x } else { result });
                    assert_eq!((m.z, m.n), (result == 0, result >= 128));
                    assert_eq!(
                        m.c,
                        if op == Op::Add {
                            unsigned > 255
                        } else {
                            unsigned >= 0
                        }
                    );
                    assert_eq!(m.v, !(-128..=127).contains(&signed));
                }
            }
        }
    }

    #[test]
    fn boolean_shift_and_branch_conditions() {
        use Op::*;
        for (op, want, carry) in [
            (And, 0x01, false),
            (Or, 0x8f, false),
            (Xor, 0x8e, false),
            (Not, 0x7e, false),
            (Shl, 2, true),
            (Shr, 0x40, true),
        ] {
            let mut m = Machine {
                v: true,
                c: true,
                ..Machine::default()
            };
            m.regs[0] = 0x81;
            m.regs[1] = 0x0f;
            m.step(&[Ins { op, a: 0, b: 1 }]);
            assert_eq!(m.regs[0], want);
            assert_eq!((m.c, m.v, m.n, m.z), (carry, false, want >= 128, false));
        }
        for (op, positive) in [
            (Jc, true),
            (Jnc, false),
            (Jz, true),
            (Jnz, false),
            (Jv, true),
            (Jn, true),
        ] {
            for active in [false, true] {
                let mut m = Machine {
                    c: active,
                    z: active,
                    n: active,
                    v: active,
                    ..Machine::default()
                };
                m.step(&[Ins { op, a: 0, b: 7 }]);
                assert_eq!(m.pc, if positive == active { 7 } else { 1 });
                m.step(&[]);
                assert!(m.halted);
            }
        }
    }

    #[test]
    fn square_rounds_and_saturates_all_input_bytes() {
        for byte in 0..=255u8 {
            let mut m = Machine {
                c: true,
                v: true,
                ..Machine::default()
            };
            m.regs[0] = byte;
            m.step(&[Ins {
                op: Op::Sqr,
                a: 0,
                b: 0,
            }]);
            let a = f64::from(byte as i8) / 16.0;
            let expected = (a * a * 16.0).round().min(127.0) as u8;
            assert_eq!(m.regs[0], expected);
            assert_eq!((m.z, m.c, m.v, m.n), (expected == 0, false, false, false));
        }
    }
}
