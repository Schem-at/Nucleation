//! A column shift register with a continuous two-by-two lamp face.
use super::{Hardware, Point, Tile};
use crate::{
    components::Component,
    pla::{repeater, DUST, LEVER_OFF},
    HdlError,
};

const GLASS: &str = "minecraft:glass";
const POST: &str = "minecraft:gray_concrete";
const INVERT: &str = "minecraft:redstone_wall_torch[facing=south,lit=true]";
const LAMP: &str = "minecraft:redstone_lamp[lit=false]";
const FACE: i32 = 8;

/// Clocked monochrome display facing +Z. A pixel occupies a 2 × 2 square of
/// lamps. Each rising edge of `clk` shifts the image one pixel to the right
/// and inserts the `data` column on the left. Bit 0 is at the top. To load
/// a frame send the rightmost column first. A stopped clock retains it.
///
/// `dark0`, `dark1`, … are active-high blanking signals, one word per
/// column from left to right. The outputs expose the actual dust taps
/// ahead of the final inverters. For lamp positions use [Self::pixel].
///
/// At 64 × 64 the tested fixed clock is 40 game ticks high and 40 low.
/// Set data two ticks before the rising edge and hold it for 60 ticks
/// after the edge. Sample at tick 72 or later. These are measurements
/// from Rust simulation at the local lever contacts.
///
/// ```
/// use nucleation_hdl::ShiftDisplay;
/// let screen = ShiftDisplay::new(8, 4);
/// let panel = screen.build()?;
/// let mut sim = panel.simulator()?;
/// sim.drive("data", 0b0101)?;
/// sim.tick();
/// assert_eq!(sim.read("dark0")?, 0b1010);
/// assert_eq!(sim.read("dark1")?, 0b1111);
/// assert_eq!(screen.pixel(0, 0).unwrap()[0], (0, 7, 8));
/// # Ok::<(), nucleation_hdl::HdlError>(())
/// ```
#[derive(Debug, Clone, Copy)]
pub struct ShiftDisplay {
    width: usize,
    height: usize,
}
impl ShiftDisplay {
    /// Logical dimensions in pixels. Both must be between 1 and 64.
    pub fn new(width: usize, height: usize) -> Self {
        Self { width, height }
    }

    fn valid(self) -> bool {
        (1..=64).contains(&self.width) && (1..=64).contains(&self.height)
    }

    /// The four physical lamp coordinates in reading order, starting
    /// with the top left. Returns None for an invalid size or location.
    pub fn pixel(self, col: usize, row: usize) -> Option<[Point; 4]> {
        if !self.valid() || col >= self.width || row >= self.height {
            return None;
        }
        let x = 2 * col as i32;
        let y = 2 * (self.height - row) as i32 - 1;
        Some([
            (x, y, FACE),
            (x + 1, y, FACE),
            (x, y - 1, FACE),
            (x + 1, y - 1, FACE),
        ])
    }

    /// Build structural HDL and a procedural block layout with the same ports.
    pub fn build(self) -> Result<Hardware, HdlError> {
        if !self.valid() {
            return Err(HdlError::Unsupported(
                "shift display needs 1..=64 rows and columns".into(),
            ));
        }
        let mut c = Component::new("shift_display")?;
        let clk = c.input("clk", 1)?[0];
        let mut input = c.input("data", self.height)?;
        for col in 0..self.width {
            let q = c.state(&format!("column{col}"), clk, &vec![false; self.height])?;
            c.next(&q, &input)?;
            let dark = q
                .iter()
                .enumerate()
                .map(|(row, &b)| c.lut(&format!("invert_{col}_{row}"), [b], |[v]| !v))
                .collect::<Result<Vec<_>, _>>()?;
            c.output(&format!("dark{col}"), &dark)?;
            input = q;
        }
        Hardware::new(c, move || generate(self))
    }
}

struct Panel(Tile);
impl Panel {
    fn put(&mut self, p: Point, b: &str) -> Result<(), HdlError> {
        if self.0.build.cells.insert(p, b.into()).is_some() {
            return Err(HdlError::Layout(format!("display collision at {p:?}")));
        }
        Ok(())
    }
    fn on(&mut self, (x, y, z): Point, b: &str) -> Result<(), HdlError> {
        self.put((x, y - 1, z), GLASS)?;
        self.put((x, y, z), b)
    }
    fn pin(&mut self, p: Point, name: &str) -> Result<(), HdlError> {
        self.0.inputs.entry(name.into()).or_default().push(p);
        self.on(p, LEVER_OFF)
    }

    // The direct and delayed copies of the clock reach a subtractor
    // six game ticks apart. Invert its pulse to release the locks.
    fn clock(&mut self, x: i32) -> Result<(), HdlError> {
        self.pin((x, 0, 7), "clk")?;
        for (dx, z) in [(0, 6), (1, 6), (2, 6), (2, 5), (2, 4)] {
            self.on((x + dx, 0, z), DUST)?
        }
        self.on((x, 0, 5), &repeater("south"))?;
        self.on(
            (x, 0, 4),
            "minecraft:comparator[facing=south,mode=subtract,powered=false]",
        )?;
        self.on(
            (x + 1, 0, 4),
            &repeater("east").replace("delay=1", "delay=4"),
        )?;
        self.put((x, 0, 3), POST)?;
        self.put(
            (x, 0, 2),
            "minecraft:redstone_wall_torch[facing=north,lit=true]",
        )?;
        for z in [0, 1] {
            self.on((x, 0, z), DUST)?
        }
        self.on((x, 0, -1), &repeater("south"))
    }

    // Tap a vertical glass staircase every second block. Restore the
    // pulse every six rows using a detour behind the previous two taps.
    fn riser(&mut self, x: i32, y: i32) -> Result<(), HdlError> {
        if y > 0 {
            if y % 12 == 0 {
                self.on((x, y - 4, -3), &repeater("south"))?;
                for p in [
                    (x, y - 4, -4),
                    (x + 1, y - 3, -4),
                    (x, y - 2, -4),
                    (x, y - 1, -3),
                ] {
                    self.on(p, DUST)?
                }
            } else {
                self.on((x + 1, y - 1, -2), DUST)?;
            }
        }
        self.on((x, y, -2), DUST)?;
        self.on((x - 1, y, -2), &repeater("east"))?;
        self.on((x - 2, y, -2), DUST)
    }

    // Each repeater and its output block occupy the same width as
    // one pixel. The release wave runs against the shift direction,
    // so each section samples before its upstream neighbour changes.
    // Four ticks to capture, then the lock closes before a second hop.
    fn latch(&mut self, x: i32, y: i32, restore: bool) -> Result<(), HdlError> {
        self.on((x, y, 0), &repeater("west").replace("delay=1", "delay=2"))?;
        self.put((x + 1, y, 0), POST)?;
        self.on((x, y, -1), &repeater("north"))?;
        self.on((x, y, -2), DUST)?;
        if restore {
            self.on((x + 1, y, -2), &repeater("east"))
        } else {
            self.on((x + 1, y, -2), DUST)
        }
    }

    fn pixel(&mut self, x: i32, y: i32) -> Result<Point, HdlError> {
        // Stagger the two-way split. A dust tap sees only the side
        // of a repeater in the neighbouring pixel. Match the three
        // repeater delays on both paths to keep the lamp pairs aligned.
        let split = 3 + (x / 2) % 2;
        let forward = repeater("north");
        self.put((x + 1, y, 1), INVERT)?;
        for lane in 0..=1 {
            let a = x + lane;
            for z in if lane == 0 { split } else { 2 }..=5 {
                match (z == split, lane) {
                    (true, 0) => self.on((a, y, z), DUST)?,
                    (true, _) => self.put((a, y, z), POST)?,
                    _ => self.on((a, y, z), &forward)?,
                }
            }
            // One wall torch drives a lower lamp and strongly powers
            // the post above it, feeding the upper lamp in the pair.
            self.put((a, y, FACE - 2), POST)?;
            self.put((a, y, FACE - 1), INVERT)?;
            self.put((a, y + 1, FACE - 1), POST)?;
            for dy in 0..2 {
                self.put((a, y + dy, FACE), LAMP)?
            }
        }
        Ok((x, y, split))
    }
}
fn generate(screen: ShiftDisplay) -> Result<Tile, HdlError> {
    let mut panel = Panel(Tile::default());
    let stem = 2 * screen.width as i32 + 2;
    panel.clock(stem)?;
    for row in 0..screen.height {
        let y = 2 * (screen.height - 1 - row) as i32;
        panel.pin((-1, y, 0), "data")?;
        panel.riser(stem, y)?;
        for col in 0..screen.width {
            let x = 2 * col as i32;
            panel.latch(x, y, (screen.width - col - 1).is_multiple_of(7))?;
            let dark = panel.pixel(x, y)?;
            panel
                .0
                .outputs
                .entry(format!("dark{col}"))
                .or_default()
                .push(dark);
        }
    }
    Ok(panel.0)
}

#[cfg(test)]
mod tests;
