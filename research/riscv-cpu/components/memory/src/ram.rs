//! Mirrored column pairs with separate read and write planes.
use super::*;
const X: i32 = 50;
const Y: i32 = 14;
const Z: i32 = 36;

pub(super) fn point(word: usize, bit: usize) -> Point {
    let c = (word / 64) as i32;
    (
        X + 6 * c + if c % 2 == 0 { 2 } else { 4 },
        Y + 32 * (bit / 8) as i32 + 2 * (bit % 8) as i32,
        row((word % 64) as i32),
    )
}

fn latch(dir: &str, bit: bool) -> String {
    format!("minecraft:repeater[delay=1,facing={dir},locked=true,powered={bit}]")
}

pub(super) fn flash(blocks: &mut Blocks, data: &[u32]) {
    let words = (0..DEFAULT_WORDS)
        .take_while(|&w| blocks.contains_key(&point(w, 0)))
        .count();
    assert!(words > 0 && data.len() <= words, "image does not fit RAM");
    let states = [EAST, WEST].map(|d| [latch(d, false), latch(d, true)]);
    for w in 0..words {
        let pair = &states[w / 64 % 2];
        let v = data.get(w).copied().unwrap_or(0);
        for b in 0..32 {
            let cell = blocks.get_mut(&point(w, b)).expect("missing RAM latch");
            assert!(pair.contains(cell), "unexpected RAM block");
            cell.clone_from(&pair[((v >> b) & 1) as usize]);
        }
    }
}

fn row(r: i32) -> i32 {
    Z + 4 * r + r / 3
}
pub(super) fn build(n: usize) -> BuiltTile {
    assert!((1..=DEFAULT_WORDS).contains(&n));
    let rows = n.min(64) as i32;
    let cols = n.div_ceil(64) as i32;
    let mut l = Layout::new(
        "dmem",
        n,
        rows,
        cols,
        42 + ((cols + 1) / 2).max(4) + (rows - 1) / 3,
    );
    for b in 0..11 {
        let x = 14 + 2 * b;
        l.feed("addr", x, if b < 6 { 30 } else { 38 - x }, 3);
    }
    l.feed("clk", 12, 14, 3);
    l.feed("we", 10, 16, 3);
    for j in 0..4 {
        l.feed("we_mask", 2 * j, 20, j)
    }
    for j in 0..4 {
        let y = 32 * j;
        l.lines(y);
        l.columns(y, false);
        l.columns(y, true);
        for w in 0..n as i32 {
            let c = w / 64;
            l.word(X + c * 6, y, row(w % 64), c % 2 == 1);
        }
        for b in 0..8 {
            l.lanes(8 * j + b);
        }
    }
    l.check_dust();
    l.tile
}

impl Layout {
    // Alternating glass risers reach two taps per deck. Each 32-block rise costs four repeater ticks.
    fn feed(&mut self, name: &str, x: i32, z: i32, top: i32) {
        self.net = Net::Input(x);
        self.input(name, (x, 1, 0));
        for k in 1..z {
            if k == z - 1 || k == z / 2 {
                self.buf((x, 1, k), SOUTH)
            } else {
                self.wire((x, 1, k))
            }
        }
        let row = z == 30;
        let base = if row { 12 } else { 4 };
        for y in 1..=base {
            if y % 2 == 1 {
                self.put((x, y, z), STONE)
            } else {
                self.torch((x, y, z), y % 4 == 2)
            }
        }
        let pos = |u, h| {
            if row {
                (x, base + h, z - u)
            } else if name == "we_mask" {
                (x, base + h, z + u)
            } else {
                (x - u, base + h, z)
            }
        };
        for h in 2..=32 * top + if row { 0 } else { 4 } {
            let phase = h % 16;
            if !(6..13).contains(&phase) {
                self.on(pos(h % 2, h), DUST, if h == 2 { STONE } else { GLASS });
            }
            if (5..=13).contains(&phase) {
                self.on(pos(4 - h % 2, h), DUST, GLASS);
            }
            if phase == 5 || phase == 13 {
                let dirs = if row {
                    [NORTH, SOUTH]
                } else if name == "we_mask" {
                    [SOUTH, NORTH]
                } else {
                    [WEST, EAST]
                };
                self.buf(pos(2, h), dirs[usize::from(phase == 13)]);
            }
        }
    }
    // A rail steps over three literal gates between refreshers.
    fn lines(&mut self, y: i32) {
        for b in 0..6 {
            let x = 14 + 2 * b;
            self.net = Net::Input(x);
            for z in 31..=Z {
                if z == 31 {
                    self.rep((x, y + 12, z), SOUTH, 2, false)
                } else if z == Z {
                    self.buf((x, y + 12, z), SOUTH)
                } else {
                    self.wire((x, y + 12, z))
                }
            }
            for r in 0..self.rows {
                let z = row(r);
                if r > 0 && r % 3 == 0 {
                    self.buf((x, y + 12, z), SOUTH)
                }
                self.tap((x, y + 12, z + 1), false, Some(r >> b & 1 != 0));
            }
        }
        for r in 0..self.rows {
            let z = row(r) + 4;
            self.net = Net::Row(z, y + 10);
            for x in 14..=X + 6 * (self.cols - 1) + 4 {
                if x == 25 || x == 40 || x >= 49 && (x - 49) % 12 == 0 {
                    self.buf((x, y + 10, z), EAST)
                } else {
                    self.wire((x, y + 10, z))
                }
            }
        }
    }
    // Upper and lower planes trade read/write roles in alternate columns. Delay the upper taps to compensate for two fewer vertical inverters.
    fn columns(&mut self, y: i32, upper: bool) {
        let h = y + if upper { 8 } else { 4 };
        let first = X + if upper { 6 } else { 0 };
        for b in 0..8 {
            let z = 4 + 2 * b;
            let tx = match b {
                0..=4 => 38 - z,
                5 => 12,
                6 => 10,
                _ => y / 16,
            };
            self.net = Net::Input(tx);
            let delay = match (upper, b < 5) {
                (true, true) => 4,
                (true, false) | (false, true) => 2,
                _ => 1,
            };
            let start = if b == 7 {
                self.rep((tx, h, z + 1), NORTH, delay, false);
                tx
            } else {
                self.rep((tx + 1, h, z), EAST, delay, false);
                tx + 2
            };
            for x in start..first - 3 {
                if (b >= 5 && (x == 14 || x == 30))
                    || (b < 5 && x == 36)
                    || x == first - 4
                    || (b >= 5 && upper && x == 46)
                {
                    self.buf((x, h, z), EAST)
                } else {
                    self.wire((x, h, z))
                }
            }
            for c in 0..self.cols {
                let x = first + 6 * c;
                let write = (c % 2 == 1) == upper;
                if c > 0 {
                    self.wire((x - 5, h, z));
                    if c % 2 == 0 {
                        self.buf((x - 4, h, z), EAST)
                    } else {
                        self.wire((x - 4, h, z))
                    }
                }
                let inv = if b < 5 {
                    Some(c >> (4 - b) & 1 != 0)
                } else {
                    write.then_some(true)
                };
                self.tap((x - 3, h, z), true, inv);
            }
        }
        for c in 0..self.cols {
            let x = first + 6 * c;
            let write = (c % 2 == 1) == upper;
            self.net = Net::Column(x, h - 2);
            for z in 4..=row(self.rows - 1) + 2 {
                if (if write { z == 11 || z == 19 } else { z == 17 })
                    || z == 33
                    || z >= 48 && (z - 48) % 13 == 0
                {
                    self.on(
                        (x, h - 2, z),
                        if write && z >= 19 {
                            "minecraft:repeater[delay=1,facing=north,locked=false,powered=true]"
                        } else {
                            "minecraft:repeater[delay=1,facing=north,locked=false,powered=false]"
                        },
                        if upper && z < 20 { GLASS } else { STONE },
                    );
                } else {
                    self.on(
                        (x, h - 2, z),
                        DUST,
                        if upper && z < 20 { GLASS } else { STONE },
                    )
                }
            }
        }
    }
    // Pre-power the inhibit chain so placement never opens a flashed latch.
    fn riser(&mut self, x: i32, y: i32, z: i32, right: bool) {
        self.net = Net::Inhibit((x, y, z));
        let h = y + if right { 5 } else { 1 };
        self.rep(
            (x + if right { 1 } else { -1 }, h, z),
            if right { WEST } else { EAST },
            1,
            true,
        );
        for k in h..=y + 12 {
            if k % 2 == 1 {
                self.put((x, k, z), STONE)
            } else {
                self.torch((x, k, z), k % 4 == 0)
            }
        }
        self.buf((x, y + 9, z + 1), NORTH);
        for i in 0..15 {
            self.on(
                (x, y + 14 + i, z + i % 2),
                DUST,
                if i == 0 { STONE } else { GLASS },
            );
            if i % 2 == 0 {
                self.rep((x, y + 14 + i, z - 1), NORTH, 1, true)
            }
        }
    }
    // A target redirects the write line. The latch powers a solid block, the subtract comparator reads it and drives the read line through a second block.
    fn word(&mut self, x: i32, y: i32, z: i32, mirror: bool) {
        self.riser(x + 2, y, z + 2, false);
        self.riser(x + 4, y, z + 2, true);
        for i in 0..8 {
            let p = |u| (x + if mirror { 6 - u } else { u }, y + 14 + 2 * i, z);
            let dir = if mirror { WEST } else { EAST };
            self.put(p(1), "minecraft:target[power=0]");
            self.on(p(2), &latch(dir, false), STONE);
            self.put(p(3), STONE);
            self.on(
                p(4),
                &format!("minecraft:comparator[facing={dir},mode=subtract,powered=false]"),
                STONE,
            );
            self.put(p(5), STONE);
        }
    }
    // Fold the bus back west. Twelve dust positions per module allow up to six vertical steps.
    fn ramp(&mut self, mut x: i32, mut h: i32, z: i32, rise: i32) -> Point {
        for m in 0..8 {
            self.rep(
                (x, h, z),
                WEST,
                1 + rise / 2 + i32::from(m < 4 && rise % 2 == 1),
                false,
            );
            for k in 0..12 {
                x -= 1;
                let step = m * 6 + k / 2 < 16 * rise;
                if step && k % 2 == 1 {
                    h += 1;
                }
                self.on(
                    (x, h, z),
                    DUST,
                    if step && k % 2 == 0 { GLASS } else { STONE },
                );
            }
            x -= 1;
        }
        self.buf((x, h, z), WEST);
        (x, h, z)
    }
    fn lanes(&mut self, b: i32) {
        let h = Y + 2 * b + 16 * (b / 8);
        let z = row(self.rows - 1);
        self.net = Net::Data(b);
        self.input("wdata", (137, Y + 2 * b, 0));
        self.ramp(136, Y + 2 * b, 0, b / 8);
        for k in 0..=2 {
            self.wire((31, h, k))
        }
        let last_x = X + 12 * (self.cols / 2);
        for x in 32..=last_x {
            if x == 36 || x >= 48 && (x - 48) % 12 == 0 {
                self.buf((x, h, 2), EAST)
            } else {
                self.wire((x, h, 2))
            }
        }
        for x in (X..=last_x).step_by(12) {
            for k in 3..=z {
                if k == 3 || k == 19 || k >= 35 && (k - 35) % 13 == 0 {
                    self.buf((x, h, k), SOUTH)
                } else {
                    self.wire((x, h, k))
                }
            }
        }
        self.net = Net::Read(b);
        let last = X + 6 + 12 * ((self.cols - 1) / 2);
        for x in (X + 6..=last).step_by(12) {
            for k in Z..=z + 4 {
                if k == z + 4 || (k <= z && (k - Z) % 13 == 11) {
                    self.buf((x, h, k), SOUTH)
                } else {
                    self.wire((x, h, k))
                }
            }
        }
        let end = (last + 6).max(106);
        for x in X + 6..=end {
            if x >= 60 && (x - 60) % 12 == 0 {
                self.buf((x, h, z + 5), EAST)
            } else {
                self.wire((x, h, z + 5))
            }
        }
        self.wire((end, h, z + 6));
        self.wire((end, h, z + 7));
        let p = self.ramp(end - 1, h, z + 7, 3 - b / 8);
        self.tile.outputs.entry("rdata".into()).or_default().push(p);
    }
}
