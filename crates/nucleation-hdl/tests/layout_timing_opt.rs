//! Benchmarks and mc-tick verification for layout repeater-pitch, timing,
//! and density visibility optimizations.
use nucleation_hdl::{plan_blif, plan_lanes, LaneLayout, Objective, PlanOptions, PortLayout};
use std::fmt::Write;

const KS8: &str = include_str!("data/panel/ks8.blif");
const ADDER8: &str = include_str!("data/panel/adder8.blif");
const COUNTER4: &str = include_str!("data/counter4.blif");

fn count_repeaters(build: &nucleation_hdl::Build) -> usize {
    build
        .cells
        .values()
        .filter(|s| s.starts_with("minecraft:repeater"))
        .count()
}

fn adder8_pins() -> PortLayout {
    let mut pin = PortLayout::new();
    for i in 0..8 {
        for (col, bus) in [(0, "a"), (1, "b"), (3, "sum")] {
            pin.insert(format!("{bus}[{i}]"), (col, i));
        }
    }
    pin.insert("cin".into(), (2, 0));
    pin.insert("cout".into(), (3, 8));
    pin
}

fn coupled_64reg_blif() -> (String, PortLayout) {
    const N: usize = 64;
    let mut pins = PortLayout::from([("clk".into(), (0, 3))]);
    let mut netlist = String::from(".inputs clk\n.outputs");
    for i in 0..N {
        pins.insert(format!("q{i}"), (1 + (i % 8) as i32, 7 - (i / 8) as i32));
        write!(netlist, " q{i}").unwrap();
    }
    netlist.push('\n');
    for i in 0..N {
        let init = u8::from(i % 9 < 4);
        writeln!(netlist, ".latch d{i} q{i} re clk {init}").unwrap();
        let mut prev = format!("q{i}");
        for k in 0..6 {
            let next = format!("x{i}_{k}");
            let other = (i + 7 * k + 1) % N;
            writeln!(netlist, ".names {prev} q{other} {next}\n01 1\n10 1").unwrap();
            prev = next;
        }
        let select = (i + 13) % N;
        writeln!(netlist, ".names q{select} q{i} {prev} d{i}\n01- 1\n1-1 1").unwrap();
    }
    netlist.push_str(".end\n");
    (netlist, pins)
}

fn lanes_fabric(width: usize) -> (String, PortLayout, LaneLayout) {
    let word =
        |prefix: &str| -> Vec<String> { (0..width).map(|i| format!("{prefix}[{i}]")).collect() };
    let mut panel = PortLayout::from([("edge".into(), (0, -1))]);
    let mut text = format!(
        ".inputs edge {}\n.outputs {}\n",
        word("mask").join(" "),
        word("stored").join(" ")
    );
    for i in 0..width {
        panel.insert(format!("mask[{i}]"), (1, i as i32));
        panel.insert(format!("stored[{i}]"), (2, i as i32));
        writeln!(
            text,
            ".latch back[{i}] stored[{i}] re edge 0\n\
             .names stored[{i}] mask[{i}] back[{i}]\n01 1\n10 1"
        )
        .unwrap();
    }
    let spec = LaneLayout::infer(word("stored"), vec![word("stored"), word("back")]);
    (text, panel, spec)
}

#[test]
fn long_routed_bus_uses_15_block_plus_pitch_and_matches_mc_tick() {
    // 11 columns at 6-block spacing = 60 blocks along Z between `a` and `y10`.
    // Plus 17 columns = 96 blocks along Z between `a` and `y16`.
    for (taps, max_wire_reps) in [(10usize, 3u32), (16usize, 6u32)] {
        let mut pins = PortLayout::from([("a".into(), (0, 0))]);
        let mut text = String::from(".inputs a\n.outputs");
        for i in 1..=taps {
            pins.insert(format!("y{i}"), (i as i32, 0));
            write!(text, " y{i}").unwrap();
        }
        text.push('\n');
        for i in 1..=taps {
            writeln!(text, ".names a y{i}\n1 1").unwrap();
        }
        let (c, r) = plan_blif(&text, "long_bus", &pins, &PlanOptions::default()).unwrap();
        assert_eq!(c.levers.len(), 1);
        let far_name = format!("out:y{taps}");
        let far = r.arcs.iter().find(|a| a.sink == far_name).unwrap();
        let wire_reps = far.wire_gt / 2;
        assert!(
            wire_reps <= max_wire_reps,
            "taps={taps} (dist={} blocks): expected <= {max_wire_reps} repeaters, got {wire_reps}",
            taps * 6
        );
        assert_eq!(r.critical_delay_gt(), far.arrival_gt);
        assert_eq!(r.max_wire_gt(), far.wire_gt);
        assert_eq!(r.critical_wire_gt(), far.wire_gt);
        assert_eq!(r.critical_gate_gt(), 0);
        assert!(r.bounding_volume() > 0);
        assert!(r.fill_density() > 0.0 && r.fill_density() <= 1.0);

        #[cfg(feature = "mc-tick")]
        {
            let mut sim = nucleation_hdl::verify::simulate(&c.build, 1000).unwrap();
            let (lx, ly, lz) = c.levers[0].1;
            for rising in [true, false] {
                sim.use_block(lx, ly, lz);
                for tick in 1..=r.critical_delay_gt() + 4 {
                    sim.run_gt(1);
                    for a in &r.arcs {
                        let (x, y, z) = a.position;
                        let want = if rising {
                            tick >= a.arrival_gt
                        } else {
                            tick < a.arrival_gt
                        };
                        assert_eq!(
                            sim.on(x, y, z),
                            want,
                            "taps={taps} rising={rising} arc={a:?} tick={tick}"
                        );
                    }
                }
            }
        }
    }
}

#[test]
fn plan_report_timing_and_density_helpers_are_consistent() {
    let (c_ks, r_ks) = plan_blif(KS8, "ks8", &adder8_pins(), &PlanOptions::default()).unwrap();
    let cand = r_ks.selected_candidate().unwrap();
    assert_eq!(r_ks.bounding_volume(), cand.volume);
    assert_eq!(r_ks.critical_delay_gt(), cand.delay_gt);
    assert!((r_ks.fill_density() - cand.blocks as f64 / cand.volume as f64).abs() < 1e-12);
    assert!(r_ks.critical_wire_gt() + r_ks.critical_gate_gt() <= r_ks.critical_delay_gt());
    assert!(r_ks.max_wire_gt() > 0);
    assert!(cand.blocks == c_ks.stats.blocks);

    let (text, pins, spec) = lanes_fabric(4);
    let (_c_lanes, r_lanes) =
        plan_lanes(&text, "lanes4", &pins, &spec, &PlanOptions::default()).unwrap();
    assert_eq!(
        r_lanes.bounding_volume(),
        r_lanes.candidates[r_lanes.selected].volume
    );
    assert_eq!(
        r_lanes.critical_delay_gt(),
        r_lanes.candidates[r_lanes.selected].delay_gt
    );
    assert!(r_lanes.fill_density() > 0.0 && r_lanes.fill_density() <= 1.0);
}

#[test]
fn report_layout_metrics_across_benchmarks() {
    // 1. Long horizontal bus (60 blocks along Z)
    {
        let mut pins = PortLayout::from([("a".into(), (0, 0))]);
        let mut text = String::from(".inputs a\n.outputs");
        for i in 1..=10 {
            pins.insert(format!("y{i}"), (i, 0));
            write!(text, " y{i}").unwrap();
        }
        text.push('\n');
        for i in 1..=10 {
            writeln!(text, ".names a y{i}\n1 1").unwrap();
        }
        let (c, r) = plan_blif(&text, "long_bus", &pins, &PlanOptions::default()).unwrap();
        let far = r.arcs.iter().find(|a| a.sink == "out:y10").unwrap();
        let wire_reps = far.wire_gt / 2;
        assert!(wire_reps <= 3, "60-block run should use <= 3 repeaters");
        eprintln!(
            "BENCH long_bus_60b: far_wire_gt={} (wire_reps={}) total_reps={} blocks={} vol={} density={:.4}",
            far.wire_gt,
            wire_reps,
            count_repeaters(&c.build),
            c.stats.blocks,
            r.bounding_volume(),
            r.fill_density()
        );
    }

    // 2. ks8 combinational
    {
        let (c, r) = plan_blif(KS8, "ks8", &adder8_pins(), &PlanOptions::default()).unwrap();
        eprintln!(
            "BENCH ks8(FirstFit): delay_gt={} (wire={} gate={}) reps={} blocks={} vol={} density={:.4}",
            r.critical_delay_gt(),
            r.critical_wire_gt(),
            r.critical_gate_gt(),
            count_repeaters(&c.build),
            c.stats.blocks,
            r.bounding_volume(),
            r.fill_density()
        );
    }

    // 3. adder8 combinational (Speed)
    {
        let opts = PlanOptions {
            objective: Objective::Speed,
            ..Default::default()
        };
        let (c, r) = plan_blif(ADDER8, "adder8", &adder8_pins(), &opts).unwrap();
        eprintln!(
            "BENCH adder8(Speed): delay_gt={} (wire={} gate={}) reps={} blocks={} vol={} density={:.4}",
            r.critical_delay_gt(),
            r.critical_wire_gt(),
            r.critical_gate_gt(),
            count_repeaters(&c.build),
            c.stats.blocks,
            r.bounding_volume(),
            r.fill_density()
        );
    }

    // 4. counter4 sequential
    {
        let pins = PortLayout::from([
            ("clk".into(), (0, 0)),
            ("q[0]".into(), (1, 0)),
            ("q[1]".into(), (2, 0)),
            ("q[2]".into(), (3, 0)),
            ("q[3]".into(), (4, 0)),
        ]);
        let (c, r) = plan_blif(COUNTER4, "counter4", &pins, &PlanOptions::default()).unwrap();
        let cand = r.selected_candidate().unwrap();
        let period = c.clock.as_ref().unwrap().est_min_period_gt;
        assert!(period <= 58, "expected counter4 period <= 58 gt, got {period}");
        eprintln!(
            "BENCH counter4: delay_gt={} clock_gt={} period_gt={} reps={} blocks={} vol={} density={:.4}",
            cand.delay_gt,
            cand.clock_gt,
            period,
            count_repeaters(&c.build),
            cand.blocks,
            cand.volume,
            cand.fill_density()
        );
        #[cfg(feature = "mc-tick")]
        {
            let rep = nucleation_hdl::verify::verify_clocked(&c, &[0; 16], period as u64, 500)
                .unwrap();
            assert!(rep.pass(), "{rep:?}");
        }
    }

    // 5. 64-register coupled sequential state machine (large Grid::Stacked)
    {
        let (text, pins) = coupled_64reg_blif();
        let (c, r) = plan_blif(&text, "coupled64", &pins, &PlanOptions::default()).unwrap();
        let cand = r.selected_candidate().unwrap();
        let period = c.clock.as_ref().unwrap().est_min_period_gt;
        assert!(period <= 156, "expected coupled64 period <= 156 gt, got {period}");
        eprintln!(
            "BENCH coupled64: delay_gt={} clock_gt={} period_gt={} reps={} blocks={} vol={} density={:.4}",
            cand.delay_gt,
            cand.clock_gt,
            period,
            count_repeaters(&c.build),
            cand.blocks,
            cand.volume,
            cand.fill_density()
        );
    }

    // 6. plan_lanes 8-bit recirculating fabric
    {
        let (text, pins, spec) = lanes_fabric(8);
        let (c, r) = plan_lanes(&text, "lanes8", &pins, &spec, &PlanOptions::default()).unwrap();
        let cand = r.selected_candidate().unwrap();
        let period = c.clock.as_ref().unwrap().est_min_period_gt;
        eprintln!(
            "BENCH lanes8: delay_gt={} clock_gt={} period_gt={} reps={} blocks={} vol={} density={:.4}",
            cand.delay_gt,
            cand.clock_gt,
            period,
            count_repeaters(&c.build),
            cand.blocks,
            cand.volume,
            cand.fill_density()
        );
        #[cfg(feature = "mc-tick")]
        {
            let rep = nucleation_hdl::verify::verify_clocked(
                &c,
                &[0x00, 0xFF, 0x55, 0xAA, 0x0F, 0xF0, 0x3C],
                period as u64,
                600,
            )
            .unwrap();
            assert!(rep.pass(), "{rep:?}");
        }
    }
}
