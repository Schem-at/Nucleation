use mc_tick::{embed::SimulationBuilder, Bounds, Pos, Simulation};
use mc_tick_jit::Circuit;
#[cfg(feature = "native")]
use mc_tick_jit::Native;

const LEVER: &str = "minecraft:lever[face=floor,facing=east,powered=false]";
const DUST: &str = "minecraft:redstone_wire[east=side,north=none,power=0,south=none,west=side]";
const WEST: &str = "minecraft:repeater[delay=1,facing=west,locked=false,powered=false]";
fn p(x: i32, z: i32) -> Pos {
    Pos::new(x, 1, z)
}
fn sim(cells: &[(Pos, &str)]) -> Simulation {
    let mut build = SimulationBuilder::new(Bounds::new(Pos::new(-5, -2, -5), Pos::new(22, 5, 6)));
    for &(pos, state) in cells {
        build.set_block(Pos::new(pos.x, 0, pos.z), "minecraft:stone");
        build.set_block(pos, state);
    }
    let mut s = build.build().unwrap();
    s.settle();
    s.run_until_quiescent(100);
    assert!(s.is_quiescent());
    s
}

#[test]
fn dust_attenuation_and_probe_order() {
    let mut blocks = vec![(p(0, 0), LEVER)];
    blocks.extend((1..=16).map(|i| (p(i, 0), DUST)));
    let s = sim(&blocks);
    let probes = [p(16, 0), p(15, 0), p(1, 0), p(0, 0), p(7, 0), p(7, 0)];
    let mut c = Circuit::compile(&s, &[p(0, 0)], &probes).unwrap();
    let mut out = [0; 6];
    c.evaluate(&[true], &mut out).unwrap();
    assert_eq!(out, [0, 1, 15, 15, 9, 9]);
    c.evaluate(&[false], &mut out).unwrap();
    assert_eq!(out, [0; 6]);
    assert!(c.evaluate(&[], &mut out).is_err());
    assert!(c.evaluate(&[true], &mut []).is_err());
}

#[test]
fn analog_side_input_matches_tick_engine() {
    for mode in ["compare", "subtract"] {
        let cmp = format!("minecraft:comparator[facing=west,mode={mode},powered=false]");
        let mut s = sim(&[
            (p(-3, 0), LEVER),
            (p(-2, 0), DUST),
            (p(-1, 0), DUST),
            (p(0, 0), &cmp),
            (
                p(0, 1),
                "minecraft:comparator[facing=south,mode=compare,powered=false]",
            ),
            (p(0, 2), "minecraft:composter[level=7]"),
            (p(1, 0), WEST),
            (p(2, 0), "minecraft:redstone_lamp[lit=false]"),
        ]);
        let mut c = Circuit::compile(&s, &[p(-3, 0)], &[p(0, 0), p(2, 0)]).unwrap();
        let mut out = [0; 2];
        for bit in [true, false, true, false] {
            s.use_block(p(-3, 0));
            assert!(Circuit::compile(&s, &[p(-3, 0)], &[p(0, 0)]).is_err());
            s.run_until_quiescent(100);
            assert!(s.is_quiescent());
            let actual = s.comparator_outputs().get(&p(0, 0)).copied().unwrap_or(0);
            let lamp = s
                .registry()
                .descriptor(s.world().get(p(2, 0)))
                .unwrap()
                .contains("lit=true");
            c.evaluate(&[bit], &mut out).unwrap();
            assert_eq!(out, [actual, 15 * u8::from(lamp)]);
            assert_eq!(
                actual,
                if !bit {
                    0
                } else if mode == "compare" {
                    14
                } else {
                    7
                }
            );
        }
    }
}

#[test]
fn invalid_pins_state_and_feedback_are_rejected() {
    let a = p(0, 0);
    let s = sim(&[(a, LEVER)]);
    for inputs in [vec![], vec![a, a], vec![p(1, 0)], vec![p(100, 0)]] {
        assert!(Circuit::compile(&s, &inputs, &[a]).is_err());
    }
    for outputs in [vec![], vec![p(10, 0)], vec![p(i32::MAX, 0)]] {
        assert!(Circuit::compile(&s, &[a], &outputs).is_err());
    }
    let cycle = sim(&[
        (a, WEST),
        (p(1, 0), "minecraft:stone"),
        (
            p(1, 1),
            "minecraft:repeater[delay=1,facing=north,locked=false,powered=false]",
        ),
        (p(1, 2), "minecraft:stone"),
        (p(-1, 2), "minecraft:stone"),
        (
            p(-1, 1),
            "minecraft:repeater[delay=1,facing=south,locked=false,powered=false]",
        ),
        (p(-1, 0), "minecraft:stone"),
        (
            p(0, 2),
            "minecraft:repeater[delay=1,facing=east,locked=false,powered=false]",
        ),
    ]);
    assert!(matches!(
        Circuit::compile(&cycle, &[], &[a]),
        Err(mc_tick_jit::CompileError::FeedbackCycle(_))
    ));
    let lock = sim(&[
        (a, WEST),
        (
            p(0, 1),
            "minecraft:repeater[delay=1,facing=south,locked=false,powered=false]",
        ),
    ]);
    assert!(Circuit::compile(&lock, &[], &[a])
        .err()
        .unwrap()
        .to_string()
        .contains("lock"));
    let unsupported = sim(&[(
        a,
        "minecraft:stone_button[face=floor,facing=north,powered=false]",
    )]);
    assert!(matches!(
        Circuit::compile(&unsupported, &[], &[a]),
        Err(mc_tick_jit::CompileError::UnsupportedComponent(_))
    ));
}

#[cfg(feature = "native")]
#[test]
fn constant_and_direct_outputs_without_code() {
    let s = sim(&[(p(0, 0), LEVER), (p(4, 0), "minecraft:redstone_block")]);
    let plan = Circuit::compile(&s, &[p(0, 0)], &[p(4, 0), p(0, 0)]).unwrap();
    for mut backend in [
        Native::compile(plan.clone()).unwrap(),
        Native::compile_simd(plan).unwrap(),
    ] {
        let mut out = [0; 4];
        backend.evaluate_many(2, &[false, true], &mut out).unwrap();
        assert_eq!(out, [15, 0, 15, 15]);
        assert!(backend.evaluate_many(usize::MAX, &[], &mut out).is_err());
    }
}
