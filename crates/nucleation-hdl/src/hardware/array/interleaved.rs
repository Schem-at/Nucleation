//! Each side keeps four blocks of clearance between words. The single
//! write rail feeds both sides, with even addresses at positive Z.
//! Both readers are disabled by default, so a pair of one-way diodes
//! can join their rails at the far end without driving the other side.
use super::{forward, repeater, Array, HdlError, DUST, FLOOR};

fn side(word: usize) -> i32 {
    if word.is_multiple_of(2) {
        1
    } else {
        -1
    }
}

impl Array {
    pub(super) fn interleaved_select(
        &mut self,
        x: i32,
        word: usize,
        write: bool,
    ) -> Result<(), HdlError> {
        let s = side(word);
        if write {
            self.riser(x, 0, -11)?;
            self.on((x, -5, s), DUST)?;
            self.riser(x, 2 * s, -5)?;
        } else {
            if s < 0 {
                // Dip under the write selects. The lids keep this wire
                // from climbing to their dust. One diode at the crossing
                // insulates it from the two powered tower bases beside it.
                for (dx, z) in [(0, 4), (0, 3), (2, -3), (2, -4)] {
                    self.on((x + dx, -5, z), DUST)?;
                }
                for z in -3_i32..=3 {
                    if z == 0 {
                        self.on((x + 1, -6, z), &repeater("south"))?;
                    } else {
                        self.on((x + 1, -6, z), DUST)?;
                    }
                    if z.abs() < 3 {
                        self.put((x + 1, -5, z), FLOOR)?;
                    }
                }
                self.on((x + 1, -5, -4), &repeater("east"))?;
            }
            self.riser(x, 4 * s, -5)?;
        }
        Ok(())
    }

    pub(super) fn interleaved_slice(&mut self, bit: usize) -> Result<(), HdlError> {
        let y = 2 * bit as i32;
        for word in 0..self.depth {
            let s = side(word);
            let x = self.pitch * word as i32;
            self.step((x - 2, y, 2 * s), bit, true, s)?;
            self.on((x - 1, y, 2 * s), &repeater("west"))?;
            for z in [1, 2, 3, 5] {
                self.on((x, y, s * z), &repeater(forward(s)))?;
            }
            if self.depth > 1 {
                self.step((x + 2, y, 4 * s), bit, false, s)?;
                self.on((x + 1, y, 4 * s), &repeater("east"))?;
            }
            let gate = format!(
                "minecraft:comparator[facing={},mode=subtract,powered=false]",
                forward(s)
            );
            self.on((x, y, 4 * s), &gate)?;
        }
        // The last read tower extends three blocks beyond its word.
        // Both rail ends have a diode before they turn toward Z = 0.
        let end = self.end() + 5;
        for s in [-1, 1] {
            for x in 0..=end {
                // Keep the corner as dust, even on a restoration boundary.
                if x == end - 1 || (x < end && x % 16 == 1) {
                    self.on((x, y, 6 * s), &repeater("west"))?;
                } else {
                    self.on((x, y, 6 * s), DUST)?;
                }
            }
        }
        for z in -5..=5 {
            self.on((end, y, z), DUST)?;
        }
        self.tile
            .outputs
            .entry("q0".to_owned())
            .or_default()
            .push((end, y, 0));
        Ok(())
    }
}
