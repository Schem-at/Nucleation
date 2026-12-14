//! A row of rising-edge bits at four-block pitch.
use super::{Hardware, Point, Tile};
use crate::{
    components::Component,
    pla::{repeater, DUST, LEVER_OFF, TORCH},
    HdlError,
};

/// A register with each data input on the south edge and the
/// corresponding output four blocks north. The clock enters at the
/// west end below the data lanes by default. Bit zero is at X=0.
///
/// At the local clock contact, allow four game ticks of data setup
/// and at least twelve ticks low. For width N, keep data stable for
/// 16 + 2 × floor((N+2)/4) game ticks after the rising edge, or
/// 16 + 2 × floor((N+3)/8) with a centered clock. Include this skew
/// in the minimum delay of any path feeding Q back to the input.
/// When wiring a shared clock, replace its lever with dust driven by
/// a repeater so both branches of the pulse generator receive power.
#[derive(Clone, Copy, Debug)]
pub struct RegisterStrip {
    width: usize,
    center: bool,
}

impl RegisterStrip {
    /// Number of bits, from 1 through 256.
    pub fn new(width: usize) -> Self {
        Self {
            width,
            center: false,
        }
    }
    /// Place the clock underneath the center and fan out in both
    /// directions. This halves the worst skew on wide registers.
    /// The clock moves to (4 * floor((width−1)/2) − 3, −8, −4).
    pub fn center_clock(mut self, center: bool) -> Self {
        self.center = center;
        self
    }
    /// Create a register with `clk`, `data` and `q`. Pin positions are
    /// (−6,−4,0) for the clock, (4i,0,0) for data bit i and (4i,0,−4)
    /// for the corresponding output.
    pub fn build(self) -> Result<Hardware, HdlError> {
        let width = self.width;
        if !(1..=256).contains(&width) {
            return Err(HdlError::Unsupported(
                "register strip needs 1..=256 bits".into(),
            ));
        }
        let mut c = Component::new("register_strip")?;
        let clock = c.input("clk", 1)?[0];
        let data = c.input("data", width)?;
        let q = c.state("stored", clock, &vec![false; width])?;
        c.next(&q, &data)?;
        c.output("q", &q)?;
        Hardware::new(c, move || generate(width, self.center))
    }
}

fn generate(width: usize, center: bool) -> Result<Tile, HdlError> {
    let mut tile = Tile::default();
    let mut put = |p: Point, block: &str| {
        if tile.build.cells.insert(p, block.to_owned()).is_some() {
            return Err(HdlError::Layout(format!("strip collision at {p:?}")));
        }
        Ok(())
    };
    let mut on = |(x, y, z): Point, block: &str| {
        put((x, y - 1, z), "minecraft:gray_concrete")?;
        put((x, y, z), block)
    };

    // The comparator sees the input after one redstone tick and a
    // delayed copy after four. This produces a six-game-tick pulse.
    let last = 4 * (width as i32 - 1);
    let mid = (last / 8) * 4;
    let clk = if center {
        (mid - 3, -8, -4)
    } else {
        (-6, -4, 0)
    };
    let (x, y, z) = clk;
    let dz = if center { 1 } else { -1 };
    tile.inputs.insert("clk".into(), vec![clk]);
    on(clk, LEVER_OFF)?;
    let east = repeater("west");
    let west = repeater("east");
    on((x + 1, y, z), &east)?;
    on(
        (x + 2, y, z),
        "minecraft:comparator[facing=west,mode=subtract,powered=false]",
    )?;
    let side = if center { "south" } else { "north" };
    on(
        (x + 2, y, z + dz),
        &repeater(side).replace("delay=1", "delay=4"),
    )?;
    for (u, v) in [(0, 1), (0, 2), (1, 2), (2, 2)] {
        on((x + u, y, z + dz * v), DUST)?;
    }

    // A tap moves up one glass step. Offset the 16-block restorers
    // two blocks from the taps, ensuring even the last tap sees two
    // units of power before the step.
    if center {
        for rise in 0..4 {
            on((mid, -8 + rise, -4 + rise), DUST)?;
        }
        for u in -2..=(last - 2).max(mid) {
            let d = u - mid;
            let block = if d.abs() % 16 != 8 {
                DUST
            } else if d < 0 {
                &west
            } else {
                &east
            };
            on((u, -4, 0), block)?;
        }
    } else {
        for x in -3..=last - 2 {
            on((x, -4, 0), if x % 16 == 0 { &east } else { DUST })?;
        }
    }
    let north = repeater("south");
    let mut data = Vec::new();
    let mut q = Vec::new();
    for x in (0..=last).step_by(4) {
        let input = (x, 0, 0);
        let output = (x, 0, -4);
        data.push(input);
        q.push(output);
        on(input, LEVER_OFF)?;
        for z in -3..=-1 {
            on((x, 0, z), &north)?;
        }
        on(output, DUST)?;
        on((x - 1, 0, -2), &east)?;
    }
    tile.inputs.insert("data".into(), data);
    tile.outputs.insert("q".into(), q);

    for x in (0..=last).step_by(4) {
        put((x - 2, -4, -1), "minecraft:glass")?;
        put((x - 2, -3, -1), DUST)?;
        put((x - 2, -3, -2), "minecraft:orange_concrete")?;
        put((x - 2, -2, -2), TORCH)?;
        put((x - 2, -1, -2), "minecraft:orange_concrete")?;
        put((x - 2, 0, -2), DUST)?;
    }
    Ok(tile)
}

#[cfg(all(test, feature = "mc-tick"))]
#[test]
fn strip_holds_during_high_phase() -> Result<(), HdlError> {
    use crate::verify::simulate;
    for center in [false, true] {
        let t = RegisterStrip::new(96)
            .center_clock(center)
            .build()?
            .tile()?;
        let mut s = simulate(&t.build, 1000).unwrap();
        s.sim.discard_recording();
        let (x, y, z) = t.inputs["clk"][0];
        // Complement every input while the clock remains high. None
        // of these changes may reach Q until the next rising edge.
        for high in [false, true, false, true] {
            s.run_gt(4);
            s.use_block(x, y, z);
            s.run_gt(if center { 40 } else { 64 });
            for &(a, b, c) in &t.inputs["data"] {
                s.use_block(a, b, c);
            }
            s.run_gt(16);
            for &(a, b, c) in &t.outputs["q"] {
                assert_eq!(s.on(a, b, c), high);
            }
            s.use_block(x, y, z);
            s.run_gt(12);
            for &(a, b, c) in &t.outputs["q"] {
                assert_eq!(s.on(a, b, c), high);
            }
        }
    }
    Ok(())
}
