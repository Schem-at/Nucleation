//! Vertical two-to-one word multiplexer at two-block bit pitch.
use super::{Hardware, Point, Tile};
use crate::{
    components::Component,
    pla::{repeater, DUST},
    HdlError,
};

const GLASS: &str = "minecraft:glass";
const SOLID: &str = "minecraft:light_blue_concrete";
const SUBTRACT: &str = "minecraft:comparator[facing=west,mode=subtract,powered=false]";

/// Parameterized 2:1 word multiplexer (`sel ? b : a`) at two-block vertical pitch.
///
/// Inputs `a` and `b` enter from the west at `y = 2 * bit` (`z = 0` and `z = 4`).
/// Output `y` exits east at `(6, 2 * bit, 2)`. Control `sel` enters at `y = -2`.
#[derive(Clone, Copy, Debug)]
pub struct WordMux {
    width: usize,
}

impl WordMux {
    /// Create a 2:1 word multiplexer with `width` bits (`1..=64`).
    pub fn new(width: usize) -> Self {
        Self { width }
    }

    /// Build the structural HDL and procedural redstone tile.
    pub fn build(self) -> Result<Hardware, HdlError> {
        let width = self.width;
        if width == 0 || width > 64 {
            return Err(HdlError::Unsupported(
                "WordMux width must be 1 through 64".into(),
            ));
        }
        let mut c = Component::new("word_mux")?;
        let a = c.input("a", width)?;
        let b = c.input("b", width)?;
        let sel = c.input("sel", 1)?[0];
        let mut out = Vec::with_capacity(width);
        for i in 0..width {
            out.push(c.lut(&format!("m{i}"), [sel, a[i], b[i]], |[s, av, bv]| {
                if s { bv } else { av }
            })?);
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
                "WordMux collision at {p:?} between {old} and {state}"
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

    // Identical 4-bit-per-refresh glass stair from `arithmetic.rs`.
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

    // Control `sel` enters at (-1, -2, -2) on solid (0, -2, -2).
    // Feed `sel` stair directly at (2, -2, -2) and invert to `!sel` stair at (2, -2, 6).
    b.pin("sel", (0, -2, -2), "west")?;
    b.on((1, -2, -2), &repeater("west"))?;
    b.distribute(width, |u, y, v| (2 + u, y, -2 - v), ["west", "east"])?;

    // Branch `sel` south at x=0 (below bits, y=-2) to invert into `!sel` at z=6.
    b.on((0, -2, -1), &repeater("north"))?;
    for z in 0..=3 {
        b.on((0, -2, z), DUST)?;
    }
    b.put((0, -2, 4), SOLID)?;
    b.put((0, -2, 5), "minecraft:redstone_wall_torch[facing=south,lit=true]")?;
    b.on((0, -2, 6), DUST)?;
    b.on((1, -2, 6), &repeater("west"))?;
    b.distribute(width, |u, y, v| (2 + u, y, 6 + v), ["west", "east"])?;

    for bit in 0..width {
        let y = 2 * bit as i32;
        // Input A at z=0, gated by `sel` on north side (z=-1).
        b.pin("a", (0, y, 0), "west")?;
        b.on((1, y, 0), &repeater("west"))?;
        b.on((2, y, -1), &repeater("north"))?;
        b.on((2, y, 0), SUBTRACT)?;
        b.on((3, y, 0), &repeater("west"))?;

        // Input B at z=4, gated by `!sel` on south side (z=5).
        b.pin("b", (0, y, 4), "west")?;
        b.on((1, y, 4), &repeater("west"))?;
        b.on((2, y, 5), &repeater("south"))?;
        b.on((2, y, 4), SUBTRACT)?;
        b.on((3, y, 4), &repeater("west"))?;

        // Wire-OR merge at x=4 -> clean buffered output at (6, y, 2).
        for z in 0..=4 {
            b.on((4, y, z), DUST)?;
        }
        b.on((5, y, 2), &repeater("west"))?;
        b.on((6, y, 2), DUST)?;
        b.0.outputs.entry("y".into()).or_default().push((6, y, 2));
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
    fn word_mux_32_physical() {
        let tile = WordMux::new(32).build().unwrap().tile().unwrap();
        let mut sim = simulate(&tile.build, 500).unwrap();
        sim.sim.discard_recording();
        let cases = [
            (0u64, 0x1234_5678u64, 0xCAFE_BABEu64),
            (1, 0x1234_5678, 0xCAFE_BABE),
            (0, 0xFFFF_FFFF, 0x0000_0000),
            (1, 0xFFFF_FFFF, 0x0000_0000),
            (0, 0xAAAA_5555, 0x5555_AAAA),
            (1, 0xAAAA_5555, 0x5555_AAAA),
        ];
        for (sel, a, b) in cases {
            drive(&mut sim, &tile, "sel", sel);
            drive(&mut sim, &tile, "a", a);
            drive(&mut sim, &tile, "b", b);
            assert!(sim.settle(300));
            let mut got = 0u64;
            for (i, &(x, y, z)) in tile.outputs["y"].iter().enumerate() {
                let ss = sim.power(x, y, z);
                assert!(matches!(ss, 0 | 15), "bit {i} ss={ss}");
                got |= u64::from(ss > 0) << i;
            }
            let want = if sel != 0 { b } else { a };
            assert_eq!(got, want, "sel={sel} a={a:#x} b={b:#x}");
        }
    }
}
