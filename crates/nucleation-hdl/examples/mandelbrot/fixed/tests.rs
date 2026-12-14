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

// A long RAM sweep first exposed this timing failure. The predicted
// target at 230 and the recovery at 213 both drive instruction bit 16.
// With a 248 GT period, decoder output 65 was still low on edge four.
#[test]
#[cfg_attr(debug_assertions, ignore = "clock the high ROM rows in release mode")]
fn immediate_after_a_high_address_misprediction() {
    let mut src = String::from("JMP 211\n");
    src.push_str(&"HALT\n".repeat(210));
    src.push_str("CMP R3,R1\nJNZ fail\nLDI R0,254\nST R0,240\nHALT\n");
    src.push_str(&"HALT\n".repeat(14));
    src.push_str("fail: LDI R7,0xac\nST R7,240\nHALT");
    let r = clock(&mut board(Some(PERIOD)).unwrap(), &src, PERIOD, 8);
    assert_eq!((r.instructions, r.edges, r.mispredictions), (6, 7, 1));
    assert_eq!(r.lamps, 0xfe00000000000000);
}

// A stride of 73 is coprime to 256. Exercise every PC value and
// the 255 to 0 carry while the oscillator is running. The high bit
// runs alongside the HALT feedback and must never inhibit the clock.
#[test]
#[ignore = "clock every PC value on the physical processor"]
fn all_fetch_addresses_without_bubbles() {
    let mut words = vec![String::from("HALT"); 256];
    let mut pc = 0u8;
    for _ in 1..256 {
        let next = pc.wrapping_add(73);
        words[pc as usize] = format!("JMP {next}");
        pc = next;
    }
    let r = clock(
        &mut board(Some(PERIOD)).unwrap(),
        &words.join("\n"),
        PERIOD,
        257,
    );
    assert_eq!((r.instructions, r.edges, r.lamps), (256, 256, 0));
}

#[test]
#[ignore = "run all physical programs through HALT and one quiet period"]
fn cartridges() {
    let mut chip = board(Some(PERIOD)).unwrap();
    for &(name, src) in PROGRAMS {
        let (ins, edges, lamps) = match name {
            "mandelbrot" => (6844, 6924, u64::from_be_bytes(crate::isa::golden())),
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

// Visit adjacent words on successive iterations, cross every bank
// boundary and read back in reverse. The verifier compares every latch
// on every clock, including cycles where a neighbour must remain still.
#[test]
#[ignore = "write and read all 256 physical bytes"]
fn walk_banked_ram() {
    let src = "LDI R1,1
              LDI R2,0x35
              LDI R0,0
       write: MOV R4,R0
              XOR R4,R2
              STR R4,R0
              ADD R0,R1
              JNC write
        read: SUB R0,R1
              LDR R4,R0
              XOR R4,R2
              CMP R4,R0
              JNZ fail
              CMP R0,R5
              JNZ read
              HALT
        fail: LDI R4,0xff
              ST R4,0xf0
              HALT";
    let r = clock(
        &mut configured(Some(PERIOD), false).unwrap(),
        src,
        PERIOD,
        3335,
    );
    assert_eq!(
        (r.instructions, r.edges, r.lamps),
        (3076, 3334, 0xc5c4c7c6c1c0c3c2)
    );
}

// For every conditional opcode, make one correct prediction and one
// incorrect prediction. Test immediate and retained flags. Both a
// predicted target and predicted fallthrough contain forbidden writes.
#[test]
#[cfg_attr(debug_assertions, ignore = "clock physical branches in release mode")]
fn recover_both_directions_without_writes() {
    let src = "LDI R0,127
               LDI R1,1
               ADD R0,R1
               JV neg
               ST R1,0xf0
          neg: JN check
               LDI R0,0
        check: JC poison
               JZ poison
               JNZ nc
       poison: ST R1,0xf0
               HALT
           nc: JNC eq
               HALT
           eq: CMP R1,R1
               JNC poison
               JNZ poison
               JC zero
               ST R1,0xf0
         zero: JZ clear
               HALT
        clear: JN poison
               JV poison
               ST R0,0xf7
               HALT";
    let r = clock(&mut board(Some(PERIOD)).unwrap(), src, PERIOD, 25);
    assert_eq!((r.instructions, r.edges, r.lamps), (18, 24, 0x80));
    assert_eq!((r.mispredictions, r.returns), (6, 0));
}

// Alternate every bit of A with B held at zero, then alternate B during
// XOR. Measure the physical wires independently of the instruction period.
#[test]
#[cfg_attr(debug_assertions, ignore = "sample every game tick in release mode")]
fn data_loop_delay() {
    let mut chip = board(Some(PERIOD)).unwrap();
    let src = format!(
        "LDI R0,255\nLDI R1,0\nLDI R2,0\n{}{}HALT",
        "ADD R0,R2\nADD R1,R2\n".repeat(3),
        "XOR R2,R0\nXOR R2,R1\n".repeat(4)
    );
    let code = assemble(&src).unwrap();
    install(&mut chip, &isa::fetch_words(&code).unwrap()).unwrap();
    let ports = [
        &chip.outputs["file.q0"],
        &chip.inputs["alu.a"],
        &chip.outputs["file.q1"],
        &chip.inputs["alu.b"],
        &chip.outputs["alu.y"],
        &chip.inputs["file.data"],
    ];
    let mut sim = nucleation_hdl::verify::simulate(&chip.build, 5000).unwrap();
    sim.sim.discard_recording();
    let (x, y, z) = chip.inputs["osc.enable"][0];
    sim.use_block(x, y, z);
    // Begin after the initial switch from literal to arithmetic writeback.
    sim.run_gt(4 * PERIOD);
    let mut prev = ports.map(|p| run::sample(&sim, &p[..8]));
    let mut events = ports.map(|_| Vec::new());
    for t in 4 * PERIOD..17 * PERIOD {
        for (i, p) in ports.iter().enumerate() {
            let value = run::sample(&sim, &p[..8]);
            if prev[i] != value {
                events[i].push((t, value));
                prev[i] = value;
            }
        }
        sim.run_gt(1);
    }
    let check = |from: usize, to: usize, n: usize, budget: u64, end: u64| {
        let trace = |i: usize| &events[i][..events[i].partition_point(|&(t, _)| t < end)];
        assert_eq!(trace(from).len(), n);
        assert_eq!(trace(to).len(), n);
        for (&(sent, word), &(received, got)) in trace(from).iter().zip(trace(to)) {
            assert_eq!(got, word);
            assert!(
                (sent..=sent + budget).contains(&received),
                "ports {from} to {to}: {word:#x} sent at {sent}, received at {received}"
            );
        }
    };
    check(0, 1, 9, 4, 17 * PERIOD);
    check(2, 3, 8, 4, 17 * PERIOD);
    check(4, 5, 17, 18, 17 * PERIOD);
    // The first five changes are the uninterrupted ADD sequence.
    check(0, 5, 5, 38, 9 * PERIOD);
}

// The top of each B tower passes between A wires. An outward step
// here used to power B[0] from A[1] even though the B source was low.
// Check opposite and alternating words through both taps and the ALU.
#[test]
#[cfg_attr(
    debug_assertions,
    ignore = "clock the complete data loop in release mode"
)]
fn store_and_return_taps_are_isolated() {
    let src = "LDI R0,255
               LDI R1,0
               LDI R2,0xaa
               LDI R3,0x55
               XOR R0,R1
               STR R0,R1
               STR R2,R0
               STR R3,R2
               STR R1,R3
               LDR R4,R0
               LDR R5,R2
               ADD R4,R5
               ST R4,0xf0
               LDI R6,1
               STR R2,R6
               LD R7,1
               ST R7,0xf1
               HALT";
    let r = clock(&mut board(Some(PERIOD)).unwrap(), src, PERIOD, 19);
    assert_eq!(
        (r.instructions, r.edges, r.lamps),
        (18, 18, 0xffaa000000000000)
    );
}

// Adjacent stairways can couple a return bit into a read port or the
// nonzero tower. Exercise both paths with one bit set, then clear the
// write rail. The edge verifier also checks the flag taps on every load.
#[test]
#[cfg_attr(
    debug_assertions,
    ignore = "clock both writeback approaches in release mode"
)]
fn folded_writeback_isolates_each_bit() {
    use std::fmt::Write;
    let mut src = String::from("LDI R14,255\n");
    for bit in 0..8 {
        writeln!(src, "LDI R0,{}", 1 << bit).unwrap();
        src.push_str("STR R0,R14\nLDR R15,R14\nXOR R15,R0\n");
        writeln!(src, "ST R0,{}", 0xf0 + bit).unwrap();
    }
    src.push_str("HALT");
    let r = clock(&mut board(Some(PERIOD)).unwrap(), &src, PERIOD, 43);
    assert_eq!((r.edges, r.lamps), (42, 0x0102040810204080));
}

// Switch from the nearest store to a far indirect read without a
// spare cycle. This also changes all eight address and data lines.
#[test]
#[cfg_attr(
    debug_assertions,
    ignore = "clock physical bank changes in release mode"
)]
fn opposite_banks_back_to_back() {
    let src = "LDI R1,255
               LDI R2,0
               LDI R0,255
               LDI R15,0
               STR R1,R0
               STR R2,R15
               LDR R3,R0
               ST R3,0xf0
               HALT";
    let mut chip = board(Some(PERIOD)).unwrap();
    let r = clock(&mut chip, src, PERIOD, 10);
    assert_eq!(
        (r.instructions, r.edges, r.lamps),
        (9, 9, 0xff00000000000000)
    );

    // Repeat the seventh edge at tick resolution. The load must change
    // all eight data bits with at least 18 GT to spare while leaving
    // the two ALU flag taps undisturbed.
    let mut sim = nucleation_hdl::verify::simulate(&chip.build, 5000).unwrap();
    sim.sim.discard_recording();
    let (x, y, z) = chip.inputs["osc.enable"][0];
    sim.use_block(x, y, z);
    sim.run_gt(4 + 6 * PERIOD);
    let data = &chip.inputs["file.data"];
    let addr = &chip.inputs["decode.addr"];
    let flags = [addr[decode::NZ], addr[decode::SIGN_R]];
    assert_eq!(run::sample(&sim, data), 0);
    for t in 0..PERIOD {
        assert_eq!(run::sample(&sim, &flags), 0, "load drove flags at {t}");
        if t + 18 >= PERIOD {
            assert_eq!(run::sample(&sim, data), 0xff, "late far load at {t}");
        }
        sim.run_gt(1);
    }
}

// The RAM decoder selects the device on both direct and indirect reads.
// The backing latch retains the input. Removing the device restores the
// original RAM byte and leaves the cartridge and both neighbours alone.
#[test]
#[cfg_attr(
    debug_assertions,
    ignore = "clock both RAM and MMIO configurations in release mode"
)]
fn square_is_an_optional_mmio_read_path() {
    let src = "LDI R0,-32
               LDI R1,0xc1
               LDI R2,7
               LDI R3,0x55
               ST R3,0xc0
               ST R3,0xc3
               ST R0,0xc1
               LDR R4,R1
               STR R2,R1
               LD R5,0xc1
               LD R6,0xc0
               LD R7,0xc3
               LDI R0,-128
               ST R0,0xc1
               LD R8,0xc1
               ST R4,0xf0
               ST R5,0xf1
               ST R6,0xf2
               ST R7,0xf3
               ST R8,0xf4
               HALT";
    assert!(assemble("SQR R0").is_err());
    assert!(isa::decode(3).is_err());
    for (socket, expected) in [(true, 0x400355557f000000), (false, 0xe007555580000000)] {
        let mut chip = configured(Some(PERIOD), socket).unwrap();
        assert_eq!(chip.outputs.contains_key("square.q"), socket);
        let report = clock(&mut chip, src, PERIOD, 22);
        assert_eq!((report.edges, report.lamps), (21, expected));
    }
}

// Alternate complementary addresses without a bubble. Every bank uses
// both ends of both read rails. The second pass toggles alternating data
// bits instead of driving an entire word high, exposing adjacent shorts.
#[test]
#[ignore = "clock 32 pairs of back-to-back indirect stores and loads twice"]
fn complementary_bank_edges() {
    use std::fmt::Write;
    let mut chip = board(Some(PERIOD)).unwrap();
    for (high, low) in [(0xff, 0), (0xaa, 0x55)] {
        let mut source = format!("LDI R0,{high}\nLDI R1,{low}\n");
        for bank in 0..8 {
            for offset in [31, 30, 1, 0] {
                let a = bank * 32 + offset;
                writeln!(source, "LDI R4,{a}\nLDI R5,{}", 255 - a).unwrap();
                source.push_str("STR R0,R4\nSTR R1,R5\nLDR R6,R4\nLDR R7,R5\nXOR R6,R7\n");
            }
        }
        source.push_str("ST R6,0xf0\nHALT");
        let r = clock(&mut chip, &source, PERIOD, 229);
        assert_eq!(
            (r.instructions, r.edges, r.lamps),
            (228, 228, 0xff00000000000000)
        );
    }
}
