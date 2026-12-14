//! Return both ports of a folded table to the plane above it.
use super::{fold, put, Build, HdlError, Tile, GLASS};
use crate::pla::{repeater, DUST, LEVER_OFF};

// The last section must be twelve blocks high. Otherwise the output
// landing at Y = -8 touches an input lever in the same column. Earlier
// sections can be eight or twelve blocks high.
fn sections(drop: usize) -> Result<Vec<i32>, HdlError> {
    if drop != 12 && (!(20..=3072).contains(&drop) || !drop.is_multiple_of(4)) {
        return Err(HdlError::Layout(
            "folded table drop must be 12 or a multiple of 4 in 20..=3072".into(),
        ));
    }
    // Pack the span with the fewest sections. Exchange a twelve
    // for two eights when a four-block remainder would be left over.
    let short = match drop % 12 {
        0 => 0,
        8 => 1,
        _ => 2,
    };
    let mut heights = vec![8; short];
    heights.extend(std::iter::repeat_n(12, (drop - short * 8) / 12));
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
            rise(&mut t.build, x, base, &heights)?;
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

// Rise on glass. Each repeater drives at most 15 dust, including
// both turns. Two spare columns carry the zigzag past the upper inputs.
fn rise(b: &mut Build, x: i32, mut y: i32, heights: &[i32]) -> Result<(), HdlError> {
    let south = repeater("north");
    for z in -2..=0 {
        line(b, x, y, z, DUST)?;
    }
    line(b, x, y, 1, &south)?;
    for &height in heights {
        line(b, x, y, 2, DUST)?;
        line(b, x, y, 3, &south)?;
        line(b, x, y, 4, DUST)?;
        line(b, x + 1, y + 1, 4, DUST)?;
        for j in 2..=height - 2 {
            line(b, x + 2, y + j, 4 + j % 2, DUST)?;
        }
        y += height;
        line(b, x + 2, y - 1, 3, DUST)?;
        line(b, x + 2, y, 2, DUST)?;
        line(b, x + 1, y, 2, DUST)?;
    }
    line(b, x, y, 2, DUST)?;
    line(b, x, y, 1, &repeater("south"))?;
    line(b, x, y, 0, DUST)
}

// The falling address needs solid treads. The input and output can
// use the same X column because all descending steps stay at Z >= 7.
fn tread(b: &mut Build, x: i32, y: i32, z: i32) -> Result<(), HdlError> {
    put(b, x, y - 1, z, "minecraft:light_gray_concrete")?;
    put(b, x, y, z, DUST)
}

fn descend(b: &mut Build, x: i32, bottom: i32, heights: &[i32]) -> Result<(), HdlError> {
    let north = repeater("south");
    let slot = b
        .cells
        .get_mut(&(x, bottom, -3))
        .expect("folded input contact");
    *slot = north.clone();
    for z in -2..=6 {
        line(b, x, bottom, z, DUST)?;
    }
    let mut y = bottom;
    for &height in heights {
        tread(b, x, y, 7)?;
        line(b, x, y, 8, &north)?;
        line(b, x, y, 9, DUST)?;
        line(b, x, y, 10, DUST)?;
        y += height;
        let steps: &[(i32, i32)] = if height == 8 {
            &[
                (1, 0),
                (2, 0),
                (2, 1),
                (1, 1),
                (1, 2),
                (2, 2),
                (2, 3),
                (1, 3),
            ]
        } else {
            &fold::STAIRS
        };
        for (j, &(dx, dz)) in steps.iter().enumerate() {
            tread(b, x + dx, y - 1 - j as i32, 7 + dz)?;
        }
    }
    tread(b, x, y, 7)?;
    line(b, x, y, 6, DUST)?;
    line(b, x, y, 5, LEVER_OFF)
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
            assert_eq!(pieces.iter().sum::<i32>(), d as i32);
            assert_eq!(pieces.len(), d.div_ceil(12));
            assert_eq!(pieces.last(), Some(&12));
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
        for drop in [12, 20, 24, 28, 32, 36, 56] {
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
