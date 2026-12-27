//! Lower the folded NAND planes to physical blocks, top to bottom.
//! Coordinates in the plans omit the one-block offsets of wall torches.
use super::{BuiltTile, Point};
use std::collections::BTreeMap;

const X: &str = "minecraft:redstone_wire[east=side,north=none,power=0,south=none,west=side]";
const Z: &str = "minecraft:redstone_wire[east=none,north=side,power=0,south=side,west=none]";

pub struct Rail {
    name: &'static str,
    lane: i32,
    sources: &'static str,
    repeaters: &'static [(i32, i32)],
    inversions: &'static [i32],
    output: Option<&'static str>,
}

/// Each rail is the NAND of its whitespace-separated sources in the preceding
/// plane. A repeater pair gives the distance coordinate and signed delay in
/// redstone ticks. Positive drives east or south, negative west or north.
pub const fn rail(
    name: &'static str,
    lane: i32,
    sources: &'static str,
    repeaters: &'static [(i32, i32)],
) -> Rail {
    Rail {
        name,
        lane,
        sources,
        repeaters,
        inversions: &[],
        output: None,
    }
}

impl Rail {
    pub const fn invert(mut self, at: &'static [i32]) -> Self {
        self.inversions = at;
        self
    }

    /// Pins of a bus appear in LSB-first order in the plan.
    pub const fn pin(mut self, bus: &'static str) -> Self {
        self.output = Some(bus);
        self
    }

    // Follow every driver up to this tap. Dust costs zero. Check that all
    // paths reach it simultaneously, including paths entering from opposite ends.
    fn arrival(&self, drivers: &[(i32, u32)], tap: i32) -> u32 {
        let mut times = drivers.iter().map(|&(from, start)| {
            let path = from.min(tap)..=from.max(tap);
            let mut t = start;
            for &(i, d) in self.repeaters {
                if path.contains(&i) {
                    assert_eq!(
                        d.signum(),
                        (tap - from).signum(),
                        "reversed repeater on {}",
                        self.name
                    );
                    t += d.unsigned_abs();
                }
            }
            t + self.inversions.iter().filter(|i| path.contains(i)).count() as u32
        });
        let first = times.next().unwrap();
        for t in times {
            assert_eq!(first, t, "skew at {} tap {tap}", self.name);
        }
        first
    }
}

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
    fn put(&mut self, p: Point, state: impl Into<String>) {
        assert!(
            self.0.insert(p, state.into()).is_none(),
            "collision at {p:?}"
        );
    }

    fn track(&mut self, plane: Plane, rail: &Rail, start: i32, end: i32) {
        let floor = [
            "minecraft:cyan_concrete",
            "minecraft:light_blue_concrete",
            "minecraft:lime_concrete",
            "minecraft:orange_concrete",
        ][plane.index % 4];
        let mut cells = BTreeMap::new();
        for &(i, d) in rail.repeaters {
            let from = match (plane.along_x(), d > 0) {
                (true, true) => "west",
                (true, false) => "east",
                (false, true) => "north",
                (false, false) => "south",
            };
            assert!(cells.insert(i, repeater(from, d.abs())).is_none());
        }
        for &i in rail.inversions {
            assert!(!plane.along_x());
            assert!(cells
                .insert(i, "minecraft:purple_concrete".into())
                .is_none());
            assert!(cells.insert(i + 1, torch("south")).is_none());
        }
        let dust = if plane.along_x() { X } else { Z };
        for i in start..=end {
            let (x, y, z) = plane.point(rail.lane, i);
            if !rail.inversions.iter().any(|&a| i == a || i == a + 1) {
                self.put((x, y - 1, z), floor);
            }
            self.put((x, y, z), cells.remove(&i).unwrap_or_else(|| dust.into()));
        }
        assert!(cells.is_empty(), "gate outside {}", rail.name);
    }
}

#[derive(Clone, Copy)]
struct Plane {
    index: usize,
    y: i32,
}

impl Plane {
    fn along_x(self) -> bool {
        self.index % 2 == 1
    }
    fn dz(self) -> i32 {
        i32::from(matches!(self.index % 4, 2 | 3))
    }

    // Attach successive torches on the east, south, west and north sides
    // of the dust supports. The fourth turn restores the original grid.
    fn point(self, lane: i32, i: i32) -> Point {
        let (x, z) = if self.along_x() { (i, lane) } else { (lane, i) };
        let dx = i32::from(matches!(self.index % 4, 1 | 2));
        (x + dx, self.y, z + self.dz())
    }
}

pub fn build(name: &str, plan: &[&[Rail]], depth: i32) -> BuiltTile {
    let mut board = Board::default();
    let height = 2 * plan.len() as i32;
    let mut inputs = Vec::new();
    let mut outputs: BTreeMap<String, Vec<Point>> = BTreeMap::new();
    let mut arrivals = BTreeMap::new();
    let mut latency = None;
    for (index, rails) in plan.iter().enumerate() {
        let plane = Plane {
            index,
            y: height - 1 - 2 * index as i32,
        };
        let mut next = BTreeMap::new();
        for rail in *rails {
            let point = |i| plane.point(rail.lane, i);
            let mut drivers = Vec::new();
            if index == 0 {
                inputs.push(point(0));
                drivers.push((0, 0));
            }
            for source in rail.sources.split_whitespace() {
                let (i, t) = arrivals[&(source, rail.lane)];
                let (x, y, z) = point(i);
                board.put(
                    (x, y + 1, z),
                    torch(["north", "east", "south", "west"][index % 4]),
                );
                drivers.push((i, t + 1));
            }
            let mut taps = Vec::new();
            if let Some(bus) = rail.output {
                assert!(!plane.along_x());
                let pin = depth - 1 - plane.dz();
                outputs.entry(bus.into()).or_default().push(point(pin));
                let t = rail.arrival(&drivers, pin);
                assert_eq!(*latency.get_or_insert(t), t, "skew on {bus}");
                taps.push(pin);
            }
            if let Some(below) = plan.get(index + 1) {
                for target in *below {
                    if target.sources.split_whitespace().any(|n| n == rail.name) {
                        let t = rail.arrival(&drivers, target.lane);
                        assert!(next
                            .insert((rail.name, target.lane), (rail.lane, t))
                            .is_none());
                        taps.push(target.lane);
                    }
                }
            }
            assert!(!taps.is_empty(), "unused rail {}", rail.name);
            taps.extend(drivers.iter().map(|d| d.0));
            board.track(
                plane,
                rail,
                *taps.iter().min().unwrap(),
                *taps.iter().max().unwrap(),
            );
        }
        arrivals = next;
    }
    let width = board.0.keys().map(|p| p.0).max().unwrap() + 1;
    let mut tile = BuiltTile {
        name: name.into(),
        blocks: board.0,
        inputs: BTreeMap::from([("instr".into(), inputs)]),
        outputs,
        latency_gt: 2 * latency.unwrap(),
        dims: (width, height, depth),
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
