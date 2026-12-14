//! The two read ports and write input share the east face of the register
//! file. Arithmetic crosses A from the south, loads cross B from the north.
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
const SPLIT: i32 = 41;
pub(super) const WRITE_CENTER: i32 = 44;
pub(super) const MMIO_END: i32 = WRITE_CENTER - 3;
pub(super) const STORE_Z: i32 = 11;
pub(super) const STORE_X: i32 = FORK + 3;
const LINK_TURN: i32 = 85;
pub(super) const LINK_IN: i32 = -10;
const LINK_OUT: i32 = -6;
pub(super) const RETURN_Z: i32 = 17;
pub(super) const FILE_X: i32 = -8;
pub(super) const WRITE_END: i32 = WRITE_CENTER + 3;
const LAST_STORE: i32 = STORE_X + 4 * 7;
const LAST_LINK: i32 = super::memory::ADDRESS + 2 + 4 * 7;

pub(super) fn link_lane(x: i32) -> i32 {
    if x < LINK_TURN {
        LINK_IN
    } else {
        LINK_OUT
    }
}

// Interleave two stacks at four-block pitch only inside the crossing.
// Even bits stay on the read port axis. Odd bits step three blocks south.
// This leaves room for a return wire to climb two blocks over the matching
// read wire and drop back to the original height before the next stack.
fn read_lane(start: i32, bit: i32) -> i32 {
    start + 3 * (bit % 2)
}

pub(super) fn write_lane(bit: i32) -> i32 {
    WRITE_CENTER - 1 + 2 * (bit % 2)
}

pub(super) enum ReturnPath {
    Arithmetic,
    Load,
}

impl Board {
    // The two approaches use the same stair profile in opposite directions.
    // The last repeater on each approach isolates the shared dust at Z=0.
    pub(super) fn cross_read(&mut self, bit: i32, route: ReturnPath) -> WiringResult {
        let (net, port, side, end) = match route {
            ReturnPath::Load => ("load", "file.q1", -1, -1),
            ReturnPath::Arithmetic => ("data", "file.q0", 1, 5),
        };
        let x = write_lane(bit);
        let y = 2 * bit;
        let z = read_lane(self.0.outputs[port][0].2, bit);
        self.path_with_span(
            net,
            &[
                (x, y, side * RETURN_Z),
                (x, y, z + 2 * side),
                (x, y + 2, z),
                (x, y, z - 2 * side),
                (x, y, end),
            ],
            matches!(route, ReturnPath::Load),
            true,
            15,
        )?;
        if let ReturnPath::Arithmetic = route {
            let target = self.0.inputs["file.data"][bit as usize];
            self.path_with_span(net, &[(x, y, end), (x, y, 0), target], false, true, 15)?;
        }
        Ok(())
    }

    // On long rails even columns are dust taps. Odd endpoints isolate a downstream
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
            Memory::register_file().folded(),
            FILE_X,
            &ALU,
            6,
            Some([(48, 42), (60, 38), (76, 34)]),
        )?;

        // Restore both words before the fork. Dust at each ALU pin drives
        // a solid block with its own input repeater on the other side.
        for (bus, output, tap) in [("a", "file.q0", STORE_Z), ("b", "file.q1", LINK_IN)] {
            let (src, _, start) = self.0.outputs[output][0];
            let (dest, _, z) = self.0.inputs[&format!("alu.{bus}")][0];
            for bit in 0..8 {
                let y = bit * 2;
                let lane = read_lane(start, bit);
                self.path(
                    bus,
                    &[
                        (src, y, start),
                        (SPLIT, y, start),
                        (SPLIT, y, lane),
                        (FORK - 1, y, lane),
                    ],
                    true,
                    true,
                )?;
                self.path_with_span(
                    bus,
                    &[
                        (FORK - 1, y, lane),
                        (FORK, y, lane),
                        (FORK, y, z),
                        (dest - 1, y, z),
                    ],
                    false,
                    false,
                    15,
                )?;
                self.replace((dest, y, z), DUST)?;
                self.path(bus, &[(FORK, y, lane), (FORK, y, tap)], false, false)?;
            }
        }
        self.bus(
            "store-tap",
            &[(FORK, STORE_Z), (STORE_X - 1, STORE_Z)],
            false,
            true,
        )?;
        self.rail("store-tap", STORE_Z, STORE_X, LAST_STORE, 65)?;
        self.bus("link-tap", &[(FORK, LINK_IN), (53, LINK_IN)], false, true)?;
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

        // The two drivers point inward. The longer approach to a
        // crossing uses all 15 dust cells before the diode at Z=5.
        self.rail("data", RETURN_Z, MMIO_END + 1, WRITE_END - 1, MMIO_END)?;
        for bit in 0..8 {
            self.cross_read(bit, ReturnPath::Arithmetic)?;
        }
        Ok(())
    }

    pub fn fixed_taps(&mut self) -> WiringResult {
        // Sample before the isolation diode. RAM and MMIO reads cannot
        // set either result flag. Restore after 15 dust on the lowest bit.
        let z = RETURN_Z;
        for bit in 0..8 {
            self.rep((48, 2 * bit, z - 1), "south")?;
        }
        self.riser((48, 0, z - 2), 1, 0, 14)?;
        self.path(
            "nonzero",
            &[(48, 14, 15), (48, 14, 13), (44, 18, 13), (44, 18, 15)],
            true,
            false,
        )?;
        self.flag_line("nonzero", (44, 18, 15), 43, -8, Some(z))?;
        self.carry_line(5, Some(z + 1))
    }
}
