//! Observers, pistons and hoppers.

use crate::circuit::{cells, input, output, replay, steps, Bench, Circuit};
use crate::grid::{Dir, Grid};
use crate::Build;
use serde_json::json;

const CATEGORY: &str = "mechanical";
const HERE: &str = "gen_benchmark_schematics";

pub const ALL: &[(&str, Build)] = &[
    ("observer_chain16", observer_chain16),
    ("piston_door2x2", piston_door2x2),
    ("hopper_timer", hopper_timer),
    ("item_counter", item_counter),
    ("observer_clock", observer_clock),
    ("hopper_clock", hopper_clock),
    ("piston_switch", piston_switch),
    ("slime_lift", slime_lift),
    ("piston_push_limit", piston_push_limit),
];

fn observer_chain16() -> Result<Circuit, String> {
    const N: i32 = 16;
    let mut g = Grid::new("polished_andesite");
    g.lever((0, 1, 0));
    g.dust((1, 1, 0));
    for k in 0..N {
        g.block((2 + k, 0, 0));
        // `facing` is the watched side; the signal leaves at the back.
        g.put(
            (2 + k, 1, 0),
            "minecraft:observer[facing=west,powered=false]",
        );
    }
    g.dust((2 + N, 1, 0));
    // Each observer waits 2 ticks, then holds its pulse for 2.
    let low = "0".repeat(2 * N as usize - 1);
    let wave = format!("{low}ff0000");
    Ok(Circuit {
        category: CATEGORY,
        name: "observer_chain16",
        about: "Sixteen observers pass one pulse along, two ticks each.",
        source: HERE,
        machine: g.schematic("observer_chain16"),
        bake: true,
        ports: vec![
            input("in", "bool", vec![(0, 1, 0)]),
            output("out", "nibble", vec![(2 + N, 1, 0)]),
        ],
        tests: vec![steps(
            "pulse_on_either_edge",
            vec![
                json!({"in":{"in":1},"wait":40,"out":{"out":0},"wave":{"out":wave},"edges":{"out":1},"settle":2 * N + 2}),
                json!({"in":{"in":0},"wait":40,"out":{"out":0},"wave":{"out":wave},"edges":{"out":1},"settle":2 * N + 2}),
            ],
        )],
        bench: replay(CATEGORY, 20_000, "pulse_on_either_edge"),
    })
}

fn piston_door2x2() -> Result<Circuit, String> {
    let mut g = Grid::new("smooth_stone");
    for x in 0..=7 {
        g.block((x, 0, 0));
    }
    for y in 1..=2 {
        g.put(
            (1, y, 0),
            "minecraft:sticky_piston[extended=false,facing=east]",
        );
        g.put((2, y, 0), "minecraft:iron_block");
        g.put((5, y, 0), "minecraft:iron_block");
        g.put(
            (6, y, 0),
            "minecraft:sticky_piston[extended=false,facing=west]",
        );
    }
    // Dust on the lintel powers the upper pistons through the block above them
    // and the lower ones by quasi-connectivity.
    for x in 0..=7 {
        g.block((x, 3, 0));
    }
    g.lever((0, 4, 0));
    g.run((1, 4, 0), (6, 4, 0));
    let doorway = vec![(3, 1, 0), (4, 1, 0), (3, 2, 0), (4, 2, 0)];
    // A push starts on the next tick and lands two ticks later; on the way back
    // the block leaves the doorway as soon as the piston starts.
    let mut cycles = Vec::new();
    for _ in 0..4 {
        cycles.push(json!({"in":{"close":1},"wait":10,"out":{"door":15},"settle":3}));
        cycles.push(json!({"in":{"close":0},"wait":10,"out":{"door":0},"settle":1}));
    }
    Ok(Circuit {
        category: CATEGORY,
        name: "piston_door2x2",
        about: "2x2 sticky piston door; the lower pistons close by quasi-connectivity.",
        source: HERE,
        machine: g.schematic("piston_door2x2"),
        bake: true,
        ports: vec![
            input("close", "bool", vec![(0, 4, 0)]),
            output("door", "unsigned:4", doorway).key("observe", "solid"),
        ],
        tests: vec![
            steps("cycles", cycles),
            steps(
                "stays_shut",
                vec![
                    json!({"in":{"close":1},"out":{"door":15}}),
                    json!({"wait":100,"out":{"door":15},"settle":0}),
                ],
            ),
        ],
        bench: replay(CATEGORY, 20_000, "cycles"),
    })
}

/// A locked hopper over a container, with comparators on both.
fn hopper_over(container: &str, items: Vec<(u8, &'static str, u8)>) -> Grid {
    let mut g = Grid::new("smooth_stone");
    g.block((2, 0, 0));
    g.put((2, 1, 0), container);
    g.items.insert((2, 1, 0), Vec::new());
    g.put((2, 2, 0), "minecraft:hopper[enabled=false,facing=down]");
    g.items.insert((2, 2, 0), items);
    // The lever next to the hopper starts on, so nothing has moved yet.
    g.block((3, 1, 0));
    g.put(
        (3, 2, 0),
        "minecraft:lever[face=floor,facing=north,powered=true]",
    );
    // Hopper level to the west, container level to the south.
    g.comparator((1, 2, 0), Dir::W, "compare");
    g.dust((0, 2, 0));
    g.block((0, 0, 0));
    g.comparator((2, 1, 1), Dir::S, "compare");
    g.dust((2, 1, 2));
    g
}

fn hopper_timer() -> Result<Circuit, String> {
    const ITEMS: u32 = 20;
    let g = hopper_over(
        "minecraft:barrel[facing=up,open=false]",
        vec![(0, "minecraft:redstone", ITEMS as u8)],
    );
    // One item every 8 ticks. The first leaves on the first unlocked tick and
    // the comparator adds 2.
    let end = 8 * (ITEMS - 1);
    Ok(Circuit {
        category: CATEGORY,
        name: "hopper_timer",
        about: "Hopper timer: busy for 20 items at one item per 8 ticks after release.",
        source: HERE,
        machine: g.schematic("hopper_timer"),
        bake: true,
        ports: vec![
            input("hold", "bool", vec![(3, 2, 0)]),
            output("busy", "bool", vec![(0, 2, 0)]),
        ],
        tests: vec![
            steps(
                "locked_until_released",
                vec![json!({"wait":100,"settle":0,"out":{"busy":1}})],
            ),
            steps(
                "runs_out_on_time",
                vec![
                    json!({"in":{"hold":0},"wait":end,"out":{"busy":1}}),
                    json!({"wait":6,"out":{"busy":0}}),
                ],
            ),
            steps(
                "pauses",
                vec![
                    json!({"in":{"hold":0},"wait":80,"out":{"busy":1}}),
                    json!({"in":{"hold":1},"wait":200,"out":{"busy":1}}),
                    json!({"in":{"hold":0},"wait":70,"out":{"busy":1}}),
                    json!({"wait":30,"out":{"busy":0}}),
                ],
            ),
        ],
        bench: replay(CATEGORY, 20_000, "runs_out_on_time"),
    })
}

fn item_counter() -> Result<Circuit, String> {
    // Unstackable items fill a dropper one of nine slots at a time, so the
    // comparator reads floor(14 n / 9) + 1 after n items.
    let shovels = (0..5)
        .map(|slot| (slot, "minecraft:wooden_shovel", 1))
        .collect();
    let g = hopper_over("minecraft:dropper[facing=north,triggered=false]", shovels);
    let level = |n: u32| if n == 0 { 0 } else { 14 * n / 9 + 1 };
    let mut list = vec![json!({"wait":40,"out":{"level":0},"settle":0})];
    // Sample in the middle of each 8-tick transfer window.
    list.push(json!({"in":{"hold":0},"wait":5,"out":{"level":level(1)}}));
    for n in 2..=5 {
        list.push(json!({"wait":8,"out":{"level":level(n)}}));
    }
    list.push(json!({"wait":80,"out":{"level":level(5)},"settle":0}));
    Ok(Circuit {
        category: CATEGORY,
        name: "item_counter",
        about:
            "Hopper feeding a dropper; the comparator level is floor(14 n / 9) + 1 after n items.",
        source: HERE,
        machine: g.schematic("item_counter"),
        bake: true,
        ports: vec![
            input("hold", "bool", vec![(3, 2, 0)]),
            output("level", "nibble", vec![(2, 1, 2)]),
        ],
        tests: vec![steps("counts_items", list)],
        bench: Bench {
            workload: CATEGORY,
            horizon: 20_000,
            stimulus: Some("counts_items"),
            drive: None,
        },
    })
}

fn observer_clock() -> Result<Circuit, String> {
    let mut g = Grid::new("smooth_stone");
    for x in 0..=6 {
        g.block((x, 0, 0));
    }
    // The piston moves one observer in front of the other. Each then sees the
    // other change, forever.
    g.lever((0, 1, 0));
    g.put(
        (1, 1, 0),
        "minecraft:sticky_piston[extended=false,facing=east]",
    );
    g.put((2, 1, 0), "minecraft:observer[facing=east,powered=false]");
    g.put((4, 1, 0), "minecraft:observer[facing=west,powered=false]");
    g.dust((5, 1, 0));
    Ok(Circuit {
        category: CATEGORY,
        name: "observer_clock",
        about: "Two observers face to face: a clock of period 4, started by a piston.",
        source: HERE,
        machine: g.schematic("observer_clock"),
        bake: true,
        ports: vec![
            input("run", "bool", vec![(0, 1, 0)]),
            output("clk", "bool", vec![(5, 1, 0)]),
        ],
        tests: vec![
            steps(
                "period_4",
                vec![
                    json!({"wait":40,"out":{"clk":0},"edges":{"clk":0}}),
                    json!({"in":{"run":1},"wait":20}),
                    json!({"wait":80,"period":{"clk":4},"edges":{"clk":20}}),
                ],
            ),
            steps(
                "stops",
                vec![
                    json!({"in":{"run":1},"wait":60}),
                    json!({"in":{"run":0},"wait":20}),
                    json!({"wait":60,"out":{"clk":0},"edges":{"clk":0},"settle":0}),
                ],
            ),
        ],
        bench: Bench {
            workload: "free_running",
            horizon: 100_000,
            stimulus: None,
            drive: Some(json!({"run":1})),
        },
    })
}

fn hopper_clock() -> Result<Circuit, String> {
    let mut g = Grid::new("smooth_stone");
    // One item between two hoppers that point at each other, both locked by the
    // wire on top of them while the lever is on. The wire is saved powered, or
    // the item would leave while the build settles.
    // The cooldown is 8 ticks, but an empty hopper counts the tick in which it
    // receives the item, so each way takes 7.
    let hoppers = [("east", 14, 1), ("west", 15, 0)];
    for (x, (facing, power, items)) in (0..).zip(hoppers) {
        g.put(
            (x, 1, 2),
            format!("minecraft:hopper[enabled=false,facing={facing}]"),
        );
        let items = vec![(0, "minecraft:redstone", 1); items];
        g.items.insert((x, 1, 2), items);
        let wire = "east=none,north=none,south=none,west=none";
        g.put(
            (x, 2, 2),
            format!("minecraft:redstone_wire[{wire},power={power}]"),
        );
    }
    g.block((2, 1, 2));
    g.put(
        (2, 2, 2),
        "minecraft:lever[face=floor,facing=north,powered=true]",
    );
    // The comparator reads the first hopper.
    g.comparator((0, 1, 1), Dir::N, "compare");
    g.dust((0, 1, 0));
    Ok(Circuit {
        category: CATEGORY,
        name: "hopper_clock",
        about: "One item passed between two hoppers, 7 ticks each way: a clock of period 14.",
        source: HERE,
        machine: g.schematic("hopper_clock"),
        bake: true,
        ports: vec![
            input("hold", "bool", vec![(2, 2, 2)]),
            output("clk", "bool", vec![(0, 1, 0)]),
        ],
        tests: vec![
            steps(
                "period_14",
                vec![
                    json!({"wait":60,"out":{"clk":1},"settle":0}),
                    json!({"in":{"hold":0},"wait":20}),
                    json!({"wait":140,"period":{"clk":14},"edges":{"clk":10}}),
                ],
            ),
            steps(
                "holds",
                vec![
                    json!({"in":{"hold":0},"wait":100}),
                    json!({"in":{"hold":1},"wait":10}),
                    json!({"wait":60,"edges":{"clk":0},"settle":0}),
                ],
            ),
        ],
        bench: Bench {
            workload: "free_running",
            horizon: 50_000,
            stimulus: None,
            drive: Some(json!({"hold":0})),
        },
    })
}

fn piston_switch() -> Result<Circuit, String> {
    let mut g = Grid::new("smooth_stone");
    for x in 0..=3 {
        g.block((x, 0, 1));
    }
    // A block of redstone beside one wire or the other.
    g.lever((0, 1, 1));
    g.put(
        (1, 1, 1),
        "minecraft:sticky_piston[extended=false,facing=east]",
    );
    g.put((2, 1, 1), "minecraft:redstone_block");
    g.dust((2, 1, 0));
    g.dust((3, 1, 2));
    g.block((0, 0, 0));
    // Leaving a wire takes one tick; reaching the other one, three.
    let mut list = Vec::new();
    for _ in 0..4 {
        list.push(json!({"in":{"sel":1},"wait":10,"out":{"a":0,"b":1},"settle":3}));
        list.push(json!({"in":{"sel":0},"wait":10,"out":{"a":1,"b":0},"settle":3}));
    }
    Ok(Circuit {
        category: CATEGORY,
        name: "piston_switch",
        about: "Changeover switch: a piston moves a redstone block from wire a to wire b.",
        source: HERE,
        machine: g.schematic("piston_switch"),
        bake: true,
        ports: vec![
            input("sel", "bool", vec![(0, 1, 1)]),
            output("a", "bool", vec![(2, 1, 0)]),
            output("b", "bool", vec![(3, 1, 2)]),
        ],
        tests: vec![
            steps("switches", list),
            steps(
                "break_before_make",
                vec![
                    json!({"in":{"sel":1},"wait":2,"out":{"a":0,"b":0},"settle":1}),
                    json!({"wait":1,"out":{"a":0,"b":1},"settle":1}),
                ],
            ),
        ],
        bench: replay(CATEGORY, 20_000, "switches"),
    })
}

fn slime_lift() -> Result<Circuit, String> {
    let mut g = Grid::new("smooth_stone");
    for x in 0..=4 {
        g.block((x, 0, 1));
    }
    g.block((0, 0, 0));
    // The piston holds one slime block; slime carries its four neighbours.
    g.lever((0, 1, 1));
    g.dust((1, 1, 1));
    g.put(
        (2, 1, 1),
        "minecraft:sticky_piston[extended=false,facing=up]",
    );
    g.put((2, 2, 1), "minecraft:slime_block");
    for (x, z) in [(1, 1), (3, 1), (2, 0), (2, 2)] {
        g.put((x, 2, z), "minecraft:iron_block");
    }
    let arms = |y| vec![(1, y, 1), (3, y, 1), (2, y, 0), (2, y, 2)];
    let mut list = Vec::new();
    for _ in 0..4 {
        list.push(json!({"in":{"lift":1},"wait":10,"out":{"low":0,"high":15},"settle":3}));
        list.push(json!({"in":{"lift":0},"wait":10,"out":{"low":15,"high":0},"settle":3}));
    }
    Ok(Circuit {
        category: CATEGORY,
        name: "slime_lift",
        about: "A piston lifts a slime block, which carries four iron blocks with it.",
        source: HERE,
        machine: g.schematic("slime_lift"),
        bake: true,
        ports: vec![
            input("lift", "bool", vec![(0, 1, 1)]),
            output("low", "unsigned:4", arms(2)).key("observe", "solid"),
            output("high", "unsigned:4", arms(3)).key("observe", "solid"),
        ],
        tests: vec![steps("carries_all_arms", list)],
        bench: replay(CATEGORY, 20_000, "carries_all_arms"),
    })
}

fn piston_push_limit() -> Result<Circuit, String> {
    let mut g = Grid::new("smooth_stone");
    // Row 0 has twelve blocks, the most a piston moves; row 1 has thirteen.
    for (row, blocks) in [(0, 12), (1, 13)] {
        let z = 2 * row;
        for x in 0..=15 {
            g.block((x, 0, z));
        }
        g.lever((0, 1, z));
        g.put((1, 1, z), "minecraft:piston[extended=false,facing=east]");
        for x in 0..blocks {
            g.put((2 + x, 1, z), "minecraft:iron_block");
        }
    }
    // The first free cell of each row.
    let ends = vec![(14, 1, 0), (15, 1, 2)];
    Ok(Circuit {
        category: CATEGORY,
        name: "piston_push_limit",
        about: "A piston pushes twelve blocks and refuses thirteen.",
        source: HERE,
        machine: g.schematic("piston_push_limit"),
        bake: true,
        ports: vec![
            input("push", "unsigned:2", cells((0, 1, 0), (0, 0, 2), 2)),
            output("moved", "unsigned:2", ends).key("observe", "solid"),
        ],
        tests: vec![
            steps(
                "twelve_move",
                vec![json!({"in":{"push":1},"wait":10,"out":{"moved":1},"settle":3})],
            ),
            steps(
                "thirteen_stay",
                vec![
                    json!({"in":{"push":2},"wait":40,"out":{"moved":0},"settle":0}),
                    json!({"in":{"push":3},"wait":10,"out":{"moved":1},"settle":3}),
                ],
            ),
        ],
        bench: replay(CATEGORY, 20_000, "twelve_move"),
    })
}
