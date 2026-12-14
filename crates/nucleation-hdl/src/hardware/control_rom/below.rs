//! Return both ports of a folded table to the plane above it.
use super::{put, Build, HdlError, Tile, GLASS};
use crate::pla::{repeater, DUST, LEVER_OFF};

// The last address repeater can drive a straight descent of up to
// nine blocks before reaching the folded table. Keep the remaining
// turns in pairs so the final repeater always faces the table.
fn sections(drop: usize) -> Result<Vec<i32>, HdlError> {
    if drop != 12 && (!(20..=3072).contains(&drop) || !drop.is_multiple_of(4)) {
        return Err(HdlError::Layout(
            "folded table drop must be 12 or a multiple of 4 in 20..=3072".into(),
        ));
    }
    if drop == 12 {
        return Ok(vec![12]);
    }

    // The first spiral ends at Z=7, after 11 or 13 steps depending
    // on winding. The others return to their entry after at most 14
    // steps (15 dust). Remove complete turns to fit shorter drops.
    let pairs = (drop - 8).div_ceil(28);
    let mut heights = vec![14; 2 * pairs];
    heights[0] = if drop % 28 == 8 { 13 } else { 11 };
    let mut trim = (pairs * 28).saturating_sub(drop);
    for height in &mut heights[1..] {
        let cut = trim.min(8);
        *height -= cut as i32;
        trim -= cut;
    }
    Ok(heights)
}

pub(super) fn lower(rom: super::Hardware, drop: usize) -> Result<super::Hardware, HdlError> {
    let heights = sections(drop)?;
    let base = -(drop as i32);
    Ok(rom.map_tile(move |table| {
        let mut t = Tile::default();
        // Reflect the planes about the contact edge. Only the north and
        // south facing repeaters and wall torches change direction.
        for ((x, y, z), state) in table.build.cells {
            let block = if state.contains("facing=north") {
                state.replace("facing=north", "facing=south")
            } else if state.contains("facing=south") {
                state.replace("facing=south", "facing=north")
            } else {
                state
            };
            t.build.cells.insert((x, base + y, -3 - z), block);
        }
        for &(x, _, _) in &table.outputs["q"] {
            rise(&mut t.build, x, base)?;
            t.outputs.entry("q".into()).or_default().push((x, 0, 0));
        }
        for &(x, _, _) in &table.inputs["addr"] {
            descend(&mut t.build, x, base - 8, &heights)?;
            t.inputs.entry("addr".into()).or_default().push((x, -8, 5));
        }
        Ok(t)
    }))
}

fn line(b: &mut Build, x: i32, y: i32, z: i32, block: &str) -> Result<(), HdlError> {
    put(b, x, y - 1, z, GLASS)?;
    put(b, x, y, z, block)
}

// The folded plane's last repeater drives seven dust to the contact.
// Use its eight remaining positions to climb towards the first tower.
// A drop of twelve needs only the final tower, so feed it horizontally.
fn rise(b: &mut Build, x: i32, mut y: i32) -> Result<(), HdlError> {
    const TOP: i32 = -12;
    const STEP: i32 = 14;

    // Work backwards from the fixed upper flight to choose which side
    // to enter. Each intermediate flight crosses to the opposite tower.
    let climb = y < TOP;
    let start = if climb { y + 8 } else { y };
    let flights = (TOP - start + STEP - 1) / STEP;
    let mut side = 2 * (flights % 2);
    for dx in 1..=side {
        y += 1;
        line(b, x + dx, y, -3, DUST)?;
    }
    for z in -2..=3 {
        y += i32::from(climb);
        line(b, x + side, y, z, DUST)?;
    }
    // Entering on the near side leaves two steps in the first climb.
    if y < start {
        line(b, x, y + 1, 4, DUST)?;
        line(b, x, y + 2, 3, DUST)?;
        y += 2;
    }

    // One flat landing and up to 14 rises exhaust a repeater's reach.
    // Even heights bring each glass zigzag back to the diode at Z = 3.
    while y < TOP {
        let height = (TOP - y).min(STEP);
        let facing = if side == 0 { "west" } else { "east" };
        line(b, x + 1, y, 3, &repeater(facing))?;
        side = 2 - side;
        for j in 0..=height {
            line(b, x + side, y + j, 3 + j % 2, DUST)?;
        }
        y += height;
    }

    // Leave room for address wiring at Y = -8 approaching through
    // Z = 2. Turn back towards the output above the crossing.
    debug_assert_eq!(side, 0);
    line(b, x + 1, TOP, 3, &repeater("west"))?;
    line(b, x + 2, TOP, 3, DUST)?;
    for j in 1..=9 {
        line(b, x + 2, TOP + j, 5 - j % 2, DUST)?;
    }
    line(b, x + 2, -2, 3, DUST)?;
    line(b, x + 2, -1, 2, DUST)?;
    line(b, x + 1, 0, 2, DUST)?;
    line(b, x, 0, 2, DUST)?;
    line(b, x, 0, 1, &repeater("south"))?;
    line(b, x, 0, 0, DUST)
}

// The falling address needs solid treads. The input and output can
// use the same X column because only the low exit crosses under the rise.
fn tread(b: &mut Build, x: i32, y: i32, z: i32) -> Result<(), HdlError> {
    put(b, x, y - 1, z, "minecraft:light_gray_concrete")?;
    put(b, x, y, z, DUST)
}

fn descend(b: &mut Build, x: i32, bottom: i32, heights: &[i32]) -> Result<(), HdlError> {
    // Replace the folded input lever. The two dust behind this
    // contact also count towards the last repeater's reach.
    *b.cells
        .get_mut(&(x, bottom, -3))
        .expect("folded input contact") = DUST.into();
    let mut y = -8;
    line(b, x, y, 5, LEVER_OFF)?;

    let first = heights[0];
    let winding = if first == 11 {
        [(0, 6), (1, 6), (1, 7), (0, 7)]
    } else {
        [(0, 6), (0, 7), (1, 7), (1, 6)]
    };
    for j in 0..=first {
        let (dx, z) = winding[(j % 4) as usize];
        tread(b, x + dx, y - j, z)?;
    }
    y -= first;

    // Alternate spirals on opposite sides of a single repeater
    // column. Each lands on X before crossing back on Z=8.
    for (i, &height) in heights[1..].iter().enumerate() {
        let (z, facing) = if i % 2 == 0 {
            (9, "north")
        } else {
            (7, "south")
        };
        line(b, x, y, 8, &repeater(facing))?;
        tread(b, x, y, z)?;
        for j in 1..height {
            let (dx, dz) = [(2, 0), (1, 0), (1, 1), (2, 1)][(j % 4) as usize];
            tread(b, x + dx, y - j, z + dz * (8 - z))?;
        }
        y -= height;
        tread(b, x, y, z)?;
    }

    // Finish the descent on the way back to the table. Together
    // with the contact and two internal dust this uses at most 13.
    let launch = if heights.len() == 1 { 5 } else { 8 };
    line(b, x, y, launch, &repeater("south"))?;
    for z in (-2..launch).rev() {
        if y > bottom {
            tread(b, x, y, z)?;
            y -= 1;
        } else {
            line(b, x, y, z, DUST)?;
        }
    }
    debug_assert_eq!(y, bottom);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ControlRom;

    #[test]
    fn vertical_sections_fit_every_supported_drop() {
        for d in [0, 4, 8, 13, 16, 3076, usize::MAX] {
            assert!(sections(d).is_err());
        }
        for d in std::iter::once(12).chain((20..=3072).step_by(4)) {
            let pieces = sections(d).unwrap();
            let tail = d as i32 - pieces.iter().sum::<i32>();
            assert!((0..=9).contains(&tail));
            assert!(pieces.len() <= d.div_ceil(12));
            assert!(matches!(pieces[0], 11..=13));
            assert!(pieces[1..].iter().all(|&h| matches!(h, 6 | 10 | 14)));
        }
        let tile = ControlRom::new(2, vec![vec![false; 4]; 4])
            .unwrap()
            .folded_below(3, &[], 0, 32)
            .unwrap()
            .tile()
            .unwrap();
        assert_eq!(tile.inputs["addr"], [(-4, -8, 5), (-8, -8, 5)]);
        assert_eq!(tile.outputs["q"][3], (12, 0, 0));
    }

    #[cfg(feature = "mc-tick")]
    #[test]
    fn tower_turnaround_and_adjacent_wire_stay_independent() {
        use crate::verify::simulate;

        // One input and its identical output share the same column.
        // The 32-block drop formerly needed 258 blocks and 26 ticks.
        let mut tile = ControlRom::new(1, vec![vec![false], vec![true]])
            .unwrap()
            .folded_below(1, &[0], 0, 32)
            .unwrap()
            .tile()
            .unwrap();
        assert_eq!(tile.inputs["addr"], [(0, -8, 5)]);
        assert_eq!(tile.outputs["q"], [(0, 0, 0)]);
        assert!(tile.build.cells.len() <= 230);

        // A second line can approach the address level between columns.
        // At this height a tower on Z = 3 would short to the line.
        line(&mut tile.build, 2, -8, 1, LEVER_OFF).unwrap();
        line(&mut tile.build, 2, -8, 2, DUST).unwrap();
        let mut sim = simulate(&tile.build, 1000).unwrap();
        sim.sim.discard_recording();
        for adjacent in [false, true] {
            if adjacent {
                sim.use_block(2, -8, 1);
                assert!(sim.settle(100));
                assert!(!sim.on(0, 0, 0));
            }
            for expected in [true, false] {
                sim.use_block(0, -8, 5);
                sim.run_gt(4);
                assert_eq!(sim.on(0, -40, -3), expected);
                sim.run_gt(14);
                assert_eq!(sim.on(0, -32, -3), expected);
                sim.run_gt(6);
                assert_eq!(sim.on(0, 0, 0), expected);
                assert_eq!(sim.on(2, -8, 2), adjacent);
            }
        }
    }

    #[cfg(feature = "mc-tick")]
    #[test]
    fn signals_cross_on_shared_columns() {
        use crate::verify::simulate;
        // Both buses use the same four X columns. Change several bits
        // at once and test that every lane can turn off independently.
        let terms: Vec<_> = (0..4)
            .map(|i| {
                let mut input = vec![None; 4];
                input[i] = Some(false);
                let mut output = vec![false; 4];
                output[i] = true;
                (input, output)
            })
            .collect();
        for drop in [12, 20, 24, 28, 32, 36, 40, 44, 48, 52, 56, 60, 64, 76] {
            let tile = ControlRom::patterns(4, terms.clone())
                .unwrap()
                .folded_below(2, &[3, 2, 1, 0], 0, drop)
                .unwrap()
                .tile()
                .unwrap();
            let mut sim = simulate(&tile.build, 1000).unwrap();
            sim.sim.discard_recording();
            for step in 0..=16 {
                let addr = step * 11 % 16;
                for (bit, &(x, y, z)) in tile.inputs["addr"].iter().enumerate() {
                    if sim.powered(x, y, z).unwrap() != (addr >> bit & 1 != 0) {
                        sim.use_block(x, y, z);
                    }
                }
                assert!(sim.settle(1000));
                for (bit, &(x, y, z)) in tile.outputs["q"].iter().enumerate() {
                    assert_eq!(
                        sim.on(x, y, z),
                        addr >> bit & 1 == 0,
                        "drop {drop}, address {addr}, bit {bit}"
                    );
                }
            }
        }
    }
}
