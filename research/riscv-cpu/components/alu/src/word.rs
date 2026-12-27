//! Vertical wiring and arithmetic macros.
use crate::layout::*;

impl Board {
    // Two horizontal cells per vertical step. Above the lower end of
    // each step the next bit's floor must be transparent. A flat pair
    // between steps gives the upper end its independent solid floor.
    pub fn shift(&mut self, i: Track, amount: i32) {
        let l = self.lanes[i];
        let dy = amount.signum();
        let steps = amount.abs() * 2;
        if steps == 0 {
            return;
        }
        let mut out = Lane::default();
        for b in bits(l.mask) {
            let dest = b as i32 + amount;
            if !(0..32).contains(&dest) {
                continue;
            }
            out.mask |= 1 << dest;
            let mut z = l.z + 1;
            let mut t = l.t + 1;
            self.rep((x(i), y(b), z), 1);
            if l.mask.is_power_of_two() {
                // A singleton needs no inter-bit clearance.
                for j in 0..=steps {
                    let h = y(b) + dy * j;
                    self.dust((x(i), h, z + 1));
                    z += 1;
                    if j % 14 == 13 && j != steps {
                        self.rep((x(i), h, z + 1), 1);
                        self.dust((x(i), h, z + 2));
                        z += 2;
                        t += 1;
                    }
                }
            } else {
                for j in 0..steps {
                    let h = y(b) + dy * j;
                    if j > 0 && j % 6 == 0 {
                        self.rep((x(i), h, z + 1), 1);
                        z += 1;
                        t += 1;
                    }
                    let (a, c) = if dy > 0 {
                        (GLASS, SOLID)
                    } else {
                        (SOLID, GLASS)
                    };
                    self.device((x(i), h, z + 1), DUST, a);
                    self.device((x(i), h + dy, z + 2), DUST, c);
                    z += 2;
                }
            }
            self.rep((x(i), y(dest as u32), z + 1), 1);
            out.z = z + 1;
            out.t = t + 1;
        }
        assert_ne!(out.mask, 0);
        self.lanes[i] = out;
    }

    // Allow for delay matching when two independent channels meet.
    fn entry(&self, tracks: &[Track]) -> (i32, i32) {
        let mut z = tracks.iter().map(|&i| self.lanes[i].z).max().unwrap() + 7;
        loop {
            let t = tracks
                .iter()
                .map(|&i| {
                    let l = self.lanes[i];
                    l.t + 2 + (z - 1 - l.z + 10) / 11
                })
                .max()
                .unwrap();
            if tracks.iter().all(|&i| {
                let l = self.lanes[i];
                t - l.t <= 4 * (z - 1 - l.z)
            }) {
                return (z, t);
            }
            z += 1;
        }
    }
    // A seven-step glass ladder. Each tower is seeded with 15 from
    // the preceding section. Tap all heights to broadcast, or drive all
    // heights and tap only the last to reduce.
    pub fn ladder(&mut self, i: Track, broadcast: bool) {
        let l = self.lanes[i];
        assert_eq!(l.mask, if broadcast { 1 } else { ALL });
        let (base, t) = (l.z + 2, l.t + 1);
        let end = base + 10;
        for b in 0..32 {
            let g = group(b);
            let z = base + 2 * g;
            let h = y(b);
            if !broadcast || b == 0 {
                self.drive(i, b, z - 1, t + g);
            }
            self.device((x(i), h, z), DUST, GLASS);
            if b > 0 {
                self.device((x(i) + 1, h - 1, z), DUST, GLASS);
            }
            if b > 0 && b % 7 == 0 && b != 31 {
                self.rep((x(i), h, z + 1), 1);
                self.device((x(i), h, z + 2), DUST, GLASS);
                self.lanes[i] = Lane {
                    z: z + 2,
                    t: t + g + 1,
                    mask: 1 << b,
                };
            } else {
                self.lanes[i] = Lane {
                    z,
                    t: t + g,
                    mask: 1 << b,
                };
            }
            if broadcast || b == 31 {
                if b == 0 || b % 7 != 0 {
                    self.rep((x(i), h, z + 1), 1);
                    self.lanes[i].z += 1;
                    self.lanes[i].t += 1;
                }
                self.drive(i, b, end, t + 6);
            }
            self.lanes[i] = l;
        }
        self.lanes[i] = Lane {
            z: end,
            t: t + 6,
            mask: if broadcast { ALL } else { MSB },
        };
    }

    // G and K are mutually exclusive. The latest event on the two
    // rising dust stacks wins by strength. Only a generate can seed
    // the next section. There is no ripple between individual bits.
    pub fn carry(&mut self, i: Track) {
        let (base, t) = self.entry(&[i, i + 1]);
        let end = base + 22;
        let l = self.lanes[i];
        for b in 0..32 {
            let g = group(b);
            let z = base + 3 * g;
            let h = y(b);
            let a = x(i);
            self.drive(i, b, z - 1, t + 2 * g);
            self.drive(i + 1, b, z - 1, t + 2 * g - 1);
            self.dust((a + 4, h, z));
            self.dust((a + 4, h, z + 1));
            self.dust((a + 3, h, z + 1));
            self.device(
                (a + 2, h, z + 1),
                "minecraft:repeater[delay=1,facing=east,locked=false,powered=false]",
                SOLID,
            );
            self.device((a, h, z), DUST, GLASS);
            self.device((a + 1, h, z + 1), DUST, GLASS);
            if b > 0 {
                self.device((a - 1, h - 1, z), DUST, GLASS);
                if group(b - 1) == g {
                    self.device((a + 1, h - 1, z + 2), DUST, GLASS);
                }
            }
            self.device(
                (a, h, z + 1),
                "minecraft:comparator[facing=north,mode=subtract,powered=false]",
                SOLID,
            );
            self.rep((a, h, z + 2), 1);
            self.device((a, h, z + 3), DUST, GLASS);
            self.lanes[i] = Lane {
                z: z + 3,
                t: t + 2 * g + 2,
                mask: 1 << b,
            };
            self.drive(i, b, end, t + 13);
            self.lanes[i] = l;
        }
        self.lanes[i] = Lane {
            z: end,
            t: t + 13,
            mask: ALL,
        };
        self.lanes[i + 1] = Lane {
            z: end,
            ..Lane::default()
        };
    }
}

fn group(b: u32) -> i32 {
    (b.saturating_sub(1) / 7) as i32
}
