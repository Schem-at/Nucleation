//! The instruction ROM faces the hardwired decoder across the fetch bus.
//! A separate register strip clocks the execution controls and the next PC.
use super::{core::*, decode::*, wire::*};
use nucleation_hdl::{
    pla::{repeater, DUST},
    ControlRom, RegisterStrip,
};

pub const HALT_LAMP: (i32, i32, i32) = (ORIGIN + 4 * STOP as i32 - 2, BASE, FRONT);
const ROM_Z: i32 = 19;
// The two decoder planes occupy Y = -66 and -54. Bring their
// contacts back up beside the pipeline register at Y = -34.
pub const DROP: usize = 32;
const HEIGHT: i32 = BASE - 8;
const ROM_X: i32 = ORIGIN - 4;
pub const LAYERS: usize = 6;
// Apply exactly the same mirror and translation as the blank ROM.
pub fn patch(words: &[u64]) -> WiringResult<Vec<(nucleation_hdl::hardware::Point, &'static str)>> {
    Ok(ControlRom::image_patch(8, 17, words, LAYERS)?
        .into_iter()
        .map(|((x, y, z), v)| ((ROM_X - x, HEIGHT + y, ROM_Z - z), v))
        .collect())
}
// A compact prefix incrementer shares the outgoing PC lines with
// the program ROM. Its result is ready in parallel with the instruction.
fn stepper() -> WiringResult<nucleation_hdl::Tile> {
    let columns: Vec<i32> = (0..9).collect();
    ControlRom::incrementer(8)?.folded(4, &columns, 0)?.tile()
}
impl Board {
    pub fn fixed_control(&mut self) -> WiringResult {
        let design = decoder();
        let fixed = design.iter().take_while(|(p, _)| late(p)).count();

        let bits = ControlRom::patterns(INPUTS, design)?
            .folded_below(2, &columns(), fixed, DROP)?
            .tile()?;
        let blank = ControlRom::image(8, 17, &[], LAYERS)?.tile()?;
        self.0
            .place("program", &mirror(blank, -1, -1), (ROM_X, HEIGHT, ROM_Z))?;
        self.0
            .place("inc", &mirror(stepper()?, 1, -1), (ORIGIN, BASE + 2, 70))?;
        let store = RegisterStrip::new(WIDTH)
            .center_clock(true)
            .build()?
            .tile()?;
        let z = FRONT + 10;
        self.0.place("decode", &bits, (ORIGIN, BASE, FRONT + 5))?;
        self.0.place("issue", &store, (ORIGIN, BASE, FRONT + 4))?;
        for p in self.0.inputs["issue.data"].clone() {
            self.replace(p, &repeater("south"))?;
        }
        for pin in [NZ, WIDE, SIGN_A, SIGN_R] {
            self.replace(self.0.inputs["decode.addr"][pin], &repeater("north"))?;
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
            // Branch the PC at the front of the incrementer. Take one
            // copy straight to its input and send the other underneath
            // to the ROM. PC+1 returns between the outgoing bit lanes.
            let target = self.0.inputs["program.addr"][i as usize];
            self.path(
                "pc",
                &[
                    (x, BASE, FRONT),
                    (x, BASE, 90),
                    (x, HEIGHT + 2, 84),
                    (x, HEIGHT + 2, 83),
                ],
                true,
                false,
            )?;
            self.path(
                "pc",
                &[
                    (x, HEIGHT + 2, 83),
                    (x + 2, HEIGHT + 2, 83),
                    (x + 2, HEIGHT + 2, 81),
                    (x + 2, HEIGHT - 8, 71),
                    (x + 2, HEIGHT - 8, 69),
                ],
                true,
                true,
            )?;
            self.path(
                "pc",
                &[
                    (x + 2, HEIGHT - 8, 69),
                    (x + 2, HEIGHT - 8, 68),
                    (x, HEIGHT - 8, 68),
                    target,
                ],
                false,
                true,
            )?;
            self.path(
                "pc",
                &[(x, HEIGHT + 2, 83), (x, HEIGHT + 2, 70)],
                true,
                true,
            )?;
            self.path(
                "increment",
                &[
                    (x, BASE + 2, 70),
                    (x, BASE + 2, 80),
                    (x - 2, BASE + 2, 80),
                    (x - 2, BASE + 2, 82),
                ],
                true,
                true,
            )?;
            self.path(
                "increment",
                &[
                    (x - 2, BASE + 2, 82),
                    (x - 2, BASE + 2, 83),
                    (x - 2, HEIGHT, 93),
                    (x - 2, HEIGHT, 98),
                    (x, HEIGHT, 98),
                    (x, HEIGHT, z),
                ],
                false,
                true,
            )?;
        }
        // Tap the north end of the STOP feedback U-turn.
        let x = ORIGIN + 4 * STOP as i32;
        self.path(
            "hold",
            &[
                (x, BASE - 4, FRONT - 9),
                (x, BASE - 4, 81),
                (x, HEIGHT + 2, 79),
                (x - 4, HEIGHT + 2, 79),
                (x - 4, HEIGHT + 2, 70),
            ],
            true,
            true,
        )?;
        for i in 0..17 {
            let x = ROM_X - 4 * i;
            self.path(
                "instruction bits",
                &[(x, HEIGHT, ROM_Z), (x, HEIGHT, z)],
                true,
                true,
            )?;
        }
        let lamp = HALT_LAMP;
        self.rep((lamp.0 + 1, BASE, FRONT), "east")?;
        self.put(lamp, "minecraft:redstone_lamp[lit=false]")?;
        // Two repeaters at delay two retain four game ticks of margin
        // beyond the register file's address hold requirement.
        self.clock(super::memory::MEMORY_CLOCK, 2)?;
        Ok(())
    }
    // B fans out towards positive Z, away from the indirect address
    // gate. Keep the upper riser in the Z plane. One step sideways
    // would pick up the neighbouring A store wire at Y=22.
    pub fn fixed_feedback(&mut self) -> WiringResult {
        for i in 0..8_i32 {
            let x = self.0.inputs["decode.addr"][LINK + i as usize].0 + 2;
            let y = i * 2;
            let lane = super::datapath::link_lane(x);
            self.rep((x, y, lane + 1), "north")?;
            self.riser((x, y, lane + 2), 1, 0, 14 - y)?;
            self.rep((x, 14, lane + 3), "north")?;
            self.riser((x, 14, lane + 4), 0, 1, 9)?;
            self.on((x, 24, lane + 6), DUST)?;
            self.path("link", &[(x, 24, lane + 6), (x, 24, 11)], true, true)?;
            let mut steps = vec![(x, 24, 11)];
            for k in 0..6 {
                let h = 24 - k * 11;
                let z = 12 + k * 14;
                steps.push((x, h, z));
                steps.push((x, h - 11, z + 11));
            }
            steps.push((x, -42, 97));
            self.path("return", &steps, false, true)?;
            self.path(
                "return",
                &[
                    (x, -42, 97),
                    (x, -42, 99),
                    (x - 2, -42, 99),
                    (x - 2, -42, FRONT + 10),
                ],
                false,
                true,
            )?;
        }
        Ok(())
    }
}
