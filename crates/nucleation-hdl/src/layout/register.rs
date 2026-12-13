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

/// Each tap starts with an isolating repeater. Increase its delay, then
/// substitute additional repeaters for dust on the reserved straight run.
/// One redstone tick is two game ticks. Refuse any residual clock skew.
pub(super) fn balance(
    grid: super::Grid,
    b: &mut Build,
    arrivals: &HashMap<Point, u32>,
    sinks: &[Point],
) -> Result<u32, HdlError> {
    let max = sinks.iter().map(|p| arrivals[p]).max().unwrap_or(0);
    for p in sinks {
        let mut rt = max - arrivals[p] + 1;
        for dx in 1..=TRIM {
            let pos = offset(grid.at(*p), (dx, 0, 0));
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
            *state = repeater("west").replace("delay=1", &format!("delay={delay}"));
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
}
