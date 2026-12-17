use super::{
    core::{BASE, FRONT},
    wire::*,
};
use nucleation_hdl::{hardware::Point, pla::DUST};

impl Board {
    // Feed a controller input through a straight, westbound run. Use
    // the full 15 dust per repeater, including the bend at the ROM pin.
    // The last dust is at Z=101. The ROM supplies its own input diode.
    pub fn flag_line(
        &mut self,
        name: &str,
        (src, mut y, z): Point,
        first: i32,
        pin: i32,
        crossing: Option<i32>,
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
            // Leave dust level until it has cleared the return word.
            // A turn needs a flat dust beside each restoring repeater.
            let (skip, capacity) = match crossing {
                Some(z) => {
                    let skip = (z - start).clamp(0, 14);
                    (skip, (14 - skip).min(13))
                }
                None if start < 0 => (0, 0),
                None => (0, 12),
            };
            let drop = (y - floor).min(capacity);
            for i in 1..16.min(end - start) {
                let p = (pin, y, start + i);
                let step = i > skip && i <= skip + drop;
                self.put((pin, y - 1, p.2), if step { FLOOR } else { GLASS })?;
                self.put(p, DUST)?;
                self.0.build.labels.insert(p, name.into());
                y -= i32::from(step);
            }
        }
        if y != floor {
            return Err(err(format!("{name} missed its ROM contact")));
        }
        Ok(())
    }

    pub fn local_taps(&mut self) -> WiringResult {
        // The literal, load and masked ALU result share the east end of
        // the writeback bus. The square enters at the west end. Sample
        // both branches before they merge at the file, combining their
        // nonzero tests above the datapath while the word is in flight.
        let west = 14;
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
        self.riser((-16, 0, west), 1, 0, 14)?;
        self.path(
            "nonzero",
            &[(-16, 14, 14), (-16, 14, 12), (-16, 18, 8), (-9, 18, 8)],
            true,
            false,
        )?;
        self.flag_line("nonzero", (194, 18, 8), 183, -8, None)?;
        self.carry_line(3, None)
    }

    pub fn carry_line(&mut self, offset: i32, crossing: Option<i32>) -> WiringResult {
        let (x, y, z) = self.0.outputs["alu.y"][8];
        let tap = (x + offset, y, -12);
        self.path("carry", &[(x, y, z), (tap.0, y, z), tap], true, false)?;
        self.flag_line("carry", tap, x, -4, crossing)
    }
}
