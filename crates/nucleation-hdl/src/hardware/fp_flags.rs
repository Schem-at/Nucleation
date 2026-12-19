//! Sign and IEEE special cases. Combine the operand flags at the
//! inputs, then use the detector's empty flag to catch infinity × zero.
use super::*;
pub(super) const PINK: &str = "minecraft:pink_concrete";
pub(super) const SPECIAL: (i32, i32) = (50, 106);
pub(super) const NAN_OUT: Point = (104, 106, 157);
pub(super) const SIGN_OUT: Point = (104, 124, 160);
const SUB_X: &str = "minecraft:comparator[facing=west,mode=subtract,powered=false]";
impl Board {
    pub(super) fn input_flags(&mut self) -> Result<(), HdlError> {
        self.color = PINK;
        // Twin subtractors share the OR of the two signs. Each side
        // cancels its own input, leaving only the opposite sign.
        for z in -9..=-6 {
            self.dust((28, 62, z), "sign_pair")?;
            if z == -9 || z == -6 {
                self.rep((27, 62, z), "west")?;
                self.dust((29, 62, z), "sign_pair")?;
            } else {
                self.on((29, 62, z), SUB_X)?;
                self.rep((30, 62, z), "west")?;
                self.dust((31, 62, z), "negative")?;
            }
        }
        for x in 32..=115 {
            let h = 62 - (x - 33).clamp(0, 12) - (x - 47).clamp(0, 2);
            if (x - 32) % 14 == 0 || x == 113 {
                self.rep((x, h, -7), "west")?;
            } else {
                self.dust((x, h, -7), "negative")?;
            }
        }
        // A finite exponent suppresses its own fraction. The same
        // finite tap drives a torch above the pair for infinity or NaN.
        for r in [-24, -18] {
            for z in r - 3..=r - 2 {
                self.dust((77, 38, z), &format!("not_max_{r}"))?;
            }
            self.rep((77, 38, r - 1), "north")?;
            self.on((77, 38, r), SUB_X)?;
            self.rep((78, 38, r), "west")?;
            self.dust((79, 38, r), "nan_input")?;
            self.dust((80, 38, r), "nan_input")?;
            self.rep((78, 38, r - 4), "west")?;
            self.put((79, 38, r - 4), PINK)?;
            self.put((79, 39, r - 4), "minecraft:redstone_torch[lit=true]")?;
        }
        for z in -24..=-18 {
            self.dust((81, 38, z), "nan_input")?;
            self.dust((79, 41, z - 4), "special")?;
        }
        self.dust((80, 41, -22), "special")?;
        self.dust((81, 41, -22), "special")?;
        for (n, base, r, target, col, turn) in [
            ("special", 41, -22, 50, 112, 5),
            ("nan_input", 38, -18, 52, 110, 9),
        ] {
            for x in 82..=col {
                if matches!(x, 82 | 96 | 108) {
                    self.rep((x, base, r), "west")?;
                } else {
                    self.dust((x, base, r), n)?;
                }
            }
            for z in r + 1..=turn {
                let h = (base + (z + 10).clamp(0, 10) + (z - 2).max(0)).min(target);
                if matches!(z, -11 | 1) {
                    self.rep((col, h, z), "north")?;
                } else {
                    self.dust((col, h, z), n)?;
                }
            }
            for x in col + 1..=115 {
                self.dust((x, target, turn), n)?;
            }
        }
        for (n, y, start, end) in [
            ("negative", 48, -7, 84),
            ("special", 50, 5, 106),
            ("nan_input", 52, 9, 82),
        ] {
            for z in start + 1..=end {
                if z == start + 1 || (start < 0 && z == 4) || (z >= 13 && (z + 15) % 14 == 0) {
                    self.rep((115, y, z), "north")?;
                } else {
                    self.dust((115, y, z), n)?;
                }
            }
        }
        let (y, z) = SPECIAL;
        self.dust((X - 1, y, z), "special")?;
        self.rep((X, y, z), "west")?;
        self.exception_outputs()
    }

    fn exception_outputs(&mut self) -> Result<(), HdlError> {
        // Detect infinity times zero beside the empty-product line.
        // The subtractor passes empty only when special is high.
        self.rep((114, 50, 70), "east")?;
        self.put((113, 50, 70), PINK)?;
        self.put(
            (112, 50, 70),
            "minecraft:redstone_wall_torch[facing=west,lit=true]",
        )?;
        for x in 109..=111 {
            self.dust((x, 50, 70), "ordinary")?;
        }
        for z in 71..=78 {
            self.dust((109, 50, z), "ordinary")?;
        }
        self.rep((110, 50, 78), "west")?;
        self.rep((112, 56, 70), "east")?;
        for z in 70..=77 {
            self.dust((111, (56 - z + 70).max(50), z), "empty_tap")?;
        }
        self.on((111, 50, 78), SUB)?;
        self.rep((111, 50, 79), "north")?;
        self.rep((114, 52, 82), "east")?;
        self.dust((113, 52, 82), "nan")?;
        self.dust((112, 51, 82), "nan")?;
        for z in 80..=82 {
            self.dust((111, 50, z), "nan")?;
        }
        self.rep((111, 50, 83), "north")?;
        for x in 105..=111 {
            self.dust((x, 50, 84), "nan")?;
        }
        self.rep((114, 48, 84), "east")?;
        for x in 109..=113 {
            self.dust((x, 48, 84), "negative")?;
        }
        // Raise both flags over the normalization adder, then cancel
        // the sign of every NaN before the final pair of risers.
        for (x, y, n) in [(105, 50, "nan"), (109, 48, "negative")] {
            for z in 85..=106 {
                let h = (y + (z - 86).clamp(0, 12) + (z - 100).max(0)).min(64);
                if z == 85 || z == 99 {
                    self.rep((x, h, z), "north")?;
                } else {
                    self.dust((x, h, z), n)?;
                }
            }
        }
        for x in 105..=107 {
            self.dust((x, 64, 107), "nan")?;
        }
        self.rep((108, 64, 107), "west")?;
        self.on((109, 64, 107), SUB)?;
        for (x, z_end, n) in [(106, 157, "nan"), (109, 160, "sign")] {
            for z in 108..=z_end {
                if (z - 108) % 14 == 0 {
                    self.rep((x, 64, z), "north")?;
                } else {
                    self.dust((x, 64, z), n)?;
                }
            }
        }
        for x in 106..109 {
            self.dust((x, 64, 160), "sign")?;
        }
        // Keep the sign riser on x=106 as it passes the quiet bit at
        // y=106. Both leave from x=104, two blocks from the output dust.
        for ((end, y, z), n) in [(NAN_OUT, "nan"), (SIGN_OUT, "sign")] {
            self.color = PINK;
            self.rep((105, 64, z), "east")?;
            self.color = GLASS;
            let mut x = 104;
            for h in (64..=y).step_by(2) {
                if h > 64 {
                    self.dust((x, h - 1, z - 1), n)?;
                }
                self.dust((x, h, z), n)?;
                let refresh = if z == SIGN_OUT.2 {
                    matches!(h, 72 | 80 | 88 | 96 | 104 | 116)
                } else {
                    h > 64 && (h - 64) % 10 == 0
                };
                if refresh {
                    self.rep((105, h, z), if x == 104 { "west" } else { "east" })?;
                    x = 210 - x;
                    self.dust((x, h, z), n)?;
                }
            }
            debug_assert_eq!(x, end);
            self.color = PINK;
            for w in z..=160 {
                self.dust((103, y, w), n)?;
            }
            self.rep((102, y, 160), "east")?;
        }
        Ok(())
    }
}
