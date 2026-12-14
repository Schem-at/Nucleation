use super::*;
use nucleation_hdl::pla::TORCH;

#[test]
fn only_the_program_bits_change() {
    let mut chip = board(None).unwrap();
    let bits = program::patch(&[0; 256]).unwrap();
    assert_eq!(bits.len(), 256 * 17);
    let mut other = chip.build.cells.clone();
    for &(pos, zero) in &bits {
        assert_eq!(other.remove(&pos).as_deref(), Some(zero));
    }
    let ports = chip.inputs.clone();
    let outputs = chip.outputs.clone();
    for &(_, src) in PROGRAMS {
        let words = isa::fetch_words(&assemble(src).unwrap()).unwrap();
        install(&mut chip, &words).unwrap();
        assert_eq!(other.len() + bits.len(), chip.build.cells.len());
        assert!(other
            .iter()
            .all(|(pos, state)| chip.build.cells.get(pos) == Some(state)));
        assert_eq!(ports, chip.inputs);
        assert_eq!(outputs, chip.outputs);
        // Read back every bit, including the HALT padding left by
        // installing a shorter program over a longer one.
        for (i, &(pos, zero)) in bits.iter().enumerate() {
            let one = words[i / 17] >> (i % 17) & 1 != 0;
            assert_eq!(chip.build.cells[&pos], if one { TORCH } else { zero });
        }
        assert_eq!(install(&mut chip, &words).unwrap(), 0);
    }
}

fn clock(chip: &mut Tile, source: &str, period: u64, limit: usize) -> run::Report {
    let bytes = rom(&assemble(source).unwrap()).unwrap();
    let program = load(&bytes).unwrap();
    install(chip, &isa::fetch_words(&program).unwrap()).unwrap();
    run::verify(chip, &program, period, limit).unwrap()
}

#[test]
#[cfg_attr(debug_assertions, ignore = "clock physical RAM in release mode")]
fn high_addresses_flags_and_flushes() {
    // Start above the top of any sample program. Test a high return
    // address, an immediate overflow branch and prevent writes by the
    // discarded instructions. Check both bit 7 and bit 0 of the address.
    let mut s = String::from("JMP high\nST R0, 0xf0\ninc: ADD R0,R1\nRET\n");
    s.push_str(&"HALT\n".repeat(236));
    s.push_str(
        "high: LDI R0,127
                LDI R1,1
                CALL inc
                JV ok
                HALT
            ok: LDI R2,255
                STR R0,R2
                LD R3,255
                ST R3,0xf0
                LDR R4,R2
                ST R4,0xf7
                JMP last
                ST R1,0xf0
                HALT
                HALT
            last: HALT",
    );
    assert_eq!(assemble(&s).unwrap().len(), 256);
    let mut chip = board(None).unwrap();
    let r = clock(&mut chip, &s, 560, 32);
    assert_eq!(r.lamps, 0x8000000000000080);
    // The fetch following address 255 wraps to zero. Check the link
    // also wraps, without executing the instructions at the wrong PC.
    let code = "LDI R15,0xaa
                JMP last
                ST R15,0xf0
          show: ST R15,0xf0
                LDI R2,0xaa
                LDI R3,0xaa
                XOR R2,R3
                JZ done
                ST R3,0xf0
          done: HALT\n"
        .to_owned()
        + &"HALT\n".repeat(245)
        + "last: CALL show";
    let r = clock(&mut chip, &code, 340, 16);
    // JMP and CALL redirect immediately. Only the taken JZ flushes.
    assert_eq!((r.instructions, r.edges), (9, 10));
    assert_eq!(r.lamps, 0);
}

#[test]
#[ignore = "run all physical programs through HALT and one quiet period"]
fn cartridges() {
    let mut chip = board(Some(PERIOD)).unwrap();
    for &(name, src) in PROGRAMS {
        let (ins, edges, lamps) = match name {
            "mandelbrot" => (5892, 5972, u64::from_be_bytes(crate::isa::golden())),
            "fibonacci" => (135, 153, 0x1522375990e97962),
            "sort" => (394, 419, 0x80cefc000125257f),
            "matrix" => (741, 832, 0x25f160d4626d0d3f),
            _ => unreachable!(),
        };
        let r = clock(&mut chip, src, PERIOD, edges + 1);
        assert_eq!(
            (r.instructions, r.edges, r.lamps),
            (ins, edges, lamps),
            "{name}"
        );
    }
}

// A carry out of R0 ends the forward store loop. The first reverse load
// goes to the farthest bank and must propagate a one to the sign tap.
// This input was late at 340 GT even though the four demos exercised
// shorter paths. Keep the data and the boundary transition in the test.
#[test]
#[cfg_attr(debug_assertions, ignore = "clock the banked datapath in release mode")]
fn indirect_read_at_the_top_of_ram() {
    let src = "LDI R1,1
             LDI R2,0x35
             LDI R3,0xff
             LDI R0,255
             MOV R4,R0
             XOR R4,R2
             STR R4,R0
             ADD R0,R1
             JNC done
             SUB R0,R1
             LDR R4,R0
             XOR R4,R2
             CMP R4,R0
       done: ST R4,0xf0
             HALT";
    let r = clock(&mut board(Some(PERIOD)).unwrap(), src, PERIOD, 17);
    // The not-taken JNC flushes the speculatively fetched store.
    assert_eq!(
        (r.instructions, r.edges, r.lamps),
        (15, 16, 0xff00000000000000)
    );
}
