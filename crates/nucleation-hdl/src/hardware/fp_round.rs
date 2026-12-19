//! Two blocks per bit. The only vertical dependency of an increment is
//! whether any lower bit was zero. Accumulate that condition up one stair.
use super::*;
const LIME: &str = "minecraft:lime_concrete";
const GREEN: &str = "minecraft:green_concrete";
const KILL: &str = "minecraft:yellow_concrete";
impl Board {
    pub(super) fn rounder(&mut self) -> Result<(), HdlError> {
        self.color = LIME;
        for j in 0..24 {
            let y = 60 + 2 * j;
            let n = format!("window_{j}");
            let x = lane(j);
            self.dust((x, y, 142), &n)?;
            for u in x + 1..=if j == 0 {
                X
            } else if j == 1 {
                102
            } else {
                96
            } {
                if u == x + 1 || u == 95 || u == 108 || u == X {
                    self.rep((u, y, 142), "west")?;
                } else {
                    self.dust((u, y, 142), &n)?;
                }
            }
            if j == 1 {
                self.rep((102, y, 143), "north")?;
                for z in 144..=148 {
                    self.dust((102, y - (z - 144).min(2), z), &n)?;
                }
                for x in 103..X {
                    if x == 108 {
                        self.rep((x, 60, 148), "west")?;
                    } else {
                        self.dust((x, 60, 148), &n)?;
                    }
                }
                self.rep((X, 60, 148), "west")?;
            }
        }
        self.color = GREEN;
        self.header()?;
        self.mask()?;
        // Seed with !increment. Every lower zero also kills the carry.
        self.color = KILL;
        for x in 99..=X {
            if x == X || x == 111 {
                self.rep((x, 60, 154), "east")?;
            } else {
                self.dust((x, 60, 154), "pack_60_154")?;
            }
        }
        for z in 150..154 {
            if z == 152 {
                self.rep((99, 60, z), "south")?;
            } else {
                self.dust((99, 60, z), if z < 152 { "kill" } else { "pack_60_154" })?;
            }
        }
        self.increment(96, 62, 145, 31, "y", "kill")?;
        for i in 0..32 {
            let y = 62 + 2 * i;
            self.color = GREEN;
            if i < 31 {
                self.rep((96, y, 143), "north")?;
                if i < 23 {
                    self.on((96, y, 144), SUB)?;
                    self.rep((95, y, 144), "west")?;
                } else {
                    self.dust((96, y, 144), &format!("inverted_{i}"))?;
                }
            }
            // Sign and the quiet-NaN override arrive from the east.
            let p = (101, y, 160);
            self.dust(p, &format!("y_{i}"))?;
            self.t.outputs.entry("y".into()).or_default().push(p);
        }
        Ok(())
    }
    // Complement both XOR inputs. That lets us distribute !carry with a
    // single shared one-way OR of lower zero bits. The seed sits two levels
    // below the low bit at (x+3, bottom-2, z+5). No seed means add one.
    pub(super) fn increment(
        &mut self,
        x: i32,
        bottom: i32,
        z: i32,
        width: i32,
        tag: &str,
        kill: &str,
    ) -> Result<(), HdlError> {
        let mut col = z + 5;
        for i in 0..width {
            let y = bottom + i * 2;
            let inv = format!("{tag}_inv_{i}");
            let out = format!("{tag}_{i}");
            self.rep((x, y, z), "north")?;
            self.put((x, y, z + 1), LIME)?;
            self.put(
                (x, y, z + 2),
                "minecraft:redstone_wall_torch[facing=south,lit=true]",
            )?;
            self.color = LIME;
            for w in z + 3..=z + 8 {
                self.dust((x, y, w), &inv)?;
            }
            self.dust((x + 1, y, z + 8), &inv)?;
            self.dust((x + 2, y, z + 8), &inv)?;
            self.color = GLASS;
            self.dust((x + 4, y - 1, col), kill)?;
            self.color = KILL;
            for w in col..=z + 8 {
                self.dust((x + 5, y, w), kill)?;
            }
            if i + 1 < width {
                self.dust((x + 1, y, col), &inv)?;
                self.rep((x + 2, y, col), "west")?;
                self.color = GLASS;
                self.dust((x + 3, y, col), kill)?;
                if i % 4 == 3 {
                    self.rep(
                        (x + 3, y, z + 6),
                        if col == z + 5 { "north" } else { "south" },
                    )?;
                    col = 2 * (z + 6) - col;
                    self.dust((x + 3, y, col), kill)?;
                }
            }
            self.color = LIME;
            let n = format!("{tag}_parity_{i}");
            for u in x + 2..=x + 5 {
                self.dust((u, y, z + 10), &n)?;
                if u == x + 2 || u == x + 5 {
                    self.rep((u, y, z + 9), "north")?;
                    self.dust((u, y, z + 11), &n)?;
                } else {
                    self.on((u, y, z + 11), SUB)?;
                    self.rep((u, y, z + 12), "north")?;
                    self.dust((u, y, z + 13), &out)?;
                }
            }
            self.rep((x + 4, y, z + 14), "north")?;
            self.dust((x + 4, y, z + 15), &out)?;
        }
        Ok(())
    }
    fn mask(&mut self) -> Result<(), HdlError> {
        self.color = SELECT;
        for x in 94..=X {
            if x == X || x == 110 || x == 97 {
                self.rep((x, 54, 142), "east")?;
            } else {
                self.dust((x, 54, 142), "pack_54_142")?;
            }
        }
        self.color = GLASS;
        self.dust((94, 55, 143), "pack_54_142")?;
        let mut col = 144;
        for i in 0..26 {
            let y = 56 + 2 * i;
            if i > 0 {
                self.dust((93, y - 1, col), "pack_54_142")?;
            }
            self.dust((94, y, col), "pack_54_142")?;
            if i % 4 == 3 {
                self.rep((94, y, 145), if col == 144 { "north" } else { "south" })?;
                col = 2 * 145 - col;
                self.dust((94, y, col), "pack_54_142")?;
            } else if col != 144 {
                self.dust((94, y, 145), "pack_54_142")?;
                self.dust((94, y, 144), "pack_54_142")?;
            }
        }
        Ok(())
    }
}
impl Board {
    // Eight parallel risers over the exponent bus. Each bit has the
    // same ascent, and the shared masks land next to the fraction bank.
    fn header(&mut self) -> Result<(), HdlError> {
        for i in 0..8 {
            let n = format!("exponent_{i}");
            let y = 30 + 2 * i;
            // Three blocks per riser. Leave the gap at z=118 for underflow.
            let z = [109, 112, 115, 120, 123, 126, 129, 132][i as usize];
            self.color = GREEN;
            self.rep((105, y, 133), "west")?;
            self.dust((106, y, 133), &n)?;
            for w in z..=133 {
                let p = (107, y, w);
                if (132 - w) % 12 == 4 && w > z {
                    self.rep(p, "south")?;
                } else {
                    self.dust(p, &n)?;
                }
            }
            for x in 108..=111 {
                if x == 109 {
                    self.rep((x, y, z), "west")?;
                } else {
                    self.dust((x, y, z), &n)?;
                }
            }
            self.color = GLASS;
            let mut col = 112;
            for t in 0..=39 {
                let h = y + 2 * t;
                if t > 0 {
                    self.dust((col, h - 1, z + 1), &n)?;
                }
                self.dust((col, h, z), &n)?;
                if t > 0 && t % 6 == 0 {
                    self.rep((113, h, z), if col == 112 { "west" } else { "east" })?;
                    col = 226 - col;
                    self.dust((col, h, z), &n)?;
                }
            }
            self.color = GREEN;
            let h = y + 78;
            self.rep((111, h, z), "east")?;

            for w in z..=142 {
                if (w - z) % 12 == 9 && w != 142 {
                    self.rep((110, h, w), "north")?;
                } else {
                    self.dust((110, h, w), &n)?;
                }
            }
            for x in 96..110 {
                let p = (x, h, 142);
                if x == 107 {
                    self.rep(p, "east")?;
                } else if x == 106 {
                    self.on(
                        p,
                        "minecraft:comparator[facing=east,mode=subtract,powered=false]",
                    )?;
                } else if x == 105 {
                    self.rep(p, "east")?;
                } else if x < 106 {
                    self.dust(p, &format!("header_{i}"))?;
                } else {
                    self.dust(p, &n)?;
                }
            }
        }
        for i in 0..2 {
            let (y, z) = header_pin(i);
            let (x, d) = if i == 0 { (106, 1) } else { (102, -1) };
            let n = format!("pack_{y}_{z}");
            self.color = SELECT;
            for u in x..=X {
                if u == X || u == x + 1 {
                    self.rep((u, y, z), "east")?;
                } else {
                    self.dust((u, y, z), &n)?;
                }
            }
            for k in 1..4 {
                self.color = if k == 3 { GLASS } else { SELECT };
                self.dust((x, y, z + k * d), &n)?;
            }
            let v = z + 4 * d;
            let mut col = x;
            self.color = GLASS;
            for j in 0..=10 {
                let h = y + 2 * j;
                if j > 0 {
                    self.dust(
                        if j == 1 {
                            (col, h - 1, v + d)
                        } else {
                            (col, h - 1, v - d)
                        },
                        &n,
                    )?;
                }
                self.dust((col, h, v), &n)?;
                if j == 5 {
                    self.rep((x + d, h, v), if d == 1 { "west" } else { "east" })?;
                    col = x + 2 * d;
                    self.dust((col, h, v), &n)?;
                } else if j > 5 {
                    self.dust((x + d, h, v), &n)?;
                    self.dust((x, h, v), &n)?;
                }
                if j >= 3 {
                    self.rep((x, h, v + d), if d == 1 { "north" } else { "south" })?;
                }
            }
        }
        Ok(())
    }
}
