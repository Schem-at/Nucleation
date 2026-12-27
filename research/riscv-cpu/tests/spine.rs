//! The two searches behind the machine: buses that find their way through each other in three
//! dimensions, and places for tiles.

use std::collections::BTreeMap;

use riscv_cpu::assembly::{Assembly, Flip};
use riscv_cpu::contract::{add, EAST, NORTH, P3, SOUTH};
use riscv_cpu::floor::{Item, Link, Pin, Place, Plan, Puzzle, Rule};
use riscv_cpu::kit::bus_end;
use riscv_cpu::lsu::stack;
use riscv_cpu::spine::{route, BusNet};
use riscv_cpu::{drc, BuiltTile, TileSim};

const WORDS: [u64; 5] = [0xFFFF_FFFF, 0, 0x5555_5555, 0xDEAD_BEEF, 0x8000_0001];

/// Two words cross, one of them forks, and all four pins lie on different levels.
#[test]
fn buses_cross_and_fork() {
    let ports: [(&str, P3, P3); 5] = [
        ("a", (0, 11, 40), EAST),
        ("b", (45, 20, 0), SOUTH),
        ("a_far", (90, 16, 44), EAST),
        ("a_near", (70, 5, 5), NORTH),
        ("b_far", (40, 8, 90), SOUTH),
    ];
    let mut ends = BuiltTile::new("ends");
    for (name, at, flow) in ports {
        let pins = stack(at, 0..32);
        for &p in &pins {
            ends.repeater(p, flow, 1, "minecraft:stone");
        }
        let source = name.len() == 1;
        let side = if source {
            &mut ends.outputs
        } else {
            &mut ends.inputs
        };
        side.insert(name.into(), pins);
    }
    let end = |name: &str| bus_end(&ends, name, 0);
    let net = |name: &str, to: &[&str]| BusNet {
        name: name.into(),
        from: end(name),
        to: to.iter().map(|n| (n.to_string(), end(n))).collect(),
    };
    let nets = [net("a", &["a_far", "a_near"]), net("b", &["b_far"])];
    let mut asm = Assembly::new("crossing");
    asm.place(&ends, (0, 0, 0), "ends");
    let (lo, hi) = asm.tile.bounds();
    let region = (add(lo, (-8, -8, -8)), add(hi, (8, 8, 8)));
    let spine = route(&asm.tile, &nets, &[], region).unwrap();
    let built = spine.walls().build(&mut asm).unwrap();
    let delays: BTreeMap<String, u32> = spine.delays(&built).into_iter().collect();
    println!("{} columns, {delays:?}", spine.length());
    // From the levers to the pins: inside out.
    let sources = ["a", "b"].map(|n| (n.to_string(), ends.outputs[n].clone()));
    let sinks = ["a_far", "a_near", "b_far"].map(|n| (n.to_string(), ends.inputs[n].clone()));
    asm.tile.inputs = sources.into_iter().collect();
    asm.tile.outputs = sinks.into_iter().collect();
    let tile = asm.tile.finish(0);
    drc(&tile).assert_clean();
    let mut s = TileSim::new(&tile).unwrap();
    for (k, &a) in WORDS.iter().enumerate() {
        let b = WORDS[(k + 2) % WORDS.len()];
        s.set("a", a);
        s.set("b", b);
        s.settle(200).unwrap();
        assert_eq!(
            [s.read("a_far"), s.read("a_near"), s.read("b_far")],
            [a, a, b]
        );
    }
    // The delays that the machine's clock relies on, with a repeater at either end.
    for (from, to) in [("a", "a_far"), ("a", "a_near"), ("b", "b_far")] {
        s.set(from, 0);
        s.settle(200).unwrap();
        let t = s.measure(&[(from, 0xFFFF_FFFF)], to, 200).unwrap();
        assert_eq!(t.first, t.last, "{to}: the bits part");
        assert_eq!(t.last, delays[&format!("{from}>{to}")] + 4, "{to}");
    }
}

fn block(size: P3) -> BuiltTile {
    let mut t = BuiltTile::new("block");
    for x in 0..size.0 {
        for y in 0..size.1 {
            for z in 0..size.2 {
                t.set((x, y, z), "minecraft:stone");
            }
        }
    }
    t
}

/// The box of a tile in its place.
fn boxed(tile: &BuiltTile, place: Place) -> (P3, P3) {
    let shift = add(place.at, place.flip.shift(tile.bounds()));
    let (lo, hi) = tile.bounds();
    let (p, q) = (place.flip.point(lo), place.flip.point(hi));
    let low = (p.0.min(q.0), p.1.min(q.1), p.2.min(q.2));
    let high = (p.0.max(q.0), p.1.max(q.1), p.2.max(q.2));
    (add(low, shift), add(high, shift))
}

/// Tiles stay apart, the panel lies outside, the screen can be seen, and a seed always gives the
/// same plan.
#[test]
fn places_keep_the_rules() {
    let tiles = [
        block((60, 40, 12)),
        block((40, 24, 40)),
        block((24, 40, 30)),
        block((3, 3, 9)),
    ];
    let away = [SOUTH, NORTH, EAST, EAST];
    let rules = [
        Rule::Screen(Flip::of(0).code(), ((4, 4, 0), (55, 35, 0))),
        Rule::Free,
        Rule::Free,
        Rule::Outside,
    ];
    let items: Vec<Item> = (0..4)
        .map(|i| {
            let (lo, hi) = tiles[i].bounds();
            let at = if away[i] == NORTH { lo } else { hi };
            Item {
                name: "tile",
                tile: &tiles[i],
                pins: vec![Pin {
                    at,
                    away: away[i],
                    height: 1,
                }],
                rule: rules[i],
            }
        })
        .collect();
    let link = |a: usize, b: usize| Link {
        ends: vec![(a, 0), (b, 0)],
        bus: b < 3,
    };
    let links = [link(0, 1), link(0, 2), link(1, 3)];
    let puzzle = Puzzle::new(&items, &links, 1);
    let plan: Plan = puzzle.solve(3, 60_000).expect("a plan");
    assert_eq!(puzzle.solve(3, 60_000).expect("a plan").places, plan.places);
    let boxes: Vec<(P3, P3)> = tiles
        .iter()
        .zip(&plan.places)
        .map(|(t, &p)| boxed(t, p))
        .collect();
    println!("{boxes:?}, {} blocks", plan.volume);
    for (i, a) in boxes.iter().enumerate() {
        for b in &boxes[i + 1..] {
            let apart = |lo: i32, hi: i32, l: i32, h: i32| hi < l || h < lo;
            assert!(
                apart(a.0 .0, a.1 .0, b.0 .0, b.1 .0)
                    || apart(a.0 .1, a.1 .1, b.0 .1, b.1 .1)
                    || apart(a.0 .2, a.1 .2, b.0 .2, b.1 .2),
                "{a:?} and {b:?} overlap"
            );
        }
    }
    let (lo, hi) = boxes[0];
    for b in &boxes[1..] {
        let beside = b.1 .0 < lo.0 || b.0 .0 > hi.0 || b.1 .1 < lo.1 || b.0 .1 > hi.1;
        assert!(beside || b.0 .2 > lo.2, "{b:?} stands before the screen");
    }
}
