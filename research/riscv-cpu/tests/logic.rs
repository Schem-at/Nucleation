//! Control logic: exhaustive truth tables, exact delays.

use riscv_cpu::contract::{EAST, NORTH, P3, SOUTH};
use riscv_cpu::logic::{self, Sum};
use riscv_cpu::route::{connect, Net};
use riscv_cpu::{drc, BuiltTile, TileSim};

/// Try every input word; every output that moves must move exactly `latency_gt` later.
fn exhaustive(name: &str, inputs: &[&'static str], outputs: &[Sum]) {
    let t = logic::pla(name, inputs, outputs);
    drc(&t).assert_clean();
    let mut s = TileSim::new(&t).unwrap();
    let golden = |w: u64| {
        logic::evaluate(outputs, |n| {
            w >> inputs.iter().position(|i| *i == n).unwrap() & 1 == 1
        })
    };
    let check = |s: &mut TileSim, want: &[bool], when: &str| {
        for (o, &v) in outputs.iter().zip(want) {
            assert_eq!(s.read(o.name) == 1, v, "{name}.{} {when}", o.name);
        }
    };
    let mut before = golden(0);
    check(&mut s, &before, "at rest");
    // Gray order changes one input at a time, so every single-input path is timed.
    for i in 1..1u64 << inputs.len() {
        let w = i ^ i >> 1;
        inputs
            .iter()
            .enumerate()
            .for_each(|(b, n)| s.set(n, w >> b & 1));
        s.run(t.latency_gt - 1).unwrap();
        check(&mut s, &before, &format!("one tick early, inputs {w:b}"));
        s.step().unwrap();
        before = golden(w);
        check(&mut s, &before, &format!("on time, inputs {w:b}"));
        s.settle(10).unwrap();
        check(&mut s, &before, &format!("later, inputs {w:b}"));
    }
    println!(
        "{name}: {} gt, {:?}, {} blocks",
        t.latency_gt,
        t.dims,
        t.blocks.len()
    );
}

#[test]
fn region_decoder() {
    let (i, o) = logic::region_decoder();
    exhaustive("region_decoder", &i, &o);
}

#[test]
fn pc_select() {
    let (i, o) = logic::pc_select();
    exhaustive("pc_select", &i, &o);
}

#[test]
fn write_mask() {
    let (i, o) = logic::write_mask();
    exhaustive("write_mask", &i, &o);
}

#[test]
fn latch_remembers() {
    for init in [false, true] {
        let t = logic::sr_latch(init);
        drc(&t).assert_clean();
        let mut s = TileSim::new(&t).unwrap();
        assert_eq!(
            (s.read("q"), s.read("q2"), s.read("nq")),
            (init.into(), init.into(), (!init).into())
        );
        for (pin, q) in [
            ("set", 1),
            ("set", 1),
            ("reset", 0),
            ("reset", 0),
            ("set", 1),
            ("reset", 0),
        ] {
            s.set(pin, 1);
            s.run(2).unwrap();
            s.set(pin, 0);
            s.settle(40).unwrap();
            assert_eq!(
                (s.read("q"), s.read("q2"), s.read("nq")),
                (q, q, 1 - q),
                "after {pin}"
            );
            assert_eq!(s.read("safe"), q, "after {pin}");
        }
        // With both held, the safe output obeys reset.
        s.set("set", 1);
        s.set("reset", 1);
        s.settle(40).unwrap();
        assert_eq!((s.read("q"), s.read("safe")), (1, 0));
    }
}

#[test]
fn delay_line_is_exact_and_keeps_pulses() {
    for fold in [SOUTH, NORTH] {
        check_delay_line(fold);
    }
}

fn check_delay_line(fold: P3) {
    let segments = [6, 8, 50, 102, 300];
    let t = logic::delay_line("line", &segments, fold).unwrap();
    drc(&t).assert_clean();
    let mut s = TileSim::new(&t).unwrap();
    for width in [1, 2, 8, 20] {
        let mut on = vec![None; segments.len() + 1];
        let mut off = on.clone();
        s.set("in", 1);
        let start = s.now();
        for gt in 1..=560 {
            if gt == width + 1 {
                s.set("in", 0);
            }
            s.step().unwrap();
            let v = s.read("taps");
            for k in 0..on.len() {
                match (v >> k & 1 == 1, on[k], off[k]) {
                    (true, None, _) => on[k] = Some(gt),
                    (false, Some(_), None) => off[k] = Some(gt),
                    (true, _, Some(_)) => panic!("tap {k} fired twice"),
                    _ => {}
                }
            }
        }
        assert_eq!(s.now() - start, 560);
        let mut at = 10;
        for k in 0..on.len() {
            assert_eq!(on[k], Some(at), "tap {k} for a {width} gt pulse");
            assert_eq!(
                off[k],
                Some(at + width.max(8)),
                "tap {k} for a {width} gt pulse"
            );
            at += segments.get(k).copied().unwrap_or(0);
        }
    }
}

/// Twelve crossing nets between two rows of pins: each must arrive alone.
#[test]
fn router_keeps_nets_apart() {
    const NETS: i32 = 12;
    let mut t = BuiltTile::new("crossbar");
    let (mut ins, mut outs) = (Vec::new(), Vec::new());
    for i in 0..NETS {
        t.repeater((0, 1, 4 * i), EAST, 1, "minecraft:stone");
        t.repeater((40, 1, 4 * i), EAST, 1, "minecraft:stone");
        ins.push((0, 1, 4 * i));
        outs.push((40, 1, 4 * i));
    }
    let to = |i: i32| (i * 5 + 3) % NETS;
    let nets: Vec<Net> = (0..NETS)
        .map(|i| Net {
            from: ins[i as usize],
            to: outs[to(i) as usize],
            flow: EAST,
            group: None,
        })
        .collect();
    let delays = connect(&mut t, &nets, &[], 6).unwrap();
    t.inputs.insert("in".into(), ins);
    t.outputs.insert("out".into(), outs);
    let t = t.finish(0);
    drc(&t).assert_clean();
    let mut s = TileSim::new(&t).unwrap();
    for i in 0..NETS {
        s.set("in", 0);
        s.settle(200).unwrap();
        let timing = s.measure(&[("in", 1 << i)], "out", 200).unwrap();
        assert_eq!(s.read("out"), 1 << to(i), "net {i}");
        // Two more repeaters: the pins themselves.
        assert_eq!(
            (timing.first, timing.last),
            (delays[i as usize] + 4, delays[i as usize] + 4)
        );
    }
    println!("crossbar {:?} {} blocks", t.dims, t.blocks.len());
}
