//! Roof comparison logic and parallel routes back to result bit 0.
use crate::layout::*;
impl Board {
    fn descent(&mut self, mut p: crate::Point, lengths: [i32; 6], landing: i32) {
        let mut d = E;
        for (i, n) in lengths.into_iter().enumerate() {
            self.dust(p);
            for _ in 0..n {
                p.0 += d;
                p.1 -= 1;
                self.dust(p);
            }
            if i != 5 {
                p.2 += 1;
                self.rep(p, S, 1);
                p.2 += 1;
                if i == 2 {
                    for _ in 0..landing {
                        self.dust(p);
                        p.2 += 1;
                    }
                }
            }
            d = -d;
        }
    }
    pub fn comparisons(&mut self) {
        // Bring mismatch, sign difference and final borrow to the roof.
        self.glass((10, 68, 26));
        self.glass((10, 69, 27));
        self.glass((14, 68, 28));
        self.glass((14, 69, 29));
        for x in 15..=26 {
            if x == 19 {
                self.rep((x, 69, 28), E, 3);
            } else {
                self.dust((x, 69, 28));
            }
        }
        for x in [15, 26] {
            self.dust((x, 69, 29));
            self.dust((x, 69, 30));
        }
        self.glass((20, 67, 30));
        self.glass((20, 68, 31));
        self.glass((20, 69, 32));
        self.dust((20, 69, 33));
        self.dust((20, 69, 34));
        self.dust((20, 69, 35));
        for x in 18..=20 {
            self.dust((x, 69, 36));
        }
        // Sign difference selects inverted borrow or plain borrow.
        self.rep((18, 69, 37), S, 1);
        self.put((18, 69, 38), SOLID);
        self.wall((18, 69, 39), S);
        self.run((20, 69, 37), S, 3, 2);
        self.run((15, 69, 31), S, 7, 4);
        self.rep((15, 69, 38), S, 3);
        self.put((15, 69, 39), SOLID);
        self.wall((15, 69, 40), S);
        self.dust((16, 69, 40));
        self.rep((17, 69, 40), E, 1);
        self.run((26, 69, 31), S, 4, 2);
        self.run((26, 69, 35), S, 4, 3);
        self.dust((26, 69, 39));
        for x in 22..=26 {
            self.dust((x, 69, 40));
        }
        self.rep((21, 69, 40), W, 1);
        for x in [18, 20] {
            self.sub((x, 69, 40), S);
            self.put((x, 69, 41), SOLID);
        }
        for x in 16..=20 {
            self.dust((x, 69, 42));
        }
        // Unsigned and signed staircases have different launch heights.
        self.dust((21, 67, 30));
        self.dust((22, 67, 30));
        self.descent((23, 67, 30), [11, 11, 11, 11, 9, 9], 0);
        self.dust((23, 5, 41));
        self.dust((23, 5, 42));
        self.dust((23, 5, 43));
        self.dust((24, 5, 43));
        self.rep((24, 5, 44), S, 1);
        self.run((24, 5, 45), S, 10, 1);
        self.rep((24, 5, 55), S, 1);
        self.run((24, 5, 56), S, 14, 1);
        self.descent((21, 69, 42), [11, 10, 12, 11, 11, 9], 2);
        for x in 25..=28 {
            self.dust((x, 5, 55));
        }
        self.dust((28, 5, 56));
        self.rep((28, 5, 57), S, 1);
        for z in 58..=69 {
            self.dust((28, 5, z));
        }
        // Feed the SLTU and SLT inhibits underneath the two descents.
        self.rep((18, 1, 31), W, 1);
        self.dust((17, 1, 31));
        self.dust((16, 1, 31));
        self.run((16, 1, 32), S, 4, 2);
        self.rep((16, 1, 36), S, 1);
        self.run((16, 1, 37), S, 5, 3);
        for x in 16..=20 {
            self.dust((x, 1, 42));
        }
        self.dust((21, 2, 42));
        for x in 22..=25 {
            self.dust((x, 3, 42));
        }
        self.run((25, 3, 43), S, 5, 2);
        self.run((25, 3, 48), S, 12, 3);
        for x in 22..=25 {
            self.dust((x, 3, 60));
        }
        self.run((22, 3, 61), S, 5, 2);
        self.rep((18, 1, 35), W, 1);
        self.dust((17, 1, 35));
        self.dust((17, 1, 36));
        self.dust((18, 1, 36));
        self.rep((18, 1, 37), S, 3);
        self.dust((18, 1, 38));
        self.dust((18, 2, 39));
        for x in 18..=30 {
            self.dust((x, 3, 40));
        }
        self.rep((30, 3, 41), S, 4);
        self.run((30, 3, 42), S, 12, 3);
        self.run((30, 3, 54), S, 12, 2);
        for (x, d) in [(22, E), (30, W)] {
            for j in 3..=5 {
                self.dust((x, j, 63 + j));
            }
            self.rep((x, 5, 69), S, 1);
            self.dust((x, 5, 70));
            self.rep((x + d, 5, 70), d, 1);
            self.sub((x + 2 * d, 5, 70), S);
            self.put((x + 2 * d, 5, 71), SOLID);
        }
    }

    pub fn branch(&mut self) {
        self.input(0, 63, 3, "br_op");
        self.rep((0, 63, 1), S, 1);
        for z in 2..=5 {
            self.dust((0, 63, z));
        }
        for i in 1..=6 {
            self.dust((0, 63 + i, 5 + i));
        }
        self.rep((0, 65, 1), S, 1);
        self.put((0, 65, 2), SOLID);
        self.rep((0, 65, 3), S, 1);
        self.dust((0, 65, 4));
        self.dust((1, 65, 4));
        for i in 1..=4 {
            self.dust((1, 65 + i, 4 + i));
        }
        self.dust((2, 69, 8));
        self.dust((3, 69, 8));
        self.rep((0, 67, 1), S, 1);
        self.put((0, 67, 2), SOLID);
        self.dust((1, 67, 2));
        self.dust((2, 68, 2));
        for z in 2..=6 {
            self.dust((3, 69, z));
        }
        for x in 4..=6 {
            self.dust((x, 69, 6));
        }
        // Mismatch when the top branch bit is clear.
        for (x, first, n, t) in [
            (6, 7, 3, 3),
            (6, 10, 10, 4),
            (6, 20, 10, 4),
            (6, 30, 10, 4),
            (6, 40, 10, 4),
            (10, 28, 4, 3),
            (10, 32, 12, 2),
            (10, 44, 6, 1),
        ] {
            self.run((x, 69, first), S, n, t);
        }
        for x in 6..=8 {
            self.dust((x, 69, 50));
        }
        self.rep((9, 69, 50), E, 1);
        self.sub((10, 69, 50), S);
        self.run((10, 69, 51), S, 8, 2);
        self.run((10, 69, 59), S, 4, 2);
        self.run((10, 69, 63), S, 5, 3);

        // Invert the two less-than predicates before selection.
        self.dust((15, 69, 42));
        self.dust((14, 69, 42));
        self.run((14, 69, 43), S, 8, 1);
        self.run((14, 69, 51), S, 10, 2);
        for x in 21..=23 {
            self.dust((x, 69, 36));
        }
        self.dust((24, 68, 36));
        for x in 25..=28 {
            if x == 26 {
                self.rep((x, 67, 36), E, 2);
            } else {
                self.dust((x, 67, 36));
            }
        }
        self.dust((28, 68, 37));
        self.dust((28, 69, 38));
        self.run((28, 69, 39), S, 7, 1);
        for z in 46..=49 {
            self.dust((28, 69, z));
        }
        self.dust((27, 69, 49));
        for x in 22..=26 {
            self.dust((x, 69, 49));
        }
        self.rep((22, 69, 50), S, 1);
        self.run((22, 69, 51), S, 10, 2);
        for x in [14, 22] {
            self.dust((x, 69, 61));
            self.rep((x, 69, 62), S, 1);
            self.put((x, 69, 63), SOLID);
            self.wall((x, 69, 64), S);
        }
        for x in 14..=22 {
            self.dust((x, 69, 65));
        }
        for (z, n, t) in [
            (9, 8, 4),
            (17, 10, 5),
            (27, 10, 5),
            (37, 10, 5),
            (47, 10, 2),
        ] {
            self.run((3, 69, z), S, n, t);
        }
        self.dust((3, 69, 57));
        self.dust((3, 68, 58));
        self.dust((3, 67, 59));
        for x in 3..=16 {
            if x == 12 {
                self.rep((x, 67, 60), E, 1);
            } else {
                self.dust((x, 67, 60));
            }
        }
        self.dust((17, 68, 60));
        self.dust((18, 69, 60));
        self.rep((18, 69, 61), S, 1);
        self.put((18, 69, 62), SOLID);
        self.rep((17, 69, 62), W, 1);
        self.wall((19, 69, 62), E);
        for (x, d) in [(16, W), (20, E)] {
            self.dust((x, 69, 62));
            self.dust((x, 69, 63));
            self.rep((x + d, 69, 63), d, 1);
        }
        self.run((6, 69, 51), S, 9, 4);
        self.dust((6, 69, 60));
        self.dust((6, 68, 61));
        self.dust((6, 67, 62));
        for x in 6..=9 {
            self.dust((x, 67, 63));
        }
        self.rep((10, 67, 63), E, 1);
        self.dust((11, 67, 63));
        self.dust((11, 68, 62));
        self.dust((12, 69, 62));
        self.dust((12, 69, 63));
        self.rep((12, 69, 64), S, 1);
        self.put((12, 69, 65), SOLID);
        self.wall((12, 69, 66), S);
        self.rep((13, 69, 66), E, 1);
        self.sub((14, 69, 66), S);
        self.put((14, 69, 67), SOLID);
        for x in 10..=14 {
            self.dust((x, 69, 68));
        }

        // Match the polarity input to the comparison result.
        self.rep((0, 69, 12), S, 1);
        self.run((0, 69, 13), S, 9, 4);
        for z in [22, 32, 42, 52, 62] {
            self.run(
                (0, 69, z),
                S,
                if z == 62 { 8 } else { 10 },
                if z == 62 { 1 } else { 5 },
            );
        }
        self.put((0, 69, 70), SOLID);
        self.rep((0, 69, 71), S, 1);
        self.dust((0, 69, 72));
        self.dust((0, 68, 73));
        for x in 0..=10 {
            if x == 6 {
                self.rep((x, 67, 74), E, 1);
            } else {
                self.dust((x, 67, 74));
            }
        }
        self.dust((11, 68, 74));
        self.dust((12, 69, 74));
        self.dust((12, 69, 73));
        for x in 10..=12 {
            self.dust((x, 69, 72));
        }
        // Final XOR runs west. Invert it at the south output for XNOR.
        let p = |u, v| (8 - v, 69, 68 + u);
        for d in [0, 4] {
            self.rep(p(d, -1), W, 1);
            self.put(p(d, 0), SOLID);
            self.rep(p(d, 1), W, 2);
            self.dust(p(d, 2));
            self.dust(p(d, 3));
            self.sub(p(d, 4), W);
            self.rep(p(d, 5), W, 1);
        }
        self.wall(p(1, 0), S);
        self.wall(p(3, 0), N);
        for i in 0..3 {
            self.dust(p(2, i));
        }
        self.put(p(2, 3), SOLID);
        self.wall(p(2, 4), W);
        self.dust(p(1, 4));
        self.dust(p(3, 4));
        for i in 0..=4 {
            self.dust(p(i, 6));
        }
        self.dust((2, 69, 73));
        self.put((2, 69, 74), SOLID);
        self.wall((3, 69, 74), E);
        self.rep((3, 69, 75), S, 1);
        self.0.outputs.insert("br_taken".into(), vec![(3, 69, 75)]);
    }
}
