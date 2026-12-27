//! Four adjacent towers start at different heights. The inner pair
//! borrows the space below the outer pair for its row-select repeaters.
//! A tower drives both halfwords. The middle tower in each group of
//! three swaps sides so adjacent halfwords can share a collector.
use super::*;
const RX: i32 = 25;
const RZ: i32 = 40;

fn cx(c: i32) -> i32 {
    RX + 16 * (c / 3) + 4 * (c % 3)
}
fn rz(r: i32) -> i32 {
    RZ + 6 * (r / 4) + r % 4
}
fn shift(r: i32) -> i32 {
    i32::from(matches!(r % 4, 0 | 2))
}
fn base(r: i32) -> i32 {
    [5, 1, 9, 13][(r % 4) as usize]
}
fn bit_y(b: i32) -> i32 {
    21 + 2 * (b % 16)
}
fn east(c: i32, b: usize) -> bool {
    (c % 3 == 1) == (b >= 16)
}
pub(super) fn point(w: usize, b: usize) -> Point {
    let c = (w / 64) as i32;
    (
        cx(c) + if east(c, b) { 1 } else { -1 },
        bit_y(b as i32),
        rz((w % 64) as i32),
    )
}
pub(super) fn flash(blocks: &mut Blocks, data: &[u32]) {
    let n = (0..DEFAULT_WORDS)
        .take_while(|&i| blocks.contains_key(&(cx((i / 64) as i32), 21, rz((i % 64) as i32))))
        .count();
    assert!(n > 0 && data.len() <= n);
    // Even taps invert the tower with a wall torch. Odd taps take
    // its complementary phase through a repeater on glass. Both cost 2 gt.
    for w in 0..n {
        let v = data.get(w).copied().unwrap_or(0);
        for b in 0..32 {
            let p = point(w, b);
            let east = east((w / 64) as i32, b);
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
    let latency = 44 + ((cols - 1) / 3).max(1) + (rows - 1) / 8;
    let mut l = Layout::new("imem", n, rows, cols, latency);
    for b in 0..11 {
        let x = 2 * b;
        let row = b < 6;
        let z = if row { 25 } else { 22 - x };
        l.net = Net::Input(x);
        l.input("addr", (x, 1, 0));
        for k in 1..z {
            if k == z - 1 || row && k == 12 {
                l.buf((x, 1, k), SOUTH)
            } else {
                l.wire((x, 1, k))
            }
        }
        let top = if row {
            (0..rows.min(4)).map(base).max().unwrap() + 3
        } else {
            20
        };
        for y in 1..=top {
            if y % 2 == 1 {
                l.put((x, y, z), STONE)
            } else {
                l.torch((x, y, z), y % 4 == 2)
            }
        }
        let (count, pitch, period, dir) = if row {
            (4, 6, 2, SOUTH)
        } else {
            (1, 5, 3, EAST)
        };
        let limit = if row { rows } else { cols };
        for i in 0..count.min(limit) {
            let (h, start) = if row {
                (base(i) + 3, rz(i) + shift(i) + if i < 2 { -5 } else { -1 })
            } else {
                (20, RX - 2)
            };
            let at = |k| if row { (x, h, k) } else { (k, h, z) };
            let first = if row { z + 1 } else { x + 1 };
            for k in first..start {
                if k == first || k == start - 1 {
                    l.buf(at(k), dir)
                } else {
                    l.wire(at(k))
                }
            }
            for j in (i..limit).step_by(count as usize) {
                let group = j / count;
                let k = start + pitch * group + if row { 0 } else { group / period };
                if group > 0 {
                    for a in k - pitch + 4 - i32::from(!row && group % period == 0)..k {
                        if a == k - 1 && group % period == 0 {
                            l.buf(at(a), dir)
                        } else {
                            l.wire(at(a))
                        }
                    }
                }
                l.tap(
                    at(k),
                    !row,
                    Some(j >> (if row { b } else { b - 6 }) & 1 != 0),
                );
            }
        }
    }
    for r in 0..rows {
        let z = rz(r) + if r % 4 < 2 { -2 } else { 2 };
        let rail = base(r) + 1;
        l.net = Net::Row(z + shift(r), rail);
        for x in 0..=cx(cols - 1) {
            if x == 15 && shift(r) != 0 {
                l.wire((x, rail, z + 1));
            }
            let z = if x < 15 { z + shift(r) } else { z };
            if x == 11 || x == RX - 1 || x >= RX && (x - RX) % 16 == 15 {
                l.buf((x, rail, z), EAST)
            } else {
                l.on((x, rail, z), DUST, if x <= 10 { GLASS } else { STONE })
            }
        }
    }
    for c in 0..cols {
        let target = cx(c) + 2;
        let start = target + c % 3 - 1;
        let rail = 18;
        l.net = Net::Column(start, rail);
        for z in 2..=rz(rows - 1) {
            if z == 13 && start != target {
                l.wire((start, rail, z));
            }
            let x = if z < 13 { start } else { target };
            if z == 11 || z == 25 || z >= RZ - 1 && (z - RZ + 1) % 12 == 0 {
                l.buf((x, rail, z), SOUTH)
            } else {
                l.on((x, rail, z), DUST, if z <= 10 { GLASS } else { STONE })
            }
        }
    }
    for w in 0..n as i32 {
        let (c, r) = (w / 64, w % 64);
        let (x, z) = (cx(c), rz(r));
        let h = base(r);
        if r % 4 < 2 {
            l.buf((x, h, z - 1), SOUTH)
        } else {
            l.buf((x, h, z + 1), NORTH)
        }
        l.buf((x + 1, 17, z), WEST);
        for y in h..=bit_y(31) {
            if y % 2 == 1 {
                l.put((x, y, z), STONE)
            } else {
                l.torch((x, y, z), y % 4 == 2)
            }
        }
    }
    let start = rz(rows - 1) + 3;
    let end_z = start + 29;
    // Keep enough room on the shortest tiles for the CPU address gates.
    let last = (cx(cols - 1) + 2).max(RX + 22);
    for b in 0..32 {
        let y = bit_y(b);
        l.net = Net::Read(b);
        let delay = 15 - b % 16;
        let mut first = None;
        for c in 0..cols {
            let right = east(c, b as usize);
            if !right && c % 3 != 0 {
                continue;
            }
            let x = cx(c) + if right { 2 } else { -2 };
            first.get_or_insert(x);
            for z in RZ..start {
                if z == start - 1 || z <= rz(rows - 1) && (z - RZ) % 12 == 10 {
                    l.buf((x, y, z), SOUTH)
                } else {
                    l.wire((x, y, z))
                }
            }
            let h = return_lane(&mut l, x, y, start, b >= 16, delay);
            l.buf((x, h, end_z - 1), SOUTH);
        }
        let y = 21 + 2 * b;
        for x in first.unwrap()..=last {
            if (x - RX + 16) % 16 == 12 {
                l.buf((x, y, end_z), EAST)
            } else {
                l.wire((x, y, end_z))
            }
        }
        l.buf((last + 1, y, end_z), EAST);
        l.tile
            .outputs
            .entry("rdata".into())
            .or_default()
            .push((last + 1, y, end_z));
    }
    l.check_dust();
    l.tile
}

// The high halfword climbs 32 blocks in the five-wide gap between
// low-halfword collectors. Each turn covers four blocks in X. Alternating
// two and three in Z leaves twelve dust between consecutive boosters.
// The low halfword stays level with the same number of delay stages.
fn return_lane(l: &mut Layout, x: i32, y: i32, z: i32, high: bool, delay: i32) -> i32 {
    let mut h = y;
    let mut dust = 0;
    for k in 0..=27 {
        let (start, stop) = if !high {
            (0, 0)
        } else {
            match k % 5 {
                0 => (if k == 0 { 0 } else { 2 }, -2),
                1 => (-2, -2),
                2 => (-2, if k == 27 { 0 } else { 2 }),
                _ => (2, 2),
            }
        };
        let mut dx = start;
        loop {
            let p = (x + dx, z + k);
            if k % 5 == 2 && dx == 0 && k < 27 {
                l.rep(
                    (p.0, h, p.1),
                    if high { EAST } else { SOUTH },
                    1 + (delay - 3 * (k / 5)).clamp(0, 3),
                    false,
                );
                dust = 0;
            } else {
                let step = high && h < y + 32;
                if step && dust % 2 == 1 {
                    h += 1;
                }
                l.on(
                    (p.0, h, p.1),
                    DUST,
                    if step && dust % 2 == 0 { GLASS } else { STONE },
                );
                dust += 1;
            }
            if dx == stop {
                break;
            }
            dx += if stop > start { 1 } else { -1 };
        }
    }
    assert_eq!(h, if high { y + 32 } else { y });
    h
}
