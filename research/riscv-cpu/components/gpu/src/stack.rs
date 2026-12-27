use crate::{slice::*, BuiltTile, ROCK, TORCH};
pub const TURN: i32 = 255;
pub const X: i32 = 218;
pub const Z: i32 = -240;
impl Board {
    // A 19-block climb in three repeater delays. Restore at the top of
    // each alternating glass staircase. Four stages fit the deck spacing.
    pub fn express(&mut self, x: i32, y: i32, z: i32, d: i32) {
        for dy in 1..=10 {
            self.t.wire((x + d * (1 - dy % 2), y + dy, z));
        }
        self.t
            .rep((x + 2 * d, y + 10, z), if d > 0 { "west" } else { "east" });
        self.t.put((x + 3 * d, y + 10, z), ROCK);
        for dy in 11..=19 {
            self.t.wire((x + d * (4 - dy % 2), y + dy, z));
        }
        self.t
            .rep((x + 2 * d, y + 19, z), if d > 0 { "east" } else { "west" });
        self.t
            .rep((x + d, y + 19, z), if d > 0 { "east" } else { "west" });
        self.t.put((x, y + 19, z), ROCK);
    }

    pub fn lower(&mut self) -> (Board, Board) {
        let mut mid = Board::new();
        let mut top = Board::new();
        for i in [
            2, 3, 17, 18, 20, 27, 30, 32, 33, 36, 37, 38, 39, 43, 45, 46, 51,
        ] {
            let m = self.m(i);
            let second = !matches!(i, 20 | 27 | 30 | 43);
            let third = !matches!(i, 38 | 45 | 46);
            let x = i as i32 * 4;
            if second {
                mid.resume(i, m, 0)
            }
            if third {
                top.resume(i, m, 0)
            }
            for b in bits(m) {
                let wide = matches!(i, 39 | 51);
                let z = TURN + if wide { 4 + b } else { 2 + 2 * b };
                let d = if wide && b % 2 != 0 || matches!(i, 2 | 30 | 32) {
                    -1
                } else {
                    1
                };
                self.along(i, b, self.z(i), z - 1);
                self.t.put((x, b * 2, z), ROCK);
                self.t
                    .rep((x + d, b * 2, z), if d > 0 { "west" } else { "east" });
                for h in 0..=if third { 160 } else { 76 } {
                    let start = if i == 27 { 28 } else { 0 };
                    if matches!(i, 2 | 3 | 27 | 32 | 33) && h > start && h <= start + 76 {
                        if (h - start - 1) % 19 == 0 {
                            self.express(x + 2 * d, h - 1 + b * 2, z, d);
                        }
                        continue;
                    }
                    self.t.put(
                        (x + 2 * d, h + b * 2, z),
                        if h % 2 == 0 {
                            ROCK
                        } else if h % 4 == 1 {
                            TORCH
                        } else {
                            "minecraft:redstone_torch[lit=false]"
                        },
                    );
                }
                for (h, on) in [(76, second), (160, third)] {
                    if !on {
                        continue;
                    }
                    self.t
                        .rep((x + d, h + b * 2, z), if d > 0 { "east" } else { "west" });
                    self.t.wire((x, h + b * 2, z));
                    self.along(i, b + h / 2, z, TURN);
                }
            }
        }
        (mid, top)
    }
    pub fn lift(&mut self, other: &mut Board, i: usize) {
        let m = self.m(i);
        let x = i as i32 * 4;
        let base = self.z(i) + 2;
        let end = base + (64 - m.leading_zeros() as i32 - m.trailing_zeros() as i32) * 2;
        for b in bits(m) {
            let z = base + 2 * (b - m.trailing_zeros() as i32);
            self.along(i, b, self.z(i), z - 1);
            self.t.put((x, b * 2, z), ROCK);
            self.t.rep((x + 1, b * 2, z), "west");
            for h in 0..=84 {
                self.t.put(
                    (x + 2, h + b * 2, z),
                    if h % 2 == 0 {
                        ROCK
                    } else if h % 4 == 1 {
                        TORCH
                    } else {
                        "minecraft:redstone_torch[lit=false]"
                    },
                );
            }
            self.t.rep((x + 1, 84 + b * 2, z), "east");
            self.t.wire((x, 84 + b * 2, z));
            self.along(i, b + 42, z, end);
        }
        other.resume(i, m, end);
    }
}
pub fn mount(t: &mut BuiltTile, board: Board, level: i32) {
    let pos = |(x, y, z): crate::Point| {
        (
            X + if level == 0 { z - TURN } else { -z },
            level + y + 8,
            Z + x,
        )
    };
    for (key, pins) in board.t.inputs {
        t.inputs.insert(key, pins.into_iter().map(pos).collect());
    }
    for (key, pins) in board.t.outputs {
        t.outputs.insert(key, pins.into_iter().map(pos).collect());
    }
    for (p, s) in board.t.blocks {
        let state = if s.starts_with("minecraft:redstone_wire") {
            s
        } else {
            let (n, f) = if level == 0 {
                ("west", "east")
            } else {
                ("east", "west")
            };
            s.replace("north", "N")
                .replace("south", "S")
                .replace("west", "north")
                .replace("east", "south")
                .replace('N', n)
                .replace('S', f)
        };
        t.put(pos(p), state)
    }
}
