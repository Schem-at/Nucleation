use super::*;

/// Address change to both buffered read ports.
pub const RF_READ_GT: u32 = 2 * (32 + 2 + 1 + 7 + 1 + 1);
/// Rising edge to new data at a selected read port.
pub const RF_CLOCK_TO_READ_GT: u32 = RF_READ_GT + 2;
const Y: i32 = 17;

fn decoder(t: &mut BuiltTile, x: i32, row: i32, s: i32, write: bool) {
    let (z, dir) = if write { (0, s) } else { (12 * s, -s) };
    let site = |y, k| (x, y, z + dir * k);
    for i in 0..(if write { 6 } else { 5 }) {
        let y = 1 + 2 * i;
        t.rep(site(y, 1), along_z(dir), 1);
        t.put(site(y, 2), SOLID);
        if i == 5 || row & (1 << i) != 0 {
            t.torch(site(y, 3), along_z(-dir));
        } else {
            t.rep(site(y, 3), along_z(dir), 1);
        }
    }
    // Every wrong literal sources the same ascending OR. The lowest
    // literal travels 15 dust positions including its first contact.
    let (top, step) = if write { (13, -1) } else { (15, 1) };
    for y in 1..=top {
        let (_, _, z) = site(y, 4);
        t.wire((if y % 2 == 0 { x + step } else { x }, y, z));
    }
    if write {
        // inhibit = ((mismatch OR !we) - reset) OR !clk
        t.rep((x + 1, 13, s), along_z(s), 1);
        t.wire((x + 1, 13, 2 * s));
        t.rep((x + 1, 13, 3 * s), along_z(s), 1);
        t.sub((x + 1, 13, 4 * s), EAST);
        t.wire((x + 2, 13, 4 * s));
        t.wire((x + 2, 14, 5 * s));
        t.rep((x + 2, 15, s), along_z(s), 1);
        t.put((x + 2, 15, 2 * s), SOLID);
        t.torch((x + 2, 15, 3 * s), along_z(-s));
        t.wire((x + 2, 15, 4 * s));
        t.rep((x + 1, 15, 4 * s), WEST, 1);
        t.wire((x, 15, 4 * s));
        t.wire((x, 15, 3 * s));
    } else {
        t.rep((x, 15, 7 * s), along_z(-s), 1);
        t.wire((x, 15, 6 * s));
    }
}

fn bank(t: &mut BuiltTile, x: i32, row: i32, s: i32) {
    decoder(t, x - 3, row, s, true);
    decoder(t, x + 3, row, s, false);
    for b in 0..32 {
        let y = Y + 2 * b;
        let at = |dx, z| (x + dx, y, s * z);
        tower(t, (x - 3, y, 3 * s), WEST, s, b);
        trim(t, at(-2, 3), at(-1, 3), EAST, b);
        t.wire(at(0, 1));
        t.wire(at(0, 2));
        t.rep(at(0, 3), along_z(s), 1);
        t.wire(at(0, 4));
        t.wire(at(0, 5));
        tower(t, (x + 3, y, 6 * s), EAST, s, b);
        trim(t, at(2, 6), at(1, 6), WEST, b);
        t.sub(at(0, 6), along_z(s));
        t.rep(at(0, 7), along_z(s), 1);
        t.wire(at(0, 8));
    }
}

/// Two mirrored banks share D, WE, reset, destination and clock. Row zero
/// has no match circuit, latch or OR driver in either bank.
pub fn build_regfile_32x32() -> BuiltTile {
    let mut t = BuiltTile::new("regfile32x32", RF_READ_GT);
    for (name, n, y, z) in [
        ("rd_addr", 5, 1, 0),
        ("rd_we", 1, 11, 0),
        ("reset", 1, 13, 0),
        ("clk", 1, 15, 0),
        ("rs1_addr", 5, 1, -12),
        ("rs2_addr", 5, 1, 12),
        ("rd_data", 32, Y, 0),
    ] {
        for b in 0..n {
            let y = y + 2 * b;
            t.input(name, (0, y, z));
            for x in 1..=12 * 31 + 3 {
                if x % 12 == 6 {
                    t.rep((x, y, z), EAST, 1);
                } else if name == "rd_data" && x == 3 {
                    t.sub((x, y, z), EAST);
                } else {
                    t.wire((x, y, z));
                }
            }
        }
    }
    // Clear D at its source before the synchronous all-row write.
    t.rep((3, 13, 1), along_z(1), 1);
    t.rep((3, 13, 2), along_z(1), 1);
    t.wire((3, 13, 3));
    t.wire((3, 14, 4));
    t.wire((3, 15, 3));
    for b in 0..32 {
        let y = Y + 2 * b;
        tower(&mut t, (3, y, 3), along_z(1), 1, b);
        trim(&mut t, (3, y, 2), (3, y, 1), along_z(-1), b);
    }
    for (s, name) in [(-1, "rs1_data"), (1, "rs2_data")] {
        for row in 1..32 {
            bank(&mut t, 12 * row, row, s);
        }
        for b in 0..32 {
            let y = Y + 2 * b;
            for x in 12..12 * 31 + 6 {
                if x % 12 == 6 {
                    t.rep((x, y, 9 * s), EAST, 1);
                } else {
                    t.wire((x, y, 9 * s));
                }
            }
            t.output(name, (12 * 31 + 6, y, 9 * s), EAST);
        }
    }
    t.finish()
}
