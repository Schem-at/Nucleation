//! The run lever starts an oscillator. The registered HALT output
//! suppresses the oscillator through its second subtract input.
use super::{
    core::LEVER,
    program::HALT_LAMP,
    wire::{Board, WiringResult, FLOOR},
};
use nucleation_hdl::{pla::DUST, Oscillator};

impl Board {
    pub fn free_run(&mut self, period: u64) -> WiringResult {
        Oscillator::new(period).mount(&mut self.0, "clk", "osc")?;
        let (x, y, z) = HALT_LAMP;
        let (cx, cy, cz) = LEVER;
        // The indicator's repeater strongly powers the lamp. Tap the
        // underside and descend through the gap between two feedback
        // tracks before turning east beneath the control store.
        self.put((x, y - 2, z), FLOOR)?;
        self.put((x, y - 1, z), DUST)?;
        self.path(
            "halt",
            &[
                (x, y - 1, z),
                (x - 3, y - 4, z),
                (x - 3, y - 6, z - 2),
                (x - 2, y - 7, z - 2),
                (x - 2, y - 12, cz + 2),
            ],
            false,
            false,
        )?;
        // Use the first westbound clock tap to lock the penultimate
        // repeater during the high half cycle. HALT becomes effective
        // only after the final falling edge, preserving the pulse width.
        self.on((cx - 2, cy, cz), DUST)?;
        self.rep((cx - 2, cy, cz + 1), "north")?;
        // A repeater directly into the west side of the comparator
        // subtracts full strength even with the run lever still on.
        self.path(
            "halt",
            &[
                (x - 2, y - 12, cz + 2),
                (x + 1, y - 12, cz + 2),
                (x + 6, cy, cz + 2),
                (cx - 2, cy, cz + 2),
            ],
            true,
            true,
        )?;
        self.rep((cx - 1, cy, cz + 2), "west")
    }
}
