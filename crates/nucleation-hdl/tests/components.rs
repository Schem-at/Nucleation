//! Component generator, hierarchy, port binding and physical routing checks.
use nucleation_hdl::{components::Component, HdlError, PortLayout};

// A family of caller-defined components. A fresh width changes both
// the signature and the number of operations in the reusable definition.
fn mask(width: usize) -> Result<Component, HdlError> {
    let mut c = Component::new("mask")?;
    let data = c.input("data", width)?;
    let enable = c.input("enable", 1)?;
    let mut bits = Vec::new();
    for (i, bit) in data.into_iter().enumerate() {
        bits.push(c.lut(&format!("bit{i}"), [bit, enable[0]], |[x, en]| x && en)?);
    }
    c.output("out", &bits)?;
    Ok(c)
}

fn mux(width: usize) -> Result<Component, HdlError> {
    let gate = mask(width)?;
    let mut c = Component::new("mux")?;
    let a = c.input("a", width)?;
    let b = c.input("b", width)?;
    let sel = c.input("sel", 1)?;
    let inv = [c.lut("inv", [sel[0]], |[s]| !s)?];
    let left = c.instance("left", &gate, [("data", a.as_slice()), ("enable", &inv)])?;
    let right = c.instance("right", &gate, [("enable", &sel), ("data", &b)])?;
    let mut bits = vec![];
    for (&x, &y) in left.output("out")?.iter().zip(right.output("out")?) {
        bits.push(c.lut(&format!("join{}", bits.len()), [x, y], |[x, y]| x || y)?);
    }
    c.output("y", &bits)?;
    Ok(c)
}

#[test]
fn reusable_instances_keep_bit_order_and_paths() -> Result<(), HdlError> {
    for width in [1, 2, 3] {
        let mux = mux(width)?;
        assert_eq!(mux.blif()?, self::mux(width)?.blif()?);
        assert_eq!(mux.signal("right.enable"), mux.signal("sel"));
        let indexed = |port: &str, i| {
            if width > 1 {
                format!("{port}[{i}]")
            } else {
                port.to_owned()
            }
        };
        let mut pins = PortLayout::from([("sel".into(), (2, 0))]);
        for i in 0..width {
            let bit = mux.signal(&indexed("left.out", i)).unwrap();
            assert_eq!(mux.net_name(bit)?, format!("left.bit{i}"));
            assert_ne!(Some(bit), mux.signal(&indexed("right.out", i)));
            for (x, port) in [(0, "a"), (1, "b"), (3, "y")] {
                pins.insert(indexed(port, i), (x, i as i32));
            }
        }
        let c = mux.compile(&pins)?;
        assert_eq!(c.inputs.len(), 2 * width + 1);
        assert_eq!(c.outputs.len(), width);
        let cases: Vec<u64> = (0..1 << (2 * width + 1)).collect();
        for &n in &cases {
            let bits: Vec<_> = (0..c.inputs.len()).map(|i| ((n >> i) & 1) as u8).collect();
            let select = bits[2 * width] as usize;
            let actual: Vec<_> = c.eval_outputs(&bits).into_iter().map(|(_, b)| b).collect();
            assert_eq!(actual, bits[select * width..select * width + width]);
        }
        #[cfg(feature = "mc-tick")]
        {
            let report = nucleation_hdl::verify::verify(&c, &cases, 1000).unwrap();
            assert!(report.pass(), "{report:?}");
        }
    }
    Ok(())
}

#[test]
fn nested_instances_bind_constants_and_permuted_buses() -> Result<(), HdlError> {
    let mut top = Component::new("board")?;
    let d = top.input("d", 2)?;
    let on = top.lut("on", [], |[]| true)?;
    let inst = top.instance(
        "unit",
        &mux(2)?,
        [("a", d.as_slice()), ("b", &[d[1], d[0]]), ("sel", &[on])],
    )?;
    assert!(inst.output("unknown").is_err());
    assert_eq!(top.signal("unit.right.data[0]"), Some(d[1]));
    assert_eq!(top.signal("unit.right.enable"), Some(on));
    top.output("y", inst.output("y")?)?;
    let pins = PortLayout::from([
        ("d[0]".into(), (0, 0)),
        ("d[1]".into(), (0, 1)),
        ("y[0]".into(), (1, 0)),
        ("y[1]".into(), (1, 1)),
    ]);
    assert_eq!(
        top.compile(&pins)?.eval_outputs(&[0, 1]),
        [("y[0]".into(), 1), ("y[1]".into(), 0)]
    );
    Ok(())
}

#[test]
fn failed_bindings_leave_the_parent_unchanged() -> Result<(), HdlError> {
    let child = mask(2)?;
    let mut c = Component::new("top")?;
    let d = c.input("x", 2)?;
    let en = c.input("e", 1)?;
    let foreign = child.signal("enable").unwrap();
    c.output("tap", &d)?;
    let before = c.blif()?;
    assert!(c.instance("g", &child, [("data", &d)]).is_err());
    assert!(c
        .instance("g", &child, [("data", &d), ("data", &d)])
        .is_err());
    assert!(c
        .instance("g", &child, [("data", &en), ("enable", &en)])
        .is_err());
    assert!(c
        .instance("g", &child, [("data", &d), ("unknown", &en)])
        .is_err());
    assert!(c
        .instance(
            "g",
            &child,
            [("data", d.as_slice()), ("enable", &[foreign])]
        )
        .is_err());
    assert!(c.lut("g", [foreign], |[b]| b).is_err());
    assert!(c.output("g", &[foreign]).is_err());
    assert!(c.net_name(foreign).is_err());
    assert_eq!(before, c.blif()?);
    c.instance("g", &child, [("data", &d), ("enable", &en)])?;
    assert!(c
        .instance("g", &child, [("data", &d), ("enable", &en)])
        .is_err());
    Ok(())
}

#[test]
fn malformed_definitions_are_rejected() -> Result<(), HdlError> {
    let mut c = Component::new("top")?;
    for name in ["", "1", "a[0]", "a.b", "a#b", "a\n.end", "a b"] {
        assert!(c.input(name, 1).is_err());
    }
    assert!(c.input("x", 0).is_err());
    let x = c.input("x", 1)?[0];
    assert!(c.input("x", 2).is_err());
    assert!(c.output("x", &[x]).is_err());
    assert!(c.output("y", &[]).is_err());
    assert!(c.lut("too_large", [x; 4], |_| false).is_err());
    assert!(c.blif().is_err());
    Ok(())
}

fn counter(init: &[bool]) -> Result<Component, HdlError> {
    let mut c = Component::new("counter")?;
    let clk = c.input("clk", 1)?[0];
    let q = c.state("count", clk, init)?;
    let mut carry = c.lut("one", [], |[]| true)?;
    let mut d = Vec::new();
    for (i, &bit) in q.iter().enumerate() {
        d.push(c.lut(&format!("sum{i}"), [bit, carry], |[x, y]| x ^ y)?);
        if i + 1 < q.len() {
            carry = c.lut(&format!("carry{i}"), [bit, carry], |[x, y]| x && y)?;
        }
    }
    c.next(&q, &d)?;
    c.output("out", &q)?;
    Ok(c)
}

#[test]
fn feedback_through_clocked_state() -> Result<(), HdlError> {
    let c = counter(&[true, false, true])?.compile(&PortLayout::from([
        ("clk".into(), (0, 0)),
        ("out[0]".into(), (1, 0)),
        ("out[1]".into(), (1, 1)),
        ("out[2]".into(), (1, 2)),
    ]))?;
    let mut state: Vec<_> = c.latches.iter().map(|l| l.init).collect();
    for i in 5..21usize {
        assert_eq!(state, [i & 1, (i >> 1) & 1, (i >> 2) & 1].map(|v| v as u8));
        state = c.latch_next(&c.seq_eval(&[], &state));
    }
    #[cfg(feature = "mc-tick")]
    {
        let report = nucleation_hdl::verify::verify_clocked(&c, &[0; 16], 40, 500).unwrap();
        assert!(report.pass(), "{report:?}");
    }
    Ok(())
}

#[test]
fn children_share_a_clock_with_independent_state() -> Result<(), HdlError> {
    let mut cell = Component::new("storage")?;
    let clock = cell.input("clock", 1)?[0];
    let d = cell.input("data", 1)?[0];
    let en = cell.input("write", 1)?[0];
    let q = cell.state("saved", clock, &[true])?;
    let next = cell.lut("choose", [q[0], d, en], |[q, d, en]| if en { d } else { q })?;
    cell.next(&q, &[next])?;
    cell.output("out", &q)?;

    let mut top = Component::new("pair")?;
    let clk = top.input("clk", 1)?;
    let data = top.input("d", 1)?;
    let enables = top.input("write", 2)?;
    let mut bits = Vec::new();
    for (i, &enable) in enables.iter().enumerate() {
        let inst = top.instance(
            &format!("slot{i}"),
            &cell,
            [
                ("clock", clk.as_slice()),
                ("data", &data),
                ("write", &[enable]),
            ],
        )?;
        bits.push(inst.output("out")?[0]);
    }
    top.output("value", &bits)?;
    let c = top.compile(&PortLayout::from([
        ("clk".into(), (0, 0)),
        ("d".into(), (1, 0)),
        ("write[0]".into(), (2, 0)),
        ("write[1]".into(), (2, 1)),
        ("value[0]".into(), (3, 0)),
        ("value[1]".into(), (3, 1)),
    ]))?;
    assert_eq!(c.clock.as_ref().unwrap().net, "clk");
    assert_eq!(c.latches[0].q, "slot0.saved");
    assert_eq!(c.latches[1].q, "slot1.saved");
    let cases = [0, 2, 4, 3, 5, 6, 7, 0, 2, 1, 5, 4];
    let mut state = vec![1, 1];
    for code in cases {
        let bits = [0, 1, 2].map(|k| ((code >> k) & 1) as u8);
        let next = c.latch_next(&c.seq_eval(&bits, &state));
        for i in 0..2 {
            if bits[i + 1] != 0 {
                state[i] = bits[0];
            }
        }
        assert_eq!(state, next);
    }
    #[cfg(feature = "mc-tick")]
    {
        let report = nucleation_hdl::verify::verify_clocked(&c, &cases, 40, 500).unwrap();
        assert!(report.pass(), "{report:?}");
    }
    Ok(())
}

#[test]
fn state_requires_one_driver_and_one_clock() -> Result<(), HdlError> {
    let mut c = Component::new("storage")?;
    let clk = c.input("clk", 1)?[0];
    let other = c.input("other", 1)?[0];
    let q = c.state("saved", clk, &[true, false])?;
    c.output("out", &q)?;
    assert!(c.state("another", other, &[true]).is_err());
    assert!(c.state("empty", clk, &[]).is_err());
    assert!(c.blif().is_err());
    assert!(c.next(&q, &[other]).is_err());
    assert!(c.next(&q[..1], &[other]).is_err());
    assert!(c.next(&[q[1], q[0]], &q).is_err());
    c.next(&q, &[other, q[1]])?;
    assert!(c.next(&q, &q).is_err());
    c.blif()?;
    Ok(())
}
