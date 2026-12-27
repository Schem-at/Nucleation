//! Machines that land beside logic which had nothing near it when the build was compiled.

use mc_tick::{intern_companions, register_all, Bounds, Pos, Simulation};
use mc_tick_jit::{CompileError, HybridStepOutcome, HybridTickGraph};

/// The published flagship cruiser: 72 blocks, two docks 48 blocks apart and the circuits that
/// send it home. `mc_test::oracle_world::cruiser` flies the same file in Minecraft 26.2.
const LAYOUT: &str = include_str!("../../mc-test/src/oracle_world/flagship_cruiser.slime");
/// Added to the layout's coordinates to make them count from the corner of the oracle plot.
const CORNER: [i32; 3] = [10, 5, 7];
const RANGE: i32 = 48;
const LEVER: Pos = Pos::new(5, 8, 5);

type Compile = fn(&Simulation, usize) -> Result<HybridTickGraph, CompileError>;
const ENGINES: [(&str, Compile); 2] = [
    ("compact", HybridTickGraph::compile),
    ("native", HybridTickGraph::compile_native),
];

/// The cells of a slime IR text in its front view: one block of rows per `z`, top row first.
fn cells(text: &str) -> Vec<(Pos, String)> {
    let mut lines = text.lines();
    let header = lines.next().unwrap();
    let numbers: Vec<i32> = header
        .strip_prefix("slime/1 front @")
        .expect("a front view")
        .split([' ', 'x', ','])
        .map(|n| n.parse().unwrap())
        .collect();
    let (left, bottom, height) = (numbers[0], numbers[1], numbers[4]);
    let mut legend = std::collections::HashMap::new();
    let (mut y, mut z) = (0, 0);
    let mut out = Vec::new();
    for line in lines {
        if let Some((token, state)) = line.split_once(" = ") {
            legend.insert(token, state.to_string());
        } else if let Some(layer) = line.strip_prefix("z=") {
            z = layer.parse().unwrap();
            y = bottom + height;
        } else {
            y -= 1;
            for (token, x) in line.split_whitespace().zip(left..) {
                if token != "." {
                    let word = legend.get(token).cloned().unwrap_or_else(|| shorthand(token));
                    let at = Pos::new(x + CORNER[0], y + CORNER[1], z + CORNER[2]);
                    out.push((at, format!("minecraft:{word}")));
                }
            }
        }
    }
    out
}

/// A token the format spells without a legend. The arrow is the block's facing.
fn shorthand(token: &str) -> String {
    match token {
        "S" => return "slime_block".into(),
        "H" => return "honey_block".into(),
        "L" => return "redstone_lamp[lit=false]".into(),
        "#" => return "obsidian".into(),
        _ => {}
    }
    let (arrow, kind) = token.split_at(1);
    let facing = match arrow {
        "<" => "west",
        ">" => "east",
        "^" => "up",
        "v" => "down",
        "n" => "north",
        "s" => "south",
        _ => panic!("{token:?} faces nowhere"),
    };
    match kind {
        "S" => format!("sticky_piston[extended=false,facing={facing}]"),
        "O" => format!("observer[facing={facing},powered=false]"),
        _ => panic!("no block for {token:?}"),
    }
}

fn build(blocks: &[(Pos, String)], bounds: Bounds, cart: Option<[f64; 3]>) -> Simulation {
    let mut sim = Simulation::new(bounds);
    let ids: Vec<_> = blocks
        .iter()
        .map(|(_, d)| sim.registry_mut().intern(d).expect("intern"))
        .collect();
    intern_companions(sim.registry_mut());
    let mut table = std::mem::take(sim.behaviours_mut());
    register_all(sim.registry_mut(), &mut table);
    *sim.behaviours_mut() = table;
    for ((pos, _), id) in blocks.iter().zip(ids) {
        sim.world_mut().set(*pos, id);
    }
    if let Some(at) = cart {
        sim.spawn_minecart("minecraft:minecart".to_string(), at, [0.0; 3]);
    }
    // A save is loaded as it stands: nothing gets an update for being there.
    sim.set_compiled_tick_suppressed(true);
    for _ in 0..40 {
        sim.step();
    }
    assert!(sim.is_quiescent(), "the build never came to rest");
    sim
}

fn name(sim: &Simulation, at: Pos) -> &str {
    sim.registry().descriptor(sim.world().get(at)).unwrap_or("minecraft:air")
}

fn first_difference(want: &Simulation, got: &Simulation) -> Option<String> {
    let bounds = want.world().bounds();
    assert_eq!(bounds, got.world().bounds());
    let states = want.world().states_slice().iter().zip(got.world().states_slice());
    if let Some(i) = states.clone().position(|(a, b)| a != b) {
        let at = want.world().pos_of_flat_index(i);
        return Some(format!("{at:?}: want {}, got {}", name(want, at), name(got, at)));
    }
    for (pos, v) in want.comparator_outputs() {
        let g = got.comparator_outputs().get(pos).copied().unwrap_or(0);
        if g != *v {
            return Some(format!("{pos:?}: comparator output want {v}, got {g}"));
        }
    }
    let carts = |sim: &Simulation| -> Vec<_> {
        sim.minecarts().iter().map(|c| (c.pos.map(f64::to_bits), c.vel.map(f64::to_bits))).collect()
    };
    (carts(want) != carts(got)).then(|| "the carts".to_string())
}

/// Step both, comparing every tick. The tick the hybrid gave up on, if it did.
fn race(
    want: &mut Simulation,
    got: &mut Simulation,
    compile: Compile,
    ticks: u64,
    presses: &[(u64, Pos)],
    mut look: impl FnMut(u64, &Simulation),
) -> Option<u64> {
    let mut engine = Some(compile(got, 4096).expect("compiles"));
    let mut bailed = None;
    for t in 0..ticks {
        for &(_, at) in presses.iter().filter(|p| p.0 == t) {
            want.use_block(at);
            match &mut engine {
                Some(engine) => {
                    engine.use_block(got, at);
                }
                None => {
                    got.use_block(at);
                }
            }
        }
        want.step();
        if let Some(e) = &mut engine {
            let outcome = e.run_sim(got, 1, false);
            e.sync_to_sim(got);
            if let HybridStepOutcome::Bailed(_) = outcome {
                bailed = Some(t);
                engine = None;
            }
        } else {
            got.step();
        }
        if let Some(d) = first_difference(want, got) {
            panic!("tick {t} (bailed: {bailed:?}): {d}");
        }
        look(t + 1, got);
    }
    bailed
}

/// The far dock's observer watches a cell that is air until the ship lands in it, 48 blocks
/// from the nearest piston at the start.
#[test]
fn the_flagship_cruiser_flies_there_and_back() {
    let blocks = cells(LAYOUT);
    let bounds = Bounds::new(Pos::new(-3, -3, -3), Pos::new(72, 14, 18));
    // Four pieces of the ship, as they lie at the home dock.
    let ship = [
        ([10, 5, 7], "sticky_piston["),
        ([13, 6, 8], "sticky_piston["),
        ([11, 6, 6], "slime_block"),
        ([6, 5, 9], "blue_concrete"),
    ];
    for (engine, compile) in ENGINES {
        let docked = || build(&blocks, bounds, Some([9.0, 5.9375, 7.5]));
        let (mut want, mut got) = (docked(), docked());
        let mut seen = 0;
        let bailed = race(
            &mut want,
            &mut got,
            compile,
            1100,
            &[(2, LEVER), (200, LEVER)],
            |t, sim| {
                let shift = match t {
                    542 => RANGE,
                    1094 => 0,
                    _ => return,
                };
                for (at, block) in ship {
                    let at = Pos::new(at[0] + shift, at[1], at[2]);
                    let found = name(sim, at);
                    assert!(found.contains(block), "{engine}, tick {t}: {found} at {at:?}");
                    seen += 1;
                }
            },
        );
        assert_eq!(seen, 8);
        assert_eq!(bailed, None, "{engine} gave the ship back to the interpreter");
    }
}
