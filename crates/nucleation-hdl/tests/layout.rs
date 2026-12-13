//! The "+" and prefix fixtures use Yosys synth -lut 3. For ks8 use
//! hierarchy -top ks8; proc; techmap; write_blif ks8.blif to preserve
//! the three explicit parallel prefix stages in the input graph.
use nucleation_hdl::{compile_blif, compile_blif_with_layout, HdlError, PortLayout, Value};
const KS: &str = include_str!("data/panel/ks8.blif");
const ADD: &str = include_str!("data/panel/adder8.blif");
const PREFIX: &str = include_str!("data/panel/prefix4.blif");

fn layout(n: i32, po: &str) -> PortLayout {
    let mut pin = PortLayout::new();
    for i in 0..n {
        for (col, bus) in [(0, "a"), (1, "b"), (3, po)] {
            pin.insert(format!("{bus}[{i}]"), (col, i));
        }
    }
    pin
}
fn adder() -> PortLayout {
    let mut pin = layout(8, "sum");
    pin.insert("cin".into(), (2, 0));
    pin.insert("cout".into(), (3, 8));
    pin
}

#[test]
fn infer_from_lookahead_and_pin_positions() {
    let c = compile_blif_with_layout(ADD, "arbitrary", &adder()).unwrap();
    assert_eq!(c.stats.prims, 30);
    assert!(c.stats.blocks < 5500, "{:?}", c.stats);
    assert_eq!(c.levers.len(), 17);
    assert_eq!(c.outputs.len(), 9);
    for i in 0..8 {
        assert_eq!(c.levers[i].1, (0, 9 * i as i32, 0));
        assert_eq!(c.levers[8 + i].1, (0, 9 * i as i32, 6));
    }
    for (i, (_, v)) in c.outputs.iter().enumerate() {
        let Value::Vid(v) = v else {
            panic!("expected probe")
        };
        let (x, y, z) = c.probes[v];
        assert_eq!((x, y, z), (3, 9 * i as i32, 18));
        assert!(c.build.cells[&(0, y, z)].contains("redstone_lamp"));
    }
    for (a, b, cin) in [
        (0, 0, 1),
        (255, 0, 1),
        (255, 255, 1),
        (125, 92, 1),
        (8, 165, 0),
    ] {
        let bits: Vec<_> = (0..17)
            .map(|k| (((a | (b << 8) | (cin << 16)) >> k) & 1) as u8)
            .collect();
        let word: i32 = c
            .eval_outputs(&bits)
            .iter()
            .enumerate()
            .map(|(i, (_, x))| (*x as i32) << i)
            .sum();
        assert_eq!(word, a + b + cin);
    }
}

#[test]
fn reversed_columns_change_the_real_levers_without_changing_signal_order() {
    let mut pins = layout(4, "seen");
    for pos in pins.values_mut() {
        if pos.0 < 2 {
            pos.0 = 1 - pos.0;
        }
    }
    let c = compile_blif_with_layout(PREFIX, "other", &pins).unwrap();
    assert_eq!(c.inputs[0], "a[0]");
    assert!(c.levers[0].1 .2 > c.levers[4].1 .2);
    assert_eq!(c.stats.prims, 6);
}

#[test]
fn unconstrained_preserves_the_existing_planner() {
    let a = compile_blif(PREFIX, "same").unwrap();
    let b = compile_blif_with_layout(PREFIX, "same", &PortLayout::new()).unwrap();
    assert_eq!(a.report_json(), b.report_json());
    assert_eq!(a.build.cells, b.build.cells);
}

#[cfg(feature = "mc-tick")]
#[test]
fn physical_graphs_match_original_blif() {
    for (hdl, pins, words) in [
        (
            ADD,
            adder(),
            vec![
                0, 255, 65535, 131071, 0, 0x100ff, 255, 0x80, 0x7f01, 0x12345, 0xaaaa, 0x15555,
            ],
        ),
        (PREFIX, layout(4, "seen"), (0..256).collect()),
    ] {
        let c = compile_blif_with_layout(hdl, "test", &pins).unwrap();
        let r = nucleation_hdl::verify::verify(&c, &words, 1200).unwrap();
        assert!(r.pass(), "{r:?}");
    }
}

#[test]
fn unsatisfiable_constraints_are_errors() {
    let refuse = |p: &PortLayout| match compile_blif_with_layout(ADD, "test", p) {
        Err(HdlError::Layout(reason)) => reason,
        _ => panic!("layout should fail"),
    };
    let mut pins = adder();
    pins.insert("extra".into(), (4, 0));
    assert!(refuse(&pins).contains("unknown"));
    pins.remove("extra");
    pins.remove("a[0]");
    assert!(refuse(&pins).contains("missing"));
    pins.insert("a[0]".into(), (1, 0));
    assert!(refuse(&pins).contains("occupied"));
    let mut pins = adder();
    pins.insert("sum[0]".into(), (3, 1));
    pins.insert("sum[1]".into(), (3, 0));
    let c = compile_blif_with_layout(ADD, "permuted", &pins).unwrap();
    assert!(c.probes["sum_0"].1 > c.probes["sum_1"].1);
    #[cfg(feature = "mc-tick")]
    assert!(
        nucleation_hdl::verify::verify(&c, &[0, 1, 2, 127, 255, 256, 131071], 1500)
            .unwrap()
            .pass()
    );
}

#[test]
fn two_independent_values_cross_the_same_height() {
    // The last two outputs depend on x and y independently.
    let text = ".inputs x y z\n.outputs low high extra\n.names x y low\n11 1\n.names x z high\n11 1\n.names y z extra\n11 1\n";
    let pins = PortLayout::from([
        ("x".into(), (0, 0)),
        ("y".into(), (1, 0)),
        ("low".into(), (2, 0)),
        ("z".into(), (0, 1)),
        ("high".into(), (2, 1)),
        ("extra".into(), (2, 2)),
    ]);
    let c = compile_blif_with_layout(text, "test", &pins).unwrap();
    assert_eq!(c.stats.prims, 3);
    #[cfg(feature = "mc-tick")]
    assert!(
        nucleation_hdl::verify::verify(&c, &(0..8).collect::<Vec<_>>(), 1000)
            .unwrap()
            .pass()
    );
}

#[test]
fn independent_cones_follow_pin_order() {
    let text=".inputs dog oak sky cat\n.outputs lamp sun\n.names dog cat lamp\n10 1\n01 1\n.names sky oak sun\n00 1\n";
    let mut pins = PortLayout::from([
        ("dog".into(), (10, 8)),
        ("cat".into(), (90, 8)),
        ("lamp".into(), (150, 8)),
        ("oak".into(), (10, -3)),
        ("sky".into(), (90, -3)),
        ("sun".into(), (150, -3)),
    ]);
    for high in [true, false] {
        let c = compile_blif_with_layout(text, "anonymous", &pins).unwrap();
        assert_eq!(c.stats.prims, 2);
        assert_eq!(c.levers[0].1 .1 > c.levers[1].1 .1, high);
        assert_eq!(c.probes["lamp"].1, c.levers[0].1 .1);
        assert_eq!(c.probes["sun"].1, c.levers[1].1 .1);
        #[cfg(feature = "mc-tick")]
        assert!(
            nucleation_hdl::verify::verify(&c, &(0..16).collect::<Vec<_>>(), 1000)
                .unwrap()
                .pass()
        );
        for p in pins.values_mut() {
            p.1 = -p.1;
        }
    }
}

#[cfg(feature = "mc-tick")]
#[test]
fn complements_can_cross_rows_and_feed_the_extra_output() {
    let text=".inputs a b c d\n.outputs left right extra\n.names a b left\n10 1\n.names a b c right\n101 1\n011 1\n.names a b d extra\n00- 1\n11- 1\n--0 1\n";
    let pins = PortLayout::from([
        ("a".into(), (0, 0)),
        ("b".into(), (1, 0)),
        ("c".into(), (0, 1)),
        ("d".into(), (1, 1)),
        ("left".into(), (2, 0)),
        ("right".into(), (2, 1)),
        ("extra".into(), (2, 2)),
    ]);
    let c = compile_blif_with_layout(text, "arbitrary", &pins).unwrap();
    let r = nucleation_hdl::verify::verify(&c, &(0..16).collect::<Vec<_>>(), 1000).unwrap();
    assert!(r.pass(), "{r:?}");
}

#[cfg(feature = "mc-tick")]
#[test]
fn structural_prefix_carry_fits_its_space_and_tick_budget() {
    let c = compile_blif_with_layout(KS, "panel", &adder()).unwrap();
    assert!(c.stats.blocks <= 5200, "{:?}", c.stats);
    let ((x, y, z), (u, v, w)) = c.stats.bounds;
    assert!(
        (u - x + 1) * (v - y + 1) * (w - z + 1) <= 140_000,
        "{:?}",
        c.stats.bounds
    );
    let report = nucleation_hdl::verify::verify(
        &c,
        &[0, 0xAAAA, 0x15555, 0xFFFF, 0x1FFFF, 0x100FF, 0],
        1000,
    )
    .unwrap();
    assert!(report.pass(), "{report:?}");
    let mut sim = nucleation_hdl::verify::simulate(&c.build, 1000).unwrap();
    let toggle = |sim: &mut nucleation_hdl::verify::Sim, index: usize| {
        let (_, (x, y, z)) = c.levers[index];
        sim.use_block(x, y, z);
    };
    for k in 0..8 {
        toggle(&mut sim, k);
    }
    assert!(sim.settle(1000));
    for expected in [256, 255] {
        let before = sim.sim.tick_count();
        toggle(&mut sim, 16);
        assert!(sim.settle(1000));
        let elapsed = sim.sim.tick_count() - before;
        assert!(elapsed <= 52, "{expected} took {elapsed} game ticks");
        let lamps = (0..9)
            .map(|i| i32::from(sim.block(0, i * 9, 18).contains("lit=true")) << i)
            .sum::<i32>();
        assert_eq!(lamps, expected);
    }
}

#[test]
fn the_same_pins_do_not_imply_the_same_graph() {
    let a = compile_blif_with_layout(ADD, "test", &adder()).unwrap();
    let ks = compile_blif_with_layout(KS, "test", &adder()).unwrap();
    assert_eq!(a.levers, ks.levers);
    assert_eq!(ks.stats.prims, 70);
    assert_eq!(ks.stats.levels, 9);
    assert_ne!(a.build.cells, ks.build.cells);
    assert!(ks.probes.contains_key(&ks.comp.vid("$or$ks8.v:10$56_Y", 1)));
    let again = compile_blif_with_layout(KS, "second", &adder()).unwrap();
    assert_eq!(ks.build.cells, again.build.cells);
    assert_eq!(ks.build.labels, again.build.labels);
}

#[test]
fn asymmetric_panel_with_outputs_below_inputs() {
    let text = ".inputs a b c d\n.outputs y z\n.names a b y\n01 1\n10 1\n.names y c d z\n111 1\n";
    let layout = PortLayout::from([
        ("a".into(), (-2, 2)),
        ("b".into(), (-1, 2)),
        ("c".into(), (0, 2)),
        ("d".into(), (5, 2)),
        ("y".into(), (4, -1)),
        ("z".into(), (-2, -1)),
    ]);
    let c = compile_blif_with_layout(text, "downward", &layout).unwrap();
    assert!(c.probes["z"].1 < c.levers[0].1 .1);
    assert_eq!(c.probes["z"].2, c.levers[0].1 .2);
    assert_eq!(c.probes["z"].1, c.probes["y"].1);
    #[cfg(feature = "mc-tick")]
    assert!(
        nucleation_hdl::verify::verify(&c, &(0..16).collect::<Vec<_>>(), 1500)
            .unwrap()
            .pass()
    );
}

#[cfg(feature = "mc-tick")]
#[test]
fn small_gates_cover_all_nonconstant_binary_functions() {
    let pins = PortLayout::from([
        ("x".into(), (0, 1)),
        ("y".into(), (0, 0)),
        ("q".into(), (1, 0)),
    ]);
    for code in 1..15 {
        let mut text = ".inputs x y\n.outputs q\n.names x y q\n".to_string();
        for i in 0..4 {
            if code & (1 << i) != 0 {
                text.push_str(&format!("{i:02b} 1\n"));
            }
        }
        let c = compile_blif_with_layout(&text, "two", &pins).unwrap();
        let result = nucleation_hdl::verify::verify(&c, &[0, 1, 3, 2, 0], 300).unwrap();
        assert!(result.pass(), "table {code:04b}: {result:?}");
    }
}
