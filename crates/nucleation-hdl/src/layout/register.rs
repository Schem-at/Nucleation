//! A cut in the combinational graph. Each register is independently
//! placeable and its clock tap can compensate unequal tree depths.
use super::{offset, place::Cell, put, Build, HdlError, Point};
use crate::{
    pla::{repeater, DUST},
    seq,
};
use std::collections::HashMap;

pub(super) const CLOCK: &str = ":clk";
const TRIM: i32 = 6;

/// The balanced tap is downstream of the trim repeaters. From there,
/// the inverter, slave lock and data repeater each take two game ticks.
const TAP_TO_Q_GT: u32 = 6;

/// Retain the lock pair, inverter and programmed initial state.
/// The PLA's clock spine and flyover are replaced by local lattice ports.
/// Relative to the D contact these are D (0,0,0), CLK (0,0,6) and Q (9,0,0).
pub(super) fn register(vid: String, init: u8) -> Result<Cell, HdlError> {
    let mut b = Build::default();
    for ((x, y, z), block, label) in seq::dff_cells(init) {
        if x == 0 || x > 7 || z < 0 || y > 1 {
            continue;
        }
        // Move the slave and its side lock directly in front of the
        // inverse-clock torch. Extend the master dust into the vacated
        // position. The slave now drives Q through a solid block in
        // place of the PLA buffer. Leave the original PLA cell intact.
        let (x, block, label) = match (x, y, z) {
            (4, _, 2) => continue,
            (4, _, 0 | 1) => (5, block, label),
            (5, 0, 0) => (4, block, None),
            (5, 1, 0) => (4, DUST.to_owned(), Some("m")),
            (6, 1, 0) => (6, "minecraft:red_concrete".to_owned(), None),
            _ => (x, block, label),
        };
        let p = (x - 3, y, z);
        put(&mut b, p, &block)?;
        if let Some(net) = label {
            b.labels.insert(p, net.to_owned());
        }
    }
    for (x, z) in [(8, 0), (7, 5)].into_iter().chain((1..=7).map(|x| (x, 6))) {
        let p = (x - 3, 1, z);
        put(&mut b, (p.0, 0, z), "minecraft:gray_concrete")?;
        put(&mut b, p, DUST)?;
        b.labels.insert(p, if z == 0 { "q" } else { "clk" }.into());
    }
    Ok(Cell {
        vid,
        ins: Vec::new(),
        b,
        halves: None,
        pitch: 2,
        strength: 13,
        gate_gt: TAP_TO_Q_GT,
        output: (2, 0, 0),
        span: (3, 0, 2),
    })
}

/// Local write enable. CLOCK, write data and enable sit at
/// (-3,1,0), (-3,1,3) and (-3,1,6). The balanced clock tap and slave
/// timing are identical to the standalone register. The selector drives
/// the master directly at (1,1,6), and Q returns along the far edge
/// through one isolating repeater into the selector's hold input.
pub(super) const ENABLED_D: Point = (1, 1, 6);
pub(super) const SELECT_GT: u32 = 4;

pub(super) fn enabled(vid: String, init: u8, active_low: bool) -> Result<Cell, HdlError> {
    let mut cell = register(vid, init)?;
    let mut b = Build::default();
    let mirror = super::orient::Frame {
        origin: (0, 0, 0),
        forward: (1, 0, 0),
        side: (0, 0, -1),
    };
    // Copy only the coupled master, slave and locks. The master data
    // lead, output block and Q buffer are unnecessary at this pitch.
    for (p @ (x, y, z), block) in cell.b.cells {
        if !(-1..=3).contains(&x) || z > 4 || (x == 3 && z == 0) {
            continue;
        }
        let q = (x + 3, y, 6 - z);
        put(&mut b, q, &mirror.state(&block))?;
        if let Some(label) = cell.b.labels.remove(&p) {
            b.labels.insert(q, label);
        }
    }
    for ((x, y, z), state) in super::place::selector_body()?.cells {
        if (x < 0 && z == 0) || (x == 2 && z == 3) {
            continue;
        }
        put(&mut b, (x, y, 9 - z), &mirror.state(&state))?;
    }
    // Swapping the select repeater and inverter negates enable
    // without adding another gate or changing either data path.
    if active_low {
        b.cells.remove(&(-1, 0, 7));
        b.cells.insert((-1, 0, 5), "minecraft:gray_concrete".into());
        b.cells.insert((-1, 1, 5), repeater("south"));
        b.cells.insert(
            (-1, 1, 7),
            "minecraft:redstone_wall_torch[facing=south,lit=true]".into(),
        );
    }
    let mut line = |x, z, label: &str, state: &str| -> Result<(), HdlError> {
        put(&mut b, (x, 0, z), "minecraft:gray_concrete")?;
        put(&mut b, (x, 1, z), state)?;
        if state == DUST {
            b.labels.insert((x, 1, z), label.into());
        }
        Ok(())
    };
    for x in -2..=4 {
        line(x, 0, "clk", DUST)?;
    }
    line(4, 1, "clk", DUST)?;
    for z in 7..=9 {
        line(6, z, "q", DUST)?;
    }
    for x in 2..=5 {
        line(x, 9, "q", DUST)?;
    }
    line(1, 9, "q", &repeater("east"))?;
    cell.b = b;
    cell.strength = 15;
    cell.pitch = 1;
    cell.span = (3, 0, 3);
    cell.output = (2, 0, 2);
    Ok(cell)
}

/// Each tap starts with an isolating repeater. Increase its delay, then
/// substitute additional repeaters for dust on the reserved straight run.
/// One redstone tick is two game ticks. Refuse any residual clock skew.
pub(super) fn balance(
    grid: super::Grid,
    b: &mut Build,
    arrivals: &HashMap<Point, u32>,
    sinks: &[(Point, super::orient::Frame)],
) -> Result<u32, HdlError> {
    let max = sinks.iter().map(|(p, _)| arrivals[p]).max().unwrap_or(0);
    for (p, frame) in sinks {
        let mut rt = max - arrivals[p] + 1;
        for dx in 1..=TRIM {
            let pos = offset(grid.at(*p), frame.along((dx, 0, 0)));
            let delay = rt.min(4);
            if delay == 0 {
                break;
            }
            let state = b
                .cells
                .get_mut(&pos)
                .ok_or_else(|| HdlError::Layout("missing clock trim run".into()))?;
            if state != DUST {
                return Err(HdlError::Layout("obstructed clock trim run".into()));
            }
            *state = frame
                .state(&repeater("west"))
                .replace("delay=1", &format!("delay={delay}"));
            b.labels.remove(&pos);
            rt -= delay;
        }
        if rt != 0 {
            return Err(HdlError::Layout("clock skew exceeds available trim".into()));
        }
    }
    Ok((max + 2) * 2)
}

#[cfg(all(test, feature = "mc-tick"))]
mod tests {
    use super::*;
    use crate::verify::simulate;
    #[test]
    fn slave_holds_until_capture_and_tracks_clock_trim() {
        for init in [0, 1] {
            for level in [2, 15] {
                for trim in 1u32..=4 {
                    let left = -3 - (15 - level);
                    let mut b = register("local".into(), init).unwrap().b;
                    for z in [0, 6] {
                        put(
                            &mut b,
                            (left - 2, 1, z),
                            "minecraft:lever[face=wall,facing=west,powered=false]",
                        )
                        .unwrap();
                        put(&mut b, (left - 1, 1, z), "minecraft:orange_concrete").unwrap();
                        for x in left..=-3 {
                            put(&mut b, (x, 0, z), "minecraft:orange_concrete").unwrap();
                            put(&mut b, (x, 1, z), DUST).unwrap();
                        }
                    }
                    b.cells.insert(
                        (-2, 1, 6),
                        repeater("west").replace("delay=1", &format!("delay={trim}")),
                    );
                    put(&mut b, (6, 0, 0), "minecraft:stone").unwrap();
                    put(&mut b, (6, 1, 0), DUST).unwrap();
                    let mut sim = simulate(&b, 1000).unwrap();
                    sim.sim.discard_recording();
                    assert_eq!(sim.power(6, 1, 0), 13 * init as i32);
                    let mut old = init as i32;
                    let mut d = 0;
                    for i in 1..=64 {
                        let next = ((i >> 1) ^ i ^ (i >> 3)) & 1;
                        if next != d {
                            sim.use_block(left - 2, 1, 0);
                            d = next;
                        }
                        sim.run_gt(6);
                        assert_eq!(sim.power(6, 1, 0), 13 * old);
                        sim.use_block(left - 2, 1, 6);
                        for gt in 1..=28 {
                            sim.run_gt(1);
                            if gt == 14 {
                                sim.use_block(left - 2, 1, 6);
                            }
                            let expected = if gt < 2 * trim + TAP_TO_Q_GT {
                                old
                            } else {
                                next
                            };
                            assert_eq!(
                                sim.power(6, 1, 0),
                                13 * expected,
                                "init={init} level={level} trim={trim} gt={gt} cycle={i}"
                            );
                        }
                        old = next;
                    }
                }
            }
        }
    }
    #[test]
    fn enabled_register_stores_only_selected_writes() {
        for init in [0, 1] {
            for level in [2, 15] {
                let left = -3 - (15 - level);
                let mut b = Build::default();
                for y in [0, 2] {
                    let cell = enabled("local".into(), init, false).unwrap();
                    for (p, s) in cell.b.cells {
                        put(&mut b, offset(p, (0, y, 0)), &s).unwrap();
                    }
                    for z in [0, 3, 6] {
                        put(
                            &mut b,
                            (left - 2, y + 1, z),
                            "minecraft:lever[face=wall,facing=west,powered=false]",
                        )
                        .unwrap();
                        put(&mut b, (left - 1, y + 1, z), "minecraft:orange_concrete").unwrap();
                        for x in left..=-3 {
                            put(&mut b, (x, y, z), "minecraft:orange_concrete").unwrap();
                            put(&mut b, (x, y + 1, z), DUST).unwrap();
                        }
                    }
                    b.cells.insert((-2, y + 1, 0), repeater("west"));
                    put(&mut b, (6, y, 6), "minecraft:stone").unwrap();
                    put(&mut b, (6, y + 1, 6), DUST).unwrap();
                }
                let mut sim = simulate(&b, 1000).unwrap();
                sim.sim.discard_recording();
                let mut held = [init as i32; 2];
                let mut prev = 0;
                for n in 0..=128 {
                    let pins = (n ^ (n >> 1) ^ (n >> 3)) & 15;
                    for i in 0..4 {
                        if (prev ^ pins) & (1 << i) != 0 {
                            sim.use_block(left - 2, 1 + 2 * (i / 2), 3 + 3 * (i % 2));
                        }
                    }
                    prev = pins;
                    sim.run_gt(SELECT_GT as u64);
                    for (row, old) in held.iter_mut().enumerate() {
                        let y = 1 + 2 * row as i32;
                        let data = (pins >> (2 * row)) & 1;
                        let next = if pins & (2 << (2 * row)) == 0 {
                            *old
                        } else {
                            data
                        };
                        assert_eq!(
                            sim.power(6, y, 6),
                            15 * *old,
                            "preset init={init} level={level} {pins:b} row={row} n={n}"
                        );
                        assert_eq!(
                            sim.power(1, y, 6) > 0,
                            next != 0,
                            "input init={init} level={level} {pins:b} row={row} n={n}"
                        );
                        sim.use_block(left - 2, y, 0);
                        for gt in 1..=16 {
                            sim.run_gt(1);
                            if gt == 8 {
                                sim.use_block(left - 2, y, 0);
                            }
                            let expected = if gt < 2 + TAP_TO_Q_GT { *old } else { next };
                            assert_eq!(
                                sim.power(6, y, 6),
                                15 * expected,
                                "output init={init} level={level} pins={pins:b} row={row} n={n} gt={gt}"
                            );
                        }
                        *old = next;
                    }
                }
            }
        }
    }
}
