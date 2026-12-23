#![cfg(feature = "native")]

use mc_tick::{embed::SimulationBuilder, Bounds, Pos};
use mc_tick_jit::{Circuit, Clocked};
use std::path::Path;

#[path = "../examples/support/mod.rs"]
mod support;

#[test]
fn phase_state_and_reset_match_a_physical_lock() {
    let pos = |x, z| Pos::new(x, 1, z);
    let (clock, d, q) = (pos(0, 2), pos(-1, 0), pos(0, 0));
    let mut builder = SimulationBuilder::new(Bounds::new(Pos::new(-4, -2, -4), Pos::new(5, 5, 5)));
    for (p, state) in [
        (
            clock,
            "minecraft:lever[face=floor,facing=north,powered=false]",
        ),
        (d, "minecraft:lever[face=floor,facing=north,powered=true]"),
        (
            q,
            "minecraft:repeater[delay=1,facing=west,locked=false,powered=false]",
        ),
        (
            pos(0, 1),
            "minecraft:repeater[delay=1,facing=south,locked=false,powered=false]",
        ),
    ] {
        builder.set_block(Pos::new(p.x, 0, p.z), "minecraft:stone");
        builder.set_block(p, state);
    }
    let mut sim = builder.build().unwrap();
    sim.settle();
    sim.run_until_quiescent(200);
    assert_eq!(support::read(&sim, q), 15);
    // Swapping D and CLK makes the lock depend on a data pin.
    assert!(Clocked::compile(&sim, &[clock], d, &[q]).is_err());
    let mut code = Clocked::compile(&sim, &[d], clock, &[q]).unwrap();
    let mut out = [0];
    let mut prev = (false, true);
    for (high, bit, expect) in [
        (true, true, 15),
        (true, false, 15),
        (false, false, 0),
        (true, false, 0),
        (true, true, 0),
        (false, true, 15),
    ] {
        if high != prev.0 {
            sim.use_block(clock)
        }
        if bit != prev.1 {
            sim.use_block(d)
        }
        sim.run_until_quiescent(200);
        assert!(sim.is_quiescent());
        code.phase(high, &[bit], &mut out).unwrap();
        assert_eq!(support::read(&sim, q), expect);
        assert_eq!(out, [expect]);
        prev = (high, bit);
    }
    code.phase(false, &[false], &mut out).unwrap();
    code.reset();
    code.phase(true, &[false], &mut out).unwrap();
    assert_eq!(out, [15]);
    sim.use_block(d);
    sim.run_until_quiescent(200);
    assert!(Clocked::compile(&sim, &[clock], d, &[q]).is_err());
}

#[test]
fn real_counter_wraps_and_replays() {
    let path =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../research/redstone-eda/showcase/counter4.schem");
    let sim = support::board(&path).unwrap();
    let clock = Pos::new(46, 1, 7);
    let pins: Vec<_> = (0..4).map(|k| Pos::new(48, 1, 10 + 13 * k)).collect();
    assert!(Circuit::compile(&sim, &[clock], &pins).is_err());
    let mut code = Clocked::compile(&sim, &[], clock, &pins).unwrap();
    assert_eq!(code.storage_elements(), 8);
    for _ in 0..2 {
        code.reset();
        for i in 1..=19 {
            let mut q = [0; 4];
            code.cycle(&[], &mut q).unwrap();
            for (k, &v) in q.iter().enumerate() {
                assert_eq!(v > 0, i & (1 << k) != 0)
            }
        }
    }
    assert_eq!(support::read(&sim, pins[0]), 0);
}

#[test]
fn comparator_self_tap_is_boolean_only() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../research/redstone-eda/showcase/adder4_cells.schem");
    let sim = support::board(&path).unwrap();
    let mut pins = vec![Pos::new(23, 1, 0)];
    for z in [3, 7] {
        pins.extend((0..4).map(|i| Pos::new(0, 1, z + i * 13)));
    }
    assert!(Circuit::compile(&sim, &pins, &[Pos::new(7, 1, 7)]).is_err());
    let mut c = Circuit::compile(&sim, &pins, &[Pos::new(9, 1, 7)]).unwrap();
    for (a, b) in [(true, false), (false, false), (false, true), (true, true)] {
        let mut inputs = [false; 9];
        inputs[1] = a;
        inputs[5] = b;
        let mut out = [0];
        c.evaluate(&inputs, &mut out).unwrap();
        assert_eq!(out[0] > 0, a ^ b);
    }
}
