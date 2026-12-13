//! Check electrical isolation of adjacent word buses in the physical build.
#![cfg(feature = "mc-tick")]

use nucleation_hdl::{
    plan_lanes,
    verify::{simulate, Levers},
    LaneLayout, PortLayout, Value,
};
use std::fmt::Write;

fn word(name: &str) -> Vec<String> {
    (0..4).map(|i| format!("{name}[{i}]")).collect()
}

#[test]
fn two_reads_and_a_return_stay_independent() {
    // Invert each input to make a real driver in the first region.
    // The second region XORs the two read words and a mask. For any
    // pair of reads we can choose the mask to drive any return word.
    let mut text = format!(
        ".inputs {} {} {}\n.outputs {}\n",
        word("x").join(" "),
        word("y").join(" "),
        word("mask").join(" "),
        word("out").join(" "),
    );
    let mut panel = PortLayout::new();
    for i in 0..4 {
        for (column, name) in ["x", "y", "out", "mask"].into_iter().enumerate() {
            panel.insert(format!("{name}[{i}]"), (column as i32, i));
        }
        writeln!(text, ".names x[{i}] a[{i}]\n0 1").unwrap();
        writeln!(text, ".names y[{i}] b[{i}]\n0 1").unwrap();
        writeln!(text, ".names a[{i}] b[{i}] mix[{i}]\n01 1\n10 1").unwrap();
        writeln!(text, ".names mix[{i}] mask[{i}] back[{i}]\n01 1\n10 1").unwrap();
        writeln!(text, ".names back[{i}] out[{i}]\n0 1").unwrap();
    }
    let spec = LaneLayout {
        anchors: word("out"),
        regions: [
            vec![word("a"), word("b"), word("out")],
            vec![word("mix"), word("back")],
        ],
        buses: vec![word("a"), word("b"), word("back")],
    };
    let (c, r) = plan_lanes(&text, "isolated", &panel, &spec, &Default::default()).unwrap();
    assert_eq!(r.candidates[r.selected].row_pitch, 4);
    let mut seen = [[false; 4]; 3];
    for run in &r.runs {
        let (x, y, start) = run.start;
        let (u, v, end) = run.finish;
        assert_eq!((x, y), (u, v));
        assert_eq!((end - start).signum(), if run.bus < 2 { 1 } else { -1 });
        assert!(!std::mem::replace(&mut seen[run.bus][run.bit], true));
        assert_eq!(run.signal, c.comp.vid(&spec.buses[run.bus][run.bit], 1));
    }
    assert_eq!(seen, [[true; 4]; 3]);
    let mut sim = simulate(&c.build, 10_000).unwrap();
    sim.sim.discard_recording();
    let mut levers = Levers::new(&sim, c.levers.iter().map(|l| l.1).collect());

    // Gray code flips just one lever per step. This bijection covers all
    // 16^3 bus combinations, including 010 and 101 across the three tracks
    // and alternating 0101/1010 between adjacent bits within each word.
    for step in 0u16..4096 {
        let inputs = step ^ (step >> 1);
        let bits: [bool; 12] = std::array::from_fn(|i| inputs & (1 << i) != 0);
        assert!(
            levers.set(&mut sim, &bits, 2_000),
            "unsettled input {inputs:03x}"
        );
        let a = !inputs & 15;
        let b = !(inputs >> 4) & 15;
        let back = a ^ b ^ (inputs >> 8);
        for run in &r.runs {
            let expected = [a, b, back][run.bus] & (1 << run.bit) != 0;
            let (x, y, z) = c.probes[&run.signal];
            assert_eq!(
                sim.on(x, y, z),
                expected,
                "input {inputs:03x} driver {}",
                run.signal
            );
            let (x, y, z0) = run.start;
            let z1 = run.finish.2;
            // Inspect every wire and repeater, including both endpoints.
            // A short on a read line could be hidden at the output by XOR.
            for z in z0.min(z1)..=z0.max(z1) {
                let power = sim.power(x, y, z);
                let on = if power >= 0 {
                    Some(power > 0)
                } else {
                    sim.powered(x, y, z)
                };
                assert_eq!(
                    on,
                    Some(expected),
                    "A={a:04b} B={b:04b} return={back:04b}, {} at ({x},{y},{z})",
                    run.signal
                );
            }
        }
        for (i, (name, value)) in c.outputs.iter().enumerate() {
            let Value::Vid(id) = value else {
                panic!("missing driver for {name}")
            };
            let (x, y, z) = c.probes[id];
            let expected = back & (1 << i) == 0;
            assert_eq!(sim.on(x, y, z), expected, "input {inputs:03x} {name}");
            let lamp = if expected {
                "minecraft:redstone_lamp[lit=true]"
            } else {
                "minecraft:redstone_lamp[lit=false]"
            };
            assert_eq!(sim.block(0, y, z), lamp, "input {inputs:03x} lamp {name}");
        }
    }
}
