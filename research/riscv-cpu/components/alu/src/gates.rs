use crate::layout::*;
impl Board {
    // Both comparator arms are suppressed by the central AND.
    fn xor(&mut self, x: i32, h: i32, z: i32) {
        let p = |u, v| (x + u, h, z + v);
        for d in [0, 4] {
            self.put(p(d, 0), SOLID);
            self.rep(p(d, 1), S, 2);
            self.dust(p(d, 2));

            self.sub(p(d, 3), S);
            self.rep(p(d, 4), S, 1);
        }
        self.wall(p(1, 0), E);
        self.wall(p(3, 0), W);
        for j in 0..2 {
            self.dust(p(2, j));
        }
        self.put(p(2, 2), SOLID);
        self.wall(p(2, 3), S);
        self.dust(p(1, 3));
        self.dust(p(3, 3));
        for u in 0..=4 {
            self.dust(p(u, 5));
        }
    }

    pub fn sums(&mut self) {
        for b in 0..32 {
            let h = y(b);
            // Reduce A XOR B up the glass ladder and fork the same
            // signal toward both sums and the bitwise selector.
            self.rep((12, h, 14), S, 1);
            self.put((12, h, 15), SOLID);
            self.dust((11, h, 15));
            let g = (b - 1).max(0) / 7;
            let z = 17 + 2 * g;
            self.dust((10, h, 15));
            self.run((10, h, 16), S, z - 16, g + 1);
            self.glass((10, h, z));
            if b > 0 {
                self.glass((11, h - 1, z));
            }
            if b > 0 && b % 7 == 0 {
                self.rep((10, h, z + 1), S, 1);
                self.glass((10, h, z + 2));
            }
            self.dust((13, h, 15));
            self.run((13, h, 16), S, 12, 3);
            self.dust((13, h, 28));
            self.dust((12, h, 28));
            self.run((12, h, 29), S, 4, 6);
            for x in 8..=16 {
                self.dust((x, h, 33));
            }
            for (x, u, t) in [(4, 8, 22), (20, 16, 22)] {
                self.rep((x, h, 36), S, 1);
                self.run((u, h, 34), S, 3, t - 19);
                self.xor(x.min(u), h, 37);
            }
        }
    }
}
