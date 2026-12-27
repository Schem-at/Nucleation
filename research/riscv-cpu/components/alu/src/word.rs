use crate::layout::*;
impl Board {
    fn rail(&mut self, h: i32) {
        // A drops to the slice at the first product. B stays above the
        // slice and drops at each tap. Repeaters span live Z crossings.
        for x in 3..47 {
            match x {
                46 | 20 => self.glass((x, h, 2)),
                32 => self.crossing((x, h + 1, 2), W, 1),
                21..=45 => self.dust((x, h + 1, 2)),
                18 => self.rep((x, h, 2), W, 1),
                _ => self.dust((x, h, 2)),
            }
        }
        for x in 5..53 {
            match x {
                52 => self.glass((x, h, 4)),
                47 | 32 | 19 | 15 | 7 => self.crossing((x, h + 1, 4), W, 1),
                _ => self.dust((x, h + 1, 4)),
            }
        }
        // Inversion flags on the two inputs to each NOR. In X order
        // these yield 11, 00, 10 and 01 for carry and borrow.
        // ta and tb are the incoming delays at the two taps.
        for (x, a, b, ta, tb) in [
            (4, true, true, 3, 7),
            (8, false, false, 3, 6),
            (16, true, false, 3, 5),
            (20, false, true, 2, 4),
        ] {
            self.rep((x - 1, h, 3), S, tb - ta - 1);
            self.put((x - 1, h, 4), SOLID);
            self.dust((x - 1, h, 5));
            self.glass((x + 1, h, 5));
            for (u, inv) in [(x - 1, a), (x + 1, b)] {
                self.rep((u, h, 6), S, if u == x - 1 { 2 } else { 1 });
                if inv {
                    self.put((u, h, 7), SOLID);
                } else {
                    self.rep((u, h, 7), S, 1);
                }
                if inv {
                    self.wall((u, h, 8), S)
                } else {
                    self.put((u, h, 8), SOLID);
                }
            }
            self.dust((x, h, 8));
            self.dust((x, h, 9));
            self.put((x, h, 10), SOLID);
            self.wall((x, h, 11), S);
            if x <= 8 {
                self.dust((x, h, 12));
                self.dust((x, h, 13));
            } else {
                self.rep((x, h, 12), S, 1);
                self.put((x, h, 13), SOLID);
            }
        }
        // Combine the two unequal products to get A XOR B.
        self.wall((15, h, 10), W);
        self.dust((14, h, 10));
        self.run((14, h, 11), S, 2, 1);
        for x in 12..=19 {
            match x {
                14 | 18 => self.glass((x, h, 13)),
                16 => self.crossing((x, h + 1, 13), W, 1),
                15 | 17 => self.dust((x, h + 1, 13)),
                19 => self.glass((x, h, 13)),
                _ => self.dust((x, h, 13)),
            }
        }
        for x in 0..4 {
            self.dust((x, h, 13));
        }
    }
    // Mirrored carry-cancel arrays. The rear and side glass ladders
    // lose equal strength per bit, so the closest event wins.
    fn carry(&mut self, b: i32, x: i32, d: i32) {
        let h = y(b);
        let g = (b - 1).max(0) / 7;
        let z = 15 + 3 * g;
        let t = if d == 1 { 11 } else { 10 };
        let p = |u, v| (x + d * u, h, z + v);
        self.run(
            (x, h, 14),
            S,
            z - 14,
            t + 2 * g - if d == 1 { 10 } else { 8 },
        );
        if d < 0 && g == 0 {
            self.dust((16, h, 14));
        } else {
            self.run((x + 4 * d, h, 14), S, z - 14, t + 2 * g - 10);
        }
        self.dust(p(4, 0));
        self.dust(p(4, 1));
        self.dust(p(3, 1));
        self.rep(p(2, 1), -d, 1);
        self.glass(p(0, 0));
        self.glass(p(1, 1));
        if b > 0 {
            self.glass((x - d, h - 1, z));
            if (b - 1) % 7 != 0 || b == 1 {
                self.glass((x + d, h - 1, z + 2));
            }
        }
        self.sub(p(0, 1), S);
        self.rep(p(0, 2), S, 1);
        if b == 31 {
            return;
        }
        // The restored tap also seeds the next group at a boundary.
        if d < 0 {
            self.glass(p(0, 3));
            self.run((x, h, z + 4), S, 31 - z - 3, 9 - 2 * g);
            self.glass((x, h, 32));
            self.dust((x, h + 1, 33));
            self.glass((x, h + 1, 34));
            self.dust((x, h + 2, 35));
            return;
        }
        if g < 4 {
            self.glass(p(0, 3));
            self.run((x, h, z + 4), S, 29 - z - 3, 8 - 2 * g);
        }
        self.glass((x, h, 30));
        self.dust((x, h + 1, 31));
        self.glass((x, h + 1, 32));
        self.dust((x, h + 2, 33));
        self.dust((x, h + 2, 34));
        self.dust((x, h + 2, 35));
    }
    pub fn arithmetic(&mut self) {
        for b in 0..32 {
            let h = y(b);
            self.rail(h);
            self.carry(b, 4, 1);
            self.carry(b, 20, -1);
        }
    }
}
