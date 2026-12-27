//! Final data merge and converging zero detector.
use crate::layout::*;
impl Board {
    pub fn outputs(&mut self) {
        for b in 0..32 {
            let h = y(b);
            self.run((20, h, 51), S, 5, 1);
            self.run((20, h, 56), S, 16, 1);
            for x in 20..=59 {
                match x {
                    30 => self.rep((x, h, 72), E, 1),
                    46 | 56 => self.rep((x, h, 72), W, 1),
                    _ => self.dust((x, h, 72)),
                }
            }
            self.rep((45, h, 73), S, 2);
            self.rep((45, h, 74), S, 2);
            self.rep((45, h, 75), S, 1);
            self.0
                .outputs
                .entry("y".into())
                .or_default()
                .push((45, h, 75));
            // The low 18 bits rise to bit 17 on a glass ladder.
            if b <= 17 {
                let g = (b - 1).max(0) / 7;
                let x = 44 - 2 * g;
                self.rep((x, h, 73), S, g + 1);
                self.glass((x, h, 74));
                if b > 0 {
                    self.glass((x, h - 1, 75));
                }
                if b > 0 && b % 7 == 0 {
                    self.rep((x - 1, h, 74), W, 1);
                    self.glass((x - 2, h, 74));
                }
            }
        }
        // The high 14 bits descend in three alternating flights.
        // Delay each tap to account for the intervening repeaters.
        for i in 0..=12 {
            self.dust((31 + i, 67 - i, 74));
            if i % 2 == 0 {
                self.rep((31 + i, 67 - i, 73), S, 1);
            }
        }
        self.dust((43, 55, 75));
        self.rep((42, 55, 75), W, 1);
        for i in 0..=10 {
            self.dust((41 - i, 55 - i, 75));
            if i > 0 && i % 2 == 0 {
                self.dust((41 - i, 55 - i, 74));
                self.rep((41 - i, 55 - i, 73), S, 2);
            }
        }
        self.rep((32, 45, 74), E, 1);
        for i in 0..=6 {
            self.dust((33 + i, 45 - i, 74));
            if i > 0 && i < 6 && i % 2 == 0 {
                self.rep((33 + i, 45 - i, 73), S, 3);
            }
        }
        self.dust((39, 39, 75));
        self.dust((38, 38, 75));
        self.dust((37, 37, 75));
        self.dust((37, 37, 74));
        self.wall((36, 36, 74), W);
        self.rep((36, 36, 75), S, 1);
        self.0.outputs.insert("zero".into(), vec![(36, 36, 75)]);
        self.0.latency_gt = 72;
        self.0.name = "Astra RV32I ALU".into();
    }
}
