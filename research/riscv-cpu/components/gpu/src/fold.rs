use super::*;
pub const WIDTH: i32 = 372;
const FLOOR: i32 = 14;
fn map((x, y, z): Point) -> Point {
    let i = x.max(0) / WIDTH;
    (
        if i % 2 == 0 {
            x - i * WIDTH
        } else {
            (i + 1) * WIDTH - 1 - x
        },
        y + i * FLOOR,
        z,
    )
}
pub fn mirrored(s: String, a: &str, b: &str) -> String {
    if s.starts_with("minecraft:redstone_wire") {
        return s;
    }
    if s.contains(a) {
        s.replace(a, b)
    } else if s.contains(b) {
        s.replace(b, a)
    } else {
        s
    }
}
impl BuiltTile {
    pub fn folded(mut self) -> Self {
        let last = self.outputs.values().next().unwrap()[0].0;
        let mut bends = Vec::new();
        for x in (WIDTH..last).step_by(WIDTH as usize) {
            for (&(_, y, z), s) in self.blocks.range((x, -7, i32::MIN)..=(x, 0, i32::MAX)) {
                if (y == 0 || y == -7)
                    && s.starts_with("minecraft:redstone_wire")
                    && self
                        .blocks
                        .get(&(x - 1, y, z))
                        .is_some_and(|s| s.starts_with("minecraft:redstone_wire"))
                {
                    bends.push((x, y, z));
                }
            }
        }
        let mut out = BuiltTile::default();
        for (p, s) in self.blocks {
            let s = if p.0 >= 0 && p.0 / WIDTH % 2 == 1 {
                mirrored(s, "west", "east")
            } else {
                s
            };
            assert!(out.blocks.insert(map(p), s).is_none());
        }
        for (b, y, z) in bends {
            let mut bend = BuiltTile::default();
            if y == 0 {
                bend.rise()
            } else {
                bend.drop_return()
            }
            let flip = b / WIDTH % 2 == 0;
            for ((i, j, k), s) in bend.blocks {
                let x = if flip { -1 - i } else { WIDTH + i };
                out.put(
                    (x, (b / WIDTH - 1) * FLOOR + y + j, z + k),
                    if flip { mirrored(s, "east", "west") } else { s },
                );
            }
        }
        for pins in self.outputs.values_mut() {
            for p in pins {
                *p = map(*p)
            }
        }
        out.inputs = self.inputs;
        out.outputs = self.outputs;
        out.finish(&self.name, self.latency_gt + 12 * (last / WIDTH) as u32)
    }
    fn rise(&mut self) {
        self.rep((0, 0, 0), "west");
        for i in 0..=10 {
            self.wire((i + 1, i, 0))
        }
        self.rep((12, 10, 0), "west");
        for j in 10..=14 {
            self.put(
                (13, j, 0),
                if j % 2 == 0 {
                    ROCK
                } else if j == 13 {
                    "minecraft:redstone_torch[lit=false]"
                } else {
                    TORCH
                },
            )
        }
        for i in 0..=12 {
            if i % 12 == 0 {
                self.rep((i, 14, 0), "east")
            } else {
                self.wire((i, 14, 0))
            }
        }
    }
    fn drop_return(&mut self) {
        for x in 0..=40 {
            if x % 12 == 0 {
                self.rep((x, 14, 0), "west")
            } else {
                self.wire((x, 14, 0))
            }
        }
        self.wire((40, 14, 1));
        self.wire((40, 14, 2));
        self.rep((39, 14, 2), "east");
        for i in 0..=7 {
            for (x, y) in [(38 - i, 14 - i), (29 - i, 7 - i)] {
                self.put((x, y - 1, 2), ROCK);
                self.wire((x, y, 2))
            }
        }
        self.rep((30, 7, 2), "east");
        self.wire((22, 0, 1));
        for i in 0..=22 {
            if i % 10 == 0 {
                self.rep((i, 0, 0), "east")
            } else {
                self.wire((i, 0, 0))
            }
        }
    }
}
