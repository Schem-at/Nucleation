//! A and B travel east in vertical stacks. All producers drive the same
//! westbound word via diodes, including the load bus at its west end.
use super::{
    core::{AluColumns, BASE, FRONT},
    decode::LITERALS,
    wire::*,
};
use nucleation_hdl::{pla::DUST, Memory};

// Keep the control strip east of the RAM address bits. Only the three
// scalar controls and the output enable need to travel back to the ALU.
pub const ALU: AluColumns = AluColumns {
    x: 60,
    sub: 104,
    copy: 108,
    logic: 112,
    mask: 116,
};
const FORK: i32 = 49;
pub(super) const STORE_Z: i32 = 11;
pub(super) const STORE_X: i32 = FORK + 3;
const LINK_TURN: i32 = 85;
pub(super) const LINK_IN: i32 = -10;
const LINK_OUT: i32 = -6;
pub(super) const RETURN_Z: i32 = 17;
pub(super) const WRITE_END: i32 = -17;
const LAST_STORE: i32 = STORE_X + 4 * 7;
const LAST_LINK: i32 = super::memory::ADDRESS + 2 + 4 * 7;

pub(super) fn link_lane(x: i32) -> i32 {
    if x < LINK_TURN {
        LINK_IN
    } else {
        LINK_OUT
    }
}

impl Board {
    // Even columns are dust taps. An odd endpoint isolates a downstream
    // leg. Stop a branch on the last tap when there is no further load.
    fn rail(&mut self, name: &str, z: i32, start: i32, end: i32, first: i32) -> WiringResult {
        let step = (end - start).signum();
        let facing = if step > 0 { "west" } else { "east" };
        for i in 0..=(end - start).abs() {
            let x = start + step * i;
            for bit in 0..8 {
                let p = (x, 2 * bit, z);
                if (x == end && x % 2 != 0) || (x - first).rem_euclid(16) == 0 {
                    self.rep(p, facing)?;
                } else {
                    self.on(p, DUST)?;
                    self.0.build.labels.insert(p, format!("{name}[{bit}]"));
                }
            }
        }
        Ok(())
    }

    pub fn fixed_core(&mut self) -> WiringResult {
        self.execution_units(
            Memory::register_file().compact(),
            &ALU,
            6,
            Some([(48, 42), (60, 38), (76, 34)]),
        )?;

        // Face both operand stacks into the three columns between the units.
        // The register output diodes also drive the outward-facing forks.
        for (net, port) in [("a", "file.q0"), ("b", "file.q1")] {
            let (src, _, from_z) = self.0.outputs[port][0];
            let (dest, _, z) = self.0.inputs[&format!("alu.{net}")][0];
            self.direct_bus(net, &[(src, from_z), (FORK, from_z), (FORK, z), (dest, z)])?;
        }

        // Send A to the store risers. B feeds the indirect address and
        // return link. Keep its first bend as dust until the diode at X=53.
        let a = self.0.outputs["file.q0"][0].2;
        let b = self.0.outputs["file.q1"][0].2;
        self.bus(
            "store-tap",
            &[(FORK, a), (FORK, STORE_Z), (STORE_X - 1, STORE_Z)],
            true,
            true,
        )?;
        self.rail("store-tap", STORE_Z, STORE_X, LAST_STORE, 65)?;
        self.bus(
            "link-tap",
            &[(FORK, b), (FORK, LINK_IN), (53, LINK_IN)],
            false,
            true,
        )?;
        self.rail("link-tap", LINK_IN, 54, 81, 69)?;
        self.bus(
            "link-tap",
            &[
                (81, LINK_IN),
                (LINK_TURN, LINK_IN),
                (LINK_TURN, LINK_OUT),
                (89, LINK_OUT),
            ],
            false,
            true,
        )?;
        self.rail("link-tap", LINK_OUT, 90, LAST_LINK, 89)?;

        // The gate and literal taps enter from opposite sides. None of
        // these drivers can energize another source through the rail.
        let mask = 84;
        let gate_z = 8;
        let result = mask + 2;
        let (out, _, z) = self.0.outputs["alu.y"][0];
        self.direct_bus("result", &[(out, z), (result, z), (result, gate_z - 1)])?;
        self.turn_control("block_alu", ALU.mask, (mask, 30), (-15, gate_z + 1))?;
        self.gate_column(mask, gate_z)?;
        self.bus(
            "result",
            &[(result, gate_z), (result, RETURN_Z - 1)],
            false,
            true,
        )?;
        for (i, x) in LITERALS.into_iter().enumerate() {
            self.climb(
                "literal",
                x,
                (BASE, FRONT),
                (i as i32 * 2, RETURN_Z + 1),
                true,
            )?;
        }
        self.rail("write", RETURN_Z, LITERALS[7], WRITE_END, LITERALS[7] - 5)?;
        self.bus("data", &[(-19, 0), (-5, 0)], false, true)
    }

    pub fn fixed_taps(&mut self) -> WiringResult {
        // Only ALU operations update the flags. Sample the westbound
        // result before the RAM and MMIO junction so a late load cannot
        // propagate through the nonzero detector to the decoder.
        let z = RETURN_Z;
        for bit in 0..8 {
            self.rep((-10, 2 * bit, z + 1), "north")?;
        }
        self.riser((-10, 0, z + 2), 1, 0, 14)?;
        self.rep((-10, 14, z + 3), "north")?;
        for x in -10..=-8 {
            self.on((x, 14, z + 4), DUST)?;
        }
        self.flag_line("nonzero", (-8, 14, z + 4), -8, -8, Some(z))?;
        // Clear the B feedback tower before turning toward the decoder.
        self.carry_line(5, Some(z - 1))
    }
}
