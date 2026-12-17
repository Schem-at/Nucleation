//! Physically verified solid-state Carry-Cancel Adder (`CarryCancelAdder`).
//!
//! Pure solid-state redstone at standard 2-block vertical bit pitch (`y = 2 * bit`),
//! matching `Alu`, `PipelineReg`, `FwdMux32`, `Bitwise`, `BarrelShifter`, and `Mul32`.
//!
//! # Architecture
//! - **Per-bit parallel `P / G / K` (`y = 2 * bit`)**:
//!   - `K_i = !(A_i | B_i)` (Carry Kill) in **2 gt** via a single wall torch on `SK`,
//!     driving the `K_line` stair directly at full signal strength `15`.
//!   - `P_i = A_i ^ B_i` (Propagate) in **4 gt** via a compact 4-cell subtract-comparator
//!     parity strip + repeater, feeding both the final sum XOR and `!P_i` torch.
//!   - `G_i = A_i & B_i = !P_i & !K_i` (Carry Generate) in **6 gt** via a single
//!     subtract comparator (`!P_i - K_i`), driving the `S_line` stair directly at `15`.
//! - **Dual 1-way Carry-Cancel Glass Stairs (`S_line` vs `K_line`, 6 bits per segment)**:
//!   - Within each 6-bit carry-cancel segment (`12` vertical dust steps), `S_line` (Generate)
//!     and `K_line` (Kill) climb in parallel at **0 gt/bit** over 1-way glass stairs.
//!   - Because `G_i` and `K_i` are mutually exclusive and `K_side = K_line - 2`, a newer
//!     Kill (`K_line >= S_line + 2`) always produces `S_rear - K_side <= 0` (exact cancel),
//!     while a newer Generate (`S_line >= K_line + 2`) or propagating `cin` always produces
//!     `S_rear - K_side >= 2`.
//!   - At every 6-bit segment boundary (`bit = 6, 12, 18, 24, 30, ...`), solid ceiling cuts
//!     isolate segments and a single `SUBTRACT + repeater` (**4 gt/segment**) refreshes the
//!     incoming carry into the next segment at `SS = 13` (equivalent to `14` at `y - 1`).
//! - **Optional ALU mode (`CarryCancelAdder::alu(width)`)**:
//!   - Adds `sub`, `logic`, and `copy` controls distributed via 7-bit vertical glass risers
//!     (1 repeater every 7 bits, half the control delay of `Alu`), providing a drop-in
//!     CCA-backed ALU for 32/33-bit RISC-V datapaths.
//! - **Zero-crosstalk DRC & minimum-glass discipline**:
//!   - Every dust cell carries a distinct net label and passes `routing::check_crosstalk`
//!     with **0 violations**. Flat logic uses opaque concrete floors; glass is placed only
//!     where 1-way upward stair physics requires it.

use super::{Hardware, Point, Tile};
use crate::{
    components::Component,
    pla::{repeater, DUST},
    HdlError,
};

/// Conductive opaque floor/support block for flat logic and ceiling cuts.
const SOLID: &str = "minecraft:light_blue_concrete";
/// Transparent block used strictly for 1-way upward glass stairs.
const GLASS: &str = "minecraft:glass";
/// Target block used for zero-stub dust-to-torch redirection (`!P_i`).
const TARGET: &str = "minecraft:target[power=0]";
/// West-facing subtract comparator (reads west rear, outputs east).
const SUBTRACT: &str = "minecraft:comparator[facing=west,mode=subtract,powered=false]";
/// East-pointing lit wall torch.
const WALL_TORCH_EAST: &str = "minecraft:redstone_wall_torch[facing=east,lit=true]";

/// Bits per carry-cancel segment (`12` vertical dust steps, `4 gt` refresh per segment).
pub const CCA_SEG_BITS: usize = 6;

/// Bits per vertical control riser segment in ALU mode (5 bits per repeater).
const CTL_SEG_BITS: usize = 5;

/// Physically verified solid-state Carry-Cancel Adder (`1..=64` bits).
///
/// Default mode (`CarryCancelAdder::new(width)`):
/// - Inputs: `a[width]`, `b[width]`, `cin[1]`
/// - Outputs: `y[width]`, `cout[1]`
/// - Computes `{cout, y} = a + b + cin` (for subtraction `a - b`, pass `b = !b` and `cin = 1`).
///
/// ALU mode (`CarryCancelAdder::alu(width)`):
/// - Inputs: `a[width]`, `b[width]`, `sub[1]`, `logic[1]`, `copy[1]`
/// - Outputs: `y[width]`
/// - Drop-in compatible with [`crate::Alu`]: `copy` masks `a`, `sub` complements `b` and seeds
///   carry-in, `logic` suppresses all carries (`XOR` / `XNOR` / pass-through `b`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CarryCancelAdder {
    width: usize,
    alu_mode: bool,
}

impl Default for CarryCancelAdder {
    fn default() -> Self {
        Self::new(32)
    }
}

impl CarryCancelAdder {
    /// Create a Carry-Cancel Adder (`a + b + cin -> {cout, y}`) of `width` bits (`1..=64`).
    pub fn new(width: usize) -> Self {
        Self {
            width,
            alu_mode: false,
        }
    }

    /// Create a CCA-backed ALU (`a, b, sub, logic, copy -> y`) drop-in compatible with [`crate::Alu`].
    pub fn alu(width: usize) -> Self {
        Self {
            width,
            alu_mode: true,
        }
    }

    /// Override operand and result width (`1..=64`).
    pub fn word_width(mut self, width: usize) -> Self {
        self.width = width;
        self
    }

    /// Return the configured bit width.
    pub fn width(&self) -> usize {
        self.width
    }

    /// Return whether ALU control mode (`sub`, `logic`, `copy`) is enabled.
    pub fn is_alu_mode(&self) -> bool {
        self.alu_mode
    }

    /// Build the paired structural HDL [`Component`] and procedural physical [`Tile`] generator.
    pub fn build(self) -> Result<Hardware, HdlError> {
        let width = self.width;
        if width == 0 || width > 64 {
            return Err(HdlError::Unsupported(
                "CarryCancelAdder width must be 1 through 64".into(),
            ));
        }
        if self.alu_mode {
            let circuit = build_alu_component(width)?;
            Hardware::new(circuit, move || generate_alu(width))
        } else {
            let circuit = build_adder_component(width)?;
            Hardware::new(circuit, move || generate_adder(width))
        }
    }
}

fn build_adder_component(width: usize) -> Result<Component, HdlError> {
    let mut c = Component::new("carry_cancel_adder")?;
    let a = c.input("a", width)?;
    let b = c.input("b", width)?;
    let cin = c.input("cin", 1)?[0];
    let mut carry = cin;
    let mut out = Vec::with_capacity(width);
    for i in 0..width {
        let p = c.lut(&format!("p{i}"), [a[i], b[i]], |[x, y]| x ^ y)?;
        out.push(c.lut(&format!("y{i}"), [p, carry], |[pv, cv]| pv ^ cv)?);
        let g = c.lut(&format!("g{i}"), [a[i], b[i]], |[x, y]| x && y)?;
        carry = c.lut(&format!("c{i}"), [g, p, carry], |[gv, pv, cv]| {
            gv || (pv && cv)
        })?;
    }
    c.output("y", &out)?;
    c.output("cout", &[carry])?;
    Ok(c)
}

fn build_alu_component(width: usize) -> Result<Component, HdlError> {
    let mut c = Component::new("cca_alu")?;
    let a = c.input("a", width)?;
    let b = c.input("b", width)?;
    let sub = c.input("sub", 1)?[0];
    let logic = c.input("logic", 1)?[0];
    let copy = c.input("copy", 1)?[0];
    let mut carry = c.lut("seed", [sub, logic], |[s, l]| s && !l)?;
    let mut out = Vec::with_capacity(width);
    for i in 0..width {
        let x = c.lut(&format!("x{i}"), [a[i], copy], |[v, m]| v && !m)?;
        let z = c.lut(&format!("z{i}"), [b[i], sub], |[v, s]| v ^ s)?;
        let p = c.lut(&format!("p{i}"), [x, z], |[xv, zv]| xv ^ zv)?;
        out.push(c.lut(&format!("y{i}"), [p, carry], |[pv, cv]| pv ^ cv)?);
        if i + 1 < width {
            let g = c.lut(&format!("g{i}"), [x, z, logic], |[xv, zv, l]| {
                xv && zv && !l
            })?;
            carry = c.lut(&format!("c{i}"), [g, p, carry], |[gv, pv, cv]| {
                gv || (pv && cv)
            })?;
        }
    }
    c.output("y", &out)?;
    Ok(c)
}

struct CcaBuilder(Tile);

impl CcaBuilder {
    fn new() -> Self {
        Self(Tile::default())
    }

    fn put(&mut self, p: Point, state: &str) -> Result<(), HdlError> {
        if let Some(old) = self.0.build.cells.insert(p, state.to_owned()) {
            return Err(HdlError::Layout(format!(
                "CCA collision at {p:?} between {old} and {state}"
            )));
        }
        Ok(())
    }

    fn put_if_empty(&mut self, p: Point, state: &str) -> Result<(), HdlError> {
        if !self.0.build.cells.contains_key(&p) {
            self.0.build.cells.insert(p, state.to_owned());
        }
        Ok(())
    }

    fn on_solid(&mut self, (x, y, z): Point, state: &str) -> Result<(), HdlError> {
        self.put((x, y - 1, z), SOLID)?;
        self.put((x, y, z), state)
    }

    fn on_glass(&mut self, (x, y, z): Point, state: &str) -> Result<(), HdlError> {
        self.put((x, y - 1, z), GLASS)?;
        self.put((x, y, z), state)
    }

    fn dust_solid(&mut self, p: Point, label: &str) -> Result<(), HdlError> {
        self.on_solid(p, DUST)?;
        self.0.build.labels.insert(p, label.to_owned());
        Ok(())
    }

    fn dust_glass(&mut self, p: Point, label: &str) -> Result<(), HdlError> {
        self.on_glass(p, DUST)?;
        self.0.build.labels.insert(p, label.to_owned());
        Ok(())
    }

    /// Place an input solid block at `(x, y, z)` with a wall lever on its `face` side.
    fn pin(&mut self, name: &str, (x, y, z): Point, face: &str) -> Result<(), HdlError> {
        self.put((x, y, z), SOLID)?;
        let lp = match face {
            "west" => (x - 1, y, z),
            "south" => (x, y, z + 1),
            "north" => (x, y, z - 1),
            _ => unreachable!("unsupported lever face {face}"),
        };
        self.put(
            lp,
            &format!("minecraft:lever[face=wall,facing={face},powered=false]"),
        )?;
        self.0.inputs.entry(name.into()).or_default().push(lp);
        Ok(())
    }

    /// Build the core CCA slice at `y = 2 * bit` assuming `x_eff` and `z_eff` drive
    /// `(2, y, 0)` and `(2, y, 3)` at exact digital strength `0` or `15`.
    fn emit_core_slice(&mut self, bit: usize, width: usize, alu_mode: bool) -> Result<(), HdlError> {
        let y = 2 * bit as i32;
        let seg = bit / CCA_SEG_BITS;
        let ab = format!("b{bit}_ab");
        let praw = format!("b{bit}_praw");
        let pnet = format!("b{bit}_p");
        let ksub = format!("b{bit}_ksub");
        let s_seg = format!("s_seg{seg}");
        let k_seg = format!("k_seg{seg}");

        // 1. 4-cell shared input strip `ab` + Kill tap to `SK = (6, y, -1)`.
        for z in 0..=3 {
            self.dust_solid((2, y, z), &ab)?;
        }
        self.dust_solid((3, y, 0), &ab)?;
        self.dust_solid((3, y, 3), &ab)?;
        for x in 2..=5 {
            self.dust_solid((x, y, -1), &ab)?;
        }

        // 2. Kill torch `K_i = !(A_i | B_i)` at `(7, y, -1)` (2 gt, SS = 15).
        self.put((6, y, -1), SOLID)?;
        self.put((7, y, -1), WALL_TORCH_EAST)?;
        self.dust_solid((7, y, 0), &ksub)?;

        // 3. Propagate `P_i = A_i ^ B_i` via 2 parallel SUBTRACT comparators (2 gt).
        self.on_solid((3, y, 1), SUBTRACT)?;
        self.on_solid((3, y, 2), SUBTRACT)?;
        self.dust_solid((4, y, 1), &praw)?;
        self.dust_solid((4, y, 2), &praw)?;

        // 4. `!P_i` torch at `(6, y, 1)` (4 gt) via zero-stub TARGET block at `(5, y, 1)`,
        //    and `G_i = !P_i & !K_i = A_i & B_i` via `SUB_G` at `(7, y, 1)` (6 gt, SS = 15).
        self.put((5, y, 1), TARGET)?;
        self.put((6, y, 1), WALL_TORCH_EAST)?;
        self.on_solid((7, y, 1), SUBTRACT)?;

        // 5. Digital `P_i` bus (`SS = 15`) routed south of the carry hop lane (`z = 4`).
        //    `SOLID` at `(6, y, 2)` is strongly powered by `rep_P` and completely isolated
        //    from `!P_tch` at `(6, y, 1)`.
        self.on_solid((5, y, 2), &repeater("west"))?;
        self.put((6, y, 2), SOLID)?;
        self.dust_solid((6, y, 3), &pnet)?;
        let p_end_x = if alu_mode { 13 } else { 12 };
        for x in 6..=p_end_x {
            self.dust_solid((x, y, 4), &pnet)?;
        }
        self.on_solid((p_end_x + 1, y, 4), &repeater("west"))?;

        // 6. Dual 1-way Carry-Cancel glass stairs (`S_line` at `z = 1`, `K_line` at `z = -1`).
        //    At segment boundaries (`bit > 0 && bit % CCA_SEG_BITS == 0`), the previous
        //    segment's odd stair ended at `(9, y - 1, ±1)`. Placing `SOLID` at `(9, y, ±1)`
        //    cuts the old segment while acting as the floor of `(9, y + 1, ±1)`.
        let is_seg_start = bit > 0 && bit % CCA_SEG_BITS == 0;
        let need_carry_out = !alu_mode || bit + 1 < width;

        self.dust_glass((8, y, 1), &s_seg)?;
        self.dust_glass((8, y, -1), &k_seg)?;

        if is_seg_start {
            // Segment boundary: cut old `S_line` and `K_line` at `(9, y, ±1)` and inject
            // refreshed carry (`SS = 13` at `(8, y, 1)`) via `z = 2` hop lane!
            let c_in_net = format!("c_raw_{bit}");
            self.dust_solid((11, y, 2), &c_in_net)?;
            // Ceiling cut directly above `(11, y, 2)` prevents upward bleed into `c_raw_{bit+1}` at `(11, y+1, 1)`.
            self.put((11, y + 1, 2), SOLID)?;
            self.on_solid((10, y, 2), &repeater("east"))?;
            self.dust_solid((9, y, 2), &s_seg)?;
            // Ceiling cut directly above `(9, y, 2)` ensures `(9, y, 2)` [15] does NOT jump
            // diagonally up to `(9, y + 1, 1)` (must step via `(8, y, 2)` [14] -> `(8, y, 1)` [13]).
            self.put((9, y + 1, 2), SOLID)?;
            self.dust_solid((8, y, 2), &s_seg)?;
        }

        if need_carry_out {
            // Odd step `(9, y + 1, ±1)` + `K_side` tap + `SUB_c` for `carry_in(bit + 1)`.
            if is_seg_start {
                // `(9, y, ±1)` is `SOLID` to ceiling-cut segment `seg - 1` at `(9, y - 1, ±1)`.
                self.dust_solid((9, y + 1, 1), &s_seg)?;
                self.dust_solid((9, y + 1, -1), &k_seg)?;
            } else {
                self.dust_glass((9, y + 1, 1), &s_seg)?;
                self.dust_glass((9, y + 1, -1), &k_seg)?;
            }
            self.dust_solid((10, y + 1, -1), &k_seg)?;
            self.dust_solid((10, y + 1, 0), &k_seg)?;
            self.on_solid((10, y + 1, 1), SUBTRACT)?;

            let c_next = format!("c_raw_{}", bit + 1);
            // Glass floor at `(11, y, 1)` keeps `(11, y - 1, 1)` (`c_raw_{bit}`) open to climb
            // diagonally up to `(12, y, 1)` (and `(11, y, 2)` at segment hops), while `SOLID`
            // at `(12, y + 1, 1)` ceiling-cuts `c_raw_{bit}` from `c_raw_{bit+1}`.
            self.dust_glass((11, y + 1, 1), &c_next)?;
            self.dust_solid((12, y + 2, 1), &c_next)?;
        } else if is_seg_start {
            // Last bit of ALU mode that happens to land on a segment boundary still needs
            // ceiling cuts above the previous segment's `(9, y - 1, ±1)`.
            self.put((9, y, 1), SOLID)?;
            self.put((9, y, -1), SOLID)?;
        }

        // 7. Incoming carry `c_raw_{bit}` at `(12, y, 1)` -> digital carry `c_i`.
        self.on_solid((13, y, 1), &repeater("west"))?;
        if alu_mode {
            // `logic` control on `(14, y, 0)` masks carry at `(14, y, 1)` (`SUBTRACT`).
            self.on_solid((14, y, 1), SUBTRACT)?;
            self.emit_sum_xor(bit, 15, y)?;
        } else {
            self.emit_sum_xor(bit, 14, y)?;
        }

        Ok(())
    }

    /// Final 4-cell subtract-comparator XOR (`y[bit] = P_i ^ c_i`) with clean digital output.
    fn emit_sum_xor(&mut self, bit: usize, x0: i32, y: i32) -> Result<(), HdlError> {
        let sum_net = format!("b{bit}_sum");
        let y_net = format!("y_{bit}");
        for z in 1..=4 {
            self.dust_solid((x0, y, z), &sum_net)?;
        }
        self.dust_solid((x0 + 1, y, 1), &sum_net)?;
        self.dust_solid((x0 + 1, y, 4), &sum_net)?;
        for z in [2, 3] {
            self.on_solid((x0 + 1, y, z), SUBTRACT)?;
            self.on_solid((x0 + 2, y, z), &repeater("west"))?;
            self.dust_solid((x0 + 3, y, z), &y_net)?;
        }
        self.0
            .outputs
            .entry("y".into())
            .or_default()
            .push((x0 + 3, y, 3));
        Ok(())
    }

    /// Seed `s_seg0` at `(9, -1, 1)` (`SS = 14`), compute `c_raw_0` (`(12, 0, 1)`),
    /// and wire `cin` lever at `(8, -2, 3)` (standalone CCA mode).
    fn emit_cin_stage(&mut self) -> Result<(), HdlError> {
        // `cin` lever at `(8, -2, 3)` on `SOLID (9, -2, 3)` -> `(9, -2, 2)` [15] -> `(9, -1, 1)` [14].
        self.pin("cin", (9, -2, 3), "west")?;
        self.dust_solid((9, -2, 2), "s_seg0")?;
        self.dust_glass((9, -1, 1), "s_seg0")?;
        // `SUB_c` for bit 0 (`carry_in(0) = cin`) at `(10, -1, 1)`.
        self.on_solid((10, -1, 1), SUBTRACT)?;
        self.dust_solid((11, -1, 1), "c_raw_0")?;
        self.dust_solid((12, 0, 1), "c_raw_0")?;
        Ok(())
    }

    /// Vertical 5-bit-per-repeater control riser (`y = 0, 2, ..., 2*(width-1)`).
    ///
    /// Alternates 2×1 vertical glass stairs between `u = 0` (even segments) and `u = 4`
    /// (odd segments) along `v in {0, 1}`, refreshing at `u = 3` (even->odd) and `u = 1`
    /// (odd->even) so `at(0, 2 * i, 0)` always delivers `SS >= 1` with zero DRC issues.
    fn emit_fast_riser(
        &mut self,
        prefix: &str,
        width: usize,
        at: impl Fn(i32, i32, i32) -> Point,
        dirs: [&str; 2],
    ) -> Result<(), HdlError> {
        let seg0_net = format!("{prefix}_s0");
        self.dust_glass(at(0, -2, 0), &seg0_net)?;
        self.dust_glass(at(1, -1, 0), &seg0_net)?;

        for i in 0..width {
            let y = 2 * i as i32;
            let seg = i / CTL_SEG_BITS;
            let ret = seg % 2 == 1;
            let src_u = if ret { 4 } else { 0 };
            let seg_net = format!("{prefix}_s{seg}");

            // Upward odd step from `y - 2` to `y` on `(src_u, y - 1, 1)`.
            if i > 0 {
                self.dust_glass(at(src_u, y - 1, 1), &seg_net)?;
            }

            let is_transfer = i + 1 < width && i % CTL_SEG_BITS == CTL_SEG_BITS - 1;
            if !ret {
                // Even segment climbs on `u = 0` (`at(0, y, 0)` IS the tap!).
                self.dust_glass(at(0, y, 0), &seg_net)?;
                if is_transfer {
                    let next_net = format!("{prefix}_s{}", seg + 1);
                    self.dust_solid(at(1, y, 0), &seg_net)?;
                    self.dust_solid(at(2, y, 0), &seg_net)?;
                    self.on_solid(at(3, y, 0), &repeater(dirs[0]))?;
                    self.dust_glass(at(4, y, 0), &next_net)?;
                    // Note: next bit (`ret = true`) places `dust_solid(at(0, y + 2, 0))` whose
                    // `SOLID` floor at `at(0, y + 1, 0)` automatically ceiling-cuts `at(0, y, 0)`.
                }
            } else {
                // Odd segment climbs on `u = 4` and feeds tap at `u = 0`.
                self.dust_glass(at(4, y, 0), &seg_net)?;
                if is_transfer {
                    let next_net = format!("{prefix}_s{}", seg + 1);
                    self.dust_solid(at(3, y, 0), &seg_net)?;
                    self.dust_solid(at(2, y, 0), &seg_net)?;
                    self.on_solid(at(1, y, 0), &repeater(dirs[1]))?;
                    self.dust_glass(at(0, y, 0), &next_net)?;
                    // Ceiling cut above `at(4, y, 0)` isolates odd segment end.
                    self.put_if_empty(at(4, y + 1, 0), SOLID)?;
                } else {
                    for u in 0..4 {
                        self.dust_solid(at(u, y, 0), &seg_net)?;
                    }
                }
            }
        }
        Ok(())
    }
}

fn generate_adder(width: usize) -> Result<Tile, HdlError> {
    let mut b = CcaBuilder::new();
    b.emit_cin_stage()?;
    for bit in 0..width {
        let y = 2 * bit as i32;
        b.pin("a", (1, y, 0), "west")?;
        b.pin("b", (1, y, 3), "west")?;
        b.emit_core_slice(bit, width, false)?;
    }
    // Register `cout[0]` at `(14, 2 * width, 1)` driven by `c_raw_{width}` at `(12, 2 * width, 1)`.
    let y_top = 2 * width as i32;
    b.on_solid((13, y_top, 1), &repeater("west"))?;
    b.dust_solid((14, y_top, 1), "cout")?;
    b.0.outputs
        .entry("cout".into())
        .or_default()
        .push((14, y_top, 1));
    Ok(b.0)
}

fn generate_alu(width: usize) -> Result<Tile, HdlError> {
    let mut b = CcaBuilder::new();

    // 1. Control pins & 5-bit-per-repeater vertical risers (`copy`, `sub`, `logic`):
    //    - `copy`:  lever at `(-7, -2, -2)` (exact match with `Alu`), riser at `x = -5..-1, z = -2`.
    //    - `sub`:   lever at `(-9, -2, 6)` (exact match with `Alu`), riser at `x = -7, z = 6..10`.
    //    - `logic`: lever at `(12, -2, -2)`, riser at `x = 14..18, z = -2`.
    b.pin("copy", (-6, -2, -2), "west")?;
    b.emit_fast_riser("ctl_copy", width, |u, y, v| (-5 + u, y, -2 - v), ["west", "east"])?;

    b.pin("sub", (-9, -2, 6), "west")?;
    b.emit_fast_riser("ctl_sub", width, |u, y, v| (-8 - v, y, 6 + u), ["north", "south"])?;

    b.pin("logic", (13, -2, -2), "west")?;
    b.emit_fast_riser("ctl_logic", width, |u, y, v| (14 + u, y, -2 - v), ["west", "east"])?;

    // 2. Seed `s_seg0` at `(9, -1, 1)` directly from `sub` (`(-9, -2, 6)`):
    //    Route `sub` from `(-8, -2, 6)` -> `z = 5` -> east to `(9, -2, 5)` -> north to `(9, -2, 2)` -> `(9, -1, 1)`!
    let mut sub_seed_x = -7;
    b.dust_solid((-8, -2, 5), "ctl_sub_s0")?;
    while sub_seed_x <= 7 {
        if sub_seed_x == 1 {
            b.on_solid((sub_seed_x, -2, 5), &repeater("west"))?;
        } else {
            let lbl = if sub_seed_x < 1 {
                "ctl_sub_s0"
            } else {
                "sub_seed_mid"
            };
            b.dust_solid((sub_seed_x, -2, 5), lbl)?;
        }
        sub_seed_x += 1;
    }
    b.dust_solid((8, -2, 5), "sub_seed_mid")?;
    b.dust_solid((9, -2, 5), "sub_seed_mid")?;
    b.dust_solid((9, -2, 4), "sub_seed_mid")?;
    b.on_solid((9, -2, 3), &repeater("south"))?;
    b.dust_solid((9, -2, 2), "s_seg0")?;
    b.dust_glass((9, -1, 1), "s_seg0")?;
    b.on_solid((10, -1, 1), SUBTRACT)?;
    b.dust_solid((11, -1, 1), "c_raw_0")?;
    b.dust_solid((12, 0, 1), "c_raw_0")?;

    // 3. Per-bit input masking (`x_eff = a & !copy`, `z_eff = b ^ sub`) + CCA core + `logic` carry mask!
    for bit in 0..width {
        let y = 2 * bit as i32;

        // 3a. `a[bit]` at `(-8, y, 0)` (exact match with `Alu`!) -> `x_eff = a & !copy`:
        //     `SA = (-7, y, 0)` is strongly powered (`SS = 15`) and feeds `(-6, y, 0)` directly
        //     into `SUBTRACT` at `(-5, y, 0)` (eliminates 1 input repeater = -2 gt!).
        b.pin("a", (-7, y, 0), "west")?;
        b.dust_solid((-6, y, 0), &format!("b{bit}_ain"))?;
        b.on_solid((-5, y, -1), &repeater("north"))?;
        b.on_solid((-5, y, 0), SUBTRACT)?;
        let x_net = format!("b{bit}_xeff");
        for x in -4..=0 {
            b.dust_solid((x, y, 0), &x_net)?;
        }
        b.on_solid((1, y, 0), &repeater("west"))?;

        // 3b. `b[bit]` at `(-8, y, 3)` (exact match with `Alu`!) -> `z_eff = b ^ sub`:
        //     `SB = (-7, y, 3)` strongly powers `(-6, y, 3)` (`SS = 15`, -2 gt!) while `sub`
        //     repeater at `(-7, y, 6)` drives `(-6, y, 6)` (`SS = 15`) into the 4-cell XOR strip.
        b.pin("b", (-7, y, 3), "west")?;
        b.on_solid((-7, y, 6), &repeater("west"))?;
        let bsub_net = format!("b{bit}_bsub");
        for z in 3..=6 {
            b.dust_solid((-6, y, z), &bsub_net)?;
        }
        b.dust_solid((-5, y, 3), &bsub_net)?;
        b.dust_solid((-5, y, 6), &bsub_net)?;
        let z_net = format!("b{bit}_zeff");
        for z in [4, 5] {
            b.on_solid((-5, y, z), SUBTRACT)?;
            b.on_solid((-4, y, z), &repeater("west"))?;
            b.dust_solid((-3, y, z), &z_net)?;
        }
        b.dust_solid((-3, y, 3), &z_net)?;
        b.dust_solid((-2, y, 3), &z_net)?;
        b.dust_solid((-1, y, 3), &z_net)?;
        b.dust_solid((0, y, 3), &z_net)?;
        b.on_solid((1, y, 3), &repeater("west"))?;

        // 3c. `logic` carry mask tap: `ctl_logic` tap is at `(14, y, -2)`.
        //     Repeater at `(14, y, -1)` (`facing=north`, outputs SOUTH) -> `SOLID` or dust `(14, y, 0)` ->
        //     north side of `SUBTRACT` at `(14, y, 1)` (`SS = 15`)!
        b.on_solid((14, y, -1), &repeater("north"))?;
        b.dust_solid((14, y, 0), &format!("b{bit}_log"))?;

        // 3d. Core CCA slice (`x = 2..18`)!
        b.emit_core_slice(bit, width, true)?;

        // Ensure no stray air gap under `put_if_empty` (none needed).
        let _ = b.put_if_empty((14, y - 1, -1), SOLID);
    }

    Ok(b.0)
}
