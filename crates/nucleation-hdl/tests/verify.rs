//! In-sim verification against mc-tick (`--features mc-tick`): the same
//! checked-in BLIFs the verified Python pipeline ships, driven through the
//! levers with toggle-to-target discipline and compared probe-by-probe
//! against the prim-graph model.
//!
//! Python baseline (hdl2redstone.py): seg7 16/16, popcnt4 16/16, cmp4 256/256.

use nucleation_hdl::{compile_blif, verify::verify, verify::verify_clocked};

fn fixture(name: &str) -> String {
    let path = format!("{}/tests/data/{name}.blif", env!("CARGO_MANIFEST_DIR"));
    std::fs::read_to_string(path).expect("checked-in BLIF fixture")
}

fn run(name: &str, cases: Vec<u64>) {
    let c = compile_blif(&fixture(name), name).unwrap();
    let n = cases.len();
    let report = verify(&c, &cases, 400).unwrap();
    assert!(
        report.pass(),
        "{name}: outputs correct {}/{n}, disagreeing signals: {:?}",
        report.outputs_ok,
        report.sig_bad
    );
}

#[test]
fn seg7_is_exhaustively_correct_in_sim() {
    run("seg7", (0..16).collect());
}

#[test]
fn popcnt4_is_exhaustively_correct_in_sim() {
    run("popcnt4", (0..16).collect());
}

#[test]
fn cmp4_is_exhaustively_correct_in_sim() {
    run("cmp4", (0..256).collect());
}

#[test]
fn cmp4_yosys_0_33_is_exhaustively_correct_in_sim() {
    run("cmp4_yosys_0_33", (0..256).collect());
}

// ---- sequential: fixed-tick clocked protocol vs the stepped model --------

fn run_clocked(name: &str, cases: Vec<u64>) -> nucleation_hdl::verify::ClockedReport {
    let c = compile_blif(&fixture(name), name).unwrap();
    let report = verify_clocked(&c, &cases, 40, 800).unwrap();
    assert!(
        report.pass(),
        "{name}: init_ok={} steps {}/{} setup {}gt edge {}gt: {:?}",
        report.init_ok,
        report.steps_ok,
        report.steps,
        report.measured_setup_gt,
        report.measured_edge_gt,
        report.mismatches
    );
    println!(
        "{name}: {} steps, measured setup {} gt, edge->settled {} gt, min period {} gt",
        report.steps,
        report.measured_setup_gt,
        report.measured_edge_gt,
        report.measured_min_period_gt()
    );
    report
}

/// counter4: no data inputs — 24 rising edges must count 1..24 mod 16,
/// checked step-by-step against the model (exact, deterministic).
#[test]
fn counter4_counts_24_steps_in_sim() {
    run_clocked("counter4", vec![0; 24]);
}

/// fsm ("11" detector): 30 steps over a tape that exercises every
/// transition, incl. runs of 1s, lone 1s and back-to-back resets.
#[test]
fn fsm_detects_sequences_over_30_steps_in_sim() {
    let tape: Vec<u64> = [
        1, 1, 0, 1, 1, 1, 0, 0, 1, 0, 1, 1, 0, 1, 0, 0, 1, 1, 1, 1, 0, 1, 1, 0, 0, 1, 0, 1, 1, 1,
    ]
    .to_vec();
    assert_eq!(tape.len(), 30);
    run_clocked("fsm", tape);
}

/// toggle1 starts at the BAKED Q=1 (init-by-construction) and toggles only
/// when en is high — the init check inside verify_clocked is the proof the
/// non-zero initial state deployed correctly.
#[test]
fn toggle1_boots_at_one_and_toggles_in_sim() {
    run_clocked("toggle1", vec![1, 1, 1, 0, 1, 1, 0, 1, 0, 0, 1, 1]);
}

/// STRETCH — uart_tx: one 8N1 frame of 0xA5 at divider 2, bit-by-bit.
/// The in-sim run is compared against the model every step; the model's tx
/// tape is then asserted to spell the frame, so the sim provably emitted
/// start, LSB-first data and stop bits, each held for 2 clocks.
#[test]
fn uart_tx_serializes_a_frame_bit_by_bit_in_sim() {
    let name = "uart_tx";
    let c = compile_blif(&fixture(name), name).unwrap();
    let mut cases = vec![1u64 | (0xA5 << 1)];
    cases.extend(std::iter::repeat_n(0xA5 << 1, 21));

    // the model's own tx/busy tape across the driven steps
    let n = c.inputs.len();
    let mut state: Vec<u8> = c.latches.iter().map(|l| l.init).collect();
    let mut tx_tape = Vec::new();
    for &case in &cases {
        let bits: Vec<u8> = (0..n).map(|i| ((case >> i) & 1) as u8).collect();
        let val = c.seq_eval(&bits, &state);
        state = c.latch_next(&val);
        let after = c.seq_eval(&bits, &state);
        let po: std::collections::HashMap<String, u8> =
            c.outputs_from(&after).into_iter().collect();
        tx_tape.push((po["tx"], po["busy"]));
    }
    // frame shape: start 0,0 then A5 LSB-first (1,0,1,0,0,1,0,1) x2 each,
    // then stop 1 — busy high throughout, idle after
    let bits_expected: Vec<u8> = [0u8, 1, 0, 1, 0, 0, 1, 0, 1, 1]
        .iter()
        .flat_map(|&b| [b, b])
        .collect();
    for (i, &want) in bits_expected.iter().enumerate() {
        assert_eq!(tx_tape[i].0, want, "model tx bit {i}");
        assert_eq!(tx_tape[i].1, 1, "model busy during frame at {i}");
    }
    assert_eq!(tx_tape[20].1, 0, "idle after the frame");
    assert_eq!(tx_tape[20].0, 1, "tx idles high");

    // and the sim matches that model on every step
    let report = verify_clocked(&c, &cases, 40, 800).unwrap();
    assert!(
        report.pass(),
        "{name}: init_ok={} steps {}/{}: {:?}",
        report.init_ok,
        report.steps_ok,
        report.steps,
        report.mismatches
    );
    println!(
        "{name}: {} steps, setup {} gt, edge {} gt",
        report.steps, report.measured_setup_gt, report.measured_edge_gt
    );
}

#[test]
fn compact_full_adder_settles_after_every_single_input_change() {
    let text = ".model adder
.inputs a b cin
.outputs sum cout
.names cin b a sum
001 1
010 1
100 1
111 1
.names cin b a cout
011 1
101 1
110 1
111 1
.end";
    let c = compile_blif(text, "adder").unwrap();
    // Parity fits in four columns and majority in three. Neither
    // requires a splitting node, an input stage or an inter-stage wire.
    assert_eq!((c.stats.levels, c.stats.prims), (1, 2));
    assert!(c.stats.blocks <= 600, "{:?}", c.stats);
    let mut sim = nucleation_hdl::verify::simulate(&c.build, 400).unwrap();
    let mut current = 0u8;
    let mut drive = |next: u8| {
        let changed = current ^ next;
        assert_eq!(changed.count_ones(), 1);
        let (x, y, z) = c.levers[changed.trailing_zeros() as usize].1;
        sim.use_block(x, y, z);
        assert!(sim.settle(12), "transition {current} -> {next}");
        for (i, output) in ["sum", "cout"].iter().enumerate() {
            let (x, y, z) = c.probes[*output];
            assert_eq!(
                sim.on(x, y, z),
                next.count_ones() & (1 << i) != 0,
                "transition {current} -> {next}, {output}"
            );
        }
        current = next;
    };
    // Walk the cube in Gray-code order. At each vertex exercise all
    // outgoing edges and their inverses before advancing.
    let mut previous = 0;
    for bits in [0, 1, 3, 2, 6, 7, 5, 4] {
        if bits != previous {
            drive(bits);
        }
        for mask in [1, 2, 4] {
            drive(bits ^ mask);
            drive(bits);
        }
        previous = bits;
    }
}

#[test]
fn shortened_bank_rail_drives_both_latches_from_one_signal() {
    let text = ".model shared
.inputs a clk
.outputs q r
.latch a q re clk 0
.latch a r re clk 1
.end";
    let c = compile_blif(text, "shared").unwrap();
    let report = verify_clocked(&c, &[0, 1, 1, 0, 1, 0], 40, 800).unwrap();
    assert!(report.pass(), "{report:?}");
}

#[test]
fn late_inputs_keep_both_polarities_and_original_port_order() {
    // The first named lever is used only in the second band. An unused
    // input and a direct input-to-output alias must still be exposed.
    let text = ".model late
.inputs late a b spare
.outputs y z direct
.names a b t
11 1
.names t late y
11 1
.names t late z
10 1
.names late direct
1 1
.end";
    let c = compile_blif(text, "late").unwrap();
    assert_eq!(c.stats.prims, 3);
    assert_eq!(c.comp.stages().len(), 2);
    assert!(c.levers[0].1 .2 > c.levers[1].1 .2);
    for (name, (signal, _)) in c.inputs.iter().zip(&c.levers) {
        assert_eq!(signal, &c.comp.rail_of(name));
        assert_eq!(c.probes[name], c.probes[signal]);
        assert_eq!(
            c.probes[&format!("{name}.n")],
            c.probes[&format!("{signal}n")]
        );
    }
    assert_eq!(c.levers.len(), 4);
    let report = verify(&c, &(0..16).collect::<Vec<_>>(), 400).unwrap();
    assert!(report.pass(), "{report:?}");
}

#[test]
fn a_signal_used_in_multiple_bands_still_reaches_its_last_consumer() {
    let text = ".model shared
.inputs a b late
.outputs y
.names a b t
11 1
.names t late u
01 1
10 1
.names u late y
11 1
.end";
    let c = compile_blif(text, "shared").unwrap();
    // Both polarities of t, u, y and exactly one buffer carrying
    // late from the second band to the third.
    assert_eq!(c.stats.prims, 5);
    assert_eq!(c.comp.val_terms["late.b2"], [vec!["late"]]);
    let report = verify(&c, &(0..8).collect::<Vec<_>>(), 400).unwrap();
    assert!(report.pass(), "{report:?}");
}

#[test]
fn ripple_carries_stay_together_as_the_chain_grows() {
    use std::fmt::Write;
    let mut inputs = String::from("cin");
    let mut outputs = String::new();
    let mut body = String::new();
    let mut carry = String::from("cin");
    for i in 0..8 {
        write!(inputs, " a{i} b{i}").unwrap();
        write!(outputs, " s{i}").unwrap();
        writeln!(
            body,
            ".names a{i} b{i} {carry} s{i}\n001 1\n010 1\n100 1\n111 1"
        )
        .unwrap();
        writeln!(
            body,
            ".names a{i} b{i} {carry} c{i}\n011 1\n101 1\n110 1\n111 1"
        )
        .unwrap();
        carry = format!("c{i}");
    }
    let text = format!(".model ripple\n.inputs {inputs}\n.outputs{outputs} {carry}\n{body}.end");
    let c = compile_blif(&text, "ripple").unwrap();
    // A sum plus both carry polarities per bit, except the final carry.
    // A well-packed chain keeps reusing the same three slices.
    assert_eq!(c.stats.prims, 3 * 8 - 1);
    assert!(
        c.stats.bounds.1 .0 < 3 * nucleation_hdl::pla::SLICE_W,
        "{:?}",
        c.stats
    );
    assert!(c.stats.blocks <= 8400, "{:?}", c.stats);

    let mut cases = Vec::new();
    for (a, b, cin) in [
        (0, 0, 0),
        (255, 0, 0),
        (255, 0, 1),
        (255, 255, 1),
        (85, 170, 0),
        (3, 37, 1),
    ] {
        let mut code = cin;
        for i in 0..8 {
            code |= ((a >> i) & 1) << (2 * i + 1);
            code |= ((b >> i) & 1) << (2 * i + 2);
        }
        let bits: Vec<_> = (0..17).map(|i| ((code >> i) & 1) as u8).collect();
        let sum: u64 = c
            .eval_outputs(&bits)
            .iter()
            .enumerate()
            .map(|(i, (_, v))| u64::from(*v) << i)
            .sum();
        assert_eq!(sum, a + b + cin);
        cases.push(code);
    }
    let report = verify(&c, &cases, 1000).unwrap();
    assert!(report.pass(), "{report:?}");
}

#[test]
fn a_design_wider_than_a_case_word_is_refused() {
    let nets = |p: &str| (0..65).map(|i| format!(" {p}{i}")).collect::<String>();
    let mut text = format!(".model wide\n.inputs{}\n.outputs{}\n", nets("a"), nets("y"));
    for i in 0..65 {
        text += &format!(".names a{i} y{i}\n0 1\n");
    }
    let c = compile_blif(&text, "wide").unwrap();
    let err = verify(&c, &[0], 400).unwrap_err();
    assert!(err.contains("64"), "{err}");
}

#[test]
fn builds_without_a_usable_volume_are_refused() {
    use nucleation_hdl::{pla::Build, verify::simulate};
    let mut build = Build::default();
    assert!(simulate(&build, 10).is_err());
    // Two blocks at opposite ends of the coordinate range or the world.
    for far in [i32::MAX, 30_000_000] {
        build.cells.clear();
        for v in [-far, far] {
            build.force(v, v, v, "minecraft:glass");
        }
        assert!(simulate(&build, 10).is_err(), "{far}");
    }
}
