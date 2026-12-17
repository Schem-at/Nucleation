use super::wire::*;
use nucleation_hdl::pla::DUST;

impl Board {
    // Tap the low B lines. On RET the file selects R15 for this port.
    pub fn link(&mut self, bits: i32, first: i32) -> WiringResult {
        for bit in 0..bits {
            let src = 64 + 3 * bit;
            let dst = first - 4 * bit;
            let lane = -14 - 2 * bit;
            let y = 2 * bit;
            let label = format!("link[{bit}]");
            if !self
                .0
                .build
                .cells
                .get(&(src, y, -6))
                .is_some_and(|s| s == DUST)
            {
                return Err(err(format!("missing B tap for {label}")));
            }
            // Isolate the tap and restore the glass stairs at the top of
            // the eight-bit stack. Nested turns avoid crossings at Y=22.
            self.rep((src, y, -7), "south")?;
            self.riser((src, y, -8), 1, 0, 14 - y)?;
            self.rep((src, 14, -9), "south")?;
            self.riser((src, 14, -10), 1, 0, 8)?;
            self.path(
                &label,
                &[
                    (src, 22, -10),
                    (src, 22, lane),
                    (dst, 22, lane),
                    (dst, 22, -1),
                ],
                true,
                true,
            )?;

            // Three ten-step descents, then the last four blocks. Each
            // flat landing has room for a repeater between two dust cells.
            let mut stairs = vec![(dst, 22, -1)];
            for i in 0..4 {
                let top = 22 - 10 * i;
                let drop = 10.min(top + 12);
                stairs.push((dst, top, 13 * i));
                stairs.push((dst, top - drop, 13 * i + drop));
            }
            stairs.push((dst, -12, 51));
            self.path(&label, &stairs, false, true)?;
            let pin = (dst, -12, 52);
            self.on(pin, DUST)?;
            self.0.build.labels.insert(pin, label);
        }
        Ok(())
    }
}
