//! Arithmetic with two layers per bit. X runs from operands to result.
//! Each bit broadcasts its carry decision up a pair of one-way glass
//! stairs. A comparator on the intermediate layer reads the decision for
//! the *next* bit before that bit can contribute its own decision.
use super::{Point, Tile};
use crate::{
    pla::{repeater, DUST},
    HdlError,
};

const GLASS: &str = "minecraft:glass";
const SOLID: &str = "minecraft:yellow_concrete";
const SUBTRACT: &str = "minecraft:comparator[facing=west,mode=subtract,powered=false]";

struct Slices(Tile);

impl Slices {
    fn put(&mut self, p: Point, state: &str) -> Result<(), HdlError> {
        if let Some(old) = self.0.build.cells.insert(p, state.to_owned()) {
            return Err(HdlError::Layout(format!(
                "ALU collision at {p:?} between {old} and {state}"
            )));
        }
        Ok(())
    }

    /// Place `state` on a one-way transparent [`GLASS`] floor (for upward stairs & carry isolation).
    fn on_glass(&mut self, (x, y, z): Point, state: &str) -> Result<(), HdlError> {
        self.put((x, y - 1, z), GLASS)?;
        self.put((x, y, z), state)
    }

    /// Place `state` on an opaque [`SOLID`] (`yellow_concrete`) floor for flat ALU logic & wiring.
    fn on(&mut self, (x, y, z): Point, state: &str) -> Result<(), HdlError> {
        self.put((x, y - 1, z), SOLID)?;
        self.put((x, y, z), state)
    }

    fn wire(&mut self, x: i32, y: i32, z: i32) -> Result<(), HdlError> {
        self.on((x, y, z), DUST)
    }

    fn wire_glass(&mut self, x: i32, y: i32, z: i32) -> Result<(), HdlError> {
        self.on_glass((x, y, z), DUST)
    }

    fn pin(&mut self, name: &str, (x, y, z): Point, west: bool) -> Result<(), HdlError> {
        self.put((x, y, z), SOLID)?;
        let (p, face) = if west {
            ((x - 1, y, z), "west")
        } else {
            ((x, y, z + 1), "south")
        };
        self.put(
            p,
            &format!("minecraft:lever[face=wall,facing={face},powered=false]"),
        )?;
        self.0.inputs.entry(name.into()).or_default().push(p);
        Ok(())
    }

    // Each comparator subtracts the end of a shared strip from an
    // interior tap. Unequal ends give a positive difference on one side.
    // Both drivers must deliver 0 or 15. The final XOR reuses the carry
    // mask itself as its second driver.
    fn parity(&mut self, (x, y, z): Point, second: &str) -> Result<(), HdlError> {
        self.on((x - 1, y, z), &repeater("west"))?;
        self.on((x - 1, y, z + 3), second)?;
        for dz in 0..4 {
            self.wire(x, y, z + dz)?;
        }
        for dz in [0, 3] {
            self.wire(x + 1, y, z + dz)?;
        }
        for dz in [1, 2] {
            self.on((x + 1, y, z + dz), SUBTRACT)?;
            self.on((x + 2, y, z + dz), &repeater("west"))?;
            self.wire(x + 3, y, z + dz)?;
        }
        Ok(())
    }

    // Every four bits a repeater transfers the control to the other
    // stair and refreshes its strength. A tap on every bit reaches the
    // same local contact at (0, y, 0) in the control's own coordinate frame.
    fn distribute(
        &mut self,
        width: usize,
        at: impl Fn(i32, i32, i32) -> Point,
        directions: [&str; 2],
    ) -> Result<(), HdlError> {
        self.on_glass(at(0, -2, 0), DUST)?;
        self.on_glass(at(1, -1, 0), DUST)?;
        for i in 0..width {
            let y = 2 * i as i32;
            let returning = i / 4 % 2 == 1;
            let source = if returning { 4 } else { 0 };
            if i != 0 {
                self.on_glass(at(source, y - 1, 1), DUST)?;
            }
            let transfer = i + 1 < width && i % 4 == 3;
            let end = if transfer || returning { 4 } else { 0 };
            for lane in 0..=end {
                let p = at(lane, y, 0);
                if transfer && lane == if returning { 1 } else { 3 } {
                    self.on(p, &repeater(directions[usize::from(returning)]))?;
                } else if lane == source || (i == 0 && lane == 0) {
                    self.on_glass(p, DUST)?;
                } else {
                    self.on(p, DUST)?;
                }
            }
        }
        Ok(())
    }

    fn controls(&mut self, width: usize) -> Result<(), HdlError> {
        self.pin("copy", (-6, -2, -2), true)?;
        self.distribute(width, |u, y, v| (-5 + u, y, -2 - v), ["west", "east"])?;
        self.pin("sub", (-8, -2, 6), true)?;
        self.distribute(width, |u, y, v| (-7 - v, y, 6 + u), ["north", "south"])?;
        self.pin("logic", (11, -2, 8), false)?;
        self.distribute(width, |u, y, v| (11 + u, y, 7 + v), ["west", "east"])?;

        // SUB supplies the incoming carry of bit zero and seeds the first
        // five-bit group. The logic control masks the carry at each output.
        self.wire(-6, -2, 6)?;
        self.wire(-6, -2, 5)?;
        for x in -6..=9 {
            if x == -3 || x == 5 {
                self.on((x, -2, 4), &repeater("west"))?;
            } else {
                self.wire(x, -2, 4)?;
            }
        }
        self.wire(9, -2, 5)?;
        self.wire_glass(9, -1, 6)?;
        if width > 1 {
            for z in 5..=9 {
                self.wire(6, -2, z)?;
            }
            self.wire(5, -2, 9)?;
            self.wire_glass(5, -1, 10)?;
            self.seed(0)?;
        }
        Ok(())
    }

    fn seed(&mut self, y: i32) -> Result<(), HdlError> {
        self.wire_glass(5, y, 9)?;
        self.on((5, y, 8), &repeater("south"))?;
        self.wire(5, y, 7)
    }

    // With P = X XOR Z, generate is Z AND !P and cancel is !P.
    // At the upper comparator the generate reaches 14, cancel reaches
    // 13 and a fresh seed reaches 13. Ties cancel. Both stairs lose two
    // units per bit, so a local decision always beats a previous one.
    fn carry(&mut self, bit: usize, width: usize, y: i32) -> Result<(), HdlError> {
        // A branch of the parity strip masks Z to produce generate.
        self.wire(-2, y, 6)?;
        for x in -1..=1 {
            self.wire(x, y, 6)?;
        }
        for z in 3..=4 {
            self.wire(3, y, z)?;
        }
        self.on((3, y, 5), &repeater("north"))?;
        self.on((2, y, 6), &repeater("west"))?;
        self.on((3, y, 6), SUBTRACT)?;
        self.on((4, y, 6), &repeater("west"))?;
        self.wire_glass(5, y, 6)?;
        self.wire_glass(6, y + 1, 6)?;

        // The second branch drives the cancel line.
        self.wire(5, y, 2)?;
        self.put((5, y, 3), SOLID)?;
        self.put(
            (6, y, 3),
            "minecraft:redstone_wall_torch[facing=east,lit=true]",
        )?;
        self.wire(6, y, 4)?;
        self.wire_glass(7, y, 4)?;
        self.wire_glass(7, y + 1, 5)?;
        self.on_glass((7, y + 1, 6), SUBTRACT)?;
        self.on_glass((8, y + 1, 6), &repeater("west"))?;
        self.wire_glass(9, y + 1, 6)?;
        if bit % 5 == 4 && bit + 2 < width {
            self.wire_glass(9, y + 1, 7)?;
            self.wire_glass(9, y + 2, 8)?;
            for x in 6..=9 {
                self.wire(x, y + 2, 9)?;
            }
            self.seed(y + 2)?;
        }
        Ok(())
    }

    fn slice(&mut self, bit: usize, width: usize) -> Result<(), HdlError> {
        let y = 2 * bit as i32;
        // Mask A on copy and complement B on subtraction.
        self.pin("a", (-7, y, 0), true)?;
        self.on((-6, y, 0), &repeater("west"))?;
        self.on((-5, y, -1), &repeater("north"))?;
        self.on((-5, y, 0), SUBTRACT)?;
        for x in -4..=-2 {
            self.wire(x, y, 0)?;
        }
        self.pin("b", (-7, y, 3), true)?;
        self.parity((-5, y, 3), &repeater("west"))?;
        self.wire(-2, y, 3)?;

        self.parity((0, y, 0), &repeater("west"))?;
        for x in 4..=10 {
            self.wire(x, y, 1)?;
        }
        if bit + 1 < width {
            self.carry(bit, width, y)?;
        }

        // A solid support above a carry tap cuts the path upwards from
        // that tap to the next. Keep the bottom of the seed stair open.
        self.put((9, y - 1, 5), if bit == 0 { GLASS } else { SOLID })?;
        self.put((9, y, 5), DUST)?;
        self.on((10, y, 5), &repeater("west"))?;
        self.on((11, y, 6), &repeater("south"))?;
        self.wire(10, y, 2)?;
        self.parity((12, y, 2), SUBTRACT)?;
        self.0
            .outputs
            .entry("y".into())
            .or_default()
            .push((15, y, 3));
        Ok(())
    }
}

pub(super) fn generate(width: usize) -> Result<Tile, HdlError> {
    let mut m = Slices(Tile::default());
    m.controls(width)?;
    for bit in 0..width {
        m.slice(bit, width)?;
    }
    Ok(m.0)
}

#[cfg(all(test, feature = "mc-tick"))]
mod tests {
    use super::*;
    use crate::verify::{simulate, Sim};

    fn check(sim: &mut Sim, tile: &Tile, ctl: u32, a: u32, b: u32) {
        for (name, value) in [
            ("copy", ctl >> 2),
            ("logic", ctl >> 1),
            ("sub", ctl),
            ("a", a),
            ("b", b),
        ] {
            for (bit, &(x, y, z)) in tile.inputs[name].iter().enumerate() {
                if sim.powered(x, y, z).unwrap() != (value >> bit & 1 != 0) {
                    sim.use_block(x, y, z);
                }
            }
        }
        assert!(sim.settle(300));
        let width = tile.outputs["y"].len();
        let mask = (1 << width) - 1;
        let x = if ctl & 4 != 0 { 0 } else { a };
        let z = if ctl & 1 != 0 { mask ^ b } else { b };
        let want = if ctl & 2 != 0 {
            x ^ z
        } else {
            (x + z + (ctl & 1)) & mask
        };
        let mut got = 0;
        for (i, &(x, y, z)) in tile.outputs["y"].iter().enumerate() {
            let ss = sim.power(x, y, z);
            assert!(matches!(ss, 0 | 14 | 15));
            got |= u32::from(ss > 0) << i;
        }
        assert_eq!(got, want, "width={width} ctl={ctl} a={a} b={b}");
    }

    #[test]
    fn paired_carry_and_control_stairs() {
        for width in [1, 4, 5, 6, 7, 8, 9, 11, 16] {
            let t = generate(width).unwrap();
            let mut sim = simulate(&t.build, 1000).unwrap();
            sim.sim.discard_recording();
            let mask = (1 << width) - 1;
            for ctl in 0..8 {
                for (a, b) in [
                    (mask, 1),
                    (0, 1),
                    (mask, mask),
                    (85 & mask, 170 & mask),
                    (1, 0),
                ] {
                    check(&mut sim, &t, ctl, a, b);
                }
            }
        }
    }

    #[test]
    fn alu_33_physical() {
        let t = generate(33).unwrap();
        let mut sim = simulate(&t.build, 1000).unwrap();
        sim.sim.discard_recording();
        let drive = |sim: &mut Sim, name: &str, value: u64| {
            for (bit, &(x, y, z)) in t.inputs[name].iter().enumerate() {
                if sim.powered(x, y, z).unwrap() != ((value >> bit) & 1 != 0) {
                    sim.use_block(x, y, z);
                }
            }
        };
        let mask33 = (1u64 << 33) - 1;
        for (ctl, a, b) in [
            (0u64, 0xFFFF_FFFFu64, 1u64),
            (0, 0x1234_5678, 0x8765_4321),
            (1, 5, 3),
            (1, 3, 5),
            (1, 0, 0),
            (1, 0, 0xFFFF_FFFF),
            (1, 0x8000_0000, 0x7FFF_FFFF),
            (2, 0xDEAD_BEEF, 0xCAFE_BABE),
            (6, 0xDEAD_BEEF, 0xCAFE_BABE),
        ] {
            drive(&mut sim, "copy", ctl >> 2);
            drive(&mut sim, "logic", ctl >> 1);
            drive(&mut sim, "sub", ctl);
            drive(&mut sim, "a", a);
            drive(&mut sim, "b", b);
            assert!(sim.settle(400));
            let mut got = 0u64;
            for (i, &(x, y, z)) in t.outputs["y"].iter().enumerate() {
                let ss = sim.power(x, y, z);
                assert!(matches!(ss, 0 | 14 | 15), "bit {i} ss={ss}");
                got |= u64::from(ss > 0) << i;
            }
            let x = if ctl & 4 != 0 { 0 } else { a };
            let z = if ctl & 1 != 0 { mask33 ^ b } else { b };
            let want = if ctl & 2 != 0 {
                x ^ z
            } else {
                x.wrapping_add(z).wrapping_add(ctl & 1) & mask33
            };
            assert_eq!(got, want, "ctl={ctl} a={a:#x} b={b:#x}");
            if ctl == 1 {
                // Bit 32 of SUB on 32-bit unsigned operands is exact SLTU (a < b)!
                assert_eq!((got >> 32) & 1, u64::from(a < b));
            }
        }
    }

    #[test]
    #[ignore = "physical 8-bit arithmetic sweep"]
    fn all_byte_pairs() {
        let t = generate(8).unwrap();
        let mut sim = simulate(&t.build, 1000).unwrap();
        sim.sim.discard_recording();
        for ctl in [0, 1] {
            for index in 0..65536 {
                let bits = index ^ (index >> 1);
                check(&mut sim, &t, ctl, bits & 255, bits >> 8);
            }
        }
    }
}
