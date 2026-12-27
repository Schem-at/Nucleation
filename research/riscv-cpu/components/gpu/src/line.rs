use crate::{slice::*, BuiltTile};
// Work from both differences in parallel. The borrow chooses the magnitude.
impl Board {
    fn delta(&mut self, k: usize, a: usize, b: usize) {
        self.copy(a, k);
        self.copy(b, k + 1);
        self.copy(b, k + 5);
        self.copy(a, k + 6);
        self.add(k, k + 1, k + 2, 7, true, Some(k + 3));
        self.add(k + 5, k + 6, k + 7, 7, true, None);
        self.shift(k + 3, -6);
        self.spread(k + 3, 8);
        self.choose(k + 3, k + 5, k, k + 2);
        self.extend(k + 5, 255);
        // Carry direction through the fold as one bit. Expand at the axis.
        self.cut(k + 3, 1);
    }
    // At every bit a cheaper prefix incrementer uses the lower mismatches
    // between the step direction and the propagate pattern.
    fn axis(&mut self, q: usize, dir: usize, step: usize, start: usize, origin: usize) {
        let temp = q + 1;
        let aux = q + 2;
        self.copy(q, temp);
        self.spread(dir, 7);
        self.xor(temp, dir, aux);
        self.inv(temp);
        self.up(temp, 0, 6, true);
        self.shift(temp, 1);
        self.cut(temp, 126);
        self.extend(temp, 127);
        self.inv(temp);
        self.sub(step, temp);
        self.free(step);
        self.xor(q, temp, aux);
        self.choose(start, origin, q, aux);
        self.close(origin, q - 1);
    }
    // Reduce the seven mismatch bits while climbing to deck two.
    // Only the boolean result needs to make the turn.
    fn endpoint_turn(&mut self) -> (BuiltTile, i32) {
        let z = self.z(12);
        self.free(12);
        let (mut base, end) = self.bend(2, 33, 2, 0);
        let mut reduction = Board::new();
        reduction.resume(12, 127, z);
        reduction.up(12, 0, 10, false);
        let turn = end + 12;
        reduction.stretch(12, turn - 1);
        for x in 48..=50 {
            reduction.t.wire((x, 20, turn));
        }
        for k in end..turn {
            if k == end {
                reduction.t.rep((50, 20, k), "south");
            } else {
                reduction.t.wire((50, 20, k));
            }
        }
        for (p, state) in reduction.t.blocks {
            base.put(p, state);
        }
        self.resume(12, 1, 0);
        (base, end)
    }

    // Register the error beside its adder. Crossing the first two bends
    // in each direction would miss the next 400 gt clock edge. Take a
    // second clock branch straight up from the back of the input lever.
    fn error_register(&mut self, origin: i32) {
        self.t.rep((68, -40, -origin - 1), "south");
        self.t.put((68, -40, -origin - 2), crate::ROCK);
        for h in [-40, -21] {
            self.express(68, h, -origin - 2, -1);
        }
        self.t.wire((68, -1, -origin - 2));
        self.t.wire((68, 0, -origin - 1));
        self.resume(17, 1, -origin - 1);
        self.resume(16, 0, -origin - 1);
        self.resume(15, 0, -origin - 1);
        self.clock(17, 16, 8);
        self.reg(15, 16, 255, 17);
        self.free(17);
    }
    // Static X0 and Y0 are read twice. Send the second tap
    // directly to the axis multiplexers to bypass all four bends.
    fn axis_inputs(&mut self, origin: i32) {
        for i in [2, 32] {
            let x = 4 * i as i32;
            for b in 0..7 {
                let d = if b % 2 == 0 { 1 } else { -1 };
                // The low bit taps the lever directly. The others fan
                // out behind it, alternating sides for tower clearance.
                let z = if b == 0 { -origin } else { -origin - 1 - b };
                if b > 0 {
                    self.along(i, b - 40, -origin, z + 1);
                    self.t.put((x, 2 * b - 80, z), crate::ROCK);
                }
                self.t.riser((x, 2 * b - 80, z), 80, d);
                self.along(i, b, z, 0);
            }
            self.resume(i, 127, 0);
        }
    }

    pub fn raster(&mut self) {
        // x0 x1 y0 y1 at 2,3,32,33. clock 17, start 18.
        for (r, m) in [(19, 1), (21, 127)] {
            self.reserve(r, m)
        }
        // Only the MMIO layout has the clear strobe on track 37.
        let standalone = self.m(37) == 0;
        if !standalone {
            self.reserve(15, 255);
        }
        let mut turns = Vec::new();
        self.copy(17, if standalone { 0 } else { 35 });
        if standalone {
            self.copy(17, 34);
        }
        self.clock(17, 16, 8);
        if self.m(38) != 0 {
            self.wait_signal(38, 12);
            self.lock(17, 38);
        }

        self.delta(4, 3, 2);
        self.reg(10, 11, 127, 17);
        self.reg(21, 22, 127, 17);
        if !standalone {
            self.reg(15, 16, 255, 17);
        }
        self.reg(19, 20, 1, 17);
        self.free(17);
        self.delta(24, 33, 32);
        if standalone {
            self.free(2);
            self.free(32);
        }
        self.copy(11, 1);
        self.copy(22, if standalone { 31 } else { 34 });
        if standalone {
            // End the three output buses here, below all four turns.
            self.copy(20, 4);
            self.copy(4, 5);
            self.output(5, 1, "busy");

            self.copy(0, 6);
            self.wait_signal(0, 4);
            self.blank(1, 0, "px", 10);
            self.wait_signal(34, 5);
            self.blank(31, 34, "py", 5);
            self.wait_signal(6, 4);
            self.blank(4, 6, "plot_strobe", 5);
            for i in [0, 1, 4, 5, 6, 31, 34] {
                self.free(i);
            }
        } else {
            self.copy(20, 0);
        }
        // Endpoint reduction and run bit.
        self.copy(11, 12);
        self.xor(12, 3, 13);
        self.copy(22, 23);
        self.xor(23, 33, 24);
        self.mov(23, 12);
        if standalone {
            turns.push(self.endpoint_turn());
        } else {
            self.reduce(12, 7);
        }
        self.copy(20, 14);
        self.inv(12);
        self.sub(12, 14);
        self.free(12);
        if self.m(38) != 0 {
            self.sub(38, 14);
        }
        self.free(38);
        if !standalone {
            self.copy(20, 38);
            self.sub(35, 38);
            self.sub(35, 37);
        }
        self.tap(18, 14, 1);
        self.close(14, 19);

        // dx and dy. Borrow is steep.
        self.copy(9, 12);
        self.copy(29, 13);
        // Only the final borrow is needed. Skip the difference XOR bank.
        self.copy(12, 14);
        self.sub(13, 14);
        self.sub(12, 13);
        self.free(12);
        self.carry(13, 8);
        self.tap(13, 23, 128);
        self.free(13);
        self.shift(23, -7);
        self.spread(23, 8);
        self.copy(9, 12);
        self.copy(29, 13);
        self.choose(23, 29, 9, 14); // major
        self.choose(23, 12, 13, 14); // minor
        self.cut(23, 1);
        if standalone {
            // Leave room on the return for both 24-block ramps.
            turns.push(self.bend(2, 33, -2, 90));
            self.error_register(turns[0].1 - turns[1].1);
        } else {
            // Clear the vertical connections to the MMIO register bank.
            self.stretch(12, self.z(12) + 7);
            turns.push(self.bend(2, 33, 2, 0));
        }
        self.copy(29, 26);
        self.shift(26, -1);
        self.extend(26, 255);
        self.mov(16, 13); // error loaded as major/2
        self.mov(12, 16);
        self.add(13, 16, 14, 8, false, None);
        self.copy(13, 14);
        self.mov(29, 16);
        self.add(14, 16, 12, 8, true, Some(24));
        if standalone {
            turns.push(self.bend(2, 33, 2, 0));
        }
        self.shift(24, -7);
        self.spread(24, 8);
        self.choose(24, 13, 14, 12);
        self.spread(18, 8);
        self.choose(18, 26, 13, 12);
        self.close(26, 15);
        self.spread(23, 7);
        self.spread(20, 7);
        self.copy(23, 25);
        self.inv(25);
        self.inv(24);
        self.sub(24, 23);
        self.sub(24, 25);
        self.free(24);
        self.inv(20);
        self.or(20, 23);
        self.or(20, 25);
        if standalone {
            turns.push(self.bend(2, 33, -2, 0));
            self.axis_inputs(turns[0].1 - turns[1].1 + turns[2].1 - turns[3].1);
        }
        self.axis(11, 7, 23, 18, 2);
        self.axis(22, 27, 25, 18, 32);
        turns.push((std::mem::take(&mut self.t), 0));
        self.t = crate::fold::assemble(turns);
    }
}
pub fn build_bresenham_unit() -> BuiltTile {
    let mut s = Board::new();
    for (i, n) in [(2, "x0"), (3, "x1"), (32, "y0"), (33, "y1")] {
        s.input(i, 127, n);
    }
    s.input(17, 1, "clk");
    s.input(18, 1, "start");
    s.raster();
    s.t.finish("gpu_bresenham", 108)
}
