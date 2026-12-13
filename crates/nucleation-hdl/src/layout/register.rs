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

/// Retain the proven lock pair, inverter, data buffer and initial state.
/// The PLA's clock spine and flyover are replaced by local lattice ports.
/// Relative to the D contact these are D (0,0,0), CLK (0,0,6) and Q (9,0,0).
pub(super) fn register(vid: String, init: u8) -> Result<Cell, HdlError> {
    let mut b = Build::default();
    for ((x, y, z), block, label) in seq::dff_cells(init) {
        if x == 0 || x > 7 || z < 0 || y > 1 {
            continue;
        }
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
        pitch: 2,
        strength: 13,
        gate_gt: seq::DFF_CLK_TO_Q_GT,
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
