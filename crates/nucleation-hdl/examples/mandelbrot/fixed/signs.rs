//! Bring the sign of operand A and of the writeback word to the decoder.
//! The B sign already reaches it through bit 7 of the return address.
use super::{
    datapath::{STORE_X, STORE_Z},
    wire::*,
};
use nucleation_hdl::pla::DUST;

impl Board {
    pub fn signs(&mut self) -> WiringResult {
        // Take the result sign adjacent to the common register data input.
        // Clear the westbound return rail, then drop between the register
        // file and the NZ tower. Cross both flag wires from above.
        let x = -12;
        self.rep((x, 14, 1), "north")?;
        self.riser((x, 14, 2), 1, 0, 2)?;
        let mut y = 16;
        for z in 3..=78 {
            if z % 16 == 15 {
                self.rep((x, y, z), "north")?;
            } else {
                let drop = z > 18 && z % 16 < 13 && y > -29;
                self.put((x, y - 1, z), if drop { FLOOR } else { GLASS })?;
                self.put((x, y, z), DUST)?;
                if drop {
                    y -= 1;
                }
            }
        }
        // Use the first flat position on the last descent for the
        // repeater. The decoder already supplies the input diode.
        self.path("sign", &[(x, y, 78), (-2, y, 78), (-2, y, 81)], true, false)?;
        self.path(
            "sign",
            &[
                (-2, y, 81),
                (-2, y, 83),
                (-2, -42, 96),
                (-2, -42, 99),
                (0, -42, 99),
                (0, -42, 100),
            ],
            true,
            false,
        )?;
        self.on((0, -42, 101), DUST)?;

        let src = STORE_X - 2;
        let lane = STORE_Z + 1;
        self.rep((src, 14, lane), "north")?;

        // Operand A crosses above the nonzero bus before descending
        // on the far side of the register file.
        let (tap, top, x, pin) = (lane + 1, 20, -14, 2);
        self.riser((src, 14, tap), -1, 0, top - 15)?;
        self.on((src - 1, top, lane), DUST)?;
        self.path("sign", &[(src - 1, top, lane), (x, top, lane)], true, false)?;
        let mut stairs = vec![(x, top, lane)];
        let (mut y, mut z) = (top, lane);
        for i in 0..4 {
            z += if i == 0 { 2 } else { 3 };
            stairs.push((x, y, z));
            y -= 10;
            z += 10;
            stairs.push((x, y, z));
        }
        z += 6;
        stairs.push((x, y, z - 1));
        self.path("sign", &stairs, true, true)?;
        self.on((x, y, z), DUST)?;
        self.path("sign", &[(x, y, z), (pin - 1, y, z)], true, true)?;
        self.on((pin, y, z), DUST)?;
        let bottom = -42;
        self.path(
            "sign",
            &[
                (pin, y, z),
                (pin, y, z + 2),
                (pin, y - 12, z + 14),
                (pin, y - 12, z + 17),
                (pin, bottom, z + 17 + y - 12 - bottom),
                (pin, bottom, 99),
                (pin + 2, bottom, 99),
                (pin + 2, bottom, 100),
            ],
            true,
            false,
        )?;
        self.rep((pin + 2, bottom, 101), "north")
    }
}
