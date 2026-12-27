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
    pub fn raster(&mut self) {
        // x0 x1 y0 y1 at 2,3,32,33. clock 17, start 18.
        for (r, m) in [(15, 255), (19, 1), (21, 127)] {
            self.reserve(r, m)
        }
        self.copy(17, 35);
        self.clock(17, 16, 8);
        if self.m(38) != 0 {
            self.wait_signal(38, 12);
            self.lock(17, 38);
        }

        self.delta(4, 3, 2);
        self.reg(10, 11, 127, 17);
        self.reg(21, 22, 127, 17);
        self.reg(15, 16, 255, 17);
        self.reg(19, 20, 1, 17);
        self.free(17);
        self.delta(24, 33, 32);
        self.copy(11, 1);
        self.copy(22, 34);
        self.copy(20, 0);
        // Endpoint reduction and run bit.
        self.copy(11, 12);
        self.xor(12, 3, 13);
        self.copy(22, 23);
        self.xor(23, 33, 24);
        self.mov(23, 12);
        self.reduce(12, 7);
        self.copy(20, 14);
        self.inv(12);
        self.sub(12, 14);
        self.free(12);
        if self.m(38) != 0 {
            self.sub(38, 14);
        }
        self.free(38);
        self.copy(20, 38);
        if self.m(37) != 0 {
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
        // Clear the vertical connections to the MMIO register bank.
        if self.m(37) != 0 {
            self.stretch(12, self.z(12) + 7);
        }
        let mut base = self.bend(2, 33);
        self.copy(29, 26);
        self.shift(26, -1);
        self.extend(26, 255);
        self.mov(16, 13); // error loaded as major/2
        self.mov(12, 16);
        self.add(13, 16, 14, 8, false, None);
        self.copy(13, 14);
        self.mov(29, 16);
        self.add(14, 16, 12, 8, true, Some(24));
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
        self.axis(11, 7, 23, 18, 2);
        self.axis(22, 27, 25, 18, 32);
        for ((x, h, z), s) in std::mem::take(&mut self.t).blocks {
            base.put(
                (x + 2, h + 20, self.seam - z),
                crate::fold::mirrored(s, "north", "south"),
            );
        }
        self.t = base;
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
    s.output(0, 1, "busy");
    // The folded return ramps end at 238. Leave clearance for the clock.
    for i in 2..34 {
        s.resume(i, 0, 241)
    }
    s.stretch(35, 241);
    s.copy(35, 2);
    s.copy(35, 33);
    s.copy(35, 37);
    s.blank(1, 2, "px", 6);
    s.blank(34, 33, "py", 16);
    s.blank(38, 37, "plot_strobe", 15);
    s.t.finish("gpu_bresenham", 126)
}
