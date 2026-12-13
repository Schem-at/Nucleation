use super::*;
use isa::Op;
use nucleation_hdl::blif::{fold, parse_blif};
use reference::{Model, State};
use std::collections::HashMap;

/// Evaluate the generated ROM and datapath independently of placement, over
/// every instruction byte and boundary values on each side of the sign bit.
#[test]
fn every_instruction_matches_the_isa() {
    for width in [8, 16] {
        let parsed = parse_blif(&isa::blif(width, None, false)).unwrap();
        let (nodes, constants) = fold(&parsed).unwrap();
        let top = 1 << (width - 1);
        let mask = u16::MAX >> (16 - width);
        let mut values = constants;
        for code in 0u8..=255 {
            let pc = code & 7;
            let mut rom = [!code; 8];
            rom[pc as usize] = code;
            for (i, byte) in rom.iter().enumerate() {
                for b in 0..8 {
                    values.insert(format!("rom[{}]", 8 * i + b), (byte >> b) & 1);
                }
            }
            for i in 0..3 {
                values.insert(format!("pc[{i}]"), (pc >> i) & 1);
            }
            for acc in [0, 1, 15, 16, 31, top - 1, top, mask - 1, mask] {
                for i in 0..width {
                    values.insert(format!("acc[{i}]"), ((acc >> i) & 1) as u8);
                }
                evaluate(&nodes, &mut values);
                let mut want = State { acc, pc };
                want.step(width, &rom);
                let mut got = 0u32;
                for (i, latch) in parsed.latches.iter().enumerate() {
                    got |= u32::from(values[&latch.input]) << i;
                }
                assert_eq!(
                    got,
                    u32::from(want.acc) | (u32::from(want.pc) << width),
                    "width {width} opcode {code:#x} accumulator {acc}"
                );
                assert_eq!(values["emit"] != 0, Op::decode(code) == Op::Out);
                assert_eq!(values["halted"] != 0, Op::decode(code) == Op::Halt);
            }
        }
    }
}

fn evaluate(nodes: &[(String, nucleation_hdl::blif::Node)], values: &mut HashMap<String, u8>) {
    for (name, (args, table, _)) in nodes {
        let index = args
            .iter()
            .enumerate()
            .fold(0, |n, (i, input)| n | (usize::from(values[input]) << i));
        values.insert(name.clone(), u8::from(table[index]));
    }
}

#[test]
fn pipeline_fill_flush_and_halt_hold_match_the_generated_latches() {
    for (rom, cycles, expected) in [
        (COUNTDOWN, 21, vec![42]),
        (WRAP, 10, vec![255, 21]),
        (WALK, 36, vec![1, 2, 4, 8, 16, 32, 64, 128]),
    ] {
        let parsed = parse_blif(&isa::blif(8, Some(&rom), true)).unwrap();
        let (nodes, mut values) = fold(&parsed).unwrap();
        let mut model = Model::reset(true);
        let mut outputs = Vec::new();
        let mut state = 0u32;
        for k in 0..cycles {
            for (i, ff) in parsed.latches.iter().enumerate() {
                values.insert(ff.output.clone(), ((state >> i) & 1) as u8);
            }
            evaluate(&nodes, &mut values);
            if values["emit"] != 0 {
                outputs.push(state & 255);
            }
            assert_eq!(values["halted"] != 0, k == cycles - 1);
            state = parsed
                .latches
                .iter()
                .enumerate()
                .fold(0, |v, (i, ff)| v | (u32::from(values[&ff.input]) << i));
            model = model.next(8, &rom);
            assert_eq!(state, model.latches(8), "cycle {k}");
        }
        assert_eq!(outputs, expected);
    }
}

#[test]
fn programs_parse_without_silent_padding() {
    assert_eq!(program("053f810f602cc0e0").unwrap(), COUNTDOWN);
    assert!(program("0102").is_err());
    assert!(program("053f810f602cc0zz").is_err());
}

#[cfg(feature = "mc-tick")]
#[test]
fn switch_programs_execute_on_one_physical_processor() {
    let netlist = isa::blif(8, None, false);
    let c =
        nucleation_hdl::compile_blif_with_layout(&netlist, "cpu8", &panel(8, true, false)).unwrap();
    assert_eq!(c.levers.len(), 64);
    let period = default_period(&c, true);
    assert!(period >= 600);
    for rom in [COUNTDOWN, WRAP] {
        verify(&c, 8, &rom, period, 32).unwrap();
    }
}

#[test]
fn assembly_roundtrips_the_programs() {
    for (source, rom) in [
        (include_str!("programs/countdown.asm"), COUNTDOWN),
        (include_str!("programs/wrap.asm"), WRAP),
        (include_str!("programs/walk.asm"), WALK),
    ] {
        assert_eq!(assembler::assemble(source).unwrap(), rom);
    }
    assert_eq!(assembler::assemble("# comments and mixed case\nstart:\n lDi 0b101\n jmp end\n ADD -0x10\n end: jnz start # backward").unwrap(),[5,0xa3,0x30,0x80,0xe0,0xe0,0xe0,0xe0]);
}

#[test]
fn invalid_assembly_explains_source_errors() {
    for (source, reason) in [
        ("# nothing", "no instructions"),
        ("LDI 32", "outside 0..=31"),
        ("ADD -17", "outside -16..=15"),
        ("JNZ 8", "outside 0..=7"),
        ("JMP missing", "undefined label 'missing'"),
        ("OUT 1", "takes no operand"),
        ("LDI", "requires an operand"),
        ("XOR 1 2", "extra operand"),
        ("LDI 0xgg", "expected a number"),
        ("not-a-label: HALT", "invalid label"),
        ("top: OUT\ntop: HALT", "line 2: duplicate label"),
        ("OUT\n# skip\nNOP", "line 3: unknown instruction"),
        (
            "OUT\nOUT\nOUT\nOUT\nOUT\nOUT\nOUT\nOUT\nHALT",
            "line 9: program exceeds",
        ),
    ] {
        let err = assembler::assemble(source).unwrap_err();
        assert!(err.contains(reason), "{err}");
    }
}

#[test]
fn fill_counts_the_width_without_a_literal_width() {
    let image = program("fill").unwrap();
    for width in [8, 16] {
        let mut state = State::default();
        let mut masks = Vec::new();
        for _ in 0..128 {
            let op = Op::decode(image[state.pc as usize]);
            if op == Op::Out {
                masks.push(state.acc);
            }
            if op == Op::Halt {
                break;
            }
            state.step(width, &image);
        }
        assert_eq!(state.acc, 0);
        assert_eq!(Op::decode(image[state.pc as usize]), Op::Halt);
        assert_eq!(
            masks,
            (0..=width)
                .map(|bits| ((1u32 << bits) - 1) as u16)
                .collect::<Vec<_>>()
        );
    }
}

#[cfg(feature = "mc-tick")]
#[test]
fn assembled_program_drives_the_sixteen_bit_pipeline() {
    let rom = assembler::assemble(include_str!("programs/wrap.asm")).unwrap();
    let netlist = isa::blif(16, Some(&rom), true);
    let c = nucleation_hdl::compile_blif_with_layout(&netlist, "cpu16", &panel(16, false, true))
        .unwrap();
    assert_eq!(c.latches.len(), 16 + 3 + 8 + 1);
    verify(&c, 16, &rom, default_period(&c, true), 16).unwrap();
}
