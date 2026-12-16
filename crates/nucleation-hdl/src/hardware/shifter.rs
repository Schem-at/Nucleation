//! Logarithmic bidirectional barrel shifter (`SLL`, `SRL`, `SRA`) at two-block pitch.
use super::{Hardware, Point, Tile};
use crate::{
    components::Component,
    pla::{repeater, DUST},
    HdlError,
};

const GLASS: &str = "minecraft:glass";
const SOLID: &str = "minecraft:purple_concrete";
const TREAD: &str = "minecraft:light_gray_concrete";
const SUBTRACT: &str = "minecraft:comparator[facing=west,mode=subtract,powered=false]";

/// Parameterized bidirectional logical/arithmetic barrel shifter (`width` power of two, `2..=64`).
///
/// - `enable = 0` -> `y = 0` (safe to wire-OR onto a shared writeback bus)
/// - `enable = 1, right = 0` -> logical left shift (`a << shamt`)
/// - `enable = 1, right = 1, arith = 0` -> logical right shift (`a >> shamt`)
/// - `enable = 1, right = 1, arith = 1` -> arithmetic right shift (sign-extending `a[width - 1]`)
///
/// Two parallel logarithmic halves (rising glass stairs for left shifts, descending
/// solid treads for right shifts) keep even and odd bit groups at four-block vertical
/// separation inside each shift lane so arbitrary shift stages (`1, 2, 4, 8, 16`)
/// never collide or cross-couple.
#[derive(Clone, Copy, Debug)]
pub struct BarrelShifter {
    width: usize,
}

impl BarrelShifter {
    /// Create a barrel shifter for power-of-two `width` (`2, 4, 8, 16, 32, 64`).
    pub fn new(width: usize) -> Self {
        Self { width }
    }

    /// Build the structural HDL and procedural redstone tile.
    pub fn build(self) -> Result<Hardware, HdlError> {
        let width = self.width;
        if !(2..=64).contains(&width) || !width.is_power_of_two() {
            return Err(HdlError::Unsupported(
                "BarrelShifter width must be a power of two from 2 through 64".into(),
            ));
        }
        let stages = width.trailing_zeros() as usize;
        let mut c = Component::new("barrel_shifter")?;
        let a = c.input("a", width)?;
        let shamt = c.input("shamt", stages)?;
        let right = c.input("right", 1)?[0];
        let arith = c.input("arith", 1)?[0];
        let enable = c.input("enable", 1)?[0];
        let zero = c.lut("zero", [], |[]| false)?;

        // Left shifter chain
        let mut left_cur = a.clone();
        for k in 0..stages {
            let d = 1usize << k;
            let mut next = Vec::with_capacity(width);
            for i in 0..width {
                let shifted = if i >= d { left_cur[i - d] } else { zero };
                next.push(c.lut(
                    &format!("l_{k}_{i}"),
                    [shamt[k], left_cur[i], shifted],
                    |[s, orig, sh]| if s { sh } else { orig },
                )?);
            }
            left_cur = next;
        }

        // Right shifter chain
        let fill = c.lut("fill", [arith, a[width - 1]], |[ar, sign]| ar && sign)?;
        let mut right_cur = a;
        for k in 0..stages {
            let d = 1usize << k;
            let mut next = Vec::with_capacity(width);
            for i in 0..width {
                let shifted = if i + d < width { right_cur[i + d] } else { fill };
                next.push(c.lut(
                    &format!("r_{k}_{i}"),
                    [shamt[k], right_cur[i], shifted],
                    |[s, orig, sh]| if s { sh } else { orig },
                )?);
            }
            right_cur = next;
        }

        let en_l = c.lut("en_l", [enable, right], |[e, r]| e && !r)?;
        let en_r = c.lut("en_r", [enable, right], |[e, r]| e && r)?;
        let mut out = Vec::with_capacity(width);
        for i in 0..width {
            let lv = c.lut(&format!("gl_{i}"), [left_cur[i], en_l], |[v, e]| v && e)?;
            let rv = c.lut(&format!("gr_{i}"), [right_cur[i], en_r], |[v, e]| v && e)?;
            out.push(c.lut(&format!("y_{i}"), [lv, rv], |[l, r]| l || r)?);
        }
        c.output("y", &out)?;
        Hardware::new(c, move || generate(width))
    }
}

struct Builder(Tile);

impl Builder {
    fn put(&mut self, p: Point, state: &str) -> Result<(), HdlError> {
        if let Some(old) = self.0.build.cells.insert(p, state.to_owned()) {
            return Err(HdlError::Layout(format!(
                "BarrelShifter collision at {p:?} between {old} and {state}"
            )));
        }
        Ok(())
    }

    fn on_glass(&mut self, (x, y, z): Point, state: &str) -> Result<(), HdlError> {
        self.put((x, y - 1, z), GLASS)?;
        self.put((x, y, z), state)
    }

    fn on(&mut self, (x, y, z): Point, state: &str) -> Result<(), HdlError> {
        self.put((x, y - 1, z), SOLID)?;
        self.put((x, y, z), state)
    }

    fn tread(&mut self, (x, y, z): Point, state: &str) -> Result<(), HdlError> {
        self.put((x, y - 1, z), TREAD)?;
        self.put((x, y, z), state)
    }

    fn pin(&mut self, name: &str, (x, y, z): Point, face: &str) -> Result<(), HdlError> {
        self.put((x, y, z), SOLID)?;
        let p = match face {
            "west" => (x - 1, y, z),
            "north" => (x, y, z - 1),
            "south" => (x, y, z + 1),
            _ => unreachable!(),
        };
        self.put(
            p,
            &format!("minecraft:lever[face=wall,facing={face},powered=false]"),
        )?;
        self.0.inputs.entry(name.into()).or_default().push(p);
        Ok(())
    }

    // Straight flat wire running east from `x0` to `x1` inclusive (repeater every 12 blocks).
    fn flat_east(&mut self, x0: i32, x1: i32, y: i32, z: i32) -> Result<(), HdlError> {
        for x in x0..=x1 {
            let rel = x - x0;
            if rel > 0 && rel % 12 == 0 && x < x1 {
                self.on((x, y, z), &repeater("west"))?;
            } else {
                self.on((x, y, z), DUST)?;
            }
        }
        Ok(())
    }

    // Flat wire along Z from `z0` to `z1` inclusive (repeater every 11 blocks so multiples of 12 stay dust).
    fn flat_z(&mut self, x: i32, y: i32, z0: i32, z1: i32, skip_start: bool) -> Result<(), HdlError> {
        let step = (z1 - z0).signum();
        let facing = if step > 0 { "north" } else { "south" };
        let dist = (z1 - z0).abs();
        let start = i32::from(skip_start);
        for i in start..=dist {
            let z = z0 + step * i;
            if i > 0 && i % 11 == 0 && i < dist {
                self.on((x, y, z), &repeater(facing))?;
            } else {
                self.on((x, y, z), DUST)?;
            }
        }
        Ok(())
    }

    // Exact 4-bit-per-refresh glass stair from `arithmetic.rs`.
    fn distribute(
        &mut self,
        width: usize,
        at: impl Fn(i32, i32, i32) -> Point,
        directions: [&str; 2],
    ) -> Result<(), HdlError> {
        self.on_glass(at(0, -2, 0), DUST)?;
        self.on_glass(at(1, -1, 0), DUST)?;
        for i in 0..width {
            let y = 2 * i as i32;
            let returning = i / 4 % 2 == 1;
            let source = if returning { 4 } else { 0 };
            if i != 0 {
                self.on_glass(at(source, y - 1, 1), DUST)?;
            }
            let transfer = i + 1 < width && i % 4 == 3;
            let end = if transfer || returning { 4 } else { 0 };
            for lane in 0..=end {
                let p = at(lane, y, 0);
                if transfer && lane == if returning { 1 } else { 3 } {
                    self.on(p, &repeater(directions[usize::from(returning)]))?;
                } else if lane == source || (i == 0 && lane == 0) {
                    self.on_glass(p, DUST)?;
                } else {
                    self.on(p, DUST)?;
                }
            }
        }
        Ok(())
    }

    // Emit a 45-degree diagonal stair rising (+1 Y per +1 X) or falling (-1 Y per +1 X)
    // by `steps` vertical blocks, inserting a 2-block flat repeater refresh every 10 steps.
    // Returns the ending X coordinate (which holds dust at `y_start + dir * steps`).
    fn diagonal(
        &mut self,
        x0: i32,
        y0: i32,
        z: i32,
        steps: i32,
        dir: i32,
    ) -> Result<i32, HdlError> {
        let mut x = x0;
        let mut y = y0;
        let mut run = 0;
        for s in 0..steps {
            x += 1;
            y += dir;
            if dir > 0 {
                self.on_glass((x, y, z), DUST)?;
            } else {
                self.tread((x, y, z), DUST)?;
            }
            run += 1;
            if run == 10 && s + 1 < steps {
                x += 1;
                if dir > 0 {
                    self.on_glass((x, y, z), &repeater("west"))?;
                } else {
                    self.tread((x, y, z), &repeater("west"))?;
                }
                x += 1;
                if dir > 0 {
                    self.on_glass((x, y, z), DUST)?;
                } else {
                    self.tread((x, y, z), DUST)?;
                }
                run = 0;
            }
        }
        Ok(x)
    }

    fn diagonal_len(steps: i32) -> i32 {
        steps + 2 * ((steps - 1).max(0) / 10)
    }

    // One 2:1 stage mux for a half-shifter at Z base `zb`:
    // - Even bits: straight at `zb + 0`, shifted at `zb + 2`, output merges to `zb + 0` at `x_mux + 4`.
    // - Odd bits:  shifted at `zb + 10`, straight at `zb + 12`, output merges to `zb + 12` at `x_mux + 4`.
    // `shamt` enters at `(x_mux, -2, zb - 2)` (even straight) and `(x_mux, -2, zb + 14)` (odd straight),
    // `!shamt` enters at `(x_mux, -2, zb + 4)` (even shifted) and `(x_mux, -2, zb + 8)` (odd shifted).
    fn stage_mux(&mut self, width: usize, x_mux: i32, zb: i32) -> Result<(), HdlError> {
        // Four vertical control stairs at x = x_mux..x_mux+4 (disjoint in Z: zb-3..-2, zb+4..5, zb+7..8, zb+14..15):
        self.distribute(width, |u, y, v| (x_mux + u, y, zb - 2 - v), ["west", "east"])?;
        self.distribute(width, |u, y, v| (x_mux + u, y, zb + 4 + v), ["west", "east"])?;
        self.distribute(width, |u, y, v| (x_mux + u, y, zb + 8 - v), ["west", "east"])?;
        self.distribute(width, |u, y, v| (x_mux + u, y, zb + 14 + v), ["west", "east"])?;

        for bit in 0..width {
            let y = 2 * bit as i32;
            if bit % 2 == 0 {
                // Straight at zb+0 gated by `shamt` from zb-1
                self.on((x_mux - 1, y, zb), &repeater("west"))?;
                self.on((x_mux, y, zb - 1), &repeater("north"))?;
                self.on((x_mux, y, zb), SUBTRACT)?;
                self.on((x_mux + 1, y, zb), &repeater("west"))?;
                // Shifted at zb+2 gated by `!shamt` from zb+3
                self.on((x_mux - 1, y, zb + 2), &repeater("west"))?;
                self.on((x_mux, y, zb + 3), &repeater("south"))?;
                self.on((x_mux, y, zb + 2), SUBTRACT)?;
                self.on((x_mux + 1, y, zb + 2), &repeater("west"))?;
                // Merge at x_mux + 2 -> buffered output at (x_mux + 4, y, zb)
                for dz in 0..=2 {
                    self.on((x_mux + 2, y, zb + dz), DUST)?;
                }
                self.on((x_mux + 3, y, zb), &repeater("west"))?;
                self.on((x_mux + 4, y, zb), DUST)?;
            } else {
                // Shifted at zb+10 gated by `!shamt` from zb+9
                self.on((x_mux - 1, y, zb + 10), &repeater("west"))?;
                self.on((x_mux, y, zb + 9), &repeater("north"))?;
                self.on((x_mux, y, zb + 10), SUBTRACT)?;
                self.on((x_mux + 1, y, zb + 10), &repeater("west"))?;
                // Straight at zb+12 gated by `shamt` from zb+13
                self.on((x_mux - 1, y, zb + 12), &repeater("west"))?;
                self.on((x_mux, y, zb + 13), &repeater("south"))?;
                self.on((x_mux, y, zb + 12), SUBTRACT)?;
                self.on((x_mux + 1, y, zb + 12), &repeater("west"))?;
                // Merge at x_mux + 2 -> buffered output at (x_mux + 4, y, zb + 12)
                for dz in 10..=12 {
                    self.on((x_mux + 2, y, zb + dz), DUST)?;
                }
                self.on((x_mux + 3, y, zb + 12), &repeater("west"))?;
                self.on((x_mux + 4, y, zb + 12), DUST)?;
            }
        }
        Ok(())
    }
}

fn generate(width: usize) -> Result<Tile, HdlError> {
    let stages = width.trailing_zeros() as usize;
    let mut b = Builder(Tile::default());

    // Two parallel halves: Left (SLL) at zb = 0, Right (SRL/SRA) at zb = 24.
    const ZL: i32 = 0;
    const ZR: i32 = 24;

    // 1) Input fanout at x = 0..6:
    // Every input a[i] enters at (-1, 2*i, 0) on SOLID (0, 2*i, 0), rep at (1, 2*i, 0), dust at (2, 2*i, 0).
    // Even bits (y % 4 == 0) stay on z=0 for Left-even, and branch at x=2 along Z=0..=24 to ZR+0 (Right-even).
    // Odd bits  (y % 4 == 2) branch at x=2 along Z=0..=36 to ZL+12 (Left-odd) AND ZR+12 (Right-odd).
    // Because even y % 4 == 0 and odd y % 4 == 2 are flat glass runs separated by ΔY = 2,
    // x = 2 carries both cleanly with zero vertical coupling!
    for bit in 0..width {
        let y = 2 * bit as i32;
        b.pin("a", (0, y, 0), "west")?;
        b.on((1, y, 0), &repeater("west"))?;
        b.on((2, y, 0), DUST)?;
        if bit % 2 == 0 {
            b.flat_z(2, y, 0, ZR, true)?;
            b.on((3, y, ZL), &repeater("west"))?;
            b.on((4, y, ZL), DUST)?;
            b.on((3, y, ZR), &repeater("west"))?;
            b.on((4, y, ZR), DUST)?;
        } else {
            b.flat_z(2, y, 0, ZR + 12, true)?;
            b.on((3, y, ZL + 12), &repeater("west"))?;
            b.on((4, y, ZL + 12), DUST)?;
            b.on((3, y, ZR + 12), &repeater("west"))?;
            b.on((4, y, ZR + 12), DUST)?;
        }
    }

    // 2) Compute `fill = arith & a[width - 1]` above the right shifter at y_top = 2 * (width - 1).
    // Keep `arith` stair at z = ZR + 16..17 (one full air block clear of `a[width-1]` at ZR + 14!).
    let y_top = 2 * (width as i32 - 1);
    b.pin("arith", (-2, -2, ZR + 16), "west")?;
    b.on((-1, -2, ZR + 16), &repeater("west"))?;
    b.distribute(width, |u, y, v| (u, y, ZR + 16 + v), ["west", "east"])?;
    b.on((4, y_top, ZR + 13), &repeater("north"))?;
    b.on((4, y_top, ZR + 14), DUST)?;
    b.on((5, y_top, ZR + 14), &repeater("west"))?;
    b.on((6, y_top, ZR + 14), DUST)?;
    b.on((7, y_top, ZR + 14), &repeater("west"))?;
    b.on((8, y_top, ZR + 14), SUBTRACT)?; // output `fill = a[width-1] & arith`!
    // Invert `arith` cleanly with zero solid-to-dust contact:
    b.on((5, y_top, ZR + 16), &repeater("west"))?;
    b.put((6, y_top, ZR + 16), SOLID)?;
    b.put((7, y_top, ZR + 16), "minecraft:redstone_wall_torch[facing=east,lit=true]")?;
    b.on((8, y_top, ZR + 16), DUST)?;
    b.on((8, y_top, ZR + 15), &repeater("south"))?;
    b.on((9, y_top, ZR + 14), &repeater("west"))?;
    // Step `fill` up to `y_top + 2` on `z = ZR + 19` (flat dust before repeater!):
    b.on((10, y_top, ZR + 14), DUST)?;
    b.flat_z(10, y_top, ZR + 14, ZR + 19, true)?;
    b.on((11, y_top + 1, ZR + 19), DUST)?;
    b.on((12, y_top + 2, ZR + 19), DUST)?;
    b.on((13, y_top + 2, ZR + 19), &repeater("west"))?;
    b.on((14, y_top + 2, ZR + 19), DUST)?;

    // 3) Build all `stages` stages (`k = 0..stages`, shift amount `d = 1 << k`).
    // Track stage mux X positions so we wire `shamt[k]` to each stage at y = -4 / -2.
    let mut x = 4;
    let mut stage_mux_xs = Vec::with_capacity(stages);

    for k in 0..stages {
        let d = 1usize << k;
        let x_start = x;

        // Calculate stage length so Left and Right share the exact same `x_mux`!
        let x_mux = if d == 1 {
            // Stage k=0 (d=1): parity-swapping cross-over + mux at x_start+14.
            x_start + 14
        } else {
            let steps = (2 * d) as i32;
            let diag = Builder::diagonal_len(steps);
            // Tap at x_start -> fill drop starts at x_start+3 -> ends at x_start+3+diag -> mux at x_start+5+diag
            x_start + diag + 5
        };
        stage_mux_xs.push(x_mux);

        // Straight paths for BOTH Left and Right from x_start to x_mux - 2:
        for bit in 0..width {
            let y = 2 * bit as i32;
            let z_off = if bit % 2 == 0 { 0 } else { 12 };
            b.flat_east(x_start + 1, x_mux - 2, y, ZL + z_off)?;
            b.flat_east(x_start + 1, x_mux - 2, y, ZR + z_off)?;
        }

        if d == 1 {
            // === LEFT d = 1 (climb +2 and swap parity) ===
            // At x_start + 2 (odd bits y=2,6,10..): tap from ZL+12 across to ZL+2 (still at y=2,6,10).
            // At x_start + 5 (even bits y=0,4,8..): tap from ZL+0 across to ZL+10 (still at y=0,4,8).
            // At x_start + 7..9: odd climbs +2 on ZL+2 (landing at 4,8,12.. -> even shifted lane),
            //                    even climbs +2 on ZL+10 (landing at 2,6,10.. -> odd shifted lane).
            for bit in 0..width - 1 {
                let y = 2 * bit as i32;
                if bit % 2 == 1 {
                    let xc = x_start + 2;
                    b.on((xc, y, ZL + 11), &repeater("south"))?;
                    b.flat_z(xc, y, ZL + 10, ZL + 2, false)?;
                    b.flat_east(xc + 1, x_start + 5, y, ZL + 2)?;
                    b.on((x_start + 6, y, ZL + 2), &repeater("west"))?;
                    b.on_glass((x_start + 7, y, ZL + 2), DUST)?;
                    let xe = b.diagonal(x_start + 7, y, ZL + 2, 2, 1)?;
                    b.flat_east(xe + 1, x_mux - 2, y + 2, ZL + 2)?;
                } else {
                    let xc = x_start + 5;
                    b.on((xc, y, ZL + 1), &repeater("north"))?;
                    b.flat_z(xc, y, ZL + 2, ZL + 10, false)?;
                    b.on((x_start + 6, y, ZL + 10), &repeater("west"))?;
                    b.on_glass((x_start + 7, y, ZL + 10), DUST)?;
                    let xe = b.diagonal(x_start + 7, y, ZL + 10, 2, 1)?;
                    b.flat_east(xe + 1, x_mux - 2, y + 2, ZL + 10)?;
                }
            }

            // === RIGHT d = 1 (descend -2 and swap parity) ===
            // Same clean non-colliding crossover before descending!
            for bit in 1..width {
                let y = 2 * bit as i32;
                if bit % 2 == 1 {
                    let xc = x_start + 2;
                    b.on((xc, y, ZR + 11), &repeater("south"))?;
                    b.flat_z(xc, y, ZR + 10, ZR + 2, false)?;
                    b.flat_east(xc + 1, x_start + 5, y, ZR + 2)?;
                    b.on((x_start + 6, y, ZR + 2), &repeater("west"))?;
                    b.tread((x_start + 7, y, ZR + 2), DUST)?;
                    let xe = b.diagonal(x_start + 7, y, ZR + 2, 2, -1)?;
                    b.flat_east(xe + 1, x_mux - 2, y - 2, ZR + 2)?;
                } else {
                    let xc = x_start + 5;
                    b.on((xc, y, ZR + 1), &repeater("north"))?;
                    b.flat_z(xc, y, ZR + 2, ZR + 10, false)?;
                    b.on((x_start + 6, y, ZR + 10), &repeater("west"))?;
                    b.tread((x_start + 7, y, ZR + 10), DUST)?;
                    let xe = b.diagonal(x_start + 7, y, ZR + 10, 2, -1)?;
                    b.flat_east(xe + 1, x_mux - 2, y - 2, ZR + 10)?;
                }
            }
            // Top bit (bit = width - 1, odd) on Right d = 1 receives `fill` at (x_mux - 2, y_top, ZR + 10)!
            // Branch `fill` from (x_mux - 3 = 13, y_top + 2, ZR + 18) north to ZR + 10 and drop 2!
            let xf = x_mux - 4;
            if xf > 14 {
                b.flat_east(15, xf, y_top + 2, ZR + 19)?;
            }
            b.on((xf, y_top + 2, ZR + 18), &repeater("south"))?;
            b.flat_z(xf, y_top + 2, ZR + 17, ZR + 10, false)?;
            b.0.build.cells.insert((xf, y_top + 1, ZR + 10), TREAD.into());
            let xe = b.diagonal(xf, y_top + 2, ZR + 10, 2, -1)?;
            if xe + 1 <= x_mux - 2 {
                b.flat_east(xe + 1, x_mux - 2, y_top, ZR + 10)?;
            }
        } else {
            let steps = (2 * d) as i32;
            // === LEFT d >= 2 (parity preserved, climb +2*d along ZL+2 / ZL+10) ===
            for bit in 0..width - d {
                let y = 2 * bit as i32;
                let (tap_z, lane_z, face) = if bit % 2 == 0 {
                    (ZL + 1, ZL + 2, "north")
                } else {
                    (ZL + 11, ZL + 10, "south")
                };
                b.on((x_start, y, tap_z), &repeater(face))?;
                b.on((x_start, y, lane_z), DUST)?;
                b.on_glass((x_start + 1, y, lane_z), DUST)?;
                let xe = b.diagonal(x_start + 1, y, lane_z, steps, 1)?;
                b.flat_east(xe + 1, x_mux - 2, y + steps, lane_z)?;
            }

            // === RIGHT d >= 2 (parity preserved, descend -2*d along ZR+2 / ZR+10) ===
            for bit in d..width {
                let y = 2 * bit as i32;
                let (tap_z, lane_z, face) = if bit % 2 == 0 {
                    (ZR + 1, ZR + 2, "north")
                } else {
                    (ZR + 11, ZR + 10, "south")
                };
                b.on((x_start, y, tap_z), &repeater(face))?;
                b.on((x_start, y, lane_z), DUST)?;
                b.tread((x_start + 1, y, lane_z), DUST)?;
                let xe = b.diagonal(x_start + 1, y, lane_z, steps, -1)?;
                b.flat_east(xe + 1, x_mux - 2, y - steps, lane_z)?;
            }

            // Feed `fill` into the top `d` vacated shifted inputs (bits `width - d .. width`) of Right!
            // Advance the overhead `fill` trunk along `y_top + 2, z = ZR + 18` to `x_mux - 3`.
            let prev_end = if k == 1 {
                (stage_mux_xs[0] - 4).max(14)
            } else {
                stage_mux_xs[k - 1] - 3
            };
            let xf_even = x_mux - 3;
            b.on((prev_end + 1, y_top + 2, ZR + 19), &repeater("west"))?;
            b.flat_east(prev_end + 2, xf_even, y_top + 2, ZR + 19)?;
            let xf_drop = x_start + 3;
            b.on((xf_drop, y_top + 2, ZR + 18), &repeater("south"))?;
            b.flat_z(xf_drop, y_top + 2, ZR + 17, ZR + 11, false)?;
            b.on((xf_drop, y_top + 2, ZR + 10), &repeater("south"))?;
            b.tread((xf_drop, y_top + 2, ZR + 9), DUST)?;
            b.flat_z(xf_drop, y_top + 2, ZR + 8, ZR + 5, false)?;
            b.on((xf_drop, y_top + 2, ZR + 4), &repeater("south"))?;
            b.tread((xf_drop, y_top + 2, ZR + 3), DUST)?;
            // Descend `fill` on `ZR + 9` (for odd vacated bits `width - d + 1, width - d + 3, ..., width - 1`)
            // and on `ZR + 3` (for even vacated bits `width - d, width - d + 2, ..., width - 2`)!
            let total_drop = 2 * d as i32; // from y_top + 2 down to y_top + 2 - 2*d = 2*(width - d)
            let mut cur_x = xf_drop;
            let mut cur_y = y_top + 2;
            let mut run = 0;
            for s in 0..total_drop {
                cur_x += 1;
                cur_y -= 1;
                b.tread((cur_x, cur_y, ZR + 9), DUST)?;
                b.tread((cur_x, cur_y, ZR + 3), DUST)?;
                // Check if `cur_y` is a vacated bit height (`2 * i` for `i in width-d..width`):
                if cur_y % 2 == 0 {
                    let bit = (cur_y / 2) as usize;
                    if bit >= width - d && bit < width {
                        let lane = if bit % 2 == 1 { ZR + 10 } else { ZR + 2 };
                        b.on((cur_x, cur_y, lane), DUST)?;
                        if cur_x + 1 <= x_mux - 2 {
                            b.on((cur_x + 1, cur_y, lane), &repeater("west"))?;
                            if cur_x + 2 <= x_mux - 2 {
                                b.flat_east(cur_x + 2, x_mux - 2, cur_y, lane)?;
                            }
                        }
                    }
                }
                run += 1;
                if run == 10 && s + 1 < total_drop {
                    cur_x += 1;
                    b.tread((cur_x, cur_y, ZR + 9), &repeater("west"))?;
                    b.tread((cur_x, cur_y, ZR + 3), &repeater("west"))?;
                    cur_x += 1;
                    b.tread((cur_x, cur_y, ZR + 9), DUST)?;
                    b.tread((cur_x, cur_y, ZR + 3), DUST)?;
                    run = 0;
                }
            }
        }

        // Emit stage muxes for BOTH Left and Right at `x_mux`:
        b.stage_mux(width, x_mux, ZL)?;
        b.stage_mux(width, x_mux, ZR)?;

        // Wire `shamt[k]` lever below the stage at y = -4 / -2!
        // Lever at `(x_mux - 2, -4, ZL - 5)` -> feeds all 8 stage-mux stairs:
        //   shamt:  (x_mux, -2, ZL - 2), (x_mux, -2, ZL + 14), (x_mux, -2, ZR - 2), (x_mux, -2, ZR + 14)
        //  !shamt:  (x_mux, -2, ZL + 4), (x_mux, -2, ZL + 8),  (x_mux, -2, ZR + 4), (x_mux, -2, ZR + 8)
        // Run `shamt[k]` spine at `y = -4, x = x_mux - 2` from `z = ZL - 4` to `z = ZR + 14`!
        // Wire `shamt[k]` spine at `x = x_mux - 4` and `!shamt[k]` spine at `x = x_mux + 4`,
        // with repeater -> flat dust -> 2-step climb so every `distribute` root gets power 13!
        let xs = x_mux - 4;
        let xns = x_mux + 4;
        b.pin("shamt", (xs, -4, ZL - 4), "north")?;
        b.flat_z(xs, -4, ZL - 4, ZR + 14, true)?;
        // Invert `shamt[k]` at `z = ZL + 2` into `!shamt[k]` spine at `x = xns, y = -4` (`ZL + 2 .. ZR + 8`):
        b.on((xs + 1, -4, ZL + 2), &repeater("west"))?;
        b.put((xs + 2, -4, ZL + 2), SOLID)?;
        b.put((xs + 3, -4, ZL + 2), "minecraft:redstone_wall_torch[facing=east,lit=true]")?;
        b.flat_east(xs + 4, xns, -4, ZL + 2)?;
        b.flat_z(xns, -4, ZL + 2, ZR + 8, true)?;

        // Refresh + flat dust + climb `shamt[k]` from `(xs, -4, z)` to `(x_mux, -2, z)` (power 13 at root):
        for z in [ZL - 2, ZL + 14, ZR - 2, ZR + 14] {
            b.on((x_mux - 3, -4, z), &repeater("west"))?;
            b.on((x_mux - 2, -4, z), DUST)?;
            b.on((x_mux - 1, -3, z), DUST)?;
        }
        // Refresh + flat dust + climb `!shamt[k]` from `(xns, -4, z)` to `(x_mux, -2, z)` (power 13 at root):
        for z in [ZL + 4, ZL + 8, ZR + 4, ZR + 8] {
            b.on((x_mux + 3, -4, z), &repeater("east"))?;
            b.on((x_mux + 2, -4, z), DUST)?;
            b.on((x_mux + 1, -3, z), DUST)?;
        }

        x = x_mux + 4;
    }

    // 4) Output select & enable gate at `x_gate = x + 6`:
    // Re-interleave Left (ZL+0 even, ZL+12 odd) onto ZL+0, and Right (ZR+0 even, ZR+12 odd) onto ZR+0,
    // gate Left by `!(enable & !right)` and Right by `!(enable & right)`, then wire-OR to `y[i]` at `(x_end, 2*i, 0)`!
    let x_join = x + 2;
    let x_gate = x + 7;
    let x_merge = x_gate + 6;
    let x_end = x_merge + 3;

    // Controls `right` and `enable` at y = -4 / -2:
    // Left disable  = `!(enable & !right)` = `!enable | right`
    // Right disable = `!(enable & right)`  = `!enable | !right`
    b.pin("enable", (x_gate - 4, -4, ZL - 5), "west")?;
    b.pin("right", (x_gate - 4, -4, ZR + 5), "south")?;

    // `!enable` spine at `x = x_gate - 2, y = -4` from `ZL - 3` to `ZR - 2`:
    b.on((x_gate - 3, -4, ZL - 5), &repeater("west"))?;
    b.put((x_gate - 2, -4, ZL - 5), SOLID)?;
    b.put((x_gate - 2, -4, ZL - 4), "minecraft:redstone_wall_torch[facing=south,lit=true]")?;
    b.flat_z(x_gate - 2, -4, ZL - 3, ZR - 2, false)?;

    // `right` spine at `x = x_gate + 6, y = -4` from `ZR + 5` to `ZL - 2`:
    b.on((x_gate - 3, -4, ZR + 5), &repeater("west"))?;
    b.flat_east(x_gate - 2, x_gate + 4, -4, ZR + 5)?;
    b.on((x_gate + 5, -4, ZR + 5), &repeater("west"))?;
    b.on((x_gate + 6, -4, ZR + 5), DUST)?;
    b.flat_z(x_gate + 6, -4, ZR + 5, ZL - 2, true)?;

    // Left disable (`!enable | right`) merges into `(x_gate, -2, ZL - 2)`:
    b.on((x_gate - 1, -3, ZL - 2), DUST)?;
    b.on((x_gate + 5, -4, ZL - 2), &repeater("east"))?;
    b.flat_east(x_gate + 2, x_gate + 4, -4, ZL - 2)?;
    b.on((x_gate + 1, -3, ZL - 2), DUST)?;
    b.distribute(width, |u, y, v| (x_gate + u, y, ZL - 2 - v), ["west", "east"])?;

    // Right disable (`!enable | !right`) merges into `(x_gate, -2, ZR - 2)`:
    b.on((x_gate - 1, -3, ZR - 2), DUST)?;
    b.on((x_gate + 5, -4, ZR - 2), &repeater("east"))?;
    b.put((x_gate + 4, -4, ZR - 2), SOLID)?;
    b.put((x_gate + 3, -4, ZR - 2), "minecraft:redstone_wall_torch[facing=west,lit=true]")?;
    b.on((x_gate + 2, -4, ZR - 2), DUST)?;
    b.on((x_gate + 1, -3, ZR - 2), DUST)?;
    b.distribute(width, |u, y, v| (x_gate + u, y, ZR - 2 - v), ["west", "east"])?;

    // Output bit slices:
    for bit in 0..width {
        let y = 2 * bit as i32;
        if bit % 2 == 0 {
            b.flat_east(x + 1, x_gate - 2, y, ZL)?;
            b.flat_east(x + 1, x_gate - 2, y, ZR)?;
        } else {
            b.on((x + 1, y, ZL + 12), DUST)?;
            b.on((x_join, y, ZL + 12), DUST)?;
            b.flat_z(x_join, y, ZL + 12, ZL, true)?;
            b.flat_east(x_join + 1, x_gate - 2, y, ZL)?;
            b.on((x + 1, y, ZR + 12), DUST)?;
            b.on((x_join, y, ZR + 12), DUST)?;
            b.flat_z(x_join, y, ZR + 12, ZR, true)?;
            b.flat_east(x_join + 1, x_gate - 2, y, ZR)?;
        }
        // Gate Left at (x_gate, y, ZL) and Right at (x_gate, y, ZR):
        b.on((x_gate - 1, y, ZL), &repeater("west"))?;
        b.on((x_gate, y, ZL - 1), &repeater("north"))?;
        b.on((x_gate, y, ZL), SUBTRACT)?;
        b.on((x_gate + 1, y, ZL), &repeater("west"))?;
        b.flat_east(x_gate + 2, x_merge, y, ZL)?;

        b.on((x_gate - 1, y, ZR), &repeater("west"))?;
        b.on((x_gate, y, ZR - 1), &repeater("north"))?;
        b.on((x_gate, y, ZR), SUBTRACT)?;
        b.on((x_gate + 1, y, ZR), &repeater("west"))?;
        b.flat_east(x_gate + 2, x_merge - 1, y, ZR)?;

        // Merge Right north into Left at `x_merge` (past the stairs at x_gate..x_gate+4):
        b.flat_z(x_merge, y, ZR, ZL + 1, false)?;
        b.on((x_merge + 1, y, ZL), &repeater("west"))?;
        b.flat_east(x_merge + 2, x_end, y, ZL)?;
        b.0.outputs.entry("y".into()).or_default().push((x_end, y, ZL));
    }

    Ok(b.0)
}

#[cfg(all(test, feature = "mc-tick"))]
mod tests {
    use super::*;
    use crate::verify::{simulate, Sim};

    fn drive(sim: &mut Sim, tile: &Tile, name: &str, value: u64) {
        for (bit, &(x, y, z)) in tile.inputs[name].iter().enumerate() {
            if sim.powered(x, y, z).unwrap() != ((value >> bit) & 1 != 0) {
                sim.use_block(x, y, z);
            }
        }
    }

    #[test]
    fn barrel_shifter_32_physical() {
        let tile = BarrelShifter::new(32).build().unwrap().tile().unwrap();
        let mut sim = simulate(&tile.build, 1000).unwrap();
        sim.sim.discard_recording();
        let vals = [0x8000_0001u32, 0x1234_5678, 0xF00D_CAFE, 0x0000_0001];
        let shamts = [0u32, 1, 2, 3, 4, 7, 8, 15, 16, 17, 24, 31];
        // Disabled check
        drive(&mut sim, &tile, "enable", 0);
        drive(&mut sim, &tile, "right", 0);
        drive(&mut sim, &tile, "arith", 0);
        drive(&mut sim, &tile, "shamt", 5);
        drive(&mut sim, &tile, "a", 0xFFFF_FFFF);
        assert!(sim.settle(500));
        for (i, &(x, y, z)) in tile.outputs["y"].iter().enumerate() {
            assert_eq!(sim.power(x, y, z), 0, "disabled bit {i}");
        }

        drive(&mut sim, &tile, "enable", 1);
        for &a in &vals {
            drive(&mut sim, &tile, "a", u64::from(a));
            for &(right, arith) in &[(0u64, 0u64), (1, 0), (1, 1)] {
                drive(&mut sim, &tile, "right", right);
                drive(&mut sim, &tile, "arith", arith);
                for &s in &shamts {
                    drive(&mut sim, &tile, "shamt", u64::from(s));
                    assert!(sim.settle(500));
                    let mut got = 0u32;
                    for (i, &(x, y, z)) in tile.outputs["y"].iter().enumerate() {
                        let ss = sim.power(x, y, z);
                        assert!(matches!(ss, 0 | 14 | 15), "bit {i} ss={ss}");
                        got |= u32::from(ss > 0) << i;
                    }
                    let want = match (right, arith) {
                        (0, _) => a << s,
                        (1, 0) => a >> s,
                        _ => ((a as i32) >> s) as u32,
                    };
                    if got != want {
                        let mut stages_out = Vec::new();
                        let mut sx = 4;
                        for k in 0..5 {
                            let d = 1usize << k;
                            let sm = if d == 1 { sx + 14 } else { sx + Builder::diagonal_len((2 * d) as i32) + 5 };
                            let mut val = 0u32;
                            for bit in 0..32 {
                                let z = if bit % 2 == 0 { 0 } else { 12 };
                                if sim.power(sm + 4, 2 * bit as i32, z) > 0 {
                                    val |= 1 << bit;
                                }
                            }
                            stages_out.push(format!("s{k}={val:#010x}"));
                            sx = sm + 4;
                        }
                        panic!(
                            "a={a:#010x} right={right} arith={arith} shamt={s} got={got:#010x} want={want:#010x} [{}]",
                            stages_out.join(" ")
                        );
                    }
                }
            }
        }
    }
}
