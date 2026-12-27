//! Latches, counters, signal-strength, piston and hopper circuits placed block
//! by block.
//!
//! Times written in steps follow from component delays: 2 ticks for a repeater
//! step, comparator, torch or observer, 4 for a dropper, 8 per hopper item.

use crate::circuit::{
    cells, clocked, input, output, replay, row, steps, table, Body, Circuit, Port, Settle, Test,
};
use crate::grid::{Dir, Grid, Pos};
use crate::repeat::{example, repeat, shift};
use crate::{Build, Rng};
use serde_json::json;

pub const HERE: &str = "gen_benchmark_schematics_ext";
const SEQUENTIAL: &str = "sequential";
const ANALOG: &str = "analog";
const MECHANICAL: &str = "mechanical";

pub const ALL: &[(&str, Build)] = &[
    ("rs_nor_latch", rs_nor_latch),
    ("bulb_counter8", bulb_counter8),
    ("hex_inverter", hex_inverter),
    ("hex_sorter", hex_sorter),
    ("hex_compare", hex_compare),
    ("hex_adder", hex_adder),
    ("hex_fader", hex_fader),
    ("hex_register16", hex_register16),
    ("hex_register_bank4", hex_register_bank4),
    ("observer_pulse_multiplier", observer_pulse_multiplier),
    ("piston_t_flip_flop", piston_t_flip_flop),
    ("piston_wire_cutter", piston_wire_cutter),
    ("slime_honey_split", slime_honey_split),
    ("dropper_counter", dropper_counter),
    ("item_sorter", item_sorter),
];

const BULB: &str = "minecraft:copper_bulb[lit=false,powered=false]";

// --------------------------------------------------------------- sequential

fn rs_nor_latch() -> Result<Circuit, String> {
    let mut g = Grid::new("smooth_stone");
    // Each torch is off while its block has power: from an input, or from the
    // wire the other torch lights.
    g.block((2, 1, 0));
    g.torch((3, 1, 0), Dir::E);
    g.run((4, 1, 0), (4, 1, 2));
    g.block((4, 1, 3));
    g.torch((3, 1, 3), Dir::W);
    g.run((2, 1, 3), (2, 1, 1));
    g.lever((0, 1, 0));
    g.dust((1, 1, 0));
    g.lever((6, 1, 3));
    g.dust((5, 1, 3));
    // Two torches in a row decide a change: 4 ticks.
    let mut list = Vec::new();
    for _ in 0..3 {
        list.push(json!({"in":{"set":1},"out":{"q":1,"nq":0},"settle":4}));
        list.push(json!({"in":{"set":0},"wait":40,"out":{"q":1,"nq":0},"settle":0}));
        list.push(json!({"in":{"reset":1},"out":{"q":0,"nq":1},"settle":4}));
        list.push(json!({"in":{"reset":0},"wait":40,"out":{"q":0,"nq":1},"settle":0}));
    }
    // The saved state is whichever way the latch fell; clear it first.
    let mut first = vec![
        json!({"in":{"reset":1},"out":{"q":0,"nq":1}}),
        json!({"in":{"reset":0},"out":{"q":0,"nq":1},"settle":0}),
    ];
    first.extend(list);
    Ok(Circuit {
        category: SEQUENTIAL,
        name: "rs_nor_latch",
        about: "Set-reset latch from two cross-coupled torches.",
        source: HERE,
        machine: g.schematic("rs_nor_latch"),
        bake: true,
        ports: vec![
            input("reset", "bool", vec![(0, 1, 0)]),
            input("set", "bool", vec![(6, 1, 3)]),
            output("q", "bool", vec![(4, 1, 0)]),
            output("nq", "bool", vec![(2, 1, 3)]),
        ],
        tests: vec![
            steps("set_and_reset", first),
            steps(
                "both_inputs_force_both_low",
                vec![
                    json!({"in":{"set":1,"reset":1},"out":{"q":0,"nq":0}}),
                    json!({"in":{"set":0},"out":{"q":0,"nq":1},"settle":2}),
                ],
            ),
        ],
        bench: replay(SEQUENTIAL, 20_000, "set_and_reset"),
    })
}

fn bulb_counter8() -> Result<Circuit, String> {
    const BITS: i32 = 8;
    const PITCH: i32 = 5;
    let mut g = Grid::new("smooth_stone");
    g.lever((0, 1, 0));
    g.dust((1, 1, 0));
    for k in 0..BITS {
        let x = 2 + PITCH * k;
        // An inverter in front of every later bulb: it flips when the bit
        // before it falls, which is a carry.
        g.put(
            (x, 1, 0),
            if k == 0 {
                BULB.to_string()
            } else {
                BULB.replace("powered=false", "powered=true")
            },
        );
        g.comparator((x + 1, 1, 0), Dir::E, "compare");
        g.dust((x + 2, 1, 0));
        if k + 1 < BITS {
            g.block((x + 3, 1, 0));
            g.torch((x + 4, 1, 0), Dir::E);
        }
    }
    let mut count = clocked(
        "every_count",
        &[],
        &["q"],
        (1..=258u64).map(|n| row(&[n % 256])).collect(),
    );
    if let Body::Clocked { reset, .. } = &mut count.body {
        *reset = false;
    }
    Ok(Circuit {
        category: SEQUENTIAL,
        name: "bulb_counter8",
        about: "8-bit ripple counter from eight copper bulbs; every count is tested.",
        source: HERE,
        machine: g.schematic("bulb_counter8"),
        // Saved at zero; placing the blocks one by one would clock some bulbs.
        bake: false,
        ports: vec![
            input("clk", "bool", vec![(0, 1, 0)]),
            output("q", "unsigned:8", cells((4, 1, 0), (PITCH, 0, 0), BITS)),
        ],
        tests: vec![count],
        bench: replay(SEQUENTIAL, 10_000, "every_count"),
    })
}

// ------------------------------------------------------------------- analog

/// Four bits on one wire, as signal strength.
pub fn hex(port: Port) -> Port {
    port.key("bus.encoding", "hex_analog")
}

fn hex_in(name: &'static str, at: Pos) -> Port {
    hex(input(name, "unsigned:4", vec![at]))
}

fn hex_out(name: &'static str, at: Pos) -> Port {
    hex(output(name, "unsigned:4", vec![at]))
}

/// All 256 operand pairs, scrambled so both inputs move between calls.
fn all_pairs(outs: &[&'static str], f: impl Fn(u64, u64) -> Vec<u64>) -> Test {
    let rows = (0..256u64)
        .map(|call| {
            let n = call * 151 % 256;
            let (a, b) = (n & 15, n >> 4);
            [vec![a, b], f(a, b)].concat()
        })
        .collect();
    table("exhaustive", &["a", "b"], outs, Settle::Measured, rows)
}

fn analog(
    name: &'static str,
    about: &'static str,
    grid: &Grid,
    ports: Vec<Port>,
    tests: Vec<Test>,
) -> Circuit {
    let bench = tests[0].name;
    Circuit {
        category: ANALOG,
        name,
        about,
        source: HERE,
        machine: grid.schematic(name),
        bake: true,
        ports,
        tests,
        bench: replay(ANALOG, 20_000, bench),
    }
}

fn hex_inverter() -> Result<Circuit, String> {
    let mut g = Grid::new("light_gray_concrete");
    g.block((0, 0, 0));
    g.put((0, 1, 0), "minecraft:redstone_block");
    g.comparator((1, 1, 0), Dir::E, "subtract");
    g.dust((2, 1, 0));
    g.barrel((1, 1, 2));
    g.comparator((1, 1, 1), Dir::N, "compare");
    let rows = |step: u64| (0..16).map(move |n| vec![n * step % 16, 15 - n * step % 16]);
    Ok(analog(
        "hex_inverter",
        "Complement of a signal strength: y = 15 - a.",
        &g,
        vec![hex_in("a", (1, 1, 2)), hex_out("y", (2, 1, 0))],
        vec![
            table(
                "every_value",
                &["a"],
                &["y"],
                Settle::Measured,
                rows(7).chain(rows(1)).chain(rows(11)).collect(),
            ),
            steps(
                "two_comparators",
                vec![
                    json!({"in":{"a":4},"out":{"y":11},"settle":4}),
                    json!({"in":{"a":15},"out":{"y":0},"settle":4}),
                ],
            ),
        ],
    ))
}

fn hex_sorter() -> Result<Circuit, String> {
    let mut g = Grid::new("light_gray_concrete");
    // low = a - max(a - b, 0), as in hex_min.
    g.barrel((2, 1, 2));
    g.barrel((4, 1, 3));
    g.comparator((2, 1, 3), Dir::S, "subtract");
    g.comparator((3, 1, 3), Dir::W, "compare");
    g.block((2, 1, 4));
    g.dust((1, 1, 4));
    g.comparator((1, 1, 3), Dir::N, "compare");
    g.comparator((1, 1, 2), Dir::W, "subtract");
    g.dust((0, 1, 2));
    // high: both meet on one dust, which keeps the stronger.
    g.comparator((2, 1, 1), Dir::N, "compare");
    g.dust((2, 1, 0));
    g.comparator((4, 1, 2), Dir::N, "compare");
    g.comparator((4, 1, 1), Dir::N, "compare");
    g.block((4, 1, 0));
    g.comparator((3, 1, 0), Dir::W, "compare");
    g.block((0, 0, 0));
    Ok(analog(
        "hex_sorter",
        "Puts two signal strengths in order: low is the weaker, high the stronger.",
        &g,
        vec![
            hex_in("a", (2, 1, 2)),
            hex_in("b", (4, 1, 3)),
            hex_out("low", (0, 1, 2)),
            hex_out("high", (2, 1, 0)),
        ],
        vec![all_pairs(&["low", "high"], |a, b| vec![a.min(b), a.max(b)])],
    ))
}

fn hex_compare() -> Result<Circuit, String> {
    let mut g = Grid::new("light_gray_concrete");
    const Y: i32 = 2;
    g.block((0, 0, 0));
    g.barrel((0, Y, 0));
    g.barrel((2, Y, 1));
    // a - b, with b straight from its barrel.
    g.comparator((0, Y, 1), Dir::S, "subtract");
    g.comparator((1, Y, 1), Dir::W, "compare");
    g.dust((0, Y, 2));
    // b - a, with a carried around barrel b.
    g.comparator((2, Y, 2), Dir::S, "subtract");
    for x in 1..=3 {
        g.comparator((x, Y, 0), Dir::E, "compare");
    }
    g.block((4, Y, 0));
    g.comparator((4, Y, 1), Dir::S, "compare");
    g.block((4, Y, 2));
    g.comparator((3, Y, 2), Dir::W, "compare");
    g.dust((2, Y, 3));
    // Neither one: a torch on the block below the joined wire.
    g.repeater((0, Y, 3), Dir::S, 1);
    g.repeater((2, Y, 4), Dir::S, 1);
    g.run((0, Y, 4), (0, Y, 5));
    g.run((1, Y, 5), (2, Y, 5));
    g.torch((1, Y - 1, 6), Dir::S);
    g.dust((1, Y - 1, 7));
    Ok(analog(
        "hex_compare",
        "Magnitude comparator for two signal strengths: lt, eq and gt.",
        &g,
        vec![
            hex_in("a", (0, Y, 0)),
            hex_in("b", (2, Y, 1)),
            output("lt", "bool", vec![(2, Y, 3)]),
            output("eq", "bool", vec![(1, Y - 1, 7)]),
            output("gt", "bool", vec![(0, Y, 2)]),
        ],
        vec![all_pairs(&["lt", "eq", "gt"], |a, b| {
            [a < b, a == b, a > b].map(u64::from).to_vec()
        })],
    ))
}

fn hex_adder() -> Result<Circuit, String> {
    let mut g = Grid::new("light_gray_concrete");
    const Z: i32 = 3;
    let at = |x: i32, z: i32| (x, 1, z + Z);
    g.block((0, 0, 0));
    // min(a + b, 15), as in hex_saturating_adder, carried to x = 7.
    g.put(at(0, 2), "minecraft:redstone_block");
    for x in 1..=2 {
        g.barrel(at(x, 0));
        g.comparator(at(x, 1), Dir::S, "compare");
        g.comparator(at(x, 2), Dir::E, "subtract");
    }
    for x in 3..=6 {
        g.comparator(at(x, 2), Dir::E, "compare");
    }
    g.put(at(7, 3), "minecraft:redstone_block");
    g.comparator(at(7, 2), Dir::N, "subtract");
    // excess = b - (15 - a) = a + b - 15, or 0.
    g.comparator(at(1, -1), Dir::N, "compare");
    g.put(at(0, -2), "minecraft:redstone_block");
    g.comparator(at(1, -2), Dir::E, "subtract");
    g.comparator(at(2, -2), Dir::E, "compare");
    g.block(at(3, -2));
    g.comparator(at(3, -1), Dir::S, "compare");
    g.comparator(at(3, 0), Dir::E, "subtract");
    // One more block of dust takes one off: a + b - 16.
    g.run(at(4, 0), at(5, 0));
    g.comparator(at(6, 0), Dir::E, "compare");
    // Any excess is a carry, which silences the first path.
    g.repeater(at(4, -1), Dir::N, 1);
    g.repeater(at(4, -2), Dir::N, 1);
    g.run(at(4, -3), at(9, -3));
    g.run(at(9, -2), at(9, 1));
    g.repeater(at(8, 1), Dir::W, 1);
    g.comparator(at(7, 1), Dir::N, "subtract");
    g.dust(at(7, 0));
    Ok(analog(
        "hex_adder",
        "Adds two hex digits as signal strengths: sum modulo 16, and a carry.",
        &g,
        vec![
            hex_in("a", at(1, 0)),
            hex_in("b", at(2, 0)),
            hex_out("sum", at(7, 0)),
            output("carry", "bool", vec![at(4, -3)]),
        ],
        vec![all_pairs(&["sum", "carry"], |a, b| {
            vec![(a + b) % 16, (a + b) / 16]
        })],
    ))
}

fn hex_fader() -> Result<Circuit, String> {
    let mut g = Grid::new("light_gray_concrete");
    // A loop of two comparators and two pairs of dust. Each pair loses one, so
    // a turn of 4 ticks takes two off.
    g.lever((0, 1, 0));
    g.run((1, 1, 0), (1, 1, 1));
    g.comparator((2, 1, 0), Dir::E, "compare");
    g.run((3, 1, 0), (3, 1, 1));
    g.comparator((2, 1, 1), Dir::W, "compare");
    let fall: String = [13, 11, 9, 7, 5, 3, 1]
        .iter()
        .map(|level| format!("{level:x}").repeat(4))
        .collect();
    let release = |list: &mut Vec<_>| {
        list.push(json!({"in":{"on":1},"wait":20,"out":{"level":15}}));
        list.push(
            json!({"in":{"on":0},"wait":40,"out":{"level":0},"settle":30,
            "wave":{"level":format!("f{fall}{}", "0".repeat(11))}}),
        );
    };
    let mut list = Vec::new();
    (0..3).for_each(|_| release(&mut list));
    Ok(analog(
        "hex_fader",
        "Pulse stretcher: after release the strength falls by 2 every 4 ticks, 15 to 0.",
        &g,
        vec![
            input("on", "bool", vec![(0, 1, 0)]),
            hex_out("level", (3, 1, 0)),
        ],
        vec![steps("fades_out", list)],
    ))
}

/// The cell of `hex_latch`: d `(0,1,4)`, load `(5,1,0)`, q on all four corners
/// `(2|4, 1, 4|6)`.
const LATCH_PITCH: i32 = 8;

fn hex_register16() -> Result<Circuit, String> {
    let cell = example("hex_latch")?;
    let offsets = cells((0, 0, 0), (0, 0, LATCH_PITCH), 4);
    let mut rng = Rng::new(0x416);
    let mut words = vec![(0xFFFF, 15), (0x0000, 15), (0x1248, 15), (0xEDB7, 15)];
    words.extend((0..16).map(|_| (rng.below(0x1_0000), rng.below(16))));
    let (mut held, mut list) = (0u64, Vec::new());
    for (d, load) in words {
        for digit in (0..4).filter(|digit| load >> digit & 1 == 1) {
            let mask = 15 << (4 * digit);
            held = held & !mask | d & mask;
        }
        list.push(json!({"in":{"d":d,"load":load},"wait":40,"out":{"q":held}}));
        list.push(json!({"in":{"load":0},"wait":40,"out":{"q":held}}));
        list.push(json!({"in":{"d":d ^ 0xFFFF},"wait":60,"out":{"q":held},"settle":0}));
    }
    Ok(Circuit {
        category: ANALOG,
        name: "hex_register16",
        about: "16-bit register on four wires: one analog cell and one load line per hex digit.",
        source: HERE,
        machine: repeat("hex_register16", &cell.machine, &offsets),
        bake: true,
        ports: vec![
            hex(input("d", "unsigned:16", shift(&offsets, (0, 1, 4)))),
            input("load", "unsigned:4", shift(&offsets, (5, 1, 0))),
            hex(output("q", "unsigned:16", shift(&offsets, (2, 1, 4)))),
        ],
        tests: vec![steps("digits_load_separately", list)],
        bench: replay(ANALOG, 20_000, "digits_load_separately"),
    })
}

fn hex_register_bank4() -> Result<Circuit, String> {
    const WORDS: i32 = 4;
    let cell = Grid::from_machine(&example("hex_latch")?.machine);
    let mut g = Grid::new("light_gray_concrete");
    let (mut write, mut read) = (Vec::new(), Vec::new());
    for k in 0..WORDS {
        let (x, z) = (2, LATCH_PITCH * k);
        let mut cell = cell.clone();
        // The data bus takes the place of the barrel.
        cell.cells.remove(&(0, 1, 4));
        cell.items.clear();
        g.stamp(&cell, (x, 0, z));
        write.push((x + 5, 1, z));
        // Dust taps in a chain of comparators carry d past every cell at full
        // strength, and collect q on the other side.
        g.dust((0, 1, z + 4));
        g.comparator((1, 1, z + 4), Dir::E, "compare");
        g.comparator((2, 1, z + 4), Dir::E, "compare");
        g.dust((x + 7, 1, z + 6));
        if k + 1 < WORDS {
            for step in 1..LATCH_PITCH {
                g.comparator((0, 1, z + 4 + step), Dir::S, "compare");
                g.comparator((x + 7, 1, z + 6 + step), Dir::S, "compare");
            }
        }
        // A cell that is not read has 15 taken off by the torch.
        g.comparator((x + 5, 1, z + 6), Dir::E, "subtract");
        g.comparator((x + 6, 1, z + 6), Dir::E, "compare");
        g.lever((x + 5, 1, z + 2));
        read.push((x + 5, 1, z + 2));
        g.torch((x + 5, 0, z + 3), Dir::S);
        g.block((x + 5, 1, z + 3));
        g.repeater((x + 5, 1, z + 4), Dir::S, 1);
        g.repeater((x + 5, 1, z + 5), Dir::S, 1);
    }
    g.barrel((0, 1, 2));
    g.comparator((0, 1, 3), Dir::S, "compare");
    g.block((0, 0, 0));
    let mut words = [0u64; 4];
    let mut list = Vec::new();
    let mut rng = Rng::new(0x4B4);
    let store = |list: &mut Vec<_>, words: &mut [u64; 4], k: usize, d: u64| {
        words[k] = d;
        list.push(json!({"in":{"d":d,"write":1 << k,"read":0},"wait":100}));
        list.push(json!({"in":{"write":0},"wait":40,"out":{"q":0}}));
    };
    let fetch = |list: &mut Vec<_>, words: &[u64; 4], read: u64| {
        // Several words on the bus at once: the strongest wins.
        let selected = (0..4).filter(|k| read >> k & 1 == 1).map(|k| words[k]);
        let q = selected.max().unwrap_or(0);
        list.push(json!({"in":{"read":read},"wait":100,"out":{"q":q}}));
    };
    for (k, d) in [(0, 9), (1, 4), (2, 15), (3, 1)] {
        store(&mut list, &mut words, k, d);
    }
    for read in [1, 2, 4, 8, 0, 3, 10, 11] {
        fetch(&mut list, &words, read);
    }
    for _ in 0..8 {
        let k = rng.below(4) as usize;
        store(&mut list, &mut words, k, rng.below(16));
        (0..4).for_each(|k| fetch(&mut list, &words, 1 << k));
    }
    Ok(analog(
        "hex_register_bank4",
        "Four analog memory cells on shared buses; read and write are one line per word.",
        &g,
        vec![
            hex_in("d", (0, 1, 2)),
            input("write", "unsigned:4", write),
            input("read", "unsigned:4", read),
            hex_out("q", (9, 1, LATCH_PITCH * (WORDS - 1) + 6)),
        ],
        vec![steps("store_and_fetch", list)],
    ))
}

// --------------------------------------------------------------- mechanical

fn mechanical(
    name: &'static str,
    about: &'static str,
    grid: &Grid,
    ports: Vec<Port>,
    tests: Vec<Test>,
) -> Circuit {
    let bench = tests[0].name;
    Circuit {
        category: MECHANICAL,
        name,
        about,
        source: HERE,
        machine: grid.schematic(name),
        bake: true,
        ports,
        tests,
        bench: replay(MECHANICAL, 20_000, bench),
    }
}

fn observer_pulse_multiplier() -> Result<Circuit, String> {
    const LANES: i32 = 4;
    let last = 2 * LANES + 2;
    let mut g = Grid::new("polished_andesite");
    g.lever((0, 1, 0));
    g.run((1, 1, 0), (1, 1, 2 * LANES - 2));
    for lane in 0..LANES {
        // 1, 3, 5 and 7 observers: each lane answers 4 ticks after the last.
        let (z, observers) = (2 * lane, 2 * lane + 1);
        for x in 2..2 + observers {
            g.block((x, 0, z));
            g.put((x, 1, z), "minecraft:observer[facing=west,powered=false]");
        }
        g.run((2 + observers, 1, z), (last, 1, z));
    }
    g.run((last, 1, 0), (last, 1, 2 * LANES - 2));
    // An observer waits 2 ticks and holds for 2, so lane n is high on ticks
    // 2n and 2n + 1.
    let wave = format!("0{}{}", "1100".repeat(LANES as usize), "0".repeat(7));
    let pulses = |level: u8| {
        json!({"in":{"in":level},"wait":24,"out":{"out":0},"edges":{"out":LANES},
            "period":{"out":4},"wave":{"out":wave},"settle":4 * LANES})
    };
    Ok(mechanical(
        "observer_pulse_multiplier",
        "Every change of the input becomes four pulses, 4 ticks apart.",
        &g,
        vec![
            input("in", "bool", vec![(0, 1, 0)]),
            output("out", "bool", vec![(last, 1, 0)]),
        ],
        vec![steps("four_for_one", [1, 0, 1, 0].map(pulses).to_vec())],
    ))
}

fn piston_t_flip_flop() -> Result<Circuit, String> {
    let mut g = Grid::new("smooth_stone");
    for x in 2..=5 {
        g.block((x, 0, 0));
    }
    // The observer's pulse is too short for the piston to take its block back,
    // so one pulse leaves it outside and the next one fetches it. The pulse
    // starts after 2 ticks and ends after 4, when the block lands or leaves.
    g.lever((0, 1, 0));
    g.dust((1, 1, 0));
    g.put((2, 1, 0), "minecraft:observer[facing=west,powered=false]");
    g.put(
        (3, 1, 0),
        "minecraft:sticky_piston[extended=false,facing=east]",
    );
    g.put((4, 1, 0), "minecraft:redstone_block");
    g.dust((5, 1, 1));
    let toggles = (1..=8)
        .map(|n| json!({"in":{"t":n % 2},"wait":20,"out":{"q":n % 2 == 1},"settle":4}))
        .collect();
    Ok(mechanical(
        "piston_t_flip_flop",
        "A sticky piston drops its block on one short pulse and takes it back on the next.",
        &g,
        vec![
            input("t", "bool", vec![(0, 1, 0)]),
            output("q", "bool", vec![(5, 1, 1)]),
        ],
        vec![
            steps("every_edge_toggles", toggles),
            steps(
                "remembers",
                vec![
                    json!({"in":{"t":1},"wait":20,"out":{"q":1}}),
                    json!({"wait":200,"out":{"q":1},"settle":0}),
                ],
            ),
        ],
    ))
}

fn piston_wire_cutter() -> Result<Circuit, String> {
    let mut g = Grid::new("smooth_stone");
    // Dust climbs one block, unless a solid block sits above its lower end.
    g.lever((0, 1, 0));
    g.dust((1, 1, 0));
    g.block((2, 0, 0));
    g.run((2, 2, 0), (4, 2, 0));
    g.put((1, 2, 1), "minecraft:iron_block");
    g.put(
        (1, 2, 2),
        "minecraft:sticky_piston[extended=false,facing=north]",
    );
    g.dust((1, 2, 3));
    g.lever((1, 2, 4));
    g.block((0, 0, 0));
    let truth = [
        (1, 0),
        (1, 1),
        (0, 1),
        (1, 1),
        (1, 0),
        (0, 0),
        (0, 1),
        (0, 0),
    ];
    let list = truth
        .into_iter()
        .map(|(signal, cut)| {
            json!({"in":{"in":signal,"cut":cut},"wait":10,"out":{"out":signal & (1 - cut)}})
        })
        .collect();
    Ok(mechanical(
        "piston_wire_cutter",
        "A piston cuts a climbing wire by moving a block above it: out = in and not cut.",
        &g,
        vec![
            input("in", "bool", vec![(0, 1, 0)]),
            input("cut", "bool", vec![(1, 2, 4)]),
            output("out", "bool", vec![(4, 2, 0)]),
        ],
        vec![
            steps("truth_table", list),
            // The block cuts when it lands, 3 ticks after the lever, and frees
            // the wire on the first tick of the way back.
            steps(
                "cuts_on_landing",
                vec![
                    json!({"in":{"in":1},"wait":10,"out":{"out":1},"settle":0}),
                    json!({"in":{"cut":1},"wait":10,"out":{"out":0},"settle":3}),
                    json!({"in":{"cut":0},"wait":10,"out":{"out":1},"settle":1}),
                ],
            ),
        ],
    ))
}

fn slime_honey_split() -> Result<Circuit, String> {
    let mut g = Grid::new("smooth_stone");
    for x in 0..=4 {
        g.block((x, 0, 1));
    }
    g.block((0, 0, 0));
    g.lever((0, 1, 1));
    g.dust((1, 1, 1));
    g.put(
        (2, 1, 1),
        "minecraft:sticky_piston[extended=false,facing=up]",
    );
    g.put((2, 2, 1), "minecraft:slime_block");
    let iron = [(1, 2, 1), (3, 2, 1)];
    let honey = [(2, 2, 0), (2, 2, 2)];
    for at in iron {
        g.put(at, "minecraft:iron_block");
    }
    for at in honey {
        g.put(at, "minecraft:honey_block");
    }
    let above = |cells: [Pos; 2]| cells.map(|(x, y, z)| (x, y + 1, z)).to_vec();
    let mut list = Vec::new();
    for _ in 0..4 {
        list.push(json!({"in":{"lift":1},"wait":10,"settle":3,
            "out":{"iron":3,"honey":0}}));
        list.push(json!({"in":{"lift":0},"wait":10,"settle":1,
            "out":{"iron":0,"honey":0}}));
    }
    Ok(mechanical(
        "slime_honey_split",
        "A lifted slime block carries the iron beside it and leaves the honey, which does not stick.",
        &g,
        vec![
            input("lift", "bool", vec![(0, 1, 1)]),
            output("iron", "unsigned:2", above(iron)).key("observe", "solid"),
            output("honey", "unsigned:2", above(honey)).key("observe", "solid"),
        ],
        vec![steps("only_iron_moves", list)],
    ))
}

fn dropper_counter() -> Result<Circuit, String> {
    let mut g = Grid::new("smooth_stone");
    g.lever((0, 1, 0));
    g.dust((1, 1, 0));
    g.block((2, 0, 0));
    g.put((2, 1, 0), "minecraft:dropper[facing=east,triggered=false]");
    let shovels = |n: u8| {
        (0..n)
            .map(|slot| (slot, "minecraft:wooden_shovel", 1))
            .collect()
    };
    g.items.insert((2, 1, 0), shovels(9));
    // A barrel, because the powered dropper would trigger a second one.
    g.barrel((3, 1, 0));
    g.comparator((4, 1, 0), Dir::E, "compare");
    g.dust((5, 1, 0));
    // One unstackable item fills one of 27 slots. The dropper takes 4 ticks,
    // the comparator 2; two extra pulses find the dropper empty.
    let level = |n: u64| if n == 0 { 0 } else { 14 * n.min(9) / 27 + 1 };
    let list = (1..=11u64)
        .map(|n| {
            json!({"pulse":{"step":8},"wait":20,"out":{"level":level(n)},
                "settle":if level(n) == level(n - 1) { 0 } else { 6 }})
        })
        .collect();
    Ok(mechanical(
        "dropper_counter",
        "Each pulse drops one item into a container; after n of 9 it reads floor(14 n / 27) + 1.",
        &g,
        vec![
            input("step", "bool", vec![(0, 1, 0)]),
            hex_out("level", (5, 1, 0)),
        ],
        vec![steps("nine_items", list)],
    ))
}

fn item_sorter() -> Result<Circuit, String> {
    const WANTED: &str = "minecraft:redstone";
    const OTHER: &str = "minecraft:cobblestone";
    const EACH: u32 = 6;
    let mut g = Grid::new("smooth_stone");
    let hopper = |g: &mut Grid, at: Pos, facing: &str| {
        g.put(
            at,
            format!("minecraft:hopper[enabled=false,facing={facing}]"),
        );
        g.items.insert(at, Vec::new());
    };
    // Wanted and other items in turn fall into a hopper that passes them west.
    // The lever beside it starts on, so nothing has moved yet.
    g.barrel((3, 5, 2));
    let mixed = (0..2 * EACH as u8).map(|slot| (slot, [WANTED, OTHER][slot as usize % 2], 1));
    g.items.insert((3, 5, 2), mixed.collect());
    hopper(&mut g, (3, 4, 2), "west");
    g.block((3, 3, 1));
    g.put(
        (3, 4, 1),
        "minecraft:lever[face=floor,facing=north,powered=true]",
    );
    // What gets past the filter: a comparator sees each item go by.
    hopper(&mut g, (2, 4, 2), "west");
    g.barrel((1, 4, 2));
    g.comparator((2, 4, 1), Dir::N, "compare");
    g.dust((2, 4, 0));
    // The filter can only take what it already holds. It points at a block, so
    // items leave it only through the hopper below.
    hopper(&mut g, (3, 3, 2), "west");
    g.block((2, 3, 2));
    let mut filter = vec![(0, WANTED, 41)];
    filter.extend((1..5).map(|slot| (slot, "minecraft:stick", 1)));
    g.items.insert((3, 3, 2), filter);
    // Its 45 items read 2 and one more reads 3; a barrel that reads 2 is
    // taken off, which leaves 1 while there is an item to pass on.
    g.comparator((4, 3, 2), Dir::E, "subtract");
    g.barrel((4, 3, 0));
    g.items
        .insert((4, 3, 0), vec![(0, OTHER, 64), (1, OTHER, 64)]);
    g.comparator((4, 3, 1), Dir::S, "compare");
    g.dust((5, 3, 2));
    // That unlocks the hopper below by turning off a torch.
    g.repeater((5, 3, 3), Dir::S, 1);
    g.block((5, 3, 4));
    g.torch((4, 3, 4), Dir::W);
    g.dust((3, 3, 4));
    g.dust((3, 2, 3));
    hopper(&mut g, (3, 2, 2), "down");
    g.barrel((3, 1, 2));
    g.comparator((4, 1, 2), Dir::E, "compare");
    g.dust((5, 1, 2));
    g.block((0, 0, 0));
    Ok(mechanical(
        "item_sorter",
        "Hopper filter: takes redstone out of a mixed stream and lets everything else pass.",
        &g,
        vec![
            input("hold", "bool", vec![(3, 4, 1)]),
            output("wanted", "bool", vec![(5, 3, 2)]),
            output("other", "bool", vec![(2, 4, 0)]),
            output("stored", "bool", vec![(5, 1, 2)]),
        ],
        // One item every 8 ticks, so each kind comes every 16.
        vec![
            steps(
                "six_of_each",
                vec![
                    json!({"wait":100,"out":{"wanted":0,"other":0,"stored":0},"settle":0}),
                    json!({"in":{"hold":0},"wait":200,
                        "edges":{"wanted":EACH,"other":EACH},"period":{"wanted":16,"other":16},
                        "out":{"wanted":0,"other":0,"stored":1}}),
                    json!({"wait":100,"settle":0}),
                ],
            ),
            steps(
                "stops_when_held",
                vec![
                    json!({"in":{"hold":0},"wait":40}),
                    json!({"in":{"hold":1},"wait":40}),
                    json!({"wait":100,"settle":0,"edges":{"wanted":0,"other":0}}),
                ],
            ),
        ],
    ))
}
