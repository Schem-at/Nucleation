//! A pair of neighboring columns shares a read line. Three column
//! literals fit between address refreshers. Shift column 2 in each group
//! of six one block east and delay its select by one redstone tick so
//! that both columns in the middle pair arrive at the same time.
use super::*;
const RX: i32 = 32;
const RZ: i32 = 24;
fn tap_x(c: i32) -> i32 {
    RX + c * 4 + c / 3
}
fn cx(c: i32) -> i32 {
    tap_x(c) + i32::from(c % 6 == 2)
}
fn stage(c: i32) -> i32 {
    2 * (c / 6) + i32::from(c % 6 >= 2)
}
fn rz(r: i32) -> i32 {
    RZ + r / 2 * 5 + r % 2
}
fn bit_y(b: i32) -> i32 {
    13 + 2 * b + 12 * (b / 16)
}
pub(super) fn point(w: usize, b: usize) -> Point {
    let c = (w / 64) as i32;
    (
        cx(c) + if c % 2 == 1 { -1 } else { 1 },
        bit_y(b as i32),
        rz((w % 64) as i32),
    )
}
pub(super) fn flash(blocks: &mut Blocks, data: &[u32]) {
    let n = (0..DEFAULT_WORDS)
        .take_while(|&i| blocks.contains_key(&(cx((i / 64) as i32), 7, rz((i % 64) as i32))))
        .count();
    assert!(n > 0 && data.len() <= n);
    // Even taps invert the tower with a wall torch. Odd taps take
    // its complementary phase through a repeater on glass. Both cost 2 gt.
    for w in 0..n {
        let east = w / 64 % 2 == 0;
        let v = data.get(w).copied().unwrap_or(0);
        for b in 0..32 {
            let p = point(w, b);
            let f = (p.0, p.1 - 1, p.2);
            if v >> b & 1 == 0 {
                blocks.remove(&p);
                blocks.remove(&f);
            } else if b % 2 == 1 {
                blocks.insert(
                    p,
                    format!(
                        "minecraft:repeater[delay=1,facing={},locked=false,powered=false]",
                        if east { EAST } else { WEST }
                    ),
                );
                blocks.insert(f, GLASS.into());
            } else {
                blocks.insert(
                    p,
                    format!(
                        "minecraft:redstone_wall_torch[facing={},lit=false]",
                        if east { "east" } else { "west" }
                    ),
                );
            }
        }
    }
}

pub(super) fn build(n: usize) -> BuiltTile {
    assert!((1..=DEFAULT_WORDS).contains(&n));
    let rows = n.min(64) as i32;
    let cols = n.div_ceil(64) as i32;
    let mut l = Layout::new("imem", n, rows, cols, 41 + stage(cols - 1) + (rows - 1) / 6);
    for b in 0..11 {
        let x = 2 * b;
        let row = b < 6;
        let z = if row { 16 } else { 22 - x };
        l.net = Net::Input(x);
        l.input("addr", (x, 3, 0));
        for k in 1..z {
            if k == z - 1 {
                l.buf((x, 3, k), SOUTH)
            } else {
                l.wire((x, 3, k))
            }
        }
        let y = if row { 8 } else { 4 };
        for h in 3..=y {
            if h % 2 == 1 {
                l.put((x, h, z), STONE)
            } else {
                l.torch((x, h, z), h % 4 == 2)
            }
        }
        let pos = |u, h| {
            if row {
                (x, y + h, z - u)
            } else {
                (x - u, y + h, z)
            }
        };
        for h in 2..=44 + if row { 4 } else { 0 } {
            let phase = h % 22;
            if !(6..17).contains(&phase) {
                l.on(pos(h % 2, h), DUST, if h == 2 { STONE } else { GLASS });
            }
            if (5..=17).contains(&phase) {
                l.on(pos(4 - h % 2, h), DUST, GLASS);
            }
            if phase == 5 || phase == 17 {
                l.buf(
                    pos(2, h),
                    match (row, phase == 5) {
                        (true, true) => NORTH,
                        (true, false) => SOUTH,
                        (false, true) => WEST,
                        _ => EAST,
                    },
                );
            }
        }
    }
    for deck in [0, 44] {
        // Row mismatches reach the two adjacent towers from opposite
        // sides at different heights. The higher rail has two extra ticks.
        for b in 0..6 {
            let x = 2 * b;
            l.net = Net::Input(x);
            for odd in 0..=1 {
                if rows <= odd {
                    continue;
                }
                let y = deck + 8 + 4 * odd;
                let start = RZ - 5 + 5 * odd;
                for z in 17..start {
                    if z == 17 {
                        l.rep((x, y, z), SOUTH, 1 + 2 * odd, false)
                    } else if z == start - 1 {
                        l.buf((x, y, z), SOUTH)
                    } else {
                        l.wire((x, y, z))
                    }
                }
                for r in (odd..rows).step_by(2) {
                    let z = start + 5 * (r / 2);
                    if r > 1 {
                        if r / 2 % 3 == 0 {
                            l.buf((x, y, z - 1), SOUTH)
                        } else {
                            l.wire((x, y, z - 1))
                        }
                    }
                    l.tap((x, y, z), false, Some(r >> b & 1 == 0));
                }
            }
        }
        for b in 0..5 {
            let z = 2 + 2 * b;
            let x = 22 - z;
            l.net = Net::Input(x);
            for a in x + 1..RX - 5 {
                if a == x + 1 || a == 26 {
                    l.buf((a, deck + 4, z), EAST)
                } else {
                    l.wire((a, deck + 4, z))
                }
            }
            for c in 0..cols {
                let x = tap_x(c);
                if c > 0 && c % 3 == 0 {
                    l.buf((x - 6, deck + 4, z), EAST)
                }
                l.tap((x - 5, deck + 4, z), true, Some(c >> (4 - b) & 1 == 0));
            }
        }
        for c in 0..cols {
            let x = tap_x(c) - 2;
            l.net = Net::Column(x, deck + 2);
            for z in 2..=rz(rows - 1) {
                let a = if z >= 15 { cx(c) - 2 } else { x };
                if c % 6 == 2 && z == 15 {
                    l.wire((x, deck + 2, z));
                }
                if z == 11 || z >= 22 && (z - 22) % 15 == 0 {
                    l.rep(
                        (a, deck + 2, z),
                        SOUTH,
                        if z == 11 && c % 6 == 2 { 2 } else { 1 },
                        false,
                    )
                } else {
                    l.wire((a, deck + 2, z))
                }
            }
        }
        for r in 0..rows {
            let z = rz(r) + 4 * (r % 2) - 2;
            let rail = deck + 6 + 4 * (r % 2);
            l.net = Net::Row(z, rail);
            for x in 0..=cx(cols - 1) {
                if x == 11 || x == 27 || x >= RX && matches!((x - RX) % 26, 7 | 23) {
                    l.buf((x, rail, z), EAST)
                } else {
                    l.on(
                        (x, rail, z),
                        DUST,
                        if x <= 10 && r % 2 == 1 { GLASS } else { STONE },
                    )
                }
            }
        }
        for w in 0..n as i32 {
            let x = cx(w / 64);
            let z = rz(w % 64);
            l.buf((x - 1, deck + 1, z), EAST);
            for y in 1..=43 {
                if y % 2 == 1 {
                    l.put((x, deck + y, z), STONE)
                } else {
                    l.torch((x, deck + y, z), y % 4 == 2)
                }
            }
            if w % 2 == 0 {
                l.buf((x, deck + 5, z - 1), SOUTH);
            } else {
                l.buf((x, deck + 9, z + 1), NORTH);
            }
        }
    }
    // Compensate tower height first at the Z collector, then on
    // the final ramp to a uniform two-block output pitch.
    let z_end = rz(rows - 1) + 3;
    let last = (cols - 1) / 2 * 2;
    for b in 0..32 {
        let y = bit_y(b);
        l.net = Net::Read(b);
        for c in 0..cols {
            if c % 2 == 1 {
                continue;
            }
            let x = cx(c) + 2;
            for z in RZ..z_end {
                if z == z_end - 1 {
                    l.rep(
                        (x, y, z),
                        SOUTH,
                        1 + (15 - b % 16 + 4 * (1 - b / 16)).min(3),
                        false,
                    )
                } else if z < z_end - 2 && (z - RZ) % 15 == 13 {
                    l.buf((x, y, z), SOUTH)
                } else {
                    l.wire((x, y, z))
                }
            }
        }
        let end = cx(last) + 4;
        for x in RX + 2..end {
            if matches!((x - RX) % 26, 9 | 25) {
                l.buf((x, y, z_end), EAST)
            } else {
                l.wire((x, y, z_end))
            }
        }
        let mut h = y;
        let mut delay = (15 - b % 16 + 4 * (1 - b / 16) - 3).max(0);
        let mut x = end;
        for _ in 0..2 {
            let d = delay.min(3);
            l.rep((x, h, z_end), EAST, 1 + d, false);
            delay -= d;
            x += 1;
            for k in 0..12 {
                if b < 16 && k % 2 == 1 {
                    h += 1;
                }
                l.on(
                    (x, h, z_end),
                    DUST,
                    if b < 16 && k % 2 == 0 { GLASS } else { STONE },
                );
                x += 1;
            }
        }
        for i in 0..4 {
            let d = delay.min(3);
            l.rep((x + i, h, z_end), EAST, 1 + d, false);
            delay -= d;
        }
        l.tile
            .outputs
            .entry("rdata".into())
            .or_default()
            .push((x + 3, h, z_end));
    }
    l.check_dust();
    l.tile
}
