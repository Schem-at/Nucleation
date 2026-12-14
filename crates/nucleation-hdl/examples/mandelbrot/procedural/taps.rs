use super::wire::*;
use nucleation_hdl::pla::DUST;

impl Board {
    pub fn taps(&mut self) -> WiringResult {
        // Each writeback bit drives an isolated tap on one descending
        // staircase. Fourteen steps leave one unit at the bottom.
        for i in 0..8 {
            let y = 2 * i;
            let z = 17 - y;
            self.path(
                "nonzero",
                &[(-14, y, 0), (-14, y, z), (-15, y, z)],
                true,
                true,
            )?;
        }
        self.put((-16, 13, 3), FLOOR)?;
        self.put((-16, 14, 3), DUST)?;
        self.path("nonzero", &[(-16, 14, 3), (-16, 0, 17)], false, false)?;
        self.path(
            "nonzero",
            &[
                (-16, 0, 17),
                (-16, 0, 19),
                (-16, -12, 31),
                (-16, -12, 35),
                (-36, -12, 35),
                (-36, -12, 59),
            ],
            true,
            true,
        )?;
        self.on((-36, -12, 60), DUST)?;

        // Cross the return bus above bit seven. Descend on the north
        // side of the datapath, restoring between the three flights.
        self.path(
            "carry",
            &[(171, 16, 0), (174, 16, 0), (174, 16, -28), (170, 16, -28)],
            true,
            true,
        )?;
        let (mut x, mut y) = (170, 16);
        for drop in [10, 10, 8] {
            let end = x - drop - 3;
            self.path(
                "carry",
                &[
                    (x, y, -28),
                    (x - 1, y, -28),
                    (end + 2, y - drop, -28),
                    (end, y - drop, -28),
                ],
                false,
                true,
            )?;
            x = end;
            y -= drop;
        }
        self.path(
            "carry",
            &[(x, y, -28), (-40, y, -28), (-40, y, 59)],
            false,
            true,
        )?;
        self.on((-40, -12, 60), DUST)
    }
}
