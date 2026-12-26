//! Circuits with state: latches, registers, counters, oscillators.

use crate::circuit::{cells, input, output, replay, steps, Bench, Circuit};
use crate::grid::{load, Dir, Grid};
use crate::{repo, Build, Rng};
use serde_json::{json, Value as Json};

const CATEGORY: &str = "sequential";
const EDA: &str = "research/redstone-eda/showcase";

pub const ALL: &[(&str, Build)] = &[
    ("d_latch", d_latch),
    ("d_flip_flop", d_flip_flop),
    ("t_flip_flop", t_flip_flop),
    ("register8", register8),
    ("shift_register8", shift_register8),
    ("counter4", counter4),
    ("accumulator4", accumulator4),
    ("ring_oscillator", ring_oscillator),
    ("clock_divider16", clock_divider16),
];

/// Clock high time and time from one rising edge to the next, for circuits
/// built from the edge-triggered cell (its measured minimum period is 20).
const HIGH: u32 = 12;
const PERIOD: u32 = 30;

fn d_latch() -> Result<Circuit, String> {
    let mut g = Grid::new("smooth_stone");
    g.lever((0, 1, 0));
    g.run((1, 1, 0), (3, 1, 0));
    g.repeater((4, 1, 0), Dir::E, 1);
    g.run((5, 1, 0), (6, 1, 0));
    // A repeater powered from the side is locked.
    g.repeater((4, 1, 1), Dir::N, 1);
    g.run((4, 1, 2), (4, 1, 3));
    g.lever((4, 1, 4));
    Ok(Circuit {
        category: CATEGORY,
        name: "d_latch",
        about: "Transparent latch: a repeater frozen by a powered repeater at its side.",
        source: "gen_benchmark_schematics",
        machine: g.schematic("d_latch"),
        bake: true,
        ports: vec![
            input("d", "bool", vec![(0, 1, 0)]),
            input("hold", "bool", vec![(4, 1, 4)]),
            output("q", "bool", vec![(6, 1, 0)]),
        ],
        tests: vec![
            steps(
                "follows_then_holds",
                vec![
                    json!({"in":{"d":1},"out":{"q":1}}),
                    json!({"in":{"d":0},"out":{"q":0}}),
                    json!({"in":{"d":1},"out":{"q":1}}),
                    json!({"in":{"hold":1},"out":{"q":1},"settle":0}),
                    json!({"in":{"d":0},"wait":40,"out":{"q":1},"settle":0}),
                    json!({"in":{"hold":0},"out":{"q":0}}),
                    json!({"in":{"hold":1},"out":{"q":0}}),
                    json!({"in":{"d":1},"wait":40,"out":{"q":0},"settle":0}),
                    json!({"in":{"hold":0},"out":{"q":1}}),
                ],
            ),
            // One repeater: one redstone tick, seen at the end of game tick 2.
            steps(
                "one_repeater_delay",
                vec![
                    json!({"in":{"d":1},"out":{"q":1},"settle":2}),
                    json!({"in":{"d":0},"out":{"q":0},"settle":2}),
                ],
            ),
        ],
        bench: replay(CATEGORY, 20_000, "follows_then_holds"),
    })
}

/// The master-slave cell. Ports, from its own corner: D `(0,1,1)`, Q
/// `(12,1,1)`, clock in `(10,1,0)`, clock out `(10,1,6)`; pitch 7 along z.
pub fn dff_cell() -> Result<Grid, String> {
    Grid::from_schem(&repo(EDA).join("dff.schem"))
}

const DFF_SOURCE: &str = "research/redstone-eda/seq_cells.py";

fn d_flip_flop() -> Result<Circuit, String> {
    let mut g = Grid::new("smooth_stone");
    g.stamp(&dff_cell()?, (2, 0, 2));
    g.lever((0, 1, 3));
    g.dust((1, 1, 3));
    g.lever((12, 1, 0));
    g.dust((12, 1, 1));
    Ok(Circuit {
        category: CATEGORY,
        name: "d_flip_flop",
        about: "Rising-edge flip-flop: two repeater latches on opposite clock phases.",
        source: DFF_SOURCE,
        machine: g.schematic("d_flip_flop"),
        bake: true,
        ports: vec![
            input("d", "bool", vec![(0, 1, 3)]),
            input("clk", "bool", vec![(12, 1, 0)]),
            output("q", "bool", vec![(14, 1, 3)]),
        ],
        tests: vec![
            steps(
                "captures_on_rising_edge",
                vec![
                    json!({"in":{"d":1},"wait":20,"out":{"q":0},"settle":0}),
                    json!({"in":{"clk":1},"wait":20,"out":{"q":1},"settle":10}),
                    json!({"in":{"d":0},"wait":20,"out":{"q":1},"settle":0}),
                    json!({"in":{"clk":0},"wait":20,"out":{"q":1},"settle":0}),
                    json!({"in":{"clk":1},"wait":20,"out":{"q":0},"settle":10}),
                    json!({"in":{"clk":0,"d":1},"wait":20,"out":{"q":0},"settle":0}),
                ],
            ),
            steps(
                "minimum_period_20",
                (0..12)
                    .map(|i| {
                        let d = i % 3 != 1;
                        json!([
                            {"in":{"d":d,"clk":0},"wait":10},
                            {"in":{"clk":1},"wait":10,"out":{"q":d}},
                        ])
                    })
                    .flat_map(|pair| pair.as_array().cloned().unwrap_or_default())
                    .collect(),
            ),
        ],
        bench: replay(CATEGORY, 20_000, "minimum_period_20"),
    })
}

fn t_flip_flop() -> Result<Circuit, String> {
    let mut g = Grid::new("smooth_stone");
    g.lever((0, 1, 0));
    g.dust((1, 1, 0));
    g.put((2, 1, 0), "minecraft:copper_bulb[lit=false,powered=false]");
    g.comparator((3, 1, 0), Dir::E, "compare");
    g.run((4, 1, 0), (5, 1, 0));
    let mut toggles = Vec::new();
    for i in 1..=8 {
        toggles.push(json!({"pulse":{"t":6},"wait":16,"out":{"q":i % 2 == 1}}));
    }
    Ok(Circuit {
        category: CATEGORY,
        name: "t_flip_flop",
        about: "Copper bulb toggle: every rising edge flips the bulb, read by a comparator.",
        source: "gen_benchmark_schematics",
        machine: g.schematic("t_flip_flop"),
        bake: true,
        ports: vec![
            input("t", "bool", vec![(0, 1, 0)]),
            output("q", "bool", vec![(5, 1, 0)]),
        ],
        tests: vec![
            steps("toggles", toggles),
            steps(
                "only_on_rising_edges",
                vec![
                    json!({"in":{"t":1},"wait":20,"out":{"q":1},"edges":{"q":1}}),
                    json!({"in":{"t":0},"wait":20,"out":{"q":1},"settle":0}),
                    json!({"in":{"t":1},"wait":20,"out":{"q":0}}),
                    json!({"in":{"t":0},"wait":20,"out":{"q":0},"settle":0}),
                ],
            ),
        ],
        bench: replay(CATEGORY, 20_000, "toggles"),
    })
}

/// Load each byte with a clock pulse and check it survives a change of `d`.
fn load_and_hold(bytes: &[u64], high: u32, wait: u32) -> Vec<Json> {
    let mut list = Vec::new();
    let mut held = 0;
    for &byte in bytes {
        // The new word waits at the input; the old one is still stored.
        list.push(json!({"in":{"d":byte},"wait":20,"out":{"q":held},"settle":0}));
        list.push(json!({"pulse":{"clk":high},"wait":wait,"out":{"q":byte}}));
        held = byte;
    }
    list
}

fn random_bytes(seed: u64, n: usize) -> Vec<u64> {
    let mut rng = Rng::new(seed);
    let mut bytes = vec![0xFF, 0x00, 0xAA, 0x55];
    bytes.extend((0..n).map(|_| rng.below(256)));
    bytes
}

fn register8() -> Result<Circuit, String> {
    let cell = dff_cell()?;
    let mut g = Grid::new("smooth_stone");
    for bit in 0..8 {
        let z = 2 + 7 * bit;
        g.stamp(&cell, (2, 0, z));
        g.lever((0, 1, z + 1));
        g.dust((1, 1, z + 1));
    }
    g.lever((12, 1, 0));
    g.dust((12, 1, 1));
    Ok(Circuit {
        category: CATEGORY,
        name: "register8",
        about: "8-bit edge-triggered register; the clock runs down a repeated column.",
        source: DFF_SOURCE,
        machine: g.schematic("register8"),
        bake: true,
        ports: vec![
            input("d", "unsigned:8", cells((0, 1, 3), (0, 0, 7), 8)),
            input("clk", "bool", vec![(12, 1, 0)]),
            output("q", "unsigned:8", cells((14, 1, 3), (0, 0, 7), 8)),
        ],
        tests: vec![
            steps(
                "load_and_hold",
                load_and_hold(&random_bytes(0x8E6, 6), HIGH, 50),
            ),
            // The clock reaches bit 7 through seven refresh repeaters of 2
            // ticks, so the word is complete 14 ticks after bit 0.
            steps(
                "clock_skew",
                vec![
                    json!({"in":{"d":255},"wait":20,"out":{"q":0}}),
                    json!({"in":{"clk":1},"wait":10,"out":{"q":1}}),
                    json!({"wait":13,"out":{"q":127}}),
                    json!({"wait":1,"out":{"q":255},"settle":1}),
                ],
            ),
        ],
        bench: replay(CATEGORY, 20_000, "load_and_hold"),
    })
}

fn shift_register8() -> Result<Circuit, String> {
    const STAGES: i32 = 8;
    const PITCH: i32 = 14;
    let cell = dff_cell()?;
    let mut g = Grid::new("smooth_stone");
    g.lever((0, 1, 3));
    g.dust((1, 1, 3));
    for k in 0..STAGES {
        g.stamp(&cell, (2 + PITCH * k, 0, 2));
        if k + 1 < STAGES {
            g.dust((2 + PITCH * k + 13, 1, 3));
        }
        // Clock tap from the row at z = 0.
        g.dust((12 + PITCH * k, 1, 1));
    }
    // The clock enters at the last stage and runs against the data, so every
    // stage has captured before its input can move.
    let end = 12 + PITCH * (STAGES - 1);
    g.lever((end + 1, 1, 0));
    for x in (12..=end).rev() {
        if (end - x) % PITCH == 7 {
            g.repeater((x, 1, 0), Dir::W, 1);
        } else {
            g.dust((x, 1, 0));
        }
    }
    let mut rng = Rng::new(0x5F1);
    let (mut list, mut word) = (Vec::new(), 0u64);
    for i in 0..24 {
        let bit = match i {
            0 => 1,
            1..=8 => 0,
            _ => rng.below(2),
        };
        word = (word << 1 | bit) & 255;
        list.push(json!({"in":{"d":bit},"wait":PERIOD - HIGH}));
        list.push(json!({"pulse":{"clk":HIGH},"wait":PERIOD + 10,"out":{"q":word}}));
    }
    Ok(Circuit {
        category: CATEGORY,
        name: "shift_register8",
        about: "Serial-in parallel-out shift register. q bit k is stage k, newest bit first.",
        source: DFF_SOURCE,
        machine: g.schematic("shift_register8"),
        bake: true,
        ports: vec![
            input("d", "bool", vec![(0, 1, 3)]),
            input("clk", "bool", vec![(end + 1, 1, 0)]),
            output("q", "unsigned:8", cells((14, 1, 3), (PITCH, 0, 0), STAGES)),
        ],
        tests: vec![steps("shifts_a_bit_through", list)],
        bench: replay(CATEGORY, 20_000, "shifts_a_bit_through"),
    })
}

fn counter4() -> Result<Circuit, String> {
    let count = (1..=18u64)
        .map(|n| json!({"pulse":{"clk":30},"wait":140,"out":{"q":n % 16}}))
        .collect();
    Ok(Circuit {
        category: CATEGORY,
        name: "counter4",
        about: "Synchronous 4-bit counter: a register feeding an incrementer. Period 140 gt.",
        source: "research/redstone-eda/seq_counter.py",
        machine: load(&repo(EDA).join("counter4.schem"))?,
        bake: false,
        ports: vec![
            input("clk", "bool", vec![(46, 1, 7)]),
            output("q", "unsigned:4", cells((48, 1, 10), (0, 0, 13), 4)),
        ],
        tests: vec![
            steps("counts_and_wraps", count),
            steps(
                "idle_without_clock",
                vec![json!({"wait":400,"out":{"q":0},"edges":{"q":0},"settle":0})],
            ),
        ],
        bench: replay(CATEGORY, 10_000, "counts_and_wraps"),
    })
}

fn accumulator4() -> Result<Circuit, String> {
    let mut rng = Rng::new(0xACC);
    let (mut list, mut sum) = (Vec::new(), 0u64);
    for i in 0..16 {
        let b = [1, 15, 8, 0]
            .get(i)
            .copied()
            .unwrap_or_else(|| rng.below(16));
        list.push(json!({"in":{"b":b},"wait":110,"out":{"q":sum}}));
        sum = (sum + b) & 15;
        list.push(json!({"pulse":{"clk":30},"wait":140,"out":{"q":sum}}));
    }
    Ok(Circuit {
        category: CATEGORY,
        name: "accumulator4",
        about: "Clocked accumulator: q becomes q + b modulo 16 on every rising edge.",
        source: "research/redstone-eda/compositor/accumulator.py",
        machine: load(&repo(EDA).join("accumulator4.schem"))?,
        bake: false,
        ports: vec![
            input(
                "b",
                "unsigned:4",
                vec![(0, 1, 5), (2, 1, 18), (4, 1, 31), (6, 1, 44)],
            ),
            input("clk", "bool", vec![(52, 1, 6)]),
            output("q", "unsigned:4", cells((54, 1, 9), (0, 0, 13), 4)),
        ],
        tests: vec![steps("running_sum", list)],
        bench: replay(CATEGORY, 10_000, "running_sum"),
    })
}

/// An enable lever, an inverting torch, and a loop of two repeaters.
///
/// Half a period is one torch (2 ticks) plus the repeaters (2 ticks per step),
/// so the period is `4 + 4 * (d1 + d2)`. Occupies x 0..=7, z 0..=2.
pub fn ring_cell(d1: u8, d2: u8) -> Grid {
    let mut g = Grid::new("smooth_stone");
    g.lever((0, 1, 0));
    g.dust((1, 1, 0));
    g.block((2, 1, 0));
    g.torch((3, 1, 0), Dir::E);
    g.dust((4, 1, 0));
    g.block((5, 1, 0));
    g.torch((6, 1, 0), Dir::E);
    g.run((7, 1, 0), (7, 1, 2));
    g.repeater((6, 1, 2), Dir::W, d1);
    g.dust((5, 1, 2));
    g.repeater((5, 1, 1), Dir::N, d2);
    g
}

fn ring_oscillator() -> Result<Circuit, String> {
    let machine = ring_cell(4, 4).schematic("ring_oscillator");
    Ok(Circuit {
        category: CATEGORY,
        name: "ring_oscillator",
        about: "Torch and two four-step repeaters in a loop: a clock of period 36 while enabled.",
        source: "gen_benchmark_schematics",
        machine,
        bake: true,
        ports: vec![
            input("enable", "bool", vec![(0, 1, 0)]),
            output("clk", "bool", vec![(7, 1, 0)]),
        ],
        tests: vec![
            steps(
                "period_36",
                vec![
                    json!({"wait":60,"out":{"clk":0},"settle":0}),
                    json!({"in":{"enable":1},"wait":360,"period":{"clk":36},"edges":{"clk":10}}),
                ],
            ),
            steps(
                "stops_when_disabled",
                vec![
                    json!({"in":{"enable":1},"wait":100}),
                    json!({"in":{"enable":0},"within":60,"out":{"clk":0}}),
                    json!({"wait":100,"out":{"clk":0},"settle":0}),
                ],
            ),
        ],
        bench: Bench {
            workload: "free_running",
            horizon: 100_000,
            stimulus: None,
            drive: Some(json!({"enable":1})),
        },
    })
}

fn clock_divider16() -> Result<Circuit, String> {
    let mut g = Grid::new("smooth_stone");
    g.lever((0, 1, 0));
    g.dust((1, 1, 0));
    for k in 0..4 {
        let x = 2 + 3 * k;
        g.put((x, 1, 0), "minecraft:copper_bulb[lit=false,powered=false]");
        g.comparator((x + 1, 1, 0), Dir::E, "compare");
        g.dust((x + 2, 1, 0));
    }
    // Each stage toggles when the one before turns on, so the word counts down.
    let count = (1..=17u64)
        .map(|n| json!({"pulse":{"clk":6},"wait":24,"out":{"q":(32 - n) % 16}}))
        .collect();
    Ok(Circuit {
        category: CATEGORY,
        name: "clock_divider16",
        about: "Four copper bulbs in a ripple chain divide the clock by 2, 4, 8 and 16.",
        source: "gen_benchmark_schematics",
        machine: g.schematic("clock_divider16"),
        bake: true,
        ports: vec![
            input("clk", "bool", vec![(0, 1, 0)]),
            output("q", "unsigned:4", cells((4, 1, 0), (3, 0, 0), 4)),
        ],
        tests: vec![steps("counts_down", count)],
        bench: replay(CATEGORY, 20_000, "counts_down"),
    })
}
