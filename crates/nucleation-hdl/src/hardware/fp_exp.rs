//! Exponent classification, carry-cancel sum and bias, and normalization.
//! The low bit of an all-zero exponent is set on the input rail. The
//! separate hidden-bit collectors still see the original exponent.
use super::*;
use crate::hardware::CarryCancelAdder;
const VIOLET: &str = "minecraft:purple_concrete";
impl Board {
    pub(super) fn exponent_lane(
        &mut self,
        x: i32,
        y: i32,
        r: i32,
        n: &str,
        inner: bool,
    ) -> Result<(), HdlError> {
        let color = self.color;
        let turn = if inner { 70 } else { 74 };
        for u in x + 1..=turn {
            // Leave the reduction taps on dust. Isolate the zero injection
            // at x=39 from the original bit before feeding the adder.
            if matches!(u, 11 | 23 | 38 | 48 | 59 | 68) {
                self.rep((u, y, r), "west")?;
            } else {
                self.dust((u, y, r), n)?;
            }
        }
        if inner {
            for z in r - 3..r {
                self.dust((70, y, z), n)?;
            }
            for u in 71..=74 {
                self.dust((u, y, r - 3), n)?;
            }
        }
        self.rep((75, y, if inner { -21 } else { -24 }), "west")?;
        // Descending wired OR. Only an exponent of zero injects a one at bit zero.
        let any = format!("any_{r}");
        let at = 20 + 60 - y + if y <= 52 { 2 } else { 0 };
        self.rep((at, y, r - 1), "south")?;
        self.dust((at, y, r - 2), &any)?;
        if y > 46 {
            self.dust((at + 1, y - 1, r - 2), &any)?;
        }
        if y == 54 {
            self.rep((at + 2, 53, r - 2), "west")?;
            self.dust((at + 3, 53, r - 2), &any)?;
        }
        if y == 46 {
            self.rep((37, 46, r - 2), "west")?;
            self.put((38, 46, r - 2), color)?;
            self.put(
                (39, 46, r - 2),
                "minecraft:redstone_wall_torch[facing=east,lit=true]",
            )?;
            self.dust((39, 46, r - 1), n)?;
        }
        // The opposite reduction detects a non-255 exponent.
        let flag = format!("not_max_{r}");
        self.rep((50, y, r - 1), "south")?;
        self.put((50, y, r - 2), color)?;
        self.put(
            (50, y, r - 3),
            "minecraft:redstone_wall_torch[facing=north,lit=true]",
        )?;
        self.color = GLASS;
        self.dust((50, y, r - 4), &flag)?;
        if y > 46 {
            self.dust((49, y - 1, r - 4), &flag)?;
        }
        self.color = color;
        if y == 60 {
            for u in 51i32..=77 {
                let h = 60 - (u - 52).clamp(0, 12) - (u - 66).clamp(0, 10);
                if u == 51 || u == 65 {
                    self.rep((u, h, r - 4), "west")?;
                } else {
                    self.dust((u, h, r - 4), &flag)?;
                }
            }
        }
        Ok(())
    }
    pub(super) fn exponent(&mut self) -> Result<(), HdlError> {
        self.color = VIOLET;
        for (name, width, x, z) in [("sum", 9, 75, -24), ("bias", 10, 96, -21)] {
            let mut tile = CarryCancelAdder::new(width).build()?.tile()?;
            for p in tile.inputs.values().flatten() {
                tile.build.cells.remove(p);
            }
            tile.inputs.clear();
            tile.outputs.clear();
            for state in tile.build.cells.values_mut() {
                if state.ends_with("_concrete") {
                    *state = VIOLET.into();
                }
            }
            if name == "bias" {
                for i in 0..10 {
                    if (-152_i32) & (1 << i) != 0 {
                        tile.build
                            .cells
                            .insert((1, 2 * i, 3), "minecraft:redstone_block".into());
                    }
                }
            }
            self.t.place(name, &tile, (x, 46, z))?;
        }
        for i in 0..9 {
            self.rep((93, 46 + 2 * i, -21), "west")?;
            for u in 94..=95 {
                self.dust((u, 46 + 2 * i, -21), &format!("sum_{i}"))?;
            }
            self.rep((96, 46 + 2 * i, -21), "west")?;
        }
        for i in 0..10 {
            // The upper exponent bank drops below the product taps.
            // Stagger the landings to keep the lower stair unobstructed.
            let y = 2 * i;
            let n = format!("base_{i}");
            self.rep((114, y + 46, -18), "west")?;
            let col = 119 + 2 * (i % 2);
            for x in 115..=col {
                self.dust((x, y + 46, -18), &n)?;
            }
            self.rep((col, y + 46, -17), "north")?;
            let mut w = -16;
            self.dust((col, y + 46, w), &n)?;
            for k in 1..=46 {
                w += 1;
                self.dust((col, y + 46 - k, w), &n)?;
                if k % 12 == 0 {
                    self.rep((col, y + 46 - k, w + 1), "north")?;
                    self.dust((col, y + 46 - k, w + 2), &n)?;
                    w += 2;
                }
            }
            if col == 121 {
                self.rep((col, y, w + 1), "north")?;
                w += 2;
                self.dust((col, y, w), &n)?;
            }
            for x in 103..col {
                if x == col - 1 || x == 108 {
                    self.rep((x, y, w), "east")?;
                } else {
                    self.dust((x, y, w), &n)?;
                }
            }
            for z in w + 1..=59 {
                if z == 47 || (z == 59 && i % 2 == 0) {
                    self.rep((103, y, z), "north")?;
                } else {
                    self.dust((103, y, z), &n)?;
                }
            }
            let x = if i % 2 == 0 { 103 } else { 105 };
            if x == 105 {
                self.rep((104, y, 59), "west")?;
                self.dust((105, y, 59), &n)?;
            }
            self.dust((x, y, 60), &n)?;
            let mut w = 60;
            for k in 1..=30 {
                w += 1;
                self.dust((x, y + k, w), &n)?;
                if k % 12 == 0 {
                    self.rep((x, y + k, w + 1), "north")?;
                    self.dust((x, y + k, w + 2), &n)?;
                    w += 2;
                }
            }
            for u in 103..=x {
                if u == 104 {
                    self.rep((u, y + 30, w + 1), "east")?;
                } else {
                    self.dust((u, y + 30, w + 1), &n)?;
                }
            }
            for z in w + 2..=100 {
                if z == 100 {
                    self.rep((103, y + 30, z), "north")?;
                } else {
                    self.dust((103, y + 30, z), &n)?;
                }
            }
        }
        self.normalizer()
    }

    // Compute exponent minus one. The high bit selects gradual underflow.
    fn normalizer(&mut self) -> Result<(), HdlError> {
        let tile = CarryCancelAdder::new(10).build()?.tile()?;
        let rotate = |(x, y, z): Point| (103 - z, y + 30, x + 100);
        for (p, state) in tile.build.cells {
            if state.contains(":lever") {
                continue;
            }
            let state = if p == (9, -2, 3) {
                "minecraft:redstone_block".into()
            } else if state.ends_with("_concrete") {
                VIOLET.into()
            } else {
                south(&state)
            };
            self.put(rotate(p), &state)?;
        }
        for (p, n) in tile.build.labels {
            self.t.build.labels.insert(rotate(p), format!("normal.{n}"));
        }
        // The priority bank already drives the adder pitch. Invert the
        // five CLZ bits in place to get the leading position.
        self.color = P;
        for i in 0..5 {
            let y = 30 + 2 * i;
            let n = format!("pos_{i}");
            for x in 108..=113 {
                self.dust((x, y, 60), &format!("clz{i}"))?;
            }
            self.put((107, y, 60), P)?;
            self.put(
                (106, y, 60),
                "minecraft:redstone_wall_torch[facing=west,lit=true]",
            )?;
            for x in 101..=105 {
                self.dust((x, y, 60), &n)?;
            }
            self.dust((101, y, 61), &n)?;
            self.dust((101, y, 62), &n)?;
            self.dust((100, y, 62), &n)?;
            for z in 63..=100 {
                if matches!(z, 69 | 84 | 100) {
                    self.rep((100, y, z), "north")?;
                } else {
                    self.dust((100, y, z), &n)?;
                }
            }
        }
        // Bit nine bypasses the incrementer, retaining the underflow flag
        // when the lower bits wrap from all ones to zero.
        self.increment(100, 30, 118, 9, "exponent", "bias_kill")?;
        self.color = VIOLET;
        for i in 0..10 {
            let y = 30 + 2 * i;
            let z = 118;
            let n = format!("exponent_{i}");
            if i == 9 {
                self.rep((101, y, 118), "north")?;
                for x in 101..X {
                    if x == 110 {
                        self.rep((x, y, z), "west")?;
                    } else {
                        self.dust((x, y, z + i32::from(x <= 103)), &n)?;
                        if x == 103 {
                            self.dust((x, y, z), &n)?;
                        }
                    }
                }
                self.rep((X, y, z), "west")?;
                continue;
            }

            // Read the incremented exponent before its output mask. A
            // single zero among bits 0..7 cancels the 255 decode.
            let end = if i == 8 { 140 } else { 136 };
            for w in 134..=end {
                if w == 134 {
                    self.rep((104, y, w), "north")?;
                } else {
                    self.dust((104, y, w), &n)?;
                }
            }
            self.rep((105, y, end), "west")?;
            if i < 8 {
                self.put((106, y, end), VIOLET)?;
                self.put(
                    (107, y, end),
                    "minecraft:redstone_wall_torch[facing=east,lit=true]",
                )?;
                self.color = GLASS;
                if i > 0 {
                    self.dust((108, y - 1, 137), "below_255")?;
                }
                self.dust((108, y, 136), "below_255")?;
                self.color = VIOLET;
            } else {
                for x in 106i32..=112 {
                    self.dust((x, 46 - (x - 109).clamp(0, 2), 140), &n)?;
                }
                for z in 138..=140 {
                    self.dust((113, 44, z), &n)?;
                }
                self.rep((113, 44, 137), "south")?;
            }
        }
        // Either the low byte is all ones or bit 8 is high. Negative
        // exponents are suppressed once, downstream of this OR.
        self.rep((109, 44, 136), "west")?;
        self.put((110, 44, 136), VIOLET)?;
        self.put(
            (111, 44, 136),
            "minecraft:redstone_wall_torch[facing=east,lit=true]",
        )?;
        for x in 112..X {
            self.dust((x, 44, 136), "range")?;
        }
        self.rep((X, 44, 136), "west")?;
        Ok(())
    }
}

impl super::super::Fp32Mul {
    /// LSB-first contacts on the exponent rails. The bias and normalized
    /// exponent-minus-one values use ten-bit two's complement.
    pub fn exponent_probes() -> [(&'static str, Vec<Point>); 8] {
        let bus = |x, z, n| (0..n).map(|i| (x, 46 + 2 * i, z)).collect();
        [
            ("raw_a", bus(19, -24, 8)),
            ("raw_b", bus(19, -18, 8)),
            ("eff_a", bus(74, -24, 8)),
            ("eff_b", bus(74, -21, 8)),
            ("sum_exp", bus(92, -21, 9)),
            ("bias", bus(113, -18, 10)),
            ("clz", super::lead::contacts()),
            ("em1", (0..10).map(|i| (100, 30 + 2 * i, 117)).collect()),
        ]
    }
}
