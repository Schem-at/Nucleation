use super::*;
const SUB: &str = "minecraft:comparator[facing=north,mode=subtract,powered=false]";
const SLOW: &str = "minecraft:repeater[delay=4,facing=north,locked=false,powered=false]";
const BASE: i32 = 8;
const BANK: i32 = 8;
const CENTRE: i32 = 63;
const FAN: i32 = BANK + 2;
const FRONT: i32 = FAN + 64 + 2;

/// The screen faces south. The logical origin is the lower left in builder XY.
pub fn bulb(x: i32, y: i32) -> Point {
    (CENTRE + x, BASE - 1 + CENTRE + y, FRONT)
}
pub fn build_display_128x128() -> BuiltTile {
    build_display(128, 128)
}

impl BuiltTile {
    fn tower(&mut self, x: i32, start: i32, z: i32, h: i32) {
        for y in (start..BASE + 2 * h).step_by(2) {
            self.put((x, y, z), ROCK);
            if y + 2 < BASE + 2 * h {
                self.put(
                    (x, y + 1, z),
                    if start == 4 && y % 4 == 2 {
                        "minecraft:redstone_torch[lit=false]"
                    } else {
                        TORCH
                    },
                )
            }
        }
    }
    // The block on each successive floor of a torch tower carries the complement.
    fn tap(&mut self, x: i32, y: i32, z: i32, inverted: bool) {
        if inverted ^ ((y / 2) & 1 == 1) {
            self.inv((x, y, z), "south")
        } else {
            self.rep((x, y, z), "north")
        }
    }
    // Visit the perimeter of one square per depth, working from the outside
    // in. Before a bend, positions along that axis are c+i. After it, they
    // are 2i. At a corner the X bend precedes the Y bend in the same plane.
    // Every step watches the next observer, regardless of its orientation.
    fn fan_out(&mut self, i: i32, j: i32, z: i32) {
        // The ordered structure update fires every observer on placement.
        // Increasing-coordinate runs of even positive length change the
        // pulse parity. Equal positive displacements form a single run.
        let phase = |n: i32| n > CENTRE && (n - CENTRE) % 2 == 0;
        let lit = (phase(i) ^ phase(j)) || (i == j && i > CENTRE);
        self.put(
            bulb(i, j),
            format!("minecraft:waxed_copper_bulb[lit={lit},powered=false]"),
        );
        let (mut x, mut y, _) = bulb(i, j);
        for depth in (z + 2..FRONT).rev() {
            if depth == FAN + (i - CENTRE).abs() {
                while x != 2 * i {
                    let dx = (2 * i - x).signum();
                    self.put(
                        (x, y, depth),
                        if dx > 0 {
                            "minecraft:observer[facing=east,powered=false]"
                        } else {
                            "minecraft:observer[facing=west,powered=false]"
                        },
                    );
                    x += dx;
                }
            }
            if depth == FAN + (j - CENTRE).abs() {
                let target = BASE + 2 * j - 1;
                while y != target {
                    let dy = (target - y).signum();
                    self.put(
                        (x, y, depth),
                        if dy > 0 {
                            "minecraft:observer[facing=up,powered=false]"
                        } else {
                            "minecraft:observer[facing=down,powered=false]"
                        },
                    );
                    y += dy;
                }
            }
            self.put(
                (x, y, depth),
                "minecraft:observer[facing=north,powered=false]",
            );
        }
        assert_eq!((x, y), (2 * i, BASE + 2 * j - 1));
        self.put((x, y, z + 1), "minecraft:observer[facing=up,powered=false]");
    }
    fn pixel(&mut self, i: i32, j: i32) {
        let x = 2 * i;
        let y = BASE + 2 * j;
        let z = BANK * (1 - i % 2);
        self.fan_out(i, j, z);
        // Watch the buffered data, never the lock transitions themselves.
        self.rep((x, y, z + 1), "north");
        self.floor(
            (x, y, z),
            "minecraft:repeater[delay=1,facing=north,locked=true,powered=false]",
        );
        if j % 2 == 0 {
            self.rep((x, y, z - 1), "north");
        } else {
            self.put(
                (x, y, z - 1),
                "minecraft:redstone_wall_torch[facing=south,lit=false]",
            );
        }
        self.floor(
            (x + 1, y, z),
            "minecraft:repeater[delay=1,facing=east,locked=false,powered=true]",
        );
        let toward_row = if z == 0 { 1 } else { -1 };
        for dz in 0..=2 {
            self.wire((x + 2, y, z + dz * toward_row));
        }
        self.rep(
            (x + 2, y, z + 3 * toward_row),
            if z == 0 { "south" } else { "north" },
        );
        self.wire((x + 3, y, z));
        if z == 0 {
            self.tap(x + 3, y, z - 1, false);
        } else if j % 2 == 0 {
            self.rep((x + 3, y, z + 1), "south");
        } else {
            self.inv((x + 3, y, z + 1), "north");
        }
    }
    fn rows(&mut self, w: i32, h: i32) {
        // Alternate banks approach the same row bus from opposite sides.
        // Only odd X positions on this bus are available for regeneration.
        let z = 0;
        for x in (-38..=-26).step_by(2).chain([-24, -14]) {
            self.tower(x, 0, z + 2, h);
        }
        for j in 0..h {
            let y = BASE + 2 * j;
            for b in 0..7 {
                self.tap(-38 + 2 * b, y, z + 3, (j >> b) & 1 == 1);
            }
            self.tap(-24, y, z + 3, true);
            self.tap(-14, y, z + 3, false);
            let r = z + 4;
            for x in -38..=-21 {
                if x == -29 {
                    self.rep((x, y, r), "west")
                } else {
                    self.wire((x, y, r))
                }
            }
            self.rep((-20, y, r), "west");
            self.put((-19, y, r), ROCK);
            self.inv((-18, y, r), "east");
            for x in -17..=-13 {
                self.wire((x, y, r))
            }
            self.rep((-12, y, r), "west");
            self.put((-11, y, r), ROCK);
            self.inv((-10, y, r), "east");
            for x in -9..=2 * w {
                if (x - 1).rem_euclid(12) == 0 {
                    self.rep((x, y, r), "west")
                } else {
                    self.wire((x, y, r))
                }
            }
        }
        for (b, x) in (-38..=-26).step_by(2).chain([-24, -14]).enumerate() {
            if b != 8 {
                self.input(if b == 7 { "plot_strobe" } else { "py" }, (x, 0, -13))
            }
            for t in -12..=2 {
                if t == 2 {
                    continue;
                }
                if b == 8 && t <= -6 {
                    if t == -6 {
                        self.floor((x, 0, t), SUB)
                    } else {
                        self.floor((x, 0, t), SLOW)
                    }
                    continue;
                }
                if t == -6 || t == 1 {
                    self.rep((x, 0, t), "north")
                } else {
                    self.wire((x, 0, t))
                }
            }
        }
    }
    fn columns(&mut self, w: i32, h: i32, fill_color: bool) {
        let end = 2 * w + 1;
        // Paired positive and negative horizontal rails, orthogonal OR collectors.
        for b in 0..7 {
            let z = -90 + 10 * b;
            let sx = -10 - 2 * b;
            self.input("px", (sx, -3, -96));
            for t in -95..z {
                if (t + 95) % 12 == 9 || t == z - 2 {
                    self.rep((sx, -3, t), "north")
                } else {
                    self.wire((sx, -3, t))
                }
            }
            for x in sx..=-7 {
                if x == -13 || x == -9 || x == -19 {
                    self.rep((x, -3, z), "west")
                } else {
                    self.wire((x, -3, z))
                }
            }
            for t in z + 1..=z + 5 {
                if t == z + 3 {
                    self.rep((-7, -3, t), "north")
                } else {
                    self.wire((-7, -3, t))
                }
            }
            for t in [z, z + 5] {
                self.rep((-6, -3, t), "west");
                self.put((-5, -3, t), ROCK);
                if t == z {
                    self.rep((-4, -3, t), "west")
                } else {
                    self.inv((-4, -3, t), "east")
                }
                self.xbus(-3, end, -3, t);
            }
        }
        // Clear bypasses both address decoders.
        self.input("clear_strobe", (-14, -3, -22));
        self.rep((-14, -3, -21), "north");
        self.put((-14, -3, -20), ROCK);
        self.inv((-13, -3, -20), "east");
        self.xbus(-12, end, -3, -20);
        for t in -19..=-17 {
            self.wire((-14, t + 16, t))
        }
        for t in -16..=-13 {
            self.wire((-14, 0, t))
        }
        for i in 0..w {
            let x = 2 * i + 3;
            for b in 0..7 {
                let z = -90 + 10 * b + if (i >> b) & 1 == 0 { 5 } else { 0 };
                self.drop_tap(x, z)
            }
            for z in -88..=-23 {
                if (z + 90) % 10 == 9 {
                    self.rep((x, 0, z), "north")
                } else {
                    self.wire((x, 0, z))
                }
            }
            self.rep((x, 0, -22), "north");
            self.put((x, 0, -21), ROCK);
            self.inv((x, 0, -20), "south");
            self.drop_tap(x, -20);
            for z in -19..=-17 {
                self.wire((x, 0, z))
            }
            self.rep((x, 0, -16), "north");
            self.put((x, 0, -15), ROCK);
            self.inv((x, 0, -14), "south");
            let end = if i % 2 == 0 { 10 } else { -2 };
            for t in -13..end {
                if t == end - 1 || t % 10 == 4 || t == -5 {
                    self.rep((x, 0, t), "north")
                } else {
                    self.wire((x, 0, t))
                }
            }
            self.tower(x, 0, end, h);
            self.tower(x - 3, 4, BANK * (1 - i % 2) - 2, h);
            self.rep((x - 3, 4, BANK * (1 - i % 2) - 3), "north");
        }
        // Open rows only when both the direct and delayed clear agree.
        for x in -18..=-15 {
            self.wire((x, 0, -14))
        }
        for z in -13..=-8 {
            if z == -12 {
                self.rep((-18, 0, z), "north")
            } else {
                self.wire((-18, 0, z))
            }
        }
        self.rep((-18, 0, -7), "north");
        self.put((-18, 0, -6), ROCK);
        self.inv((-17, 0, -6), "east");
        self.wire((-16, 0, -6));
        self.rep((-15, 0, -6), "west");
        if !fill_color {
            // Force the write data low over the wider union of the two pulses.
            self.rep((-13, 0, -16), "west");
            for i in 0..=4 {
                self.wire((-12 + i, i, -16))
            }
            for x in -11..=-8 {
                self.wire((x, 4, -15))
            }
            for z in -14..=-9 {
                self.floor((-11, 4, z), SLOW);
                if z == -9 {
                    self.rep((-8, 4, z), "north")
                } else {
                    self.wire((-8, 4, z))
                }
            }
            for x in -11..=-8 {
                self.wire((x, 4, -8))
            }
            self.rep((-7, 4, -8), "west");
        }
        self.input("color", (-6, 4, -13));
        for t in -12..=12 {
            if t == -8 && !fill_color {
                self.floor((-6, 4, t), SUB)
            } else if matches!(t, -9 | -8 | 0 | 6) {
                self.rep((-6, 4, t), "north")
            } else {
                self.wire((-6, 4, t))
            }
        }
        for k in 0..2.min(w) {
            for x in -5..=2 * w {
                if (x - 2 * k).rem_euclid(12) == 10 {
                    self.rep((x, 4, BANK * (1 - k) - 4), "west")
                } else {
                    self.wire((x, 4, BANK * (1 - k) - 4))
                }
            }
        }
    }
    fn xbus(&mut self, start: i32, end: i32, y: i32, z: i32) {
        for x in start..=end {
            if x.rem_euclid(10) == 0 {
                self.rep((x, y, z), "west")
            } else {
                self.wire((x, y, z))
            }
        }
    }
    fn drop_tap(&mut self, x: i32, z: i32) {
        self.wire((x, -3, z + 1));
        self.put((x, -3, z + 2), ROCK);
        self.put((x, -2, z + 2), TORCH);
        self.put((x, -1, z + 2), ROCK);
    }
}

pub fn build_display(w: i32, h: i32) -> BuiltTile {
    make_panel(w, h, false)
}

pub(crate) fn make_panel(w: i32, h: i32, fill_color: bool) -> BuiltTile {
    assert!((1..=128).contains(&w) && (1..=128).contains(&h));
    let mut t = BuiltTile::default();
    for i in (0..w).rev() {
        for j in 0..h {
            t.pixel(i, j)
        }
    }
    t.rows(w, h);
    t.columns(w, h, fill_color);
    t.finish("gpu_display", 512)
}

/// Rising edge to visible toggle for a stable address whose stored bit changes.
pub fn pixel_latency_gt(x: i32, y: i32) -> u32 {
    let bank = x % 2;
    let boosts = (-9..=2 * x + 2)
        .filter(|&i| (i - 1).rem_euclid(12) == 0)
        .count() as i32;
    (2 * (6 + BANK * bank + y + boosts + FRONT + (x - CENTRE).abs() + (y - CENTRE).abs())) as u32
}
