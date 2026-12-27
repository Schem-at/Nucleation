//! Glass staircases and balanced repeater taps shared by both tiles.
use super::*;

// First six bits include the decoder lead. Each further seven bits
// consume three pieces of dust at the return and twelve on the stairs.
pub(super) fn group(b: i32) -> i32 {
    (b + 1) / 7
}

pub(super) fn compact(t: &mut BuiltTile, (x, y, z): Point, from: &str, s: i32, b: i32) {
    let at = |u, v, h| match from {
        EAST => (x + u, y + h, z + s * v),
        WEST => (x - u, y + h, z + s * v),
        "north" => (x + s * v, y + h, z + u),
        "south" => (x + s * v, y + h, z - u),
        _ => unreachable!(),
    };
    if b % 7 == 6 {
        t.rep(at(1, 0, -2), from, 1);
        t.put(at(2, 0, -2), SOLID);
        t.put(at(2, 0, -1), DUST);
        t.wire(at(1, 0, 0));
    } else {
        t.wire(at(0, -1, -1));
    }
    t.wire((x, y, z));
}

pub(super) fn balance(t: &mut BuiltTile, p: Point, q: Point, from: &str, b: i32) {
    let delay = 5 - group(b);
    if delay == 1 {
        t.wire(p);
    } else {
        t.rep(p, from, delay - 1);
    }
    t.rep(q, from, 1);
}
