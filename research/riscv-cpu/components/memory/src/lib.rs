//! Physical 32-bit word memories. See DESIGN.md for the bus protocol.
mod ram;
mod rom;
use std::{collections::BTreeMap, path::Path};

pub type Point = (i32, i32, i32);
pub type Blocks = BTreeMap<Point, String>;
pub const DEFAULT_WORDS: usize = 2048;

#[derive(Clone, Debug)]
pub struct PortPin {
    pub pos: Point,
    pub facing: &'static str,
}
pub struct BuiltTile {
    pub name: String,
    pub blocks: Blocks,
    pub inputs: BTreeMap<String, Vec<Point>>,
    pub outputs: BTreeMap<String, Vec<Point>>,
    pub latency_gt: u32,
    pub dims: Point,
}

impl BuiltTile {
    pub fn export_schem(&self, path: impl AsRef<Path>) -> Result<(), Box<dyn std::error::Error>> {
        let mut s = nucleation::UniversalSchematic::new(self.name.clone());
        s.metadata.mc_version = Some(3955);
        let mut ids = BTreeMap::new();
        let mut names = Vec::new();
        let mut indices = Vec::new();
        for state in self.blocks.values() {
            indices.push(*ids.entry(state).or_insert_with(|| {
                names.push(state.as_str());
                names.len() as u32 - 1
            }));
        }
        s.set_blocks_indexed(
            &self.blocks.keys().copied().collect::<Vec<_>>(),
            &indices,
            &names,
        )?;
        std::fs::write(path, nucleation::formats::schematic::to_schematic(&s)?)?;
        Ok(())
    }
}

const STONE: &str = "minecraft:stone";
const GLASS: &str = "minecraft:glass";
const DUST: &str = "minecraft:redstone_wire[east=side,north=side,power=0,south=side,west=side]";
const LEVER: &str = "minecraft:lever[face=floor,facing=east,powered=false]";
const EAST: &str = "west"; // repeater blockstate names the input side
const SOUTH: &str = "north";
const NORTH: &str = "south";
const WEST: &str = "east";

/// Position of a word bit. A zero ROM bit leaves this site empty.
pub fn flash_point(ram: bool, word: usize, bit: usize) -> Point {
    assert!(word < DEFAULT_WORDS && bit < 32);
    if ram {
        ram::point(word, bit)
    } else {
        rom::point(word, bit)
    }
}

/// Replace a complete instruction image, clearing unused words.
pub fn flash_imem(blocks: &mut Blocks, data: &[u32]) {
    rom::flash(blocks, data)
}
/// Initialize all locked RAM repeaters. Clear words beyond the image.
pub fn flash_dmem(blocks: &mut Blocks, data: &[u32]) {
    ram::flash(blocks, data)
}
pub fn build_imem(words: usize) -> BuiltTile {
    rom::build(words)
}
pub fn build_dmem(words: usize) -> BuiltTile {
    ram::build(words)
}

// Logical ownership survives turns, risers and repeaters. Check every
// horizontal contact and every unshielded stair against these labels.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum Net {
    Input(i32),
    Row(i32, i32),
    Column(i32, i32),
    Inhibit(Point),
    Data(i32),
    Read(i32),
}

struct Layout {
    labels: std::collections::HashMap<Point, Net>,
    net: Net,
    tile: BuiltTile,
    rows: i32,
    cols: i32,
}
impl Layout {
    fn new(kind: &str, words: usize, rows: i32, cols: i32, latency_rt: i32) -> Self {
        Self {
            rows,
            cols,
            labels: Default::default(),
            net: Net::Input(0),
            tile: BuiltTile {
                name: format!("{kind}_{words}"),
                blocks: Blocks::new(),
                inputs: BTreeMap::new(),
                outputs: BTreeMap::new(),
                latency_gt: 2 * latency_rt as u32,
                dims: (0, 0, 0),
            },
        }
    }

    fn check_dust(&self) {
        for (&(x, y, z), net) in &self.labels {
            for (dx, dz) in [(1, 0), (0, 1), (-1, 0), (0, -1)] {
                for dy in 0..=1 {
                    let other = (x + dx, y + dy, z + dz);
                    if let Some(label) = self.labels.get(&other) {
                        if dy == 1
                            && self
                                .tile
                                .blocks
                                .get(&(x, y + 1, z))
                                .is_some_and(|s| s == STONE)
                        {
                            continue;
                        }
                        assert_eq!(net, label, "dust short at ({x},{y},{z}) to {other:?}");
                    }
                }
            }
        }
    }
    fn put(&mut self, (x, y, z): Point, s: &str) {
        if s == DUST {
            self.labels.insert((x, y, z), self.net);
        }
        let d = &mut self.tile.dims;
        d.0 = d.0.max(x + 1);
        d.1 = d.1.max(y + 1);
        d.2 = d.2.max(z + 1);
        assert!(x >= 0 && y >= 0 && z >= 0);
        if let Some(prev) = self.tile.blocks.insert((x, y, z), s.into()) {
            panic!("collision at {x},{y},{z}: {prev} vs {s}");
        }
    }
    fn on(&mut self, (x, y, z): Point, s: &str, floor: &str) {
        self.put((x, y - 1, z), floor);
        self.put((x, y, z), s);
    }
    fn wire(&mut self, p: Point) {
        self.on(p, DUST, STONE)
    }
    fn rep(&mut self, p: Point, dir: &str, delay: i32, on: bool) {
        self.on(
            p,
            &format!("minecraft:repeater[delay={delay},facing={dir},locked=false,powered={on}]"),
            STONE,
        )
    }
    fn buf(&mut self, p: Point, dir: &str) {
        self.rep(p, dir, 1, false)
    }
    fn torch(&mut self, p: Point, lit: bool) {
        self.put(p, &format!("minecraft:redstone_torch[lit={lit}]"));
    }
    fn wall(&mut self, p: Point, face: &str, lit: bool) {
        self.put(
            p,
            &format!("minecraft:redstone_wall_torch[facing={face},lit={lit}]"),
        );
    }
    fn input(&mut self, name: &str, p: Point) {
        self.tile.inputs.entry(name.into()).or_default().push(p);
        self.on(p, LEVER, STONE);
    }

    // A rail rises two dust cells over its own literal gate. Its output
    // steps down onto the perpendicular, wired-OR mismatch collector.
    fn tap(&mut self, p: Point, along_x: bool, invert: Option<bool>) {
        let (x, y, z) = p;
        let at = |i, h| {
            if along_x {
                (x + i, y + h, z)
            } else {
                (x, y + h, z + i)
            }
        };
        self.wire(p);
        if let Some(inv) = invert {
            if inv {
                self.wall(at(1, -1), if along_x { "east" } else { "south" }, true)
            } else {
                self.buf(at(1, -1), if along_x { EAST } else { SOUTH })
            }
            self.on(at(1, 1), DUST, GLASS);
            self.wire(at(2, 1));
            let rail = self.net;
            self.net = if along_x {
                Net::Column(x + 3, y - 2)
            } else {
                Net::Row(z + 3, y - 2)
            };
            self.wire(at(2, -1));
            self.net = rail;
            self.on(at(3, 0), DUST, GLASS);
        } else {
            for i in 1..=3 {
                self.wire(at(i, 0))
            }
        }
    }
}
