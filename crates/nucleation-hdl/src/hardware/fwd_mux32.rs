//! Five-stage RV32I pipeline forwarding primitives (`FwdMux` / `FwdMux32` and `RegEq5`).
//!
//! Provides two compact, low-latency, crosstalk-free procedural hardware modules inspired by
//! `bycl.schem`'s inline register-file forwarding architecture:
//!
//! - [`FwdMux`] / [`FwdMux32`]: 3-way vertical 2-block-Y-pitch forwarding multiplexer
//!   (`reg_val`, `ex_fwd`, `mem_fwd`, `sel_ex`, `sel_mem` -> `y`) with strict EX-over-MEM
//!   priority:
//!   - `sel_ex == 1` -> `y = ex_fwd` (takes priority even when `sel_mem == 1`)
//!   - `sel_ex == 0 && sel_mem == 1` -> `y = mem_fwd`
//!   - `sel_ex == 0 && sel_mem == 0` -> `y = reg_val`
//!
//!   All data buses sit strictly at `y = 2 * bit` flowing WEST -> EAST, while `sel_ex` and
//!   `sel_mem` enter at `y = 0` on the bottom control plane. Three mutually-exclusive
//!   active-low suppress signals (`!g_ex = !sel_ex`, `!g_mem = sel_ex | !sel_mem`,
//!   `!g_reg = sel_ex | sel_mem`) climb all 62 blocks via 2×1 alternating glowstone/glass
//!   vertical risers with even-preserving 1-wide repeater blisters every 12–14 vertical steps
//!   (only 4 blisters = 8 gt for 32 bits) and side-gate three `SUBTRACT` comparators wire-ORed
//!   cleanly onto `y[bit]`.
//!
//! - [`RegEq5`]: compact 5-bit register hazard comparator (`rs[5]`, `rd[5]`, `we[1]` -> `hit[1]`)
//!   computing `hit = we && (rd != 0) && (rs == rd)` for `EX` and `MEM` hazard detection.
//!   Uses 5 stacked 4-block-Z-pitch comparator-XOR (`SUBTRACT(rs, rd) | SUBTRACT(rd, rs)`)
//!   mismatch slices, a dedicated 5-bit `rd != 0` OR tree, and a single final NOR output stage.

use crate::{
    components::Component,
    hardware::{Hardware, Point, Tile},
    pla::{repeater, DUST},
    routing::{FLOOR, GLASS, GLOWSTONE, SOLID, TARGET},
    HdlError,
};

const SUBTRACT_WEST: &str = "minecraft:comparator[facing=west,mode=subtract,powered=false]";
const WALL_TORCH_EAST: &str = "minecraft:redstone_wall_torch[facing=east,lit=true]";
const WALL_TORCH_NORTH: &str = "minecraft:redstone_wall_torch[facing=north,lit=true]";
const LEVER_WEST: &str = "minecraft:lever[face=wall,facing=west,powered=false]";

/// Parameterizable 3-way vertical forwarding multiplexer at 2-block Y pitch (`y = 2 * bit`).
///
/// Priority logic:
/// - `sel_ex == 1` -> `y = ex_fwd` (overrides `sel_mem`)
/// - `sel_ex == 0 && sel_mem == 1` -> `y = mem_fwd`
/// - `sel_ex == 0 && sel_mem == 0` -> `y = reg_val`
///
/// Port geometry (WEST -> EAST):
/// - `ex_fwd[bit]` lever at `(1, 2 * bit, 2)`
/// - `mem_fwd[bit]` lever at `(1, 2 * bit, 6)`
/// - `reg_val[bit]` lever at `(1, 2 * bit, 10)`
/// - `sel_ex[0]` lever at `(-10, 0, 0)`
/// - `sel_mem[0]` lever at `(-10, 0, 6)`
/// - `y[bit]` output dust at `(9, 2 * bit, 6)`
#[derive(Clone, Copy, Debug)]
pub struct FwdMux {
    width: usize,
}

impl FwdMux {
    /// Create a 3-way vertical forwarding multiplexer of `width` bits (`1..=64`).
    pub fn new(width: usize) -> Self {
        Self { width }
    }

    /// Build the structural HDL [`Component`] paired with its procedural redstone [`Tile`].
    pub fn build(self) -> Result<Hardware, HdlError> {
        let width = self.width;
        if width == 0 || width > 64 {
            return Err(HdlError::Unsupported(
                "FwdMux width must be 1 through 64".into(),
            ));
        }
        let circuit = build_fwd_mux_component(width)?;
        Hardware::new(circuit, move || generate_fwd_mux(width))
    }
}

/// 32-bit vertical 2-block-Y-pitch pipeline forwarding multiplexer (`EX -> EX` and `MEM -> EX`).
///
/// Convenience wrapper around [`FwdMux::new(32)`].
#[derive(Clone, Copy, Debug, Default)]
pub struct FwdMux32;

impl FwdMux32 {
    /// Create a 32-bit 3-way vertical forwarding multiplexer.
    pub fn new() -> Self {
        Self
    }

    /// Build the structural HDL [`Component`] paired with its procedural redstone [`Tile`].
    pub fn build(self) -> Result<Hardware, HdlError> {
        FwdMux::new(32).build()
    }
}

/// Compact 5-bit register hazard comparator (`hit = we && (rd != 0) && (rs == rd)`).
///
/// Port geometry (WEST -> EAST, all input levers at `x = 0, y = 0`):
/// - `rs[i]` levers at `(0, 0, 4 * i)` for `i = 0..5` (4-block Z pitch)
/// - `rd[i]` levers at `(0, 0, 4 * i + 2)` for `i = 0..5` (4-block Z pitch)
/// - `we[0]` lever at `(0, 0, 20)`
/// - `hit[0]` output dust at `(19, 0, 10)`
#[derive(Clone, Copy, Debug, Default)]
pub struct RegEq5;

impl RegEq5 {
    /// Create a 5-bit register hazard comparator.
    pub fn new() -> Self {
        Self
    }

    /// Build the structural HDL [`Component`] paired with its procedural redstone [`Tile`].
    pub fn build(self) -> Result<Hardware, HdlError> {
        let circuit = build_reg_eq5_component()?;
        Hardware::new(circuit, generate_reg_eq5)
    }
}

// ============================================================================
// Structural HDL components
// ============================================================================

fn build_fwd_mux_component(width: usize) -> Result<Component, HdlError> {
    let mut c = Component::new(&format!("fwd_mux{width}"))?;
    let reg_val = c.input("reg_val", width)?;
    let ex_fwd = c.input("ex_fwd", width)?;
    let mem_fwd = c.input("mem_fwd", width)?;
    let sel_ex = c.input("sel_ex", 1)?[0];
    let sel_mem = c.input("sel_mem", 1)?[0];

    let mut y = Vec::with_capacity(width);
    for i in 0..width {
        let sel_m_only = c.lut(&format!("sm_{i}"), [sel_ex, sel_mem], |[se, sm]| {
            !se && sm
        })?;
        let lower = c.lut(
            &format!("lo_{i}"),
            [sel_m_only, reg_val[i], mem_fwd[i]],
            |[sm, r, m]| if sm { m } else { r },
        )?;
        let bit = c.lut(
            &format!("hi_{i}"),
            [sel_ex, lower, ex_fwd[i]],
            |[se, lo, ex]| if se { ex } else { lo },
        )?;
        y.push(bit);
    }
    c.output("y", &y)?;
    Ok(c)
}

fn build_reg_eq5_component() -> Result<Component, HdlError> {
    let mut c = Component::new("reg_eq5")?;
    let rs = c.input("rs", 5)?;
    let rd = c.input("rd", 5)?;
    let we = c.input("we", 1)?[0];

    let mut diff = Vec::with_capacity(5);
    for i in 0..5 {
        diff.push(c.lut(&format!("d{i}"), [rs[i], rd[i]], |[a, b]| a ^ b)?);
    }
    let d01 = c.lut("d01", [diff[0], diff[1]], |[a, b]| a || b)?;
    let d23 = c.lut("d23", [diff[2], diff[3]], |[a, b]| a || b)?;
    let any_diff = c.lut("any_diff", [d01, d23, diff[4]], |[a, b, e]| a || b || e)?;

    let r01 = c.lut("r01", [rd[0], rd[1]], |[a, b]| a || b)?;
    let r23 = c.lut("r23", [rd[2], rd[3]], |[a, b]| a || b)?;
    let rd_nz = c.lut("rd_nz", [r01, r23, rd[4]], |[a, b, e]| a || b || e)?;

    let hit = c.lut("hit_bit", [we, rd_nz, any_diff], |[w, nz, d]| w && nz && !d)?;
    c.output("hit", &[hit])?;
    Ok(c)
}

// ============================================================================
// Shared procedural tile builder
// ============================================================================

struct TileBuilder {
    tag: &'static str,
    tile: Tile,
}

impl TileBuilder {
    fn new(tag: &'static str) -> Self {
        Self {
            tag,
            tile: Tile::default(),
        }
    }

    fn put(&mut self, p: Point, state: &str) -> Result<(), HdlError> {
        if let Some(old) = self.tile.build.cells.insert(p, state.to_owned()) {
            return Err(HdlError::Layout(format!(
                "{} collision at {p:?} between {old} and {state}",
                self.tag
            )));
        }
        Ok(())
    }

    fn on(&mut self, (x, y, z): Point, floor: &str, state: &str) -> Result<(), HdlError> {
        self.put((x, y - 1, z), floor)?;
        self.put((x, y, z), state)
    }

    fn dust(&mut self, p: Point, floor: &str, net: &str) -> Result<(), HdlError> {
        self.on(p, floor, DUST)?;
        self.tile.build.labels.insert(p, net.to_owned());
        Ok(())
    }

    fn dust_bare(&mut self, p: Point, net: &str) -> Result<(), HdlError> {
        self.put(p, DUST)?;
        self.tile.build.labels.insert(p, net.to_owned());
        Ok(())
    }

    fn rep(&mut self, p: Point, facing: &str) -> Result<(), HdlError> {
        self.on(p, GLASS, &repeater(facing))
    }

    /// Place a west-facing wall lever at `(x - 1, y, z)` mounted on `SOLID` at `(x, y, z)`.
    fn pin_west(&mut self, name: &str, (x, y, z): Point) -> Result<(), HdlError> {
        self.put((x, y, z), SOLID)?;
        let lever = (x - 1, y, z);
        self.put(lever, LEVER_WEST)?;
        self.tile
            .inputs
            .entry(name.to_owned())
            .or_default()
            .push(lever);
        Ok(())
    }

    fn output(&mut self, name: &str, p: Point) {
        self.tile
            .outputs
            .entry(name.to_owned())
            .or_default()
            .push(p);
    }

    /// Build a 2×1 alternating glowstone/glass vertical riser at `z = z_r`, `x = x_r..=x_r+1`,
    /// climbing from `y = 0` to `y = 2 * (width - 1)`.
    ///
    /// Every even level `y = 2 * bit` lands on `col 0` at `(x_r, y, z_r)` (on `GLOWSTONE`) and
    /// feeds a south-pointing tap repeater at `(x_r, y, z_r + 1)` into the north side of the
    /// lane's `SUBTRACT` comparator at `(x_r, y, z_r + 2)`.
    ///
    /// When signal strength drops to `<= 2`, an even-preserving 1-wide westward blister at
    /// `x = x_r - 2..=x_r - 1` refreshes strength back to `13` at `(x_r, y + 2, z_r)` without
    /// skipping any even `y` level.
    fn vertical_tap_riser(
        &mut self,
        x_r: i32,
        z_r: i32,
        width: usize,
        initial_ss: u8,
        net: &str,
    ) -> Result<(), HdlError> {
        let mut ss = initial_ss;
        for bit in 0..width {
            let y = 2 * bit as i32;
            // Even-level tap node on GLOWSTONE.
            self.dust((x_r, y, z_r), GLOWSTONE, net)?;
            // Tap repeater into the north side of the lane's SUBTRACT comparator at z_r + 2.
            self.rep((x_r, y, z_r + 1), "north")?;

            if bit + 1 < width {
                if ss <= 2 {
                    // Even-preserving westward refresh blister:
                    //   (x_r - 1, y)     repeater pointing west (facing=east)
                    //   (x_r - 2, y)     FLOOR (strongly powered to 15)
                    //   (x_r - 2, y + 1) DUST (ss = 15, directly on FLOOR)
                    //   (x_r - 1, y + 2) DUST on GLASS (ss = 14) -> feeds (x_r, y + 2) at ss = 13
                    self.rep((x_r - 1, y, z_r), "east")?;
                    self.put((x_r - 2, y, z_r), FLOOR)?;
                    self.dust_bare((x_r - 2, y + 1, z_r), net)?;
                    self.dust((x_r - 1, y + 2, z_r), GLASS, net)?;
                    ss = 13;
                } else {
                    // Alternating odd-level step on GLASS at col 1 (x_r + 1).
                    self.dust((x_r + 1, y + 1, z_r), GLASS, net)?;
                    ss -= 2;
                }
            }
        }
        Ok(())
    }
}

// ============================================================================
// FwdMux / FwdMux32 generator
// ============================================================================

fn generate_fwd_mux(width: usize) -> Result<Tile, HdlError> {
    let mut b = TileBuilder::new("FwdMux");

    // ------------------------------------------------------------------------
    // 1. Bottom control plane (y = 0, with a 0-tick underpass at y = -2 for sel_mem):
    //    - sel_ex  lever at (-10, 0, 0) on SOLID (-9, 0, 0)
    //    - sel_mem lever at (-10, 0, 6) on SOLID (-9, 0, 6)
    //
    //    Computes three mutually-exclusive active-low suppress controls (all 2 gt):
    //    - !g_ex  = !sel_ex          -> riser_ex  at (4, 0, 0), ss = 15
    //    - !g_mem = sel_ex | !sel_mem -> riser_mem at (4, 0, 4), ss >= 9
    //    - !g_reg = sel_ex | sel_mem  -> riser_reg at (4, 0, 8), ss >= 9
    // ------------------------------------------------------------------------
    b.pin_west("sel_ex", (-9, 0, 0))?;
    b.pin_west("sel_mem", (-9, 0, 6))?;

    // sel_ex fanout along z = 0 (-8..=1) and trunk south along x = -5 (z = 1..=8).
    for x in -8..=1 {
        b.dust((x, 0, 0), GLASS, "sel_ex")?;
    }
    b.put((2, 0, 0), SOLID)?;
    b.put((3, 0, 0), WALL_TORCH_EAST)?; // !g_ex = !sel_ex -> (4, 0, 0) at ss = 15

    for z in 1..=8 {
        b.dust((-5, 0, z), GLASS, "sel_ex")?;
    }
    // Branch sel_ex into !g_mem (z = 4) and !g_reg (z = 8) via isolating repeaters at x = -3.
    b.dust((-4, 0, 4), GLASS, "sel_ex")?;
    b.rep((-3, 0, 4), "west")?;
    b.dust((-4, 0, 8), GLASS, "sel_ex")?;
    b.rep((-3, 0, 8), "west")?;

    // sel_mem 0-tick underpass under the sel_ex trunk (x = -5) along z = 6:
    //   (-8, 0) -> (-7, -1) -> (-6..-4, -2) -> (-3, -1) -> (-2, 0)
    b.dust((-8, 0, 6), FLOOR, "sel_mem")?;
    b.dust((-7, -1, 6), FLOOR, "sel_mem")?;
    for x in -6..=-4 {
        b.dust((x, -2, 6), FLOOR, "sel_mem")?;
    }
    b.dust((-3, -1, 6), GLASS, "sel_mem")?;
    b.dust((-2, 0, 6), GLASS, "sel_mem")?;

    // !sel_mem via TARGET (-1, 0, 6) + north wall torch (-1, 0, 5) -> wire-OR into riser_mem (z = 4).
    b.put((-1, 0, 6), TARGET)?;
    b.put((-1, 0, 5), WALL_TORCH_NORTH)?;

    // +sel_mem via south-pointing repeater (-2, 0, 7) -> wire-OR into riser_reg (z = 8).
    b.rep((-2, 0, 7), "north")?;

    // Wire-OR bridges into riser_mem at (4, 0, 4) and riser_reg at (4, 0, 8).
    for x in -2..=3 {
        b.dust((x, 0, 4), GLASS, "riser_mem")?;
        b.dust((x, 0, 8), GLASS, "riser_reg")?;
    }

    // ------------------------------------------------------------------------
    // 2. Three vertical 2×1 glowstone/glass control risers at z = 0, 4, 8
    // ------------------------------------------------------------------------
    b.vertical_tap_riser(4, 0, width, 15, "riser_ex")?;
    b.vertical_tap_riser(4, 4, width, 9, "riser_mem")?;
    b.vertical_tap_riser(4, 8, width, 9, "riser_reg")?;

    // ------------------------------------------------------------------------
    // 3. Per-bit data lanes at exact 2-block Y pitch (y = 2 * bit):
    //    - ex_fwd  at z = 2  (side-gated by riser_ex  at z = 0/1)
    //    - mem_fwd at z = 6  (side-gated by riser_mem at z = 4/5)
    //    - reg_val at z = 10 (side-gated by riser_reg at z = 8/9)
    //    Wire-OR bar at x = 7 (z = 2..=10) -> buffered output y at (9, y, 6).
    // ------------------------------------------------------------------------
    for bit in 0..width {
        let y = 2 * bit as i32;
        let or_net = format!("or_{bit}");
        let out_net = format!("y_{bit}");

        for (port, z_lane) in [("ex_fwd", 2), ("mem_fwd", 6), ("reg_val", 10)] {
            b.pin_west(port, (2, y, z_lane))?;
            b.rep((3, y, z_lane), "west")?;
            b.on((4, y, z_lane), GLASS, SUBTRACT_WEST)?;
            b.dust((5, y, z_lane), GLASS, &or_net)?;
            b.dust((6, y, z_lane), GLASS, &or_net)?;
        }

        // Clean wire-OR bar at x = 7 (ΔX = 2 from riser col 1 at x = 5: zero diagonal crosstalk).
        for z in 2..=10 {
            b.dust((7, y, z), GLASS, &or_net)?;
        }
        b.rep((8, y, 6), "west")?;
        b.dust((9, y, 6), GLASS, &out_net)?;
        b.output("y", (9, y, 6));
    }

    Ok(b.tile)
}

// ============================================================================
// RegEq5 generator
// ============================================================================

fn generate_reg_eq5() -> Result<Tile, HdlError> {
    let mut b = TileBuilder::new("RegEq5");

    // ------------------------------------------------------------------------
    // 1. Five 4-block-Z-pitch bit slices (i = 0..5, z0 = 4 * i):
    //    - rs[i] lever at (0, 0, z0)
    //    - rd[i] lever at (0, 0, z0 + 2)
    //    - y = 0: C1 = SUBTRACT(rs[i], rd[i]) at (5, 0, z0) -> any_diff_bot at x = 10, y = 0
    //    - y = 2: C2 = SUBTRACT(rd[i], rs[i]) at (5, 2, z0 + 2) -> any_diff_top at x = 10, y = 2
    //    - y = 0 -> -2: diode repeater at (6, 0, z0 + 2) -> rd_nz bus at x = 9, y = -2
    // ------------------------------------------------------------------------
    for i in 0..5 {
        let z0 = 4 * i as i32;
        let rs_net = format!("rs_{i}");
        let rd_net = format!("rd_{i}");

        // Input levers & buffering repeaters into strongly powered SOLID splitters at x = 3.
        b.pin_west("rs", (1, 0, z0))?;
        b.rep((2, 0, z0), "west")?;
        b.put((3, 0, z0), SOLID)?;

        b.pin_west("rd", (1, 0, z0 + 2))?;
        b.rep((2, 0, z0 + 2), "west")?;
        b.put((3, 0, z0 + 2), SOLID)?;

        // Bottom layer (y = 0): C1 = SUBTRACT(rs[i], rd[i]) at (5, 0, z0).
        b.dust((4, 0, z0), GLASS, &rs_net)?;
        b.dust((4, 0, z0 + 2), GLASS, &rd_net)?;
        b.dust((5, 0, z0 + 2), GLASS, &rd_net)?;
        b.rep((5, 0, z0 + 1), "south")?;
        b.on((5, 0, z0), GLASS, SUBTRACT_WEST)?;
        for x in 6..=9 {
            b.dust((x, 0, z0), GLASS, "any_diff_bot")?;
        }

        // Top layer (y = 2): C2 = SUBTRACT(rd[i], rs[i]) at (5, 2, z0 + 2).
        b.dust_bare((3, 1, z0), &rs_net)?;
        b.dust((4, 2, z0), GLASS, &rs_net)?;
        b.dust((5, 2, z0), GLASS, &rs_net)?;
        b.rep((5, 2, z0 + 1), "north")?;

        b.dust_bare((3, 1, z0 + 2), &rd_net)?;
        b.dust((4, 2, z0 + 2), GLASS, &rd_net)?;
        b.on((5, 2, z0 + 2), GLASS, SUBTRACT_WEST)?;
        for x in 6..=9 {
            b.dust((x, 2, z0 + 2), GLASS, "any_diff_top")?;
        }

        // Isolated rd[i] tap dropping to y = -2 for the rd != 0 OR bus at x = 9.
        b.rep((6, 0, z0 + 2), "west")?;
        b.dust((7, 0, z0 + 2), FLOOR, "rd_nz")?;
        b.dust((8, -1, z0 + 2), FLOOR, "rd_nz")?;
    }

    // Vertical-in-Z wire-OR collection bars:
    // - any_diff_bot along (10, 0, 0..=16)  (ss >= 3 at z = 8)
    // - any_diff_top along (10, 2, 2..=18)  (ss >= 2 at z = 10)
    // - rd_nz        along (9, -2, 2..=18)  (ss >= 3 at z = 12)
    for z in 0..=16 {
        b.dust((10, 0, z), GLASS, "any_diff_bot")?;
    }
    for z in 2..=18 {
        b.dust((10, 2, z), GLASS, "any_diff_top")?;
        b.dust((9, -2, z), FLOOR, "rd_nz")?;
    }

    // ------------------------------------------------------------------------
    // 2. Write-enable input we[0] at (0, 0, 20) -> !we inverted rail to x = 15
    // ------------------------------------------------------------------------
    b.pin_west("we", (1, 0, 20))?;
    b.put((2, 0, 20), WALL_TORCH_EAST)?; // !we (ss = 15, 2 gt)
    for x in 3..=13 {
        b.dust((x, 0, 20), GLASS, "not_we")?;
    }
    b.rep((14, 0, 20), "west")?;

    // ------------------------------------------------------------------------
    // 3. Final NOR output stage: hit = !(any_diff_bot | any_diff_top | !rd_nz | !we)
    //    All four active-high inhibit terms merge cleanly onto net `nor_in` at (15, 0, 10).
    // ------------------------------------------------------------------------
    // (a) any_diff_bot at (10, 0, 8) -> repeater (11, 0, 8) -> (12..=15, 0, 8) -> (15, 0, 9..=10)
    b.rep((11, 0, 8), "west")?;
    for x in 12..=15 {
        b.dust((x, 0, 8), GLASS, "nor_in")?;
    }
    b.dust((15, 0, 9), GLASS, "nor_in")?;

    // (b) any_diff_top at (10, 2, 10) -> repeater (11, 2, 10) -> stair down to (14..=15, 0, 10)
    b.rep((11, 2, 10), "west")?;
    b.dust((12, 2, 10), FLOOR, "nor_in")?;
    b.dust((13, 1, 10), FLOOR, "nor_in")?;
    b.dust((14, 0, 10), GLASS, "nor_in")?;
    b.dust((15, 0, 10), GLASS, "nor_in")?;

    // (c) !rd_nz via TARGET (10, -2, 12) + east wall torch (11, -2, 12) -> stair up to (15, 0, 12..=11)
    b.put((10, -2, 12), TARGET)?;
    b.put((11, -2, 12), WALL_TORCH_EAST)?;
    b.dust((12, -2, 12), GLASS, "nor_in")?;
    b.dust((13, -1, 12), GLASS, "nor_in")?;
    b.dust((14, 0, 12), GLASS, "nor_in")?;
    b.dust((15, 0, 12), GLASS, "nor_in")?;
    b.dust((15, 0, 11), GLASS, "nor_in")?;

    // (d) !we from repeater (14, 0, 20) -> north along x = 15 (z = 20..=13) into (15, 0, 12)
    for z in 13..=20 {
        b.dust((15, 0, z), GLASS, "nor_in")?;
    }

    // Final NOR inverter: straight dust (16, 0, 10) -> SOLID (17, 0, 10) -> torch (18, 0, 10) -> hit
    b.dust((16, 0, 10), GLASS, "nor_in")?;
    b.put((17, 0, 10), SOLID)?;
    b.put((18, 0, 10), WALL_TORCH_EAST)?;
    b.dust((19, 0, 10), GLASS, "hit")?;
    b.output("hit", (19, 0, 10));

    Ok(b.tile)
}
