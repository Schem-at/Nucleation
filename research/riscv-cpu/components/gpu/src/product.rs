use crate::slice::*;
impl Board {
    pub fn product(&mut self, k: usize, n: i32) {
        // k=A, k+12=B; k+6=start and k+7=clock.
        let m = mask(n);
        let a = k;
        let b = k + 12;
        let start = k + 6;
        let clk = k + 7;
        let x = k + 2;
        let y = k + 11;
        let acc = k + 4;
        self.clock(clk, k + 8, n);
        self.spread(start, n);
        for i in [x, y, acc] {
            self.reserve(i - 1, m)
        }
        for i in [x, y, acc] {
            self.reg(i - 1, i, m, clk)
        }
        self.free(clk);
        self.copy(acc, k + 14);
        if n == 40 {
            self.copy(y, k + 15);
            self.tap(start, k + 15, 1);
            self.up(k + 15, 0, 39, false);
        }
        self.tap(y, k + 9, 1);
        self.inv(k + 9);
        self.spread(k + 9, n);
        self.copy(x, k + 7);
        self.sub(k + 9, k + 7);
        self.free(k + 9);
        self.shift(y, -1);
        self.extend(y, m);
        self.shift(x, 1);
        self.cut(x, m & !1);
        self.extend(x, m);
        self.choose(start, a, x, k + 5);
        self.close(a, x - 1);
        self.choose(start, b, y, k + 9);
        self.close(b, y - 1);
        self.add(acc, k + 7, k + 5, n, false, None);
        self.sub(start, acc);
        self.close(acc, acc - 1);
        self.free(start);
    }
    pub fn sext(&mut self, i: usize, from: i32, to: i32, t: usize) {
        self.tap(i, t, 1 << (from - 1));
        self.up(t, from - 1, to - 1, true);
        self.mov(t, i);
    }
}
pub fn build_math_mmio() -> crate::BuiltTile {
    let mut s = Board::new();
    s.input(0, 65535, "mul_a");
    s.input(12, 65535, "mul_b");
    s.input(6, 1, "start");
    s.input(7, 1, "clk");
    s.sext(0, 16, 24, 1);
    s.sext(12, 16, 24, 13);
    s.copy(7, 15);
    s.product(0, 24);
    s.input(20, 255, "angle");
    s.table_rows(20);
    s.cut(14, mask(24) & !255);
    // Split the blanking clock before the ROM. End the product bus at
    // the accumulator instead of running 16 bits alongside the lookup.
    s.copy(15, 16);
    s.wait_signal(15, 7);
    s.blank(14, 15, "product", 15);
    let mut upper = s.fold_table(20, Some(16));
    upper.quadrants(20);
    upper.copy(16, 21);
    upper.copy(16, 26);
    upper.blank(22, 21, "sin", 6);
    upper.blank(25, 26, "cos", 4);
    s.attach_return(upper);
    s.t.finish("gpu_math", 126)
}
