//! Four horizontal routing planes. Each successive plane turns 90 degrees.
//! An elevated wire weakly powers its support. A wall torch attached to
//! that support injects the complement into the dust directly below it.
use super::{BuiltTile, Point};
use crate::logic::{Pla, Product, NONZERO_RD};
use std::collections::{BTreeMap, BTreeSet};

// The literal injection can occupy the first dust cell at a group
// boundary. Leave a cell of headroom until past all input sources.
fn z_group(z: i32) -> i32 {
    if z < 70 {
        z / 14
    } else {
        5 + (z - 70) / 16
    }
}
fn boundary(z: i32) -> bool {
    z > 0 && z_group(z) != z_group(z - 1)
}

const X0: i32 = 4;
const DUST_X: &str = "minecraft:redstone_wire[east=side,north=none,power=0,south=none,west=side]";
const DUST_Z: &str = "minecraft:redstone_wire[east=none,north=side,power=0,south=side,west=none]";

fn repeater(from: &str, delay: i32) -> String {
    assert!((1..=4).contains(&delay));
    format!("minecraft:repeater[delay={delay},facing={from},locked=false,powered=false]")
}

fn torch(facing: &str) -> String {
    format!("minecraft:redstone_wall_torch[facing={facing},lit=true]")
}

#[derive(Default)]
struct Board(BTreeMap<Point, String>);

impl Board {
    fn put(&mut self, (x, y, z): Point, state: impl Into<String>) {
        let p = (x + X0, y, z);
        assert!(
            self.0.insert(p, state.into()).is_none(),
            "collision at {p:?}"
        );
    }

    fn track(&mut self, (x, y, z): Point, state: impl Into<String>) {
        let floor = match y {
            7 => "minecraft:cyan_concrete",
            6 => "minecraft:purple_concrete",
            5 => "minecraft:light_blue_concrete",
            3 => "minecraft:lime_concrete",
            1 => "minecraft:orange_concrete",
            _ => unreachable!(),
        };
        self.put((x, y - 1, z), floor);
        self.put((x, y, z), state);
    }

    fn input(&mut self, bit: u32, end: i32) {
        let z = source_z(bit);
        let extra = z_group(z);
        self.track((-4, 7, z), repeater("west", 1 + extra.min(3)));
        self.put((-3, 7, z), "minecraft:purple_concrete");
        self.put((-2, 7, z), torch("east"));
        for x in -1..=end {
            let state = if x == -1 {
                repeater("west", 1 + (extra - 3).max(0))
            } else if (x + 1) % 16 == 0 {
                repeater("west", 1)
            } else {
                DUST_X.into()
            };
            self.track((x, 7, z), state);
        }
    }
}

fn source_z(bit: u32) -> i32 {
    2 * bit as i32
}

type Literal = (u32, bool);

fn literals(p: Product) -> impl Iterator<Item = Literal> {
    (0..=NONZERO_RD)
        .filter(move |b| p.mask & (1 << b) != 0)
        .map(move |b| (b, p.value & (1 << b) != 0))
}

struct Rail {
    x: i32,
    start: i32,
    end: i32,
}

fn rails(board: &mut Board, terms: &BTreeSet<Product>) -> BTreeMap<Literal, Rail> {
    let used: BTreeSet<_> = terms.iter().flat_map(|&p| literals(p)).collect();
    let mut ends = [0; 32];
    let mut rails = BTreeMap::new();
    let mut x = 0;
    // Keep the frequently shared opcode and function fields to the west.
    // A dual-polarity pair must not straddle a repeater boundary.
    let order: Vec<_> = if used.contains(&(NONZERO_RD, true)) {
        (0..7)
            .chain(12..15)
            .chain(25..32)
            .chain([NONZERO_RD])
            .chain(7..12)
            .chain(15..25)
            .collect()
    } else {
        (0..7)
            .chain((7..12).flat_map(|b| [b, b + 13]))
            .chain(25..32)
            .chain(12..20)
            .collect()
    };
    for bit in order {
        let neg = used.contains(&(bit, false));
        let pos = used.contains(&(bit, true));
        if neg && x % 16 == 14 && pos {
            x += 2;
        }
        if neg && x % 16 == 0 && !pos {
            x += 2;
        }
        if pos {
            let sources = if bit == NONZERO_RD {
                7..12
            } else {
                bit..bit + 1
            };
            let start = source_z(sources.start) + 1;
            for b in sources {
                let z = source_z(b);
                assert_eq!(z_group(z + 1), z_group(start));
                board.put((x, 6, z + 1), torch("south"));
                ends[b as usize] = x;
            }
            rails.insert(
                (bit, true),
                Rail {
                    x,
                    start,
                    end: start,
                },
            );
            x += 2;
        }
        if neg {
            let z = source_z(bit);
            ends[bit as usize] = x - 2;
            board.track((x - 1, 6, z), repeater("west", 1));
            board.put((x, 6, z), "minecraft:purple_concrete");
            rails.insert(
                (bit, false),
                Rail {
                    x,
                    start: z,
                    end: z,
                },
            );
            x += 2;
        }
    }
    for (b, end) in ends.into_iter().enumerate() {
        board.input(b as u32, end);
    }
    rails
}

pub fn build(name: &str, pla: Pla) -> BuiltTile {
    let mut board = Board::default();
    let terms = pla.values().flatten().copied().collect::<BTreeSet<_>>();
    let mut rails = rails(&mut board, &terms);
    // Each product must lie downstream of all its literal sources.
    let mut rows: Vec<_> = terms
        .iter()
        .map(|&p| {
            let z = literals(p).map(|l| rails[&l].start | 1).max().unwrap();
            (z, p)
        })
        .collect();
    rows.sort_unstable();
    let mut next_z = 1;
    let mut products = BTreeMap::new();
    for (min_z, p) in rows {
        let z = next_z.max(min_z);
        next_z = z + 2;
        let mut xs = Vec::new();
        for l in literals(p) {
            let rail = rails.get_mut(&l).unwrap();
            rail.end = rail.end.max(z);
            board.put((rail.x + 1, 4, z), torch("east"));
            xs.push(rail.x + 1);
        }
        products.insert(p, (z, *xs.iter().min().unwrap(), *xs.iter().max().unwrap()));
    }
    for rail in rails.values() {
        for z in rail.start..=rail.end {
            let state = if boundary(z) && z != rail.start {
                repeater("north", 1)
            } else {
                DUST_Z.into()
            };
            board.track((rail.x, 5, z), state);
        }
    }

    // Pack whole buses at the earliest available odd X, preserving pitch.
    let mut first = BTreeMap::new();
    for (&(bus, b), terms) in &pla {
        for t in terms {
            let x = products[t].2 - 2 * b as i32;
            let start = first.entry(bus).or_insert(1);
            *start = x.max(*start);
        }
    }
    let mut order: Vec<_> = first.into_iter().map(|(bus, x)| (x, bus)).collect();
    order.sort_unstable();
    let mut outputs = BTreeMap::new();
    let mut lanes = Vec::new();
    let mut next_x = 1;
    for (min_x, bus) in order {
        next_x = next_x.max(min_x);
        let mut pins = Vec::new();
        for (_, terms) in pla.range((bus, 0)..=(bus, u32::MAX)) {
            let x = next_x;
            next_x += 2;
            let mut start = i32::MAX;
            let mut last = 0;
            for t in terms {
                let (z, _, end) = products.get_mut(t).unwrap();
                *end = (*end).max(x);
                board.put((x, 2, *z + 1), torch("south"));
                start = start.min(*z + 1);
                last = last.max(*z + 1);
            }
            lanes.push((x, start, last));
            pins.push(x);
        }
        outputs.insert(bus.to_string(), pins);
    }
    for (z, start, end) in products.into_values() {
        for x in start..=end {
            let state = if x % 16 == 0 {
                repeater("west", 1)
            } else {
                DUST_X.into()
            };
            board.track((x, 3, z), state);
        }
    }
    // Every path crosses the same number of X and Z groups, counting
    // the compensating delay at each edge. Use a second output repeater
    // on the early lanes where the required delay exceeds four.
    let last_group = (next_x - 2) / 16;
    let z_groups = z_group(next_z - 2);
    let pin_z = next_z;
    for (x, start, last) in lanes {
        let delay = 1 + last_group - x / 16;
        let extra = delay > 4;
        assert!(
            !extra || last < pin_z - 2,
            "no padding space x={x} last={last} pin_z={pin_z}"
        );
        for z in start..pin_z {
            let state = if boundary(z - 1) {
                repeater("north", 1)
            } else if extra && z == pin_z - 2 {
                repeater("north", delay - 4)
            } else {
                DUST_Z.into()
            };
            board.track((x, 1, z), state);
        }
        board.track((x, 1, pin_z), repeater("north", delay.min(4)));
    }
    let outputs = outputs
        .into_iter()
        .map(|(bus, xs)| (bus, xs.into_iter().map(|x| (x + X0, 1, pin_z)).collect()))
        .collect();
    let mut tile = BuiltTile {
        name: name.into(),
        blocks: board.0,
        inputs: BTreeMap::from([("instr".into(), (0..32).map(|i| (0, 7, i * 2)).collect())]),
        outputs,
        latency_gt: 2 * (7 + last_group + z_groups) as u32,
        dims: (next_x - 1 + X0, 8, pin_z + 1),
    };
    // Bake the zero-input fixed point so pasted schematics start with
    // correct connections and strengths even before the first update.
    let sim = tile.simulation();
    for (&(x, y, z), state) in &mut tile.blocks {
        let baked = sim
            .registry()
            .descriptor(sim.world().get(mc_tick::Pos::new(x, y, z)))
            .unwrap();
        assert_eq!(
            baked.split('[').next(),
            state.split('[').next(),
            "lost block at {x},{y},{z}"
        );
        *state = baked.to_owned();
    }
    tile
}
