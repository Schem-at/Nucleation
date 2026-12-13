//! Layout fixtures come from Yosys synth -lut 3, followed by opt_clean and
//! write_blif. The Verilog '+' fixture has no explicit carry chain.
use nucleation_hdl::{compile_blif, compile_blif_with_layout, HdlError, PortLayout, Value};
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
    assert_eq!(c.stats.prims, 16);
    assert_eq!(c.levers.len(), 17);
    assert_eq!(c.outputs.len(), 9);
    for i in 0..8 {
        assert_eq!(c.levers[i].1, (0, 1 + 8 * i as i32, 0));
        assert_eq!(c.levers[8 + i].1, (0, 1 + 8 * i as i32, 6));
    }
    for (i, (_, v)) in c.outputs.iter().enumerate() {
        let Value::Vid(v) = v else {
            panic!("expected probe")
        };
        let (x, y, z) = c.probes[v];
        assert_eq!((x, y, z), (2, 1 + 8 * i as i32, 20));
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
    assert_eq!(c.stats.prims, 7);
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
fn physical_rows() {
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
    assert!(refuse(&pins).contains("above"));
}

#[test]
fn rejects_a_cut_that_would_have_to_remember_two_bits() {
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
    assert!(
        matches!(compile_blif_with_layout(text,"test",&pins),Err(HdlError::Layout(s)) if s.contains("independent wire"))
    );
}

#[test]
fn independent_cones_follow_pin_order_and_need_no_upward_wires() {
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
    // No net in this BLIF explicitly carries the information crossing
    // the first cut: both cofactors must be derived from the function.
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
fn full_width_carry_fits_its_space_and_tick_budget() {
    let c = compile_blif_with_layout(ADD, "panel", &adder()).unwrap();
    assert!(
        c.stats.blocks <= 5150 && c.stats.bounds.1 .0 <= 22,
        "{:?}",
        c.stats
    );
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
        assert!(elapsed <= 60, "{expected} took {elapsed} game ticks");
        let lamps = (0..9)
            .map(|i| i32::from(sim.block(0, 1 + i * 8, 20).contains("lit=true")) << i)
            .sum::<i32>();
        assert_eq!(lamps, expected);
    }
}
