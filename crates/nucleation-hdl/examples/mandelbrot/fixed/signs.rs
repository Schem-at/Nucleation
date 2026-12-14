//! Bring the sign of operand A and of the writeback word to the decoder.
//! The B sign already reaches it through bit 7 of the return address.
use super::wire::*;
use nucleation_hdl::pla::DUST;

impl Board {
    pub fn signs(&mut self) -> WiringResult {
        self.rep((-10, 14, 1), "north")?;
        self.path("sign", &[(66, 14, 6), (66, 14, 9)], true, true)?;
        // R uses the higher track. The descents cross the other signal
        // twice, with clearance for diagonal redstone connections.
        self.sign_line(-10, 2, 22, 4, -26, -2)?;
        self.sign_line(66, 10, 20, 12, -30, 2)
    }

    fn sign_line(
        &mut self,
        src: i32,
        tap: i32,
        top: i32,
        lane: i32,
        x: i32,
        pin: i32,
    ) -> WiringResult {
        self.riser((src, 14, tap), -1, 0, top - 14)?;
        self.path(
            "sign",
            &[(src, top, tap), (src, top, lane), (x, top, lane)],
            true,
            false,
        )?;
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
