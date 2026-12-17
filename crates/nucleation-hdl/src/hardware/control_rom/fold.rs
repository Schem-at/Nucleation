//! Feed a stack of sparse control planes from their common north edge.
use super::{put, sheet, track, ControlRom, Feed, Hardware, HdlError, Product, Tile, GLASS};
use crate::pla::{repeater, DUST, LEVER_OFF};

mod order;

pub(super) fn build(
    rom: ControlRom,
    layers: usize,
    columns: &[i32],
    fixed: usize,
) -> Result<Hardware, HdlError> {
    let table = rom.table;
    if !(1..=256).contains(&layers) || (!columns.is_empty() && columns.len() != table.bits) {
        return Err(HdlError::Layout(
            "folded ROM needs 1–256 layers and one column per input or an empty slice".into(),
        ));
    }
    let mut pins = Vec::with_capacity(table.bits);
    for i in 0..table.bits {
        let col = columns.get(i).copied().unwrap_or(-(i as i32) - 1);
        if !(-64..=127).contains(&col) || pins.contains(&(4 * col)) {
            return Err(HdlError::Layout(
                "folded ROM input columns must be distinct in −64..=127".into(),
            ));
        }
        pins.push(col * 4);
    }
    let mut rows = table.rows.clone();
    for (condition, word) in &rows {
        let mut outputs = word.iter().enumerate().filter(|(_, b)| **b);
        let first = outputs.next().unwrap().0;
        if outputs.next().is_some()
            && condition
                .iter()
                .zip(&pins)
                .any(|(v, &x)| v.is_some() && x >= 4 * first as i32)
        {
            return Err(HdlError::Layout(
                "a multi-output row requires all tests to the left of its first tap".into(),
            ));
        }
    }
    order::compact(&mut rows, layers, fixed, &pins);
    let mut hardware = rom.hardware;
    hardware.generate = Box::new(move || stack(&pins, table.width, &rows, layers));
    Ok(hardware)
}

pub(super) const PITCH: i32 = 12;
pub(super) const FRONT: i32 = 10;

// Horizontal offsets along the twelve-step descending path.
pub(super) const STAIRS: [(i32, i32); 12] = [
    (1, 0),
    (1, 1),
    (2, 1),
    (2, 2),
    (1, 2),
    (1, 3),
    (2, 3),
    (2, 2),
    (2, 1),
    (1, 1),
    (1, 2),
    (1, 3),
];

pub(super) fn stack(
    pins: &[i32],
    width: usize,
    rows: &[Product],
    layers: usize,
) -> Result<Tile, HdlError> {
    let mut t = Tile::default();
    let b = &mut t.build;
    let mut tops = vec![0; width];
    let mut feeds = vec![0; pins.len()];
    let depth = rows.len().max(1).div_ceil(layers);
    for (n, deck) in rows.chunks(depth).enumerate() {
        let y = PITCH * n as i32;
        let plane = sheet(width, deck, pins, Feed::Stack)?;
        for ((x, h, z), state) in plane.build.cells {
            put(b, x, h + y, z + FRONT, &state)?;
        }
        for (tests, outputs) in deck {
            for (top, test) in feeds.iter_mut().zip(tests) {
                if test.is_some() {
                    *top = y;
                }
            }
            for (top, &active) in tops.iter_mut().zip(outputs) {
                if active {
                    *top = y;
                }
            }
        }
    }
    let north = repeater("south");
    let south = repeater("north");
    // Ascend on glass between output columns. One repeater launches
    // 15 dust including the two turns at the next level. Stop at the
    // highest plane that tests this bit.
    for (&x, last) in pins.iter().zip(feeds) {
        track(b, x, -8, 0, LEVER_OFF)?;
        t.inputs.entry("addr".into()).or_default().push((x, -8, 0));
        track(b, x, -8, 1, DUST)?;
        for k in (0..=last).step_by(PITCH as usize) {
            let y = k - 8;
            track(b, x, y, 2, DUST)?;
            track(b, x, y, 3, &south)?;
            track(b, x, y, 4, DUST)?;
            if b.cells.contains_key(&(x, y, FRONT + 1)) {
                for z in 5..=FRONT {
                    track(b, x, y, z, DUST)?;
                }
            }
            if k == last {
                continue;
            }
            for j in 1..=PITCH {
                let (a, z) = match j {
                    1 => (x + 1, 4),
                    2..=10 => (x + 2, 4 + j % 2),
                    11 => (x + 2, 3),
                    _ => (x + 2, 2),
                };
                put(b, a, y + j - 1, z, GLASS)?;
                put(b, a, y + j, z, DUST)?;
            }
            track(b, x + 1, y + PITCH, 2, DUST)?;
        }
    }

    // Descend on solid treads. Steps 7–9 stay two columns away
    // from the crossing address line at Y−8. Each plane's output
    // repeater isolates it from the OR of the higher planes.
    for (i, last) in tops.into_iter().enumerate() {
        let x = 4 * i as i32;
        t.outputs.entry("q".into()).or_default().push((x, 0, 0));
        for z in 0..6 {
            track(b, x, 0, z, DUST)?;
        }
        for y in (0..=last).step_by(PITCH as usize) {
            track(b, x, y, 9, DUST)?;
            track(b, x, y, 8, DUST)?;
            track(b, x, y, 7, &north)?;
            track(b, x, y, 6, DUST)?;
            if y == 0 {
                continue;
            }
            for (step, (dx, z)) in STAIRS.into_iter().enumerate() {
                track(b, x + dx, y - 1 - step as i32, 6 + z, DUST)?;
            }
        }
    }
    Ok(t)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table() -> ControlRom {
        ControlRom::new(2, vec![vec![true, false], vec![true, true]]).unwrap()
    }

    #[test]
    fn checks_crossing_rules_before_placement() {
        assert!(table().folded(0, &[], 0).is_err());
        assert!(table().folded(2, &[0], 0).is_err());
        assert!(table().folded(2, &[-1, -1], 0).is_err());
        assert!(table().folded(2, &[-1, i32::MAX], 0).is_err());
        assert!(table().folded(2, &[-1, 0], 0).is_err());
        assert!(table().folded(2, &[], 2).unwrap().tile().is_ok());
        assert!(ControlRom::new(2, vec![vec![false; 3]])
            .unwrap()
            .folded(3, &[1, 2], 0)
            .unwrap()
            .tile()
            .is_ok());
    }

    #[test]
    fn compaction_preserves_fixed_terms_and_reduces_wiring() {
        let words = (0..40)
            .map(|i| (0..16).map(|bit| bit == i % 16 || bit == i % 4).collect())
            .collect();
        let rom = ControlRom::new(6, words).unwrap();
        let before = rom.table.rows.clone();
        let mut after = before.clone();
        let pins = [-4, -8, -12, -16, -20, -24];
        order::compact(&mut after, 5, 3, &pins);
        assert_eq!(&before[..3], &after[..3]);
        let original = stack(&pins, 16, &before, 5).unwrap();
        let compact = stack(&pins, 16, &after, 5).unwrap();
        assert!(compact.build.cells.len() < original.build.cells.len());
        let mut again = before.clone();
        order::compact(&mut again, 5, 3, &pins);
        assert_eq!(again, after);
        after.sort();
        again = before;
        again.sort();
        assert_eq!(again, after);
    }

    #[test]
    #[cfg(feature = "mc-tick")]
    fn crossing_address_and_output_stairs_are_independent() {
        use crate::verify::simulate;
        // Force every input to run underneath a descending output of
        // the same column. Cycle single and simultaneous transitions.
        let words: Vec<Vec<_>> = (0..64)
            .map(|a| (0..6).map(|bit| bit == a % 6).collect())
            .collect();
        for layers in [2, 5] {
            let hw = ControlRom::new(6, words.clone())
                .unwrap()
                .folded(layers, &[5, 4, 3, 2, 1, 0], 0)
                .unwrap();
            let tile = hw.tile().unwrap();
            let mut sim = simulate(&tile.build, 1000).unwrap();
            sim.sim.discard_recording();
            for i in 0..64 {
                let addr = (i * 37) % 64;
                for (b, &(x, y, z)) in tile.inputs["addr"].iter().enumerate() {
                    if sim.powered(x, y, z).unwrap() != (addr >> b & 1 != 0) {
                        sim.use_block(x, y, z);
                    }
                }
                assert!(sim.settle(1000));
                for (b, &(x, y, z)) in tile.outputs["q"].iter().enumerate() {
                    assert_eq!(
                        sim.on(x, y, z),
                        words[addr][b],
                        "layers {layers}, addr {addr}, bit {b}"
                    );
                }
            }
        }
    }
}
