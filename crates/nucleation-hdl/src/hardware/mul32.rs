//! Compact, fast procedural 32-bit RV32M low-product hardware multiplier (`y = (a * b) & 0xFFFF_FFFF`).
//!
//! Pure procedural redstone [`Tile`] at 2-block Y pitch (`y = 2 * bit` for all 32-bit
//! operands and outputs), matching `Alu`, `Bitwise`, and `BarrelShifter`:
//! - Inputs: `a[32]`, `b[32]`, `en[1]`
//! - Output: `y[32]` gated to 0 when `en = 0` (safe to wire-OR onto a writeback bus)
//!
//! Architecture:
//! 1. **Radix-4 Booth Partial-Product Generator (16 groups, 272 active cells)**:
//!    - `a[0..32]` splits into even/odd X-planes (`X_AE = 13`, `X_AO = 16`) at 4-block vertical
//!      separation and climbs `+2 Y` from `a1` (`z_lane + 2`) to `a2` (`z_lane + 4`) and `+2 Y`
//!      to the next Booth lane (`ΔZ = 8`, total `+4 Y` per Booth group), delivering both
//!      `a[k - 2g]` (`1x`) and `a[k - 2g - 1]` (`2x`) with zero diagonal crosstalk.
//!    - 16 compact 2-layer Booth decoders tucked cleanly beneath the `a` diagonal sheet at
//!      `y = 4g - 4` / `4g - 2` compute `(!s1, !s2, neg)` from `(b[2g+1], b[2g], b[2g-1])`.
//!    - Each Booth cell computes `((a1 & s1) | (a2 & s2)) ^ neg` using 2 `SUBTRACT` gates and
//!      1 compact 4-block comparator XOR. Group 15 (`k = 30, 31`) absorbs its `neg_15` hot-1
//!      directly mod `2^32`; groups 0..14 inject their single-bit `neg_g` hot-1s into empty
//!      slots of the 3-stage compressor tree.
//! 2. **3-Stage Left-Aligned Binary 4:2 Carry-Save Compressor Tree (`16 → 8 → 4 → 2`)**:
//!    Only 7 compressors (126 active 4:2 slices + zero-adder passthroughs on lower bits) with
//!    even/odd Z-staggered `+2 Y` carry steps (`ΔZ = 2`) for zero crosstalk.
//! 3. **Final 32-Bit Fast Carry-Lookahead Adder (`2 → 1`) + `en` Output Gate**: Paired-stair
//!    carry-lookahead adder (5-bit seed refresh, matching `arithmetic.rs`) followed by
//!    per-bit `SUBTRACT(y_raw, !en)` writeback gating.

use crate::{
    components::{Bit, Component},
    hardware::{Hardware, Point, Tile},
    pla::{repeater, DUST},
    HdlError,
};

const WIDTH: usize = 32;
const GROUPS: usize = 16;
const GLASS: &str = "minecraft:glass";
const SOLID: &str = "minecraft:orange_concrete";
const TREAD: &str = "minecraft:light_gray_concrete";
const SUBTRACT: &str = "minecraft:comparator[facing=west,mode=subtract,powered=false]";
const WALL_TORCH_EAST: &str = "minecraft:redstone_wall_torch[facing=east,lit=true]";

/// Procedural 32-bit RV32M hardware multiplier (`MUL`: low 32-bit two's-complement product).
///
/// - `en = 0` -> `y = 0` (wire-OR safe on a shared writeback bus)
/// - `en = 1` -> `y = (a * b) & 0xFFFF_FFFF` (handles both signed and unsigned `MUL`)
#[derive(Clone, Copy, Debug, Default)]
pub struct Mul32;

impl Mul32 {
    /// Create a 32-bit low-product RV32M multiplier.
    pub fn new() -> Self {
        Self
    }

    /// Build the structural HDL component paired with the procedural redstone tile.
    pub fn build(self) -> Result<Hardware, HdlError> {
        let circuit = build_component()?;
        Hardware::new(circuit, generate)
    }
}

fn build_component() -> Result<Component, HdlError> {
    let mut c = Component::new("mul32")?;
    let a = c.input("a", WIDTH)?;
    let b = c.input("b", WIDTH)?;
    let en = c.input("en", 1)?[0];

    let mut cols: Vec<Vec<Bit>> = vec![Vec::new(); WIDTH];
    for (i, &av) in a.iter().enumerate() {
        for (j, &bv) in b.iter().enumerate() {
            if i + j < WIDTH {
                cols[i + j].push(c.lut(&format!("pp_{i}_{j}"), [av, bv], |[x, y]| x && y)?);
            }
        }
    }

    let mut limits = Vec::new();
    let mut lim = 2usize;
    while lim < WIDTH {
        limits.push(lim);
        lim = lim * 3 / 2;
    }
    for limit in limits.into_iter().rev() {
        let mut next = vec![Vec::new(); WIDTH];
        for (k, mut col) in cols.into_iter().enumerate() {
            while col.len() + next[k].len() > limit {
                let full = col.len() + next[k].len() > limit + 1;
                let id = format!("{limit}_{k}_{}", next[k].len());
                let x = col.pop().unwrap();
                let y = col.pop().unwrap();
                let p = c.lut(&format!("p{id}"), [x, y], |[u, v]| u ^ v)?;
                let (sum, carry) = if full {
                    let z = col.pop().unwrap();
                    (
                        c.lut(&format!("s{id}"), [p, z], |[u, v]| u ^ v)?,
                        c.lut(
                            &format!("c{id}"),
                            [p, x, z],
                            |[pp, xx, zz]| {
                                if pp {
                                    zz
                                } else {
                                    xx
                                }
                            },
                        )?,
                    )
                } else {
                    (p, c.lut(&format!("c{id}"), [x, y], |[u, v]| u && v)?)
                };
                next[k].push(sum);
                if k + 1 < WIDTH {
                    next[k + 1].push(carry);
                }
            }
            next[k].extend(col);
        }
        cols = next;
    }

    let mut carry = c.lut("zero", [], |[]| false)?;
    let mut y = Vec::with_capacity(WIDTH);
    for (k, col) in cols.iter().enumerate() {
        let sum = match col.as_slice() {
            [x] => *x,
            [x, w] => {
                let p = c.lut(&format!("fp_{k}"), [*x, *w], |[u, v]| u ^ v)?;
                let s = c.lut(&format!("fs_{k}"), [p, carry], |[u, v]| u ^ v)?;
                if k + 1 < WIDTH {
                    carry = c.lut(
                        &format!("fc_{k}"),
                        [p, *x, carry],
                        |[pp, xx, cc]| {
                            if pp {
                                cc
                            } else {
                                xx
                            }
                        },
                    )?;
                }
                s
            }
            _ => unreachable!("Dadda reduction leaves 1 or 2 bits per column"),
        };
        y.push(c.lut(&format!("y_{k}"), [sum, en], |[s, e]| s && e)?);
    }
    c.output("y", &y)?;
    Ok(c)
}

struct Builder {
    width: usize,
    tile: Tile,
}

impl Builder {
    fn new() -> Self {
        Self {
            width: WIDTH,
            tile: Tile::default(),
        }
    }

    fn put(&mut self, p: Point, state: &str) -> Result<(), HdlError> {
        if let Some(old) = self.tile.build.cells.insert(p, state.to_owned()) {
            return Err(HdlError::Layout(format!(
                "Mul32 collision at {p:?} between {old} and {state}"
            )));
        }
        Ok(())
    }

    fn on(&mut self, (x, y, z): Point, state: &str) -> Result<(), HdlError> {
        self.put((x, y - 1, z), GLASS)?;
        self.put((x, y, z), state)
    }

    fn dust(&mut self, p: Point, net: &str) -> Result<(), HdlError> {
        self.on(p, DUST)?;
        self.tile.build.labels.insert(p, net.to_owned());
        Ok(())
    }

    fn tread_dust(&mut self, (x, y, z): Point, net: &str) -> Result<(), HdlError> {
        self.put((x, y - 1, z), TREAD)?;
        self.put((x, y, z), DUST)?;
        self.tile.build.labels.insert((x, y, z), net.to_owned());
        Ok(())
    }

    fn pin(&mut self, name: &str, (x, y, z): Point) -> Result<(), HdlError> {
        self.put((x, y, z), SOLID)?;
        let lever = (x - 1, y, z);
        self.put(
            lever,
            "minecraft:lever[face=wall,facing=west,powered=false]",
        )?;
        self.tile
            .inputs
            .entry(name.to_owned())
            .or_default()
            .push(lever);
        Ok(())
    }

    fn flat_east(&mut self, x0: i32, x1: i32, y: i32, z: i32, net: &str) -> Result<(), HdlError> {
        for x in x0..=x1 {
            let rel = x - x0;
            if rel > 0 && rel % 12 == 0 && x < x1 {
                self.on((x, y, z), &repeater("west"))?;
            } else {
                self.dust((x, y, z), net)?;
            }
        }
        Ok(())
    }

    fn flat_z_period(
        &mut self,
        x: i32,
        y: i32,
        z0: i32,
        z1: i32,
        skip_start: bool,
        period: i32,
        net: &str,
    ) -> Result<(), HdlError> {
        let step = (z1 - z0).signum();
        let dist = (z1 - z0).abs();
        if dist == 0 {
            if !skip_start {
                self.dust((x, y, z0), net)?;
            }
            return Ok(());
        }
        let facing = if step > 0 { "north" } else { "south" };
        let start = i32::from(skip_start);
        for i in start..=dist {
            let z = z0 + step * i;
            if i > 0 && i % period == 0 && i < dist {
                self.on((x, y, z), &repeater(facing))?;
            } else {
                self.dust((x, y, z), net)?;
            }
        }
        Ok(())
    }

    /// Compact glass stair ending at the last consumer of this select line.
    /// - Column A (`((bit - bit_start) / 4) % 2 == 0`): odd `y` at `x_a - 1`, even `y` (tap) at `x_a`
    /// - Column B (`((bit - bit_start) / 4) % 2 == 1`): odd `y` at `x_a + 3`, even `y` (tap) at `x_a + 2`
    /// - Transfer repeater at `(x_a + 1, y, z)` every 4 levels (`bit + 1 < WIDTH && idx % 4 == 3`).
    fn vertical_stair_1z_compact(
        &mut self,
        x_a: i32,
        z: i32,
        bit_start: usize,
        levels: usize,
        net: &str,
    ) -> Result<(), HdlError> {
        let end = self.width.min(bit_start + levels);
        for idx in 0..(end - bit_start) {
            let bit = bit_start + idx;
            let y = 2 * bit as i32;
            let on_b = (idx / 4) % 2 == 1;
            let col_odd = if on_b { x_a + 3 } else { x_a - 1 };

            if idx > 0 {
                self.dust((col_odd, y - 1, z), net)?;
            }

            let transfer = bit + 1 < end && idx % 4 == 3;
            if transfer {
                self.dust((x_a, y, z), net)?;
                self.on(
                    (x_a + 1, y, z),
                    &repeater(if on_b { "east" } else { "west" }),
                )?;
                self.dust((x_a + 2, y, z), net)?;
            } else if !on_b {
                self.dust((x_a, y, z), net)?;
            } else {
                self.dust((x_a + 2, y, z), net)?;
            }
        }
        Ok(())
    }

    /// 1-Z-plane vertical glass stair climbing from `bit_start` up to `self.width - 1` (all in `z`).
    /// Fixed tap column at `x_a + 2` (used for the single `!en` output gate stair).
    fn vertical_stair_1z(
        &mut self,
        x_a: i32,
        z: i32,
        bit_start: usize,
        net: &str,
    ) -> Result<(), HdlError> {
        for idx in 0..(self.width - bit_start) {
            let bit = bit_start + idx;
            let y = 2 * bit as i32;
            let on_b = (idx / 4) % 2 == 1;
            let col_odd = if on_b { x_a + 5 } else { x_a - 1 };

            if idx > 0 {
                self.dust((col_odd, y - 1, z), net)?;
            }

            let transfer = bit + 1 < self.width && idx % 4 == 3;
            if transfer {
                if !on_b {
                    self.dust((x_a, y, z), net)?;
                    self.dust((x_a + 1, y, z), net)?;
                    self.dust((x_a + 2, y, z), net)?;
                    self.on((x_a + 3, y, z), &repeater("west"))?;
                    self.dust((x_a + 4, y, z), net)?;
                } else {
                    self.dust((x_a + 4, y, z), net)?;
                    self.dust((x_a + 3, y, z), net)?;
                    self.dust((x_a + 2, y, z), net)?;
                    self.on((x_a + 1, y, z), &repeater("east"))?;
                    self.dust((x_a, y, z), net)?;
                }
            } else if !on_b {
                self.dust((x_a, y, z), net)?;
                self.dust((x_a + 1, y, z), net)?;
                self.dust((x_a + 2, y, z), net)?;
            } else {
                self.dust((x_a + 4, y, z), net)?;
                self.dust((x_a + 3, y, z), net)?;
                self.dust((x_a + 2, y, z), net)?;
            }
        }
        Ok(())
    }

    /// 4-block-long half adder (`ha_north`):
    /// `a` @ `z0+1`, `b` @ `z0+4` -> `G = a & b` @ `(x0+4, z0)` (optional), `P = a ^ b` rep @ `(x0+4, z0+3)`.
    #[allow(clippy::too_many_arguments)]
    fn ha_north(
        &mut self,
        x0: i32,
        y: i32,
        z0: i32,
        emit_a_rep: bool,
        emit_b_rep: bool,
        emit_gen: bool,
        tag: &str,
    ) -> Result<(), HdlError> {
        let strip = format!("{tag}_s");
        let pnet = format!("{tag}_p");
        let gnet = format!("{tag}_g");

        if emit_a_rep {
            self.on((x0, y, z0 + 1), &repeater("west"))?;
        }
        if emit_b_rep {
            self.on((x0, y, z0 + 4), &repeater("west"))?;
        }
        for dz in 1..=4 {
            self.dust((x0 + 1, y, z0 + dz), &strip)?;
        }
        if emit_gen {
            self.dust((x0 + 2, y, z0), &strip)?;
        }
        self.dust((x0 + 2, y, z0 + 1), &strip)?;
        self.on((x0 + 2, y, z0 + 2), SUBTRACT)?;
        self.on((x0 + 2, y, z0 + 3), SUBTRACT)?;
        self.dust((x0 + 2, y, z0 + 4), &strip)?;

        if emit_gen {
            self.on((x0 + 3, y, z0), SUBTRACT)?;
            self.on((x0 + 3, y, z0 + 1), &repeater("south"))?;
        }
        self.dust((x0 + 3, y, z0 + 2), &pnet)?;
        self.dust((x0 + 3, y, z0 + 3), &pnet)?;

        if emit_gen {
            self.dust((x0 + 4, y, z0), &gnet)?;
        }
        self.on((x0 + 4, y, z0 + 3), &repeater("west"))?;
        Ok(())
    }

    /// Z-mirrored 4-block-long half adder (`ha_south`):
    /// `a` @ `z0`, `b` @ `z0+3` -> `P = a ^ b` rep @ `(x0+4, z0+1)`, `G = a & b` @ `(x0+4, z0+4)` (optional).
    #[allow(clippy::too_many_arguments)]
    fn ha_south(
        &mut self,
        x0: i32,
        y: i32,
        z0: i32,
        emit_a_rep: bool,
        emit_b_rep: bool,
        emit_gen: bool,
        tag: &str,
    ) -> Result<(), HdlError> {
        let strip = format!("{tag}_s");
        let pnet = format!("{tag}_p");
        let gnet = format!("{tag}_g");

        if emit_a_rep {
            self.on((x0, y, z0), &repeater("west"))?;
        }
        if emit_b_rep {
            self.on((x0, y, z0 + 3), &repeater("west"))?;
        }
        for dz in 0..=3 {
            self.dust((x0 + 1, y, z0 + dz), &strip)?;
        }
        self.dust((x0 + 2, y, z0), &strip)?;
        self.on((x0 + 2, y, z0 + 1), SUBTRACT)?;
        self.on((x0 + 2, y, z0 + 2), SUBTRACT)?;
        self.dust((x0 + 2, y, z0 + 3), &strip)?;
        if emit_gen {
            self.dust((x0 + 2, y, z0 + 4), &strip)?;
        }

        self.dust((x0 + 3, y, z0 + 1), &pnet)?;
        self.dust((x0 + 3, y, z0 + 2), &pnet)?;
        if emit_gen {
            self.on((x0 + 3, y, z0 + 3), &repeater("north"))?;
            self.on((x0 + 3, y, z0 + 4), SUBTRACT)?;
        }

        self.on((x0 + 4, y, z0 + 1), &repeater("west"))?;
        if emit_gen {
            self.dust((x0 + 4, y, z0 + 4), &gnet)?;
        }
        Ok(())
    }

    /// Zero-adder passthrough slice spanning `x0 ..= x0 + 23`.
    fn passthrough_slice(
        &mut self,
        x0: i32,
        z0: i32,
        bit: usize,
        has_x1: bool,
        tag: &str,
    ) -> Result<(), HdlError> {
        let y = 2 * bit as i32;
        let sum_net = format!("{tag}_sum");
        if has_x1 {
            let c_net = format!("{tag}_pass_c");
            self.on((x0, y, z0 + 4), &repeater("west"))?;
            for z in (z0 + 4)..=(z0 + 8) {
                self.dust((x0 + 1, y, z), &c_net)?;
            }
            for x in (x0 + 2)..=(x0 + 23) {
                if x == x0 + 11 || x == x0 + 22 {
                    self.on((x, y, z0 + 8), &repeater("west"))?;
                } else {
                    self.dust((x, y, z0 + 8), &c_net)?;
                }
            }
        }
        self.on((x0, y, z0 + 1), &repeater("west"))?;
        self.dust((x0 + 1, y, z0 + 1), &sum_net)?;
        self.dust((x0 + 2, y, z0 + 1), &sum_net)?;
        for z in (z0 + 1)..=(z0 + 4) {
            self.dust((x0 + 3, y, z), &sum_net)?;
        }
        for x in (x0 + 4)..=(x0 + 23) {
            if x == x0 + 11 || x == x0 + 22 {
                self.on((x, y, z0 + 4), &repeater("west"))?;
            } else {
                self.dust((x, y, z0 + 4), &sum_net)?;
            }
        }
        Ok(())
    }

    /// 1-bit 4:2 carry-save compressor at `(x0, y = 2 * bit, z0)`, spanning `x0 ..= x0 + 23`, `z0 ..= z0 + 9`.
    fn compressor_4to2(
        &mut self,
        x0: i32,
        z0: i32,
        bit: usize,
        has_cin: bool,
        tag: &str,
    ) -> Result<(), HdlError> {
        self.first_half(x0, z0, bit, tag)?;
        let y = 2 * bit as i32;
        if has_cin {
            let z_in = if bit % 2 == 1 { z0 } else { z0 + 2 };
            let prev_tag = format!("{}_b{}", tag.rsplit_once("_b").unwrap().0, bit - 1);
            let cin_net = format!("{prev_tag}_cout_up");
            for z in z_in..=(z0 + 3) {
                self.dust((x0 + 13, y, z), &cin_net)?;
            }
        }

        let x3_net = format!("{tag}_x3");
        self.on((x0, y, z0 + 8), &repeater("west"))?;
        self.flat_east(x0 + 1, x0 + 9, y, z0 + 8, &x3_net)?;
        let s1_net = format!("{tag}_s1");
        self.dust((x0 + 9, y, z0 + 5), &s1_net)?;

        self.second_half(x0, z0, bit, tag)?;
        let sum_net = format!("{tag}_sum");
        for x in (x0 + 19)..=(x0 + 23) {
            self.dust((x, y, z0 + 4), &sum_net)?;
        }
        Ok(())
    }

    fn first_half(&mut self, x0: i32, z0: i32, bit: usize, tag: &str) -> Result<(), HdlError> {
        let y = 2 * bit as i32;
        let emit_up = bit + 1 < self.width;

        let t1a = format!("{tag}_1a");
        self.ha_north(x0, y, z0, true, true, emit_up, &t1a)?;

        let x2_net = format!("{tag}_x2");
        self.on((x0, y, z0 + 6), &repeater("west"))?;
        for x in (x0 + 1)..=(x0 + 3) {
            self.dust((x, y, z0 + 6), &x2_net)?;
        }

        let t1b = format!("{tag}_1b");
        self.ha_north(x0 + 4, y, z0 + 2, false, true, emit_up, &t1b)?;

        if emit_up {
            let cout_net = format!("{tag}_cout");
            self.tile
                .build
                .labels
                .insert((x0 + 4, y, z0), cout_net.clone());
            self.tile
                .build
                .labels
                .insert((x0 + 8, y, z0 + 2), cout_net.clone());
            for x in (x0 + 5)..=(x0 + 8) {
                self.dust((x, y, z0), &cout_net)?;
            }
            self.dust((x0 + 8, y, z0 + 1), &cout_net)?;

            let z_up = if bit % 2 == 0 { z0 } else { z0 + 2 };
            let up_net = format!("{tag}_cout_up");
            self.on((x0 + 9, y, z_up), &repeater("west"))?;
            self.dust((x0 + 10, y, z_up), &up_net)?;
            self.dust((x0 + 11, y + 1, z_up), &up_net)?;
            self.dust((x0 + 12, y + 2, z_up), &up_net)?;
        }

        Ok(())
    }

    fn second_half(&mut self, x0: i32, z0: i32, bit: usize, tag: &str) -> Result<(), HdlError> {
        let y = 2 * bit as i32;
        let emit_up = bit + 1 < self.width;
        let t2a = format!("{tag}_2a");
        self.ha_south(x0 + 10, y, z0 + 5, true, true, emit_up, &t2a)?;

        let t2b = format!("{tag}_2b");
        self.ha_south(x0 + 14, y, z0 + 3, true, false, emit_up, &t2b)?;

        if emit_up {
            let carry_net = format!("{tag}_c2");
            self.tile
                .build
                .labels
                .insert((x0 + 14, y, z0 + 9), carry_net.clone());
            self.tile
                .build
                .labels
                .insert((x0 + 18, y, z0 + 7), carry_net.clone());
            for x in (x0 + 15)..=(x0 + 18) {
                self.dust((x, y, z0 + 9), &carry_net)?;
            }
            self.dust((x0 + 18, y, z0 + 8), &carry_net)?;

            let z_up = if bit % 2 == 0 { z0 + 7 } else { z0 + 9 };
            let up_net = format!("{tag}_carry_up");
            self.on((x0 + 19, y, z_up), &repeater("west"))?;
            self.dust((x0 + 20, y, z_up), &up_net)?;
            self.dust((x0 + 21, y + 1, z_up), &up_net)?;
            self.dust((x0 + 22, y + 2, z_up), &up_net)?;
            self.dust((x0 + 23, y + 2, z_up), &up_net)?;
            self.dust((x0 + 23, y + 2, z0 + 8), &up_net)?;
        }

        Ok(())
    }

    /// Monotonic Z-funnel from `x_in` to `x_out = x_in + 7` for up to 4 non-crossing wires.
    /// Wire turn columns `x_turn` are passed explicitly (must be 2 apart for neighboring turns).
    fn funnel_4(
        &mut self,
        x_in: i32,
        x_out: i32,
        y: i32,
        z_src: [Option<i32>; 4],
        z_dst: [i32; 4],
        x_turn: [i32; 4],
        nets: [&str; 4],
        first_rep: i32,
    ) -> Result<(), HdlError> {
        for idx in 0..4 {
            let Some(zs) = z_src[idx] else {
                continue;
            };
            let zd = z_dst[idx];
            let xt = x_turn[idx];
            let net = nets[idx];
            if zs == zd {
                for x in (x_in + 1)..x_out {
                    self.dust((x, y, zs), net)?;
                }
                continue;
            }
            for x in (x_in + 1)..=xt {
                self.dust((x, y, zs), net)?;
            }
            let step = (zd - zs).signum();
            let dist = (zd - zs).abs();
            let facing = if step > 0 { "north" } else { "south" };
            for i in 1..=dist {
                let z = zs + step * i;
                let need_rep =
                    (i == first_rep || (i > first_rep && (i - first_rep) % 12 == 0)) && i < dist;
                if need_rep {
                    self.on((xt, y, z), &repeater(facing))?;
                } else {
                    self.dust((xt, y, z), net)?;
                }
            }
            for x in (xt + 1)..x_out {
                self.dust((x, y, zd), net)?;
            }
        }
        Ok(())
    }

    fn cpa_parity(&mut self, (x, y, z): Point, tag: &str) -> Result<(), HdlError> {
        let strip = format!("{tag}_s");
        let out = format!("{tag}_p");
        self.on((x - 1, y, z), &repeater("west"))?;
        self.on((x - 1, y, z + 3), &repeater("west"))?;
        for dz in 0..4 {
            self.dust((x, y, z + dz), &strip)?;
        }
        for dz in [0, 3] {
            self.dust((x + 1, y, z + dz), &strip)?;
        }
        for dz in [1, 2] {
            self.on((x + 1, y, z + dz), SUBTRACT)?;
            self.on((x + 2, y, z + dz), &repeater("west"))?;
            self.dust((x + 3, y, z + dz), &out)?;
        }
        Ok(())
    }

    fn cpa_seed(&mut self, x_cpa: i32, y: i32, z_cpa: i32, net: &str) -> Result<(), HdlError> {
        self.dust((x_cpa + 5, y, z_cpa + 9), net)?;
        self.on((x_cpa + 5, y, z_cpa + 8), &repeater("south"))?;
        self.dust((x_cpa + 5, y, z_cpa + 7), net)
    }

    fn final_cpa(&mut self, x_cpa: i32, z_cpa: i32, sync: bool) -> Result<(), HdlError> {
        for bit in 0..self.width {
            let y = 2 * bit as i32;
            let p_net = format!("cpa_b{bit}_p1_p");
            self.cpa_parity((x_cpa, y, z_cpa), &format!("cpa_b{bit}_p1"))?;
            for x in 4..=10 {
                self.dust((x_cpa + x, y, z_cpa + 1), &p_net)?;
            }

            if bit + 1 < self.width {
                let b_tap = format!("cpa_b{bit}_btap");
                for z in 4..=6 {
                    self.dust((x_cpa - 2, y, z_cpa + z), &b_tap)?;
                }
                for x in -1..=1 {
                    self.dust((x_cpa + x, y, z_cpa + 6), &b_tap)?;
                }
                for z in 3..=4 {
                    self.dust((x_cpa + 3, y, z_cpa + z), &p_net)?;
                }
                self.on((x_cpa + 3, y, z_cpa + 5), &repeater("north"))?;
                self.on((x_cpa + 2, y, z_cpa + 6), &repeater("west"))?;
                self.on((x_cpa + 3, y, z_cpa + 6), SUBTRACT)?;
                self.on((x_cpa + 4, y, z_cpa + 6), &repeater("west"))?;

                let g_stair = "cpa_g_stair";
                let k_stair = "cpa_k_stair";
                let c_out = format!("cpa_c_{}", bit + 1);

                self.dust((x_cpa + 5, y, z_cpa + 6), g_stair)?;
                self.dust((x_cpa + 6, y + 1, z_cpa + 6), g_stair)?;

                self.dust((x_cpa + 5, y, z_cpa + 2), &p_net)?;
                self.put((x_cpa + 5, y, z_cpa + 3), SOLID)?;
                self.put((x_cpa + 6, y, z_cpa + 3), WALL_TORCH_EAST)?;
                self.dust((x_cpa + 6, y, z_cpa + 4), k_stair)?;
                self.dust((x_cpa + 7, y, z_cpa + 4), k_stair)?;
                self.dust((x_cpa + 7, y + 1, z_cpa + 5), k_stair)?;

                self.on((x_cpa + 7, y + 1, z_cpa + 6), SUBTRACT)?;
                self.on((x_cpa + 8, y + 1, z_cpa + 6), &repeater("west"))?;
                self.dust((x_cpa + 9, y + 1, z_cpa + 6), &c_out)?;

                if (if sync { bit % 7 == 2 } else { bit % 5 == 4 }) && bit + 2 < self.width {
                    self.dust((x_cpa + 9, y + 1, z_cpa + 7), &c_out)?;
                    self.dust((x_cpa + 9, y + 2, z_cpa + 8), &c_out)?;
                    for x in 6..=9 {
                        self.dust((x_cpa + x, y + 2, z_cpa + 9), &c_out)?;
                    }
                    self.cpa_seed(x_cpa, y + 2, z_cpa, g_stair)?;
                    self.tile
                        .build
                        .labels
                        .insert((x_cpa + 5, y + 2, z_cpa + 9), c_out.clone());
                }
            }

            let c_in = format!("cpa_c_{bit}");
            self.put(
                (x_cpa + 9, y - 1, z_cpa + 5),
                if bit == 0 { GLASS } else { SOLID },
            )?;
            self.put((x_cpa + 9, y, z_cpa + 5), DUST)?;
            self.tile
                .build
                .labels
                .insert((x_cpa + 9, y, z_cpa + 5), c_in.clone());
            self.dust((x_cpa + 10, y, z_cpa + 5), &c_in)?;
            self.dust((x_cpa + 10, y, z_cpa + 2), &p_net)?;

            self.cpa_parity((x_cpa + 12, y, z_cpa + 2), &format!("cpa_b{bit}_p2"))?;
        }
        Ok(())
    }
}

// Both floorplans share the radix-4 recoder, diagonal operand sheet and
// four local 4:2 groups. Their reduction networks diverge at this boundary.
type Rows = Vec<Vec<(bool, Option<String>)>>;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Floorplan {
    Linear,
    Folded,
    Sync,
    Wide,
}

fn booth_quads(layout: Floorplan) -> Result<(Builder, Rows), HdlError> {
    let linear = layout == Floorplan::Linear;
    let mut b = Builder::new();

    // -------------------------------------------------------------------------
    // 1. West operand ports. The folded layout receives en below its result gate.
    // -------------------------------------------------------------------------
    if linear {
        b.pin("en", (0, 0, -6))?;
    }
    let wide = layout == Floorplan::Wide;
    let sync = layout == Floorplan::Sync || wide;
    let inputs = if wide { 24 } else { WIDTH };
    let groups = if wide { 13 } else { GROUPS };
    if wide {
        b.width = 48;
    }
    let az = if linear {
        -4
    } else if sync {
        0
    } else {
        -1
    };
    let bz = if linear { 0 } else { 1 };
    for bit in 0..inputs {
        let y = 2 * bit as i32;
        for (name, z) in [("a", az), ("b", bz)] {
            if sync {
                let p = (0, y, z);
                b.on(p, "minecraft:lever[face=floor,facing=west,powered=false]")?;
                b.tile.inputs.entry(name.into()).or_default().push(p);
            } else {
                b.pin(name, (0, y, z))?;
            }
        }
    }

    // -------------------------------------------------------------------------
    // 2. Diagonal `a[0..32]` distribution sheet (`X_AE = 13` even, `X_AO = 16` odd)
    //    16 Booth lanes `g = 0..15`, each 8 Z blocks wide (`z_lane = 8 * g`):
    //    - `a1 = a[k - 2g]` at `z = 8*g + 2` (`y = 2k`)
    //    - `a2 = a[k - 2g - 1]` at `z = 8*g + 4` (`y = 2k`)
    //    Refresh repeater at `z = 8*g + 6` for even `g` (period 16 blocks, min tap power >= 2).
    // -------------------------------------------------------------------------
    const X_AE: i32 = 13;
    const X_AO: i32 = 16;
    for i in 0..inputs {
        let y0 = 2 * i as i32;
        let xa = if i % 2 == 0 { X_AE } else { X_AO };
        let net = format!("a_{i}");
        b.on((1, y0, az), &repeater("west"))?;
        b.flat_east(2, xa, y0, az, &net)?;
        if linear {
            b.dust((xa, y0, -3), &net)?;
        }
        let launch = az + if linear { 2 } else { 1 };
        b.on((xa, y0, launch), &repeater("north"))?;
        for z in launch + 1..=2 {
            b.dust((xa, y0, z), &net)?;
        }

        // Advance through Booth lanes g = 0..15 while `i + 2g < 32`
        for g in 0..groups {
            let base_k = i + 2 * g;
            if base_k >= b.width {
                break;
            }
            let y1 = 2 * base_k as i32;
            let z_lane = 8 * g as i32;
            // Need a2 at z_lane+4 if `base_k + 1 < b.width`
            if base_k + 1 < b.width && !(wide && g == 12) {
                b.dust((xa, y1 + 1, z_lane + 3), &net)?;
                b.dust((xa, y1 + 2, z_lane + 4), &net)?;
            }
            // Need next lane g+1 at z_lane+10 if `base_k + 2 < b.width`
            if base_k + 2 < b.width && g + 1 < groups {
                b.dust((xa, y1 + 2, z_lane + 5), &net)?;
                if g % 2 == 0 {
                    b.on((xa, y1 + 2, z_lane + 6), &repeater("north"))?;
                } else {
                    b.dust((xa, y1 + 2, z_lane + 6), &net)?;
                }
                b.dust((xa, y1 + 2, z_lane + 7), &net)?;
                b.dust((xa, y1 + 2, z_lane + 8), &net)?;
                b.dust((xa, y1 + 3, z_lane + 9), &net)?;
                b.dust((xa, y1 + 4, z_lane + 10), &net)?;
            }
        }
    }

    // -------------------------------------------------------------------------
    // 3. `b[0..32]` Z-fanout at x = 2 with a short terminal segment,
    //    tapping `b[2g]` at `z = 8*g + 3` (`b1`), `b[2g+1]` at `z = 8*g + 6` (`b2`) AND
    //    (for `g < 15`) `z = 8*(g+1) + 0` (`b0` of group `g + 1`).
    // -------------------------------------------------------------------------
    for j in 0..inputs {
        let yj = 2 * j as i32;
        let b_net = format!("b_{j}");
        let g = j / 2;
        let is_odd = j % 2 == 1;
        // Furthest Z reached by b[j]:
        // - even j = 2g: reaches z = 8*g + 3 (`b1` of group g)
        // - odd j = 2g+1: reaches z = 8*g + 6 (`b2` of group g) and if g+1 < 16, z = 8*(g+1) (`b0` of group g+1)
        let z_end = if !is_odd {
            8 * g as i32 + 3
        } else if g + 1 < groups {
            8 * (g + 1) as i32
        } else {
            8 * g as i32 + 6
        };
        let z_tap1 = if !is_odd {
            8 * g as i32 + 3
        } else {
            8 * g as i32 + 6
        };
        let z_tap2 = (is_odd && g + 1 < groups).then_some(8 * (g + 1) as i32);

        b.on((1, yj, bz), &repeater("west"))?;
        // Use conductive treads where the dust drops down to x=3.
        let mut since_rep = 0i32;
        for z in bz..=z_end {
            let is_tap = z == z_tap1 || z_tap2 == Some(z);
            // Keep the final decoder tap within seven dust. The long
            // untapped prefix can take the full fifteen-cell span.
            let refresh = if linear {
                since_rep >= 7
            } else {
                since_rep >= 15 || (z == z_end - 7 && since_rep > 0)
            };
            if !is_tap && refresh && z < z_end {
                b.on((2, yj, z), &repeater("north"))?;
                since_rep = 0;
            } else if is_tap {
                b.tread_dust((2, yj, z), &b_net)?;
                since_rep += 1;
            } else {
                b.dust((2, yj, z), &b_net)?;
                since_rep += 1;
            }
        }
    }

    // -------------------------------------------------------------------------
    // 4. 16 Radix-4 Booth Decoders (`y_lo = 4*g - 4`, `y_hi = 4*g - 2`, below `a`)
    //    and 3 compact 5-wide vertical stairs per group:
    //    - `!s1` vertical stair at `X_ST1 = 19` (`x = 18..22`, tap at `19` Col A / `21` Col B), `z = z0 + 0`
    //    - `!s2` vertical stair at `X_ST1 = 19` (`x = 18..22`, tap at `19` Col A / `21` Col B), `z = z0 + 6`
    //    - `neg` vertical stair at `X_ST_NEG = 25` (`x = 24..28`, tap at `25` Col A / `27` Col B), `z = z0 + 0`
    // -------------------------------------------------------------------------
    const X_ST1: i32 = 19;
    const X_ST_NEG: i32 = 25; // Column A: 24/25, Column B: 27/28
    const X_XOR: i32 = 26; // ha_south(26, 2k, z0 + 2) -> PP_g[k] rep at (30, 2k, z0 + 3)

    for g in 0..groups {
        let z0 = 8 * g as i32;
        let y_base = 4 * g as i32;
        let y_lo = y_base - 4;
        let y_hi = y_base - 2;

        // Drop b0 (`b[2g-1]` at z0+0, y = 4g-2) 2 treads to y_lo = 4g-4 (x = 3..4)
        if g > 0 {
            let b0_net = format!("b_{}", 2 * g - 1);
            b.tread_dust((3, y_base - 3, z0), &b0_net)?;
            b.tread_dust((4, y_lo, z0), &b0_net)?;
            b.dust((5, y_lo, z0), &b0_net)?;
            b.dust((6, y_lo, z0), &b0_net)?;
        }

        // The unsigned top digit is 00:b23, so its magnitude is A or zero.
        if wide && g == 12 {
            b.on((7, y_lo, z0), &repeater("west"))?;
            b.dust((8, y_lo, z0), "top_select")?;
            b.dust((8, y_lo, z0 + 1), "top_select")?;
            b.on((9, y_lo, z0 + 1), &repeater("west"))?;
            b.dust((10, y_lo, z0 + 1), "top_select")?;
            b.on((11, y_lo, z0 + 1), &repeater("west"))?;
            b.put((12, y_lo, z0 + 1), SOLID)?;
            b.put((13, y_lo, z0 + 1), WALL_TORCH_EAST)?;
            b.dust((14, y_lo, z0 + 1), "ns1_12")?;
            for x in 14..=18 {
                b.dust((x, y_lo + (x - 15).max(0), z0), "ns1_12")?;
            }
            b.vertical_stair_1z_compact(X_ST1, z0, 24, inputs, "ns1_12")?;
            continue;
        }
        // Drop b1 (`b[2g]` at z0+3, y = 4g) 2 treads to y_hi = 4g-2 (x = 3..4):
        // - North detour at y_hi along z0+2 (`x = 4..6`) -> (6, y_hi, z0+3) for d21 = b1 ^ b2
        // - Drop 2 more treads along z0+3 (`x = 5..6`) to y_lo = 4g-4 for s1 = b0 ^ b1
        let b1_net = format!("b_{}", 2 * g);
        b.tread_dust((3, y_base - 1, z0 + 3), &b1_net)?;
        b.tread_dust((4, y_hi, z0 + 3), &b1_net)?;
        b.dust((4, y_hi, z0 + 2), &b1_net)?;
        b.dust((5, y_hi, z0 + 2), &b1_net)?;
        b.dust((6, y_hi, z0 + 2), &b1_net)?;
        b.dust((6, y_hi, z0 + 3), &b1_net)?;
        b.tread_dust((5, y_lo + 1, z0 + 3), &b1_net)?;
        b.tread_dust((6, y_lo, z0 + 3), &b1_net)?;

        // Drop b2 (`b[2g+1]` at z0+6, y = 4g+2) 4 treads to y_hi = 4g-2 (x = 3..6) for d21,
        // and branch north to z0+5 -> 2 treads down to y_lo (x = 7..8) -> z0+6 for `neg = b2`.
        let b2_net = format!("b_{}", 2 * g + 1);
        for s in 1..=4 {
            b.tread_dust((2 + s, y_base + 2 - s, z0 + 6), &b2_net)?;
        }
        b.tread_dust((6, y_hi, z0 + 5), &b2_net)?;
        b.tread_dust((7, y_lo + 1, z0 + 5), &b2_net)?;
        b.tread_dust((8, y_lo, z0 + 5), &b2_net)?;
        b.dust((8, y_lo, z0 + 6), &b2_net)?;

        // 1) s1 = b0 ^ b1 at y_lo (z0 + 0..3, x = 7..11 -> rep at (11, y_lo, z0 + 1)).
        //    Drive SOLID(12, y_lo, z0 + 1) directly from the repeater so it strongly powers both
        //    WALL_TORCH_EAST(13, y_lo, z0 + 1) (`!s1`) AND dust(12, y_lo, z0 + 2) (`s1` for `!s2`).
        b.ha_south(7, y_lo, z0, true, true, false, &format!("dec_g{g}_s1"))?;
        let s1_net = format!("dec_g{g}_s1_out");
        let ns1_net = format!("ns1_{g}");
        b.put((12, y_lo, z0 + 1), SOLID)?;
        b.put((13, y_lo, z0 + 1), WALL_TORCH_EAST)?;
        b.dust((14, y_lo, z0 + 1), &ns1_net)?;
        b.dust((14, y_lo, z0), &ns1_net)?;
        b.dust((15, y_lo, z0), &ns1_net)?;
        b.dust((16, y_lo + 1, z0), &ns1_net)?;
        b.dust((17, y_lo + 2, z0), &ns1_net)?;
        b.dust((18, y_lo + 3, z0), &ns1_net)?;
        b.vertical_stair_1z_compact(X_ST1, z0, 2 * g, inputs, &ns1_net)?;

        // 2) d21 = b1 ^ b2 at y_hi (z0 + 3..6, x = 8..12 -> rep at (12, y_hi, z0 + 4))
        // Starting at x = 8 keeps d21's dust strip (x = 9) |dx| = 2 clear of b2's drop at (7, y_lo+1, z0+5)!
        b.dust((7, y_hi, z0 + 3), &b1_net)?;
        b.dust((7, y_hi, z0 + 6), &b2_net)?;
        b.ha_south(8, y_hi, z0 + 3, true, true, false, &format!("dec_g{g}_d21"))?;
        // Invert d21 -> !d21 at (13, y_hi, z0+4) solid + (14, y_hi, z0+4) wall torch,
        // wire-OR with s1 climbed from (12, y_lo, z0+1) to form `!s2 = s1 | !d21`!
        let ns2_net = format!("ns2_{g}");
        b.put((13, y_hi, z0 + 4), SOLID)?;
        b.put((14, y_hi, z0 + 4), WALL_TORCH_EAST)?;
        b.dust((15, y_hi, z0 + 4), &ns2_net)?;
        b.dust((12, y_lo, z0 + 2), &s1_net)?;
        b.dust((13, y_lo + 1, z0 + 2), &s1_net)?;
        b.dust((14, y_hi, z0 + 2), &s1_net)?;
        b.on((15, y_hi, z0 + 2), &repeater("west"))?;
        b.dust((16, y_hi, z0 + 2), &ns2_net)?;
        b.dust((16, y_hi, z0 + 3), &ns2_net)?;
        b.dust((16, y_hi, z0 + 4), &ns2_net)?;
        b.on((16, y_hi, z0 + 5), &repeater("north"))?;
        b.dust((16, y_hi, z0 + 6), &ns2_net)?;
        b.dust((17, y_hi, z0 + 6), &ns2_net)?;
        b.dust((18, y_hi + 1, z0 + 6), &ns2_net)?;
        b.vertical_stair_1z_compact(X_ST1, z0 + 6, 2 * g, inputs + 1, &ns2_net)?;

        // 3) `neg = b2` runs east at y_lo along z0+6 (x = 9..19), turns north to z0+0 at x = 19,
        //    then climbs to `X_ST_NEG = 25` (g < 15) or directly to `y = 62` (g == 15).
        let neg_net = format!("neg_{g}");
        b.on((9, y_lo, z0 + 6), &repeater("west"))?;
        for x in 10..=17 {
            b.dust((x, y_lo, z0 + 6), &neg_net)?;
        }
        b.on((18, y_lo, z0 + 6), &repeater("west"))?;
        b.dust((19, y_lo, z0 + 6), &neg_net)?;
        for z in z0..=(z0 + 5) {
            b.dust((19, y_lo, z), &neg_net)?;
        }
        if g < 15 {
            b.on((20, y_lo, z0), &repeater("west"))?;
            b.dust((21, y_lo, z0), &neg_net)?;
            b.dust((22, y_lo + 1, z0), &neg_net)?;
            b.dust((23, y_lo + 2, z0), &neg_net)?;
            b.dust((24, y_lo + 3, z0), &neg_net)?;
            b.vertical_stair_1z_compact(X_ST_NEG, z0, 2 * g, b.width, &neg_net)?;
        } else {
            // Group 15 (k = 30, 31): neg_15 arrives at (19, 56, 120) with power 9;
            // climb 6 steps (20, 57)..(25, 62) -> arrives at (25, 62, 120) with power 3 -> SUBTRACT(26, 62, 120).
            for s in 1..=6 {
                b.dust((19 + s, y_lo + s, z0), &neg_net)?;
            }
        }
    }

    // -------------------------------------------------------------------------
    // 5. 272 Radix-4 Booth Partial-Product Cells (`k = 2g .. 31`)
    //    - `a1 & s1` at `(x_and, 2k, z0 + 2)` (`x_and = 19` on Col A, `21` on Col B)
    //    - `a2 & s2` at `(x_and, 2k, z0 + 4)` (only for `k > 2g`)
    //    - `mag` wire-OR at `(x_and + 1, 2k, z0 + 2..4)`, routed to `(25, 2k, z0 + 5)`
    //    - `PP_g[k] = mag ^ neg` via `ha_south(X_XOR = 26, 2k, z0 + 2)` -> rep at `(30, 2k, z0 + 3)`
    //    - Special group 15 (`k = 30, 31`): absorbs `neg_15` mod `2^32` directly!
    // -------------------------------------------------------------------------
    for g in 0..groups {
        let z0 = 8 * g as i32;
        for k in (2 * g)..b.width {
            let y = 2 * k as i32;
            let idx = k - 2 * g;
            let on_b = (idx / 4) % 2 == 1;
            let x_and = if on_b { X_ST1 + 2 } else { X_ST1 };
            let i1 = idx;
            let a1_net = format!("a1_{g}_{k}");
            let z_a1 = z0 + 2;
            if wide && idx > 24 {
                // Above the shifted operand only the Booth sign extends.
                let x = if on_b { 27 } else { 25 };
                b.on((x, y, z0 + 1), &repeater("north"))?;
                b.dust((x, y, z0 + 2), &format!("neg_tap_{g}_{k}"))?;
                for dx in x..=29 {
                    b.dust((dx, y, z0 + 3), &format!("neg_tap_{g}_{k}"))?;
                }
                b.on((30, y, z0 + 3), &repeater("west"))?;
                continue;
            }
            if idx < inputs {
                if i1 % 2 == 0 {
                    b.on((X_AE + 1, y, z_a1), &repeater("west"))?;
                    b.dust((X_AE + 2, y, z_a1), &a1_net)?;
                    b.on((X_AO, y, z_a1), &repeater("west"))?;
                    for x in (X_AO + 1)..x_and {
                        b.dust((x, y, z_a1), &a1_net)?;
                    }
                } else {
                    b.on((X_AO + 1, y, z_a1), &repeater("west"))?;
                    for x in (X_AO + 2)..x_and {
                        b.dust((x, y, z_a1), &a1_net)?;
                    }
                }
                b.on((x_and, y, z0 + 1), &repeater("north"))?;
                b.on((x_and, y, z_a1), SUBTRACT)?;
            }
            if wide && g == 12 {
                let name = format!("top_{k}");
                b.dust((x_and + 1, y, z0 + 2), &name)?;
                for x in x_and + 1..=29 {
                    b.dust((x, y, z0 + 3), &name)?;
                }
                b.on((30, y, z0 + 3), &repeater("west"))?;
                continue;
            }
            let has_a2 = k > 2 * g;
            if has_a2 {
                let i2 = k - 2 * g - 1;
                let a2_net = format!("a2_{g}_{k}");
                let z_a2 = z0 + 4;
                if i2 % 2 == 0 {
                    b.on((X_AE + 1, y, z_a2), &repeater("west"))?;
                    b.dust((X_AE + 2, y, z_a2), &a2_net)?;
                    b.on((X_AO, y, z_a2), &repeater("west"))?;
                    for x in (X_AO + 1)..x_and {
                        b.dust((x, y, z_a2), &a2_net)?;
                    }
                } else {
                    b.on((X_AO + 1, y, z_a2), &repeater("west"))?;
                    for x in (X_AO + 2)..x_and {
                        b.dust((x, y, z_a2), &a2_net)?;
                    }
                }
                b.on((x_and, y, z0 + 5), &repeater("south"))?;
                b.on((x_and, y, z_a2), SUBTRACT)?;
            }

            // Combine `mag = (a1 & s1) | (a2 & s2)` at `x_and + 1`.
            let mag_net = format!("mag_{g}_{k}");
            if g == 15 && k == 30 {
                // Group 15, k = 30 (idx = 0 -> Col A, x_and = 19): `PP_15[30] = a[0] & s1` (no `^ neg`!),
                // AND climb a copy to k = 31 (y = 62) to compute `!(a[0] & s1)` at (26, 62, 121).
                b.dust((20, y, z0 + 2), &mag_net)?;
                b.dust((20, y, z0 + 3), &mag_net)?;
                for x in 21..=29 {
                    b.dust((x, y, z0 + 3), &mag_net)?;
                }
                b.on((30, y, z0 + 3), &repeater("west"))?;
                b.dust((20, y, z0 + 1), &mag_net)?;
                b.dust((21, y + 1, z0 + 1), &mag_net)?;
                b.dust((22, y + 2, z0 + 1), &mag_net)?;
                b.on((23, y + 2, z0 + 1), &repeater("west"))?;
                b.put((24, y + 2, z0 + 1), SOLID)?;
                b.put((25, y + 2, z0 + 1), WALL_TORCH_EAST)?;
                b.dust((26, y + 2, z0 + 1), "g15_n_a0s1")?;
                continue;
            }

            for z in (z0 + 2)..=(z0 + 4) {
                b.dust((x_and + 1, y, z), &mag_net)?;
            }
            for x in (x_and + 2)..=24 {
                b.dust((x, y, z0 + 4), &mag_net)?;
            }
            b.dust((24, y, z0 + 5), &mag_net)?;
            b.dust((25, y, z0 + 5), &mag_net)?;

            // Drive `neg` into `ha_south(26, y, z0 + 2)`'s strip at `(27, y, z0 + 2)`:
            // - Column A (`!on_b`, `g < 15`): rep("north") at `(25, y, z0+1)` -> dust `(25, y, z0+2)` -> `emit_a_rep = true` at `(26, y, z0+2)`
            // - Column B (`on_b`, `g < 15`): rep("north") at `(27, y, z0+1)` directly into strip (`emit_a_rep = false`)
            // - `g == 15, k == 31`: gate `neg_15` by `!(a[0] & s1)` at `(26, 62, 120)` -> `dust(27, 62, 120)` -> rep("north") at `(27, 62, 121)` (`emit_a_rep = false`).
            let emit_a_rep = if g == 15 {
                b.on((26, y, z0), SUBTRACT)?;
                b.dust((27, y, z0), "g15_carry31")?;
                b.on((27, y, z0 + 1), &repeater("north"))?;
                false
            } else if !on_b {
                b.on((X_ST_NEG, y, z0 + 1), &repeater("north"))?;
                b.dust((X_ST_NEG, y, z0 + 2), &format!("neg_tap_{g}_{k}"))?;
                true
            } else {
                b.on((X_ST_NEG + 2, y, z0 + 1), &repeater("north"))?;
                false
            };

            // `PP_g[k] = mag ^ neg` leaves via repeater at `(30, y, z0 + 3)`.
            b.ha_south(
                X_XOR,
                y,
                z0 + 2,
                emit_a_rep,
                true,
                false,
                &format!("pp_{g}_{k}"),
            )?;
        }

        // For `g < 15` with `g % 4 != 3`, tap hot-1 `neg_g` east from `(X_ST_NEG = 25, y = 4g, z0)`
        // to `x = 30`. For `g = 3, 7, 11`, tap south along `z0 + 6` (`z = 30, 62, 94`).
        if g < 15 && !(wide && g == 12) {
            let y_lsb = 4 * g as i32;
            let hot_net = format!("hot_{g}");
            if g % 4 != 3 {
                b.on((26, y_lsb, z0), &repeater("west"))?;
                for x in 27..=30 {
                    b.dust((x, y_lsb, z0), &hot_net)?;
                }
            } else {
                let y_lo = y_lsb - 4;
                b.on((20, y_lo, z0 + 6), &repeater("west"))?;
                for x in 21..=27 {
                    b.dust((x, y_lo, z0 + 6), &hot_net)?;
                }
                b.on((28, y_lo, z0 + 6), &repeater("west"))?;
                b.dust((29, y_lo, z0 + 6), &hot_net)?;
                b.dust((30, y_lo + 1, z0 + 6), &hot_net)?;
                b.dust((31, y_lo + 2, z0 + 6), &hot_net)?;
                b.dust((32, y_lo + 3, z0 + 6), &hot_net)?;
                b.dust((33, y_lsb, z0 + 6), &hot_net)?;
            }
        }
    }

    // -------------------------------------------------------------------------
    // 6. 3-Stage Left-Aligned Binary 4:2 Carry-Save Compressor Tree (`16 -> 8 -> 4 -> 2`)
    //    `neg` vertical stairs end at x = 28 (Column B odd); Booth XOR rep is at x = 30.
    //    Funnel PPG->S1 starts turns at x = 31..35 (|dx| >= 3 clear of x = 28) into X_S1 = 36!
    // -------------------------------------------------------------------------
    const X_S1: i32 = 36;

    let mut s1_out: Vec<Vec<(bool, Option<String>)>> = vec![vec![(false, None); b.width]; 4];
    for c in 0..if wide { 3 } else { 4 } {
        let z_base = 32 * c as i32;
        let upper = c % 2 == 0 && (linear || c == 0);
        let z0_dst = z_base + if upper { 8 } else { 4 };
        let min_bit = 8 * c;
        let z_dst = [z0_dst + 1, z0_dst + 4, z0_dst + 6, z0_dst + 8];
        for bit in min_bit..b.width {
            let y = 2 * bit as i32;
            let g0 = 4 * c;
            let g1 = 4 * c + 1;
            let g2 = 4 * c + 2;
            let g3 = 4 * c + 3;
            let rel = bit - min_bit;

            let (z_src, nets, x_turn): ([Option<i32>; 4], [String; 4], [i32; 4]) = match rel {
                0 => (
                    [Some(z_base), Some(z_base + 3), None, None],
                    [
                        format!("hot_{g0}"),
                        format!("pp_{g0}_{bit}_out"),
                        String::new(),
                        String::new(),
                    ],
                    [33, 31, 31, 33],
                ),
                1 => (
                    [Some(z_base + 3), None, None, None],
                    [
                        format!("pp_{g0}_{bit}_out"),
                        String::new(),
                        String::new(),
                        String::new(),
                    ],
                    [31, 31, 31, 31],
                ),
                2 => (
                    [Some(z_base + 3), Some(z_base + 8), Some(z_base + 11), None],
                    [
                        format!("pp_{g0}_{bit}_out"),
                        format!("hot_{g1}"),
                        format!("pp_{g1}_{bit}_out"),
                        String::new(),
                    ],
                    if upper {
                        [35, 33, 31, 35]
                    } else {
                        [31, 31, 31, 31]
                    },
                ),
                3 => (
                    [Some(z_base + 3), Some(z_base + 11), None, None],
                    [
                        format!("pp_{g0}_{bit}_out"),
                        format!("pp_{g1}_{bit}_out"),
                        String::new(),
                        String::new(),
                    ],
                    [33, 31, 31, 31],
                ),
                4 => (
                    [
                        Some(z_base + 3),
                        Some(z_base + 11),
                        Some(z_base + 16),
                        Some(z_base + 19),
                    ],
                    [
                        format!("pp_{g0}_{bit}_out"),
                        format!("pp_{g1}_{bit}_out"),
                        format!("hot_{g2}"),
                        format!("pp_{g2}_{bit}_out"),
                    ],
                    if upper {
                        [33, 31, 31, 33]
                    } else {
                        [31, 31, 33, 35]
                    },
                ),
                5 => (
                    [Some(z_base + 3), Some(z_base + 11), Some(z_base + 19), None],
                    [
                        format!("pp_{g0}_{bit}_out"),
                        format!("pp_{g1}_{bit}_out"),
                        format!("pp_{g2}_{bit}_out"),
                        String::new(),
                    ],
                    if upper {
                        [33, 31, 31, 33]
                    } else {
                        [31, 31, 33, 33]
                    },
                ),
                _ => (
                    [
                        Some(z_base + 3),
                        Some(z_base + 11),
                        Some(z_base + 19),
                        Some(z_base + 27),
                    ],
                    [
                        format!("pp_{g0}_{bit}_out"),
                        format!("pp_{g1}_{bit}_out"),
                        format!("pp_{g2}_{bit}_out"),
                        format!("pp_{g3}_{bit}_out"),
                    ],
                    if upper {
                        [33, 31, 31, 33]
                    } else {
                        [31, 31, 33, 35]
                    },
                ),
            };
            b.funnel_4(
                30,
                X_S1,
                y,
                z_src,
                z_dst,
                x_turn,
                [&nets[0], &nets[1], &nets[2], &nets[3]],
                8,
            )?;

            let tag = format!("s1_g{c}_b{bit}");
            if !linear {
                s1_out[c][bit] = folded::elbow(&mut b, X_S1, z0_dst, c, bit)?;
            } else if rel == 0 {
                b.passthrough_slice(X_S1, z0_dst, bit, true, &tag)?;
                s1_out[c][bit] = (true, Some(format!("{tag}_pass_c")));
            } else if rel == 1 {
                b.passthrough_slice(X_S1, z0_dst, bit, false, &tag)?;
                s1_out[c][bit] = (true, None);
            } else {
                b.compressor_4to2(X_S1, z0_dst, bit, rel > 2, &tag)?;
                let carry_in = (rel > 2).then(|| format!("s1_g{c}_b{}_carry_up", bit - 1));
                s1_out[c][bit] = (true, carry_in);
            }
        }

        if c < 3 && linear {
            let g3 = 4 * c + 3;
            let y_h = 2 * (8 * c + 6) as i32;
            let z_h = z_base + 30;
            let hnet = format!("hot_{g3}");
            b.on((34, y_h, z_h), &repeater("west"))?;
            b.flat_east(35, X_S1 + 21, y_h, z_h, &hnet)?;
            b.on((X_S1 + 22, y_h, z_h), &repeater("west"))?;
            b.dust((X_S1 + 23, y_h, z_h), &hnet)?;
        }
    }

    Ok((b, s1_out))
}

fn generate() -> Result<Tile, HdlError> {
    let (mut b, s1_out) = booth_quads(Floorplan::Linear)?;
    const X_S1: i32 = 36;
    const Z0_S1: [i32; 4] = [8, 36, 72, 100];
    // Stage 2 (`X_S2 = X_S1 + 29 = 65`, 2 compressors `g = 0..1`, `z0 = [11, 75]`)
    const X_S2: i32 = X_S1 + 29; // 65
    let mut s2_out: Vec<Vec<(bool, Option<String>)>> = vec![vec![(false, None); WIDTH]; 2];
    for g in 0..2 {
        let gl = 2 * g;
        let gr = 2 * g + 1;
        let zl = Z0_S1[gl];
        let zr = Z0_S1[gr];
        let z0_dst = zl + 3; // 11 for g=0, 75 for g=1
        let min_l = 8 * gl;
        let min_r = 8 * gr;
        let hot_bit = min_r - 2;
        let hot_g = 4 * gl + 3;
        let z_hot = 32 * gl as i32 + 30;
        for bit in min_l..WIDTH {
            let y = 2 * bit as i32;
            let (sl, ref cl) = s1_out[gl][bit];
            let (sr, ref cr) = s1_out[gr][bit];
            let inject_hot = bit == hot_bit;
            let n0 = format!("s1_g{gl}_b{bit}_sum");
            let n1 = cl.as_deref().unwrap_or("");
            let n2 = if inject_hot {
                format!("hot_{hot_g}")
            } else {
                format!("s1_g{gr}_b{bit}_sum")
            };
            let n3 = cr.as_deref().unwrap_or("");
            b.funnel_4(
                X_S1 + 23,
                X_S2,
                y,
                [
                    sl.then_some(zl + 4),
                    cl.as_ref().map(|_| zl + 8),
                    if inject_hot {
                        Some(z_hot)
                    } else {
                        sr.then_some(zr + 4)
                    },
                    cr.as_ref().map(|_| zr + 8),
                ],
                [z0_dst + 1, z0_dst + 4, z0_dst + 6, z0_dst + 8],
                [X_S1 + 24, X_S1 + 24, X_S1 + 26, X_S1 + 28],
                [&n0, n1, &n2, n3],
                4,
            )?;

            let tag = format!("s2_g{g}_b{bit}");
            if bit < hot_bit {
                b.passthrough_slice(X_S2, z0_dst, bit, cl.is_some(), &tag)?;
                s2_out[g][bit] = (true, cl.as_ref().map(|_| format!("{tag}_pass_c")));
            } else {
                b.compressor_4to2(X_S2, z0_dst, bit, bit > hot_bit, &tag)?;
                let carry_in = (bit > hot_bit).then(|| format!("s2_g{g}_b{}_carry_up", bit - 1));
                s2_out[g][bit] = (true, carry_in);
            }
        }
    }

    // Forward `hot_7` (`k = 14`, `y = 28`, `z = 62`) straight east past Stage 2 (x = 66..95)!
    // Check: Stage 2 g=0 occupies z = 11..20, Stage 2 g=1 occupies z = 75..84 -> z = 62 is 100% open air!
    b.on((X_S1 + 24, 28, 62), &repeater("west"))?;
    b.flat_east(X_S1 + 25, X_S2 + 23, 28, 62, "hot_7")?;

    // Stage 3 (`X_S3 = X_S2 + 29 = 94`, 1 compressor `g = 0`, `Z0_S3 = 14`, `comp_start = 14` for `hot_7`)
    const X_S3: i32 = X_S2 + 29; // 94
    const Z0_S3: i32 = 14;
    let mut s3_out: Vec<(bool, Option<String>)> = vec![(false, None); WIDTH];
    for bit in 0..WIDTH {
        let y = 2 * bit as i32;
        let (sl, ref cl) = s2_out[0][bit];
        let (sr, ref cr) = s2_out[1][bit];
        let inject_hot = bit == 14;
        let n0 = format!("s2_g0_b{bit}_sum");
        let n1 = cl.as_deref().unwrap_or("");
        let n2 = if inject_hot {
            "hot_7".to_owned()
        } else {
            format!("s2_g1_b{bit}_sum")
        };
        let n3 = cr.as_deref().unwrap_or("");
        b.funnel_4(
            X_S2 + 23,
            X_S3,
            y,
            [
                sl.then_some(11 + 4),
                cl.as_ref().map(|_| 11 + 8),
                if inject_hot {
                    Some(62)
                } else {
                    sr.then_some(75 + 4)
                },
                cr.as_ref().map(|_| 75 + 8),
            ],
            [Z0_S3 + 1, Z0_S3 + 4, Z0_S3 + 6, Z0_S3 + 8],
            [X_S2 + 24, X_S2 + 24, X_S2 + 26, X_S2 + 28],
            [&n0, n1, &n2, n3],
            4,
        )?;

        let tag = format!("s3_g0_b{bit}");
        if bit < 14 {
            b.passthrough_slice(X_S3, Z0_S3, bit, cl.is_some(), &tag)?;
            s3_out[bit] = (true, cl.as_ref().map(|_| format!("{tag}_pass_c")));
        } else {
            b.compressor_4to2(X_S3, Z0_S3, bit, bit > 14, &tag)?;
            let carry_in = (bit > 14).then(|| format!("s3_g0_b{}_carry_up", bit - 1));
            s3_out[bit] = (true, carry_in);
        }
    }

    // -------------------------------------------------------------------------
    finish_product(&mut b, &s3_out, Floorplan::Linear)?;
    Ok(b.tile)
}

// Common 32-bit prefix carry and gated result slice. Local coordinates
// match the east-running version. The folded variant turns this whole
// slice with its compressor and brings enable directly from below.
fn finish_product(
    b: &mut Builder,
    s3_out: &[(bool, Option<String>)],
    layout: Floorplan,
) -> Result<(), HdlError> {
    let front = layout == Floorplan::Linear;
    const X_S3: i32 = 94;

    let x_cpa = if front { 121 } else { 126 };
    let z_cpa = if front { 18 } else { 14 };
    if front {
        for bit in 0..b.width {
            let y = 2 * bit as i32;
            let s_net = format!("s3_g0_b{bit}_sum");
            b.dust((X_S3 + 24, y, z_cpa), &s_net)?;
            b.dust((X_S3 + 25, y, z_cpa), &s_net)?;

            if let Some(ref c_net) = s3_out[bit].1 {
                b.dust((X_S3 + 24, y, z_cpa + 4), c_net)?;
                b.dust((X_S3 + 24, y, z_cpa + 3), c_net)?;
                b.dust((X_S3 + 25, y, z_cpa + 3), c_net)?;
            }
        }
    } else {
        folded::adder_entry(b, s3_out)?;
    }
    b.final_cpa(
        x_cpa,
        z_cpa,
        layout == Floorplan::Sync || layout == Floorplan::Wide,
    )?;
    for bit in 0..b.width - 1 {
        if let Some(ref c_net) = s3_out[bit].1 {
            let y = 2 * bit as i32;
            for z in 4..=6 {
                b.tile
                    .build
                    .labels
                    .insert((x_cpa - 2, y, z_cpa + z), c_net.clone());
            }
            for x in -1..=1 {
                b.tile
                    .build
                    .labels
                    .insert((x_cpa + x, y, z_cpa + 6), c_net.clone());
            }
        }
    }

    // -------------------------------------------------------------------------
    // 8. Writeback Enable (`en`) Distribution & Output Gate (`y = y_raw & en`)
    // -------------------------------------------------------------------------
    if layout == Floorplan::Wide {
        for k in 0..48 {
            for x in x_cpa + 16..=x_cpa + 22 {
                b.dust((x, k * 2, z_cpa + 3), &format!("cpa_b{k}_p2_p"))?;
            }
        }
        return Ok(());
    }
    let z_out: i32 = z_cpa + 3;
    let x_en_z: i32 = x_cpa + 12;
    let x_gate: i32 = x_en_z + 9;
    let z_en_stair: i32 = z_out - 2;

    if front {
        b.on((1, 0, -6), &repeater("west"))?;
        b.flat_east(2, x_en_z - 3, 0, -6, "en_bus")?;
        b.tread_dust((x_en_z - 2, 0, -6), "en_bus")?;
        b.tread_dust((x_en_z - 1, -1, -6), "en_bus")?;
        b.tread_dust((x_en_z, -2, -6), "en_bus")?;
        b.on((x_en_z, -2, -5), &repeater("north"))?;
        b.flat_z_period(x_en_z, -2, -4, z_en_stair, false, 12, "en_bus")?;
    } else {
        b.pin("en", (x_en_z, -2, z_en_stair))?;
    }
    b.on((x_en_z + 1, -2, z_en_stair), &repeater("west"))?;
    b.put((x_en_z + 2, -2, z_en_stair), SOLID)?;
    b.put((x_en_z + 3, -2, z_en_stair), WALL_TORCH_EAST)?;
    b.on((x_en_z + 4, -2, z_en_stair), &repeater("west"))?;
    b.dust((x_en_z + 5, -2, z_en_stair), "nen_stair")?;
    b.dust((x_en_z + 6, -1, z_en_stair), "nen_stair")?;
    b.vertical_stair_1z(x_en_z + 7, z_en_stair, 0, "nen_stair")?;

    for bit in 0..b.width {
        let y = 2 * bit as i32;
        let raw_net = format!("cpa_b{bit}_p2_p");
        for x in (x_cpa + 16)..(x_gate - 1) {
            b.dust((x, y, z_out), &raw_net)?;
        }
        b.on((x_gate - 1, y, z_out), &repeater("west"))?;
        b.on((x_gate, y, z_out - 1), &repeater("north"))?;
        b.on((x_gate, y, z_out), SUBTRACT)?;
        if !front {
            b.dust((x_gate + 1, y, z_out), &format!("y_{bit}"))?;
            continue;
        }
        b.on((x_gate + 1, y, z_out), &repeater("west"))?;
        let out_p = (x_gate + 2, y, z_out);
        b.dust(out_p, &format!("y_{bit}"))?;
        b.tile
            .outputs
            .entry("y".to_owned())
            .or_default()
            .push(out_p);
    }

    Ok(())
}

#[path = "mul32_folded.rs"]
mod folded;
pub use folded::FoldedMul32;

/// Full unsigned 24 by 24 significand multiplier with a 48-bit product.
#[derive(Default, Debug, Clone, Copy)]
pub struct Mul24;
impl Mul24 {
    /// Game ticks between an input change and the aligned product.
    pub const LATENCY_GT: usize = 166;
    /// Minimum supported spacing between consecutive input words, in game ticks.
    pub const INTERVAL_GT: usize = 6;

    /// Construct a combinational multiplier.
    pub fn new() -> Self {
        Self
    }
    /// Build the full precision product and matched physical Booth tree.
    pub fn build(self) -> Result<Hardware, HdlError> {
        Hardware::new(
            crate::hardware::Multiplier::new().word_width(24).build()?,
            folded::wide,
        )
    }
}
