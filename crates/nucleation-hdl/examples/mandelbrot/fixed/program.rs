//! The instruction ROM faces the hardwired decoder across the fetch bus.
//! A separate register strip clocks the execution controls and the next PC.
use super::{core::*, decode::*, wire::*};
use nucleation_hdl::{
    pla::{repeater, DUST},
    ControlRom, RegisterStrip,
};

pub const HALT_LAMP: (i32, i32, i32) = (ORIGIN + 4 * STOP as i32 - 2, BASE, FRONT);
const HEIGHT: i32 = BASE - 8;
const ROM_X: i32 = ORIGIN - 68;
pub const LAYERS: usize = 6;
// Apply exactly the same mirror and translation as the blank ROM.
pub fn patch(words: &[u64]) -> WiringResult<Vec<(nucleation_hdl::hardware::Point, &'static str)>> {
    Ok(ControlRom::image_patch(8, 17, words, LAYERS)?
        .into_iter()
        .map(|((x, y, z), v)| ((x + ROM_X, HEIGHT + y, -z), v))
        .collect())
}
impl Board {
    pub fn fixed_control(&mut self) -> WiringResult {
        let design = decoder();
        let fixed = design.iter().take_while(|(p, _)| late(p)).count();

        let bits = ControlRom::patterns(INPUTS, design)?
            .folded(6, &columns(), fixed)?
            .tile()?;
        let blank = ControlRom::image(8, 17, &[], LAYERS)?.tile()?;
        self.0
            .place("program", &mirror(blank, 1, -1), (ROM_X, HEIGHT, 0))?;
        let store = RegisterStrip::new(WIDTH)
            .center_clock(true)
            .build()?
            .tile()?;
        let z = FRONT + 10;
        self.0.place("decode", &bits, (ORIGIN, BASE, z))?;
        self.0.place("issue", &store, (ORIGIN, BASE, FRONT + 4))?;
        for i in 0..WIDTH {
            let x = ORIGIN + 4 * i as i32;
            self.path(
                "instruction",
                &[(x, BASE, z), (x, BASE, FRONT + 4)],
                false,
                true,
            )?;
        }
        for i in 0..NZ as i32 {
            let x = ORIGIN + 4 * i;
            // A short U-turn feeds the input directly below this output.
            if i >= FLUSH as i32 {
                self.path(
                    "feedback",
                    &[
                        (x, BASE, FRONT),
                        (x, BASE, FRONT - 2),
                        (x, BASE - 4, FRONT - 6),
                        (x, BASE - 4, FRONT - 9),
                        (x + 2, BASE - 4, FRONT - 9),
                        (x + 2, BASE - 4, FRONT - 5),
                        (x + 2, HEIGHT, FRONT - 1),
                        (x + 2, HEIGHT, FRONT + 2),
                        (x, HEIGHT, FRONT + 2),
                        (x, HEIGHT, z),
                    ],
                    true,
                    true,
                )?;
                continue;
            }
            let to = self.0.inputs["program.addr"][i as usize].0;
            let y = HEIGHT - 8;
            let bend = 62 - 5 * i;
            // The program counter fans out under the instruction bus.
            // Both the ROM and the incrementer receive all eight bits.
            self.path(
                "pc",
                &[
                    (x, BASE, FRONT),
                    (x, BASE, 90),
                    (x, HEIGHT, 82),
                    (x, HEIGHT, 77),
                    (x, y, 69),
                    (x, y, bend),
                    (to + 1, y, bend),
                ],
                true,
                true,
            )?;
            self.on((to, y, bend), DUST)?;
            self.path(
                "pc",
                &[
                    (to, y, bend),
                    (to, y, bend - 2),
                    (to, y - 6, bend - 8),
                    (to, y - 6, 16),
                ],
                true,
                true,
            )?;
            self.path(
                "pc",
                &[(to, y - 6, 16), (to, y - 6, 14), (to, y, 8), (to, y, 0)],
                false,
                true,
            )?;
            self.path(
                "pc",
                &[
                    (to, y, bend),
                    (to, y, bend + 2),
                    (to, HEIGHT, bend + 10),
                    (to, HEIGHT, z),
                ],
                true,
                true,
            )?;
        }
        for i in 0..17 {
            let x = ROM_X + 4 * i;
            self.path(
                "instruction bits",
                &[(x, HEIGHT, 0), (x, HEIGHT, z)],
                true,
                true,
            )?;
        }
        let lamp = HALT_LAMP;
        self.rep((lamp.0 + 1, BASE, FRONT), "east")?;
        self.put(lamp, "minecraft:redstone_lamp[lit=false]")?;
        self.clock()?;
        Ok(())
    }
    pub fn fixed_feedback(&mut self) -> WiringResult {
        for pin in [NZ, WIDE, SIGN_A, SIGN_R] {
            self.replace(self.0.inputs["decode.addr"][pin], &repeater("north"))?;
        }
        // Offset the descending wires by half a column until they
        // clear the feedback turns and the instruction clock.
        for i in 0..8 {
            let x = self.0.inputs["decode.addr"][LINK + i].0 + 2;
            self.path(
                "return",
                &[
                    (x, -12, 52),
                    (x, -12, 54),
                    (x, -22, 64),
                    (x, -22, 67),
                    (x, -32, 77),
                    (x, -32, 80),
                    (x, -42, 90),
                    (x, -42, 99),
                    (x - 2, -42, 99),
                    (x - 2, -42, FRONT + 10),
                ],
                true,
                true,
            )?;
        }
        Ok(())
    }
}
