//! Active-high inhibit lines below the word slices.
use crate::layout::*;
// The 9 row decodes op[3] alone and the 6 row ignores op[0].
// OR enables both AND and XOR, so only nine rows are needed.
const OPS: [i32; 9] = [9, 0, 5, 8, 2, 6, 1, 4, 3];
fn row(j: i32) -> i32 {
    7 + 3 * j + (j - 4).max(0)
}
impl Board {
    pub fn decode(&mut self) {
        self.input(32, 1, 4, "op");
        for i in 0..4 {
            let h = 1 + 2 * i;
            self.rep((32, h, 1), S, 1);
            self.rep((32, h, 3), S, 1);
            if i < 2 {
                for z in [2, 4] {
                    self.put((32, h, z), SOLID);
                }
            }
            for (j, &code) in OPS.iter().enumerate() {
                let z = row(j as i32);
                if j > 4 {
                    self.dust((32, h, z - 3));
                }
                self.dust((32, h, z - 2));
                self.rep((32, h, z - 1), S, 1);
                self.put((32, h, z), SOLID);
                if (code == 9 && i < 3) || (code == 6 && i == 0) {
                    continue;
                }
                self.dust((31, h, z));
                self.rep((30, h, z), W, 1);
                self.put((29, h, z), SOLID);
                if code & (1 << i) != 0 {
                    self.wall((28, h, z), W);
                } else {
                    self.rep((28, h, z), W, 1);
                }
                self.rep((27, h, z), W, 1);
                self.glass((26, h, z));
                if i > 0 && code != 9 && !(code == 6 && i == 1) {
                    self.glass((26, h - 1, z + 1));
                }
            }
        }
        for j in 0..9 {
            let z = row(j);
            for i in 0..=6 {
                self.dust((25 - i, 7 - i, z));
            }
        }
    }
    pub fn selectors(&mut self) {
        // (decode row, tower base, floor wire, final tap direction).
        // The 5 and 8 rows merge on the floor before the XOR tower.
        for (j, x, lane, d) in [
            (0, 2, 2, W),
            (1, 6, 6, E),
            (2, 10, 10, E),
            (3, 10, 12, E),
            (6, 16, 14, E),
        ] {
            let z = row(j);
            self.rep((18, 1, z), W, 1);
            for u in lane..=17 {
                if x < 10 && u == 9 {
                    self.rep((u, 1, z), W, 1);
                } else {
                    self.dust((u, 1, z));
                }
            }
            if x == 10 {
                self.run((lane, 1, z + 1), S, 6, 2);
                self.run((lane, 1, z + 7), S, 24 - z, if j == 2 { 2 } else { 1 });
                self.put((lane, 1, 31), SOLID);
                self.wall((lane, 1, 32), S);
                self.dust((lane, 1, 33));
                if j == 3 {
                    continue;
                }
                self.dust((11, 1, 33));
                self.dust((10, 1, 34));
                self.put((10, 1, 35), SOLID);
                self.wall((10, 1, 36), S);
                self.run((10, 1, 37), S, 7, 7);
            } else if x == 16 {
                self.run((lane, 1, z + 1), S, 6, 3);
                self.run((lane, 1, z + 7), S, 10, 4);
                for z in 44..=46 {
                    self.dust((14, 1, z));
                }
                self.dust((15, 1, 46));
                self.dust((16, 1, 46));
                self.rep((16, 1, 45), N, 2);
                self.put((14, 2, 44), SOLID);
            } else {
                self.run((x, 1, z + 1), S, 7, 2);
                self.run((x, 1, z + 8), S, 30 - z - 7, 2);
                self.run((x, 1, 31), S, 13, 9 - j);
            }
            let r = if x == 10 { E } else { -d };
            self.tower((x, 1, 44), 67, [(S, r), (S, r), (d, -d)], 5, 4);
        }
        for b in 0..32 {
            let h = y(b);
            for (z1, z2, dt) in [(14, 22, 6), (23, 36, 4), (37, 47, 6)] {
                self.run((0, h, z1), S, z2 - z1 + 1, dt);
            }
            for z in 43..=47 {
                self.dust((8, h, z));
            }
            self.run((18, h, 43), S, 5, 1);
            self.run((12, h, 34), S, 8, 5);
            self.dust((12, h, 42));
            self.dust((13, h, 42));
            self.run((13, h, 43), S, 4, 3);
            for x in 12..=13 {
                self.dust((x, h, 47));
            }
            // AND and ADD enter one tick earlier than XOR and SUB.
            for x in [0, 8, 12, 18] {
                self.sub((x, h, 48), S);
                self.put((x, h, 49), SOLID);
            }
            for x in 0..=20 {
                if x == 10 {
                    self.rep((x, h, 50), E, 1);
                } else {
                    self.dust((x, h, 50));
                }
            }
        }
    }

    pub fn sign_fill(&mut self) {
        for x in 33..=37 {
            self.dust((x, 1, 2));
        }
        self.dust((37, 1, 3));
        self.dust((37, 1, 4));
        self.dust((38, 1, 4));
        self.put((39, 1, 4), SOLID);
        self.wall((40, 1, 4), E);
        for x in 41..=43 {
            self.dust((x, 1, 4));
        }
        self.rep((43, 1, 5), S, 1);
        self.lift((43, 1, 6), 69, [(S, W), (S, W), (S, W), (E, W), (E, N)]);
        self.glass((46, 68, 7));
        self.glass((46, 69, 8));
        self.dust((47, 69, 8));
        self.run((47, 69, 9), S, 3, 6);
        self.sub((47, 69, 12), S);
        self.dust((47, 69, 13));
        self.dust((47, 69, 14));
    }
    pub fn controls(&mut self) {
        for (i, x) in [24, 22].into_iter().enumerate() {
            let z = 20 + 4 * i as i32;
            self.rep((19, 1, z), S, 1);
            // turn onto the local floor
            self.dust((19, 1, z + 1));
            for u in 20..=x {
                self.dust((u, 1, z + 1));
            }
            self.rep((x, 1, z + 2), S, 1);
        }
        // Inhibit lines for SLL and SRL/SRA.
        for (i, x, d) in [(0, 57, E), (1, 49, W)] {
            let a = 24 - 2 * i;
            let z = 37 + 2 * i;
            self.run((a, 1, 23 + 4 * i), S, z - 23 - 4 * i, 2);
            for u in a..=a + 9 {
                if u == 29 {
                    self.rep((u, 1, z), E, 1);
                } else {
                    self.dust((u, 1, z));
                }
            }
            self.run((a + 9, 1, z + 1), S, 10, 2);
            self.run((a + 9, 1, z + 11), S, 9, 2);
            let z = z + 20;
            for u in a + 9..=x {
                if u == 44 || u == 54 {
                    self.rep((u, 1, z), E, 1);
                } else {
                    self.dust((u, 1, z));
                }
            }
            self.run((x, 1, z + 1), S, 61 - z, 2);
            self.dust((x, 1, 62));
            self.tower((x, 1, 63), 67, [(S, -d), (S, -d), (d, -d)], 5, 4);
        }
        for b in 0..32 {
            let h = y(b);
            for (x, d) in [(47, W), (59, E)] {
                for i in 0..if d == E && b < 16 { 1 } else { 3 } {
                    self.dust((x + i * d, h, 66));
                }
                self.sub((x, h, 67), S);
                self.put((x, h, 68), SOLID);
                for z in 69..=70 {
                    self.dust((x, h, z));
                }
                if x == 47 {
                    self.rep((x, h, 71), S, 1);
                } else {
                    self.dust((x, h, 71));
                }
            }
        }
    }
}
