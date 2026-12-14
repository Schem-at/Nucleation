//! The instruction ROM faces the hardwired decoder across the fetch bus.
//! A separate register strip clocks the execution controls and the next PC.
use super::{core::*, decode::*, wire::*};
use nucleation_hdl::{pla::repeater, ControlRom, RegisterStrip};

pub const HALT_LAMP: (i32, i32, i32) = (ORIGIN + 4 * STOP as i32 - 2, BASE, FRONT);
const HEIGHT: i32 = BASE - 8;
const ROM_X: i32 = ORIGIN - 4;
pub const LAYERS: usize = 6;
// Apply exactly the same mirror and translation as the blank ROM.
pub fn patch(words: &[u64]) -> WiringResult<Vec<(nucleation_hdl::hardware::Point, &'static str)>> {
    Ok(ControlRom::image_patch(8, 17, words, LAYERS)?
        .into_iter()
        .map(|((x, y, z), v)| ((ROM_X - x, HEIGHT + y, -z), v))
        .collect())
}
// A compact prefix incrementer shares the outgoing PC lines with
// the program ROM. Its result is ready in parallel with the instruction.
fn stepper() -> WiringResult<nucleation_hdl::Tile> {
    let columns: Vec<i32> = (0..9).collect();
    ControlRom::incrementer(8)?.folded(3, &columns, 0)?.tile()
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
            .place("program", &mirror(blank, -1, -1), (ROM_X, HEIGHT, 0))?;
        self.0
            .place("inc", &mirror(stepper()?, 1, -1), (ORIGIN, BASE + 2, 70))?;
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
            let from = -38 - i as i32 * 4;
            let turn = 60 + 2 * i as i32;
            self.path(
                "return",
                &[(from, -12, 52), (from, -12, turn), (9, -12, turn)],
                true,
                true,
            )?;
            self.path(
                "return",
                &[
                    (9, -12, turn),
                    (10, -12, turn),
                    (17, -19, turn),
                    (53, -19, turn),
                ],
                false,
                true,
            )?;
            self.path(
                "return",
                &[
                    (53, -19, turn),
                    (54, -19, turn),
                    (60, -25, turn),
                    (x, -25, turn),
                    (x, -25, turn + 2),
                ],
                false,
                true,
            )?;
            self.path(
                "return",
                &[
                    (x, -25, turn + 2),
                    (x, -25, turn + 3),
                    (x, -35, turn + 13),
                    (x, -35, turn + 15),
                ],
                false,
                true,
            )?;
            self.path(
                "return",
                &[
                    (x, -35, turn + 15),
                    (x, -35, turn + 16),
                    (x, -42, turn + 23),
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
