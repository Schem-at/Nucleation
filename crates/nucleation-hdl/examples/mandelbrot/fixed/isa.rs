//! Binary program format for the fixed processor. Assembly syntax and the
//! instruction-level reference machine are shared with the other backends.
//! Cartridge opcodes and physical fetch opcodes are independent of
//! the discriminants of the shared `Op` enum.
pub use crate::isa::{Ins, Op};

pub const PROGRAMS: &[(&str, &str)] = &[
    ("mandelbrot", crate::isa::SOURCE),
    ("fibonacci", include_str!("programs/fibonacci.asm")),
    ("sort", include_str!("programs/sort.asm")),
    ("matrix", include_str!("programs/matrix.asm")),
];

#[derive(Copy, Clone)]
enum Operands {
    None,
    Register,
    Pair,
    Byte,
    Target,
}

const OPCODES: &[(Op, u64, Operands)] = {
    use Op::*;
    use Operands::*;
    &[
        (Halt, 0, None),
        (Ldi, 1, Byte),
        (Mov, 2, Pair),
        (Sqr, 3, Register),
        (Add, 4, Pair),
        (Sub, 5, Pair),
        (Cmp, 6, Pair),
        (Xor, 7, Pair),
        (Ld, 8, Byte),
        (St, 9, Byte),
        (Ldr, 10, Pair),
        (Str, 11, Pair),
        (Jmp, 12, Target),
        (Call, 13, Target),
        (Ret, 14, None),
        (Jz, 16, Target),
        (Jnz, 17, Target),
        (Jc, 18, Target),
        (Jnc, 19, Target),
        (Jn, 20, Target),
        (Jv, 21, Target),
    ]
};

/// Five low bits of an instruction in a cartridge file.
pub fn opcode(op: Op) -> Result<u64, String> {
    encode(Ins { op, a: 0, b: 0 })
}

// Bit 4 on the ROM bus selects the next PC. The upper bank contains
// jumps, calls, returns and usually-taken conditions. RET ignores its
// predicted PC while waiting for R15. Keep the cartridge encoding stable
// and remap only the five opcode wires when loading.
pub fn fetch_opcode(op: Op) -> u64 {
    match op {
        Op::Jc => 12,
        Op::Jn => 13,
        Op::Jz => 14,
        Op::Jv => 15,
        Op::Jmp => 22,
        Op::Call => 23,
        Op::Jnc => 28,
        Op::Jnz => 30,
        Op::Ret => 31,
        _ => opcode(op).unwrap(),
    }
}

/// Convert validated instructions into physical ROM words.
pub fn fetch_words(rom: &[Ins]) -> Result<[u64; 256], String> {
    let mut words = image(rom)?;
    for (word, ins) in words.iter_mut().zip(rom) {
        *word = (*word & !31) | fetch_opcode(ins.op);
    }
    Ok(words)
}

/// Pack an opcode in bits 0..4, register A in 5..8, and operand B in
/// 9..16. Unused fields must be zero, including both fields of RET.
pub fn encode(Ins { op, a, b }: Ins) -> Result<u64, String> {
    let &(_, code, operands) = OPCODES
        .iter()
        .find(|&&(key, _, _)| key == op)
        .ok_or_else(|| format!("unsupported fixed processor instruction {op:?}"))?;
    let valid = match operands {
        Operands::None => a == 0 && b == 0,
        Operands::Register => a < 16 && b == 0,
        Operands::Pair => a < 16 && b < 16,
        Operands::Byte => a < 16,
        Operands::Target => a == 0,
    };
    if !valid {
        return Err(format!("invalid operands for {op:?} (a={a}, b={b})"));
    }
    Ok(code | u64::from(a) << 5 | u64::from(b) << 9)
}

/// Decode one instruction, rejecting reserved opcodes, high bits and unused operands.
pub fn decode(word: u64) -> Result<Ins, String> {
    if word >= 1 << 17 {
        return Err(format!("word {word:#x} exceeds 17 bits"));
    }
    let code = word & 31;
    let &(op, _, _) = OPCODES
        .iter()
        .find(|&&(_, value, _)| value == code)
        .ok_or_else(|| format!("unknown opcode {code}"))?;
    let ins = Ins {
        op,
        a: ((word >> 5) & 15) as u8,
        b: (word >> 9) as u8,
    };
    encode(ins)?;
    Ok(ins)
}

/// Build a complete ROM. Every unused address contains HALT.
pub fn image(rom: &[Ins]) -> Result<[u64; 256], String> {
    if !(1..=256).contains(&rom.len()) {
        return Err(format!("expected 1 to 256 instructions, got {}", rom.len()));
    }
    let mut words = [0; 256];
    for (pc, &ins) in rom.iter().enumerate() {
        words[pc] = encode(ins).map_err(|e| format!("PC {pc} {e}"))?;
    }
    Ok(words)
}

/// Write a 768-byte cartridge, including zero-filled HALT words.
/// Each instruction is stored as three bytes in little-endian order.
pub fn rom(program: &[Ins]) -> Result<[u8; 768], String> {
    let mut bytes = [0; 768];
    for (dest, word) in bytes.chunks_mut(3).zip(image(program)?) {
        dest.copy_from_slice(&word.to_le_bytes()[..3]);
    }
    Ok(bytes)
}

/// Read and validate all 256 instructions, including any trailing HALTs.
pub fn load(bytes: &[u8]) -> Result<Vec<Ins>, String> {
    if bytes.len() != 768 {
        return Err(format!("expected 768 ROM bytes, got {}", bytes.len()));
    }
    bytes
        .chunks(3)
        .enumerate()
        .map(|(pc, b)| {
            let word = u64::from(b[0]) | u64::from(b[1]) << 8 | u64::from(b[2]) << 16;
            decode(word).map_err(|e| format!("PC {pc} {e}"))
        })
        .collect()
}

/// Resolve labels, then reject instructions the fixed decoder cannot execute.
pub fn assemble(src: &str) -> Result<Vec<Ins>, String> {
    let rom = crate::isa::assemble(src)?;
    image(&rom)?;
    Ok(rom)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::isa::{golden, Machine};

    fn source(name: &str) -> &'static str {
        PROGRAMS.iter().find(|(n, _)| *n == name).unwrap().1
    }

    // Exercise the ROM, including its padding, through the independent ISA
    // model. No instruction labels or operands survive outside the words.
    fn binary(src: &str) -> [Ins; 256] {
        let program = assemble(src).unwrap();
        let words = image(&program).unwrap();
        let decoded = words.map(|word| decode(word).unwrap());
        assert_eq!(load(&rom(&program).unwrap()).unwrap(), decoded);
        assert_eq!(&decoded[..program.len()], program);
        assert!(decoded[program.len()..].iter().all(|i| i.op == Op::Halt));
        decoded
    }

    fn run(m: &mut Machine, rom: &[Ins]) -> usize {
        for n in 1..=10_000 {
            m.step(rom);
            if m.halted {
                return n;
            }
        }
        panic!("program did not halt at PC {}", m.pc);
    }

    #[test]
    fn fetch_opcodes_keep_the_prediction_bit_and_unique_decodes() {
        use Op::*;
        let mut seen = [false; 32];
        for &(op, code, _) in OPCODES {
            let fetch = fetch_opcode(op);
            assert!(!seen[fetch as usize], "{op:?}");
            seen[fetch as usize] = true;
            assert_eq!(fetch & 16 != 0, matches!(op, Jmp | Call | Ret | Jnz | Jnc));
            let ins = Ins { op, a: 0, b: 0 };
            assert_eq!(fetch_words(&[ins]).unwrap()[0], fetch);
            assert_eq!(rom(&[ins]).unwrap()[0], code as u8);
        }
        assert_eq!(fetch_opcode(Jz) ^ fetch_opcode(Jnz), 16);
        assert_eq!(fetch_opcode(Jc) ^ fetch_opcode(Jnc), 16);
    }

    #[test]
    fn packed_words_and_rom_limits() {
        let src = "LDI R15, -1\nLDR R10, R14\nJC 4\nRET\nHALT";
        let words = image(&assemble(src).unwrap()).unwrap();
        assert_eq!(&words[..5], &[0x1ffe1, 0x1d4a, 0x812, 14, 0]);
        assert!(words[5..].iter().all(|&word| word == 0));
        assert_eq!(opcode(Op::Jv), Ok(21));
        for bad in ["SHR R1", "AND R1,R2", "JMP 1", "ADD R0,R16"] {
            assert!(assemble(bad).is_err(), "{bad}");
        }
        for word in [15, 22, 1 << 17, 32, 3 | (1 << 9), 7 | (16 << 9), 12 | 32] {
            assert!(decode(word).is_err(), "{word:#x}");
        }
        assert!(image(&[]).is_err());
        let src = format!("JMP last\n{}last: HALT", "LDI R2, 1\n".repeat(254));
        let rom = binary(&src);
        assert!(image(&[rom[0]; 257]).is_err());
        let mut m = Machine::default();
        assert_eq!(run(&mut m, &rom), 2);
        assert_eq!((m.pc, m.regs[2]), (255, 0));
    }

    #[test]
    fn cartridge_layout_and_invalid_words() {
        let program = assemble("LDI R15, -1\nLDR R10, R14\nJC 4\nRET\nHALT").unwrap();
        let mut bytes = rom(&program).unwrap();
        assert_eq!(
            &bytes[..12],
            &[0xe1, 0xff, 1, 0x4a, 0x1d, 0, 0x12, 8, 0, 14, 0, 0]
        );
        assert!(bytes[12..].iter().all(|&b| b == 0));
        assert_eq!(rom(&load(&bytes).unwrap()).unwrap(), bytes);
        for len in [0, 767, 769] {
            assert!(load(&vec![0; len]).is_err());
        }
        for word in [
            15u32,
            22,
            1 << 17,
            1 << 23,
            14 | 32,
            3 | (1 << 9),
            7 | (16 << 9),
            12 | 32,
        ] {
            bytes[765..].copy_from_slice(&word.to_le_bytes()[..3]);
            assert!(
                load(&bytes).unwrap_err().starts_with("PC 255 "),
                "{word:#x}"
            );
        }
    }

    fn product(a: [u8; 8]) -> [u8; 8] {
        let mut out = [0; 8];
        for i in 0..4 {
            let row = i / 2 * 2;
            let col = 4 + i % 2;
            let mul = |r: usize, c: usize| u16::from(a[r]) * u16::from(a[c]);
            let cell = mul(row, col).wrapping_add(mul(row + 1, col + 2));
            out[i * 2..i * 2 + 2].copy_from_slice(&cell.to_be_bytes());
        }
        out
    }

    #[test]
    fn program_images() {
        for &(name, src) in PROGRAMS {
            let rom = binary(src);
            let mut m = Machine::default();
            let steps = run(&mut m, &rom);
            let expected = match name {
                "mandelbrot" => {
                    assert_eq!(assemble(src).unwrap().len(), 54);
                    assert_eq!(steps, 5892);
                    golden()
                }
                "fibonacci" => [21, 34, 55, 89, 144, 233, 121, 98],
                "sort" => [128, 206, 252, 0, 1, 37, 37, 127],
                "matrix" => {
                    assert_eq!(m.regs[14], 64);
                    assert_eq!(m.mem[63], m.regs[15]);
                    product([255, 127, 128, 3, 192, 23, 207, 149])
                }
                _ => panic!("missing reference for {name}"),
            };
            assert_eq!(&m.mem[240..248], &expected, "{name}");
        }
    }

    #[test]
    fn programs_accept_different_inputs_in_ram() {
        // Skip the sample data stores and supply the eight bytes at reset.
        let sort = binary(source("sort").split_once("\nsort:").unwrap().1);
        let matrix = binary(source("matrix").split_once("\nmatrix:").unwrap().1);
        let mut seed = 7u32;
        for _ in 0..256 {
            let input: [u8; 8] = std::array::from_fn(|_| {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                (seed >> 24) as u8
            });
            let mut m = Machine::default();
            m.mem[..8].copy_from_slice(&input);
            run(&mut m, &matrix);
            assert_eq!(m.mem[240..248], product(input));
            assert_eq!(m.regs[14], 64);
            let mut m = Machine::default();
            m.mem[..8].copy_from_slice(&input);
            run(&mut m, &sort);
            let mut expected = input;
            expected.sort_by_key(|&v| v as i8);
            assert_eq!(m.mem[..8], expected);
            assert_eq!(m.mem[240..248], expected);
        }
    }

    #[test]
    fn multiply_every_byte_pair() {
        let body = source("matrix").split_once("\nmul:").unwrap().1;
        let rom = binary(&format!("CALL mul\nHALT\nmul:{body}"));
        for a in 0..=u8::MAX {
            for b in 0..=u8::MAX {
                let mut m = Machine::default();
                m.regs[0] = a;
                m.regs[1] = b;
                run(&mut m, &rom);
                let value = u16::from_le_bytes([m.regs[2], m.regs[3]]);
                assert_eq!(value, u16::from(a) * u16::from(b), "{a} * {b}");
            }
        }
    }
}
