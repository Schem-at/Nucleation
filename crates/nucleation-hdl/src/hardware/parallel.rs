//! Independently enabled words on a shared bus, with a lamp prefix
//! followed by optional readable words. No address decoder is required.
use super::{Hardware, Point, Tile};
use crate::{
    components::Component,
    pla::{repeater, DUST, LEVER_OFF, TORCH},
    HdlError,
};

/// Parallel, rising-edge memory with one write select per word.
///
/// `data` also appears unchanged at `through`. A set bit in `write`
/// captures the input into the corresponding word on the next rising
/// edge of `clk`. Multiple writes broadcast the same data. Every word
/// has a permanent tap `q0`, `q1`, etc. Display words have lamps one
/// block south (+Z) of their taps. Readable words use that space for
/// gates onto `q`. Bit zero of `read` selects the first readable word.
/// With no selects the read bus is zero. Multiple selects produce OR.
///
/// For ten words with two readable, allow four game ticks of setup
/// and 32 of hold at the input pins. Keep the clock low for at least
/// twelve game ticks. Readback settles within 18 ticks of selection
/// on stable data or 34 ticks of a write with a stable read select.
/// Larger banks add propagation delay as the buses grow.
///
/// ```
/// use nucleation_hdl::Parallel;
/// let bank = Parallel::new().depth(10).first_readable(8).build()?;
/// let tile = bank.tile()?;
/// assert_eq!(tile.inputs["write"].len(), 10);
/// assert_eq!(tile.inputs["read"].len(), 2);
/// # Ok::<(), nucleation_hdl::HdlError>(())
/// ```
#[derive(Clone, Copy, Debug)]
pub struct Parallel {
    width: usize,
    depth: usize,
    first: Option<usize>,
}

impl Default for Parallel {
    fn default() -> Self {
        Self::new()
    }
}

impl Parallel {
    /// Eight independent eight-bit display words.
    pub fn new() -> Self {
        Self {
            width: 8,
            depth: 8,
            first: None,
        }
    }
    /// Bits per word, from 1 to 8. Bit zero is at Y=0.
    pub fn word_width(mut self, width: usize) -> Self {
        self.width = width;
        self
    }
    /// Total number of words, from 1 to 256, including those with readback.
    pub fn depth(mut self, depth: usize) -> Self {
        self.depth = depth;
        self
    }
    /// Display the words below this index and enable readback for
    /// the remaining words. Omit this call for a display-only bank.
    pub fn first_readable(mut self, first: usize) -> Self {
        self.first = Some(first);
        self
    }

    /// Generate both the structural component and its physical layout.
    /// Data travels east on Z=0 at two-block vertical pitch. Readback
    /// exits east at Z=7. Control pins face south at Y=−15, Z=12,
    /// starting at X=0 for the clock, then every four blocks for a
    /// write select followed by that word's read select when present.
    pub fn build(self) -> Result<Hardware, HdlError> {
        let first = self.first.unwrap_or(self.depth);
        if !(1..=8).contains(&self.width) || !(1..=256).contains(&self.depth) || first > self.depth
        {
            return Err(HdlError::Unsupported("parallel memory needs 1..=8 bits, 1..=256 words and a read boundary within the depth".into()));
        }
        let mut c = Component::new("parallel")?;
        let clk = c.input("clk", 1)?[0];
        let data = c.input("data", self.width)?;
        let write = c.input("write", self.depth)?;
        let read = if first < self.depth {
            c.input("read", self.depth - first)?
        } else {
            Vec::new()
        };
        c.output("through", &data)?;
        let mut out = Vec::new();
        for (j, &enable) in write.iter().enumerate() {
            let word = c.state(&format!("word{j}"), clk, &vec![false; self.width])?;
            let mut next = Vec::new();
            for (i, &bit) in word.iter().enumerate() {
                next.push(c.lut(
                    &format!("store{j}_{i}"),
                    [enable, data[i], bit],
                    |[en, d, q]| if en { d } else { q },
                )?);
                if j >= first {
                    let name = format!("read{j}_{i}");
                    let sel = read[j - first];
                    if j == first {
                        out.push(c.lut(&name, [sel, bit], |[s, q]| s && q)?);
                    } else {
                        out[i] = c.lut(&name, [sel, bit, out[i]], |[s, q, v]| v || (s && q))?;
                    }
                }
            }
            c.next(&word, &next)?;
            c.output(&format!("q{j}"), &word)?;
        }
        if !out.is_empty() {
            c.output("q", &out)?;
        }
        Hardware::new(c, move || Plane::generate(self.width, self.depth, first))
    }
}

const FLOOR: &str = "minecraft:gray_concrete";
const GLASS: &str = "minecraft:glass";
const BLOCK: &str = "minecraft:orange_concrete";
const Y: i32 = -15;
struct Plane(Tile);
impl Plane {
    fn put(&mut self, p: Point, state: &str) -> Result<(), HdlError> {
        if self.0.build.cells.insert(p, state.to_owned()).is_some() {
            return Err(HdlError::Layout(format!(
                "parallel memory collision at {p:?}"
            )));
        }
        Ok(())
    }
    fn on(&mut self, (x, y, z): Point, state: &str) -> Result<(), HdlError> {
        self.put((x, y - 1, z), FLOOR)?;
        self.put((x, y, z), state)
    }
    fn pin(&mut self, name: &str, p: Point) -> Result<(), HdlError> {
        self.0.inputs.entry(name.to_owned()).or_default().push(p);
        self.on(p, LEVER_OFF)
    }
    fn tap(&mut self, name: &str, p: Point) {
        self.0.outputs.entry(name.to_owned()).or_default().push(p);
    }

    // A delayed copy of the clock suppresses the comparator after
    // six game ticks. Restore pulse and data at matching word gaps.
    fn pulse(&mut self, last: i32) -> Result<(), HdlError> {
        self.pin("clk", (0, Y, 12))?;
        for z in 1..12 {
            self.on((0, Y, z), DUST)?;
        }
        for x in 1..=2 {
            self.on((x, Y, 1), DUST)?;
        }
        self.on((1, Y, 3), &repeater("west"))?;
        self.on(
            (2, Y, 3),
            "minecraft:comparator[facing=west,mode=subtract,powered=false]",
        )?;
        self.on((2, Y, 2), &repeater("north").replace("delay=1", "delay=4"))?;
        let diode = repeater("west");
        for x in 3..=last - 2 {
            self.on((x, Y, 3), if x % 12 == 5 { &diode } else { DUST })?;
        }
        Ok(())
    }

    // Each inverted input contributes a reason to keep the word
    // locked. Only a simultaneous pulse and write select unlock it.
    fn invert(&mut self, x: i32, z: i32) -> Result<(), HdlError> {
        self.put((x, Y, z - 1), GLASS)?;
        self.put((x, Y + 1, z - 1), DUST)?;
        self.put((x, Y + 1, z - 2), BLOCK)?;
        self.put((x, Y + 2, z - 2), TORCH)
    }
    fn riser(&mut self, x: i32, z: i32, y: i32) -> Result<(), HdlError> {
        for (i, part) in [BLOCK, TORCH, BLOCK, TORCH, BLOCK, DUST]
            .into_iter()
            .enumerate()
        {
            self.put((x, y + i as i32, z), part)?;
        }
        Ok(())
    }
    fn control(&mut self, x: i32, write: bool) -> Result<(), HdlError> {
        self.pin(if write { "write" } else { "read" }, (x, Y, 12))?;
        let end = if write { 6 } else { 11 };
        for z in end..12 {
            self.on((x, Y, z), DUST)?;
        }
        self.invert(x, end)?;
        if write {
            self.invert(x, 3)?;
        }
        let base = if write { 0 } else { 7 };
        for z in base + 1..=end - 2 {
            self.on((x, -11, z), DUST)?;
        }
        self.riser(x, base, -11)?;
        self.on((x, -5, if write { 1 } else { 6 }), DUST)?;
        self.riser(x, if write { 2 } else { 5 }, -5)
    }
    // A torch supplies 15 power at the bottom. Fourteen glass steps
    // reach bit seven with one unit left for the last lock diode.
    fn step(&mut self, (x, y, z): Point, dx: i32) -> Result<(), HdlError> {
        if y > 0 {
            self.put((x + dx, y - 2, z), GLASS)?;
            self.put((x + dx, y - 1, z), DUST)?;
            self.put((x, y - 1, z), GLASS)?;
            self.put((x, y, z), DUST)?;
        }
        Ok(())
    }

    fn generate(width: usize, depth: usize, first: usize) -> Result<Tile, HdlError> {
        let mut p = Self(Tile::default());
        let col = |j: usize| 6 + 4 * (j + j.saturating_sub(first)) as i32;
        let end = col(depth) - 2;
        p.pulse(col(depth - 1))?;
        for j in 0..depth {
            p.control(col(j) - 2, true)?;
            if j >= first {
                p.control(col(j) + 2, false)?;
            }
        }
        let east = repeater("west");
        let south = repeater("north");
        for bit in 0..width {
            let y = 2 * bit as i32;
            p.pin("data", (0, y, 0))?;
            for x in 1..=end {
                let diode = x % 12 == 7 || x == end - 1;
                p.on((x, y, 0), if diode { &east } else { DUST })?;
            }
            p.tap("through", (end, y, 0));
            for j in 0..depth {
                let x = col(j);
                p.step((x - 2, y, 2), -1)?;
                p.on((x - 1, y, 2), &east)?;
                for z in 1..=3 {
                    p.on((x, y, z), &south)?;
                }
                p.on((x, y, 4), DUST)?;
                p.tap(&format!("q{j}"), (x, y, 4));
                if j < first {
                    p.put((x, y, 5), "minecraft:redstone_lamp[lit=false]")?;
                } else {
                    p.step((x + 2, y, 5), 1)?;
                    p.on((x + 1, y, 5), &repeater("east"))?;
                    p.on(
                        (x, y, 5),
                        "minecraft:comparator[facing=north,mode=subtract,powered=false]",
                    )?;
                    p.on((x, y, 6), &south)?;
                }
            }
            if first < depth {
                for x in col(first)..=end {
                    let diode = (end - 1 - x) % 16 == 0;
                    p.on((x, y, 7), if diode { &east } else { DUST })?;
                }
                p.tap("q", (end, y, 7));
            }
        }
        Ok(p.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn optional_readback_and_independent_writes() -> Result<(), HdlError> {
        let display = Parallel::new().build()?.tile()?;
        assert!(!display.inputs.contains_key("read"));
        assert!(!display.outputs.contains_key("q"));
        let file = Parallel::new().depth(2).first_readable(0).build()?;
        let mut s = file.simulator()?;
        for (mask, byte) in [(3, 0x55), (2, 0x0f), (0, 0xff)] {
            s.drive("write", mask)?;
            s.drive("data", byte)?;
            s.tick();
        }
        assert_eq!(s.read("through")?, 0xff);
        for (mask, value) in [(0, 0), (1, 0x55), (2, 0x0f), (3, 0x5f)] {
            s.drive("read", mask)?;
            assert_eq!(s.read("q")?, value);
        }
        Ok(())
    }

    #[cfg(feature = "mc-tick")]
    #[test]
    fn lamp_bank_and_scratch_words_share_the_data_bus() -> Result<(), HdlError> {
        use crate::verify::simulate;
        let bank = Parallel::new().depth(10).first_readable(8).build()?;
        let t = bank.tile()?;
        assert_eq!(t.outputs["through"][0], (52, 0, 0));
        assert_eq!(t.outputs["q"][0], (52, 0, 7));
        let mut s = simulate(&t.build, 1000).unwrap();
        s.sim.discard_recording();
        let mut model = bank.simulator()?;
        let (x, y, z) = t.inputs["clk"][0];
        for (write, data, read) in [
            (1023, 255, 3),
            (0, 0, 0),
            (0x155, 0x33, 1),
            (0x2aa, 0xc0, 2),
            (0, 0x55, 3),
        ] {
            for (name, value) in [("write", write), ("read", read), ("data", data)] {
                model.drive(name, value)?;
                for (i, &(a, b, c)) in t.inputs[name].iter().enumerate() {
                    if s.powered(a, b, c) != Some(value >> i & 1 != 0) {
                        s.use_block(a, b, c);
                    }
                }
            }
            s.run_gt(4);
            model.tick();
            s.use_block(x, y, z);
            s.run_gt(32);
            s.use_block(x, y, z);
            s.run_gt(12);
            for (name, bits) in &t.outputs {
                let expected = model.read(name)?;
                for (i, &(a, b, c)) in bits.iter().enumerate() {
                    let on = expected >> i & 1 != 0;
                    assert_eq!(s.on(a, b, c), on, "{name}[{i}]");
                    if c == 4 && a < 38 {
                        assert_eq!(
                            s.block(a, b, c + 1).contains("lit=true"),
                            on,
                            "lamp {name}[{i}]"
                        );
                    }
                }
            }
        }
        Ok(())
    }
}
