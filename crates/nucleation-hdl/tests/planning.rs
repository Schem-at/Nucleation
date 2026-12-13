//! Exercise physical plans, including budgets, per-tap delay and feedback.
use nucleation_hdl::{plan_blif, Objective, PlanOptions, PortLayout};

fn layout(names: &[&str]) -> PortLayout {
    names
        .iter()
        .enumerate()
        .map(|(i, n)| (n.to_string(), (i as i32, 0)))
        .collect()
}

#[test]
fn portfolio_obeys_limits_and_reports_a_continuous_path() {
    let pins = layout(&["a", "b", "c", "y"]);
    let text = ".inputs a b c\n.outputs y\n.names a b mid\n11 1\n.names mid c y\n01 1\n10 1\n";
    for objective in [Objective::Speed, Objective::Volume, Objective::Blocks] {
        let settings = PlanOptions {
            objective,
            ..Default::default()
        };
        let (c, r) = plan_blif(text, "portfolio", &pins, &settings).unwrap();
        assert!(r.candidates.len() >= 2 && r.attempts >= r.candidates.len());
        let chosen = &r.candidates[r.selected];
        let metric = |candidate: &nucleation_hdl::Candidate| match objective {
            Objective::Speed => u64::from(candidate.delay_gt),
            Objective::Volume => candidate.volume,
            _ => candidate.blocks as u64,
        };
        assert_eq!(Some(metric(chosen)), r.candidates.iter().map(metric).min());
        assert_eq!(chosen.blocks, c.stats.blocks);
        let path: Vec<_> = r.critical_path.iter().map(|&i| &r.arcs[i]).collect();
        assert!(path.len() >= 3);
        assert_eq!(path.last().unwrap().sink, "out:y");
        assert_eq!(path.last().unwrap().arrival_gt, chosen.delay_gt);
        for pair in path.windows(2) {
            assert_eq!(pair[0].sink, pair[1].source);
            assert_eq!(
                pair[1].arrival_gt,
                pair[0].arrival_gt + pair[1].wire_gt + pair[1].gate_gt
            );
        }
        let (again, r2) = plan_blif(text, "portfolio", &pins, &settings).unwrap();
        assert_eq!(c.build.cells, again.build.cells);
        assert_eq!(r.candidates, r2.candidates);
        assert_eq!(r.arcs, r2.arcs);
    }
    for (max_volume, max_delay_gt) in [(Some(1), None), (None, Some(0))] {
        let settings = PlanOptions {
            max_volume,
            max_delay_gt,
            ..Default::default()
        };
        let err = plan_blif(text, "too small", &pins, &settings)
            .err()
            .unwrap();
        assert!(err.to_string().contains("budget"));
    }
}

#[test]
fn fanout_timing_counts_only_repeaters_on_the_traversed_branch() {
    let pins = layout(&["a", "s", "t", "u", "v", "w", "x", "y", "z"]);
    let mut text = ".inputs a\n.outputs s t u v w x y z\n".to_owned();
    for out in 's'..='z' {
        text += &format!(".names a {out}\n1 1\n");
    }
    let (_c, r) = plan_blif(&text, "fanout", &pins, &Default::default()).unwrap();
    let mut delays = std::collections::BTreeSet::new();
    assert_eq!(r.arcs.len(), 8);
    for a in &r.arcs {
        assert_eq!(a.arrival_gt, 2 + a.wire_gt);
        assert_eq!(a.source, r.arcs[0].source);
        delays.insert(a.wire_gt);
    }
    assert!(delays.len() >= 2);
    #[cfg(feature = "mc-tick")]
    {
        let mut sim = nucleation_hdl::verify::simulate(&_c.build, 500).unwrap();
        let (x, y, z) = _c.levers[0].1;
        sim.use_block(x, y, z);
        for tick in 1..=r.candidates[r.selected].delay_gt + 4 {
            sim.run_gt(1);
            for a in &r.arcs {
                let (x, y, z) = a.position;
                assert_eq!(sim.on(x, y, z), tick >= a.arrival_gt, "{a:?}, tick {tick}");
            }
        }
    }
}

#[test]
fn one_clock_only() {
    let text = ".inputs a b d\n.outputs x y\n.latch d x re a 0\n.latch x y re b 0\n";
    let err = plan_blif(
        text,
        "multi",
        &layout(&["a", "b", "d", "x", "y"]),
        &Default::default(),
    )
    .err()
    .unwrap();
    assert!(err.to_string().contains("multiple clock domains"));
}

#[cfg(feature = "mc-tick")]
#[test]
fn redstone_counter_has_balanced_clock_and_wraps_twice() {
    let text = include_str!("data/counter4.blif");
    let pins = layout(&["clk", "q[0]", "q[1]", "q[2]", "q[3]"]);
    let (c, r) = plan_blif(text, "counter", &pins, &Default::default()).unwrap();
    let candidate = &r.candidates[r.selected];
    let clock = c.clock.as_ref().unwrap();
    let mut sim = nucleation_hdl::verify::simulate(&c.build, 1000).unwrap();
    let (x, y, z) = clock.lever;
    let half = clock.est_min_period_gt.div_ceil(2);
    assert!(candidate.clock_gt < half);
    for count in 1..=32 {
        for high in [true, false] {
            sim.use_block(x, y, z);
            for tick in 1..=half {
                sim.run_gt(1);
                if count == 1 {
                    for i in 0..4 {
                        let (u, v, w) = c.probes[&format!("dff{i}.clk")];
                        assert_eq!(
                            sim.on(u, v, w),
                            high == (tick >= candidate.clock_gt),
                            "register {i}, tick {tick}"
                        );
                    }
                }
            }
        }
        for (i, latch) in c.latches.iter().enumerate() {
            let (u, v, w) = latch.q_port;
            assert_eq!(
                sim.on(u, v, w),
                (count >> i) & 1 != 0,
                "cycle {count}, bit {i}"
            );
        }
    }
}

#[cfg(feature = "mc-tick")]
#[test]
fn constant_data_overrides_baked_registers_on_the_first_clock() {
    let text=".inputs clk\n.outputs x y\n.names zero\n.names one\n1\n.latch zero x re clk 1\n.latch one y re clk 0\n";
    let (c, _) = plan_blif(
        text,
        "ties",
        &layout(&["clk", "x", "y"]),
        &Default::default(),
    )
    .unwrap();
    let report = nucleation_hdl::verify::verify_clocked(&c, &[0; 4], 40, 300).unwrap();
    assert!(report.pass(), "{report:?}");
}
