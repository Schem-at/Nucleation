use crate::slice::*;

impl Board {
    // Generate mismatch selects in parallel before raising the common write gate.
    pub fn decode(&mut self, addr: usize, slots: &[(usize, M)]) {
        for &(i, _) in slots {
            self.copy(addr, i)
        }
        for &(i, v) in slots {
            self.flip(i, v);
            self.reduce(i, 5)
        }
    }
    pub fn registers(&mut self) {
        self.input(25, mask(32), "wdata");
        self.input(27, 31, "addr");
        self.input(28, 1, "we");
        self.input(29, 1, "clk");
        self.input(30, 1, "re");
        for (d, m) in [
            (39, mask(32)),
            (51, mask(32)),
            (54, 127 << 24),
            (0, 127 << 16),
            (53, 127 << 8),
            (1, 1 << 16),
            (43, 255),
            (33, 127),
            (32, 127),
            (36, 1),
            (3, 127),
            (2, 127),
            (20, 15),
        ] {
            self.tap(25, d, m);
        }
        self.free(25);
        let selects = [
            (4, 2),
            (5, 4),
            (14, 7),
            (16, 18),
            (19, 0),
            (31, 3),
            (34, 5),
            (35, 6),
            (41, 8),
            (47, 12),
            (52, 13),
        ];
        for i in [0, 53, 54, 1] {
            let delta = self.m(i).trailing_zeros() as i32;
            self.shift(i, -delta)
        }
        self.decode(27, &selects);
        self.copy(29, 17);
        self.copy(29, 46);
        self.clock(29, 21, 1);
        self.inv(28);
        for &(i, _) in &selects {
            self.inv(i)
        }
        // Write strobes and packed data select
        self.copy(16, 12);
        self.or(14, 12);
        // Packed writes also update their corresponding individual registers.
        for (q, en) in [(4, 12), (5, 16), (31, 12), (34, 16), (35, 14)] {
            self.or(en, q);
        }
        let choices = [
            (36, 1, 14, 21),
            (3, 0, 16, 7),
            (32, 53, 12, 25),
            (33, 54, 16, 22),
        ];
        for &(d, _, en, j) in &choices {
            self.copy(en, j);
            self.spread(j, if d == 36 { 1 } else { 7 });
        }
        for (d, s, _, j) in choices {
            self.sub(j, d);
            self.inv(j);
            self.sub(j, s);
            self.free(j);
            self.mov(s, d);
        }
        self.free(12);
        self.spread(19, 4);
        self.inv(19);
        self.sub(19, 20);
        self.free(19);
        self.shift(14, 2);
        self.mov(14, 20);
        self.shift(16, 3);
        self.mov(16, 20);
        // Complemented storage makes the initial value of FB_COLOR one.
        self.inv(36);
        self.sub(28, 36);
        self.copy(47, 45);
        self.or(52, 45);
        self.sub(28, 45);
        self.lock(29, 45);
        let regs = [
            (2, 4, 7),
            (3, 5, 7),
            (32, 31, 7),
            (33, 34, 7),
            (36, 35, 1),
            (39, 47, 32),
            (43, 41, 8),
            (51, 52, 32),
        ];
        for &(_, en, _) in &regs {
            self.inv(en);
            self.or(29, en);
            self.or(28, en);
        }
        for &(_, en, n) in &regs {
            self.spread(en, n);
        }
        for (d, en, _) in regs {
            self.lock(en, d);
            self.free(en);
        }
        self.inv(36);
        self.spread(28, 4);
        self.sub(28, 20);
        self.free(28);
        self.tap(20, 15, 2);
        self.spread(29, 4);
        self.lock(29, 20);
        self.free(29);
        self.tap(20, 37, 1);
        self.tap(20, 38, 4);
        self.shift(38, -2);
        self.tap(20, 18, 8);
        self.shift(18, -3);
        self.or(38, 18);
        self.free(20);
        self.mov(15, 20);
        self.shift(20, -1);
    }
}
