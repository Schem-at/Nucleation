//! Regular structures that keep a known number of components busy.

use crate::circuit::{cells, input, output, replay, steps, table, Bench, Circuit, Settle};
use crate::grid::{Dir, Grid, Pos};
use crate::placed::{hex, HERE};
use crate::repeat::shift;
use crate::{Build, Rng};
use serde_json::json;

const CATEGORY: &str = "stress";

pub const ALL: &[(&str, Build)] = &[
    ("torch_pipeline32x16", torch_pipeline),
    ("observer_pipeline32x16", observer_pipeline),
    ("mixed_pipeline96x64", mixed_pipeline),
    ("hex_trunk32x8", hex_trunk),
    ("dust_sheets8", dust_sheets),
    ("bulb_bank64", bulb_bank),
    ("hopper_clock_array32", hopper_clock_array),
];

/// Words that toggle every lane, then random ones.
fn words(bits: u32, random: usize) -> Vec<u64> {
    let top = (1u64 << bits) - 1;
    let mut rng = Rng::new(0x57F);
    let mut words = vec![top, 0, top / 3, top - top / 3, 1, 1 << (bits - 1)];
    words.extend((0..random).map(|_| rng.below(top + 1)));
    words
}

fn torch_pipeline() -> Result<Circuit, String> {
    const STAGES: i32 = 32;
    let mut g = Grid::new("gray_concrete");
    for lane in 0..16 {
        let z = 2 * lane;
        g.lever((0, 1, z));
        for k in 0..STAGES {
            let x = 1 + 3 * k;
            g.dust((x, 1, z));
            g.block((x + 1, 1, z));
            g.torch((x + 2, 1, z), Dir::E);
        }
        g.dust((1 + 3 * STAGES, 1, z));
    }
    let delay = 2 * STAGES as u32;
    Ok(Circuit {
        category: CATEGORY,
        name: "torch_pipeline32x16",
        about: "Sixteen lanes of 32 torch inverters in a row; half of the torches are always lit.",
        source: HERE,
        machine: g.schematic("torch_pipeline32x16"),
        bake: true,
        ports: vec![
            input("in", "unsigned:16", cells((0, 1, 0), (0, 0, 2), 16)),
            output(
                "out",
                "unsigned:16",
                cells((1 + 3 * STAGES, 1, 0), (0, 0, 2), 16),
            ),
        ],
        tests: vec![table(
            "words",
            &["in"],
            &["out"],
            Settle::Derived(delay, delay),
            words(16, 26).into_iter().map(|w| vec![w, w]).collect(),
        )],
        bench: replay("combinational", 20_000, "words"),
    })
}

fn observer_pipeline() -> Result<Circuit, String> {
    const STAGES: i32 = 32;
    let mut g = Grid::new("gray_concrete");
    for lane in 0..16 {
        let z = 2 * lane;
        g.lever((0, 1, z));
        g.dust((1, 1, z));
        for x in 2..2 + STAGES {
            g.block((x, 0, z));
            g.put((x, 1, z), "minecraft:observer[facing=west,powered=false]");
        }
        g.dust((2 + STAGES, 1, z));
    }
    // Lanes whose input changed are high on two ticks, after 2 per observer.
    let (mut list, mut before) = (Vec::new(), 0);
    let delay = 2 * STAGES;
    for word in words(16, 18) {
        let changed = word ^ before;
        before = word;
        list.push(json!({"in":{"in":word},"wait":delay - 1,"out":{"out":0},"settle":0}));
        list.push(json!({"wait":1,"out":{"out":changed},"settle":1}));
        list.push(json!({"wait":2,"out":{"out":0},"settle":2}));
    }
    Ok(Circuit {
        category: CATEGORY,
        name: "observer_pipeline32x16",
        about: "Sixteen lanes of 32 observers: pulses travelling by block updates alone.",
        source: HERE,
        machine: g.schematic("observer_pipeline32x16"),
        bake: true,
        ports: vec![
            input("in", "unsigned:16", cells((0, 1, 0), (0, 0, 2), 16)),
            output(
                "out",
                "unsigned:16",
                cells((2 + STAGES, 1, 0), (0, 0, 2), 16),
            ),
        ],
        tests: vec![steps("changes_come_out_once", list)],
        bench: replay("mechanical", 20_000, "changes_come_out_once"),
    })
}

fn mixed_pipeline() -> Result<Circuit, String> {
    const LANES: i32 = 64;
    const STAGES: i32 = 32;
    const LENGTH: i32 = 7;
    let mut g = Grid::new("gray_concrete");
    for lane in 0..LANES {
        let z = 2 * lane;
        g.lever((0, 1, z));
        for k in 0..STAGES {
            let x = 1 + LENGTH * k;
            g.dust((x, 1, z));
            g.repeater((x + 1, 1, z), Dir::E, 1);
            g.dust((x + 2, 1, z));
            g.comparator((x + 3, 1, z), Dir::E, "compare");
            g.dust((x + 4, 1, z));
            g.block((x + 5, 1, z));
            g.torch((x + 6, 1, z), Dir::E);
        }
        g.dust((1 + LENGTH * STAGES, 1, z));
    }
    // Repeater, comparator and torch take 2 ticks each; an even number of
    // inversions gives the word back.
    let delay = (2 * 3 * STAGES) as u32;
    let rows = words(32, 10)
        .into_iter()
        .map(|w| {
            let other = w.rotate_left(13) & 0xFFFF_FFFF ^ 0x5A5A_5A5A;
            vec![w, other, w, other]
        })
        .collect();
    let ends = |x: i32, first: i32| cells((x, 1, 2 * first), (0, 0, 2), 32);
    let out = 1 + LENGTH * STAGES;
    Ok(Circuit {
        category: CATEGORY,
        name: "mixed_pipeline96x64",
        about: "64 lanes of 96 components, repeater, comparator and torch in turn: 6,144 in all.",
        source: HERE,
        machine: g.schematic("mixed_pipeline96x64"),
        bake: true,
        ports: vec![
            input("in_lo", "unsigned:32", ends(0, 0)),
            input("in_hi", "unsigned:32", ends(0, 32)),
            output("out_lo", "unsigned:32", ends(out, 0)),
            output("out_hi", "unsigned:32", ends(out, 32)),
        ],
        tests: vec![table(
            "words",
            &["in_lo", "in_hi"],
            &["out_lo", "out_hi"],
            Settle::Derived(delay, delay),
            rows,
        )],
        bench: replay("combinational", 4_000, "words"),
    })
}

fn hex_trunk() -> Result<Circuit, String> {
    const LANES: i32 = 8;
    const STAGES: i32 = 32;
    let mut g = Grid::new("gray_concrete");
    g.block((0, 0, 0));
    for lane in 0..LANES {
        let z = 2 * lane;
        g.barrel((0, 1, z));
        for x in 1..=STAGES {
            g.comparator((x, 1, z), Dir::E, "compare");
        }
        g.dust((1 + STAGES, 1, z));
    }
    let delay = 2 * STAGES as u32;
    let ends = |x: i32| cells((x, 1, 0), (0, 0, 2), LANES);
    Ok(Circuit {
        category: CATEGORY,
        name: "hex_trunk32x8",
        about: "A 32-bit word as eight signal strengths, each through 32 comparators unharmed.",
        source: HERE,
        machine: g.schematic("hex_trunk32x8"),
        bake: true,
        ports: vec![
            hex(input("in", "unsigned:32", ends(0))),
            hex(output("out", "unsigned:32", ends(1 + STAGES))),
        ],
        tests: vec![table(
            "words",
            &["in"],
            &["out"],
            Settle::Derived(delay, delay),
            words(32, 34).into_iter().map(|w| vec![w, w]).collect(),
        )],
        bench: replay("analog", 20_000, "words"),
    })
}

fn dust_sheets() -> Result<Circuit, String> {
    const SIDE: i32 = 8;
    let mut g = Grid::new("gray_concrete");
    let (mut levers, mut near, mut far) = (Vec::new(), Vec::new(), Vec::new());
    for sheet in 0..8 {
        let (x, z) = (12 * (sheet % 4), 10 * (sheet / 4));
        g.lever((x, 1, z));
        g.dust((x + 1, 1, z));
        g.repeater((x + 2, 1, z), Dir::E, 1);
        for row in 0..SIDE {
            g.run((x + 3, 1, z + row), (x + SIDE + 2, 1, z + row));
        }
        levers.push((x, 1, z));
        near.push((x + 3, 1, z));
        far.push((x + SIDE + 2, 1, z + SIDE - 1));
    }
    // The far corner is 14 steps from the near one: strength 15 arrives as 1.
    let rows = words(8, 58).into_iter().map(|w| vec![w, w, w]).collect();
    Ok(Circuit {
        category: CATEGORY,
        name: "dust_sheets8",
        about: "Eight solid sheets of 8x8 dust: every wire has up to four neighbours to ask.",
        source: HERE,
        machine: g.schematic("dust_sheets8"),
        bake: true,
        ports: vec![
            input("in", "unsigned:8", levers),
            output("near", "unsigned:8", near),
            output("far", "unsigned:8", far),
        ],
        // One repeater; dust has no delay.
        tests: vec![table(
            "words",
            &["in"],
            &["near", "far"],
            Settle::Derived(2, 2),
            rows,
        )],
        bench: replay("combinational", 1_000, "words"),
    })
}

fn bulb_bank() -> Result<Circuit, String> {
    const LANES: i32 = 8;
    let mut g = Grid::new("gray_concrete");
    let mut q: Vec<Pos> = Vec::new();
    for lane in 0..LANES {
        let z = 2 * lane;
        g.lever((0, 1, z));
        g.dust((1, 1, z));
        for k in 0..8 {
            let x = 2 + 3 * k;
            g.put((x, 1, z), "minecraft:copper_bulb[lit=false,powered=false]");
            g.comparator((x + 1, 1, z), Dir::E, "compare");
            g.dust((x + 2, 1, z));
            q.push((x + 2, 1, z));
        }
    }
    // Each lane counts down from 0; lanes are clocked in changing company.
    let mut counts = [0u8; LANES as usize];
    let mut list = Vec::new();
    let mut rng = Rng::new(0xB01B);
    for i in 0..48 {
        let clocks = if i < 8 { 255 } else { rng.below(256) };
        for (lane, count) in counts.iter_mut().enumerate() {
            if clocks >> lane & 1 == 1 {
                *count = count.wrapping_sub(1);
            }
        }
        let join = |lanes: &[u8]| {
            lanes
                .iter()
                .rev()
                .fold(0, |all, &n| all << 8 | u64::from(n))
        };
        list.push(json!({"in":{"clk":clocks},"wait":20,
            "out":{"q_lo":join(&counts[..4]),"q_hi":join(&counts[4..])}}));
        list.push(json!({"in":{"clk":0},"wait":10,"settle":0}));
    }
    Ok(Circuit {
        category: CATEGORY,
        name: "bulb_bank64",
        about:
            "Eight ripple counters of eight copper bulbs each, counting down on their own clocks.",
        source: HERE,
        machine: g.schematic("bulb_bank64"),
        bake: true,
        ports: vec![
            input("clk", "unsigned:8", cells((0, 1, 0), (0, 0, 2), LANES)),
            output("q_lo", "unsigned:32", q[..32].to_vec()),
            output("q_hi", "unsigned:32", q[32..].to_vec()),
        ],
        tests: vec![steps("lanes_count_separately", list)],
        bench: replay("sequential", 20_000, "lanes_count_separately"),
    })
}

fn hopper_clock_array() -> Result<Circuit, String> {
    let mut g = Grid::new("gray_concrete");
    g.block((0, 0, 0));
    let offsets: Vec<Pos> = (0..32).map(|i| (4 * (i % 8), 0, 5 * (i / 8) - 2)).collect();
    for &(x, _, z) in &offsets {
        // As hopper_clock, with the item waiting in the hopper that the
        // comparator does not read, so everything at rest reads 0.
        for (dx, facing, power, items) in [(0, "east", 14, 0), (1, "west", 15, 1)] {
            let at = (x + dx, 1, z + 2);
            g.put(
                at,
                format!("minecraft:hopper[enabled=false,facing={facing}]"),
            );
            g.items
                .insert(at, vec![(0, "minecraft:redstone", 1); items]);
            let wire = "east=none,north=none,south=none,west=none";
            g.put(
                (x + dx, 2, z + 2),
                format!("minecraft:redstone_wire[{wire},power={power}]"),
            );
        }
        g.block((x + 2, 1, z + 2));
        g.put(
            (x + 2, 2, z + 2),
            "minecraft:lever[face=floor,facing=north,powered=true]",
        );
        g.comparator((x, 1, z + 3), Dir::S, "compare");
        // Three steps of delay keep something scheduled at the end of every
        // period, so the load never looks finished between two items.
        g.repeater((x, 1, z + 4), Dir::S, 3);
        g.dust((x, 1, z + 5));
    }
    let all = u32::MAX;
    Ok(Circuit {
        category: CATEGORY,
        name: "hopper_clock_array32",
        about: "Thirty-two pairs of hoppers, each passing one item back and forth: period 14.",
        source: HERE,
        machine: g.schematic("hopper_clock_array32"),
        // Saved at rest; placing the hoppers one by one would let items go.
        bake: false,
        ports: vec![
            input("hold", "unsigned:32", shift(&offsets, (2, 2, 2))),
            output("clk", "unsigned:32", shift(&offsets, (0, 1, 5))),
        ],
        tests: vec![
            steps(
                "all_in_step",
                vec![
                    json!({"wait":60,"out":{"clk":0},"settle":0}),
                    json!({"in":{"hold":0},"wait":20}),
                    json!({"wait":140,"period":{"clk":14},"edges":{"clk":10}}),
                ],
            ),
            steps(
                "independent",
                vec![
                    json!({"in":{"hold":all - 1},"wait":20}),
                    json!({"wait":140,"period":{"clk":14},"edges":{"clk":10}}),
                    json!({"in":{"hold":all},"wait":20}),
                    json!({"wait":60,"edges":{"clk":0},"settle":0}),
                ],
            ),
        ],
        bench: Bench {
            workload: "free_running",
            // Whole periods.
            horizon: 14 * 700,
            stimulus: None,
            drive: Some(json!({"hold":0})),
        },
    })
}
