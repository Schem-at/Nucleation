//! Eight two-high lanes carry both operands, gated functional-unit results
//! and the common return word. Controls below the array use the same X
//! columns as the instruction register. All positions are in blocks.
use super::wire::*;
use nucleation_hdl::{
    pla::{repeater, DUST},
    Alu, Lookup, Memory, Parallel,
};

pub const LEVER: (i32, i32, i32) = (48, -51, 93);
pub const BASE: i32 = -34;
pub const FRONT: i32 = 92;
pub const DESTINATION: i32 = 12;
pub const WRITE_ENABLE: i32 = 16;
pub const READ_A: i32 = 36;
pub const READ_B: i32 = 40;
pub const CLK: i32 = 20;
pub const RAMCLK: i32 = 80;
pub const IMM: i32 = 208;
pub const COPY: i32 = 144;
pub const SUB: i32 = 140;
pub const LOGIC: i32 = 168;
pub const MASK: i32 = 180;
pub const SQUARE: i32 = 68;

impl Board {
    fn bank_controls(&mut self) -> WiringResult {
        // A pair of stacked address channels. Rising glass columns deliver
        // each bit to the decoder from the west.
        for (port, start, step) in [
            ("write_addr", DESTINATION, -4),
            ("enable", WRITE_ENABLE, 0),
            ("clk", CLK, 0),
            ("read_addr0", READ_A, -4),
            ("read_addr1", READ_B, 4),
        ] {
            for (i, (_, h, z)) in self.0.inputs[&format!("file.{port}")]
                .clone()
                .into_iter()
                .enumerate()
            {
                let col = start + i as i32 * step;
                let off = i32::from(port == "read_addr0");
                let lane = z + off;
                let y = h - 14 + off;
                let label = format!("{port}[{i}]");
                self.climb(&label, col, (BASE, FRONT), (y, lane), false)?;
                // Restore just after the turn and at the base of each column.
                let x = -7 + off;
                self.path(&label, &[(col, y, lane), (x + 1, y, lane)], true, true)?;
                self.riser((x, y, lane), -1, 0, 14 - off)?;
                if off == 1 {
                    self.on((-7, h, z), DUST)?;
                }
                self.rep((-6, h, z), "west")?;
                self.replace((-5, h, z), DUST)?;
            }
        }
        Ok(())
    }
    fn controls(&mut self) -> WiringResult {
        self.bank_controls()?;
        // Deliver the three scalar ALU controls to their original lever contacts.
        for (x, name, dx, dz) in [
            (SUB, "sub", -1, 0),
            (COPY, "copy", -1, 0),
            (LOGIC, "logic", 0, -1),
        ] {
            let (tx, ty, tz) = self.0.inputs[&format!("alu.{name}")][0];
            let (a, b) = (tx + 2 * dx, tz + 2 * dz);
            let h = ty - 14;
            self.climb(name, x, (BASE, FRONT), (h, b + 6), true)?;
            self.on((x, h, b + 5), DUST)?;
            self.on((x, h, b + 4), DUST)?;
            self.path(
                name,
                &[(x, h, b + 4), (a, h, b + 4), (a, h, b + 1)],
                false,
                true,
            )?;
            self.riser((a, h, b), -1, 0, 14)?;
            self.rep(
                (tx + dx, ty, tz + dz),
                if dx == -1 { "west" } else { "north" },
            )?;
            self.replace(
                (tx, ty, tz),
                &repeater(if dx == -1 { "west" } else { "north" }),
            )?;
        }
        Ok(())
    }
    // Invert an active-high select once for the entire column. One glass stair
    // serves all eight side taps, each restored to full strength.
    fn gate(&mut self, name: &str, col: i32, z: i32) -> WiringResult {
        let x = col + 2;
        self.climb(name, col, (BASE, FRONT), (-15, z + 1), true)?;
        for dy in -15..0 {
            self.put(
                (col, dy, z),
                if dy % 2 == 0 {
                    nucleation_hdl::pla::TORCH
                } else {
                    FLOOR
                },
            )?;
        }
        for i in 0..8 {
            let y = 2 * i;
            if i == 0 {
                self.put((col, y, z), DUST)?;
            } else {
                self.on((col, y, z), DUST)?;
            }
            if i > 0 {
                self.on((col, y - 1, z - 1), DUST)?;
            }
            self.rep((col + 1, y, z), "west")?;
            self.on(
                (x, y, z),
                "minecraft:comparator[facing=north,mode=subtract,powered=false]",
            )?;
        }

        Ok(())
    }
    pub fn core(&mut self, literal: Option<[i32; 8]>) -> WiringResult {
        let rf = Memory::register_file()
            .word_width(8)
            .depth(16)
            .build()?
            .tile()?;
        self.0.place("file", &rf, (0, 0, 0))?;
        let alu = Alu::new().word_width(9).build()?.tile()?;
        self.0.place("alu", &mirror(alu, 1, -1), (156, 0, 3))?;
        // The extra zero-extended slice exposes carry for ADD and borrow for SUB.
        for key in ["alu.a", "alu.b"] {
            let p = self.0.inputs[key][8];
            self.0.build.cells.remove(&p);
        }
        self.bus("a", &[(61, 6), (70, 6)], true, false)?;
        self.bus("b", &[(61, -6), (144, -6), (144, 0), (148, 0)], true, true)?;
        self.bus("a", &[(132, 6), (142, 6), (142, 3), (148, 3)], true, true)?;
        self.bus("result", &[(171, 0), (182, 0), (182, 4)], true, true)?;
        self.gate("block_alu", MASK, 5)?;
        self.bus(
            "result",
            &[(182, 5), (182, 8), (196, 8), (196, 1)],
            true,
            true,
        )?;
        if literal.is_none() {
            let lookup = Lookup::new(|x| {
                let v = x as i8 as i32;
                ((v * v + 8) / 16).min(127) as u8
            })
            .build()?
            .tile()?;
            self.0
                .place("square", &mirror(lookup, -1, 1), (74, 0, 50))?;
            self.bus("sqr_input", &[(70, 6), (70, 11)], true, true)?;
            self.gate("block_square", SQUARE, 12)?;
            self.bus(
                "sqr_input",
                &[(70, 12), (70, 15), (77, 15), (77, 50), (74, 50)],
                true,
                true,
            )?;
            let sx = self.0.outputs["square.q"][0].0;
            self.bus("square", &[(sx, 50), (-18, 50), (-18, 1)], true, true)?;
        }
        // Spread the ROM literal over eight heights. A CALL uses the
        // same conductors for its fixed link value. The final diode on
        // each source isolates the other drivers on the return word.
        if let Some(columns) = literal {
            // Unused columns between the ALU control wires face the
            // return path. Carry the literal across the front of the ALU.
            for (i, x) in columns.into_iter().enumerate() {
                self.climb("literal", x, (BASE, FRONT), (i as i32 * 2, 21), true)?;
            }
            self.bus(
                "write",
                &[(columns[0] - 1, 20), (196, 20), (196, 9)],
                false,
                true,
            )?;
            for i in 0..8 {
                self.on((196, 2 * i, 0), DUST)?;
            }
        } else {
            for i in 0..8 {
                let x = IMM + 4 * i;
                self.climb("literal", x, (BASE, FRONT), (i * 2, -23), true)?;
            }
            self.bus(
                "write",
                &[(IMM + 31, -24), (205, -24), (205, 0), (196, 0)],
                false,
                false,
            )?;
        }
        self.bus(
            "write",
            &[(196, 0), (192, 0), (192, -18), (-18, -18), (-18, -1)],
            true,
            true,
        )?;
        self.bus("data", &[(-19, 0), (-5, 0)], false, true)?;
        self.controls()?;
        Ok(())
    }

    // Local memory bridges A and injects its result into the writeback
    // bus. A separate banked RAM can connect to the same datapath instead.
    pub fn local_io(&mut self) -> WiringResult {
        let io = Parallel::new()
            .word_width(8)
            .depth(10)
            .first_readable(8)
            .build()?
            .tile()?;
        self.0.place("io", &io, (RAMCLK, 0, 6))?;
        self.bus("a", &[(70, 6), (80, 6)], true, true)?;
        self.bus("load", &[(132, 13), (200, 13), (200, 1)], true, true)?;
        for key in ["io.write", "io.read", "io.clk"] {
            for (x, y, z) in self.0.inputs[key].clone() {
                self.climb(key, x, (BASE, FRONT), (y, z), true)?;
            }
        }
        Ok(())
    }
    // The two memories capture on the first pulse. Delay the control
    // register until both memory write windows have closed.
    pub fn clock(&mut self) -> WiringResult {
        self.input("clk", LEVER)?;
        self.on((48, -51, 92), DUST)?;
        for (x, step) in [(CLK, 1), (RAMCLK, -1)] {
            self.path("clk", &[(48, -51, 92), (x + 4 * step, -51, 92)], true, true)?;
            // The first stair climbs 13 blocks, the second climbs four.
            // A single repeater between them restores full power, delivering
            // the memory strobe before the next instruction changes enable.
            self.riser((x + 3 * step, -51, 92), -step, 0, 13)?;
            self.rep((x + step, -38, 92), if step > 0 { "east" } else { "west" })?;
            self.riser((x, -38, 92), -step, 0, 3)?;
            // Replace the original support so the last diagonal step
            // can power the contact without shorting the register output.
            let floor = self
                .0
                .build
                .cells
                .get_mut(&(x, BASE - 1, FRONT))
                .ok_or_else(|| err("missing memory clock contact"))?;
            *floor = GLASS.into();
        }
        let (x, h, z) = self.0.inputs["issue.clk"][0];
        self.climb("phase", 48, (-51, 92), (h, 73), false)?;
        self.path(
            "phase",
            &[(48, h, 73), (x - 4, h, 73), (x - 4, h, z), (x - 1, h, z)],
            true,
            true,
        )?;
        self.replace((x, h, z), DUST)?;
        let step = (x - 4 - 48).signum();
        for i in 1..=2 {
            let p = (48 + step * 2 * i, h, 73);
            let block = self
                .0
                .build
                .cells
                .get_mut(&p)
                .ok_or_else(|| err("missing clock delay track"))?;
            if block != DUST {
                return Err(err(format!("expected a clock wire at {p:?}")));
            }
            *block = repeater(if step > 0 { "west" } else { "east" }).replace("delay=1", "delay=4");
            self.0.build.labels.remove(&p);
        }
        Ok(())
    }
}
