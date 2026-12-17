//! A physical clock source with one enable lever.
use super::{Point, Tile};
use crate::{
    pla::{repeater, DUST, LEVER_OFF},
    HdlError,
};

/// Autonomous redstone clock with equal high and low times. The comparator
/// subtracts a delayed copy of its own output from the enable signal. An
/// extra repeater isolates the oscillator from the load.
///
/// The first rising edge occurs four game ticks after switching on.
/// Switch off at a falling edge for a whole number of cycles. The lever
/// acts asynchronously, so disabling mid-pulse can truncate the pulse.
/// Leave the lever off for a full period to drain the feedback path
/// before restarting. A repeater into the comparator's west side can
/// also inhibit the oscillator while the lever remains on.
///
/// This is a physical source for a synchronous circuit's clock input.
/// Its timing comes from the redstone tick engine.
///
/// ```
/// use nucleation_hdl::Oscillator;
/// let clock = Oscillator::new(560).tile()?;
/// assert_eq!(clock.inputs["enable"], [(0, 0, 4)]);
/// assert_eq!(clock.outputs["clk"], [(0, 0, 0)]);
/// # Ok::<(), nucleation_hdl::HdlError>(())
/// ```
#[derive(Debug, Clone, Copy)]
pub struct Oscillator {
    period: u64,
}

impl Oscillator {
    /// Configure a period in game ticks. The two identical half cycles
    /// require a multiple of four, from 12 to 65,532 inclusive.
    pub fn new(period: u64) -> Self {
        Self { period }
    }

    /// Build a flat oscillator with one enable lever and one clock output.
    /// The output dust is at the origin and can drive a load to the north.
    pub fn tile(self) -> Result<Tile, HdlError> {
        if !(12..=65_532).contains(&self.period) || !self.period.is_multiple_of(4) {
            return Err(HdlError::Layout(
                "clock period must be a multiple of four in 12..=65532 game ticks".into(),
            ));
        }
        let mut tile = Tile::default();
        let mut on = |x: i32, z: i32, state: &str| {
            tile.build
                .cells
                .insert((x, -1, z), "minecraft:glass".into());
            tile.build.cells.insert((x, 0, z), state.into());
        };
        on(0, 0, DUST);
        on(0, 1, &repeater("south"));
        on(0, 2, DUST);
        on(
            0,
            3,
            "minecraft:comparator[facing=south,mode=subtract,powered=false]",
        );
        on(0, 4, LEVER_OFF);
        // A half cycle consists of one comparator delay and two opposing
        // tracks of repeaters. Each repeater contributes 1..=4 redstone
        // ticks. Both directions use the same path for rising and falling.
        let delay = self.period as u32 / 4 - 1;
        let width = delay.div_ceil(8);
        let slots = 2 * width;
        for i in 0..slots {
            let (x, z, from) = if i < width {
                (i + 1, 2, "west")
            } else {
                (slots - i, 3, "east")
            };
            let d = delay / slots + u32::from(i < delay % slots);
            on(
                x as i32,
                z,
                &repeater(from).replace("delay=1", &format!("delay={d}")),
            );
        }
        on(width as i32 + 1, 2, DUST);
        on(width as i32 + 1, 3, DUST);
        tile.inputs.insert("enable".into(), vec![(0, 0, 4)]);
        tile.outputs.insert("clk".into(), vec![(0, 0, 0)]);
        Ok(tile)
    }

    /// Replace a single off lever driving a dust contact immediately to
    /// its north. Preserve the contact and return the new enable lever.
    /// The oscillator extends east and south from the old lever.
    /// A failed placement leaves the original circuit intact.
    pub fn mount(self, chip: &mut Tile, input: &str, instance: &str) -> Result<Point, HdlError> {
        let Some(&[lever @ (x, y, z)]) = chip.inputs.get(input).map(Vec::as_slice) else {
            return Err(HdlError::Layout(format!(
                "expected one clock input at {input}"
            )));
        };
        let north = z
            .checked_sub(1)
            .ok_or_else(|| HdlError::Layout("clock coordinate overflow".into()))?;
        let out = (x, y, north);
        if chip.build.cells.get(&lever).map(String::as_str) != Some(LEVER_OFF)
            || !chip
                .build
                .cells
                .get(&out)
                .is_some_and(|s| s.starts_with("minecraft:redstone_wire["))
        {
            return Err(HdlError::Layout(format!(
                "expected off lever with dust to its north at {lever:?}"
            )));
        }
        let mut source = self.tile()?;
        // Reuse the contact and both existing supports. Let Tile::place
        // preflight all additional geometry before consuming the lever.
        for z in 0..=1 {
            source.build.cells.remove(&(0, -1, z));
            source.build.cells.remove(&(0, 0, z));
        }
        source.outputs.clear();
        chip.place(instance, &source, out)?;
        chip.build.cells.insert(lever, repeater("south"));
        chip.inputs.remove(input);
        chip.outputs.insert(format!("{instance}.clk"), vec![out]);
        Ok(chip.inputs[&format!("{instance}.enable")][0])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn period_and_placement() {
        for period in [0, 4, 8, 13, 342, 65_536, u64::MAX] {
            assert!(Oscillator::new(period).tile().is_err());
        }
        assert!(Oscillator::new(65_532).tile().is_ok());
        let mut chip = Tile::default();
        let clock = Oscillator::new(560);
        let lever = (10, 5, -1);
        let wire = (10, 5, -2);
        let obstacle = (12, 5, 1);
        chip.inputs.insert("clock".into(), vec![lever]);
        chip.build.cells.insert(lever, LEVER_OFF.into());
        chip.build.cells.insert(wire, DUST.into());
        for z in [-1, -2] {
            chip.build
                .cells
                .insert((10, 4, z), "minecraft:glass".into());
        }
        chip.build.cells.insert(obstacle, "minecraft:stone".into());
        let before = chip.build.cells.clone();
        assert!(clock.mount(&mut chip, "clock", "osc").is_err());
        assert_eq!(chip.build.cells, before);
        assert_eq!(chip.inputs["clock"], [lever]);
        assert!(chip.outputs.is_empty());
        chip.build.cells.remove(&obstacle);
        let enable = clock.mount(&mut chip, "clock", "osc").unwrap();
        assert_eq!(chip.inputs["osc.enable"], [enable]);
        assert_eq!(enable, (10, 5, 2));
        assert_eq!(chip.outputs["osc.clk"], [wire]);
        assert_eq!(chip.build.cells[&lever], repeater("south"));
        assert!(!chip.inputs.contains_key("clock"));
    }

    #[cfg(feature = "mc-tick")]
    #[test]
    fn start_stop_and_restart() {
        use crate::verify::simulate;

        // Include transitions across the two-track length boundaries.
        for period in (12..=80).step_by(4).chain([244, 340, 348, 360, 560, 1024]) {
            let tile = Oscillator::new(period).tile().unwrap();
            let mut s = simulate(&tile.build, 1000).unwrap();
            let (x, y, z) = tile.inputs["enable"][0];
            assert!(s.sim.is_quiescent());
            for _ in 0..2 {
                assert_eq!(s.power(0, 0, 0), 0);
                s.use_block(x, y, z);
                for t in 1..=4 + 2 * period + period / 2 {
                    s.run_gt(1);
                    let high = t >= 4 && (t - 4) % period < period / 2;
                    assert_eq!(
                        s.power(0, 0, 0),
                        if high { 15 } else { 0 },
                        "period {period} at tick {t}"
                    );
                }
                s.use_block(x, y, z);
                for _ in 0..period {
                    s.run_gt(1);
                    assert_eq!(s.power(0, 0, 0), 0);
                }
                assert!(s.sim.is_quiescent());
            }
        }
    }
}
