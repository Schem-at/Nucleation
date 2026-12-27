//! North-face inputs and top-level routing.
use crate::{layout::*, BuiltTile};

impl Board {
    fn operands(&mut self) {
        self.input(53, y(0), 32, "b");
        self.input(47, y(0), 32, "a");
        for b in 0..32 {
            let h = y(b);
            // Strongly driven blocks double as floors for perpendicular
            // repeaters. The low five B bits continue south into shift_bus.
            for x in [47, 53] {
                for z in [1, 3] {
                    self.rep((x, h, z), S, 1);
                    self.put((x, h, z + 1), SOLID);
                }
            }
            for x in 48..=59 {
                match x {
                    48 | 58 => self.glass((x, h, 2)),
                    53 => self.crossing((x, h + 1, 2), E, 1),
                    59 => self.dust((x, h, 2)),
                    _ => self.dust((x, h + 1, 2)),
                }
            }
            // Both arms reach the first barrel gate after nine ticks.
            self.rep((59, h, 3), S, 2);
            self.run((59, h, 4), S, 11, 5);
            if b == 31 {
                // Also tap the sign for SRA on the roof.
                self.dust((47, h, 5));
                self.dust((47, h, 6));
                self.glass((47, h, 7));
                self.run((47, h, 8), S, 7, 7);
            } else {
                self.run((47, h, 5), S, 10, 7);
            }
            for z in [2, 4] {
                self.put((32, h, z), SOLID);
            }
        }
    }

    // Top-slice torches would otherwise power the support under roof dust.
    fn insulate_roof(&mut self) {
        let (width, _, depth) = self.0.dims;
        for x in 0..width {
            for z in 0..depth {
                if self
                    .0
                    .blocks
                    .get(&(x, y(31), z))
                    .is_some_and(|s| s.contains("wall_torch"))
                    && self
                        .0
                        .blocks
                        .get(&(x, y(32), z))
                        .is_some_and(|s| s.contains("wire"))
                {
                    *self.0.blocks.get_mut(&(x, y(31) + 1, z)).unwrap() = GLASS.into();
                }
            }
        }
    }
}

/// Build the settled RV32I ALU with a common 72 game tick output edge.
pub fn build_alu_32() -> BuiltTile {
    let mut w = Board::default();
    w.operands();
    w.barrels();
    w.arithmetic();
    w.sums();
    w.decode();
    w.selectors();
    w.sign_fill();
    w.controls();
    w.comparisons();
    w.branch();
    w.outputs();
    w.insulate_roof();
    w.0.bake()
}
