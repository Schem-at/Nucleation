//! Pin timing and coverage on both the PLA compiler and 3D planner.
#![cfg(feature = "mc-tick")]

use nucleation_hdl::{
    characterize::{characterize, characterize_bits, ArcTiming},
    compile_blif, compile_blif_with_layout, Compiled, PortLayout,
};

fn single(logic: &str) -> Compiled {
    let pins = PortLayout::from([("x".into(), (0, 0)), ("q".into(), (1, 0))]);
    compile_blif_with_layout(&format!(".inputs x\n.outputs q\n{logic}"), "sample", &pins).unwrap()
}

#[test]
fn reports_observed_edges_and_keeps_masked_arcs() {
    let c = compile_blif(".inputs x y\n.outputs z\n.names x y z\n11 1\n", "gate").unwrap();
    let trials = [(2, 3), (3, 2), (0, 1), (2, 3)];
    let report = characterize(&c, &trials, 300).unwrap();
    assert_eq!(report.transitions, 4);
    assert_eq!(report.arcs.len(), 2);
    assert_eq!(report.arcs[&("y".into(), "z".into())], ArcTiming::default());
    let x = &report.arcs[&("x".into(), "z".into())];
    assert_eq!(x.trials, 4);
    let (rise, fall) = (x.rise.unwrap(), x.fall.unwrap());
    assert_eq!(rise.samples, 2);
    assert_eq!(fall.samples, 1);
    assert!(rise.min_gt <= rise.max_gt && rise.max_gt <= report.max_settle_gt);
    assert_eq!(report.max_delay_gt, Some(fall.max_gt.max(rise.max_gt)));
    let bits = [
        ([0, 1], [1, 1]),
        ([1, 1], [0, 1]),
        ([0, 0], [1, 0]),
        ([0, 1], [1, 1]),
    ];
    assert_eq!(report, characterize_bits(&c, &bits, 300).unwrap());
    let masked = characterize(&c, &[(0, 1)], 300).unwrap();
    assert_eq!(masked.max_delay_gt, None);
    assert_eq!(masked.arcs[&("x".into(), "z".into())].trials, 1);
}

#[test]
fn excludes_setup_and_lamp_latency_from_probe_delay() {
    let c = single(".names x q\n1 1\n");
    let report = characterize(&c, &[(1, 0)], 100).unwrap();
    assert_eq!(report.max_delay_gt, Some(2));
    assert_eq!(report.max_settle_gt, 8);
    assert!(report.max_delay_gt.unwrap() < report.max_settle_gt);
    assert!(characterize(&c, &[(1, 0)], report.max_settle_gt - 1).is_err());
    assert_eq!(
        characterize(&c, &[(1, 0)], report.max_settle_gt).unwrap(),
        report
    );
}

#[test]
fn a_visible_pulse_is_not_a_stable_edge() {
    // The two XOR inputs agree at rest. The four physical inverters
    // on the second path introduce a pulse when x changes.
    let c = single(concat!(
        ".names x a\n0 1\n.names a b\n0 1\n",
        ".names b c\n0 1\n.names c d\n0 1\n",
        ".names x d q\n01 1\n10 1\n",
    ));
    let report = characterize(&c, &[(0, 1)], 200).unwrap();
    let arc = &report.arcs[&("x".into(), "q".into())];
    assert_eq!(report.glitches, 1);
    assert_eq!(arc.glitches, 1);
    assert_eq!((arc.rise, arc.fall), (None, None));
    assert!(report.max_delay_gt.is_some());
}

#[test]
fn simultaneous_input_changes_have_no_single_pin_attribution() {
    let c = compile_blif(".inputs x y\n.outputs z\n.names x y z\n11 1\n", "gate").unwrap();
    let report = characterize(&c, &[(0, 3)], 300).unwrap();
    assert!(report.max_delay_gt.is_some());
    assert_eq!(report.multi_input_transitions, 1);
    assert!(report.arcs.values().all(|a| a == &ArcTiming::default()));
}

#[test]
fn rejects_bad_vectors_and_sequential_circuits() {
    let c = single(".names x q\n1 1\n");
    assert!(characterize(&c, &[], 200).is_err());
    assert!(characterize(&c, &[(0, 0)], 200).is_err());
    assert!(characterize(&c, &[(1, 2)], 200).is_err());
    assert!(characterize_bits(&c, &[([2], [1])], 200).is_err());
    assert!(characterize_bits(&c, &[([0, 1], [1, 0])], 200).is_err());
    let seq = compile_blif(include_str!("data/toggle1.blif"), "seq").unwrap();
    assert!(characterize(&seq, &[(0, 1)], 200)
        .unwrap_err()
        .contains("combinational"));
}

#[test]
fn checks_initial_and_final_values_and_the_probe_itself() {
    let mut c = compile_blif_with_layout(
        ".inputs x y\n.outputs z\n.names x y z\n11 1\n",
        "gate",
        &PortLayout::from([
            ("x".into(), (0, 0)),
            ("y".into(), (1, 0)),
            ("z".into(), (2, 0)),
        ]),
    )
    .unwrap();
    c.probes.insert("z".into(), c.probes["x"]);
    for (pair, phase) in [((1, 0), "initial"), ((0, 1), "final")] {
        assert!(characterize(&c, &[pair], 300).unwrap_err().contains(phase));
    }
    c.probes.insert("z".into(), c.levers[0].1);
    assert!(characterize(&c, &[(0, 1)], 300)
        .unwrap_err()
        .contains("dust"));
    c.probes.remove("z");
    assert!(characterize(&c, &[(0, 1)], 300)
        .unwrap_err()
        .contains("missing probe"));
}

#[test]
fn accepts_wide_vectors_without_truncating_the_high_input() {
    let names: Vec<_> = (0..65).map(|i| format!("x{i}")).collect();
    let mut pins: PortLayout = names
        .iter()
        .enumerate()
        .map(|(i, name)| (name.clone(), (0, i as i32)))
        .collect();
    pins.insert("q".into(), (1, 64));
    let text = format!(
        ".inputs {}\n.outputs q\n.names x64 q\n1 1\n",
        names.join(" ")
    );
    let c = compile_blif_with_layout(&text, "wide", &pins).unwrap();
    let mut bits = [0; 65];
    bits[64] = 1;
    let report = characterize_bits(&c, &[([0; 65], bits)], 300).unwrap();
    assert_eq!(report.arcs.len(), 65);
    assert_eq!(
        report.arcs[&("x64".into(), "q".into())]
            .rise
            .unwrap()
            .samples,
        1
    );
    assert!(characterize(&c, &[(0, 1)], 300)
        .unwrap_err()
        .contains("characterize_bits"));
}

#[test]
fn checks_placement_and_preparation_timeouts_separately() {
    let inverter = single(".names x q\n0 1\n");
    assert!(characterize(&inverter, &[(0, 1)], 1)
        .unwrap_err()
        .contains("placement"));
    let buffer = single(".names x q\n1 1\n");
    assert!(characterize(&buffer, &[(1, 0)], 1)
        .unwrap_err()
        .contains("preparation"));
}

#[test]
fn constant_outputs_without_probes_stay_unobserved() {
    let c = single(".names q\n1\n");
    let report = characterize(&c, &[(0, 1)], 100).unwrap();
    assert_eq!(report.max_delay_gt, None);
    assert_eq!(report.arcs[&("x".into(), "q".into())], ArcTiming::default());
}
