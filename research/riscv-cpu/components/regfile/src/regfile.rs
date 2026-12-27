use super::*;

/// Address change to both buffered read ports.
pub const RF_READ_GT: u32 = 2 * (8 + 2 + 1 + 7 + 1 + 1);
/// The three write distribution repeaters and the latch add 8 gt to
/// the selected-port read latency, measured from the rising edge.
pub const RF_CLOCK_TO_READ_GT: u32 = RF_READ_GT + 2 * (3 + 1);
pub const RF_SETUP_GT: u32 = SETUP_GT;
pub const RF_PERIOD_GT: u32 = RF_SETUP_GT + RF_CLOCK_TO_READ_GT;
const READ_Z: i32 = 10;
const SPLIT: i32 = -9;
const PITCH: i32 = 7;
const PAIR: i32 = 2 * PITCH;
const ENTRY: i32 = -4;
const END: i32 = 8 * PAIR + ENTRY;
const Y: i32 = 17;

fn decoder(t: &mut BuiltTile, x: i32, origin: i32, row: i32, s: i32, write: bool) {
    let (z, dir) = if write { (0, s) } else { (READ_Z * s, -s) };
    let site = |y, k| (x, y, origin + z + dir * k);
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
    // read literal travels 15 dust positions including its first contact.
    let step = if write { -1 } else { 1 };
    for y in 1..=13 {
        let (_, _, z) = site(y, 4);
        t.wire((if y % 2 == 0 { x + step } else { x }, y, z));
    }
    if write {
        // inhibit = ((mismatch OR !we) - reset) OR !clk
        t.rep((x + 1, 13, origin + s), along_z(s), 1);
        t.wire((x + 1, 13, origin + 2 * s));
        t.rep((x + 1, 13, origin + 3 * s), along_z(s), 1);
        t.sub((x + 1, 13, origin + 4 * s), EAST);
        t.wire((x + 2, 13, origin + 4 * s));
        t.wire((x + 2, 14, origin + 5 * s));
        t.rep((x + 2, 15, origin + s), along_z(s), 1);
        t.put((x + 2, 15, origin + 2 * s), SOLID);
        t.torch((x + 2, 15, origin + 3 * s), along_z(-s));
        t.wire((x + 2, 15, origin + 4 * s));
        t.rep((x + 1, 15, origin + 4 * s), WEST, 1);
        t.wire((x, 15, origin + 4 * s));
        t.wire((x, 15, origin + 3 * s));
    } else {
        // Turn the top two steps toward the shared read rail. This
        // leaves a clear column for the write tower of the next row.
        t.wire((x, 14, origin + 7 * s));
        t.wire((x, 15, origin + 8 * s));
        t.rep((x + 1, 15, origin + 8 * s), EAST, 1);
        t.wire((x + 2, 15, origin + 8 * s));
        t.wire((x + 2, 15, origin + 7 * s));
    }
}

// Rows 16..31 face outward from the central D spine. Rows 1..15
// face inward from the two outer copies of that spine. Each port has
// one shared address bus below one shared, isolated output bus.
fn row_cells(t: &mut BuiltTile, row: i32, port: i32) {
    let x = PITCH * (row % 16);
    let (origin, s) = if row < 16 {
        (2 * READ_Z * port, -port)
    } else {
        (0, port)
    };
    decoder(t, x - 3, origin, row, s, true);
    decoder(t, x + 1, origin, row, s, false);
    for b in 0..32 {
        let y = Y + 2 * b;
        let at = |dx, z| (x + dx, y, origin + s * z);
        tower(t, at(-3, 3), WEST, s, b);
        trim(t, at(-2, 3), at(-1, 3), EAST, b);
        t.wire(at(0, 1));
        t.wire(at(0, 2));
        t.rep(at(0, 3), along_z(s), 1);
        for z in 4..7 {
            t.wire(at(0, z));
        }
        tower(t, at(3, 7), EAST, s, b);
        trim(t, at(2, 7), at(1, 7), WEST, b);
        t.sub(at(0, 7), along_z(s));
        t.rep(at(0, 8), along_z(s), 1);
        t.wire(at(0, 9));
    }
}

// Pair boundaries are 14 blocks apart. The first read pair is fed
// directly by the lever and the last OR repeater is the output pin.
// Address tap and OR contact are on the same side of each boundary.
fn rail(t: &mut BuiltTile, y: i32, z: i32, start: i32, first: i32) {
    for x in start..END {
        if x >= first && (x - first) % PAIR == 0 {
            t.rep((x, y, z), EAST, 1);
        } else {
            t.wire((x, y, z));
        }
    }
}

fn write_spine(t: &mut BuiltTile, name: &str, y: i32) {
    t.input(name, (-16, y, 0));
    for x in -15..=SPLIT {
        if x == -14 && name == "rd_data" {
            t.sub((x, y, 0), EAST);
        } else if x == SPLIT - 1 {
            t.rep((x, y, 0), EAST, 1);
        } else {
            t.wire((x, y, 0));
        }
    }
    // Match the two remote branches with the same number of diodes
    // on the central path. All three reach the first rail repeater in 4 gt.
    for s in [-1, 1] {
        for z in 1..=2 * READ_Z {
            if z == READ_Z + 2 {
                t.rep((SPLIT, y, s * z), along_z(s), 1);
            } else {
                t.wire((SPLIT, y, s * z));
            }
        }
        rail(t, y, s * 2 * READ_Z, SPLIT + 1, ENTRY);
    }
    t.rep((SPLIT + 1, y, 0), EAST, 1);
    rail(t, y, 0, SPLIT + 2, ENTRY);
}

/// Two 16-word banks. Row zero has no latch, match circuit or OR driver.
pub fn build_regfile_32x32() -> BuiltTile {
    let mut t = BuiltTile::new("regfile32x32", RF_READ_GT);
    for (name, n, y) in [
        ("rd_addr", 5, 1),
        ("rd_we", 1, 11),
        ("reset", 1, 13),
        ("clk", 1, 15),
        ("rd_data", 32, Y),
    ] {
        for b in 0..n {
            write_spine(&mut t, name, y + 2 * b);
        }
    }
    // Clear D before it branches to either bank.
    t.rep((-14, 13, 1), along_z(1), 1);
    t.rep((-14, 13, 2), along_z(1), 1);
    t.wire((-14, 13, 3));
    t.wire((-14, 14, 4));
    t.wire((-14, 15, 3));
    for b in 0..32 {
        let y = Y + 2 * b;
        tower(&mut t, (-14, y, 3), along_z(1), 1, b);
        trim(&mut t, (-14, y, 2), (-14, y, 1), along_z(-1), b);
    }
    for (s, addr, data) in [(-1, "rs1_addr", "rs1_data"), (1, "rs2_addr", "rs2_data")] {
        let z = s * READ_Z;
        for b in 0..5 {
            let y = 1 + 2 * b;
            t.input(addr, (-5, y, z));
            rail(&mut t, y, z, ENTRY, ENTRY + PAIR);
        }
        for row in 1..32 {
            row_cells(&mut t, row, s);
        }
        for b in 0..32 {
            let y = Y + 2 * b;
            rail(&mut t, y, z, 0, ENTRY + PAIR);
            t.output(data, (END, y, z), EAST);
        }
    }
    t.finish()
}
