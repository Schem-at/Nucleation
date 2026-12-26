//! Regular structures that keep a known number of components busy.

use crate::circuit::{cells, input, output, replay, steps, table, Bench, Circuit, Settle};
use crate::grid::{Dir, Grid};
use crate::sequential::{dff_cell, ring_cell};
use crate::{Build, Rng};
use serde_json::json;

const CATEGORY: &str = "stress";
const HERE: &str = "gen_benchmark_schematics";

pub const ALL: &[(&str, Build)] = &[
    ("repeater_pipeline32x16", repeater_pipeline),
    ("dust_bus16", dust_bus),
    ("clock_array64", clock_array),
    ("piston_bank96", piston_bank),
    ("register_bank64", register_bank),
    ("comparator_pipeline32x16", comparator_pipeline),
];

/// Words that toggle every lane, then random ones.
fn words(bits: u32, random: usize) -> Vec<Vec<u64>> {
    let top = (1u64 << bits) - 1;
    let mut rng = Rng::new(0x57E);
    let mut words = vec![top, 0, top / 3, top - top / 3, 1, 1 << (bits - 1)];
    words.extend((0..random).map(|_| rng.below(top + 1)));
    words.into_iter().map(|w| vec![w, w]).collect()
}

/// Parallel lanes of `stages` segments: `dust` cells, then a repeater.
fn lanes(count: i32, stages: i32, dust: i32) -> (Grid, i32) {
    let mut g = Grid::new("gray_concrete");
    let mut end = 0;
    for lane in 0..count {
        let z = 2 * lane;
        g.lever((0, 1, z));
        let mut x = 1;
        for _ in 0..stages {
            g.run((x, 1, z), (x + dust - 1, 1, z));
            g.repeater((x + dust, 1, z), Dir::E, 1);
            x += dust + 1;
        }
        g.dust((x, 1, z));
        end = x;
    }
    (g, end)
}

fn repeater_pipeline() -> Result<Circuit, String> {
    const STAGES: i32 = 32;
    let (g, end) = lanes(16, STAGES, 1);
    let delay = 2 * STAGES as u32;
    Ok(Circuit {
        category: CATEGORY,
        name: "repeater_pipeline32x16",
        about: "Sixteen lanes of 32 repeaters: scheduled ticks with almost no wire.",
        source: HERE,
        machine: g.schematic("repeater_pipeline32x16"),
        bake: true,
        ports: vec![
            input("in", "unsigned:16", cells((0, 1, 0), (0, 0, 2), 16)),
            output("out", "unsigned:16", cells((end, 1, 0), (0, 0, 2), 16)),
        ],
        // 32 repeaters of 2 ticks each, whatever the word.
        tests: vec![table(
            "words",
            &["in"],
            &["out"],
            Settle::Derived(delay, delay),
            words(16, 26),
        )],
        bench: replay("combinational", 20_000, "words"),
    })
}

fn dust_bus() -> Result<Circuit, String> {
    const STAGES: i32 = 8;
    let (g, end) = lanes(16, STAGES, 14);
    let delay = 2 * STAGES as u32;
    Ok(Circuit {
        category: CATEGORY,
        name: "dust_bus16",
        about: "Sixteen 120-block wires, refreshed every 14 blocks: power propagation.",
        source: HERE,
        machine: g.schematic("dust_bus16"),
        bake: true,
        ports: vec![
            input("in", "unsigned:16", cells((0, 1, 0), (0, 0, 2), 16)),
            output("out", "unsigned:16", cells((end, 1, 0), (0, 0, 2), 16)),
        ],
        tests: vec![table(
            "words",
            &["in"],
            &["out"],
            Settle::Derived(delay, delay),
            words(16, 26),
        )],
        bench: replay("combinational", 20_000, "words"),
    })
}

fn clock_array() -> Result<Circuit, String> {
    const ROWS: i32 = 8;
    let mut g = Grid::new("gray_concrete");
    let (mut levers, mut clocks) = (Vec::new(), Vec::new());
    for col in 0..ROWS {
        for row in 0..ROWS {
            let at = (9 * col, 0, 4 * row);
            g.stamp(&ring_cell(4, 4), at);
            levers.push((at.0, 1, at.2));
            clocks.push((at.0 + 7, 1, at.2));
        }
    }
    let all = u32::MAX;
    Ok(Circuit {
        category: CATEGORY,
        name: "clock_array64",
        about: "Sixty-four ring oscillators of period 36: constant activity, no input.",
        source: HERE,
        machine: g.schematic("clock_array64"),
        bake: true,
        ports: vec![
            input("enable_lo", "unsigned:32", levers[..32].to_vec()),
            input("enable_hi", "unsigned:32", levers[32..].to_vec()),
            output("clk_lo", "unsigned:32", clocks[..32].to_vec()),
            output("clk_hi", "unsigned:32", clocks[32..].to_vec()),
        ],
        tests: vec![
            steps(
                "all_in_step",
                vec![json!({"in":{"enable_lo":all,"enable_hi":all},"wait":360,
                        "period":{"clk_lo":36,"clk_hi":36},"edges":{"clk_lo":10,"clk_hi":10}})],
            ),
            steps(
                "independent",
                vec![
                    json!({"in":{"enable_lo":5},"wait":360,"edges":{"clk_lo":10,"clk_hi":0}}),
                    json!({"in":{"enable_lo":0},"within":60,"out":{"clk_lo":0,"clk_hi":0}}),
                ],
            ),
        ],
        bench: Bench {
            workload: "free_running",
            horizon: 20_000,
            stimulus: None,
            drive: Some(json!({"enable_lo":all,"enable_hi":all})),
        },
    })
}

fn piston_bank() -> Result<Circuit, String> {
    const LINES: i32 = 4;
    const LENGTH: i32 = 12;
    let mut g = Grid::new("gray_concrete");
    let mut heads = Vec::new();
    for line in 0..LINES {
        let z = 1 + 4 * line;
        g.lever((0, 1, z));
        // Dust powers the blocks under it, which power the pistons beside them.
        g.run((1, 1, z), (LENGTH, 1, z));
        for x in 1..=LENGTH {
            for side in [z - 1, z + 1] {
                g.put(
                    (x, 0, side),
                    "minecraft:sticky_piston[extended=false,facing=up]",
                );
                g.put((x, 1, side), "minecraft:iron_block");
            }
        }
        heads.push((LENGTH, 2, z + 1));
    }
    // A block takes 3 ticks to arrive but leaves on the first.
    let (mut list, mut before) = (Vec::new(), 0);
    for word in [15, 0, 5, 10, 15, 6, 9, 0] {
        let settle = if word & !before == 0 { 1 } else { 3 };
        before = word;
        list.push(json!({"in":{"lift":word},"wait":10,"out":{"raised":word},"settle":settle}));
    }
    Ok(Circuit {
        category: CATEGORY,
        name: "piston_bank96",
        about: "Ninety-six sticky pistons lifting blocks in four banks: block movement.",
        source: HERE,
        machine: g.schematic("piston_bank96"),
        bake: true,
        ports: vec![
            input("lift", "unsigned:4", cells((0, 1, 1), (0, 0, 4), LINES)),
            output("raised", "unsigned:4", heads).key("observe", "solid"),
        ],
        tests: vec![steps("banks", list)],
        bench: replay("mechanical", 20_000, "banks"),
    })
}

fn register_bank() -> Result<Circuit, String> {
    const BYTES: i32 = 8;
    let cell = dff_cell()?;
    let mut g = Grid::new("gray_concrete");
    let (mut d, mut q, mut clk) = (Vec::new(), Vec::new(), Vec::new());
    for byte in 0..BYTES {
        let x = 16 * byte;
        for bit in 0..8 {
            let z = 2 + 7 * bit;
            g.stamp(&cell, (x + 2, 0, z));
            g.lever((x, 1, z + 1));
            g.dust((x + 1, 1, z + 1));
            d.push((x, 1, z + 1));
            q.push((x + 14, 1, z + 1));
        }
        g.lever((x + 12, 1, 0));
        g.dust((x + 12, 1, 1));
        clk.push((x + 12, 1, 0));
    }
    g.block((0, 0, 0));
    let mut rng = Rng::new(0xB64);
    let mut held = [0u64; 8];
    let mut list = Vec::new();
    for clocks in [
        255u64,
        255,
        0b0101_0101,
        0b1000_0000,
        0,
        0b0011_1100,
        255,
        1,
    ] {
        let word: Vec<u64> = (0..8).map(|_| rng.below(256)).collect();
        for (byte, held) in held.iter_mut().enumerate() {
            if clocks >> byte & 1 == 1 {
                *held = word[byte];
            }
        }
        let join = |bytes: &[u64]| bytes.iter().rev().fold(0, |all, b| all << 8 | b);
        list.push(
            json!({"in":{"d_lo":join(&word[..4]),"d_hi":join(&word[4..]),"clk":0},"wait":30}),
        );
        list.push(json!({"in":{"clk":clocks},"wait":40,
            "out":{"q_lo":join(&held[..4]),"q_hi":join(&held[4..])}}));
    }
    Ok(Circuit {
        category: CATEGORY,
        name: "register_bank64",
        about: "Eight byte registers with a clock each: 64 edge-triggered flip-flops.",
        source: "research/redstone-eda/seq_cells.py",
        machine: g.schematic("register_bank64"),
        bake: true,
        ports: vec![
            input("d_lo", "unsigned:32", d[..32].to_vec()),
            input("d_hi", "unsigned:32", d[32..].to_vec()),
            input("clk", "unsigned:8", clk),
            output("q_lo", "unsigned:32", q[..32].to_vec()),
            output("q_hi", "unsigned:32", q[32..].to_vec()),
        ],
        tests: vec![steps("selected_bytes_load", list)],
        bench: replay("sequential", 10_000, "selected_bytes_load"),
    })
}

fn comparator_pipeline() -> Result<Circuit, String> {
    const STAGES: i32 = 32;
    let mut g = Grid::new("gray_concrete");
    for lane in 0..16 {
        let z = 2 * lane;
        g.lever((0, 1, z));
        g.dust((1, 1, z));
        for k in 0..STAGES {
            g.comparator((2 + k, 1, z), Dir::E, "compare");
        }
        g.dust((2 + STAGES, 1, z));
    }
    let delay = 2 * STAGES as u32;
    Ok(Circuit {
        category: CATEGORY,
        name: "comparator_pipeline32x16",
        about: "Sixteen lanes of 32 comparators in a row, with no wire between them.",
        source: HERE,
        machine: g.schematic("comparator_pipeline32x16"),
        bake: true,
        ports: vec![
            input("in", "unsigned:16", cells((0, 1, 0), (0, 0, 2), 16)),
            output(
                "out",
                "unsigned:16",
                cells((2 + STAGES, 1, 0), (0, 0, 2), 16),
            ),
        ],
        tests: vec![table(
            "words",
            &["in"],
            &["out"],
            Settle::Derived(delay, delay),
            words(16, 26),
        )],
        bench: replay("combinational", 20_000, "words"),
    })
}
