//! Compact selectors and latches for stacked buses, each a tile of its own.
//!
//! ```text
//!        a     b            Every source passes a comparator on its way to the trunk. The tower
//!        ▼     ▼            beside it forces it to 0 while the source is not wanted. Sources come
//!     ───┴─────┴──[latch]─► from both sides, so four of them need a trunk no longer than two.
//!        ▲     ▲
//!        c     d
//! ```

use std::ops::Range;

use crate::assembly::Assembly;
use crate::contract::{BuiltTile, EAST, NORTH, P3, SOUTH, WEST};
use crate::lsu::{invert_if, stack};
use crate::wall::{Wall, Walls};

/// Level of bit 0.
const L: i32 = 2;
/// Between two sources on the same side: a lane, its taps and its staircase.
const PITCH: i32 = 7;

/// From a source's pin to the trunk: repeater, comparator, dust and the repeater that joins.
const REACH: i32 = 4;

/// A source and whether its control lets it through while high, or stops it.
pub type Source = (&'static str, Control);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Control {
    Pass,
    Kill,
    /// Always connected. The source is 0 by itself while it is not wanted.
    Open,
}

fn tile(
    asm: Assembly,
    bits: &Range<i32>,
    ports: &[(&str, P3)],
    out: P3,
) -> Result<Assembly, String> {
    let mut asm = asm;
    for &(name, at) in ports {
        asm.tile
            .inputs
            .insert(name.to_string(), stack(at, bits.clone()));
    }
    asm.tile
        .outputs
        .insert("out".into(), stack(out, bits.clone()));
    Ok(asm)
}

/// `out` = the source whose control is on. At most two sources to a side; `latch` names the enable
/// of a latch behind the trunk. The control of source `a` is the input `a.on`.
///
/// The latency is that of the data; a control takes [`crate::wall::INVERTED_GT`] more at most.
pub fn select(
    name: &str,
    bits: Range<i32>,
    sources: &[Source],
    latch: Option<&str>,
) -> Result<BuiltTile, String> {
    assert!((1..=4).contains(&sources.len()), "{name}: 1 to 4 sources");
    let mut asm = Assembly::new(name);
    let mut walls = Walls::default();
    let mut ports = Vec::new();
    let columns = sources.len().div_ceil(2) as i32;
    for (k, &(source, control)) in sources.iter().enumerate() {
        let x = PITCH * (k as i32 / 2);
        let (z, flow) = if k % 2 == 0 {
            (-REACH, SOUTH)
        } else {
            (REACH, NORTH)
        };
        let start = (x, L, z);
        ports.push((source, start));
        let wall = Wall::branch(source, bits.clone(), start, flow);
        let on = format!("{source}.on");
        walls.add(match control {
            Control::Pass => wall.gated(&on, WEST, true).ahead(1).finish(),
            Control::Kill => wall.gated(&on, WEST, false).ahead(1).finish(),
            Control::Open => wall.ahead(REACH - 1).finish(),
        });
    }
    let trunk = Wall::new("trunk", bits.clone(), (0, L, 0), EAST).to(PITCH * (columns - 1) + 1);
    let trunk = match latch {
        Some(enable) => trunk.latch(enable, NORTH).pin_ahead(),
        None => trunk,
    };
    let trunk = trunk.ahead(1).finish();
    let out = trunk.pos();
    walls.add(trunk);
    let delays = walls.build(&mut asm)?;
    let asm = tile(asm, &bits, &ports, out)?;
    Ok(asm.finish(6 + delays["trunk"])?.0)
}

/// `out` follows `in` while `en` is high and holds while it is low.
pub fn latch(name: &str, bits: Range<i32>) -> Result<BuiltTile, String> {
    let mut asm = Assembly::new(name);
    let mut walls = Walls::default();
    let start = (0, L, 0);
    let wall = Wall::branch("lanes", bits.clone(), start, EAST)
        .latch("en", NORTH)
        .finish();
    let out = wall.pos();
    walls.add(wall);
    let delays = walls.build(&mut asm)?;
    let asm = tile(asm, &bits, &[("in", start)], out)?;
    Ok(asm.finish(delays["lanes"])?.0)
}

/// `out` = `in` with the lanes `some` inverted while both `flip.pass` and `flip.kill` are high.
pub fn inverter(name: &str, bits: Range<i32>, some: Range<i32>) -> Result<BuiltTile, String> {
    let mut asm = Assembly::new(name);
    let mut walls = Walls::default();
    let start = (0, L, 0);
    let main = Wall::branch("lanes", bits.clone(), start, EAST);
    let main = invert_if(&mut walls, main, "flip", NORTH, some).finish();
    let out = main.pos();
    walls.add(main);
    let delays = walls.build(&mut asm)?;
    let asm = tile(asm, &bits, &[("in", start)], out)?;
    Ok(asm.finish(delays["lanes"] + delays["flip"])?.0)
}
