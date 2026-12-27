use crate::{slice::*, BuiltTile, ROCK, TORCH};
impl Board {
    pub fn table_rows(&mut self, i: usize) {
        let s = i + 1;
        let c = i + 2;
        let h = i + 3;
        let j = i + 4;
        let a = i + 5;
        let b = i + 6;
        self.tap(i, h, 64);
        self.tap(i, j, 128);
        self.cut(i, 63);
        self.shift(j, -7);
        self.shift(h, -6);
        self.copy(j, i + 8);
        self.copy(h, a);
        self.xor(j, a, b);

        let x = 4 * i as i32;
        let base = self.z(i) + 2;
        // Two opposed 32-row banks share one set of six address rails.
        for k in 0..64 {
            let z = base + 2 * (k % 32);
            let (dir, outward, inward) = if k < 32 {
                (1, "east", "west")
            } else {
                (-1, "west", "east")
            };
            let col = |n| x + n * dir;
            for b in 0..6 {
                let y = 2 * b;
                if k < 32 {
                    self.t.rep((x, y, z - 1), "north");
                    self.t.put((x, y, z), ROCK)
                }
                if (k >> b) & 1 == 1 {
                    self.t.inv((col(1), y, z), outward)
                } else {
                    self.t.rep((col(1), y, z), inward)
                }
                self.t.wire((col(2), y, z));
                if b > 0 {
                    self.t.wire((col(3), y - 1, z))
                }
            }
            self.t.wire((col(3), 11, z));
            self.t.wire((col(4), 12, z));
            self.t.rep((col(5), 12, z), inward);
            let theta = k as f64 * std::f64::consts::TAU / 256.;
            for b in 0..9 {
                let y = 14 + 2 * b;
                self.t.put((col(6), y - 2, z), ROCK);
                self.t.put((col(6), y - 1, z), TORCH);
                if b == 8 {
                    self.t.put((col(6), y, z), ROCK)
                }
                for (d, v, f, g) in [
                    (-1, theta.sin(), outward, inward),
                    (1, theta.cos(), inward, outward),
                ] {
                    if (256. * v).round() as i32 >> b & 1 == 1 {
                        let p = (col(6 + d), y, z);
                        if b % 2 == 0 {
                            self.t.rep(p, f)
                        } else {
                            self.t.inv(p, g)
                        }
                    }
                    let a = col(6 + 2 * d);
                    self.t.wire((a, y, z));
                    if k % 6 == 0 {
                        self.t.rep((a, y, z + 1), "north")
                    } else {
                        self.t.wire((a, y, z + 1))
                    }
                }
            }
        }
        self.resume(i, 0, base + 63);
        for l in [s, c, i - 1, i - 2] {
            self.resume(l, 511 << 7, base + 63);
        }
        // Join mutually exclusive banks before descending to the bus.
        // This halves the number of long, nine-bit staircases.
        self.mov(i - 1, s);
        self.mov(i - 2, c);
    }
    pub fn table(&mut self, i: usize) {
        self.table_rows(i);
        for l in [i + 1, i + 2] {
            self.shift(l, -7);
            self.extend(l, 1023);
        }
        self.quadrants(i);
    }
    pub fn quadrants(&mut self, i: usize) {
        let [s, c, h, j, a, b] = [1, 2, 3, 4, 5, 6].map(|k| i + k);
        self.stretch(h, self.z(c));
        self.spread(h, 10);
        self.copy(s, a);
        self.copy(c, b);
        self.choose(h, c, s, i + 7);
        self.choose(h, a, b, i + 7);
        self.free(h);
        // Keep each sign as a single wire until its local negation bank.
        for (v, sign, b, h) in [(c, i + 8, i + 1, i), (a, j, i + 6, i + 7)] {
            self.spread(sign, 10);
            self.copy(v, b);
            self.spread(b, 10);
            self.shift(b, 1);
            self.cut(b, 1022);
            self.extend(b, 1023);
            self.inv(sign);
            self.sub(sign, b);
            self.free(sign);
            self.xor(v, b, h);
            self.sext(v, 10, 16, b);
        }
    }
}
pub fn build_rom() -> BuiltTile {
    let mut s = Board::new();
    s.input(2, 255, "angle");
    s.table_rows(2);
    let mut upper = s.fold_table(2, None);
    upper.quadrants(2);
    upper.input(11, 1, "clk");
    upper.copy(11, 3);
    upper.copy(11, 8);
    upper.blank(4, 3, "sin", 4);
    upper.blank(7, 8, "cos", 5);
    s.attach_return(upper);
    s.t.finish("gpu_rom", 54)
}
