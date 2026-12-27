use super::*;
use tower::{balance, compact, group};
const SOUTH: &str = "north";
const NORTH: &str = "south";
pub const PC_Q_GT: u32 = 2 * (1 + 5 + 1 + 1);
pub const PC_PLUS4_GT: u32 = PC_Q_GT + 2 * (7 + 2);
pub const PC_SETUP_GT: u32 = SETUP_GT;
pub const PC_PERIOD_GT: u32 = PC_PLUS4_GT;
pub const PC_HOLD_GT: u32 = PC_PERIOD_GT - PC_SETUP_GT;

fn controls(t: &mut BuiltTile) {
    let p = |x, z| (x, 1, z);
    // Inhibit both mux terms on reset, and force write-enable.
    t.input("pc_src", p(1, -2));
    t.wire(p(1, -3));
    t.wire(p(1, -4));
    t.wire(p(2, -4));
    t.put(p(3, -4), SOLID);
    t.torch(p(4, -4), "east");
    t.wire(p(4, -3));
    for z in -1..2 {
        t.wire(p(1, z));
    }
    t.rep(p(1, 2), SOUTH, 1);
    t.wire(p(1, 3));
    t.wire(p(2, 3));
    t.input("reset", p(4, 1));
    t.wire(p(4, 0));
    t.wire(p(4, -1));
    t.rep(p(4, -2), NORTH, 1);
    t.wire(p(4, 2));
    t.wire(p(4, 3));
    t.rep(p(3, 3), WEST, 1);
    t.wire(p(5, 1));
    t.wire(p(6, 1));
    t.input("pc_we", p(7, 1));
    t.rep(p(6, 0), NORTH, 1);
    t.put(p(6, -1), SOLID);
    t.torch(p(6, -2), "north");
    t.input("clk", p(8, -5));
    t.wire(p(7, -5));
    t.put(p(6, -5), SOLID);
    t.torch(p(6, -4), "south");
    t.wire(p(6, -3));
}

// Inverse carry is the prefix OR of !Q[2..b]. The two low bits pass
// through. An empty prefix at bit two supplies an unconditional carry.
fn increment(t: &mut BuiltTile, b: i32, y: i32) {
    let p = |x, z| (x, y, z);
    if b < 2 {
        t.put(p(12, 7), SOLID);
        t.torch(p(11, 7), "west");
        t.wire(p(10, 7));
    } else if b == 2 {
        t.wire(p(10, 7));
    } else {
        compact(t, p(10, 7), EAST, 1, b);
    }
    if (2..31).contains(&b) {
        let boundary = b % 7 == 5;
        let x = if boundary { 12 } else { 10 };
        let d = 1 + group(b + 1) - i32::from(boundary);
        t.rep(p(x, 1), SOUTH, d.min(4));
        if d == 5 {
            t.rep(p(x, 2), SOUTH, 1);
        } else {
            t.wire(p(x, 2));
        }
        t.put(p(x, 3), SOLID);
        t.torch(p(x, 4), "south");
        t.wire(p(x, 5));
        if boundary {
            t.rep(p(x, 6), SOUTH, 1);
        }
    }
    balance(t, p(9, 7), p(8, 7), WEST, b);
    for z in 7..=9 {
        t.wire(p(7, z));
    }
    t.rep(p(15, 1), SOUTH, 1);
    t.put(p(15, 2), SOLID);
    t.torch(p(15, 3), "south");
    t.rep(p(15, 4), SOUTH, 3);
    t.rep(p(15, 5), SOUTH, 2);
    for z in 6..=9 {
        t.wire(p(15, z));
    }
    t.wire(p(14, 9));
    t.wire(p(13, 9));
    // Both subtractors see the OR at the rear. Direct full-strength
    // side repeaters suppress their own term on the same tick.
    for x in 9..=11 {
        t.wire(p(x, 9));
        t.wire(p(x, 11));
    }
    for s in [-1, 1] {
        let inward = if s < 0 { EAST } else { WEST };
        t.wire(p(10 + 3 * s, 10));
        for z in [9, 10] {
            t.rep(p(10 + 2 * s, z), inward, 1);
        }
        t.sub(p(10 + s, 10), SOUTH);
    }
    t.output("pc_plus4", p(10, 12), SOUTH);
    for x in 5..=9 {
        t.wire(p(x, 12));
    }
    for z in 4..12 {
        if z == 8 {
            t.rep(p(5, z), NORTH, 1);
        } else {
            t.wire(p(5, z));
        }
    }
}

pub fn build_pc_unit_32() -> BuiltTile {
    let mut t = BuiltTile::new("pc_unit32", PC_PLUS4_GT);
    controls(&mut t);
    for b in 0..32 {
        let y = 3 + 2 * b;
        let p = |x, z| (x, y, z);
        for x in [4, 6] {
            compact(&mut t, p(x, -3), NORTH, if x == 4 { 1 } else { -1 }, b);
            balance(&mut t, p(x, -2), p(x, -1), SOUTH, b);
        }
        compact(&mut t, p(2, 3), WEST, -1, b);
        balance(&mut t, p(3, 3), p(4, 3), EAST, b);
        t.input("next_pc", p(3, 0));
        t.sub(p(4, 0), EAST);
        t.sub(p(5, 3), NORTH);
        for z in 0..3 {
            t.wire(p(5, z));
        }
        t.rep(p(6, 0), EAST, 1);
        for x in 7..=15 {
            t.wire(p(x, 0));
        }
        t.output("pc", p(16, 0), EAST);
        increment(&mut t, b, y);
    }
    t.finish()
}
