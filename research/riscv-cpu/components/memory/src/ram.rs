//! Mirrored column pairs with separate read and write planes.
use super::*;
const X: i32 = 41;
const Y: i32 = 13;
const Z: i32 = 30;

// Fill a 16-row strip before extending the array south. The split
// depends only on the word index, so a flash site never moves with n.
fn address(w: usize) -> (i32, i32) {
    (((w >> 4) & 31) as i32, ((w & 15) + (w >> 9) * 16) as i32)
}
pub(super) fn point(word: usize, bit: usize) -> Point {
    let (c, r) = address(word);
    (
        X + 5 * c + if c % 2 == 0 { 2 } else { 3 },
        Y + 28 * (bit / 8) as i32 + 2 * (bit % 8) as i32,
        row(r) + 1 - (bit % 2) as i32,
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
        let pair = &states[(address(w).0 % 2) as usize];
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
    let rows = 1 + (0..n).map(|w| address(w).1).max().unwrap();
    let cols = 1 + (0..n).map(|w| address(w).0).max().unwrap();
    let mut l = Layout::new(
        "dmem",
        n,
        rows,
        cols,
        40 + ((cols - 1) / 2).max(4) + (rows - 1) / 3,
    );
    for b in 0..11 {
        let x = 14 + 2 * b;
        l.feed("addr", x, if (4..9).contains(&b) { 32 - x } else { 22 }, 3);
    }
    l.feed("clk", 12, 12, 3);
    l.feed("we", 10, 14, 3);
    for j in 0..4 {
        l.feed("we_mask", 2 * j, 12, j)
    }
    for j in 0..4 {
        let y = 28 * j;
        l.lines(y);
        l.columns(y, false);
        l.columns(y, true);
        for w in 0..n {
            let (c, r) = address(w);
            l.word(X + c * 5, y, row(r), c % 2 == 1);
        }
        for b in 0..8 {
            l.lanes(8 * j + b);
        }
    }
    l.check_dust();
    l.tile
}

impl Layout {
    // Alternating glass risers reach two taps per deck. Each 28-block rise costs two repeater ticks.
    fn feed(&mut self, name: &str, x: i32, z: i32, top: i32) {
        let pin = x;
        let x = if pin >= 32 { pin - 10 } else { pin };
        self.net = Net::Input(x);
        self.input(name, (pin, 1, 0));
        let bend = if pin >= 32 { pin - 15 } else { 0 };
        if bend > 0 {
            for k in 1..=bend {
                if k == 16 {
                    self.buf((pin, 1, k), SOUTH)
                } else {
                    self.wire((pin, 1, k))
                }
            }
            for u in x..pin {
                self.wire((u, 1, bend));
            }
        }
        for k in bend + 1..z {
            if k == z - 1 || (z == 22 && k == z / 2) {
                self.buf((x, 1, k), SOUTH)
            } else {
                self.wire((x, 1, k))
            }
        }
        let row = z == 22;
        let base = if row { 12 } else { 4 };
        for y in 1..=base {
            if y % 2 == 1 {
                self.put((x, y, z), STONE)
            } else {
                self.torch((x, y, z), y % 4 == 2)
            }
        }
        let pos = |u, h| {
            if row || name == "we_mask" {
                (x, base + h, z - u)
            } else {
                (x - u, base + h, z)
            }
        };
        for h in 2..=28 * top + if row { 0 } else { 4 } {
            let phase = h % 28;
            if !(6..19).contains(&phase) {
                self.on(pos(h % 2, h), DUST, if h == 2 { STONE } else { GLASS });
            }
            if (5..=19).contains(&phase) {
                self.on(pos(4 - h % 2, h), DUST, GLASS);
            }
            if phase == 5 || phase == 19 {
                let dirs = if row || name == "we_mask" {
                    [NORTH, SOUTH]
                } else {
                    [WEST, EAST]
                };
                self.buf(pos(2, h), dirs[usize::from(phase == 19)]);
            }
        }
    }
    // A rail steps over three literal gates between refreshers.
    fn lines(&mut self, y: i32) {
        for b in 0..6 {
            let x = 14 + 2 * b;
            self.net = Net::Input(x);
            for z in 23..=Z + 1 {
                if z == 23 || z == Z + 1 {
                    self.buf((x, y + 12, z), SOUTH)
                } else {
                    self.wire((x, y + 12, z))
                }
            }
            for r in 0..self.rows {
                let z = row(r);
                if r > 0 && r % 3 == 0 {
                    self.buf((x, y + 12, z + 1), SOUTH)
                }
                self.tap((x, y + 12, z + 2), false, Some(r >> b & 1 != 0));
            }
        }
        for r in 0..self.rows {
            let z = row(r) + 5;
            self.net = Net::Row(z, y + 10);
            for x in 14..=X + 5 * (self.cols - 1) + 3 {
                if x == 25 || x >= 40 && (x - 40) % 10 == 0 {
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
        let first = X + if upper { 5 } else { 0 };
        for b in 0..8 {
            let z = 2 + 2 * b;
            let tx = match b {
                0..=4 => 32 - z,
                5 => 12,
                6 => 10,
                _ => y / 14,
            };
            self.net = Net::Input(tx);
            let delay = match (upper, b < 5) {
                (true, true) => 3,
                (true, false) | (false, true) => 2,
                _ => 1,
            };
            let start = if b == 7 {
                self.rep((tx, h, 13), SOUTH, delay, false);
                for k in 14..z {
                    self.wire((tx, h, k))
                }
                tx
            } else {
                self.rep((tx + 1, h, z), EAST, delay, false);
                tx + 2
            };
            for x in start..first - 3 {
                if (b == 7 && (x == 11 || x == 27) || (5..7).contains(&b) && (x == 14 || x == 30))
                    || (b < 5 && upper && x == 36)
                    || x == first - 4
                    || (b >= 5 && upper && x == 39)
                {
                    self.buf((x, h, z), EAST)
                } else {
                    self.wire((x, h, z))
                }
            }
            for c in 0..self.cols {
                let x = first + 5 * c;
                let write = (c % 2 == 1) == upper;
                if c > 0 {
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
            let x = first + 5 * c;
            let write = (c % 2 == 1) == upper;
            self.net = Net::Column(x, h - 2);
            for z in 2..=row(self.rows - 1) + 3 {
                if z == 11 || z == 26 || z >= 42 && (z - 42) % 13 == 0 {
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
        for k in h..=y + 27 {
            if k % 2 == 1 {
                self.put((x, k, z), STONE)
            } else {
                self.torch((x, k, z), k % 4 == 0)
            }
        }
        self.buf((x, y + 9, z + 1), NORTH);
    }
    // Even slices take the inhibit from the tower block. Odd slices
    // invert the opposite phase with a wall torch and move one step north.
    fn word(&mut self, x: i32, y: i32, z: i32, mirror: bool) {
        self.riser(x + 2, y, z + 3, false);
        self.riser(x + 3, y, z + 3, true);
        for i in 0..8 {
            let h = y + Y + 2 * i;
            let k = z + 1 - i % 2;
            for a in [x + 2, x + 3] {
                if i % 2 == 1 {
                    self.wall((a, h, z + 2), "north", true);
                }
                self.on(
                    (a, h, k + 1),
                    "minecraft:repeater[delay=1,facing=south,locked=false,powered=true]",
                    GLASS,
                );
            }
            let p = |u| (x + if mirror { 5 - u } else { u }, h, k);
            let dir = if mirror { WEST } else { EAST };
            self.put(p(1), "minecraft:target[power=0]");
            self.on(p(2), &latch(dir, false), STONE);
            self.on(
                p(3),
                &format!("minecraft:comparator[facing={dir},mode=subtract,powered=false]"),
                STONE,
            );
            self.put(p(4), STONE);
        }
    }
    // Fold the bus back west. Twelve dust positions per module allow up to six vertical steps.
    fn ramp(&mut self, mut x: i32, mut h: i32, z: i32, rise: i32, mut delay: i32) -> Point {
        for m in 0..6 {
            self.rep((x, h, z), WEST, 1 + delay.min(3), false);
            delay = (delay - 3).max(0);
            for k in 0..12 {
                x -= 1;
                let step = m * 6 + k / 2 < 12 * rise.abs();
                if step && k % 2 == 1 {
                    h += rise.signum();
                }
                self.on(
                    (x, h, z),
                    DUST,
                    if step && k % 2 == i32::from(rise < 0) {
                        GLASS
                    } else {
                        STONE
                    },
                );
            }
            x -= 1;
        }
        self.buf((x, h, z), WEST);
        (x, h, z)
    }
    fn lanes(&mut self, b: i32) {
        let h = Y + 2 * b + 12 * (b / 8);
        let z = row(self.rows - 1);
        self.net = Net::Data(b);
        self.input("wdata", (113, Y + 36 + 2 * b, 0));
        self.ramp(112, Y + 36 + 2 * b, 0, b / 8 - 3, 2 * (b / 8));
        for k in 0..=2 {
            self.wire((33, h, k))
        }
        let last_x = X + 10 * (self.cols / 2);
        for x in 34..=last_x {
            if x == 36 || x >= 39 && (x - 39) % 10 == 0 {
                self.buf((x, h, 2), EAST)
            } else {
                self.wire((x, h, 2))
            }
        }
        for x in (X..=last_x).step_by(10) {
            for k in 3..=z + 1 {
                if k == 3 || k == 17 || k >= 29 && (k - 29) % 13 == 0 {
                    self.buf((x, h, k), SOUTH)
                } else {
                    self.wire((x, h, k))
                }
            }
        }
        self.net = Net::Read(b);
        let last = X + 5 + 10 * ((self.cols - 1) / 2);
        for x in (X + 5..=last).step_by(10) {
            for k in Z..=z + 4 {
                if k == z + 4 || (k <= z && (k - Z) % 13 == 11) {
                    self.buf((x, h, k), SOUTH)
                } else {
                    self.wire((x, h, k))
                }
            }
        }
        let end = (last + 2).max(89);
        for x in X + 5..=end {
            if x >= 50 && (x - 50) % 10 == 0 {
                self.buf((x, h, z + 5), EAST)
            } else {
                self.wire((x, h, z + 5))
            }
        }
        self.wire((end, h, z + 6));
        self.wire((end, h, z + 7));
        let p = self.ramp(
            end - 1,
            h,
            z + 7,
            3 - b / 8,
            2 * (3 - b / 8) + 8 - b % 8 - b % 2,
        );
        self.tile.outputs.entry("rdata".into()).or_default().push(p);
    }
}
