//! Compact procedural 3D vertical redstone routing primitives.
//!
//! Provides high-density vertical signal risers and downward drops with exact
//! `<= 14`-step internal repeater spacing (`strength 15 -> 1`):
//!
//! - [`glow_riser_up`]: ultra-compact **2×1** alternating `minecraft:glowstone` /
//!   `minecraft:glass` vertical upward riser (`1` block wide along the array pitch axis,
//!   minimum safe parallel pitch = **2** blocks), with 1-block-wide inline repeater refresh
//!   blisters every `<= 14` vertical steps.
//! - [`glass_tower_up`]: **3×2** glass+dust upward spiral tower with internal flat repeater
//!   landings every `<= 14` vertical steps (minimum safe pitch: `3` along Z, `4` along X).
//! - [`spiral_drop_down`]: **3×3** hollow-center solid-block downward spiral staircase with
//!   internal flat repeater landings every `<= 14` vertical steps and zero self-shorting
//!   (minimum safe pitch: `4` along X or Z).
//! - [`glow_riser_array_up`], [`glass_tower_array_up`], [`spiral_drop_array_down`], and
//!   [`horizontal_to_vertical_bus`]: tightly packed multi-bit vertical bus converters.

use crate::{
    hardware::Point,
    pla::{repeater, DUST},
    HdlError, Tile,
};

const GLASS: &str = "minecraft:glass";
const GLOWSTONE: &str = "minecraft:glowstone";
const FLOOR: &str = "minecraft:light_gray_concrete";

/// Footprint `(width, depth)` of [`glow_riser_up`] along `(pitch_axis, stack_axis)` excluding
/// entry/exit stubs and inline repeater blisters.
pub const GLOW_RISER_FOOTPRINT: (i32, i32) = (1, 2);
/// Minimum crosstalk-free parallel pitch for [`glow_riser_up`] risers (1-wide + 1 air gap).
pub const GLOW_RISER_MIN_PITCH: i32 = 2;

/// Footprint `(dx, dz)` of [`glass_tower_up`] excluding entry/exit stubs.
pub const GLASS_TOWER_FOOTPRINT: (i32, i32) = (3, 2);
/// Minimum crosstalk-free X pitch for parallel [`glass_tower_up`] towers (3-wide + 1 air gap).
pub const GLASS_TOWER_MIN_PITCH_X: i32 = 4;
/// Minimum crosstalk-free Z pitch for parallel [`glass_tower_up`] towers (2-deep + 1 air gap).
pub const GLASS_TOWER_MIN_PITCH_Z: i32 = 3;

/// Footprint `(dx, dz)` of [`spiral_drop_down`] excluding entry/exit stubs.
pub const SPIRAL_DROP_FOOTPRINT: (i32, i32) = (3, 3);
/// Minimum crosstalk-free X pitch for parallel [`spiral_drop_down`] towers (3-wide + 1 air gap).
pub const SPIRAL_DROP_MIN_PITCH_X: i32 = 4;
/// Minimum crosstalk-free Z pitch for parallel [`spiral_drop_down`] towers (3-deep + 1 air gap).
pub const SPIRAL_DROP_MIN_PITCH_Z: i32 = 4;

/// Cardinal horizontal direction for tower entry/exit stubs and routing primitives.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Dir {
    /// `-Z` direction.
    North,
    /// `+Z` direction.
    South,
    /// `+X` direction.
    East,
    /// `-X` direction.
    West,
}

impl Dir {
    /// Unit horizontal vector `(dx, dz)` pointing in this direction.
    pub const fn delta(self) -> (i32, i32) {
        match self {
            Dir::North => (0, -1),
            Dir::South => (0, 1),
            Dir::East => (1, 0),
            Dir::West => (-1, 0),
        }
    }

    /// Convert a cardinal unit vector `(dx, dz)` to a [`Dir`], or `None` if non-unit/diagonal.
    pub const fn from_delta(dx: i32, dz: i32) -> Option<Self> {
        match (dx, dz) {
            (0, -1) => Some(Dir::North),
            (0, 1) => Some(Dir::South),
            (1, 0) => Some(Dir::East),
            (-1, 0) => Some(Dir::West),
            _ => None,
        }
    }

    /// Opposite cardinal direction.
    pub const fn opposite(self) -> Self {
        match self {
            Dir::North => Dir::South,
            Dir::South => Dir::North,
            Dir::East => Dir::West,
            Dir::West => Dir::East,
        }
    }

    /// Minecraft repeater `facing=` string for a signal travelling **toward** `self`.
    /// (Minecraft names repeaters after their input side.)
    pub const fn repeater_toward(self) -> &'static str {
        match self {
            Dir::East => "west",
            Dir::West => "east",
            Dir::South => "north",
            Dir::North => "south",
        }
    }

    /// Minecraft `redstone_wall_torch[facing=...]` string for a torch mounted on the
    /// `self` face of its support block (pointing outward toward `self`).
    pub const fn wall_torch_facing(self) -> &'static str {
        match self {
            Dir::North => "north",
            Dir::South => "south",
            Dir::East => "east",
            Dir::West => "west",
        }
    }
}

/// Entry/exit contact coordinates and propagation timing for a built vertical tower or riser.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TowerEndpoints {
    /// Input dust contact point at the tower entry stub.
    pub entry: Point,
    /// Power-15 output dust contact point at the tower exit stub.
    pub exit: Point,
    /// Total repeaters placed along the tower (entry + internal + exit).
    pub repeaters: usize,
    /// Total propagation delay in game ticks (`2 * repeaters`).
    pub delay_gt: u32,
}

/// Vertical riser style for [`horizontal_to_vertical_bus`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RiserStyle {
    /// 2×1 alternating glowstone/glass riser at minimum safe pitch `2`.
    GlowRiser,
    /// 3×2 glass+dust spiral tower at minimum safe pitch `3` (Z) / `4` (X).
    GlassTower,
}

fn err(msg: impl Into<String>) -> HdlError {
    HdlError::Layout(msg.into())
}

/// Largest absolute coordinate of a Minecraft world. Geometry inside it can
/// be offset freely without leaving the range of `i32`.
const WORLD_LIMIT: i32 = 30_000_000;
/// Longest single wire or tower. Runs are planned cell by cell, so a stray
/// coordinate must not fill the memory first.
const MAX_RUN: i64 = 1 << 20;

pub(super) fn check_world(points: &[Point]) -> Result<(), HdlError> {
    let inside = |v: i32| (-WORLD_LIMIT..=WORLD_LIMIT).contains(&v);
    match points.iter().find(|p| !(inside(p.0) && inside(p.1) && inside(p.2))) {
        Some(p) => Err(err(format!("{p:?} is outside +/-{WORLD_LIMIT}"))),
        None => Ok(()),
    }
}

/// Refuse waypoints outside the world and runs too long to build.
pub(super) fn check_run(name: &str, points: &[Point]) -> Result<(), HdlError> {
    check_world(points)?;
    let span = |a: i32, b: i32| i64::from(a.abs_diff(b));
    let length: i64 = points
        .windows(2)
        .map(|w| span(w[0].0, w[1].0) + span(w[0].1, w[1].1) + span(w[0].2, w[1].2))
        .sum();
    if length > MAX_RUN {
        return Err(err(format!("{name} is {length} blocks long, more than {MAX_RUN}")));
    }
    Ok(())
}

fn put(tile: &mut Tile, p: Point, block: &str) -> Result<(), HdlError> {
    if let Some(prev) = tile.build.cells.insert(p, block.to_owned()) {
        return Err(err(format!("vert collision at {p:?}: {prev} vs {block}")));
    }
    Ok(())
}

fn put_on(tile: &mut Tile, (x, y, z): Point, floor: &str, block: &str) -> Result<(), HdlError> {
    put(tile, (x, y - 1, z), floor)?;
    put(tile, (x, y, z), block)
}

fn put_dust(tile: &mut Tile, p: Point, floor: &str, label: &str) -> Result<(), HdlError> {
    put_on(tile, p, floor, DUST)?;
    tile.build.labels.insert(p, label.to_owned());
    Ok(())
}

// ============================================================================
// 1. 2×1 alternating glowstone/glass vertical upward riser (`glow_riser_up`)
// ============================================================================

#[derive(Clone, Copy)]
enum GlowStep {
    /// Solid entry boost at `y_lo` (strongly powered by entry repeater) to shift parity by 1.
    SolidBoost(usize),
    /// Dust cell at `(col, y)` sitting on `GLOWSTONE` (col 0) or `GLASS` (col 1).
    Dust(usize, i32),
    /// Dust cell at `(col, y)` sitting directly on top of a `SolidBoost` block (no extra floor).
    DustOnBoost(usize, i32),
    /// 1-block-wide inline repeater refresh blister launched from `(col=0, y)` toward `-axis`:
    /// - `(neg1, y)`: repeater pointing `-axis` (on `GLASS` at `y - 1`)
    /// - `(neg2, y)`: `FLOOR` (strongly powered to 15)
    /// - `(neg2, y + 1)`: `DUST` (ss=15)
    /// - `(neg1, y + 2)`: `DUST` (ss=14, on `GLASS` at `y + 1`)
    /// - `(col0, y + 3)`: `DUST` (ss=13, on `GLOWSTONE` at `y + 2`)
    Blister(i32),
}

fn plan_glow_up(
    y_lo: i32,
    y_hi: i32,
    start_col: usize,
    target_col: Option<usize>,
    start_parity: bool,
    rep_thresh: usize,
    min_blister_clearance: i32,
) -> Result<(Vec<GlowStep>, usize, usize), HdlError> {
    let mut seq = Vec::new();
    let mut col = start_col;
    let mut y = y_lo;
    let mut age: usize;
    let mut internal_reps: usize = 0;

    if start_parity {
        // Entry repeater strongly powers SOLID at `(start_col, y_lo)`; dust sits directly on top at `y_lo + 1`.
        if y_hi < y_lo + 1 {
            return Err(err("glow_riser_up parity boost requires y_hi >= y_lo + 1"));
        }
        seq.push(GlowStep::SolidBoost(col));
        y = y_lo + 1;
        age = 1; // ss = 15 on top of strongly powered solid block
        seq.push(GlowStep::DustOnBoost(col, y));
    } else {
        age = 1; // ss = 15 directly from entry repeater
        seq.push(GlowStep::Dust(col, y));
    }

    while y < y_hi {
        let rem = y_hi - y;
        if col == 0 && rem >= min_blister_clearance {
            let need_blister_eventually = age + (rem as usize) > 15;
            let next_col0_ok = age + 2 <= 15 && (rem - 2) >= min_blister_clearance;
            let trigger = (need_blister_eventually && !next_col0_ok)
                || (need_blister_eventually && age >= rep_thresh);
            if trigger {
                seq.push(GlowStep::Blister(y));
                internal_reps += 1;
                y += 3;
                col = 0;
                age = 3; // neg2@y+1 is 15 (age 1), neg1@y+2 is 14 (age 2), col0@y+3 is 13 (age 3)
                continue;
            }
        }
        col = 1 - col;
        y += 1;
        age += 1;
        if age > 15 {
            return Err(err(format!("glow_riser_up exceeded strength at y={y}")));
        }
        seq.push(GlowStep::Dust(col, y));
    }

    if let Some(want) = target_col {
        if col != want {
            return Err(err("glow_riser_up parity mismatch"));
        }
    }
    Ok((seq, col, internal_reps))
}

/// Build an ultra-compact **2×1** alternating `minecraft:glowstone` / `minecraft:glass` vertical
/// upward riser climbing from `y_lo` to `y_hi` (`y_hi > y_lo`) with 1-block-wide inline repeater
/// refresh blisters every `<= 14` vertical steps (`strength 15 -> 1`).
///
/// Orientation is chosen from `entry_from` so parallel risers pack at **pitch = 2**:
/// - `entry_from` in `{North, South}`: 1 block wide in X (`x..=x`), 2 blocks deep in Z (`z..=z+1`)
///   — safe parallel X pitch is **2**.
/// - `entry_from` in `{West, East}`: 2 blocks wide in X (`x..=x+1`), 1 block deep in Z (`z..=z`)
///   — safe parallel Z pitch is **2**.
///
/// Places an entry stub (`entry` dust + inward repeater) on the `entry_from` side at `y_lo` and
/// an exit stub (outward repeater + power-15 `exit` dust) on the `exit_to` side at `y_hi`.
#[allow(clippy::too_many_arguments)]
pub fn glow_riser_up(
    tile: &mut Tile,
    label: &str,
    x: i32,
    z: i32,
    y_lo: i32,
    y_hi: i32,
    entry_from: Dir,
    exit_to: Dir,
) -> Result<TowerEndpoints, HdlError> {
    if y_hi <= y_lo {
        return Err(err(format!(
            "glow_riser_up {label}: y_hi ({y_hi}) must exceed y_lo ({y_lo})"
        )));
    }
    check_run(label, &[(x, y_lo, z), (x, y_hi, z)])?;
    if entry_from == exit_to && y_hi - y_lo < 2 {
        return Err(err(format!(
            "glow_riser_up {label}: same-side entry/exit ({entry_from:?}) requires height >= 2"
        )));
    }

    // Shaft axis follows `entry_from` so the riser stays strictly 1 block wide along the pitch axis.
    let along_z = matches!(entry_from, Dir::North | Dir::South);
    let col_xz = |c: i32| -> (i32, i32) {
        if along_z {
            (x, z + c)
        } else {
            (x + c, z)
        }
    };
    let blister_dir = if along_z { Dir::North } else { Dir::West };
    let start_col = match entry_from {
        Dir::North | Dir::West => 0,
        Dir::South | Dir::East => 1,
    };
    let target_col = match (along_z, exit_to) {
        (true, Dir::North) | (false, Dir::West) => Some(0),
        (true, Dir::South) | (false, Dir::East) => Some(1),
        // Perpendicular exits are exposed on both `col0` and `col1`.
        _ => None,
    };
    // If exiting on the blister side (`neg1`/`neg2`), require 4 vertical levels so `neg1@y+2` dust
    // clears `exit_rep`'s floor at `neg1@y_hi-1`. Otherwise 3 levels suffices.
    let min_blister_clearance = if exit_to == blister_dir { 4 } else { 3 };

    let mut chosen = None;
    'search: for rep_thresh in [14, 13, 12, 11, 10] {
        for start_parity in [false, true] {
            if let Ok(plan) = plan_glow_up(
                y_lo,
                y_hi,
                start_col,
                target_col,
                start_parity,
                rep_thresh,
                min_blister_clearance,
            ) {
                chosen = Some(plan);
                break 'search;
            }
        }
    }
    let (seq, end_col, internal_reps) = chosen
        .ok_or_else(|| err(format!("glow_riser_up {label}: failed to plan {y_lo}..{y_hi}")))?;

    // Entry stub: `entry` dust -> inward repeater -> `start_col` at `y_lo`.
    let (sx, sz) = col_xz(start_col as i32);
    let (edx, edz) = entry_from.delta();
    let entry_rep = (sx + edx, y_lo, sz + edz);
    let entry = (sx + 2 * edx, y_lo, sz + 2 * edz);
    put_dust(tile, entry, FLOOR, label)?;
    put_on(
        tile,
        entry_rep,
        FLOOR,
        &repeater(entry_from.opposite().repeater_toward()),
    )?;

    // Emit alternating glowstone/glass riser body and inline 1-wide repeater blisters.
    let blister_rep_face = blister_dir.repeater_toward();
    for step in seq {
        match step {
            GlowStep::SolidBoost(c) => {
                let (cx, cz) = col_xz(c as i32);
                put(tile, (cx, y_lo, cz), FLOOR)?;
            }
            GlowStep::DustOnBoost(c, y) => {
                let (cx, cz) = col_xz(c as i32);
                put(tile, (cx, y, cz), DUST)?;
                tile.build.labels.insert((cx, y, cz), label.to_owned());
            }
            GlowStep::Dust(c, y) => {
                let (cx, cz) = col_xz(c as i32);
                let floor = if c == 0 { GLOWSTONE } else { GLASS };
                put_dust(tile, (cx, y, cz), floor, label)?;
            }
            GlowStep::Blister(y) => {
                let (n1x, n1z) = col_xz(-1);
                let (n2x, n2z) = col_xz(-2);
                let (c0x, c0z) = col_xz(0);
                // Repeater at `(neg1, y)` driven by dust at `(col0, y)`.
                put_on(tile, (n1x, y, n1z), GLASS, &repeater(blister_rep_face))?;
                // Strongly powered solid block at `(neg2, y)` drives dust on top at `y + 1` (ss=15).
                put(tile, (n2x, y, n2z), FLOOR)?;
                put(tile, (n2x, y + 1, n2z), DUST)?;
                tile.build.labels.insert((n2x, y + 1, n2z), label.to_owned());
                // Step back onto the 2×1 shaft via `(neg1, y + 2)` (ss=14) and `(col0, y + 3)` (ss=13).
                put_dust(tile, (n1x, y + 2, n1z), GLASS, label)?;
                put_dust(tile, (c0x, y + 3, c0z), GLOWSTONE, label)?;
            }
        }
    }

    // Exit stub: `end_col` at `y_hi` -> outward repeater -> power-15 `exit` dust.
    let (tx, tz) = col_xz(end_col as i32);
    let (odx, odz) = exit_to.delta();
    let exit_rep = (tx + odx, y_hi, tz + odz);
    let exit = (tx + 2 * odx, y_hi, tz + 2 * odz);
    put_on(tile, exit_rep, FLOOR, &repeater(exit_to.repeater_toward()))?;
    put_dust(tile, exit, FLOOR, label)?;

    let repeaters = 2 + internal_reps;
    Ok(TowerEndpoints {
        entry,
        exit,
        repeaters,
        delay_gt: (repeaters as u32) * 2,
    })
}

// ============================================================================
// 2. 3×2 glass+dust upward spiral tower (`glass_tower_up`)
// ============================================================================

// 6-cell clockwise perimeter of the 3x2 glass tower:
//   P0=(0,0) -> P1=(1,0) -> P2=(2,0) -> P3=(2,1) -> P4=(1,1) -> P5=(0,1)
const GLASS_RING: [(i32, i32); 6] = [(0, 0), (1, 0), (2, 0), (2, 1), (1, 1), (0, 1)];

fn glass_entry_idx(from: Dir) -> usize {
    match from {
        Dir::West => 0,  // (0,0)
        Dir::North => 1, // (1,0)
        Dir::East => 3,  // (2,1)
        Dir::South => 4, // (1,1)
    }
}

fn glass_exit_idx(to: Dir) -> usize {
    match to {
        Dir::East => 2,  // (2,0) — aligns on same Z as West entry
        Dir::South => 4, // (1,1) — aligns on same X as North entry
        Dir::West => 5,  // (0,1) — aligns on same Z as East entry
        Dir::North => 1, // (1,0) — aligns on same X as South entry
    }
}

#[derive(Clone, Copy)]
enum StepKind {
    Dust,
    Repeater(&'static str),
}

fn plan_glass_up(
    y_lo: i32,
    y_hi: i32,
    start_k: usize,
    target_k: usize,
    flat_bot: usize,
    rep_thresh: usize,
) -> Result<(Vec<(usize, i32, StepKind)>, usize), HdlError> {
    let mut seq = Vec::new();
    let mut k = start_k;
    let mut y = y_lo;
    // Strength starts at 15 (`age = 1`) on the first tower cell (driven by entry repeater).
    let mut age: usize = 1;
    let mut internal_reps: usize = 0;
    seq.push((k, y, StepKind::Dust));

    for _ in 0..flat_bot {
        k = (k + 1) % 6;
        age += 1;
        seq.push((k, y, StepKind::Dust));
    }

    // Climb to `y_hi`, placing internal flat repeaters on `P1` (`facing=west`) or `P4` (`facing=east`).
    // Straight starts `P0`/`P3` recur every 3 steps; triggering at `rep_thresh = 13` refreshes every
    // 12..=14 steps (strength 1..=3 entering each repeater) — strictly <= 14-step spacing.
    while y < y_hi {
        let on_straight_start = k == 0 || k == 3;
        if on_straight_start && age >= rep_thresh && y_hi - y >= 2 {
            let rep_face = if k == 0 { "west" } else { "east" };
            k = (k + 1) % 6;
            seq.push((k, y, StepKind::Repeater(rep_face)));
            internal_reps += 1;
            k = (k + 1) % 6;
            seq.push((k, y, StepKind::Dust));
            age = 1;
            continue;
        }
        k = (k + 1) % 6;
        y += 1;
        age += 1;
        if age > 15 {
            return Err(err(format!("glass_tower_up exceeded strength at y={y}")));
        }
        seq.push((k, y, StepKind::Dust));
    }

    // Finish flat at `y_hi` until reaching `target_k`.
    let rem = (target_k + 6 - k) % 6;
    let mut left = rem;
    while left > 0 {
        if (k == 0 || k == 3) && left >= 2 && age + left > 15 {
            let rep_face = if k == 0 { "west" } else { "east" };
            k = (k + 1) % 6;
            seq.push((k, y, StepKind::Repeater(rep_face)));
            internal_reps += 1;
            k = (k + 1) % 6;
            seq.push((k, y, StepKind::Dust));
            age = 1;
            left -= 2;
        } else {
            k = (k + 1) % 6;
            age += 1;
            if age > 15 {
                return Err(err("glass_tower_up exceeded strength on top landing"));
            }
            seq.push((k, y, StepKind::Dust));
            left -= 1;
        }
    }
    Ok((seq, internal_reps))
}

/// Build a compact **3×2** glass+dust upward spiral tower at `(x..=x+2, z..=z+1)` climbing
/// from `y_lo` to `y_hi` (`y_hi > y_lo`), with automatic internal flat repeater landings
/// every `<= 14` vertical steps (`strength 15 -> 1`).
///
/// Places an entry stub (`entry` dust + inward repeater) on the `entry_from` side at `y_lo`
/// and an exit stub (outward repeater + power-15 `exit` dust) on the `exit_to` side at `y_hi`.
#[allow(clippy::too_many_arguments)]
pub fn glass_tower_up(
    tile: &mut Tile,
    label: &str,
    x: i32,
    z: i32,
    y_lo: i32,
    y_hi: i32,
    entry_from: Dir,
    exit_to: Dir,
) -> Result<TowerEndpoints, HdlError> {
    if y_hi <= y_lo {
        return Err(err(format!(
            "glass_tower_up {label}: y_hi ({y_hi}) must exceed y_lo ({y_lo})"
        )));
    }
    check_run(label, &[(x, y_lo, z), (x, y_hi, z)])?;
    let start_k = glass_entry_idx(entry_from);
    let target_k = glass_exit_idx(exit_to);

    // Prefer highest `rep_thresh` (13..=9, refreshing every <= 14 steps) with `top_len <= 3`
    // so the top flat walk stays clear of `y_hi - 1`.
    let mut chosen = None;
    'search: for rep_thresh in [13, 12, 11, 10, 9] {
        for flat_bot in 0..=3 {
            if let Ok((seq, internal_reps)) =
                plan_glass_up(y_lo, y_hi, start_k, target_k, flat_bot, rep_thresh)
            {
                let top_len = seq.iter().rev().take_while(|&&(_, y, _)| y == y_hi).count();
                if top_len <= 3 {
                    chosen = Some((seq, internal_reps));
                    break 'search;
                }
            }
        }
    }
    let (seq, internal_reps) = chosen
        .ok_or_else(|| err(format!("glass_tower_up {label}: failed to plan {y_lo}..{y_hi}")))?;

    let (sx, sz) = GLASS_RING[start_k];
    let (edx, edz) = entry_from.delta();
    let entry_rep = (x + sx + edx, y_lo, z + sz + edz);
    let entry = (x + sx + 2 * edx, y_lo, z + sz + 2 * edz);
    put_dust(tile, entry, FLOOR, label)?;
    put_on(
        tile,
        entry_rep,
        FLOOR,
        &repeater(entry_from.opposite().repeater_toward()),
    )?;

    for (k, y, kind) in seq {
        let (rx, rz) = GLASS_RING[k];
        let p = (x + rx, y, z + rz);
        match kind {
            StepKind::Dust => put_dust(tile, p, GLASS, label)?,
            StepKind::Repeater(facing) => put_on(tile, p, GLASS, &repeater(facing))?,
        }
    }

    let (tx, tz) = GLASS_RING[target_k];
    let (odx, odz) = exit_to.delta();
    let exit_rep = (x + tx + odx, y_hi, z + tz + odz);
    let exit = (x + tx + 2 * odx, y_hi, z + tz + 2 * odz);
    put_on(tile, exit_rep, FLOOR, &repeater(exit_to.repeater_toward()))?;
    put_dust(tile, exit, FLOOR, label)?;

    let repeaters = 2 + internal_reps;
    Ok(TowerEndpoints {
        entry,
        exit,
        repeaters,
        delay_gt: (repeaters as u32) * 2,
    })
}

// ============================================================================
// 3. 3×3 hollow-center solid downward spiral staircase (`spiral_drop_down`)
// ============================================================================

// 8-cell hollow clockwise perimeter of the 3x3 downward spiral (center (1,1) stays empty air):
//   Q0=(0,0) -> Q1=(1,0) -> Q2=(2,0) -> Q3=(2,1) -> Q4=(2,2) -> Q5=(1,2) -> Q6=(0,2) -> Q7=(0,1)
const DROP_RING: [(i32, i32); 8] = [
    (0, 0),
    (1, 0),
    (2, 0),
    (2, 1),
    (2, 2),
    (1, 2),
    (0, 2),
    (0, 1),
];

fn drop_edge_idx(dir: Dir) -> usize {
    match dir {
        Dir::North => 1, // (1,0)
        Dir::East => 3,  // (2,1)
        Dir::South => 5, // (1,2)
        Dir::West => 7,  // (0,1)
    }
}

fn drop_corner_rep_facing(corner_k: usize) -> Option<&'static str> {
    match corner_k {
        0 => Some("west"),  // Q0 -> Q1 (eastbound) -> Q2
        2 => Some("north"), // Q2 -> Q3 (southbound) -> Q4
        4 => Some("east"),  // Q4 -> Q5 (westbound) -> Q6
        6 => Some("south"), // Q6 -> Q7 (northbound) -> Q0
        _ => None,
    }
}

fn plan_spiral_down(
    y_hi: i32,
    y_lo: i32,
    start_k: usize,
    target_k: usize,
    flat_top: usize,
    rep_thresh: usize,
) -> Result<(Vec<(usize, i32, StepKind)>, usize), HdlError> {
    let mut seq = Vec::new();
    let mut k = start_k;
    let mut y = y_hi;
    let mut age: usize = 1;
    let mut internal_reps: usize = 0;
    seq.push((k, y, StepKind::Dust));

    for _ in 0..flat_top {
        k = (k + 1) % 8;
        age += 1;
        seq.push((k, y, StepKind::Dust));
    }

    // Descend to `y_lo`. Corners (Q0/Q2/Q4/Q6) recur every 2 steps; `rep_thresh = 14` refreshes
    // every 13..=14 steps (strength 1..=2 entering repeater) while maintaining >= 6-block vertical
    // separation between turns (zero self-shorting).
    while y > y_lo {
        if let Some(rep_face) = drop_corner_rep_facing(k) {
            if age >= rep_thresh && y - y_lo >= 2 {
                k = (k + 1) % 8;
                seq.push((k, y, StepKind::Repeater(rep_face)));
                internal_reps += 1;
                k = (k + 1) % 8;
                seq.push((k, y, StepKind::Dust));
                age = 1;
                continue;
            }
        }
        k = (k + 1) % 8;
        y -= 1;
        age += 1;
        if age > 15 {
            return Err(err(format!("spiral_drop_down exceeded strength at y={y}")));
        }
        seq.push((k, y, StepKind::Dust));
    }

    let rem = (target_k + 8 - k) % 8;
    let mut left = rem;
    while left > 0 {
        if let Some(rep_face) = drop_corner_rep_facing(k) {
            if left >= 2 && age + left > 15 {
                k = (k + 1) % 8;
                seq.push((k, y, StepKind::Repeater(rep_face)));
                internal_reps += 1;
                k = (k + 1) % 8;
                seq.push((k, y, StepKind::Dust));
                age = 1;
                left -= 2;
                continue;
            }
        }
        k = (k + 1) % 8;
        age += 1;
        if age > 15 {
            return Err(err("spiral_drop_down exceeded strength on bottom landing"));
        }
        seq.push((k, y, StepKind::Dust));
        left -= 1;
    }
    Ok((seq, internal_reps))
}

/// Build a compact **3×3** hollow-center solid-block downward spiral staircase at
/// `(x..=x+2, z..=z+2)` descending from `y_hi` to `y_lo` (`y_hi > y_lo`), with automatic
/// internal flat repeater landings every `<= 14` vertical steps (`strength 15 -> 1`).
///
/// The hollow `(x+1, y, z+1)` shaft and 6–8 block vertical separation between turns guarantee
/// zero self-shorting and clean 0→1 / 1→0 transitions.
#[allow(clippy::too_many_arguments)]
pub fn spiral_drop_down(
    tile: &mut Tile,
    label: &str,
    x: i32,
    z: i32,
    y_hi: i32,
    y_lo: i32,
    entry_from: Dir,
    exit_to: Dir,
) -> Result<TowerEndpoints, HdlError> {
    if y_hi <= y_lo {
        return Err(err(format!(
            "spiral_drop_down {label}: y_hi ({y_hi}) must exceed y_lo ({y_lo})"
        )));
    }
    check_run(label, &[(x, y_lo, z), (x, y_hi, z)])?;
    let start_k = drop_edge_idx(entry_from);
    let target_k = drop_edge_idx(exit_to);

    // Pick highest `rep_thresh` (up to 14) with `bot_len <= 4` so the bottom landing stays
    // >= 4 perimeter steps away from the `y_lo + 1` solid floor (zero collision).
    let mut chosen = None;
    'search: for rep_thresh in [14, 13, 12, 11, 10] {
        for flat_top in 0..=4 {
            if let Ok((seq, internal_reps)) =
                plan_spiral_down(y_hi, y_lo, start_k, target_k, flat_top, rep_thresh)
            {
                let bot_len = seq.iter().rev().take_while(|&&(_, y, _)| y == y_lo).count();
                if bot_len <= 4 {
                    chosen = Some((seq, internal_reps));
                    break 'search;
                }
            }
        }
    }
    let (seq, internal_reps) = chosen
        .ok_or_else(|| err(format!("spiral_drop_down {label}: failed to plan {y_hi}..{y_lo}")))?;

    let (sx, sz) = DROP_RING[start_k];
    let (edx, edz) = entry_from.delta();
    let entry_rep = (x + sx + edx, y_hi, z + sz + edz);
    let entry = (x + sx + 2 * edx, y_hi, z + sz + 2 * edz);
    put_dust(tile, entry, FLOOR, label)?;
    put_on(
        tile,
        entry_rep,
        FLOOR,
        &repeater(entry_from.opposite().repeater_toward()),
    )?;

    for (k, y, kind) in seq {
        let (rx, rz) = DROP_RING[k];
        let p = (x + rx, y, z + rz);
        match kind {
            StepKind::Dust => put_dust(tile, p, FLOOR, label)?,
            StepKind::Repeater(facing) => put_on(tile, p, FLOOR, &repeater(facing))?,
        }
    }

    let (tx, tz) = DROP_RING[target_k];
    let (odx, odz) = exit_to.delta();
    let exit_rep = (x + tx + odx, y_lo, z + tz + odz);
    let exit = (x + tx + 2 * odx, y_lo, z + tz + 2 * odz);
    put_on(tile, exit_rep, FLOOR, &repeater(exit_to.repeater_toward()))?;
    put_dust(tile, exit, FLOOR, label)?;

    let repeaters = 2 + internal_reps;
    Ok(TowerEndpoints {
        entry,
        exit,
        repeaters,
        delay_gt: (repeaters as u32) * 2,
    })
}

// ============================================================================
// 4. Parallel multi-bit array & bus helpers
// ============================================================================

/// Place `count` parallel [`glow_riser_up`] risers at minimum safe pitch (`2` along X for
/// North/South entry, or `2` along Z for West/East entry).
#[allow(clippy::too_many_arguments)]
pub fn glow_riser_array_up(
    tile: &mut Tile,
    prefix: &str,
    count: usize,
    x0: i32,
    z0: i32,
    y_lo: i32,
    y_hi: i32,
    entry_from: Dir,
    exit_to: Dir,
) -> Result<Vec<TowerEndpoints>, HdlError> {
    let pitch_along_x = matches!(entry_from, Dir::North | Dir::South);
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let (x, z) = if pitch_along_x {
            (x0 + i as i32 * GLOW_RISER_MIN_PITCH, z0)
        } else {
            (x0, z0 + i as i32 * GLOW_RISER_MIN_PITCH)
        };
        out.push(glow_riser_up(
            tile,
            &format!("{prefix}{i}"),
            x,
            z,
            y_lo,
            y_hi,
            entry_from,
            exit_to,
        )?);
    }
    Ok(out)
}

/// Place `count` parallel [`glass_tower_up`] towers at minimum safe pitch (`3` along Z for
/// West/East entry, or `4` along X for North/South entry).
#[allow(clippy::too_many_arguments)]
pub fn glass_tower_array_up(
    tile: &mut Tile,
    prefix: &str,
    count: usize,
    x0: i32,
    z0: i32,
    y_lo: i32,
    y_hi: i32,
    entry_from: Dir,
    exit_to: Dir,
) -> Result<Vec<TowerEndpoints>, HdlError> {
    let along_z = matches!(entry_from, Dir::West | Dir::East);
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let (x, z) = if along_z {
            (x0, z0 + i as i32 * GLASS_TOWER_MIN_PITCH_Z)
        } else {
            (x0 + i as i32 * GLASS_TOWER_MIN_PITCH_X, z0)
        };
        out.push(glass_tower_up(
            tile,
            &format!("{prefix}{i}"),
            x,
            z,
            y_lo,
            y_hi,
            entry_from,
            exit_to,
        )?);
    }
    Ok(out)
}

/// Place `count` parallel [`spiral_drop_down`] towers at minimum safe pitch (`4` along Z for
/// West/East entry, or `4` along X for North/South entry).
#[allow(clippy::too_many_arguments)]
pub fn spiral_drop_array_down(
    tile: &mut Tile,
    prefix: &str,
    count: usize,
    x0: i32,
    z0: i32,
    y_hi: i32,
    y_lo: i32,
    entry_from: Dir,
    exit_to: Dir,
) -> Result<Vec<TowerEndpoints>, HdlError> {
    let along_z = matches!(entry_from, Dir::West | Dir::East);
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let (x, z) = if along_z {
            (x0, z0 + i as i32 * SPIRAL_DROP_MIN_PITCH_Z)
        } else {
            (x0 + i as i32 * SPIRAL_DROP_MIN_PITCH_X, z0)
        };
        out.push(spiral_drop_down(
            tile,
            &format!("{prefix}{i}"),
            x,
            z,
            y_hi,
            y_lo,
            entry_from,
            exit_to,
        )?);
    }
    Ok(out)
}

/// Lift `count` horizontal lanes at `y_lo` straight up to a 2-block-Y-pitch vertical bus
/// (`y_hi = y_base + 2 * bit`), using either 2-pitch [`RiserStyle::GlowRiser`] or 3/4-pitch
/// [`RiserStyle::GlassTower`].
#[allow(clippy::too_many_arguments)]
pub fn horizontal_to_vertical_bus(
    tile: &mut Tile,
    prefix: &str,
    count: usize,
    x0: i32,
    z0: i32,
    y_lo: i32,
    y_base: i32,
    entry_from: Dir,
    exit_to: Dir,
    style: RiserStyle,
) -> Result<Vec<TowerEndpoints>, HdlError> {
    let mut out = Vec::with_capacity(count);
    for bit in 0..count {
        let y_hi = y_base + 2 * bit as i32;
        let label = format!("{prefix}{bit}");
        let ep = match style {
            RiserStyle::GlowRiser => {
                let pitch_along_x = matches!(entry_from, Dir::North | Dir::South);
                let (x, z) = if pitch_along_x {
                    (x0 + bit as i32 * GLOW_RISER_MIN_PITCH, z0)
                } else {
                    (x0, z0 + bit as i32 * GLOW_RISER_MIN_PITCH)
                };
                glow_riser_up(tile, &label, x, z, y_lo, y_hi, entry_from, exit_to)?
            }
            RiserStyle::GlassTower => {
                let along_z = matches!(entry_from, Dir::West | Dir::East);
                let (x, z) = if along_z {
                    (x0, z0 + bit as i32 * GLASS_TOWER_MIN_PITCH_Z)
                } else {
                    (x0 + bit as i32 * GLASS_TOWER_MIN_PITCH_X, z0)
                };
                glass_tower_up(tile, &label, x, z, y_lo, y_hi, entry_from, exit_to)?
            }
        };
        out.push(ep);
    }
    Ok(out)
}
