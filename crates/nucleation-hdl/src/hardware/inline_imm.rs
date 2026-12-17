//! Compact, `bycl.schem`-inspired inline 32-bit RISC-V RV32I immediate generator.
//!
//! [`InlineImmGen32`] extracts and sign-extends all five RV32I immediate formats (`I`, `S`,
//! `B`, `U`, `J`, plus `0` when no format select is asserted) **directly inline on a 32-bit
//! vertical instruction bus (`y = 2 * bit`)** in a 27-block-deep tile (`x = 0..=26`),
//! replacing large off-bus PLA ROMs with direct vertical bit shifts and per-bit `SUBTRACT`
//! comparator gates.
//!
//! ## RISC-V RV32I Immediate Mapping
//! Given 32-bit instruction `inst[31:0]` and format selects `sel_i`, `sel_s`, `sel_b`,
//! `sel_u`, `sel_j`:
//! - `imm[0]`: `(inst[20] & sel_i) | (inst[7] & sel_s)`
//! - `imm[1..=4]`: `(inst[20 + k] & (sel_i | sel_j)) | (inst[7 + k] & (sel_s | sel_b))`
//! - `imm[5..=10]`: `inst[20 + k] & (sel_i | sel_s | sel_b | sel_j)`
//! - `imm[11]`: `(inst[20] & sel_j) | (inst[31] & (sel_i | sel_s)) | (inst[7] & sel_b)`
//! - `imm[12..=19]`: `(inst[k] & (sel_u | sel_j)) | (inst[31] & (sel_i | sel_s | sel_b))`
//! - `imm[20..=30]`: `(inst[k] & sel_u) | (inst[31] & (sel_i | sel_s | sel_b | sel_j))`
//! - `imm[31]`: `inst[31] & (sel_i | sel_s | sel_b | sel_u | sel_j)`
//!
//! ## Architecture (`x = 0..=26`, `y = -10..=62`, `z = -13..=14`)
//! 1. **Inline Vertical Bit Shifters (`x = 3..=19`):**
//!    - Even/odd 4-leg descending switchbacks (`9 + 9 + 11 + 11 = -40 Y`, north at
//!      `z = -2..=-13`) shift `inst[20..=30]` to `imm[0..=10]` at 4-block vertical pitch per
//!      plane, with a zero-overhead Leg-2 tap at `(5, 22, -2)` delivering `inst[20]` to
//!      `imm[11]`.
//!    - Even/odd 2-leg descending switchbacks (`7 + 7 = -14 Y`, south at `z = 6..=13`) shift
//!      `inst[7..=11]` to `imm[0..=4]`.
//!    - A single 2×1 glowstone/glass riser (`x = 5, z = 2..=3`) lifts `inst[7]` by `+8 Y` to
//!      `y = 22`, where a dedicated Lane-2 `SUBTRACT` comparator gates `inst[7] & sel_b` down
//!      the center corridor (`z = 2`).
//!    - A single `3×3` [`crate::routing::spiral_drop_down`] drops `inst[31]` from `y = 62` to
//!      `y = 22` into a 1-wide tapped glowstone/glass riser (`x = 18..=19, z = 6`) that fans
//!      the sign bit out to every even level `y = 22..=60` on Lane 1 (`z = 4`).
//!    - Bits `inst[12..=31]` pass straight east along `z = 0` with zero vertical shift.
//! 2. **Bottom-Plane Control NOR Matrix & Organ-Pipe Risers (`y = -10..=-2`, `x = 20..=23`):**
//!    - Five bottom-plane levers (`sel_u`, `sel_j`, `sel_i`, `sel_b`, `sel_s` at `x = 0, y = -2`)
//!      invert immediately to active-low `!sel_*` rails at `y = -7` and drive six 2-block-pitch
//!      standing-torch NOR columns (`y = -4`) producing all required `!enable` control masks.
//!    - North (`z = -2..-12`) and South (`z = 6..14`) stair-stepped organ-pipe tapped glow
//!      risers deliver every `!enable` mask cleanly over shorter columns directly into the
//!      side inputs of the Lane-0 and Lane-1 comparators.
//! 3. **Dual-Lane `SUBTRACT` Mux & Wire-OR Output (`x = 22..=26`):**
//!    - Lane 0 (`z = 0`) and Lane 1 (`z = 4`) `SUBTRACT` comparators (`data & en = SUBTRACT(data, !en)`)
//!      wire-OR at `x = 24` into buffered power-15 outputs `imm[0..=31]` at `(26, 2 * bit, 2)`.
//!
//! ## Ports
//! - `inst[32]`: 32-bit RV32I instruction at `(0, 2 * bit, 0)` (entering WEST -> EAST).
//! - `sel_u[1]`, `sel_j[1]`, `sel_i[1]`, `sel_b[1]`, `sel_s[1]`: 1-bit format selects at
//!   `(0, -2, z)` (`z = -6, -3, 0, 3, 6`, entering WEST -> EAST).
//! - `imm[32]`: 32-bit sign-extended immediate at `(26, 2 * bit, 2)` (exiting EAST).

use crate::{
    components::Component,
    hardware::{Hardware, Point, Tile},
    pla::{repeater, DUST, TORCH},
    routing::{spiral_drop_down, Dir, FLOOR, GLASS, GLOWSTONE, SOLID},
    HdlError,
};

const WIDTH: usize = 32;
const SUBTRACT: &str = "minecraft:comparator[facing=west,mode=subtract,powered=false]";
const WALL_TORCH_EAST: &str = "minecraft:redstone_wall_torch[facing=east,lit=true]";

/// X coordinate of the Lane-0 and Lane-1 `SUBTRACT` comparator column.
const X_CMP: i32 = 22;
/// X coordinate of the buffered 32-bit `imm` output dust column.
const X_OUT: i32 = 26;
/// Z coordinate of the 32-bit `inst` input bus and Lane 0.
const Z_IN: i32 = 0;
/// Z coordinate of the buffered 32-bit `imm` output bus and Lane 2.
const Z_OUT: i32 = 2;
/// Z coordinate of Lane 1 (shifted `inst[7..=11]` and sign-extended `inst[31]`).
const Z_LANE1: i32 = 4;

/// Compact procedural inline 32-bit RISC-V RV32I immediate generator.
///
/// Extracts and sign-extends `I`, `S`, `B`, `U`, and `J` immediates directly inline on a
/// 2-block-Y-pitch instruction bus (`y = 2 * bit`), outputting `0` when all five `sel_*`
/// format selects are deasserted.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct InlineImmGen32;

impl InlineImmGen32 {
    /// Create a new 32-bit inline RV32I immediate generator.
    pub fn new() -> Self {
        Self
    }

    /// Build the structural [`Hardware`] wrapper pairing a checked [`Component`] netlist
    /// with the procedural redstone [`Tile`] generator.
    pub fn build(self) -> Result<Hardware, HdlError> {
        let circuit = build_component()?;
        Hardware::new(circuit, generate)
    }

    /// Directly generate the procedural redstone [`Tile`] without constructing the logical
    /// [`Component`] wrapper.
    pub fn tile(self) -> Result<Tile, HdlError> {
        generate()
    }
}

fn build_component() -> Result<Component, HdlError> {
    let mut c = Component::new("inline_imm_gen_32")?;
    let inst = c.input("inst", WIDTH)?;
    let sel_i = c.input("sel_i", 1)?[0];
    let sel_s = c.input("sel_s", 1)?[0];
    let sel_b = c.input("sel_b", 1)?[0];
    let sel_u = c.input("sel_u", 1)?[0];
    let sel_j = c.input("sel_j", 1)?[0];

    let sel_ij = c.lut("sel_ij", [sel_i, sel_j], |[i, j]| i || j)?;
    let sel_sb = c.lut("sel_sb", [sel_s, sel_b], |[s, b]| s || b)?;
    let sel_is = c.lut("sel_is", [sel_i, sel_s], |[i, s]| i || s)?;
    let sel_uj = c.lut("sel_uj", [sel_u, sel_j], |[u, j]| u || j)?;
    let sel_isb = c.lut("sel_isb", [sel_is, sel_b], |[is, b]| is || b)?;
    let sel_isbj = c.lut("sel_isbj", [sel_isb, sel_j], |[isb, j]| isb || j)?;

    let mut imm = Vec::with_capacity(WIDTH);
    for k in 0..WIDTH {
        let bit = match k {
            0 => {
                let p0 = c.lut("imm_0_p0", [inst[20], sel_i], |[a, e]| a && e)?;
                c.lut("imm_0", [p0, inst[7], sel_s], |[prev, b, e]| {
                    prev || (b && e)
                })?
            }
            1..=4 => {
                let p0 = c.lut(&format!("imm_{k}_p0"), [inst[20 + k], sel_ij], |[a, e]| {
                    a && e
                })?;
                c.lut(
                    &format!("imm_{k}"),
                    [p0, inst[7 + k], sel_sb],
                    |[prev, b, e]| prev || (b && e),
                )?
            }
            5..=10 => c.lut(
                &format!("imm_{k}"),
                [inst[20 + k], sel_isbj],
                |[v, e]| v && e,
            )?,
            11 => {
                let p0 = c.lut("imm_11_p0", [inst[20], sel_j], |[a, e]| a && e)?;
                let p01 = c.lut("imm_11_p01", [p0, inst[31], sel_is], |[prev, b, e]| {
                    prev || (b && e)
                })?;
                c.lut("imm_11", [p01, inst[7], sel_b], |[prev, c_bit, e]| {
                    prev || (c_bit && e)
                })?
            }
            12..=19 => {
                let p0 = c.lut(&format!("imm_{k}_p0"), [inst[k], sel_uj], |[a, e]| a && e)?;
                c.lut(
                    &format!("imm_{k}"),
                    [p0, inst[31], sel_isb],
                    |[prev, sgn, e]| prev || (sgn && e),
                )?
            }
            20..=30 => {
                let p0 = c.lut(&format!("imm_{k}_p0"), [inst[k], sel_u], |[a, e]| a && e)?;
                c.lut(
                    &format!("imm_{k}"),
                    [p0, inst[31], sel_isbj],
                    |[prev, sgn, e]| prev || (sgn && e),
                )?
            }
            31 => c.lut(
                "imm_31",
                [inst[31], sel_u, sel_isbj],
                |[sign, su, sisbj]| sign && (su || sisbj),
            )?,
            _ => unreachable!(),
        };
        imm.push(bit);
    }

    c.output("imm", &imm)?;
    Ok(c)
}

struct Builder(Tile);

impl Builder {
    fn put(&mut self, p: Point, state: &str) -> Result<(), HdlError> {
        if let Some(old) = self.0.build.cells.insert(p, state.to_owned()) {
            return Err(HdlError::Layout(format!(
                "InlineImmGen32 collision at {p:?} between {old} and {state}"
            )));
        }
        Ok(())
    }

    fn dust(&mut self, p: Point, floor: &str, net: &str) -> Result<(), HdlError> {
        self.put((p.0, p.1 - 1, p.2), floor)?;
        self.put(p, DUST)?;
        self.0.build.labels.insert(p, net.to_owned());
        Ok(())
    }

    fn dust_no_floor(&mut self, p: Point, net: &str) -> Result<(), HdlError> {
        self.put(p, DUST)?;
        self.0.build.labels.insert(p, net.to_owned());
        Ok(())
    }

    fn on_glass(&mut self, p: Point, state: &str) -> Result<(), HdlError> {
        self.put((p.0, p.1 - 1, p.2), GLASS)?;
        self.put(p, state)
    }

    fn rep(&mut self, p: Point, dir: Dir) -> Result<(), HdlError> {
        self.on_glass(p, &repeater(dir.repeater_toward()))
    }

    /// Place a west-facing wall lever at `lever_pos = (x, y, z)` mounted on `SOLID` at `(x + 1, y, z)`.
    fn west_pin(&mut self, name: &str, lever_pos: Point) -> Result<(), HdlError> {
        let (x, y, z) = lever_pos;
        self.put((x + 1, y, z), SOLID)?;
        self.put(
            lever_pos,
            "minecraft:lever[face=wall,facing=west,powered=false]",
        )?;
        self.0.inputs.entry(name.into()).or_default().push(lever_pos);
        Ok(())
    }

    /// Build a 1-wide alternating glowstone/glass upward riser from `y_lo` to `y_hi` (both even)
    /// that leaves live `DUST` (`ss >= 2`) at `(x0, y, z0)` on every even `y` in `y_lo..=y_hi`.
    ///
    /// - `u = 0` sits at `(x0, y_even, z0)` on `GLOWSTONE`.
    /// - `u = 1` sits at `(x0 + du.0, y_odd, z0 + du.1)` on `GLASS`.
    /// - Inline refresh blisters extend opposite `du` (`-du`, `-2*du`) when `age >= 13`,
    ///   never skipping an even `y` level.
    /// - If `start_on_boost` is true, `(x0, y_lo, z0)` sits directly on an existing strongly
    ///   powered `SOLID` block at `(x0, y_lo - 1, z0)` (no extra glowstone floor placed).
    #[allow(clippy::too_many_arguments)]
    fn tapped_glow_riser(
        &mut self,
        x0: i32,
        z0: i32,
        du: (i32, i32),
        y_lo: i32,
        y_hi: i32,
        init_age: usize,
        start_on_boost: bool,
        net: &str,
    ) -> Result<(), HdlError> {
        debug_assert!(y_lo % 2 == 0 && y_hi % 2 == 0 && y_hi >= y_lo);
        let b1 = (x0 - du.0, z0 - du.1);
        let b2 = (x0 - 2 * du.0, z0 - 2 * du.1);
        let u1 = (x0 + du.0, z0 + du.1);
        let blister_dir = Dir::from_delta(-du.0, -du.1)
            .ok_or_else(|| HdlError::Layout("invalid riser direction".into()))?;

        if start_on_boost {
            self.dust_no_floor((x0, y_lo, z0), net)?;
        } else {
            self.dust((x0, y_lo, z0), GLOWSTONE, net)?;
        }

        let mut y = y_lo;
        let mut age = init_age;
        while y < y_hi {
            if age >= 13 {
                // Inline 1-wide refresh blister returning to `(x0, y + 2, z0)` at `ss = 13`.
                self.rep((b1.0, y, b1.1), blister_dir)?;
                self.put((b2.0, y, b2.1), FLOOR)?;
                self.dust_no_floor((b2.0, y + 1, b2.1), net)?;
                self.dust((b1.0, y + 2, b1.1), GLASS, net)?;
                self.dust((x0, y + 2, z0), GLOWSTONE, net)?;
                y += 2;
                age = 3;
            } else {
                self.dust((u1.0, y + 1, u1.1), GLASS, net)?;
                self.dust((x0, y + 2, z0), GLOWSTONE, net)?;
                y += 2;
                age += 2;
            }
        }
        Ok(())
    }

    /// Build a 4-leg descending switchback (`9 + 9 + 11 + 11 = -40 Y`) on the North side
    /// (`z = -2..=-13`) for a single instruction bit `inst_bit` at `y0 = 2 * inst_bit`.
    ///
    /// Adjacent bits on the same switchback plane must be separated by `>= 4` in Y (even vs. odd).
    /// When `tap_y22` is true (`inst[20]`), also taps Leg 2's end `(x_base + 2, 22, -2)` south
    /// onto `z = 0` for `imm[11]`.
    fn drop40_switchback(
        &mut self,
        x_base: i32,
        inst_bit: usize,
        tap_y22: bool,
    ) -> Result<(), HdlError> {
        let y0 = 2 * inst_bit as i32;
        let net = format!("d40_b{inst_bit}");

        // Entry from `(x_base, y0, 0)` north into `(x_base, y0, -2)`.
        self.rep((x_base, y0, -1), Dir::North)?;
        self.dust((x_base, y0, -2), FLOOR, &net)?;

        // Leg 1 (`x = x_base`, `z = -3..=-11`, -9 Y, ss 14..=6).
        for i in 1..=9 {
            self.dust((x_base, y0 - i, -2 - i), FLOOR, &net)?;
        }

        // Turn 1 (`z = -11`, flat at `y0 - 9`).
        let y1 = y0 - 9;
        self.rep((x_base + 1, y1, -11), Dir::East)?;
        self.dust((x_base + 2, y1, -11), FLOOR, &net)?;

        // Leg 2 (`x = x_base + 2`, `z = -10..=-2`, -9 Y -> total -18 Y, ss 14..=6).
        for i in 1..=9 {
            self.dust((x_base + 2, y1 - i, -11 + i), FLOOR, &net)?;
        }

        // Optional tap at `y0 - 18 == 22` (`inst[20]` -> `imm[11]` on Lane 0).
        let y2 = y0 - 18;
        if tap_y22 {
            debug_assert_eq!(y2, 22);
            self.rep((x_base + 2, y2, -1), Dir::South)?;
        }

        // Turn 2 (`z = -2`, flat at `y0 - 18`).
        self.rep((x_base + 3, y2, -2), Dir::East)?;
        self.dust((x_base + 4, y2, -2), FLOOR, &net)?;

        // Leg 3 (`x = x_base + 4`, `z = -3..=-13`, -11 Y -> total -29 Y, ss 14..=4).
        for i in 1..=11 {
            self.dust((x_base + 4, y2 - i, -2 - i), FLOOR, &net)?;
        }

        // Turn 3 (`z = -13`, flat at `y0 - 29`).
        let y3 = y0 - 29;
        self.rep((x_base + 5, y3, -13), Dir::East)?;
        self.dust((x_base + 6, y3, -13), FLOOR, &net)?;

        // Leg 4 (`x = x_base + 6`, `z = -12..=-2`, -11 Y -> total -40 Y, ss 14..=4).
        for i in 1..=11 {
            self.dust((x_base + 6, y3 - i, -13 + i), FLOOR, &net)?;
        }

        // Exit south onto Lane 0 (`z = 0`).
        let y4 = y0 - 40;
        self.rep((x_base + 6, y4, -1), Dir::South)?;
        Ok(())
    }

    /// Build a 2-leg descending switchback (`7 + 7 = -14 Y`) on the South side (`z = 6..=13`)
    /// for a single instruction bit `inst_bit` (`7..=11`) at `y0 = 2 * inst_bit`.
    fn drop14_switchback(&mut self, x_base: i32, inst_bit: usize) -> Result<(), HdlError> {
        let y0 = 2 * inst_bit as i32;
        let net_in = format!("inst_{inst_bit}");
        let net = format!("d14_b{inst_bit}");

        // Bridge south from `(x_base, y0, 0)` across `z = 1..=4` to entry repeater at `z = 5`.
        for z in 1..=4 {
            self.dust((x_base, y0, z), GLASS, &net_in)?;
        }
        self.rep((x_base, y0, 5), Dir::South)?;
        self.dust((x_base, y0, 6), FLOOR, &net)?;

        // Leg 1 (`x = x_base`, `z = 7..=13`, -7 Y, ss 14..=8).
        for i in 1..=7 {
            self.dust((x_base, y0 - i, 6 + i), FLOOR, &net)?;
        }

        // Turn 1 (`z = 13`, flat at `y0 - 7`).
        let y1 = y0 - 7;
        self.rep((x_base + 1, y1, 13), Dir::East)?;
        self.dust((x_base + 2, y1, 13), FLOOR, &net)?;

        // Leg 2 (`x = x_base + 2`, `z = 12..=6`, -7 Y -> total -14 Y, ss 14..=8).
        for i in 1..=7 {
            self.dust((x_base + 2, y1 - i, 13 - i), FLOOR, &net)?;
        }

        // Exit north onto Lane 1 (`z = 4`).
        let y2 = y0 - 14;
        self.rep((x_base + 2, y2, 5), Dir::North)?;
        Ok(())
    }

    /// Build a single standing-torch inverter on top of a `y = -4` collector spine at
    /// `(x_col, -4, z_solid)` -> `TORCH` at `(x_col, -3, z_solid)` -> strongly powered
    /// `SOLID` at `(x_col, -2, z_solid)`.
    fn spine_invert_up(&mut self, x_col: i32, z_solid: i32) -> Result<(), HdlError> {
        self.put((x_col, -4, z_solid), SOLID)?;
        self.put((x_col, -3, z_solid), TORCH)?;
        self.put((x_col, -2, z_solid), SOLID)
    }

    /// Connect an organ-pipe tapped glow riser at `(X_CMP, y_even, z_pipe)` horizontally
    /// across shorter columns to the side-input repeater at `(X_CMP, y_even, z_side)`.
    fn tap_organ_pipe(
        &mut self,
        z_pipe: i32,
        z_side: i32,
        y_lo: i32,
        y_hi: i32,
        net: &str,
    ) -> Result<(), HdlError> {
        let dir = if z_side > z_pipe {
            Dir::South
        } else {
            Dir::North
        };
        let step = (z_side - z_pipe).signum();
        let mut y = y_lo;
        while y <= y_hi {
            if (z_side - z_pipe).abs() == 1 {
                self.rep((X_CMP, y, z_side), dir)?;
            } else {
                // Tap repeater right off the riser -> flat dust -> comparator side-input repeater.
                self.rep((X_CMP, y, z_pipe + step), dir)?;
                let mut z = z_pipe + 2 * step;
                while z != z_side {
                    self.dust((X_CMP, y, z), GLASS, net)?;
                    z += step;
                }
                self.rep((X_CMP, y, z_side), dir)?;
            }
            y += 2;
        }
        Ok(())
    }
}

/// Control input rails: `(port_name, inverted_net, z_rail, last_rail_x)`.
const SEL_RAILS: [(&str, &str, i32, i32); 5] = [
    ("sel_u", "n_u", -6, 13),
    ("sel_j", "n_j", -3, 15),
    ("sel_i", "n_i", 0, 19),
    ("sel_b", "n_b", 3, 19),
    ("sel_s", "n_s", 6, 20),
];

/// Six multi-input NOR collector columns at `y = -4`.
///
/// Fields: `(x_col, net_suffix, mask_bit_u_j_i_b_s, spine_z_min, spine_z_max)`.
/// Bitmask matches `SEL_RAILS` order: bit 0 = `sel_u`, 1 = `sel_j`, 2 = `sel_i`, 3 = `sel_b`, 4 = `sel_s`.
const NOR_COLS: [(i32, &str, u8, i32, i32); 6] = [
    (9, "ij", 0b00110, -3, 2),    // !(sel_i | sel_j), solid at z=-4
    (11, "isbj", 0b11110, -5, 9), // !(sel_i | sel_s | sel_b | sel_j), solids at z=-6 and z=10
    (13, "uj", 0b00011, -9, -1),  // !(sel_u | sel_j), solid at z=-10
    (15, "isb", 0b11100, 2, 11),  // !(sel_i | sel_s | sel_b), solid at z=12
    (17, "is", 0b10100, 2, 9),    // !(sel_i | sel_s), solid at z=10
    (19, "sb", 0b11000, 4, 8),    // !(sel_s | sel_b), solid at z=3
];

fn generate() -> Result<Tile, HdlError> {
    let mut b = Builder(Tile::default());

    // =========================================================================
    // 1. Instruction inputs `inst[0..32]` at `(0, 2 * bit, 0)`
    // =========================================================================
    for bit in 0..WIDTH {
        let y = 2 * bit as i32;
        b.west_pin("inst", (0, y, Z_IN))?;
        if bit < 7 {
            // Opcode bits `inst[0..=6]` do not participate in any RV32I immediate format.
            continue;
        }
        let net = format!("inst_{bit}");
        b.rep((2, y, Z_IN), Dir::East)?;
        b.dust((3, y, Z_IN), GLASS, &net)?;

        match bit {
            7 | 9 | 11 => {}
            8 | 10 => {
                for x in 4..=7 {
                    b.dust((x, y, Z_IN), GLASS, &net)?;
                }
            }
            12..=31 => {
                for x in 4..=11 {
                    b.dust((x, y, Z_IN), GLASS, &net)?;
                }
                b.rep((12, y, Z_IN), Dir::East)?;
                for x in 13..X_CMP {
                    b.dust((x, y, Z_IN), GLASS, &net)?;
                }
            }
            _ => unreachable!(),
        }
    }

    // =========================================================================
    // 2. Inline Vertical Data Shifts
    // =========================================================================
    // 2a. Even `inst[20, 22, 24, 26, 28, 30]` drop `-40 Y` at `x = 3..=9` (North `z = -2..=-13`).
    //     `inst[20]` also taps Leg 2 at `(5, 22, -2)` -> `(5, 22, 0)` for `imm[11]`.
    for bit in [20usize, 22, 24, 26, 28, 30] {
        b.drop40_switchback(3, bit, bit == 20)?;
        let y_dst = 2 * (bit - 20) as i32;
        let net = format!("l0_k{}", bit - 20);
        for x in 9..X_CMP {
            b.dust((x, y_dst, Z_IN), GLASS, &net)?;
        }
    }
    for x in 5..=12 {
        b.dust((x, 22, Z_IN), GLASS, "l0_k11")?;
    }
    b.rep((13, 22, Z_IN), Dir::East)?;
    for x in 14..X_CMP {
        b.dust((x, 22, Z_IN), GLASS, "l0_k11")?;
    }

    // 2b. Odd `inst[21, 23, 25, 27, 29]` drop `-40 Y` at `x = 11..=17` (North `z = -2..=-13`).
    for bit in [21usize, 23, 25, 27, 29] {
        b.drop40_switchback(11, bit, false)?;
        let y_dst = 2 * (bit - 20) as i32;
        let net = format!("l0_k{}", bit - 20);
        for x in 17..X_CMP {
            b.dust((x, y_dst, Z_IN), GLASS, &net)?;
        }
    }

    // 2c. Odd `inst[7, 9, 11]` drop `-14 Y` at `x = 3..=5` (South `z = 6..=13`) -> Lane 1 (`z = 4`).
    for bit in [7usize, 9, 11] {
        b.drop14_switchback(3, bit)?;
        let y_dst = 2 * (bit - 7) as i32;
        let net = format!("l1_k{}", bit - 7);
        for x in 5..=12 {
            b.dust((x, y_dst, Z_LANE1), GLASS, &net)?;
        }
        b.rep((13, y_dst, Z_LANE1), Dir::East)?;
        for x in 14..X_CMP {
            b.dust((x, y_dst, Z_LANE1), GLASS, &net)?;
        }
    }

    // 2d. Even `inst[8, 10]` drop `-14 Y` at `x = 7..=9` (South `z = 6..=13`) -> Lane 1 (`z = 4`).
    for bit in [8usize, 10] {
        b.drop14_switchback(7, bit)?;
        let y_dst = 2 * (bit - 7) as i32;
        let net = format!("l1_k{}", bit - 7);
        for x in 9..X_CMP {
            b.dust((x, y_dst, Z_LANE1), GLASS, &net)?;
        }
    }

    // 2e. `inst[7]` rises `+8 Y` (`y = 14 -> 22`) at `(x = 5, z = 2..=3)` into Lane-2 comparator `(11, 22, 2)`.
    b.rep((4, 14, Z_OUT), Dir::East)?;
    b.tapped_glow_riser(5, Z_OUT, (0, 1), 14, 22, 1, false, "i7_up")?;
    b.rep((6, 22, Z_OUT), Dir::East)?;
    for x in 7..=10 {
        b.dust((x, 22, Z_OUT), GLASS, "i7_y22")?;
    }
    b.on_glass((11, 22, Z_OUT), SUBTRACT)?;
    b.rep((12, 22, Z_OUT), Dir::East)?;
    for x in 13..=22 {
        b.dust((x, 22, Z_OUT), GLASS, "l2_k11")?;
    }
    b.rep((23, 22, Z_OUT), Dir::East)?;

    // 2f. Sign-extension column `inst[31]` (`y = 62 -> 22` via 3x3 `spiral_drop_down`,
    //     fanned out to every even `y = 22..=60` via tapped glow riser at `x = 18..=19, z = 6`).
    for z in 1..=6 {
        b.dust((14, 62, z), GLASS, "inst_31")?;
    }
    for x in 15..X_CMP {
        b.dust((x, 62, Z_LANE1), GLASS, "inst_31")?;
    }
    let sign_drop = spiral_drop_down(
        &mut b.0,
        "inst_31",
        13,
        9,
        62,
        22,
        Dir::North,
        Dir::East,
    )?;
    debug_assert_eq!(sign_drop.entry, (14, 62, 7));
    debug_assert_eq!(sign_drop.exit, (17, 22, 10));

    // Route `sign_drop.exit = (17, 22, 10)` (`ss = 15`) to `(18, 22, 6)` (`ss = 10`, `age = 6`).
    b.dust((18, 22, 10), GLASS, "inst_31")?;
    for z in (7..=9).rev() {
        b.dust((18, 22, z), GLASS, "inst_31")?;
    }
    b.tapped_glow_riser(18, 6, (1, 0), 22, 60, 6, false, "inst_31")?;
    for k in 11..=30 {
        let y = 2 * k as i32;
        let net = format!("l1_k{k}");
        b.rep((18, y, 5), Dir::North)?;
        for x in 18..X_CMP {
            b.dust((x, y, Z_LANE1), GLASS, &net)?;
        }
    }

    // =========================================================================
    // 3. Bottom-Plane Control Inputs (`y = -2`), Inverted Rails (`y = -7`),
    //    and 6-Column Standing-Torch NOR Matrix (`y = -4`)
    // =========================================================================
    for &(sel_name, inv_net, rz, x_end) in &SEL_RAILS {
        b.west_pin(sel_name, (0, -2, rz))?;
        b.put((2, -2, rz), WALL_TORCH_EAST)?;
        // 5-step downward stair from `(3, -2, rz)` (`ss = 15`) to `(8, -7, rz)` (`ss = 10`).
        for step in 0..5 {
            b.dust((3 + step, -2 - step, rz), FLOOR, inv_net)?;
        }
        // `(8, -7, 3)` (`!sel_b`) drops south to `(8, -8, 4)`, so it requires an opaque `FLOOR`.
        let floor_x8 = if rz == 3 { FLOOR } else { GLASS };
        b.dust((8, -7, rz), floor_x8, inv_net)?;
        b.dust((9, -7, rz), GLASS, inv_net)?;
        b.rep((10, -7, rz), Dir::East)?;
        for x in 11..=x_end {
            b.dust((x, -7, rz), GLASS, inv_net)?;
        }
    }

    // 3a. Six multi-input NOR collector columns at `x_col = 9, 11, 13, 15, 17, 19`.
    for &(x_col, suffix, mask, z_min, z_max) in &NOR_COLS {
        let or_net = format!("or_{suffix}");
        let mut torch_zs = [false; 32];
        for (rail_idx, &(_, inv_net, rz, _)) in SEL_RAILS.iter().enumerate() {
            if (mask >> rail_idx) & 1 != 0 {
                b.dust((x_col, -7, rz + 1), GLASS, inv_net)?;
                b.put((x_col, -7, rz + 2), SOLID)?;
                b.put((x_col, -6, rz + 2), TORCH)?;
                b.put((x_col, -5, rz + 2), SOLID)?;
                torch_zs[(rz + 2 + 16) as usize] = true;
            }
        }
        for z in z_min..=z_max {
            if torch_zs[(z + 16) as usize] {
                b.dust_no_floor((x_col, -4, z), &or_net)?;
            } else {
                b.dust((x_col, -4, z), GLASS, &or_net)?;
            }
        }
    }

    // 3b. Route the 6 multi-input NOR outputs on `y = -2` to organ pipes at `x = 22`.
    //     - `n_ij` (`x = 9`, `z = -4`)
    b.spine_invert_up(9, -4)?;
    for x in 10..=14 {
        b.dust((x, -2, -4), GLASS, "n_ij")?;
    }
    b.rep((15, -2, -4), Dir::East)?;
    for x in 16..=20 {
        b.dust((x, -2, -4), GLASS, "n_ij")?;
    }
    b.rep((21, -2, -4), Dir::East)?;

    //     - `n_isbj` (`x = 11`, North `z = -6` and South `z = 14`)
    b.spine_invert_up(11, -6)?;
    for x in 12..=20 {
        b.dust((x, -2, -6), GLASS, "n_isbj_n")?;
    }
    b.rep((21, -2, -6), Dir::East)?;

    b.spine_invert_up(11, 10)?;
    for z in 11..=14 {
        b.dust((11, -2, z), GLASS, "n_isbj_s")?;
    }
    for x in 12..=20 {
        b.dust((x, -2, 14), GLASS, "n_isbj_s")?;
    }
    b.rep((21, -2, 14), Dir::East)?;

    //     - `n_uj` (`x = 13`, `z = -10`)
    b.spine_invert_up(13, -10)?;
    for x in 14..=20 {
        b.dust((x, -2, -10), GLASS, "n_uj")?;
    }
    b.rep((21, -2, -10), Dir::East)?;

    //     - `n_isb` (`x = 15`, `z = 12`)
    b.spine_invert_up(15, 12)?;
    for x in 16..=20 {
        b.dust((x, -2, 12), GLASS, "n_isb")?;
    }
    b.rep((21, -2, 12), Dir::East)?;

    //     - `n_is` (`x = 17`, `z = 10`)
    b.spine_invert_up(17, 10)?;
    for x in 18..=20 {
        b.dust((x, -2, 10), GLASS, "n_is")?;
    }
    b.rep((21, -2, 10), Dir::East)?;

    //     - `n_sb` (`x = 19`, North exit `z = 3` turning south to `z = 8`)
    b.spine_invert_up(19, 3)?;
    for z in 4..=8 {
        b.dust((19, -2, z), GLASS, "n_sb")?;
    }
    b.dust((20, -2, 8), GLASS, "n_sb")?;
    b.rep((21, -2, 8), Dir::East)?;

    // 3c. Route the 5 single-input NOTs (`!sel_*`) on `y = -7` (and `y = -9` for `n_b`).
    //     - `n_u` (`rz = -6` -> North pipe `z = -12`)
    for z in (-12..=-7).rev() {
        b.dust((8, -7, z), GLASS, "n_u")?;
    }
    b.dust((9, -7, -12), GLASS, "n_u")?;
    b.rep((10, -7, -12), Dir::East)?;
    for x in 11..=20 {
        b.dust((x, -7, -12), GLASS, "n_u")?;
    }
    b.rep((21, -7, -12), Dir::East)?;
    b.put((22, -7, -12), SOLID)?;

    //     - `n_j` (`rz = -3` -> North pipe `z = -8`)
    for z in (-8..=-4).rev() {
        b.dust((15, -7, z), GLASS, "n_j")?;
    }
    b.rep((16, -7, -8), Dir::East)?;
    for x in 17..=20 {
        b.dust((x, -7, -8), GLASS, "n_j")?;
    }
    b.rep((21, -7, -8), Dir::East)?;
    b.put((22, -7, -8), SOLID)?;

    //     - `n_i` (`rz = 0` -> North pipe `z = -2`)
    b.dust((19, -7, -1), GLASS, "n_i")?;
    b.dust((19, -7, -2), GLASS, "n_i")?;
    b.dust((20, -7, -2), GLASS, "n_i")?;
    b.rep((21, -7, -2), Dir::East)?;
    b.put((22, -7, -2), SOLID)?;

    //     - `n_s` (`rz = 6` -> South pipe `z = 6`)
    b.rep((21, -7, 6), Dir::East)?;
    b.put((22, -7, 6), SOLID)?;

    //     - `n_b` (`rz = 3` -> underpass at `y = -9` to `x = 6..=7, z = 8`, lift to `y = -2`,
    //       then Lane-2 riser at `(11, -2..=22, 8)` clear of `n_isbj` at `y = -7..-4`).
    b.dust((8, -8, 4), FLOOR, "n_b")?;
    for z in 5..=8 {
        b.dust((8, -9, z), GLASS, "n_b")?;
    }
    b.rep((7, -9, 8), Dir::West)?;
    b.put((6, -9, 8), SOLID)?;
    b.tapped_glow_riser(6, 8, (-1, 0), -8, -2, 1, true, "n_b")?;
    for x in 7..=9 {
        b.dust((x, -2, 8), GLASS, "n_b")?;
    }
    b.rep((10, -2, 8), Dir::East)?;
    b.tapped_glow_riser(11, 8, (0, 1), -2, 22, 1, false, "n_b")?;
    b.rep((11, 22, 7), Dir::North)?;
    for z in (4..=6).rev() {
        b.dust((11, 22, z), GLASS, "n_b")?;
    }
    b.rep((11, 22, 3), Dir::North)?;

    // =========================================================================
    // 4. Stair-Stepped North & South Organ-Pipe Control Risers (`x = 20..=23`)
    // =========================================================================
    // North Organ Pipe (feeds Lane 0 comparator side inputs at `(X_CMP, 2*k, -1)`):
    let north_pipes: [(i32, i32, i32, i32, bool, &str); 6] = [
        (-2, -6, 0, 0, true, "n_i"),          // k = 0
        (-4, -2, 2, 8, false, "n_ij"),        // k = 1..=4
        (-6, -2, 10, 20, false, "n_isbj_n"),  // k = 5..=10
        (-8, -6, 22, 22, true, "n_j"),        // k = 11
        (-10, -2, 24, 38, false, "n_uj"),     // k = 12..=19
        (-12, -6, 40, 62, true, "n_u"),       // k = 20..=31
    ];
    for (z_pipe, y_lo, tap_lo, tap_hi, boost, net) in north_pipes {
        b.tapped_glow_riser(X_CMP, z_pipe, (1, 0), y_lo, tap_hi, 1, boost, net)?;
        b.tap_organ_pipe(z_pipe, -1, tap_lo, tap_hi, net)?;
    }

    // South Organ Pipe (feeds Lane 1 comparator side inputs at `(X_CMP, 2*k, 5)`):
    let south_pipes: [(i32, i32, i32, i32, bool, &str); 5] = [
        (6, -6, 0, 0, true, "n_s"),           // k = 0
        (8, -2, 2, 8, false, "n_sb"),         // k = 1..=4
        (10, -2, 22, 22, false, "n_is"),      // k = 11
        (12, -2, 24, 38, false, "n_isb"),     // k = 12..=19
        (14, -2, 40, 62, false, "n_isbj_s"),  // k = 20..=31
    ];
    for (z_pipe, y_lo, tap_lo, tap_hi, boost, net) in south_pipes {
        b.tapped_glow_riser(X_CMP, z_pipe, (1, 0), y_lo, tap_hi, 1, boost, net)?;
        b.tap_organ_pipe(z_pipe, 5, tap_lo, tap_hi, net)?;
    }

    // =========================================================================
    // 5. Dual-Lane `SUBTRACT` Comparators, Wire-OR Merge, & Buffered `imm[32]`
    // =========================================================================
    for k in 0..WIDTH {
        let y = 2 * k as i32;
        let has_lane1 = !(5..=10).contains(&k);
        let wor_net = format!("wor_k{k}");
        let out_net = format!("imm_{k}");

        // Lane 0 (`z = 0`) comparator + output repeater.
        b.on_glass((X_CMP, y, Z_IN), SUBTRACT)?;
        b.rep((X_CMP + 1, y, Z_IN), Dir::East)?;

        // Lane 1 (`z = 4`) comparator + output repeater (absent on `k = 5..=10`).
        if has_lane1 {
            b.on_glass((X_CMP, y, Z_LANE1), SUBTRACT)?;
            b.rep((X_CMP + 1, y, Z_LANE1), Dir::East)?;
        }

        // Wire-OR bar at `x = X_CMP + 2` (`z = 0..=4` when Lane 1 active, `z = 0..=2` otherwise).
        let z_hi = if has_lane1 { Z_LANE1 } else { Z_OUT };
        for z in Z_IN..=z_hi {
            b.dust((X_CMP + 2, y, z), GLASS, &wor_net)?;
        }

        // Clean power-15 output buffer exiting EAST at `(X_OUT, 2 * k, Z_OUT)`.
        b.rep((X_CMP + 3, y, Z_OUT), Dir::East)?;
        b.dust((X_OUT, y, Z_OUT), GLASS, &out_net)?;
        b.0.outputs
            .entry("imm".into())
            .or_default()
            .push((X_OUT, y, Z_OUT));
    }

    Ok(b.0)
}
