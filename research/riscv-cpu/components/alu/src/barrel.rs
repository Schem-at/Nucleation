//! The two barrels are mirror images. Along each local X axis the
//! unshifted arm is at 0 and the diagonal arm at 4.
use crate::layout::*;
const EXT: u64 = (1 << 48) - 1;

impl Board {
    // Program a pass/shift pair with a single crossing of the data lane.
    // Both subtractors see the same rear data. Only one has a powered side.
    fn fork(&mut self, i: Track, dx: i32, z: i32, t: i32, distance: i32) {
        let ctrl = (i as i32 - dx) as usize;
        let a = x(i);
        let full = self.lanes[i].mask;
        let mut shifted = 0;
        for b in bits(full) {
            let p = |u, v| (a + dx * u, y(b), z + v);
            let pass = b < 32;
            let shift = (0..32).contains(&(b as i32 + dx * distance));
            self.drive(i, b, z - 1, t);
            self.put(p(0, 0), SOLID);
            self.dust(p(0, 1));
            self.dust(p(0, 2));
            if pass || shift {
                self.drive(ctrl, b, z - 1, t - 3);
                self.put(p(-4, 0), SOLID);
            }
            if pass {
                self.rep(p(-4, 1), 2);
                self.dust(p(-4, 2));
                for u in -4..=-2 {
                    self.dust(p(u, 3));
                }
                self.side_rep(p(-1, 3), dx, 1);
                self.sub(p(0, 3));
            } else {
                // Keep the sign extension available to every later stage.
                self.rep(p(0, 3), 1);
            }
            if shift {
                shifted |= 1 << b;
                self.dust(p(8, 0));
                self.dust(p(8, 1));
                self.put(p(8, 2), SOLID);
                self.wall(p(8, 3));
                self.dust(p(7, 3));
                self.dust(p(6, 3));
                self.side_rep(p(5, 3), -dx, 1);
                for u in 1..=4 {
                    self.dust(p(u, 2));
                }
                self.sub(p(4, 3));
            }
        }
        self.bridge(ctrl, (i as i32 + 2 * dx) as usize, z, shifted, &[4]);
        self.clear(ctrl, z + 3);
        self.set(i, z + 3, t + 1, full);
    }

    // Fold long slopes into an even number of transverse runs. A
    // south-facing propagation step between runs restores all 32 lines.
    fn slope(&mut self, a: i32, dx: i32, z: i32, b: u32, d: i32) -> (i32, i32) {
        let dy = dx;
        let (lower, upper) = (GLASS, SOLID);
        let (s1, s2) = if dy > 0 {
            (lower, upper)
        } else {
            (upper, lower)
        };
        let mut time = 0;
        let mut zz = z;
        let h = y(b);
        if d <= 2 {
            for j in 0..2 * d {
                self.device((a, h + dy * j, zz + 1), DUST, s1);
                self.device((a, h + dy * (j + 1), zz + 2), DUST, s2);
                zz += 2;
            }
        } else {
            let runs: &[i32] = match d {
                4 => &[4, 4],
                8 => &[4, 4, 4, 4],
                16 => &[6, 6, 5, 5, 5, 5],
                _ => unreachable!(),
            };
            let mut xx = a;
            let mut h = h;
            for (run, &len) in runs.iter().enumerate() {
                let dir = if run % 2 == 0 { dx } else { -dx };
                zz += 1;
                for _ in 0..len {
                    self.device((xx, h, zz), DUST, s1);
                    self.device((xx + dir, h + dy, zz), DUST, s2);
                    xx += 2 * dir;
                    h += dy;
                }
                xx -= dir;
                if run + 1 < runs.len() {
                    zz += 1;
                    time += 1;
                    self.rep((xx, h, zz), 1);
                }
            }
            assert_eq!(xx, a);
        }
        (zz, time)
    }

    fn stage(&mut self, i: Track, dx: i32, bus: Track, k: i32) {
        let ctrl = (i as i32 - dx) as usize;
        let width = if dx > 0 { 32 } else { 32 + (1 << k) };
        self.send(bus, ctrl, 1);
        if k < 4 {
            self.shift(bus, -1);
        }
        self.broadcast(ctrl, 0, width);
        let (z, t) = self.align(&[(i, 0), (ctrl, 3)], 2);
        let d = 1 << k;
        self.fork(i, dx, z, t, d);
        let a = x(i);
        let mut merge = (0, 0);
        for b in 0..width {
            let dest = b as i32 + dx * d;
            if !(0..32).contains(&dest) {
                continue;
            }
            let boost = i32::from(d > 8);
            if boost == 1 {
                self.rep((a + 4 * dx, y(b), z + 4), 1);
            }
            if matches!(d, 4 | 8) {
                self.dust((a + 4 * dx, y(b), z + 4));
            }
            let (end, delay) = self.slope(a + 4 * dx, dx, z + 3 + i32::from(d > 2), b, d);
            merge = (end + 2, t + 2 + boost + delay);
            self.rep((a + 4 * dx, y(dest as u32), end + 1), 1);
        }
        let (end, time) = merge;
        for b in bits(self.lanes[i].mask) {
            self.drive(i, b, end - 1, time);
            for u in 0..=if b < 32 { 4 } else { 0 } {
                self.dust((a + u * dx, y(b), end));
            }
        }
        self.set(i, end, time, self.lanes[i].mask);
    }

    pub fn barrel(&mut self, i: Track, dx: i32, bus: Track) {
        let sign = i - 1;
        if dx < 0 {
            // The high sixteen positions carry the arithmetic fill.
            let (z, t) = self.align(&[(i, 0), (sign, 0)], 2);
            for b in 0..48 {
                let tr = if b < 32 { i } else { sign };
                self.drive(tr, b, z - 1, t);
                self.dust((x(i), y(b), z));
                if b >= 32 {
                    for u in 1..=4 {
                        self.dust((x(i) - u, y(b), z));
                    }
                }
            }
            self.set(i, z, t, EXT);
            self.clear(sign, z);
        }
        for k in 0..5 {
            self.stage(i, dx, bus, k);
        }
        self.drop_lane(bus);
        self.lanes[i].mask = ALL;
    }
}
