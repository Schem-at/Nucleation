//! A single-writer, independent-reader array. Both address planes feed
//! their receivers directly from the vertical mismatch ladders.
use crate::{
    pla::{repeater, DUST},
    routing::BoardRouter,
    HdlError, Tile,
};

const WRITE: &str = "minecraft:purple_concrete";
const READ: &str = "minecraft:cyan_concrete";
const DATA: &str = "minecraft:blue_concrete";
const Q: &str = "minecraft:green_concrete";

fn lane(
    r: &mut BoardRouter,
    p: (i32, i32, i32),
    color: &str,
    driver: Option<&str>,
) -> Result<(), HdlError> {
    let (x, y, z) = p;
    r.put((x, y - 1, z), color)?;
    match driver {
        Some(f) => r.put(p, &repeater(f)),
        None => r.put(p, DUST),
    }
}

// A central pulse generator for the whole array. The delay-4 side path
// terminates the capture window even with the clock held high.
fn pulse(r: &mut BoardRouter, y: i32, z: i32) -> Result<(), HdlError> {
    r.input("clk", (0, y, z - 3))?;
    r.on_solid((0, y, z - 2), &repeater("north"))?;
    r.on_solid(
        (0, y, z - 1),
        "minecraft:comparator[facing=north,mode=subtract,powered=false]",
    )?;
    r.on_solid(
        (-1, y, z - 1),
        &repeater("west").replace("delay=1", "delay=4"),
    )?;
    for (x, d) in [(-1, -3), (-2, -3), (-2, -2), (-2, -1)] {
        r.on_solid((x, y, z + d), DUST)?;
    }
    Ok(())
}

// Rise four levels with a refresh on the first step. The regular taps
// two levels above the branch remain live while the bypass is in flight.
fn refresh(r: &mut BoardRouter, x: i32, y: i32, z: i32, dx: i32, d: i32) -> Result<(), HdlError> {
    r.on_solid(
        (x, y, z + d),
        &repeater(if d > 0 { "north" } else { "south" }),
    )?;
    r.on_solid((x, y, z + 2 * d), DUST)?;
    r.on((x + dx, y + 1, z + 2 * d), DUST)?;
    r.on((x, y + 2, z + 2 * d), DUST)?;
    r.on((x, y + 3, z + d), DUST)?;
    r.on((x, y + 4, z), DUST)
}

struct Plane {
    bits: i32,
    cols: i32,
    rows: i32,
    width: i32,
    dual: bool,
}
// Neighbouring words face each other across every return rail, then
// back onto the same input rail. One 16-block span contains two rows.
fn row_frame(row: i32) -> (i32, i32) {
    if row % 2 == 0 {
        (8 * row, 1)
    } else {
        (8 * row + 8, -1)
    }
}

// Turn the last mismatch into a lateral refresh. The last two steps
// move the selector one block toward the shared bus and onto the gate.
fn launch(
    r: &mut BoardRouter,
    x: i32,
    y: i32,
    z: i32,
    dx: i32,
    color: &str,
) -> Result<(), HdlError> {
    r.on_solid(
        (x - dx, y, z),
        &repeater(if dx > 0 { "east" } else { "west" }),
    )?;
    r.put((x - 2 * dx, y, z), color)?;
    r.put((x - 2 * dx, y + 1, z), DUST)?;
    r.on((x - dx, y + 2, z), DUST)
}

impl Plane {
    // A register file replicates each word on the two faces of
    // one data rail. Both copies share the same write address and pulse.
    fn frame(&self, row: i32) -> (i32, i32) {
        if self.dual { (0, 1 - 2 * row) } else { row_frame(row) }
    }

    fn end(&self) -> i32 {
        4 * self.cols + 4
    }
    // Feed from opposite edges. The address stack and the return spine
    // never cross, and every horizontal driver occupies a gap between taps.
    fn decoder(&self, r: &mut BoardRouter, write: bool) -> Result<(), HdlError> {
        let (dx, edge, base, top, color, port) = if write {
            (1, 0, 0, -6, WRITE, "write_addr")
        } else {
            (-1, self.end(), 8, -12, READ, "read_addr0")
        };
        let lines = self.bits + if write { 2 } else { 0 };
        for bit in 0..lines {
            let y = top - 2 * (lines - 1 - bit);
            let span = if self.dual { 0 } else { 8 * self.rows - 2 * base };
            if self.dual && !write {
                for (sign, name) in [(1, "read_addr0"), (-1, "read_addr1")] {
                    r.input(name, (edge + 1, y, sign * base))?;
                    lane(r, (edge, y, sign * base), color, None)?;
                }
            } else {
                if bit == self.bits + 1 {
                    pulse(r, y, base - 4)?;
                } else {
                    r.input(
                        if bit == self.bits { "enable" } else { port },
                        (edge, y, base - 5),
                    )?;
                }
                for k in -4i32..=span {
                    lane(
                        r,
                        (edge, y, base + k),
                        color,
                        (k.rem_euclid(16) == 12).then_some("north"),
                    )?;
                }
            }
            let start = if self.dual { -base } else { base };
            for z in (start..=base + span).step_by(16) {
                for step in 1..=4 * self.cols - 2 {
                    lane(
                        r,
                        (edge + dx * step, y, z),
                        color,
                        (step % 16 == 1).then_some(if write { "west" } else { "east" }),
                    )?;
                }
            }
            for row in 0..self.rows {
                let (start, sign) = self.frame(row);
                let z = start + sign * base;
                let d = dx * sign;
                for col in 0..self.cols {
                    let x = 4 * (col + 1) - 2 * dx;
                    let index = (if self.dual { col } else { row * self.cols + col }) | (3 << self.bits);
                    let lit = (x, y - 1, z + d);
                    if index & (1 << bit) != 0 {
                        r.put(
                            lit,
                            if d > 0 {
                                "minecraft:redstone_wall_torch[facing=south,lit=true]"
                            } else {
                                "minecraft:redstone_wall_torch[facing=north,lit=true]"
                            },
                        )?;
                    } else {
                        let rep = repeater(if d > 0 { "north" } else { "south" });
                        if bit > 0 && index & (1 << (bit - 1)) != 0 {
                            r.on(lit, &rep)?;
                        } else {
                            r.on_solid(lit, &rep)?;
                        }
                    }
                    if bit == 0 {
                        r.on_solid((x, y - 1, z + 2 * d), DUST)?;
                    } else {
                        r.on((x, y - 1, z + 2 * d), DUST)?;
                    }
                    r.on((x, y, z + 3 * d), DUST)?;
                    if y == top - 12 && lines >= 8 {
                        launch(r, x, y, z + 3 * d, -dx, color)?;
                    }
                }
            }
        }
        for row in 0..self.rows {
            let (start, sign) = self.frame(row);
            let d = dx * sign;
            let z = start + sign * base + 2 * d;
            for col in 0..self.cols {
                let x = 4 * (col + 1) - 2 * dx;
                // Offset the two bypasses by six levels so they can share Z=4.
                let last = 2 * (self.width - 1);
                launch(r, x, top, z + d, -dx, color)?;
                r.on((x + dx, top + 3, z), DUST)?;
                r.on((x, top + 4, z), DUST)?;
                for y in (top + 6..=last).step_by(2) {
                    if (y - top) % 12 == 0 && y + 4 <= last {
                        refresh(r, x, y, z, dx, d)?;
                    }
                    if (y - top) % 12 != 4 {
                        r.on((x - dx, y - 1, z), DUST)?;
                        r.on((x, y, z), DUST)?;
                    }
                }
            }
        }
        Ok(())
    }
    fn slice(&self, r: &mut BoardRouter, y: i32) -> Result<(), HdlError> {
        let end = self.end();
        if self.dual {
            r.input("data", (-1, y, 0))?;
        } else {
            r.input("data", (-1, y, -5))?;
            for k in -4i32..=8 * self.rows {
                lane(
                    r,
                    (-1, y, k),
                    DATA,
                    (k.rem_euclid(16) == 12).then_some("north"),
                )?;
            }
        }
        let (first, last) = if self.dual { (-8, 8) } else { (0, 8 * self.rows) };
        for z in (first..=last).step_by(8) {
            let input = z % 16 == 0;
            let (edge, dx, color) = if input { (0, 1, DATA) } else { (end, -1, Q) };
            lane(r, (edge, y, z), color, None)?;
            for step in 1..=4 * self.cols {
                lane(
                    r,
                    (edge + step * dx, y, z),
                    color,
                    (step % 16 == 1).then_some("west"),
                )?;
            }
        }
        for row in 0..self.rows {
            let (z, sign) = self.frame(row);
            let facing = if sign > 0 { "north" } else { "south" };
            for col in 0..self.cols {
                let x = 4 * (col + 1);
                r.on_solid((x - 1, y, z + 2 * sign), &repeater("west"))?;
                r.on_solid((x + 1, y, z + 6 * sign), &repeater("east"))?;
                for k in [1, 2, 4, 7] {
                    r.on_solid((x, y, z + k * sign), &repeater(facing))?;
                }
                for k in [3, 5] {
                    r.put((x, y, z + k * sign), "minecraft:yellow_concrete")?;
                }
                r.on_solid(
                    (x, y, z + 6 * sign),
                    &format!("minecraft:comparator[facing={facing},mode=subtract,powered=false]"),
                )?;
            }
        }
        if self.dual {
            // Expose a straight, east-facing output for each read.
            for (port, z) in [("q0", 8), ("q1", -8)] {
                lane(r, (end + 1, y, z), Q, None)?;
                r.output(port, (end + 1, y, z));
            }
            return Ok(());
        }
        let finish = 8 * self.rows - 6;
        for z in 8..=finish {
            lane(r, (end + 1, y, z), Q, (z % 16 == 9).then_some("north"))?;
        }
        r.output("q0", (end + 1, y, finish));
        Ok(())
    }
}

/// Build 16–256 words of 1–64 bits with a rising-edge write and independent
/// asynchronous read. Inputs are clk, enable, data, write_addr and read_addr0.
/// q0 and all buses are LSB first. Allow the address and data to settle
/// before pulsing the clock and hold until all lock taps have closed.
pub fn straight_ram(bits: usize, width: usize) -> Result<Tile, HdlError> {
    if !(4..=8).contains(&bits) || !(1..=64).contains(&width) {
        return Err(HdlError::Layout(
            "RAM requires 4..=8 address bits and 1..=64 data bits".into(),
        ));
    }
    let cols = 1 << ((bits + 2) / 2);
    let layout = Plane {
        bits: bits as i32,
        cols,
        rows: (1 << bits) / cols,
        width: width as i32,
        dual: false,
    };
    build(layout)
}

/// Two independent asynchronous read ports, one clocked write port.
/// Both read planes face away from a shared data and write spine.
/// Register i stores bit b at (4*(i+1), 2*b, ±2) in the two copies.
pub fn straight_register_file(bits: usize, width: usize) -> Result<Tile, HdlError> {
    if !(2..=5).contains(&bits) || !(1..=64).contains(&width) {
        return Err(HdlError::Layout("register file requires 2..=5 address bits and 1..=64 data bits".into()));
    }
    build(Plane {
        bits: bits as i32,
        cols: 1 << bits,
        rows: 2,
        width: width as i32,
        dual: true,
    })
}

fn build(layout: Plane) -> Result<Tile, HdlError> {
    let mut r = BoardRouter::new();
    layout.decoder(&mut r, true)?;
    layout.decoder(&mut r, false)?;
    for bit in 0..layout.width {
        layout.slice(&mut r, bit * 2)?;
    }
    Ok(r.into_tile())
}
