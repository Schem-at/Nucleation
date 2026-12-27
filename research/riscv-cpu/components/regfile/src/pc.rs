use super::*;

const SOUTH: &str = "north";
const NORTH: &str = "south";
pub const PC_Q_GT: u32 = 2 * (1 + 7 + 1 + 1);
pub const PC_PLUS4_GT: u32 = PC_Q_GT + 2 * (9 + 2 + 1);
pub const PC_SETUP_GT: u32 = SETUP_GT;
/// Stage the next operands after PC_HOLD_GT while the current
/// increment propagates. It arrives at the next rising edge.
pub const PC_PERIOD_GT: u32 = PC_PLUS4_GT;
pub const PC_HOLD_GT: u32 = PC_PERIOD_GT - PC_SETUP_GT;

fn controls(t: &mut BuiltTile) {
    let p = |x, z| (x, 1, z);
    for (name, x) in [("pc_src", 0), ("reset", 9), ("pc_we", 12), ("clk", 16)] {
        t.input(name, p(x, if x == 0 { -8 } else { -7 }));
    }
    // Direct and inverted select, each with its own vertical fan-out.
    t.wire(p(0, -7));
    t.rep(p(0, -6), SOUTH, 1);
    t.put(p(0, -5), SOLID);
    t.torch(p(0, -4), "south");
    t.wire(p(0, -3));
    t.wire(p(1, -7));
    for x in 1..=3 {
        t.wire(p(x, -6));
    }
    for z in -5..=5 {
        if z == 0 {
            t.rep(p(3, z), SOUTH, 1);
        } else {
            t.wire(p(3, z));
        }
    }
    t.rep(p(2, 5), WEST, 1);
    t.wire(p(1, 5));
    // Reset suppresses D and also enables capture, even with pc_we low.
    t.wire(p(9, -6));
    t.wire(p(9, -5));
    t.rep(p(9, -4), SOUTH, 1);
    t.wire(p(9, -3));
    t.rep(p(10, -6), EAST, 1);
    t.wire(p(11, -6));
    t.wire(p(12, -6));
    t.rep(p(12, -5), SOUTH, 1);
    t.put(p(12, -4), SOLID);
    t.torch(p(12, -3), "south");
    for x in 13..15 {
        t.wire(p(x, -3));
    }
    t.rep(p(15, -3), EAST, 1);
    t.wire(p(16, -6));
    t.put(p(16, -5), SOLID);
    t.torch(p(16, -4), "south");
    t.wire(p(16, -3));
    t.wire(p(17, -3));
}

// !carry[b] is a prefix OR of !Q[2..b]. Glass steps let a zero kill
// every higher carry, without feeding back into the lower positions.
fn increment(t: &mut BuiltTile, b: i32, y: i32) {
    let p = |x, z| (x, y, z);
    if b < 2 {
        t.put(p(18, 10), SOLID);
        t.torch(p(19, 10), "east");
        t.wire(p(20, 10));
    } else if b == 2 {
        t.wire(p(20, 10));
    } else {
        tower(t, p(20, 10), WEST, 1, b);
    }
    if (2..31).contains(&b) {
        let next = (b + 1) / 6;
        let x = if b % 6 == 5 { 18 } else { 20 };
        // At a group boundary inject after the boost. Pad each local
        // injection to match the arrival of the prefix from below.
        t.rep(p(x, 1), SOUTH, (1 + next).min(4));
        if next >= 4 {
            t.rep(p(x, 2), SOUTH, next - 3);
        } else {
            t.wire(p(x, 2));
        }
        t.wire(p(x, 3));
        // The booster return and five further stairs consume all 15
        // dust positions. Drive its first dust directly at the boundary.
        let base = if x == 18 { 8 } else { 6 };
        for z in 4..base {
            t.wire(p(x, z));
        }
        t.put(p(x, base), SOLID);
        t.torch(p(x, base + 1), "south");
        if x == 20 {
            t.wire(p(x, 8));
        }
    }
    trim(t, p(21, 10), p(22, 10), EAST, b);
    t.wire(p(23, 10));
    for z in 10..=15 {
        t.wire(p(24, z));
    }

    // !Q, aligned with the trimmed prefix.
    t.rep(p(32, 1), SOUTH, 1);
    t.put(p(32, 2), SOLID);
    t.torch(p(32, 3), "south");
    t.rep(p(32, 4), SOUTH, 4);
    t.rep(p(32, 5), SOUTH, 3);
    for z in 6..=15 {
        t.wire(p(32, z));
    }

    // XOR(A,B) = ((A|B)-A) | ((A|B)-B). All four operands restored
    // to full strength before the two subtractors.
    for x in 26..=30 {
        t.wire(p(x, 15));
    }
    for s in [-1, 1] {
        let inward = if s < 0 { EAST } else { WEST };
        t.rep(p(28 + 3 * s, 15), inward, 1);
        t.rep(p(28 + 4 * s, 16), SOUTH, 1);
        t.wire(p(28 + 4 * s, 17));
        t.wire(p(28 + 3 * s, 17));
        t.rep(p(28 + 2 * s, 17), inward, 1);
        t.rep(p(28 + s, 16), SOUTH, 1);
        t.sub(p(28 + s, 17), SOUTH);
        t.wire(p(28 + s, 18));
    }
    // Merge just the two comparator outputs. Keep the return track
    // one block further south to clear the XOR side-input dust.
    t.wire(p(28, 18));
    for x in 4..=27 {
        if x == 23 || x == 11 {
            t.rep(p(x, 19), WEST, 1);
        } else {
            t.wire(p(x, 19));
        }
    }
    t.output("pc_plus4", p(28, 19), SOUTH);
}

fn slice(t: &mut BuiltTile, b: i32) {
    let y = 3 + 2 * b;
    let p = |x, z| (x, y, z);
    for x in [0, 9, 17] {
        tower(t, p(x, -3), NORTH, if x == 17 { -1 } else { 1 }, b);
        trim(t, p(x, -2), p(x, -1), SOUTH, b);
    }
    tower(t, p(1, 5), WEST, 1, b);
    trim(t, p(2, 5), p(3, 5), EAST, b);
    t.input("next_pc", p(-2, 0));
    t.rep(p(-1, 0), EAST, 1);
    t.sub(p(0, 0), EAST);
    for x in 1..=32 {
        match x {
            9 => t.sub(p(x, 0), EAST),
            17 => t.rep(p(x, 0), EAST, 1),
            _ => t.wire(p(x, 0)),
        }
    }
    t.output("pc", p(33, 0), EAST);
    increment(t, b, y);
    for z in 1..19 {
        match z {
            5 => t.sub(p(4, z), NORTH),
            4 | 12 => t.rep(p(4, z), NORTH, 1),
            _ => t.wire(p(4, z)),
        }
    }
}

/// A level-sensitive PC register. Use the specified 8 gt strobe so the
/// register closes before the first changed increment can return to D.
pub fn build_pc_unit_32() -> BuiltTile {
    let mut t = BuiltTile::new("pc_unit32", PC_PLUS4_GT);
    controls(&mut t);
    for b in 0..32 {
        slice(&mut t, b);
    }
    t.finish()
}
