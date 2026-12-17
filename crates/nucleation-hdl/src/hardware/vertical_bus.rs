//! Parallel, non-inverting redstone connections at two-block pitch.
use super::{Hardware, Point, Tile};
use crate::{
    components::Component,
    pla::{repeater, DUST, LEVER_OFF},
    Build, HdlError,
};

const GLASS: &str = "minecraft:glass";
const SOLID: &str = "minecraft:light_gray_concrete";

/// A pair of parallel towers per bit, connected by refresh repeaters.
///
/// Both directions implement `q = d`. For bit `i` replace the input lever
/// at (2i, 0, −2) with a repeater driving towards positive Z. Take the
/// output with a repeater on the negative Z side of the `q` contact.
/// All bits have equal delay. Delays below exclude external repeaters.
///
/// ```
/// use nucleation_hdl::VerticalBus;
/// let down = VerticalBus::falling(8, 32)?.tile()?;
/// assert_eq!(down.inputs["d"][3], (6, 0, -2));
/// assert_eq!(down.outputs["q"][3], (6, -32, -3));
/// # Ok::<(), nucleation_hdl::HdlError>(())
/// ```
pub struct VerticalBus;

impl VerticalBus {
    /// Ascend 2–3072 blocks on glass, with 1–256 lanes.
    /// Output bit `i` is at (2i, height, −2). At most seven blocks deep.
    /// Up to 11 blocks of rise use only dust. Each additional group of
    /// up to 28 blocks adds four game ticks.
    pub fn rising(width: usize, height: usize) -> Result<Hardware, HdlError> {
        if !(2..=3072).contains(&height) {
            return Err(HdlError::Unsupported(
                "vertical rise needs 2..=3072 blocks".into(),
            ));
        }
        bus(width, move |b, x| rise(b, x, height))
    }

    /// Descend 16–3072 blocks in multiples of four, with 1–256 lanes.
    /// Output bit `i` is at (2i, −height, −3). Five blocks deep.
    /// Drops through 32 blocks take four game ticks. Each additional
    /// group of up to 24 blocks adds four game ticks.
    pub fn falling(width: usize, height: usize) -> Result<Hardware, HdlError> {
        if !(16..=3072).contains(&height) || !height.is_multiple_of(4) {
            return Err(HdlError::Unsupported(
                "vertical drop needs a multiple of 4 in 16..=3072".into(),
            ));
        }
        bus(width, move |b, x| fall(b, x, height))
    }
}

fn bus(
    width: usize,
    lane: impl Fn(&mut Build, i32) -> Result<Point, HdlError> + Send + Sync + 'static,
) -> Result<Hardware, HdlError> {
    if !(1..=256).contains(&width) {
        return Err(HdlError::Unsupported(
            "vertical bus needs 1..=256 bits".into(),
        ));
    }
    let mut circuit = Component::new("vertical_bus")?;
    let d = circuit.input("d", width)?;
    circuit.output("q", &d)?;
    Hardware::new(circuit, move || {
        let mut tile = Tile::default();
        let mut inputs = Vec::with_capacity(width);
        let mut outputs = Vec::with_capacity(width);
        for bit in 0..width {
            let x = 2 * bit as i32;
            let input = (x, 0, -2);
            place(&mut tile.build, input, GLASS, LEVER_OFF)?;
            inputs.push(input);
            outputs.push(lane(&mut tile.build, x)?);
        }
        tile.inputs.insert("d".into(), inputs);
        tile.outputs.insert("q".into(), outputs);
        Ok(tile)
    })
}

fn place(b: &mut Build, (x, y, z): Point, support: &str, block: &str) -> Result<(), HdlError> {
    for (p, s) in [((x, y - 1, z), support), ((x, y, z), block)] {
        if b.cells.insert(p, s.into()).is_some() {
            return Err(HdlError::Layout(format!("vertical bus collision at {p:?}")));
        }
    }
    Ok(())
}

fn rise(b: &mut Build, x: i32, height: usize) -> Result<Point, HdlError> {
    place(b, (x, 0, -1), GLASS, DUST)?;
    // Move the odd step to the entrance. Each pair crosses Z=2
    // twice, keeping both contacts on the near side of the tile.
    let mut y = (height % 2) as i32;
    let even = height - height % 2;
    let pairs = even.saturating_sub(10).div_ceil(28);
    let mut flights = vec![14; 2 * pairs + 1];
    if pairs == 0 {
        flights[0] = even;
    } else {
        // Allow for the entrance dust and two exit dust. Shorten
        // the final climb first to preserve output signal strength.
        flights[0] = 13;
        flights[2 * pairs] = 11;
        let mut trim = 10 + 28 * pairs - even;
        for h in flights.iter_mut().rev() {
            let cut = trim.min(if *h == 14 { 10 } else { 8 });
            *h -= cut;
            trim -= cut;
        }
    }
    for (i, h) in flights.into_iter().enumerate() {
        if i > 0 {
            let facing = if i % 2 == 0 { "south" } else { "north" };
            place(b, (x, y, 2), GLASS, &repeater(facing))?;
        }
        for j in 0..=h as i32 {
            let z = if i == 0 {
                j % 2
            } else if i % 2 == 1 {
                3 + j % 2
            } else {
                1 - j % 2
            };
            place(b, (x, y + j, z), GLASS, DUST)?;
        }
        y += h as i32;
    }
    debug_assert_eq!(y, height as i32);
    place(b, (x, y, -1), GLASS, DUST)?;
    place(b, (x, y, -2), GLASS, DUST)?;
    Ok((x, y, -2))
}

fn fall(b: &mut Build, x: i32, height: usize) -> Result<Point, HdlError> {
    place(b, (x, 0, -1), SOLID, DUST)?;
    // A solid stair transmits down as well as up. Adjacent spirals
    // must therefore keep their touching edges two levels apart.
    // Reverse every other winding and start it one block lower.
    let early = x % 4 == 0;
    let winding = if early {
        [(0, 0), (1, 0), (1, 1), (0, 1)]
    } else {
        [(0, 0), (0, 1), (1, 1), (1, 0)]
    };
    let mut y = -i32::from(early);
    let pairs = (height - 8).div_ceil(24);
    let mut trim = 8 + 24 * pairs - height;
    for i in 0..=2 * pairs {
        if i > 0 {
            let facing = if i % 2 == 1 { "south" } else { "north" };
            place(b, (x, y, -1), GLASS, &repeater(facing))?;
        }
        // Each spiral makes complete turns. Remove up to two from
        // each of the first flights until the drop fits.
        let steps = if i == 2 * pairs {
            if early {
                4
            } else {
                8
            }
        } else {
            let cut = trim.min(8);
            trim -= cut;
            12 - cut
        };
        for j in 0..=steps {
            let (dx, dz) = winding[j % 4];
            let z = if i % 2 == 1 { -2 - dz } else { dz };
            place(b, (x + dx, y - j as i32, z), SOLID, DUST)?;
        }
        y -= steps as i32;
    }
    // The staggered lane trades its last turn for the entrance
    // step and three steps down the exit to align all outputs.
    for j in 1..=3 {
        y -= i32::from(early);
        place(b, (x, y, -j), if early { SOLID } else { GLASS }, DUST)?;
    }
    debug_assert_eq!(y, -(height as i32));
    Ok((x, y, -3))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dimensions_and_bit_order() -> Result<(), HdlError> {
        for width in [0, 257, usize::MAX] {
            assert!(VerticalBus::rising(width, 32).is_err());
            assert!(VerticalBus::falling(width, 32).is_err());
        }
        for height in [0, 1, 3073, usize::MAX] {
            assert!(VerticalBus::rising(1, height).is_err());
            assert!(VerticalBus::falling(1, height).is_err());
        }
        for height in [12, 15, 17, 30] {
            assert!(VerticalBus::falling(1, height).is_err());
        }
        let rise = VerticalBus::rising(8, 32)?;
        let fall = VerticalBus::falling(8, 32)?;
        for hw in [&rise, &fall] {
            let mut model = hw.simulator()?;
            model.drive("d", 0xa7)?;
            assert_eq!(model.read("q")?, 0xa7);
        }
        let up = rise.tile()?;
        let down = fall.tile()?;
        assert_eq!(up.build.bounds(), ((0, -1, -2), (14, 32, 4)));
        assert_eq!(down.build.bounds(), ((0, -33, -3), (15, 0, 1)));
        assert!(up.build.cells.len() <= 656);
        assert!(down.build.cells.len() <= 640);
        for bit in 0..8 {
            let x = 2 * bit as i32;
            assert_eq!(up.inputs["d"][bit], (x, 0, -2));
            assert_eq!(down.inputs["d"][bit], (x, 0, -2));
            assert_eq!(up.outputs["q"][bit], (x, 32, -2));
            assert_eq!(down.outputs["q"][bit], (x, -32, -3));
        }
        Ok(())
    }

    #[cfg(feature = "mc-tick")]
    #[test]
    fn adjacent_lanes_switch_together_without_crosstalk() -> Result<(), HdlError> {
        use crate::verify::simulate;
        // Exercise the contacts in circuit, with a repeater at each
        // end. Check every game tick, including lanes that hold steady.
        for (hw, delay) in [
            (VerticalBus::rising(4, 2)?, 0),
            (VerticalBus::rising(4, 11)?, 0),
            (VerticalBus::rising(4, 12)?, 4),
            (VerticalBus::rising(4, 32)?, 4),
            (VerticalBus::rising(4, 39)?, 4),
            (VerticalBus::rising(4, 40)?, 8),
            (VerticalBus::falling(4, 16)?, 4),
            (VerticalBus::falling(4, 24)?, 4),
            (VerticalBus::falling(4, 32)?, 4),
            (VerticalBus::falling(4, 36)?, 8),
            (VerticalBus::falling(4, 56)?, 8),
        ] {
            let mut t = hw.tile()?;
            for &(x, y, z) in &t.inputs["d"] {
                t.build.cells.insert((x, y, z), repeater("north"));
                place(&mut t.build, (x, y, z - 1), GLASS, LEVER_OFF)?;
            }
            for &(x, y, z) in &t.outputs["q"] {
                place(&mut t.build, (x, y, z - 1), GLASS, &repeater("south"))?;
                place(&mut t.build, (x, y, z - 2), GLASS, DUST)?;
            }
            let mut s = simulate(&t.build, 100).unwrap();
            s.sim.discard_recording();
            let mut prev = 0;
            for step in 1..=16 {
                let next = step * 7 % 16;
                for (i, &(x, y, z)) in t.inputs["d"].iter().enumerate() {
                    if (prev ^ next) >> i & 1 != 0 {
                        s.use_block(x, y, z - 1);
                    }
                }
                for tick in 1..=delay + 6 {
                    s.run_gt(1);
                    let expected = if tick < delay + 4 { prev } else { next };
                    for (i, &(x, y, z)) in t.outputs["q"].iter().enumerate() {
                        assert_eq!(
                            s.on(x, y, z - 2),
                            expected >> i & 1 != 0,
                            "{prev}->{next}, tick {tick}, lane {i}, y={y}"
                        );
                    }
                }
                prev = next;
            }
        }
        Ok(())
    }
}
