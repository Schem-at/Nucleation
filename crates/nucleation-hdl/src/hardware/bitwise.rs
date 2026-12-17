//! Vertical gated bitwise AND/OR unit at two-block bit pitch.
use super::{Hardware, Point, Tile};
use crate::{
    components::Component,
    pla::{repeater, DUST},
    HdlError,
};

const GLASS: &str = "minecraft:glass";
const SOLID: &str = "minecraft:cyan_concrete";
const SUBTRACT: &str = "minecraft:comparator[facing=west,mode=subtract,powered=false]";

/// Parameterized gated bitwise `AND` / `OR` unit (`1..=64` bits) at two-block pitch.
///
/// - `and_en = 0, or_en = 0` -> `y = 0` (wire-OR safe on a shared writeback bus)
/// - `and_en = 1, or_en = 0` -> `y = a & b`
/// - `or_en = 1` -> `y = a | b`
///
/// Uses the identity `(a & b) | a | b == a | b` so `AND` and `OR` share one
/// crossing-free planar slice per bit.
#[derive(Clone, Copy, Debug)]
pub struct Bitwise {
    width: usize,
}

impl Bitwise {
    /// Create a gated bitwise unit of `width` bits (`1..=64`).
    pub fn new(width: usize) -> Self {
        Self { width }
    }

    /// Build the structural HDL and procedural redstone tile.
    pub fn build(self) -> Result<Hardware, HdlError> {
        let width = self.width;
        if width == 0 || width > 64 {
            return Err(HdlError::Unsupported(
                "Bitwise width must be 1 through 64".into(),
            ));
        }
        let mut c = Component::new("bitwise")?;
        let a = c.input("a", width)?;
        let b = c.input("b", width)?;
        let and_en = c.input("and_en", 1)?[0];
        let or_en = c.input("or_en", 1)?[0];
        let mut out = Vec::with_capacity(width);
        for i in 0..width {
            let t_and = c.lut(&format!("and{i}"), [a[i], b[i], and_en], |[av, bv, ae]| {
                av && bv && ae
            })?;
            let t_or = c.lut(&format!("or{i}"), [a[i], b[i], or_en], |[av, bv, oe]| {
                (av || bv) && oe
            })?;
            out.push(c.lut(&format!("y{i}"), [t_and, t_or], |[x, y]| x || y)?);
        }
        c.output("y", &out)?;
        Hardware::new(c, move || generate(width))
    }
}

struct Builder(Tile);

impl Builder {
    fn put(&mut self, p: Point, state: &str) -> Result<(), HdlError> {
        if let Some(old) = self.0.build.cells.insert(p, state.to_owned()) {
            return Err(HdlError::Layout(format!(
                "Bitwise collision at {p:?} between {old} and {state}"
            )));
        }
        Ok(())
    }

    fn on_glass(&mut self, (x, y, z): Point, state: &str) -> Result<(), HdlError> {
        self.put((x, y - 1, z), GLASS)?;
        self.put((x, y, z), state)
    }

    fn on(&mut self, (x, y, z): Point, state: &str) -> Result<(), HdlError> {
        self.put((x, y - 1, z), SOLID)?;
        self.put((x, y, z), state)
    }

    fn pin(&mut self, name: &str, (x, y, z): Point, face: &str) -> Result<(), HdlError> {
        self.put((x, y, z), SOLID)?;
        let p = match face {
            "west" => (x - 1, y, z),
            "north" => (x, y, z - 1),
            "south" => (x, y, z + 1),
            _ => unreachable!(),
        };
        self.put(
            p,
            &format!("minecraft:lever[face=wall,facing={face},powered=false]"),
        )?;
        self.0.inputs.entry(name.into()).or_default().push(p);
        Ok(())
    }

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
}

fn generate(width: usize) -> Result<Tile, HdlError> {
    let mut b = Builder(Tile::default());

    b.pin("and_en", (0, -2, -6), "west")?;
    b.pin("or_en", (0, -2, 6), "west")?;

    // 1) `!or_en` south stair at x = 6..10, z = 6..7:
    b.on((1, -2, 6), &repeater("west"))?;
    b.on((2, -2, 6), DUST)?;
    b.on((3, -2, 6), &repeater("west"))?;
    b.put((4, -2, 6), SOLID)?;
    b.put((5, -2, 6), "minecraft:redstone_wall_torch[facing=east,lit=true]")?;
    b.distribute(width, |u, y, v| (6 + u, y, 6 + v), ["west", "east"])?;

    // 2) Carry `or_en` north at y = -4 along x = 4 (use solid treads on downward steps):
    b.put((2, -3, 7), SOLID)?;
    b.put((2, -2, 7), DUST)?;
    b.put((2, -4, 8), SOLID)?;
    b.put((2, -3, 8), DUST)?;
    b.on((2, -4, 9), DUST)?;
    b.on((3, -4, 9), DUST)?;
    b.on((4, -4, 9), DUST)?;
    for z in (-6..=8).rev() {
        if z == 2 {
            b.on((4, -4, z), &repeater("south"))?;
        } else {
            b.on((4, -4, z), DUST)?;
        }
    }
    b.on_glass((4, -3, -7), DUST)?;
    b.on_glass((4, -2, -8), DUST)?;
    b.on((5, -2, -8), DUST)?;
    b.on((6, -2, -8), DUST)?;

    // 3) `!or_en` north stair at x = 6..10, z = -3..-2:
    b.on((6, -2, -7), DUST)?;
    b.on((6, -2, -6), &repeater("north"))?;
    b.put((6, -2, -5), SOLID)?;
    b.put((6, -2, -4), "minecraft:redstone_wall_torch[facing=south,lit=true]")?;
    b.on((6, -2, -3), &repeater("north"))?;
    b.distribute(width, |u, y, v| (6 + u, y, -2 - v), ["west", "east"])?;

    // 4) `!(and_en | or_en)` stair at x = -2..2, z = -3..-2:
    b.on((3, -2, -8), &repeater("east"))?;
    b.on((2, -2, -8), DUST)?;
    b.on((2, -2, -7), DUST)?;
    b.on((2, -2, -6), DUST)?;
    b.on((1, -2, -6), &repeater("west"))?;
    b.on((2, -2, -5), &repeater("north"))?;
    b.put((2, -2, -4), SOLID)?;
    b.put((2, -2, -3), "minecraft:redstone_wall_torch[facing=south,lit=true]")?;
    b.distribute(width, |u, y, v| (2 - u, y, -2 - v), ["east", "west"])?;

    for bit in 0..width {
        let y = 2 * bit as i32;
        // Input A at z = 0, gated by `!(and_en | or_en)` at (2, y, 0):
        b.pin("a", (0, y, 0), "west")?;
        b.on((1, y, 0), &repeater("west"))?;
        b.on((2, y, -1), &repeater("north"))?;
        b.on((2, y, 0), SUBTRACT)?;
        b.on((3, y, 0), &repeater("west"))?;
        b.put((4, y, 0), SOLID)?;
        b.put((4, y, 1), "minecraft:redstone_wall_torch[facing=south,lit=true]")?;
        b.on((5, y, 0), &repeater("west"))?;
        b.on((6, y, -1), &repeater("north"))?;
        b.on((6, y, 0), SUBTRACT)?;
        b.on((7, y, 0), &repeater("west"))?;
        b.on((8, y, 0), DUST)?;

        // Input B at z = 4:
        b.pin("b", (0, y, 4), "west")?;
        b.on((1, y, 4), &repeater("west"))?;
        b.on((2, y, 4), DUST)?;
        b.on((3, y, 4), &repeater("west"))?;
        b.put((4, y, 4), SOLID)?;
        b.put((4, y, 3), "minecraft:redstone_wall_torch[facing=north,lit=true]")?;
        b.on((5, y, 4), &repeater("west"))?;
        b.on((6, y, 5), &repeater("south"))?;
        b.on((6, y, 4), SUBTRACT)?;
        b.on((7, y, 4), &repeater("west"))?;
        b.on((8, y, 4), DUST)?;

        // Middle AND lane at z = 2: `!((!(a & any_en)) | !b) = a & b & any_en`
        // Repeater at (6, y, 2) ensures solid (7, y, 2) is strongly powered by the Z-junction at x = 5.
        b.on((5, y, 1), DUST)?;
        b.on((5, y, 2), DUST)?;
        b.on((5, y, 3), DUST)?;
        b.on((6, y, 2), &repeater("west"))?;
        b.put((7, y, 2), SOLID)?;
        b.put((8, y, 2), "minecraft:redstone_wall_torch[facing=east,lit=true]")?;

        // Wire-OR all three terms at x = 9 -> buffered output at (11, y, 2):
        for z in 0..=4 {
            b.on((9, y, z), DUST)?;
        }
        b.on((10, y, 2), &repeater("west"))?;
        b.on((11, y, 2), DUST)?;
        b.0.outputs.entry("y".into()).or_default().push((11, y, 2));
    }
    Ok(b.0)
}

#[cfg(all(test, feature = "mc-tick"))]
mod tests {
    use super::*;
    use crate::verify::{simulate, Sim};

    fn drive(sim: &mut Sim, tile: &Tile, name: &str, value: u64) {
        for (bit, &(x, y, z)) in tile.inputs[name].iter().enumerate() {
            if sim.powered(x, y, z).unwrap() != ((value >> bit) & 1 != 0) {
                sim.use_block(x, y, z);
            }
        }
    }

    #[test]
    fn bitwise_32_physical() {
        let tile = Bitwise::new(32).build().unwrap().tile().unwrap();
        let mut sim = simulate(&tile.build, 500).unwrap();
        sim.sim.discard_recording();
        let pairs = [
            (0xF0F0_AA55u64, 0x0FF0_55AAu64),
            (0xFFFF_FFFF, 0x0000_0000),
            (0xDEAD_BEEF, 0xCAFE_BABE),
            (0x8000_0001, 0x8000_0001),
        ];
        for (a, b) in pairs {
            for (ae, oe) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                drive(&mut sim, &tile, "and_en", ae);
                drive(&mut sim, &tile, "or_en", oe);
                drive(&mut sim, &tile, "a", a);
                drive(&mut sim, &tile, "b", b);
                assert!(sim.settle(300));
                let mut got = 0u64;
                for (i, &(x, y, z)) in tile.outputs["y"].iter().enumerate() {
                    let ss = sim.power(x, y, z);
                    assert!(matches!(ss, 0 | 15), "bit {i} ss={ss}");
                    got |= u64::from(ss > 0) << i;
                }
                let want = match (ae, oe) {
                    (0, 0) => 0,
                    (1, 0) => a & b,
                    _ => a | b,
                };
                assert_eq!(got, want, "ae={ae} oe={oe} a={a:#x} b={b:#x}");
            }
        }
    }
}
