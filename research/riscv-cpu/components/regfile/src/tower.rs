//! Glass staircases and balanced repeater taps shared by both tiles.
use super::*;

// Each sixth slice returns through a repeater on the outside of the tower.
// Delay in the two tap diodes complements the number of boosters below it.
pub(super) fn tower(t: &mut BuiltTile, (x, y, z): Point, from: &str, s: i32, b: i32) {
    let at = |u, v, h| match from {
        EAST => (x + u, y + h, z + s * v),
        WEST => (x - u, y + h, z + s * v),
        "north" => (x + s * v, y + h, z + u),
        "south" => (x + s * v, y + h, z - u),
        _ => unreachable!(),
    };
    if b % 6 == 0 && b != 0 {
        t.rep(at(1, 0, -2), from, 1);
        t.wire(at(2, 0, -2));
        t.wire(at(2, 1, -1));
        t.wire(at(1, 1, 0));
        t.wire(at(0, 1, 0));
    } else {
        t.wire(at(0, -1, -1));
    }
    t.wire((x, y, z));
}

pub(super) fn trim(t: &mut BuiltTile, p: Point, q: Point, from: &str, b: i32) {
    let delay = 7 - b / 6;
    let first = (delay - 1).min(4);
    t.rep(p, from, first);
    t.rep(q, from, delay - first);
}
