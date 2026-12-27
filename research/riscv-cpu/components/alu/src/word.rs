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
            let mut z = l.z;
            let mut t = l.t;
            // A crossing block is already hard powered by the last
            // repeater. It can launch the long SLT descent directly.
            if !self
                .tile
                .blocks
                .get(&(x(i), y(b), z))
                .is_some_and(|s| s == SOLID)
            {
                z += 1;
                t += 1;
                self.rep((x(i), y(b), z), 1);
            }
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

    // Segmented OR reduction. Restore on the first cell because the
    // incoming collector may already be at strength one.
    pub fn any_bit(&mut self, i: Track) {
        let l = self.lanes[i];
        assert_eq!(l.mask, ALL);
        let base = l.z + 2;
        for b in 0..32 {
            let g = group(b);
            let z = base + 2 * g;
            self.rep((x(i), y(b), l.z + 1), 1);
            if g > 0 {
                self.set(i, l.z + 1, l.t + 1, 1 << b);
                self.drive(i, b, z - 1, l.t + 1 + g);
                self.lanes[i] = l;
            }
            self.rung(i, b, z, b, 31);
        }
        self.set(i, base + 8, l.t + 5, MSB);
    }

    fn rung(&mut self, i: Track, b: u32, z: i32, k: u32, last: u32) {
        self.device((x(i), y(b), z), DUST, GLASS);
        if k > 0 {
            self.device((x(i) + 1, y(b) - 1, z), DUST, GLASS);
        }
        if k > 0 && k < last && k.is_multiple_of(7) {
            self.rep((x(i), y(b), z + 1), 1);
            self.device((x(i), y(b), z + 2), DUST, GLASS);
        }
    }
    pub fn lift(&mut self, i: Track, lo: u32, hi: u32) {
        let l = self.lanes[i];
        self.rep((x(i), y(lo), l.z + 1), 1);
        let mut z = l.z + 2;
        for b in lo..=hi {
            z = l.z + 2 + 2 * group(b - lo);
            self.rung(i, b, z, b - lo, hi - lo);
        }
        self.set(i, z, l.t + 1 + group(hi - lo), 1 << hi);
    }
    pub fn broadcast(&mut self, i: Track, lo: u32, n: u32) {
        let l = self.lanes[i];
        let base = l.z + 2;
        let max = group(n - 1);
        let end = base + 2 * max + 2;
        let time = l.t + 3 + max;
        self.rep((x(i), y(lo), base - 1), 1);
        for k in 0..n {
            let b = lo + k;
            let g = group(k);
            let z = base + g * 2;
            self.rung(i, b, z, k, n - 1);
            let split = k > 0 && k < n - 1 && k.is_multiple_of(7);
            if !split {
                self.rep((x(i), y(b), z + 1), 1);
            }
            self.set(i, z + 1 + i32::from(split), l.t + g + 2, 1 << b);
            self.drive(i, b, end, time);
        }
        self.set(i, end, time, ((1 << n) - 1) << lo);
    }

    // G and K are mutually exclusive. The latest event on the two
    // rising dust stacks wins by strength. Only a generate can seed
    // the next section. There is no ripple between individual bits.
    pub fn carry(&mut self, i: Track) {
        let (base, t) = self.align(&[(i, 0), (i + 1, 1)], 3);
        let end = base + 17;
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
            self.side_rep((a + 2, h, z + 1), -1, 1);
            self.device((a, h, z), DUST, GLASS);
            self.device((a + 1, h, z + 1), DUST, GLASS);
            if b > 0 {
                self.device((a - 1, h - 1, z), DUST, GLASS);
                if group(b - 1) == g {
                    self.device((a + 1, h - 1, z + 2), DUST, GLASS);
                }
            }
            self.sub((a, h, z + 1));
            self.rep((a, h, z + 2), 1);
            self.device((a, h, z + 3), DUST, GLASS);
            self.lanes[i] = Lane {
                z: z + 3,
                t: t + 2 * g + 2,
                mask: 1 << b,
            };
            self.drive(i, b, end, t + 11);
            self.lanes[i] = l;
        }
        self.lanes[i] = Lane {
            z: end,
            t: t + 11,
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
