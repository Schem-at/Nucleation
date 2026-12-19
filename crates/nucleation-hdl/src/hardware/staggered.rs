//! Physical tiles for two-block-pitch register columns.
//!
//! The select plane tests one address bit per two Y levels. Each word sums
//! its mismatches on a descending 2x2 dust spiral. Adjacent spirals start
//! half a turn apart so the solid steps themselves isolate the columns.
//! Address zero intentionally has no storage.

use crate::{
    pla::{repeater, DUST, LEVER_OFF, TORCH},
    routing::TARGET,
    HdlError, Tile,
};
const ADDR: &str = "minecraft:orange_concrete";
const SELECT: &str = "minecraft:purple_concrete";
const DATA: &str = "minecraft:cyan_concrete";
const CELL: &str = "minecraft:blue_concrete";
const HIGH: &str = "minecraft:redstone_block";
const UP: &str = "minecraft:light_blue_stained_glass";
const LOCK: &str = "minecraft:magenta_concrete";
const WEST: &str = "minecraft:redstone_wall_torch[facing=west,lit=true]";
type P = (i32, i32, i32);
fn put(t: &mut Tile, p: P, s: &str) {
    if let Some(prev) = t.build.cells.insert(p, s.into()) {
        assert_eq!(prev, s, "at {p:?}");
    }
}
fn on(t: &mut Tile, (x, y, z): P, s: &str, f: &str) {
    put(t, (x, y - 1, z), f);
    put(t, (x, y, z), s);
}
fn pin(t: &mut Tile, p: P, s: &str, f: &str) {
    on(t, p, LEVER_OFF, f);
    t.inputs.entry(s.into()).or_default().push(p);
}
fn tap(t: &mut Tile, p: P, s: &str) {
    t.outputs.entry(s.into()).or_default().push(p);
}
fn position(k: i32) -> i32 {
    30 * (k / 12) + 2 * (k % 12) + if k % 12 >= 6 { 2 } else { 0 }
}
/// A five-bit address drives 31 active-low outputs. Bit 0 of `reject`
/// corresponds to address 1. Address 0 leaves every line high. Outputs
/// are dust contacts, not clock signals. Wait for the rails to settle
/// before sampling or asserting a write strobe.
pub fn spiral_decoder() -> Tile {
    let mut t = Tile::default();
    decode(&mut t, 31, false);
    t
}

fn decode(t: &mut Tile, n: i32, bank: bool) {
    let rows = if bank { 4 } else { 5 };
    let rep = repeater("north");
    for bit in 0..rows {
        let y = 1 + bit * 2;
        let enable = bank && bit == 3;
        pin(
            t,
            (11, y, -1),
            if enable { "write" } else { "address" },
            ADDR,
        );
        for z in 0..=position(n - 1) + 1 {
            // Refresh in a gap between groups, never in a literal tap.
            let refresh = z % 15 == 12;
            on(t, (11, y, z), if refresh { &rep } else { DUST }, ADDR);
        }
    }
    for k in 0..n {
        let z = position(k);
        let x = 9 - k % 2;
        // A high literal uses a wall torch on the rail support or a
        // one-cell spur. A low literal drives the step with a repeater.
        // The uppermost step is needed only when the last repeater
        // powers its support from the side.
        let extra = !bank && k % 2 == 1 && k + 1 < 16;
        for i in 0..2 * rows + i32::from(extra) {
            let a = if matches!(i % 4, 0 | 1) { x } else { 17 - x };
            let b = z + i32::from(matches!(i % 4, 1 | 2));
            on(t, (a, i, b), DUST, SELECT);
        }
        tap(t, (x, 0, z), "reject");
        for bit in 0..rows {
            let y = 1 + bit * 2;
            let want_one = (k + 1) & (1 << bit) != 0 || (bank && bit == 3);
            if want_one {
                let b = z + bit % 2;
                if k % 2 == bit % 2 {
                    put(t, (10, y - 1, b), WEST);
                } else {
                    on(t, (10, y, b), DUST, ADDR);
                    put(t, (9, y - 1, b), WEST);
                }
            } else {
                on(t, (10, y, z + 1 - bit % 2), &repeater("east"), ADDR);
            }
        }
    }
}
/// Six parallel-output words, one to eight bits each. Address 1 selects
/// `q1`, through 6 selecting `q6`. Addresses 0 and 7 ignore writes.
/// Set `data` and `address` with `write` low, wait 12 game ticks, drive
/// `write` high for 12, then low for 12 before changing the inputs.
/// This is a level-sensitive write port. Each q pin is a storage
/// repeater driving a solid contact to the west.
pub fn staggered_bank(width: usize) -> Result<Tile, HdlError> {
    if !(1..=8).contains(&width) {
        return Err(HdlError::Layout(
            "staggered bank requires 1..=8 bits per word".into(),
        ));
    }
    let bits = width as i32;
    let mut t = Tile::default();
    fill_bank(&mut t, bits);
    Ok(t)
}

fn fill_bank(t: &mut Tile, bits: i32) {
    decode(t, 6, true);
    for i in 0..6 {
        let z = 2 * i;
        let y0 = 1 - i;
        // Finish each spiral at the height of its staggered word.
        // The tuple is (absolute X, relative Y, offset from word Z).
        let tail: &[(i32, i32, i32)] = match i {
            0 => &[(8, 0, 0)],
            1 => &[],
            2 => &[(8, -1, 0)],
            3 => &[(9, -1, 0), (9, -2, 1), (8, -3, 1), (8, -3, 0)],
            4 => &[(8, -1, 0), (8, -2, 1), (9, -3, 1), (9, -4, 0), (8, -5, 0)],
            _ => &[(9, -1, 0), (9, -2, 1), (8, -3, 1), (8, -4, 0)],
        };
        for &(x, y, dz) in tail {
            on(t, (x, y, z + dz), DUST, SELECT);
        }
        on(t, (7, y0 - 1, z), DUST, SELECT);
        on(t, (6, y0, z), TORCH, SELECT);
        tap(t, (5, y0, z), "select");
        // Keep the two-block bit pitch while shifting each word down
        // one block. The lock reference of the next word doubles as
        // the floor of the storage repeater above it.
        for j in 0..bits {
            let y = y0 + 2 * j;
            put(t, (-1, y, z), CELL);
            put(t, (0, y, z), &repeater("east"));
            tap(t, (0, y, z), &format!("q{}", i + 1));
            on(
                t,
                (0, y, z - 1),
                "minecraft:comparator[facing=north,mode=subtract,powered=false]",
                LOCK,
            );
            // A constant 15 replaces the source build’s signal-1 barrel.
            // The adjacent compare gate passes exactly 0 or 15, so the
            // subtract comparator still locks iff that gate is low.
            put(t, (0, y, z - 2), HIGH);
            put(t, (1, y, z), TARGET);
            on(
                t,
                (1, y, z - 1),
                "minecraft:comparator[facing=east,mode=compare,powered=false]",
                LOCK,
            );
            put(t, (1, y, z - 2), HIGH);
            on(t, (2, y, z), DUST, if j == 0 || i == 0 { DATA } else { UP });
            put(t, (2, y, z - 1), LOCK);
            put(t, (2, y, z + 1), DUST);
            on(t, (3, y, z - 1), DUST, LOCK);
            on(t, (4, y, z - 1), &repeater("east"), LOCK);
            put(t, (5, y, z - 1), TARGET);
            on(t, (5, y, z), DUST, if j == 0 { SELECT } else { UP });
            if j + 1 < bits {
                on(t, (4, y + 1, z), DUST, UP);
            }
            // Cap the final landing so the select line cannot climb into D.
            if j + 1 == bits {
                put(t, (3, y + 1, z - 1), LOCK);
            }
            if i == 5 {
                on(t, (2, y, 12), &repeater("south"), DATA);
                pin(t, (2, y, 13), "data", DATA);
            }
        }
    }
    // The two boundary columns have no neighbor to supply their floors.
    for i in 0..6 {
        for j in 0..bits {
            let y = 1 - i + 2 * j;
            t.build
                .cells
                .entry((0, y - 1, 2 * i))
                .or_insert_with(|| CELL.into());
            t.build
                .cells
                .entry((2, y - 1, 2 * i + 1))
                .or_insert_with(|| DATA.into());
        }
    }
}
