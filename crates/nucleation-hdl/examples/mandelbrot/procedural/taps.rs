use super::{
    core::{BASE, FRONT},
    wire::*,
};
use nucleation_hdl::{hardware::Point, pla::DUST};

impl Board {
    // Feed a controller input through a straight, westbound run. Use
    // the full 15 dust per repeater, including the bend at the ROM pin.
    // The last dust is at Z=101. The ROM supplies its own input diode.
    fn flag_line(
        &mut self,
        name: &str,
        (src, mut y, z): Point,
        first: i32,
        pin: i32,
    ) -> WiringResult {
        for x in (pin..src).rev() {
            let p = (x, y, z);
            if (first - x).rem_euclid(16) == 0 {
                self.rep(p, "east")?;
            } else {
                self.on(p, DUST)?;
                self.0.build.labels.insert(p, name.into());
            }
        }
        // Start descending after the return bus. Solid treads allow
        // downward propagation. Each landing has a flat cell on either
        // side of its diode, which stays at the same 16-block cadence.
        let end = FRONT + 10;
        let floor = BASE - 8;
        for start in (z + 1..end).step_by(16) {
            self.rep((pin, y, start), "north")?;
            let drop = if start < 0 { 0 } else { (y - floor).min(12) };
            for i in 1..16.min(end - start) {
                let p = (pin, y, start + i);
                self.put((pin, y - 1, p.2), if i <= drop { FLOOR } else { GLASS })?;
                self.put(p, DUST)?;
                self.0.build.labels.insert(p, name.into());
                y -= i32::from(i <= drop);
            }
        }
        if y != floor {
            return Err(err(format!("{name} missed its ROM contact")));
        }
        Ok(())
    }

    pub fn taps(&mut self, banked_load: bool) -> WiringResult {
        // The literal, load and masked ALU result share the east end of
        // the writeback bus. The square enters at the west end. Sample
        // both branches before they merge at the file, combining their
        // nonzero tests above the datapath while the word is in flight.
        // The banked load joins the west branch at Z=4. The local
        // memory layout keeps its original square-only tap at Z=14.
        let west = if banked_load { 4 } else { 14 };
        for i in 0..8 {
            let y = 2 * i;
            self.rep((194, y, 1), "north")?;
            self.rep((-17, y, west), "west")?;
        }
        self.riser((194, 0, 2), -1, 0, 14)?;

        self.path(
            "nonzero",
            &[(194, 14, 2), (194, 14, 4), (194, 18, 8)],
            true,
            false,
        )?;
        if banked_load {
            self.riser((-16, 0, west), 0, -1, 14)?;
            self.path(
                "nonzero",
                &[
                    (-16, 14, 4),
                    (-16, 14, 6),
                    (-16, 18, 10),
                    (-12, 18, 10),
                    (-12, 18, 8),
                    (-9, 18, 8),
                ],
                true,
                false,
            )?;
        } else {
            self.riser((-16, 0, west), 1, 0, 14)?;
            self.path(
                "nonzero",
                &[(-16, 14, 14), (-16, 14, 12), (-16, 18, 8), (-9, 18, 8)],
                true,
                false,
            )?;
        }
        self.flag_line("nonzero", (194, 18, 8), 183, -8)?;

        // Route the ninth ALU slice past the file on a separate layer.
        self.path(
            "carry",
            &[(171, 16, 0), (174, 16, 0), (174, 16, -12)],
            true,
            false,
        )?;
        self.flag_line("carry", (174, 16, -12), 171, -4)
    }
}
