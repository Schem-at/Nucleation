//! Circuits that compute with signal strength.

use crate::circuit::{cells, input, output, replay, steps, table, Circuit, Port, Settle};
use crate::grid::{load, Dir, Grid, Pos};
use crate::{repo, Build, Rng};
use serde_json::json;

const CATEGORY: &str = "analog";
const HERE: &str = "gen_benchmark_schematics";

pub const ALL: &[(&str, Build)] = &[
    ("hex_subtractor", hex_subtractor),
    ("hex_threshold", hex_threshold),
    ("hex_mux", hex_mux),
    ("hex_latch", hex_latch),
    ("hex_codec", hex_codec),
    ("hex_max", hex_max),
    ("hex_min", hex_min),
    ("hex_abs_diff", hex_abs_diff),
    ("hex_equal", hex_equal),
    ("hex_saturating_adder", hex_saturating_adder),
    ("hex_side_isolation", hex_side_isolation),
    ("hex_to_unary", hex_to_unary),
    ("hex_priority_encoder", hex_priority_encoder),
];

/// Four bits on one wire, as signal strength.
fn hex(port: Port) -> Port {
    port.key("bus.encoding", "hex_analog")
}

fn hex_in(name: &'static str, at: Pos) -> Port {
    hex(input(name, "unsigned:4", vec![at]))
}

fn hex_out(name: &'static str, at: Pos) -> Port {
    hex(output(name, "unsigned:4", vec![at]))
}

/// All 256 operand pairs, scrambled so both inputs move between calls.
fn pairs() -> impl Iterator<Item = (u64, u64)> {
    (0..256u64).map(|call| {
        let n = call * 151 % 256;
        (n & 15, n >> 4)
    })
}

/// Barrel `a` behind a comparator, barrel `b` at its side.
fn two_barrels(mode: &str) -> Grid {
    let mut g = Grid::new("light_gray_concrete");
    g.barrel((0, 1, 0));
    g.comparator((1, 1, 0), Dir::E, mode);
    g.dust((2, 1, 0));
    g.barrel((1, 1, 2));
    g.comparator((1, 1, 1), Dir::N, "compare");
    // Barrels need no support; the corner keeps the build at the origin.
    g.block((0, 0, 0));
    g
}

fn hex_subtractor() -> Result<Circuit, String> {
    let rows = pairs()
        .map(|(a, b)| vec![a, b, a.saturating_sub(b)])
        .collect();
    Ok(Circuit {
        category: CATEGORY,
        name: "hex_subtractor",
        about: "Subtracting comparator: y = max(a - b, 0). Inputs are barrel fill levels.",
        source: HERE,
        machine: two_barrels("subtract").schematic("hex_subtractor"),
        bake: true,
        ports: vec![
            hex_in("a", (0, 1, 0)),
            hex_in("b", (1, 1, 2)),
            hex_out("y", (2, 1, 0)),
        ],
        tests: vec![
            table("exhaustive", &["a", "b"], &["y"], Settle::Measured, rows),
            // b passes one comparator more than a; each takes 2 ticks.
            steps(
                "side_input_arrives_later",
                vec![
                    json!({"in":{"a":12},"out":{"y":12},"settle":2}),
                    json!({"in":{"b":5},"out":{"y":7},"settle":4}),
                ],
            ),
        ],
        bench: replay(CATEGORY, 20_000, "exhaustive"),
    })
}

fn hex_threshold() -> Result<Circuit, String> {
    let rows = pairs()
        .map(|(a, b)| vec![a, b, if a >= b { a } else { 0 }])
        .collect();
    Ok(Circuit {
        category: CATEGORY,
        name: "hex_threshold",
        about: "Comparing comparator: y = a while a >= b, otherwise 0.",
        source: HERE,
        machine: two_barrels("compare").schematic("hex_threshold"),
        bake: true,
        ports: vec![
            hex_in("a", (0, 1, 0)),
            hex_in("b", (1, 1, 2)),
            hex_out("y", (2, 1, 0)),
        ],
        tests: vec![table(
            "exhaustive",
            &["a", "b"],
            &["y"],
            Settle::Measured,
            rows,
        )],
        bench: replay(CATEGORY, 20_000, "exhaustive"),
    })
}

fn hex_mux() -> Result<Circuit, String> {
    let mut g = Grid::new("light_gray_concrete");
    // Two subtracting comparators aim at one dust; the unselected one has 15
    // subtracted from it.
    g.block((0, 0, 0));
    g.barrel((0, 1, 0));
    g.comparator((1, 1, 0), Dir::E, "subtract");
    g.dust((2, 1, 0));
    g.comparator((3, 1, 0), Dir::W, "subtract");
    g.barrel((4, 1, 0));
    g.repeater((1, 1, 1), Dir::N, 1);
    g.dust((1, 1, 2));
    g.lever((0, 1, 3));
    g.run((1, 1, 3), (2, 1, 3));
    g.block((3, 1, 3));
    g.torch((3, 1, 2), Dir::N);
    g.repeater((3, 1, 1), Dir::N, 1);
    let mut rng = Rng::new(0x4E7);
    let mut rows = vec![];
    for a in 0..16 {
        for sel in 0..2 {
            let b = (a * 7 + 3) % 16;
            rows.push(vec![a, b, sel, if sel == 1 { b } else { a }]);
        }
    }
    for _ in 0..64 {
        let (a, b, sel) = (rng.below(16), rng.below(16), rng.below(2));
        rows.push(vec![a, b, sel, if sel == 1 { b } else { a }]);
    }
    Ok(Circuit {
        category: CATEGORY,
        name: "hex_mux",
        about: "Analog multiplexer: y = sel ? b : a, losslessly for every strength.",
        source: HERE,
        machine: g.schematic("hex_mux"),
        bake: true,
        ports: vec![
            hex_in("a", (0, 1, 0)),
            hex_in("b", (4, 1, 0)),
            input("sel", "bool", vec![(0, 1, 3)]),
            hex_out("y", (2, 1, 0)),
        ],
        tests: vec![table(
            "vectors",
            &["a", "b", "sel"],
            &["y"],
            Settle::Measured,
            rows,
        )],
        bench: replay(CATEGORY, 20_000, "vectors"),
    })
}

fn hex_latch() -> Result<Circuit, String> {
    let mut g = Grid::new("light_gray_concrete");
    // The cell: four comparators around a square, one dust at each corner. No
    // two dusts touch, so a strength circulates without loss.
    let (x, z) = (3, 4);
    for corner in [(x, 1, z), (x + 2, 1, z), (x + 2, 1, z + 2), (x, 1, z + 2)] {
        g.dust(corner);
    }
    g.comparator((x + 1, 1, z), Dir::E, "subtract");
    g.comparator((x + 2, 1, z + 1), Dir::S, "subtract");
    g.comparator((x + 1, 1, z + 2), Dir::W, "subtract");
    g.comparator((x, 1, z + 1), Dir::N, "subtract");
    // Data enters the first corner through a gate.
    g.barrel((x - 2, 1, z));
    g.comparator((x - 1, 1, z), Dir::E, "subtract");
    // load = 1 breaks the loop at once...
    g.lever((x + 3, 1, 0));
    g.run((x + 2, 1, 0), (x, 1, 0));
    g.run((x + 1, 1, 1), (x + 1, 1, 2));
    g.repeater((x + 1, 1, 3), Dir::S, 1);
    // ...and load = 0 closes the data gate only after the loop is refilled.
    g.block((x - 1, 1, 0));
    g.torch((x - 1, 1, 1), Dir::S);
    g.repeater((x - 1, 1, 2), Dir::S, 4);
    g.repeater((x - 1, 1, 3), Dir::S, 4);
    let mut order: Vec<u64> = (0..16).map(|n| n * 7 % 16).collect();
    order.extend([15, 1, 14, 2]);
    let mut list = Vec::new();
    for d in order {
        list.push(json!({"in":{"d":d,"load":1},"wait":40,"out":{"q":d}}));
        list.push(json!({"in":{"load":0},"wait":40,"out":{"q":d}}));
        // Held: the input may now do anything.
        list.push(json!({"in":{"d":15 - d},"wait":60,"out":{"q":d},"settle":0}));
    }
    Ok(Circuit {
        category: CATEGORY,
        name: "hex_latch",
        about: "Memory cell for one signal strength: a loop of four comparators.",
        source: HERE,
        machine: {
            // Move the build to the origin.
            let mut moved = Grid::new("light_gray_concrete");
            moved.stamp(&g, (-1, 0, 0));
            moved.schematic("hex_latch")
        },
        bake: true,
        ports: vec![
            hex_in("d", (x - 3, 1, z)),
            input("load", "bool", vec![(x + 2, 1, 0)]),
            hex_out("q", (x - 1, 1, z)),
        ],
        tests: vec![steps("stores_every_strength", list)],
        bench: replay(CATEGORY, 20_000, "stores_every_strength"),
    })
}

fn hex_codec() -> Result<Circuit, String> {
    let rows = |step: u64| (0..16).map(move |n| vec![n * step % 16; 3]);
    Ok(Circuit {
        category: CATEGORY,
        name: "hex_codec",
        about: "Four bits encoded onto one wire as signal strength, carried, and decoded again.",
        source: "research/redstone-eda/compositor/hexanalog.py",
        machine: load(&repo(
            "research/redstone-eda/showcase/hexanalog_trunk.schem",
        ))?,
        // The saved build lacks its comparators' strengths; settling restores them.
        bake: true,
        ports: vec![
            input(
                "d",
                "unsigned:4",
                vec![(5, 1, 0), (4, 1, 39), (3, 1, 3), (2, 1, 33)],
            ),
            hex_out("wire", (18, 1, 20)),
            output(
                "q",
                "unsigned:4",
                vec![(36, 1, 56), (29, 1, 50), (23, 1, 38), (17, 1, 26)],
            ),
        ],
        tests: vec![table(
            "every_value",
            &["d"],
            &["wire", "q"],
            Settle::Measured,
            rows(1).chain(rows(7)).chain(rows(5)).collect(),
        )],
        bench: replay(CATEGORY, 20_000, "every_value"),
    })
}

/// Two analog inputs, one output, every operand pair.
fn two_operand(
    name: &'static str,
    about: &'static str,
    grid: &Grid,
    ports: Vec<Port>,
    f: fn(u64, u64) -> u64,
) -> Result<Circuit, String> {
    let rows = pairs().map(|(a, b)| vec![a, b, f(a, b)]).collect();
    Ok(Circuit {
        category: CATEGORY,
        name,
        about,
        source: HERE,
        machine: grid.schematic(name),
        bake: true,
        ports,
        tests: vec![table(
            "exhaustive",
            &["a", "b"],
            &["y"],
            Settle::Measured,
            rows,
        )],
        bench: replay(CATEGORY, 20_000, "exhaustive"),
    })
}

fn hex_max() -> Result<Circuit, String> {
    let mut g = Grid::new("light_gray_concrete");
    g.block((0, 0, 0));
    g.barrel((0, 1, 0));
    g.comparator((1, 1, 0), Dir::E, "compare");
    g.dust((2, 1, 0));
    g.comparator((3, 1, 0), Dir::W, "compare");
    g.barrel((4, 1, 0));
    two_operand(
        "hex_max",
        "Maximum: dust between two comparators keeps the stronger signal.",
        &g,
        vec![
            hex_in("a", (0, 1, 0)),
            hex_in("b", (4, 1, 0)),
            hex_out("y", (2, 1, 0)),
        ],
        u64::max,
    )
}

fn hex_min() -> Result<Circuit, String> {
    let mut g = Grid::new("light_gray_concrete");
    // d = max(a - b, 0) runs down from barrel a; barrel b is at its side.
    g.barrel((2, 1, 0));
    g.comparator((2, 1, 1), Dir::S, "subtract");
    g.comparator((3, 1, 1), Dir::W, "compare");
    g.barrel((4, 1, 1));
    // The block passes d on at full strength, back up to the side of a - d.
    g.block((2, 1, 2));
    g.dust((1, 1, 2));
    g.comparator((1, 1, 1), Dir::N, "compare");
    g.comparator((1, 1, 0), Dir::W, "subtract");
    g.dust((0, 1, 0));
    two_operand(
        "hex_min",
        "Minimum from two subtractions: y = a - max(a - b, 0).",
        &g,
        vec![
            hex_in("a", (2, 1, 0)),
            hex_in("b", (4, 1, 1)),
            hex_out("y", (0, 1, 0)),
        ],
        u64::min,
    )
}

/// `a - b` and `b - a` meet on the dust at `(2, y, z)`; each operand also
/// travels around the outside, through comparators only, to the other's side.
fn difference(y: i32, z: i32) -> Grid {
    let mut g = Grid::new("light_gray_concrete");
    for (sign, from, to) in [(1, 0, 3), (-1, 4, 1)] {
        let inward = if sign == 1 { Dir::E } else { Dir::W };
        let (out, back) = if sign == 1 {
            (Dir::S, Dir::N)
        } else {
            (Dir::N, Dir::S)
        };
        g.barrel((from, y, z));
        g.comparator((from + sign, y, z), inward, "subtract");
        for step in 1..=2 {
            g.comparator((from, y, z + sign * step), out, "compare");
            g.comparator((to, y, z + sign * step), back, "compare");
            g.comparator((from + sign * step, y, z + sign * 3), inward, "compare");
        }
        g.block((from, y, z + sign * 3));
        g.block((to, y, z + sign * 3));
    }
    g.dust((2, y, z));
    g
}

fn hex_abs_diff() -> Result<Circuit, String> {
    let mut g = difference(1, 3);
    g.block((0, 0, 0));
    two_operand(
        "hex_abs_diff",
        "Distance of two signal strengths: y = |a - b|.",
        &g,
        vec![
            hex_in("a", (0, 1, 3)),
            hex_in("b", (4, 1, 3)),
            hex_out("y", (2, 1, 3)),
        ],
        u64::abs_diff,
    )
}

fn hex_equal() -> Result<Circuit, String> {
    let mut g = difference(2, 3);
    // A torch on the block under the difference is lit when that is zero.
    g.torch((2, 1, 4), Dir::S);
    g.dust((2, 1, 5));
    g.block((0, 0, 0));
    two_operand(
        "hex_equal",
        "Equality of two signal strengths: y = 1 when a = b.",
        &g,
        vec![
            hex_in("a", (0, 2, 3)),
            hex_in("b", (4, 2, 3)),
            output("y", "bool", vec![(2, 1, 5)]),
        ],
        |a, b| u64::from(a == b),
    )
}

fn hex_saturating_adder() -> Result<Circuit, String> {
    let mut g = Grid::new("light_gray_concrete");
    // 15 - a, then - b, then 15 minus what is left.
    g.block((0, 0, 0));
    g.put((0, 1, 2), "minecraft:redstone_block");
    g.comparator((1, 1, 2), Dir::E, "subtract");
    g.comparator((2, 1, 2), Dir::E, "subtract");
    for x in 1..=2 {
        g.barrel((x, 1, 0));
        g.comparator((x, 1, 1), Dir::S, "compare");
    }
    g.comparator((3, 1, 2), Dir::E, "compare");
    g.comparator((4, 1, 2), Dir::N, "subtract");
    g.put((4, 1, 3), "minecraft:redstone_block");
    g.dust((4, 1, 1));
    two_operand(
        "hex_saturating_adder",
        "Analog adder that stops at 15: y = 15 - (15 - a - b).",
        &g,
        vec![
            hex_in("a", (1, 1, 0)),
            hex_in("b", (2, 1, 0)),
            hex_out("y", (4, 1, 1)),
        ],
        |a, b| (a + b).min(15),
    )
}

fn hex_to_unary() -> Result<Circuit, String> {
    let mut g = Grid::new("light_gray_concrete");
    g.block((0, 0, 0));
    g.barrel((0, 1, 0));
    g.comparator((1, 1, 0), Dir::E, "compare");
    g.run((2, 1, 0), (16, 1, 0));
    let rows = |step: u64| (0..16).map(move |n| n * step % 16);
    let rows = rows(1).chain(rows(7)).chain(rows(11));
    Ok(Circuit {
        category: CATEGORY,
        name: "hex_to_unary",
        about: "Dust loses one strength per block, so strength a lights the first a of 15 wires.",
        source: HERE,
        machine: g.schematic("hex_to_unary"),
        bake: true,
        ports: vec![
            hex_in("a", (0, 1, 0)),
            output("y", "unsigned:15", cells((2, 1, 0), (1, 0, 0), 15)),
        ],
        tests: vec![table(
            "every_value",
            &["a"],
            &["y"],
            Settle::Measured,
            rows.map(|a| vec![a, (1 << a) - 1]).collect(),
        )],
        bench: replay(CATEGORY, 20_000, "every_value"),
    })
}

fn hex_priority_encoder() -> Result<Circuit, String> {
    let mut g = Grid::new("light_gray_concrete");
    // A lever k places from the start leaves strength k at the far end.
    g.run((0, 1, 1), (14, 1, 1));
    for x in 0..15 {
        g.lever((x, 1, 0));
    }
    let mut rng = Rng::new(0xEC0);
    let mut words: Vec<u64> = (0..15).map(|k| 1 << k).collect();
    words.extend([0, 0x7FFF, 0x5555, 0x2AAA]);
    // Clearing bits at random reaches the low levels too.
    words.extend((0..45).map(|i| rng.below(1 << (i % 15 + 1))));
    let level = |word: u64| word.checked_ilog2().map_or(0, |bit| u64::from(bit) + 1);
    Ok(Circuit {
        category: CATEGORY,
        name: "hex_priority_encoder",
        about: "Fifteen levers on one wire: y is the number of the highest one set, from 1.",
        source: HERE,
        machine: g.schematic("hex_priority_encoder"),
        bake: true,
        ports: vec![
            input("d", "unsigned:15", cells((0, 1, 0), (1, 0, 0), 15)),
            hex_out("y", (14, 1, 1)),
        ],
        // Levers act on dust at once.
        tests: vec![table(
            "vectors",
            &["d"],
            &["y"],
            Settle::Derived(0, 0),
            words.into_iter().map(|w| vec![w, level(w)]).collect(),
        )],
        bench: replay(CATEGORY, 20_000, "vectors"),
    })
}

fn hex_side_isolation() -> Result<Circuit, String> {
    let mut g = Grid::new("light_gray_concrete");
    g.block((0, 0, 0));
    g.barrel((0, 1, 0));
    g.comparator((1, 1, 0), Dir::E, "subtract");
    g.dust((2, 1, 0));
    // A block at the side of the comparator, powered by a repeater.
    g.block((1, 1, 1));
    g.repeater((1, 1, 2), Dir::N, 1);
    g.lever((1, 1, 3));
    let rows = (0..32u64)
        .map(|call| {
            let n = call * 13 % 32;
            vec![n & 15, n >> 4, n & 15]
        })
        .collect();
    Ok(Circuit {
        category: CATEGORY,
        name: "hex_side_isolation",
        about:
            "A powered block beside a comparator is not a side input: y = a whatever power does.",
        source: HERE,
        machine: g.schematic("hex_side_isolation"),
        bake: true,
        ports: vec![
            hex_in("a", (0, 1, 0)),
            input("power", "bool", vec![(1, 1, 3)]),
            hex_out("y", (2, 1, 0)),
        ],
        tests: vec![
            table(
                "exhaustive",
                &["a", "power"],
                &["y"],
                Settle::Measured,
                rows,
            ),
            steps(
                "power_does_nothing",
                vec![
                    json!({"in":{"a":9},"out":{"y":9}}),
                    json!({"in":{"power":1},"out":{"y":9},"settle":0}),
                    json!({"in":{"power":0},"out":{"y":9},"settle":0}),
                ],
            ),
        ],
        bench: replay(CATEGORY, 20_000, "exhaustive"),
    })
}
