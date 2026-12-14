//! Bring the sign of operand A and of the result before memory joins writeback to the decoder.
//! The B sign already reaches it through bit 7 of the return address.
use super::{
    datapath::{RETURN_Z, STORE_X, STORE_Z},
    wire::*,
};
use nucleation_hdl::pla::DUST;

impl Board {
    pub fn signs(&mut self) -> WiringResult {
        // Tap the most significant bit before MMIO or RAM can join the
        // result, then turn west on the far side of the return bus.
        let x = -12;
        self.path_with_span(
            "sign",
            &[(54, 14, RETURN_Z), (54, 14, 19), (x, 14, 19)],
            true,
            false,
            13,
        )?;
        self.rep((x, 14, 20), "north")?;
        let mut y = 14;
        for z in 21..=78 {
            if z % 16 == 15 {
                self.rep((x, y, z), "north")?;
            } else {
                let drop = z % 16 < 13 && y > -29;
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

        // Climb along Z to keep the first step isolated from nonzero.
        // Cross above both result flags before descending to the decoder.
        let (tap, top, x, pin) = (lane + 1, 20, -14, 2);
        self.riser((src, 14, tap), 0, 1, top - 14)?;
        self.on((src, top, lane), DUST)?;
        self.path("sign", &[(src, top, lane), (x, top, lane)], true, false)?;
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
