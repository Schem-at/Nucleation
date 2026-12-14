//! A and B travel east in vertical stacks. All producers drive the same
//! westbound word via diodes, including the load bus at its west end.
use super::{
    core::{AluColumns, BASE, FRONT},
    decode::LITERALS,
    wire::*,
};
use nucleation_hdl::{pla::DUST, Memory};

pub const ALU: AluColumns = AluColumns::at(120);
const RETURN_Z: i32 = 16;

impl Board {
    // Leave every even X available as a dust tap. Separate the refresh
    // repeaters by 16 blocks and isolate the sink with one final diode.
    fn rail(&mut self, name: &str, z: i32, start: i32, end: i32, first: i32) -> WiringResult {
        let step = (end - start).signum();
        let facing = if step > 0 { "west" } else { "east" };
        for i in 0..=(end - start).abs() {
            let x = start + step * i;
            for bit in 0..8 {
                let p = (x, 2 * bit, z);
                if x == end || (x - first).rem_euclid(16) == 0 {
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
        self.execution_units(Memory::register_file().compact(), &ALU)?;
        // Parallel stacks make both 90 degree turns without reordering
        // the bits. A branches to store data and B to the address mux.
        for (net, port, side, turn) in [("a", "file.q0", 1, 106), ("b", "file.q1", -1, 108)] {
            let (src, _, from_z) = self.0.outputs[port][0];
            let (dest, _, z) = self.0.inputs[&format!("alu.{net}")][0];
            let lane = 6 * side;
            self.bus(
                net,
                &[(src, from_z), (50, from_z), (50, lane), (61, lane)],
                true,
                true,
            )?;
            self.rail(net, lane, 62, 105, 77)?;
            self.bus(
                net,
                &[(105, lane), (turn, lane), (turn, z), (dest, z)],
                false,
                true,
            )?;
        }

        // The gate and literal taps enter from opposite sides. None of
        // these drivers can energize another source through the rail.
        let mask = ALU.mask;
        let result = mask + 2;
        self.bus(
            "result",
            &[(self.0.outputs["alu.y"][0].0, 0), (result, 0), (result, 4)],
            true,
            true,
        )?;
        self.gate("block_alu", mask, 5)?;
        self.bus("result", &[(result, 5), (result, RETURN_Z - 1)], true, true)?;
        for (i, x) in LITERALS.into_iter().enumerate() {
            self.climb(
                "literal",
                x,
                (BASE, FRONT),
                (i as i32 * 2, RETURN_Z + 1),
                true,
            )?;
        }
        self.rail("write", RETURN_Z, LITERALS[7], -17, result - 1)?;
        self.bus("data", &[(-19, 0), (-5, 0)], false, true)
    }

    pub fn fixed_taps(&mut self) -> WiringResult {
        // All write sources have merged at X=-18. One glass column
        // computes nonzero on the way to the decoder.
        for bit in 0..8 {
            self.rep((-17, 2 * bit, 4), "west")?;
        }
        self.riser((-16, 0, 4), 0, -1, 14)?;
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
        self.on((-8, 18, 8), DUST)?;
        self.flag_line("nonzero", (-8, 18, 8), -8, -8, Some(RETURN_Z))?;
        self.carry_line(Some(RETURN_Z))
    }
}
