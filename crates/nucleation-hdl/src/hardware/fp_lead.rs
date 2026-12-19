//! Leading product bit for binary32. Only bits 23..47 participate.
//! One pair per four levels, with a lone even input in the top cell.
use super::*;

// Even and odd here refer to the index within product[47:23].
pub(super) fn input_x(product_bit: i32) -> i32 {
    if product_bit % 2 == 1 {
        103
    } else {
        101
    }
}

pub(super) fn contacts() -> Vec<Point> {
    (0..5)
        .map(|i| (114, 30 + 2 * i, 60))
        .chain([(116, 56, 76)])
        .collect()
}

impl Board {
    // Each turn drops four blocks. A diode separates consecutive prefix
    // taps. On the five OR columns only alternate turns need a refresh.
    fn turn(
        &mut self,
        x: i32,
        y: i32,
        z: i32,
        dx: i32,
        n: &str,
        refresh: bool,
    ) -> Result<(), HdlError> {
        for k in 0..3 {
            self.dust((x + dx, y - 1 - k, z + k), n)?;
        }
        self.dust((x, y - 4, z + 2), n)?;
        if refresh {
            self.rep((x, y - 4, z + 1), "south")?;
        } else {
            self.dust((x, y - 4, z + 1), n)?;
        }
        Ok(())
    }

    pub(super) fn encoder(&mut self) -> Result<(), HdlError> {
        self.color = P;
        for g in 0..=12 {
            let y = 46 + 4 * g;
            let pair = format!("pair{g}");
            let any = format!("prefix{g}");
            let win = format!("winner{g}");
            let even = format!("even{g}");
            // Collapse the two input bits. Keep odd beside the OR so it
            // can veto just bit zero of this pair's code.
            if g < 12 {
                let odd = format!("odd{g}");
                for z in 12..=19 {
                    self.dust((101, y + (14 - z).max(0), z), &odd)?;
                }
                self.rep((102, y, 14), "west")?;
                self.rep((102, y, 19), "west")?;
            }
            for z in 12..=15 {
                self.dust((103, y, z), &pair)?;
            }
            // There is no higher pair to block the top singleton.
            let any = if g == 12 {
                self.dust((104, y, 14), &pair)?;
                &pair
            } else {
                self.rep((104, y, 14), "west")?;
                &any
            };
            self.dust((105, y, 14), any)?;
            if g > 0 {
                self.turn(105, y, 14, 1, any, true)?;
            }
            // Tap the preceding turn *before* its diode. The current
            // pair can inhibit lower pairs but cannot inhibit itself.
            if g < 12 {
                self.rep((104, y, 16), "east")?;
                self.on((103, y, 16), SUB)?;
                self.dust((103, y, 17), &win)?;
                self.dust((103, y, 18), &win)?;
                self.on((103, y, 19), SUB)?;
                for z in 20..=22 {
                    self.dust((103, y, z), &even)?;
                }
            } else {
                for z in 16..=22 {
                    self.dust((103, y, z), &pair)?;
                }
            }
            self.rep((102, y, 22), "east")?;
            self.dust((101, y, 22), "clz0")?;
            if g > 0 {
                self.turn(101, y, 22, -1, "clz0", g % 2 == 1)?;
            }
            // CLZ[4:1] is the four-bit complement of the winning pair
            // index. One short row hardwires only its set bits.
            let code = 15i32 - g;
            self.rep((104, y, 18), "west")?;
            let last = 20 + 4 * code.ilog2() as i32;
            for z in 18..=last {
                self.dust((105, y, z), &format!("code{g}"))?;
            }
            for i in 1..=4 {
                let z = 16 + 4 * i;
                if code & (1 << (i - 1)) != 0 {
                    self.rep((106, y, z), "west")?;
                }
                let top = [12, 12, 11, 7][(i - 1) as usize];
                if g <= top {
                    let n = format!("count{i}");
                    // Either incoming repeater strongly powers the foot.
                    // This saves a refresh on the outgoing staircase.
                    if g == 0 {
                        self.put((107, y, z), P)?;
                    } else {
                        self.dust((107, y, z), &n)?;
                    }
                    if g > 0 {
                        self.turn(107, y, z, 1, &n, g % 2 == 1)?;
                    }
                }
            }
        }
        self.count_bus()
    }
    fn count_bus(&mut self) -> Result<(), HdlError> {
        // Take the zero flag from the bottom of the prefix once.
        self.rep((106, 46, 14), "west")?;
        self.put((107, 46, 14), P)?;
        self.put(
            (108, 46, 14),
            "minecraft:redstone_wall_torch[facing=east,lit=true]",
        )?;
        for x in 109..=113 {
            if x == 111 {
                self.rep((x, 46, 14), "west")?;
            } else {
                self.dust((x, 46, 14), "empty")?;
            }
        }
        for z in 15..=76 {
            if matches!(z, 26 | 41 | 56 | 71) {
                self.rep((113, 56, z), "north")?;
            } else {
                self.dust((113, (46 + z - 14).min(56), z), "empty")?;
            }
        }
        self.dust((114, 56, 76), "empty")?;
        self.dust((115, 56, 76), "empty")?;
        self.dust((116, 56, 76), "empty")?;
        self.rep((117, 56, 76), "west")?;
        // Descend directly to the adder height. The shorter drops of
        // successively higher bits leave room for earlier lanes to pass.
        for i in 0..5 {
            let y = 30 + 2 * i;
            let n = format!("clz{i}");
            if i == 0 {
                self.dust((100, 46, 22), &n)?;
                for z in 22..=40 {
                    if z == 35 {
                        self.rep((99, 34, z), "north")?;
                    } else {
                        self.dust((99, 46 - (z - 22).min(12) - (z - 36).max(0), z), &n)?;
                    }
                }
                for x in 100..=114 {
                    if x == 110 {
                        self.rep((x, y, 40), "west")?;
                    } else {
                        self.dust((x, y, 40), &n)?;
                    }
                }
                for z in 41..=64 {
                    if z == 52 {
                        self.rep((114, y, z), "north")?;
                    } else {
                        self.dust((114, y, z), &n)?;
                    }
                }
            } else {
                let z = 16 + 4 * i;
                self.dust((108, 46, z), &n)?;
                for x in 109..=114 {
                    self.dust((x, 46 - (x - 109), z), &n)?;
                }
                // The first two lanes need one more refresh on the
                // way to the selector. Keep z=60 clear for the adder.
                let first = z + 9;
                for w in z + 1..=64 {
                    if w == first || w == first + 15 || i == 1 && w == 58 || i == 2 && w == 56 {
                        self.rep((114, y, w), "north")?;
                    } else {
                        self.dust((114, (41 - (w - z)).max(y), w), &n)?;
                    }
                }
            }
        }
        Ok(())
    }
}

#[cfg(all(test, feature = "mc-tick"))]
#[test]
fn encoder_selects_only_the_highest_pair() {
    use crate::verify::{pulse::sample, simulate};
    let mut b = Board {
        t: Tile::default(),
        color: P,
    };
    for bit in 23..=47 {
        let x = input_x(bit);
        b.input("slice", x, 2 * bit, 10).unwrap();
        b.rep((x, 2 * bit, 11), "north").unwrap();
    }
    b.encoder().unwrap();
    let issues = crate::routing::check_crosstalk(&b.t);
    assert!(issues.is_empty(), "{issues:?}");
    let mut s = simulate(&b.t.build, 200).unwrap();
    s.sim.discard_recording();
    let outputs = contacts();
    let winners = (0..13).map(|g| (103, 46 + 4 * g, 18)).collect::<Vec<_>>();
    let mut check = |v: u32| {
        for (i, &(x, y, z)) in b.t.inputs["slice"].iter().enumerate() {
            if s.powered(x, y, z).unwrap() != (v & (1 << i) != 0) {
                s.use_block(x, y, z);
            }
        }
        assert!(s.settle(200));
        let count = v.leading_zeros();
        let expected = if v == 0 {
            0
        } else {
            1u64 << ((31 - count) / 2)
        };
        assert_eq!(
            sample(&s, &winners).unwrap(),
            expected,
            "winners for {v:#x}"
        );
        assert_eq!(
            sample(&s, &outputs).unwrap(),
            u64::from(count),
            "count for {v:#x}"
        );
    };
    check(0);
    for i in 0..25 {
        check((2 << i) - 1);
        for j in (i..25).rev() {
            check((1 << i) | (1 << j));
        }
        check(0);
    }
}
