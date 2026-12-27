use crate::slice::*;
impl Board {
    fn counter(&mut self, r: usize, clk: usize) {
        let a = r + 1;
        let b = r + 2;
        self.reg(r, a, mask(32), clk);
        self.stretch(a, self.z(a) + 1);
        self.copy(a, r + 4);
        self.copy(a, b);
        self.inv(b);
        self.spread(b, 32);
        self.shift(b, 1);
        self.cut(b, mask(32) - 1);
        self.extend(b, mask(32));
        self.inv(b);
        if r + 3 == clk {
            self.free(clk);
        }
        self.xor(a, b, r + 3);
        // Let the lock reach the top slices before D can change at power-up.
        self.wait_signal(a, 4);
        self.close(a, r);
    }
    pub fn readout(&mut self) {
        let sels = [
            (1, 1),
            (4, 2),
            (5, 4),
            (6, 16),
            (12, 17),
            (19, 5),
            (21, 6),
            (22, 3),
            (23, 8),
            (24, 9),
            (25, 10),
            (26, 11),
            (28, 12),
            (29, 13),
            (31, 14),
            (34, 15),
        ];
        self.mov(51, 38);
        self.copy(43, 40);
        self.table(43);
        self.decode(27, &sels);
        self.free(27);
        self.reserve(13, mask(32));
        self.reserve(7, mask(32));
        self.clock(17, 16, 32);
        self.counter(7, 17);
        self.inv(20);
        self.spread(20, 32);
        self.or(20, 17);
        self.free(20);
        self.mov(17, 16);
        self.counter(13, 16);
        self.tap(17, 9, 1);
        self.shift(9, 1);
        for (d, en) in [
            (39, 28),
            (38, 29),
            (40, 23),
            (33, 19),
            (36, 21),
            (32, 22),
            (2, 4),
            (3, 5),
            (11, 6),
            (17, 12),
        ] {
            self.spread(en, 64 - self.m(d).leading_zeros() as i32);
            self.sub(en, d);
            self.free(en);
        }
        for (d, into) in [
            (39, 38),
            (40, 38),
            (33, 32),
            (36, 32),
            (32, 38),
            (2, 3),
            (11, 17),
            (3, 17),
        ] {
            self.mov(d, into);
        }
        // Include in-flight requests before the line FSM sees its start edge.
        self.or(18, 0);
        self.or(37, 0);
        self.copy(0, 8);
        self.free(18);
        self.free(37);
        self.mov(9, 8);
        self.extend(8, 0x01808003);
        self.flip(8, 0x01808000);
        self.spread(1, 25);
        self.sub(1, 8);
        self.mov(8, 17);
        self.mov(17, 38);
        self.inv(30);
        for i in [24, 25, 26, 31, 34, 30] {
            self.stretch(i, 243);
            self.spread(i, 32);
        }
        self.tap(53, 52, mask(32));
        self.shift(53, -8);
        self.upper_half(48);
        self.or(45, 47);
        self.sext(45, 16, 32, 44);
        self.sext(48, 16, 32, 49);
        for (d, en) in [(52, 31), (53, 34), (45, 24), (48, 25), (47, 26)] {
            self.sub(en, d);
            self.mov(d, 38);
            self.free(en)
        }
        // Keep the outer bus at its CPU docking position after shortening
        // the ROM. The approach introduces one delay, leaving five stages.
        self.stretch(38, 286);
        self.finish_bus(38, 30, "rdata", 4, 5);
        self.free(38);
        self.free(30);
        self.free(1);
        // The external wait signal additionally covers pending multiplication.
        self.shift(54, -39);
        self.mov(54, 0);
        self.output(0, 1, "busy");
    }
}
