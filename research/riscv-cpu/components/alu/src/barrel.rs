//! Mirror the left and right barrels around the descending shift bus.
//! Positive dir shifts toward higher bits. Lane 32 supplies sign fill.
use crate::layout::*;
const CENTER: i32 = 53;
const GATES: [i32; 5] = [16, 23, 34, 43, 52];
// Both data and shift controls must incur the same delay per stage.
const DELAYS: [i32; 5] = [2, 2, 3, 5, 7];
impl Board {
    // Straight and displaced paths have complementary side inhibits.
    fn select(&mut self, dir: i32, g: i32, k: usize) {
        let x = |u| CENTER + dir * u;
        let distance = 1 << k;
        let (lo, top) = if dir < 0 {
            (y(distance), y(32))
        } else {
            (y(0), y(31 - distance))
        };
        let z = g - 4;
        for u in 1..=6 {
            self.dust((x(u), 1, z));
        }
        self.rep((x(2), 1, z + 1), S, 2);
        self.tower(
            (x(2), 1, g - 2),
            67,
            [(S, dir), (dir, -dir), (dir, N)],
            5,
            4,
        );
        self.put((x(7), 1, z), SOLID);
        self.wall((x(8), 1, z), dir);
        for u in 9..=15 {
            self.dust((x(u), 1, z));
        }
        self.dust((x(15), 1, z + 1));
        self.rep((x(15), 1, g - 2), S, 1);
        self.dust((x(15), 1, g - 1));
        self.dust((x(15), 1, g));
        self.put((x(15), 2, g - 1), SOLID);
        self.tower((x(14), 1, g), top, [(-dir, N); 3], lo, (71 - top).min(12));
    }
    // Drop B[0..5] together, peeling the lowest remaining bit off
    // at each gate. The first descent bridges four blocks to the floor.
    fn shift_bus(&mut self) {
        let mut z = 4;
        for (i, g) in GATES.into_iter().enumerate() {
            let n = if i == 0 { 4 } else { 2 };
            for b in 0..5 - i as i32 {
                let mut h = 1 + 2 * b + n;
                let mut q = g - 4 - 2 * n;
                if i > 0 {
                    self.run((CENTER, h, z + 1), S, q - z, DELAYS[i - 1]);
                }
                for _ in 0..n {
                    self.dust((CENTER, h, q + 1));
                    h -= 1;
                    self.glass((CENTER, h, q + 2));
                    q += 2;
                }
            }
            z = g - 4;
            for dir in [-1, 1] {
                self.select(dir, g, i);
            }
        }
    }
    fn stage(&mut self, dir: i32, k: usize) {
        let x = |u| CENTER + dir * u;
        let g = GATES[k];
        let next = GATES.get(k + 1).copied().unwrap_or(67);
        let t = DELAYS[k];
        for b in 0..=if dir < 0 { 32 } else { 31 } {
            let h = y(b);
            for u in 6..=8 {
                self.dust((x(u), h, g - 1));
            }
            // Sign fill passes every stage unchanged. The final stage
            // only needs its displaced output.
            if b != 32 || k != 4 {
                if b == 32 {
                    self.rep((x(6), h, g), S, 1);
                } else {
                    self.sub((x(6), h, g), S);
                }
                self.run((x(6), h, g + 1), S, next - g - 2, t - 1);
            }
            let dest = b + dir * (1 << k);
            if !(0..32).contains(&dest) {
                continue;
            }
            self.sub((x(8), h, g), S);
            if k >= 2 {
                continue;
            }
            self.slope((x(8), h, g + 1), S, dir, 2 << k, b == 32);
            for l in dest..=if b == 32 { 31 } else { dest } {
                self.rep((x(8), y(l), next - 2), S, 1);
            }
        }
        if k >= 2 {
            self.paired(dir, k, next);
        }
    }
    // Shifts by 4, 8 and 16. Splitting adjacent bits across two Z
    // rows leaves four blocks of vertical clearance in each row. This
    // permits a full step per dust cell with concrete supports.
    fn paired(&mut self, dir: i32, k: usize, next: i32) {
        let rise = if k == 2 { 4 } else { 8 };
        let count = if k == 4 { 4 } else { 2 };
        let mut x = CENTER + dir * 8;
        let mut dx = dir;
        let mut z = next - 4 - 3 * (count - 1);
        let mut low = if dir == 1 { 0 } else { 1 << k };
        let mut high = if dir == 1 { 31 - (1 << k) } else { 32 };
        for b in low..=high {
            if k == 2 {
                self.put((x, y(b), z - 1), SOLID);
            } else {
                self.rep((x, y(b), z - 1), S, 1);
            }
            if b % 2 == 1 {
                if k == 2 {
                    self.dust((x, y(b), z));
                } else {
                    self.put((x, y(b), z), SOLID);
                }
            }
        }
        for j in 0..count {
            let tail = j + 1 == count;
            for b in low..=high {
                let lane = b % 2;
                for i in 0i32..=rise + 1 {
                    // Place the flat landing before a rise or after a fall.
                    let dy = if dir == 1 {
                        (i - 1).max(0)
                    } else {
                        -i.min(rise)
                    };
                    self.dust((x + dx * i, y(b) + dy, z + lane));
                }
            }
            if dir < 0 {
                // Fan out the roof bit to each newly vacated lane.
                for offset in (2..=rise).step_by(2) {
                    let lane = offset / 2 % 2;
                    self.dust((x + dx * (offset - 1), 69, z + lane));
                    for i in offset..=rise + 1 {
                        self.dust((x + dx * i, 69 - (i.min(rise) - offset), z + lane));
                    }
                }
            }
            x += dx * (rise + 1);
            dx = -dx;
            low += dir * rise / 2;
            if dir > 0 {
                high += rise / 2;
            }
            for b in low..=high {
                if tail && b == 32 {
                    continue;
                }
                let r = z + 1 + b % 2;
                self.rep((x, y(b), r), S, if k > 2 && j == 1 { 2 } else { 1 });
                if !tail || b % 2 == 0 {
                    self.put((x, y(b), r + 1), SOLID);
                }
            }
            z += 3;
        }
    }
    // Short shifts keep the two-block pitch. Alternate glass and
    // concrete to isolate the dust on vertically adjacent lanes.
    fn slope(&mut self, p: crate::Point, d: i32, dy: i32, n: i32, fill: bool) {
        for i in 0..2 * n {
            let mut q = step(p, d, i);
            let dh = (i + 1) / 2;
            q.1 += dy * dh;
            if (i % 2 == 0) == (dy > 0) {
                self.glass(q)
            } else {
                self.dust(q)
            }
            if fill {
                for k in 1..=dh / 2 {
                    let r = (q.0, q.1 + 2 * k, q.2);
                    if i % 2 == 0 {
                        self.dust(r)
                    } else {
                        self.glass(r)
                    }
                }
            }
        }
    }
    pub fn barrels(&mut self) {
        self.shift_bus();
        for dir in [-1, 1] {
            for k in 0..5 {
                self.stage(dir, k);
            }
        }
    }
}
