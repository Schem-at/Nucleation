//! Physical 32-bit word memories. See DESIGN.md for the bus protocol.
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

const X: i32 = 112;
const Y: i32 = 10;
const Z: i32 = 64;
const STONE: &str = "minecraft:stone";
const GLASS: &str = "minecraft:glass";
const DUST: &str = "minecraft:redstone_wire[east=side,north=side,power=0,south=side,west=side]";
const LEVER: &str = "minecraft:lever[face=floor,facing=east,powered=false]";
const EAST: &str = "west"; // repeater blockstate names the input side
const SOUTH: &str = "north";
const NORTH: &str = "south";
const WEST: &str = "east";

fn storage(ram: bool, bit: bool) -> String {
    if ram {
        format!("minecraft:repeater[delay=1,facing=west,locked=true,powered={bit}]")
    } else {
        format!("minecraft:waxed_copper_bulb[lit={bit},powered=false]")
    }
}

const fn origin_x(ram: bool) -> i32 {
    if ram {
        0
    } else {
        14
    }
}

pub fn flash_point(ram: bool, word: usize, bit: usize) -> Point {
    assert!(word < DEFAULT_WORDS && bit < 32);
    (
        X - origin_x(ram) + 16 * (word / 64) as i32 + if ram { 1 } else { 2 },
        Y + 28 * (bit / 8) as i32 + 2 * (bit % 8) as i32,
        Z + 8 * (word % 64) as i32,
    )
}
fn flash(blocks: &mut Blocks, data: &[u32], ram: bool) {
    let off = storage(ram, false);
    let on = storage(ram, true);
    let mut words = 0;
    while words < DEFAULT_WORDS && blocks.contains_key(&flash_point(ram, words, 0)) {
        words += 1;
    }
    assert!(
        words > 0 && data.len() <= words,
        "image does not fit memory"
    );
    for w in 0..words {
        let v = data.get(w).copied().unwrap_or(0);
        for b in 0..32 {
            let state = blocks
                .get_mut(&flash_point(ram, w, b))
                .expect("missing cell");
            assert!(*state == off || *state == on, "unexpected storage block");
            state.clone_from(if v >> b & 1 == 1 { &on } else { &off });
        }
    }
}
pub fn flash_imem(blocks: &mut Blocks, data: &[u32]) {
    flash(blocks, data, false)
}
pub fn flash_dmem(blocks: &mut Blocks, data: &[u32]) {
    flash(blocks, data, true)
}
pub fn build_imem(words: usize) -> BuiltTile {
    Layout::build(words, false)
}
pub fn build_dmem(words: usize) -> BuiltTile {
    Layout::build(words, true)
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
    ram: bool,
}
impl Layout {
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
        let x = x - origin_x(self.ram);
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
        self.tile
            .inputs
            .entry(name.into())
            .or_default()
            .push((p.0 - origin_x(self.ram), p.1, p.2));
        self.on(p, LEVER, STONE);
    }

    // All input towers start with four redstone ticks of horizontal delay.
    fn tower(&mut self, name: &str, x: i32, z: i32, top: i32) {
        self.net = Net::Input(x);
        self.input(name, (x, 1, 0));
        for i in 1..z {
            if [1, 1 + (z - 2) / 3, 1 + 2 * (z - 2) / 3, z - 1].contains(&i) {
                self.buf((x, 1, i), SOUTH);
            } else {
                self.wire((x, 1, i));
            }
        }
        let row = name == "addr" && z == 50;
        let base = Y - if row { 2 } else { 6 };
        for y in 1..=base {
            if y % 2 == 1 {
                self.put((x, y, z), STONE)
            } else {
                self.torch((x, y, z), y % 4 == 2)
            }
        }
        // After the first tap, alternate between two glass risers.
        // Every 14 vertical steps a horizontal repeater refreshes the
        // signal. Return to the tap side once per 28-block deck.
        let at = |u, h| {
            if row {
                (x, h, z - u)
            } else if name == "we_mask" {
                (x, h, z + u)
            } else {
                (x - u, h, z)
            }
        };
        for h in base + 2..=top {
            let phase = (h - base) % 28;
            let near = at(h % 2, h);
            let far = at(4 - h % 2, h);
            if phase <= 7 || phase >= 21 {
                self.on(near, DUST, if h == base + 2 { STONE } else { GLASS });
            }
            if (7..=21).contains(&phase) {
                self.on(far, DUST, GLASS);
            }
            if phase == 7 || phase == 21 {
                let dirs = if row {
                    [NORTH, SOUTH]
                } else if name == "we_mask" {
                    [SOUTH, NORTH]
                } else {
                    [WEST, EAST]
                };
                self.buf(at(2, h), dirs[usize::from(phase == 21)]);
            }
        }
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
    fn row_decoder(&mut self, y: i32) {
        for b in 0..6 {
            let x = 14 + 2 * b;
            self.net = Net::Input(x);
            for z in 51..Z + 8 * (self.rows - 1) + 5 {
                let delta = z - Z - 1;
                if delta >= 0 && delta % 8 < 4 {
                    if delta % 8 == 0 {
                        self.tap((x, y - 2, z), false, Some((delta / 8) >> b & 1 != 0))
                    }
                } else if z == 51 || z == 61 {
                    self.rep((x, y - 2, z), SOUTH, if z == 51 { 3 } else { 4 }, false)
                } else if z > 61 && (z - 61) % 16 == 0 {
                    self.buf((x, y - 2, z), SOUTH)
                } else {
                    self.wire((x, y - 2, z))
                }
            }
        }
        for r in 0..self.rows {
            let z = Z + 8 * r + 4;
            self.net = Net::Row(z, y - 4);
            for x in 14..=X + 16 * (self.cols - 1) + 3 {
                if [25, 40, 55, 70, 85].contains(&x) || x >= 100 && x % 16 == 4 {
                    self.buf((x, y - 4, z), EAST)
                } else {
                    self.wire((x, y - 4, z))
                }
            }
        }
    }

    fn column_decoder(&mut self, y: i32, byte: i32) {
        for b in 0..if self.ram { 8 } else { 5 } {
            let z = 26 + 2 * b;
            let tx = if b < 5 { 34 - 2 * b } else { 22 - 2 * b };
            self.net = Net::Input(if b == 7 { 2 + 2 * byte } else { tx });
            let start = if b == 7 {
                let x = 2 + 2 * byte;
                self.buf((x, y - 6, 41), NORTH);
                x
            } else {
                self.rep((tx + 1, y - 6, z), EAST, if b < 5 { 3 } else { 1 }, false);
                tx + 2
            };
            for x in start..=X + 16 * (self.cols - 1) + 6 {
                let d = x - X + 5;
                if d >= 0 && d % 8 < 4 {
                    if d % 8 == 0 {
                        let write = d % 16 == 0;
                        let invert = if b < 5 {
                            Some((d / 16) >> (4 - b) & 1 != 0)
                        } else {
                            write.then_some(true)
                        };
                        self.tap(
                            (x, y - 6, z),
                            true,
                            if self.ram || !write { invert } else { None },
                        );
                    }
                } else if x == 14
                    || (26..=90).contains(&x) && (x - 26) % 16 == 0
                    || x >= X - 7 && (x - X + 7) % 16 == 0
                {
                    self.buf((x, y - 6, z), EAST)
                } else {
                    self.wire((x, y - 6, z))
                }
            }
        }
        for c in 0..self.cols {
            for write in [true, false] {
                if write && !self.ram {
                    continue;
                }
                let x = X + 16 * c + if write { -2 } else { 6 };
                self.net = Net::Column(x, y - 8);
                let end = if write { 40 } else { 34 };
                for z in 26..=end {
                    if write && z == 33 {
                        self.buf((x, y - 8, z), SOUTH)
                    } else {
                        self.wire((x, y - 8, z))
                    }
                }
                self.rep((x, y - 8, end + 1), SOUTH, 1, write);
                self.put((x, y - 8, end + 2), STONE);
                self.wall((x, y - 8, end + 3), "south", !write);
                for z in end + 4..=Z + 8 * (self.rows - 1) + 2 {
                    if z == 48 || z >= 60 && (z - 60) % 16 == 0 {
                        self.buf((x, y - 8, z), SOUTH)
                    } else {
                        self.wire((x, y - 8, z))
                    }
                }
            }
        }
    }

    // A column select is inverted three times to meet the row mismatch
    // repeater. Two more inversions drive the bottom of a glass riser.
    fn inhibit(&mut self, x: i32, y: i32, z: i32, write: bool) {
        self.net = Net::Inhibit((x, y, z));
        let dx = if write { -1 } else { 1 };
        let a = x + 2 * dx;
        self.wall((a, y - 9, z), if write { "east" } else { "west" }, true);
        self.rep((x + dx, y - 9, z), if write { EAST } else { WEST }, 1, true);
        self.put((x, y - 9, z), STONE);
        self.torch((x, y - 8, z), false);
        self.put((x, y - 7, z), STONE);
        self.torch((x, y - 6, z), true);
        self.buf((x, y - 5, z + 1), NORTH);
        self.put((x, y - 5, z), STONE);
        self.torch((x, y - 4, z), false);
        self.put((x, y - 3, z), STONE);
        self.torch((x, y - 2, z), true);
        for i in 0..15 {
            self.on(
                (x, y + i, z + i % 2),
                DUST,
                if i == 0 { STONE } else { GLASS },
            );
            if i % 2 == 0 {
                self.rep((x, y + i, z - 1), NORTH, 1, true)
            }
        }
    }
    fn cell(&mut self, x: i32, y: i32, z: i32) {
        if self.ram {
            self.inhibit(x + 1, y, z + 2, true)
        }
        self.inhibit(x + 3, y, z + 2, false);
        for b in 0..8 {
            let h = y + 2 * b;
            if self.ram {
                self.buf((x, h, z), EAST);
                self.on((x + 1, h, z), &storage(true, false), STONE);
                self.buf((x + 2, h, z), EAST);
            } else {
                self.put((x + 2, h, z), &storage(false, false))
            }
            self.on(
                (x + 3, h, z),
                "minecraft:comparator[facing=west,mode=subtract,powered=false]",
                STONE,
            );
            self.buf((x + 4, h, z), EAST);
        }
    }

    // Three one-block rises per eight-block module. With stacked dust
    // the lower end of each step needs a transparent ceiling.
    fn adapter(&mut self, x: i32, mut y: i32, z: i32, byte: i32, out: bool) {
        let rise = if out { 3 - byte } else { byte };
        let modules = 12;
        for m in 0..modules {
            let xx = x + 8 * m;
            let delay = 1 + i32::from(m < 2 * rise);
            self.rep((xx, y, z), EAST, delay, false);
            for i in 1..8 {
                let slope = m < 4 * rise && i <= 6;
                if slope && i % 2 == 0 {
                    y += 1;
                }
                self.on(
                    (xx + i, y, z),
                    DUST,
                    if slope && i % 2 == 1 { GLASS } else { STONE },
                );
            }
        }
        if out {
            let p = (x + 8 * modules, y, z);
            self.buf(p, EAST);
            self.tile.outputs.entry("rdata".into()).or_default().push((
                p.0 - origin_x(self.ram),
                p.1,
                p.2,
            ));
        }
    }
    fn buses(&mut self, y: i32, b: i32) {
        let h = y + 2 * (b % 8);
        let last_x = X + 16 * (self.cols - 1);
        let last_z = Z + 8 * (self.rows - 1);
        if self.ram {
            self.net = Net::Data(b);
            let input_y = Y + 2 * b;
            self.input("wdata", (0, input_y, 10));
            self.adapter(1, input_y, 10, b / 8, false);
            for x in 97..last_x {
                if (x - X + 7) % 16 == 0 {
                    self.buf((x, h, 10), EAST)
                } else {
                    self.wire((x, h, 10))
                }
            }
        }
        for c in 0..self.cols {
            let x = X + 16 * c;
            if self.ram {
                self.net = Net::Data(b);
                for z in 11..=last_z {
                    if (z - 11) % 16 == 0 {
                        self.buf((x - 1, h, z), SOUTH)
                    } else {
                        self.wire((x - 1, h, z))
                    }
                }
            }
            self.net = Net::Read(b);
            for z in Z..=last_z + 5 {
                if z == last_z + 5 || (z - Z) % 16 == 12 {
                    self.buf((x + 5, h, z), SOUTH)
                } else {
                    self.wire((x + 5, h, z))
                }
            }
        }
        for x in X + 5..=last_x + 9 {
            if (x - X) % 16 == 9 {
                self.buf((x, h, last_z + 6), EAST)
            } else {
                self.wire((x, h, last_z + 6))
            }
        }
        self.adapter(last_x + 10, h, last_z + 6, b / 8, true);
    }
    fn build(words: usize, ram: bool) -> BuiltTile {
        assert!((1..=DEFAULT_WORDS).contains(&words));
        let rows = words.min(64) as i32;
        let cols = words.div_ceil(64) as i32;
        let mut l = Self {
            rows,
            cols,
            ram,
            labels: Default::default(),
            net: Net::Input(0),
            tile: BuiltTile {
                name: format!("{}_{}", if ram { "dmem" } else { "imem" }, words),
                blocks: Blocks::new(),
                inputs: BTreeMap::new(),
                outputs: BTreeMap::new(),
                latency_gt: 2 * (48 + cols + rows / 2) as u32,
                dims: (0, 0, 0),
            },
        };
        for b in 0..11 {
            let (x, z, offset) = if b < 6 {
                (14 + 2 * b, 50, 2)
            } else {
                (26 + 2 * (b - 6), 34 - 2 * (b - 6), 6)
            };
            l.tower("addr", x, z, Y + 84 - offset);
        }
        if ram {
            l.tower("clk", 12, 36, Y + 84 - 6);
            l.tower("we", 10, 38, Y + 84 - 6);
            for j in 0..4 {
                l.tower("we_mask", 2 + 2 * j, 42, Y + 28 * j - 6)
            }
        }
        for j in 0..4 {
            let y = Y + 28 * j;
            l.row_decoder(y);
            l.column_decoder(y, j);
            for w in 0..words as i32 {
                l.cell(X + 16 * (w / 64), y, Z + 8 * (w % 64));
            }
            for b in 0..8 {
                l.buses(y, 8 * j + b)
            }
        }
        l.check_dust();
        l.tile
    }
}
