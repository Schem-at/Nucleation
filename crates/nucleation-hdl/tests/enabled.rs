//! A hold mux's truth table and fanout determine whether it can become
//! part of a register, independently of the signal names or input order.
use nucleation_hdl::{plan_blif, PortLayout};

fn pins() -> PortLayout {
    PortLayout::from([
        ("pulse".into(), (0, 0)),
        ("new".into(), (1, 0)),
        ("choose".into(), (2, 0)),
        ("stored".into(), (3, 0)),
    ])
}

#[test]
fn private_hold_mux_becomes_one_enabled_register() {
    for positions in [
        ["new", "stored", "choose"],
        ["choose", "stored", "new"],
        ["stored", "new", "choose"],
        ["new", "choose", "stored"],
        ["stored", "choose", "new"],
        ["choose", "new", "stored"],
    ] {
        for low in [false, true] {
            for init in 0..=1 {
                let mut text = format!(
                    ".inputs pulse new choose\n.outputs stored\n\
                     .latch proposed stored re pulse {init}\n.names {} proposed\n",
                    positions.join(" ")
                );
                for mask in 0..8 {
                    let bit = |name| {
                        mask & (1 << positions.iter().position(|&s| s == name).unwrap()) != 0
                    };
                    if bit(if bit("choose") ^ low { "new" } else { "stored" }) {
                        for name in positions {
                            text.push(if bit(name) { '1' } else { '0' });
                        }
                        text.push_str(" 1\n");
                    }
                }
                let (c, r) = plan_blif(&text, "store", &pins(), &Default::default()).unwrap();
                assert_eq!(r.enabled_registers, [c.comp.vid("stored", 1)]);
                assert_eq!(r.sites.len(), 1);
                assert_eq!(c.probes[&c.comp.vid("proposed", 1)], c.latches[0].d_port);
                let sink = r
                    .arcs
                    .iter()
                    .filter(|arc| arc.sink == "dff0.d")
                    .collect::<Vec<_>>();
                assert_eq!(sink.len(), 3);
                for name in ["stored", "new", "choose"] {
                    assert!(sink
                        .iter()
                        .any(|arc| arc.source == c.comp.vid(name, 1) && arc.gate_gt == 4));
                }
                #[cfg(feature = "mc-tick")]
                {
                    let result = nucleation_hdl::verify::verify_clocked(
                        &c,
                        &[3, 0, 1, 2, 1, 3, 2, 0, 3, 0],
                        40,
                        300,
                    )
                    .unwrap();
                    assert!(result.pass(), "{text} {result:?}");
                }
            }
        }
    }
}

#[test]
fn shared_or_externally_observed_next_state_stays_put() {
    let base = ".inputs pulse new choose\n.outputs stored\n.latch proposed stored re pulse 0\n.names choose stored new proposed\n01- 1\n1-1 1\n";
    for suffix in [
        ".latch proposed other re pulse 0\n",
        ".names proposed check\n1 1\n",
        "",
    ] {
        let mut pins = pins();
        let mut text = format!("{base}{suffix}");
        if suffix.is_empty() {
            pins.insert("proposed".into(), (4, 0));
            text = text.replace(".outputs stored", ".outputs stored proposed");
        }
        let (_, r) = plan_blif(&text, "shared", &pins, &Default::default()).unwrap();
        assert!(r.enabled_registers.is_empty());
    }
}

#[test]
fn compare_lane_implementations_and_keep_explicit_cuts() {
    use nucleation_hdl::{plan_lanes, LaneLayout, Objective, PlanOptions};
    let word = |n: &str| -> Vec<_> { (0..4).map(|i| format!("{n}[{i}]")).collect() };
    let mut pins = PortLayout::from([("edge".into(), (0, 0)), ("enable".into(), (0, 1))]);
    let mut text = format!(
        ".inputs edge enable {}\n.outputs {}\n",
        word("mask").join(" "),
        word("q").join(" ")
    );
    for i in 0..4 {
        pins.insert(format!("mask[{i}]"), (1, i));
        pins.insert(format!("q[{i}]"), (2, i));
        text += &format!(
            ".latch hold[{i}] q[{i}] re edge 0\n\
             .names q[{i}] sent[{i}]\n0 1\n\
             .names sent[{i}] mask[{i}] back[{i}]\n01 1\n10 1\n\
             .names enable q[{i}] back[{i}] hold[{i}]\n01- 1\n1-1 1\n"
        );
    }
    let lanes = LaneLayout::infer(word("q"), vec![word("sent"), word("back")]);
    let plan = |lanes: &LaneLayout, objective| {
        plan_lanes(
            &text,
            "registers",
            &pins,
            lanes,
            &PlanOptions {
                objective,
                ..Default::default()
            },
        )
        .unwrap()
    };
    let (_, first) = plan(&lanes, Objective::FirstFit);
    assert!(first.enabled_registers.is_empty());
    let mut fixed = lanes.clone();
    fixed.regions = [
        vec![word("q"), word("sent"), word("hold")],
        vec![word("back")],
    ];
    for objective in [Objective::Volume, Objective::Blocks, Objective::Speed] {
        let (c, r) = plan(&lanes, objective);
        let (_, constrained) = plan(&fixed, objective);
        assert!(constrained.enabled_registers.is_empty());
        assert!(r.attempts > constrained.attempts);
        if objective == Objective::Blocks {
            assert_eq!(r.enabled_registers.len(), 4);
        }
        for (k, ff) in c.latches.iter().enumerate() {
            if !r.enabled_registers.is_empty() {
                assert_eq!(c.probes[&c.comp.vid(&format!("hold[{k}]"), 1)], ff.d_port);
            }
        }
        #[cfg(feature = "mc-tick")]
        {
            let result = nucleation_hdl::verify::verify_clocked(
                &c,
                &[31, 0, 2, 3, 5, 16, 17, 25, 4, 7],
                64,
                600,
            )
            .unwrap();
            assert!(result.pass(), "{objective:?} {result:?}");
        }
    }
}
