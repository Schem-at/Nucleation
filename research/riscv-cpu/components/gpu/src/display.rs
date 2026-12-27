//! A pair of outputs shares one analog channel. A four-column by two-row
//! group shares a change-pulse bus and eight clock taps. Depth is -Z.
use super::*;
const CMP: &str = "minecraft:comparator[facing=north,mode=compare,powered=false]";
const SUB: &str = "minecraft:comparator[facing=north,mode=subtract,powered=false]";
const EIGHT: &str = "minecraft:composter[level=8]";
const OBS: &str = "minecraft:observer[facing=north,powered=false]";

/// Standalone, south-facing panel. Row zero is at the bottom.
pub fn bulb(x: i32, y: i32) -> Point {
    (x, y, 0)
}
pub fn build_display_128x128() -> BuiltTile {
    build_display(128, 128)
}
pub fn build_display(w: i32, h: i32) -> BuiltTile {
    make_panel(w, h, false)
}
/// Stable address and data, measured from the rising plot edge.
/// The two towers climb in parallel. Horizontal regeneration costs two
/// ticks per 12 blocks with the first booster just past group zero.
pub fn pixel_latency_gt(x: i32, y: i32) -> u32 {
    let bank = BANKS
        .iter()
        .find(|b| (b.col, b.row) == (x % 4, y % 2))
        .unwrap();
    (bank.latency + 2 * (y / 2 + (x + 8) / 12)) as u32
}

pub(crate) fn make_panel(w: i32, h: i32, fill_color: bool) -> BuiltTile {
    assert!((1..=128).contains(&w) && (1..=128).contains(&h));
    let n = ((w + 3) / 4) * 4;
    let rows = ((h + 1) / 2) * 2;
    let mut t = BuiltTile::default();
    t.face(w, h, n, rows);
    t.pairs(n, rows);
    t.memory(n, rows);
    t.columns(n);
    t.panel_inputs(fill_color);
    t.decode_banks(n, rows);
    t.clock_panel(n);
    t.supports();
    t.finish("gpu_display", 512)
}

impl BuiltTile {
    fn face(&mut self, w: i32, h: i32, n: i32, rows: i32) {
        // Compensate for ordered placement pulses. The exported schematic
        // uses the settled, dark states instead of these cold-start flags.
        for y in 0..rows {
            for x in 0..n {
                let column = x % 4;
                let odd = y % 2 == 1;
                let lit = !odd || matches!(column, 1 | 2);
                if x < w && y < h {
                    self.put(
                        (x, y, 0),
                        format!("minecraft:waxed_copper_bulb[lit={lit},powered=false]"),
                    );
                }
                if odd {
                    let start = match column {
                        0 => 12,
                        1 => 11,
                        2 => 19,
                        _ => 20,
                    };
                    for z in 1..start {
                        self.put((x, y, -z), OBS);
                    }
                }
            }
        }
    }
    fn pairs(&mut self, n: i32, rows: i32) {
        // The outer lane x carries analog strength. The inner lane q carries
        // a side input. Adjacent pairs are mirrored and staggered in depth.
        for y in 0..rows {
            for x in (0..n).filter(|x| matches!(x % 4, 0 | 3)) {
                let d = if x % 4 == 0 { 1 } else { -1 };
                let odd = y % 2 == 1;
                let s = match (odd, d > 0) {
                    (false, true) => 2,
                    (false, false) => 5,
                    (true, true) => 12,
                    (true, false) => 20,
                };
                let q = x + d;
                let low = match (odd, d > 0) {
                    (false, true) => 27,
                    (false, false) => 51,
                    (true, true) => 38,
                    (true, false) => 62,
                };
                let end = if odd { 68 } else { 69 };
                let mut put = |i, z: i32, state: &str| self.put((i, y, -z), state);
                if odd {
                    put(x, s, CMP);
                    put(x, s + 1, ROCK);
                    put(x, s + 2, EIGHT);
                    put(x, s + 3, GLASS);
                    put(q, s - 1, &repeater("north"));
                    put(q, s, DUST);
                    for z in s + 1..s + 5 {
                        put(q, z, CMP);
                    }
                    put(q, s + 5, DUST);
                } else {
                    for z in 1..s {
                        for i in [q, x] {
                            put(i, z, &repeater("north"));
                        }
                    }
                    put(x, s, DUST);
                    put(q, s, CMP);
                    put(
                        q,
                        s + 1,
                        if d < 0 {
                            "minecraft:composter[level=2]"
                        } else {
                            EIGHT
                        },
                    );
                    if d < 0 {
                        put(q, 7, DUST);
                        put(q, 8, DUST);
                        put(q, 9, CMP);
                        put(q, 10, EIGHT);
                    }
                }
                // Stone between comparators also supports the adjacent row.
                // The reflected even pair subtracts seven at depth seven.
                for z in (if odd { s + 5 } else { s + 1 })..=end + 2 {
                    let state = if z == end + 2 {
                        EIGHT
                    } else if z == low || (d < 0 && !odd && z == 7) {
                        SUB
                    } else if z % 2 != end % 2 && (odd || z >= if d > 0 { 12 } else { 20 }) {
                        ROCK
                    } else {
                        CMP
                    };
                    put(x, z, state);
                }
                // The low tap subtracts 15. The other drives a solid block
                // to 15. Both side repeaters are locked outside their slot.
                for z in [low, low + 5] {
                    let side = if d > 0 { "east" } else { "west" };
                    self.put(
                        (q, y, -z),
                        format!(
                            "minecraft:repeater[facing={side},delay=2,locked=true,powered=false]"
                        ),
                    );
                    self.put(
                        (q, y, -z - 1),
                        "minecraft:repeater[facing=north,delay=1,locked=false,powered=true]",
                    );
                    if y % 4 < 2 {
                        self.inv((q, y, -z - 2), "south");
                    } else {
                        self.put(
                            (q, y, -z - 2),
                            "minecraft:repeater[facing=north,delay=1,locked=false,powered=true]",
                        );
                    }
                    self.put((q, y, -z - 3), ROCK);
                    if y + 2 < rows {
                        self.put(
                            (q, y + 1, -z - 3),
                            if y % 4 < 2 {
                                TORCH
                            } else {
                                "minecraft:redstone_torch[lit=false]"
                            },
                        );
                    }
                    if y < 2 {
                        let base = -4 + y;
                        self.put((q, base, -z - 3), ROCK);
                        self.put((q, base + 1, -z - 3), TORCH);
                        self.put((q, base + 2, -z - 3), ROCK);
                        self.put((q, base + 3, -z - 3), "minecraft:redstone_torch[lit=false]");
                        self.put((q, base, -z - 4), repeater("north"));
                    }
                }
            }
            // A change arrives on both rows. Cross to the other inner lane
            // at depth 47. On even rows two longer repeaters align the taps.
            for group in (0..n).step_by(4) {
                for (lane, first, last, start) in [(group + 2, 26, 46, 27), (group + 1, 48, 73, 51)]
                {
                    for z in first..=last {
                        let a = start + 11 * (y % 2);
                        let state = if (z == 49 || z == 50) && y % 2 == 0 {
                            "minecraft:repeater[facing=north,delay=2,locked=false,powered=false]"
                                .into()
                        } else if [a, a + 5].contains(&z) {
                            ROCK.into()
                        } else if [a - 1, a + 1, a + 4, a + 6].contains(&z) {
                            repeater("north")
                        } else {
                            OBS.into()
                        };
                        self.put((lane, y, -z), state);
                    }
                }
                self.put((group + 1, y, -47), OBS);
                self.put(
                    (group + 2, y, -47),
                    "minecraft:observer[facing=west,powered=false]",
                );
            }
        }
    }
    fn supports(&mut self) {
        // Reuse the neighboring row's stone and observer bodies first.
        for (x, y, z) in self.blocks.keys().copied().collect::<Vec<_>>() {
            if self.blocks[&(x, y, z)].starts_with("minecraft:redstone_wall_torch") {
                continue;
            }
            if !matches!(
                self.blocks[&(x, y, z)].split('[').next().unwrap(),
                "minecraft:observer"
                    | "minecraft:waxed_copper_bulb"
                    | "minecraft:glass"
                    | "minecraft:stone"
                    | "minecraft:composter"
            ) {
                self.blocks
                    .entry((x, y - 1, z))
                    .or_insert_with(|| GLASS.into());
            }
        }
    }
}

// Order along the bus, nearest memory first. Gap is in game ticks from
// the previous phase. Latency is from the external pin to group (0,0).
struct Bank {
    gate: i32,
    col: i32,
    row: i32,
    gap: i32,
    latency: i32,
}
const fn bank(gate: i32, col: i32, row: i32, gap: i32, latency: i32) -> Bank {
    Bank {
        gate,
        col,
        row,
        gap,
        latency,
    }
}
const BANKS: [Bank; 8] = [
    bank(70, 3, 1, 28, 208),
    bank(65, 2, 1, 24, 226),
    bank(59, 2, 0, 28, 248),
    bank(54, 3, 0, 24, 266),
    bank(46, 0, 1, 34, 286),
    bank(41, 1, 1, 24, 304),
    bank(35, 1, 0, 32, 330),
    bank(30, 0, 0, 24, 348),
];
const FIRST: i32 = 86;
const PITCH: i32 = 8;
const SLEEP: &str = "minecraft:redstone_torch[lit=false]";
const WALL: &str = "minecraft:redstone_wall_torch[facing=south,lit=false]";
impl BuiltTile {
    fn memory(&mut self, n: i32, rows: i32) {
        for g in (0..n).step_by(4) {
            for y in (0..rows).step_by(2) {
                self.put(
                    (g + 1, y, -74),
                    "minecraft:observer[facing=west,powered=false]",
                );
                self.put(
                    (g + 1, y + 1, -74),
                    "minecraft:observer[facing=down,powered=false]",
                );
                for z in 74..FIRST - 3 {
                    self.put((g, y, -z), OBS);
                }
            }
        }
        for bank in 0..BANKS.len() {
            let z = bank_z(bank);
            for y in (1..rows).step_by(2) {
                for x in -6..n {
                    self.put(
                        (x, y, z + 4),
                        if x % 12 == 1 {
                            repeater("west")
                        } else {
                            DUST.into()
                        },
                    );
                }
            }
            for g in (0..n).step_by(4) {
                self.put((g + 2, -3, z - 3), repeater("north"));
                for x in [g - 1, g + 2] {
                    for h in -3..rows {
                        self.put(
                            (x, h, z - 2),
                            if h % 2 != 0 {
                                ROCK
                            } else if (h + 3) % 4 == 1 {
                                TORCH
                            } else {
                                SLEEP
                            },
                        );
                    }
                }
                for y in (1..rows).step_by(2) {
                    for x in [g - 1, g + 2] {
                        self.put(
                            (x, y, z - 1),
                            if y % 4 == 1 {
                                repeater("north")
                            } else {
                                WALL.into()
                            },
                        );
                    }
                    for dz in 0..=2 {
                        self.put((g - 1, y, z + dz), DUST);
                    }
                    self.put((g - 1, y, z + 3), repeater("south"));
                    self.put((g, y, z), DUST);
                    // Side lock stores the color bit. Two buffers keep
                    // lock transitions away from the upward observer.
                    self.put((g + 1, y, z), repeater("west"));
                    self.put((g + 2, y, z), repeater("north"));
                    for dz in 1..=2 {
                        self.put((g + 2, y, z + dz), repeater("north"));
                    }
                    self.put(
                        (g + 2, y - 1, z + 2),
                        "minecraft:observer[facing=up,powered=false]",
                    );
                    self.put(
                        (g + 1, y - 1, z + 2),
                        "minecraft:observer[facing=east,powered=false]",
                    );
                    self.put((g, y - 1, z + 2), ROCK);
                    for dz in [1, 3] {
                        self.put((g, y - 1, z + dz), repeater("north"));
                    }
                    if bank + 1 < BANKS.len() {
                        for dz in 0..PITCH - 3 {
                            self.put((g, y - 1, z - dz), OBS);
                        }
                    }
                }
            }
        }
    }
}
fn bank_z(bank: usize) -> i32 {
    -FIRST - PITCH * bank as i32
}
impl BuiltTile {
    fn pin(&mut self, s: &str, p: Point) {
        self.put(p, LEVER_OFF);
        self.inputs.entry(s.to_owned()).or_default().push(p);
    }
    // X[1:0] select banks. X[6:2] drive dual-rail lines, tapped
    // into one mismatch signal per four-column group.
    fn columns(&mut self, n: i32) {
        for b in 0..7 {
            let x = -9 - 2 * b;
            self.pin("px", (x, -18, -2));
            if b < 2 {
                for t in 3..=FIRST + PITCH * 7 - 1 {
                    let y = -18 + (t - 3).min(3);
                    let slot = if t < 10 {
                        1
                    } else {
                        (t - FIRST + 1).rem_euclid(PITCH)
                    };
                    let s = if slot == 0 {
                        ROCK.into()
                    } else if slot == PITCH - 1 || t == 10 {
                        repeater("south")
                    } else {
                        DUST.into()
                    };
                    self.put((x, y, -t), s);
                }
            } else {
                let base = -10 - 10 * (b - 2);
                for z in base + 1..=-3 {
                    self.put(
                        (x, -18, z),
                        if (-z - 3) % 12 == 9 || z == base + 2 {
                            repeater("south")
                        } else {
                            DUST.into()
                        },
                    );
                }
                for i in x..=-8 {
                    self.put(
                        (i, -18, base),
                        if i == -10 || i == -14 {
                            repeater("west")
                        } else {
                            DUST.into()
                        },
                    );
                }
                for z in base - 5..base {
                    self.put(
                        (-8, -18, z),
                        if z == base - 3 {
                            repeater("south")
                        } else {
                            DUST.into()
                        },
                    );
                }
                for z in [base, base - 5] {
                    self.put((-7, -18, z), repeater("west"));
                    self.put((-6, -18, z), ROCK);
                    if z == base {
                        self.put((-5, -18, z), repeater("west"));
                    } else {
                        self.inv((-5, -18, z), "east");
                    }
                    for i in -4..n {
                        self.put(
                            (i, -18, z),
                            if i % 12 == 8 {
                                repeater("west")
                            } else {
                                DUST.into()
                            },
                        );
                    }
                }
            }
        }
        for g in (0..n).step_by(4) {
            let x = g - 3;
            for b in 2..7 {
                let z = -10 - 10 * (b - 2) - if (g >> b) & 1 == 0 { 5 } else { 0 };
                self.put((x, -18, z - 1), DUST);
                self.put((x, -18, z - 2), ROCK);
                self.put((x, -17, z - 2), TORCH);
                self.put((x, -16, z - 2), ROCK);
            }
            for t in 12..=FIRST + 7 * PITCH + 2 {
                let rep = if t < 60 {
                    t % 10 == 9
                } else {
                    (t - FIRST).rem_euclid(PITCH) == 0
                };
                self.put(
                    (x, -15, -t),
                    if rep { repeater("south") } else { DUST.into() },
                );
            }
        }
    }
    fn panel_inputs(&mut self, fill_color: bool) {
        for b in 0..7 {
            let x = -32 + 2 * b;
            self.pin("py", (x, -3, -53));
        }

        // MMIO fill writes FB_COLOR. Standalone clear subtracts the
        // clear input from the data line before any memory sees it.
        if fill_color {
            self.pin("color", (-7, -3, -76));
        } else {
            self.pin("color", (-7, -3, -74));
            self.put(
                (-7, -3, -75),
                "minecraft:comparator[facing=south,mode=subtract,powered=false]",
            );
            self.put((-7, -3, -76), DUST);
            self.put((-15, -9, -75), repeater("west"));
            self.put((-14, -9, -75), ROCK);
            for h in -8..=-5 {
                self.put(
                    (-14, h, -75),
                    if h % 2 != 0 {
                        ROCK
                    } else if h == -8 {
                        TORCH
                    } else {
                        SLEEP
                    },
                );
            }
            for i in -13..=-9 {
                self.put((i, -5 + (i + 13).min(2), -75), DUST);
            }
            self.put((-8, -3, -75), repeater("west"));
        }
        for z in bank_z(7) - 4..=-77 {
            self.put(
                (-7, -3, z),
                if (z + FIRST).rem_euclid(PITCH) == PITCH - 2 {
                    repeater("south")
                } else {
                    DUST.into()
                },
            );
        }
        for z in bank_z(7)..=-54 {
            self.put(
                (-16, -9, z),
                if z == -57 {
                    ROCK.into()
                } else if z == -56 || (z + FIRST).rem_euclid(PITCH) == 2 {
                    repeater("south")
                } else {
                    DUST.into()
                },
            );
        }
        for x in (-32..=-20).step_by(2).chain([-16, -10]) {
            for t in 54..=FIRST + 7 * PITCH - 6 {
                if x == -10 && t <= 78 || x == -16 && t <= 57 {
                    continue;
                }
                let slot = (t - FIRST + 6).rem_euclid(PITCH);
                let s = if slot == 0 {
                    ROCK.into()
                } else if slot == PITCH - 1 {
                    repeater("south")
                } else {
                    DUST.into()
                };
                self.put((x, -3, -t), s);
            }
        }
        // Send clear up to row decode.
        for h in -8..=-3 {
            self.put(
                (-16, h, -57),
                if h % 2 != 0 {
                    ROCK
                } else if h == -6 {
                    SLEEP
                } else {
                    TORCH
                },
            );
        }
    }
    fn decode_banks(&mut self, n: i32, rows: i32) {
        for (bank, spec) in BANKS.iter().enumerate() {
            let k = spec.col;
            let z = bank_z(bank);
            for (bit, x, d) in [(0, -9, 1), (1, -11, -1)] {
                if k >> bit & 1 != 0 {
                    self.inv((x + d, -15, z + 1), if d > 0 { "east" } else { "west" });
                } else {
                    self.put(
                        (x + d, -15, z + 1),
                        repeater(if d > 0 { "west" } else { "east" }),
                    );
                }
                self.put(
                    (x + 2 * d, -15, z + 1),
                    repeater(if d > 0 { "west" } else { "east" }),
                );
                for h in 0..5 {
                    self.put(
                        (x + 3 * d, -15 + h, z + 1),
                        if h % 2 == 0 {
                            ROCK
                        } else if h == 1 {
                            TORCH
                        } else {
                            SLEEP
                        },
                    );
                }
            }
            for i in -14..n {
                self.put(
                    (i, -11, z),
                    if i == -4 || i % 12 == 8 {
                        repeater("west")
                    } else {
                        DUST.into()
                    },
                );
            }
            for i in -15..n {
                self.put(
                    (i, -9, z),
                    if i == -12 || i % 12 == 0 {
                        repeater("west")
                    } else {
                        DUST.into()
                    },
                );
            }
            for i in -6..n {
                self.put(
                    (i, -3, z - 4),
                    if i == -4 || i % 12 == 0 {
                        repeater("west")
                    } else {
                        DUST.into()
                    },
                );
            }
            for g in (0..n).step_by(4) {
                self.put((g - 2, -15, z - 2), repeater("west"));
                for h in 0..12 {
                    self.put(
                        (g - 1, -15 + h, z - 2),
                        if h % 2 == 0 {
                            ROCK
                        } else if h % 4 == 1 {
                            TORCH
                        } else {
                            SLEEP
                        },
                    );
                }
                for h in [-9, -11] {
                    self.put((g - 1, h, z - 1), repeater("south"));
                }
            }
            for x in (-32..=-20).step_by(2).chain([-16, -10]) {
                for y in -2..rows {
                    self.put(
                        (x, y, z + 6),
                        if y % 2 != 0 {
                            ROCK
                        } else if (y + 3) % 4 == 1 {
                            TORCH
                        } else {
                            SLEEP
                        },
                    );
                }
                for y in (1..rows).step_by(2) {
                    let addr = y - 1 + spec.row;
                    let inv = match x {
                        -10 | -16 => true,
                        _ => addr >> ((x + 32) / 2) & 1 != 0,
                    };
                    if inv ^ (y % 4 == 3) {
                        self.inv((x, y, z + 5), "north");
                    } else {
                        self.put((x, y, z + 5), repeater("south"));
                    }
                }
            }
            for y in (1..rows).step_by(2) {
                for x in -32..=-7 {
                    let s = match x {
                        -19 | -14 | -7 => repeater("west"),
                        -18 | -13 => ROCK.into(),
                        -17 | -12 => "minecraft:redstone_wall_torch[facing=east,lit=false]".into(),
                        _ => DUST.into(),
                    };
                    self.put((x, y, z + 4), s);
                }
            }
        }
    }
}
fn delay(d: &str, t: i32) -> String {
    format!(
        "minecraft:repeater[facing={d},delay={},locked=false,powered=false]",
        t / 2
    )
}
impl BuiltTile {
    fn clock_panel(&mut self, n: i32) {
        for x in -19..=-12 {
            self.put((x, 3 - (x + 19), -78), ROCK);
        }
        self.pin("plot_strobe", (-32, 4, -49));
        self.pin("clear_strobe", (-28, 4, -42));
        self.put((-27, 4, -42), repeater("west"));
        for x in -26..=-16 {
            let h = 4 - (x + 26);
            self.put((x, h, -42), DUST);
            self.put((x, h - 1, -42), ROCK);
        }
        for t in 43..54 {
            let h = (-6 - (t - 42)).max(-9);
            self.put(
                (-16, h, -t),
                if t == 46 {
                    repeater("south")
                } else {
                    DUST.into()
                },
            );
            if t <= 45 {
                self.put((-16, h - 1, -t), ROCK);
            }
        }
        for t in 43..=57 {
            self.put(
                (-28, 4, -t),
                if t == 56 {
                    repeater("south")
                } else {
                    DUST.into()
                },
            );
        }
        for t in 50..=57 {
            self.put(
                (-32, 4, -t),
                if t == 56 {
                    repeater("south")
                } else {
                    DUST.into()
                },
            );
        }
        for x in -31..=-29 {
            self.put((x, 4, -57), DUST);
        }
        // A comparator subtracts a delayed copy of plot OR clear.
        // This produces a 16 gt pulse even for a held strobe.
        for t in 58..=78 {
            self.put(
                (-30, 4, -t),
                match t {
                    60 => repeater("south"),
                    61 => "minecraft:comparator[facing=south,mode=subtract,powered=false]".into(),
                    63..=67 => delay("south", 8),
                    74 => repeater("south"),
                    _ => DUST.into(),
                },
            );
        }
        self.put((-29, 4, -58), DUST);
        for t in 58..=61 {
            self.put(
                (-28, 4, -t),
                if t == 59 || t == 60 {
                    delay("south", 8)
                } else {
                    DUST.into()
                },
            );
        }
        self.put((-29, 4, -61), repeater("east"));
        for i in -29..=-10 {
            self.put(
                (i, 4 - (i + 19).clamp(0, 7), -78),
                if [-28, -24, -20].contains(&i) {
                    repeater("west")
                } else {
                    DUST.into()
                },
            );
        }

        self.phase_lines(n);
    }
    fn phase_lines(&mut self, n: i32) {
        // Branch before the row drivers. Suppress the delay line for
        // unselected X groups unless a fill is in progress.
        self.put((-18, 3, -77), repeater("north"));
        for t in 67..=76 {
            let h = 3 - (76 - t);
            self.put((-18, h, -t), DUST);
            self.put((-18, h - 1, -t), ROCK);
        }
        self.put((-19, -6, -67), repeater("east"));
        for t in 67..=81 {
            self.put(
                (-20, -6, -t),
                if t == 74 {
                    repeater("south")
                } else {
                    DUST.into()
                },
            );
        }
        for x in -19..n {
            let h = -6 - (x + 14).clamp(0, 2);
            self.put(
                (x, h, -81),
                if x == -10 || x % 12 == 0 {
                    repeater("west")
                } else {
                    DUST.into()
                },
            );
            if (-14..=-12).contains(&x) {
                self.put((x, h - 1, -81), ROCK);
            }
        }
        for x in -15..n {
            if x < -10 {
                self.put((x, -10 - (x + 15), -77), ROCK);
            }
            self.put(
                (x, -9 - (x + 15).min(4), -77),
                if x == -10 || x >= 0 && x % 12 == 0 {
                    repeater("west")
                } else {
                    DUST.into()
                },
            );
        }
        for g in (0..n).step_by(4) {
            self.put((g - 2, -15, -75), repeater("west"));
            for i in 0..=7 {
                self.put(
                    (g - 1, -15 + i, -75),
                    match i % 4 {
                        1 => TORCH,
                        3 => SLEEP,
                        _ => ROCK,
                    },
                );
            }
            self.put((g - 1, -13, -76), repeater("north"));
            self.put((g, -8, -75), repeater("west"));
            let mut last = -81;
            for Bank { gate, gap, row, .. } in BANKS {
                let z = -gate - 2;
                let mut left = gap;
                for t in last + 1..z {
                    if t == -75 {
                        self.put((g + 1, -8, t), SUB);
                        left -= 2;
                    } else {
                        let d = if t < -75 {
                            (left - 2).min(8)
                        } else {
                            left.min(8)
                        };
                        self.put(
                            (g + 1, -8, t),
                            if d == 0 {
                                DUST.into()
                            } else {
                                delay("north", d)
                            },
                        );
                        left -= d;
                    }
                }
                assert_eq!(left, 0);
                last = z;
                self.put((g + 1, -8, z), DUST);
                self.put((g + 2, -8, z), repeater("west"));
                for i in 0..5 {
                    self.put(
                        (g + 3, -8 + i, z),
                        match i {
                            1 => TORCH,
                            3 => SLEEP,
                            _ => ROCK,
                        },
                    );
                }
                let h = -4 + row;
                if h == -3 {
                    self.put((g + 3, h, z), DUST);
                }
                self.put((g + 2, h, z), DUST);
                if gate < 50 {
                    self.put((g + 1, h, z), DUST);
                }
            }
        }
    }
}
