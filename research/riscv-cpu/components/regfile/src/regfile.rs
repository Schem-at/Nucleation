use super::*;
use tower::{balance, compact, group};
pub const RF_READ_GT: u32 = 34;
pub const RF_CLOCK_TO_READ_GT: u32 = 42;
pub const RF_SETUP_GT: u32 = 6;
pub const RF_PERIOD_GT: u32 = RF_SETUP_GT + RF_CLOCK_TO_READ_GT;
const Y: i32 = 15;
const TARGET: &str = "minecraft:target[power=0]";

fn decoder(t: &mut BuiltTile, x: i32, o: i32, s: i32, row: i32) {
    let p = |u, y, v| (x + u, y, o + s * v);
    // Alternate the literal position so the torch and the repeater
    // deliver either polarity to the same glass step in one redstone tick.
    for bit in 0..5 {
        let y = 1 + 2 * bit;
        for (z, sign) in [(0, s), (8, -s)] {
            let dv = if z == 0 { 1 } else { -1 };
            if row & (1 << bit) != 0 {
                t.put(p(0, y, z + dv), TARGET);
                t.torch(p(0, y, z + 2 * dv), along_z(-sign));
            } else {
                t.rep(p(1, y, z + dv), along_z(sign), 1);
            }
        }
    }
    for y in 1..=9 {
        for z in [2, 6] {
            t.wire(p(1 + (y + 1) % 2, y, z));
        }
    }
    // The low write-enable term joins only the write staircase.
    t.rep(p(1, 1, 3), along_z(-s), 1);
    t.wire(p(2, 10, 6));
    t.wire(p(1, 11, 6));

    t.wire(p(1, 12, 7));
    t.wire(p(2, 13, 7));

    t.rep(p(2, 13, 6), along_z(-s), 1);
    t.put(p(2, 13, 5), SOLID);
    t.put(p(2, 14, 5), DUST);
    // Reset cancels the full write inhibit. The clock torch below
    // the first slice keeps the row locked outside the pulse.
    t.wire(p(1, 10, 3));
    t.wire(p(1, 11, 4));
    t.wire(p(2, 11, 4));
    t.rep(p(2, 11, 3), along_z(-s), 1);
    t.put(p(2, 11, 2), TARGET);
    t.sub(p(1, 11, 2), WEST);
    t.rep(p(1, 11, 1), along_z(s), 1);
    t.put(p(0, 11, 2), SOLID);
    t.put(p(0, 12, 2), DUST);
    t.put(p(0, 13, 1), TARGET);
    t.torch(p(0, 13, 2), along_z(-s));
    t.wire(p(1, 13, 2));
    t.wire(p(1, 13, 3));

    t.wire(p(2, 14, 3));
}

// Each booster is a pair of inverters. Distribute their delay
// compensation between the side diodes and the final bus repeaters.
fn pad(b: i32) -> i32 {
    (2 * group(b + 2)).max(3)
}

fn row_cells(t: &mut BuiltTile, row: i32, port: i32) {
    let x = 3 * (row % 16);
    let (o, s) = if row < 16 {
        (16 * port, -port)
    } else {
        (0, port)
    };
    decoder(t, x, o, s, row);
    for b in 0..32 {
        let y = Y + 2 * b;
        let p = |u, v| (x + u, y, o + s * v);
        // Write stairs alternate between z=2 and 3. The return from
        // the second torch supplies the odd step after the booster.
        let w = |u, h| (x + u, y + h, o + s * 3);
        let writes = group(b + 2);
        if writes > group(b + 1) {
            t.put(w(1, -3), TARGET);
            t.put(w(1, -2), "minecraft:redstone_torch[lit=true]");
            t.put(w(1, -1), SOLID);
            t.torch(w(2, -1), "east");
            t.put(w(2, 0), SOLID);
            t.put(w(2, 1), DUST);
        } else if b > 0 && group(b + 1) == group(b) {
            t.wire(w(2, -1));
        }
        t.wire(p(2, 2));
        t.rep(p(1, 2), WEST, 1 + pad(b) - 2 * writes);

        // Read stairs run one bit out of phase. Restore at the odd
        // step, so the dust beside the next row's subtractor is <=14.
        // Concrete blocks the shorter climb around the two torches.
        let r = |u, h| (x + u, y + h, o + s * 5);
        let reads = group(b + 1);
        if b != 0 {
            t.wire(r(2, -1));
        }
        if reads > group(b) {
            t.put(r(1, -3), TARGET);
            t.torch((x + 1, y - 3, o + s * 4), along_z(s));
            t.put((x + 1, y - 2, o + s * 4), SOLID);
            t.torch(r(1, -2), along_z(-s));
            t.put(r(1, -1), SOLID);
            t.put((x + 2, y - 1, o + s * 6), SOLID);
            t.put(p(2, 6), DUST);
        } else {
            t.wire(p(2, 6));
        }
        t.rep(p(1, 6), WEST, 1 + pad(b) - 2 * reads);

        // Latch, Q isolation, subtract gate and full-strength bus driver.
        t.put(p(0, 1), TARGET);
        t.rep(p(0, 2), along_z(s), 1);
        t.put(p(0, 3), SOLID);
        t.rep(p(0, 4), along_z(s), 1);
        t.put(p(0, 5), TARGET);
        t.sub(p(0, 6), along_z(s));
        t.rep(p(0, 7), along_z(s), 1);
    }
}

fn rail(t: &mut BuiltTile, y: i32, z: i32, start: i32, output: bool) {
    let end = if output || y < 13 { 46 } else { 45 };
    for x in start..=end {
        if x % 15 == 14 {
            t.rep((x, y, z), EAST, 1);
        } else {
            t.wire((x, y, z));
        }
    }
    if output {
        let d = 9 - pad((y - Y) / 2);
        if d == 1 {
            t.wire((47, y, z));
        } else {
            t.rep((47, y, z), EAST, (d - 1).min(4));
        }
        t.rep((48, y, z), EAST, (d - 4).max(1));
        t.outputs
            .entry(if z < 0 { "rs1_data" } else { "rs2_data" }.into())
            .or_default()
            .push((48, y, z));
    }
}

// Launch along the short edge. Earlier branches delay their entry
// repeater to match the two boosters crossed by the longest branch.
fn spine(t: &mut BuiltTile, name: &str, y: i32) {
    t.input(name, (-3, y, -19));
    for z in -18i32..=16 {
        if z == -18 && name == "rd_data" {
            t.sub((-3, y, z), along_z(1));
        } else if z.abs() == 8 {
            t.rep((-3, y, z), along_z(1), 1);
        } else {
            t.wire((-3, y, z));
        }
    }
    for (z, d) in [(-16, 3), (0, 2), (16, 1)] {
        t.wire((-2, y, z));
        t.rep((-1, y, z), EAST, d);
        rail(t, y, z, 0, false);
    }
}

fn controls(t: &mut BuiltTile) {
    // Feed both ends of the fold from the midpoint of the east edge.
    let y = 1;
    t.input("rd_we", (51, y, 0));
    t.wire((50, y, 0));
    t.put((49, y, 0), SOLID);
    t.torch((48, y, 0), "west");
    for z in -12..=12 {
        if z != 0 {
            t.wire((48, y, z));
        }
    }
    for z in [-12i32, -4, 4, 12] {
        for x in (if z.abs() == 12 { 4 } else { 1 })..48 {
            if x % 15 == 14 {
                t.rep((x, y, z), WEST, 1);
            } else {
                t.wire((x, y, z));
            }
        }
    }
    // Mask write data on reset before it fans out to the three rails.
    t.rep((-2, 11, -18), EAST, 1);
    t.rep((-1, 11, -18), EAST, 1);
    t.wire((0, 11, -18));
    t.wire((1, 12, -18));
    t.wire((0, 13, -18));
    for b in 0..32 {
        let y = Y + 2 * b;
        compact(t, (0, y, -18), EAST, 1, b);
        balance(t, (-1, y, -18), (-2, y, -18), WEST, b);
    }
}

pub fn build_regfile_32x32() -> BuiltTile {
    let mut t = BuiltTile::new("regfile32x32", RF_READ_GT);
    controls(&mut t);
    for b in 0..5 {
        spine(&mut t, "rd_addr", 1 + 2 * b);
    }
    spine(&mut t, "reset", 11);
    spine(&mut t, "clk", 13);
    for b in 0..32 {
        spine(&mut t, "rd_data", Y + 2 * b);
    }
    for (s, addr) in [(-1, "rs1_addr"), (1, "rs2_addr")] {
        for b in 0..5 {
            let y = 1 + 2 * b;
            t.input(addr, (-2, y, s * 8));
            rail(&mut t, y, s * 8, -1, false);
        }
        for row in 1..32 {
            row_cells(&mut t, row, s);
        }
        for b in 0..32 {
            rail(&mut t, Y + 2 * b, s * 8, 0, true);
        }
    }
    t.finish()
}
