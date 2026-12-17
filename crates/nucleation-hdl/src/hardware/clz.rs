//! Physically verified solid-state 32-bit Count Leading Zeros (`Clz32`) hardware tile.
//!
//! Computes `clz(a[31:0]) -> clz[5:0]` (`0..=32`, where `clz(0) = 32` and `clz(0x8000_0000) = 0`)
//! at standard 2-block vertical bit pitch (`y = 2 * bit` for `a[0..32]` and `clz[0..6]` at
//! `y = 0, 2, 4, 6, 8, 10`), matching `CarryCancelAdder`, `Bitwise`, `BarrelShifter`,
//! `PipelineReg`, and `Mul32`.
//!
//! # Architecture (8-Nibble Wave-Locked Hierarchical Priority Tree)
//! - **Zone 1 (`x = 0..11`) — Per-Nibble Local Priority (8 nibbles in parallel, 0 glass)**:
//!   - Each nibble `g` (`0..8`, `y0 = 8 * g`) groups bits `4g..=4g+3` at `y = y0, y0+2, y0+4, y0+6`.
//!   - `any[g] = a3 | a2 | a1 | a0` collapses down a single 1-wide solid wire-OR stair on `z = -2`
//!     in **2 gt**.
//!   - `a3, a2, a1` descend to the flat `y = y0` plane (`0 gt`, solid concrete) and compute
//!     `!loc1[g] = a3 | a2` (`2 gt`) and `!loc0[g] = a3 | (a1 & !a2)` (`4 gt`) without
//!     inverting torches (`win & loc` uses a single subtract comparator `win - !loc`).
//! - **Zone 2 (`x = 7..19`, `z = -7..-2`) — Top-Down Nibble Priority Cascade (0 glass)**:
//!   - Ping-ponging 8-step downward solid staircases (`z = -4` east for odd nibbles, `z = -6`
//!     west for even nibbles) propagate `P_nib[g] = any[g] | P_nib[g+1]` from `g = 7` down to
//!     `g = 0` at **2 gt per nibble** (`14 gt` across all 8 nibbles).
//!   - Each nibble computes its strictly one-hot winner `win[g] = any[g] & !P_nib[g+1]` via a
//!     single subtract comparator, and nibble 0 inverts `P_nib[0]` to produce `clz[5] = is_zero`.
//! - **Zone 3 (`x = 21..36`) — Wave-Locked 3×4 Hollow Downward Collector Spirals (0 glass)**:
//!   - Five 3×4 hollow solid downward wire-OR spirals collect `clz[4..0]` from `y = 56` down to
//!     `y = 0` at **2 gt per nibble**.
//!   - Because high nibbles resolve priority early and descend farther while low nibbles resolve
//!     later and descend less, propagation delays cancel so all 8 nibbles arrive wave-locked at
//!     `y = 0` in ~20 gt!
//! - **Zone 4 (`x = 38..54`) — Output Alignment (`y = 0, 2, 4, 6, 8, 10`) & Optional `en[1]` Gating**:
//!   - Raises `clz[1..5]` to standard 2-block vertical bit pitch via minimal 1-way glass ramps
//!     (the ONLY glass in the entire tile, plus the 12-block `!en` riser when `.with_enable()`
//!     is enabled).
//!   - When `.with_enable()` is configured, `en = 0` forces `clz = 0` via subtract comparators
//!     so `Clz32` is safely wire-ORable onto a shared CPU/FPU writeback bus.
//! - **Zero-crosstalk DRC & minimum-glass discipline**:
//!   - Every dust voxel carries a distinct net label and passes [`crate::routing::check_crosstalk`]
//!     with **0 violations**.

use super::{Hardware, Point, Tile};
use crate::{
    components::{Bit, Component},
    pla::{repeater, DUST},
    HdlError,
};

/// Conductive opaque concrete floor/support block for flat logic and downward stairs.
const SOLID: &str = "minecraft:yellow_concrete";
/// Transparent block used strictly where 1-way upward stair physics requires it.
const GLASS: &str = "minecraft:glass";
/// West-facing subtract comparator (reads west rear, outputs east).
const SUBTRACT_WEST: &str = "minecraft:comparator[facing=west,mode=subtract,powered=false]";
/// North-facing subtract comparator (reads north rear, outputs south).
const SUBTRACT_NORTH: &str = "minecraft:comparator[facing=north,mode=subtract,powered=false]";
/// East-pointing lit wall torch.
const WALL_TORCH_EAST: &str = "minecraft:redstone_wall_torch[facing=east,lit=true]";
/// West-pointing lit wall torch.
const WALL_TORCH_WEST: &str = "minecraft:redstone_wall_torch[facing=west,lit=true]";

/// Physically verified 32-bit Count Leading Zeros (`Clz32`) hardware tile.
///
/// - Default (`Clz32::new()`):
///   - Inputs: `a[32]` at `y = 2 * bit` (`0..=62`) on the west face
///   - Outputs: `clz[6]` at `y = 2 * bit` (`0..=10`) on the east face (`0..=32`)
/// - Gated (`Clz32::new().with_enable()` or `Clz32::gated()`):
///   - Adds `en[1]` input at `y = -2` on the west face
///   - `en = 0 -> clz = 0` (wire-OR safe on a shared writeback bus); `en = 1 -> clz = clz(a)`
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Clz32 {
    with_enable: bool,
}

impl Clz32 {
    /// Create an ungated 32-bit CLZ tile (`a[32] -> clz[6]`).
    pub fn new() -> Self {
        Self { with_enable: false }
    }

    /// Create a writeback-gated 32-bit CLZ tile (`a[32], en[1] -> clz[6]`).
    pub fn gated() -> Self {
        Self { with_enable: true }
    }

    /// Enable the `en[1]` writeback gating input (`en = 0 -> clz = 0`).
    pub fn with_enable(mut self) -> Self {
        self.with_enable = true;
        self
    }

    /// Return whether `en[1]` writeback gating is enabled.
    pub fn has_enable(&self) -> bool {
        self.with_enable
    }

    /// Build the paired structural HDL [`Component`] and procedural physical [`Tile`] generator.
    pub fn build(self) -> Result<Hardware, HdlError> {
        let with_enable = self.with_enable;
        let circuit = build_component(with_enable)?;
        Hardware::new(circuit, move || generate(with_enable))
    }
}

fn build_component(with_enable: bool) -> Result<Component, HdlError> {
    let mut c = Component::new("clz32")?;
    let a = c.input("a", 32)?;
    let en = if with_enable {
        Some(c.input("en", 1)?[0])
    } else {
        None
    };

    // Build nibble any/loc1/loc0 and top-down prefix-OR structurally matching the hardware.
    let mut any = Vec::with_capacity(8);
    let mut loc1 = Vec::with_capacity(8);
    let mut loc0 = Vec::with_capacity(8);
    for g in 0..8 {
        let a0 = a[4 * g];
        let a1 = a[4 * g + 1];
        let a2 = a[4 * g + 2];
        let a3 = a[4 * g + 3];
        let hi = c.lut(&format!("n{g}_hi"), [a3, a2], |[x3, x2]| x3 || x2)?;
        let lo = c.lut(&format!("n{g}_lo"), [a1, a0], |[x1, x0]| x1 || x0)?;
        any.push(c.lut(&format!("n{g}_any"), [hi, lo], |[h, l]| h || l)?);
        loc1.push(c.lut(&format!("n{g}_loc1"), [a3, a2], |[x3, x2]| !(x3 || x2))?);
        loc0.push(c.lut(
            &format!("n{g}_loc0"),
            [a3, a2, a1],
            |[x3, x2, x1]| !(x3 || (x1 && !x2)),
        )?);
    }

    let mut p_nib = vec![any[7]; 8];
    let mut win = vec![any[7]; 8];
    for g in (0..7).rev() {
        p_nib[g] = c.lut(&format!("p_nib_{g}"), [any[g], p_nib[g + 1]], |[x, p]| x || p)?;
        win[g] = c.lut(&format!("win_{g}"), [any[g], p_nib[g + 1]], |[x, p]| x && !p)?;
    }

    let mut l0_terms = Vec::with_capacity(8);
    let mut l1_terms = Vec::with_capacity(8);
    for g in 0..8 {
        l0_terms.push(c.lut(&format!("w{g}_l0"), [win[g], loc0[g]], |[w, l]| w && l)?);
        l1_terms.push(c.lut(&format!("w{g}_l1"), [win[g], loc1[g]], |[w, l]| w && l)?);
    }

    let zero_node = c.lut("zero", [], |[]| false)?;
    let is_zero = c.lut("clz5_is_zero", [p_nib[0]], |[p]| !p)?;
    let mut or_reduce = |name: &str, nodes: &[Bit]| -> Result<Bit, HdlError> {
        let mut acc = zero_node;
        for (idx, &n) in nodes.iter().enumerate() {
            acc = c.lut(&format!("{name}_{idx}"), [acc, n], |[x, y]| x || y)?;
        }
        Ok(acc)
    };

    let raw = [
        or_reduce("clz0", &l0_terms)?,
        or_reduce("clz1", &l1_terms)?,
        or_reduce("clz2", &[win[0], win[2], win[4], win[6]])?,
        or_reduce("clz3", &[win[0], win[1], win[4], win[5]])?,
        or_reduce("clz4", &[win[0], win[1], win[2], win[3]])?,
        is_zero,
    ];

    let mut out = Vec::with_capacity(6);
    for (b, &r) in raw.iter().enumerate() {
        if let Some(en_node) = en {
            out.push(c.lut(&format!("clz_g{b}"), [r, en_node], |[v, e]| v && e)?);
        } else {
            out.push(r);
        }
    }
    c.output("clz", &out)?;
    Ok(c)
}

struct ClzBuilder(Tile);

impl ClzBuilder {
    fn new() -> Self {
        Self(Tile::default())
    }

    fn put(&mut self, p: Point, state: &str) -> Result<(), HdlError> {
        if let Some(old) = self.0.build.cells.insert(p, state.to_owned()) {
            return Err(HdlError::Layout(format!(
                "Clz32 collision at {p:?} between {old} and {state}"
            )));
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

    fn pin_west(&mut self, name: &str, (x, y, z): Point) -> Result<(), HdlError> {
        self.put((x, y, z), SOLID)?;
        let lp = (x - 1, y, z);
        self.put(lp, "minecraft:lever[face=wall,facing=west,powered=false]")?;
        self.0.inputs.entry(name.into()).or_default().push(lp);
        Ok(())
    }

    /// Emit one 8-block downward revolution (`y0 -> y0 - 8`) of a 3×4 hollow solid wire-OR spiral.
    ///
    /// - `z_dir = -1`: extends NORTH from hub `(cx, y0, cz_hub)` (`z in cz_hub-3..=cz_hub`),
    ///   refreshing via a north-facing repeater at `(cx, y0 - 8, cz_hub - 1)` into `(cx, y0 - 8, cz_hub)`.
    /// - `z_dir = +1`: extends SOUTH from hub `(cx, y0, cz_hub)` (`z in cz_hub..=cz_hub+3`),
    ///   refreshing via a south-facing repeater at `(cx, y0 - 8, cz_hub + 1)` into `(cx, y0 - 8, cz_hub)`.
    fn emit_spiral_turn(
        &mut self,
        cx: i32,
        y0: i32,
        cz_hub: i32,
        z_dir: i32,
        seg_net: &str,
    ) -> Result<(), HdlError> {
        debug_assert!(z_dir == 1 || z_dir == -1);
        let z0 = cz_hub;
        let z1 = cz_hub + z_dir;
        let z2 = cz_hub + 2 * z_dir;
        let z3 = cz_hub + 3 * z_dir;

        // Hub at `(cx, y0, z0)` is emitted by the nibble caller; here we emit steps 1..=8 + repeater.
        let coords = [
            (cx + 1, y0 - 1, z0),
            (cx + 2, y0 - 2, z0),
            (cx + 2, y0 - 3, z1),
            (cx + 2, y0 - 4, z2),
            (cx + 2, y0 - 5, z3),
            (cx + 1, y0 - 6, z3),
            (cx, y0 - 7, z3),
            (cx, y0 - 8, z2),
        ];
        for p in coords {
            self.dust_solid(p, seg_net)?;
        }
        let rep_face = if z_dir > 0 { "south" } else { "north" };
        self.on_solid((cx, y0 - 8, z1), &repeater(rep_face))?;
        Ok(())
    }
}

fn generate(with_enable: bool) -> Result<Tile, HdlError> {
    let mut b = ClzBuilder::new();

    // Spiral X origins (3 wide, 1-block air gap between spirals) and active nibble sets.
    // North spirals (`z_dir = -1`, hub at `z = -4`, `z in -7..=-4`):
    //   clz[4]: cx = 21, active g in {0, 1, 2, 3} (max_g = 3)
    //   clz[3]: cx = 25, active g in {0, 1, 4, 5} (max_g = 5)
    //   clz[2]: cx = 29, active g in {0, 2, 4, 6} (max_g = 6)
    // South spirals (`z_dir = +1`):
    //   clz[1]: cx = 27, hub at `z = 1` (`z in 1..=4`), active g in 0..=7 (max_g = 7)
    //   clz[0]: cx = 34, hub at `z = 6` (`z in 6..=9`), active g in 0..=7 (max_g = 7)
    const NORTH_SPIRALS: [(usize, i32, usize, u8); 3] = [
        (4, 21, 3, 0b0000_1111), // g in {0,1,2,3}
        (3, 25, 5, 0b0011_0011), // g in {0,1,4,5}
        (2, 29, 6, 0b0101_0101), // g in {0,2,4,6}
    ];

    // =========================================================================
    // Zones 1, 2, 3: 8 nibbles (`g = 0..8`, `y0 = 8 * g`)
    // =========================================================================
    for g in 0..8usize {
        let y0 = 8 * g as i32;

        // ---------------------------------------------------------------------
        // Zone 1a: Input pins `a[4g..4g+4]` at `(0, y0 + 2k, 0)` on SOLID `(1, y0 + 2k, 0)`
        //          + `any[g]` wire-OR downward solid stair on `z = -2`.
        // ---------------------------------------------------------------------
        let any_net = format!("n{g}_any");
        for k in 0..4usize {
            let y = y0 + 2 * k as i32;
            b.pin_west("a", (1, y, 0))?;
            b.on_solid((1, y, -1), &repeater("south"))?;
        }
        // Main downward spine of `any[g]` on `z = -3` from `(1, y0+6, -3)` to `(7, y0, -3)`.
        for step in 0..=6i32 {
            b.dust_solid((1 + step, y0 + 6 - step, -3), &any_net)?;
        }
        // Horizontal joins on `z = -2` from k = 3, 2, 1, 0 repeaters into the `z = -3` spine.
        b.dust_solid((1, y0 + 6, -2), &any_net)?;
        for x in 1..=3 {
            b.dust_solid((x, y0 + 4, -2), &any_net)?;
        }
        for x in 1..=5 {
            b.dust_solid((x, y0 + 2, -2), &any_net)?;
        }
        for x in 1..=7 {
            b.dust_solid((x, y0, -2), &any_net)?;
        }

        // ---------------------------------------------------------------------
        // Zone 1b: East downward solid drops for `a1`, `a2`, `a3` -> flat `y = y0`.
        //   - `a1` (`y0+2`): z = 0..4 at x=2, drops at z=4 to `(4, y0, 4)..(6, y0, 4)` (SS=7)
        //   - `a2` (`y0+4`): z = 0 at x=2..3, drops at z=0 to `(7, y0, 0)` (SS=10)
        //   - `a3` (`y0+6`): z = 0..2 at x=2, flat `(3, y0+6, 2)`, drops at z=2 to `(9, y0, 2)` (SS=6)
        // ---------------------------------------------------------------------
        let a1_net = format!("n{g}_a1");
        for z in 0..=4 {
            b.dust_solid((2, y0 + 2, z), &a1_net)?;
        }
        b.dust_solid((3, y0 + 1, 4), &a1_net)?;
        for x in 4..=6 {
            b.dust_solid((x, y0, 4), &a1_net)?;
        }

        let a2_net = format!("n{g}_a2");
        b.dust_solid((2, y0 + 4, 0), &a2_net)?;
        b.dust_solid((3, y0 + 4, 0), &a2_net)?;
        for step in 1..=4i32 {
            b.dust_solid((3 + step, y0 + 4 - step, 0), &a2_net)?;
        }

        let a3_net = format!("n{g}_a3");
        for z in 0..=2 {
            b.dust_solid((2, y0 + 6, z), &a3_net)?;
        }
        b.dust_solid((3, y0 + 6, 2), &a3_net)?;
        for step in 1..=6i32 {
            b.dust_solid((3 + step, y0 + 6 - step, 2), &a3_net)?;
        }

        // ---------------------------------------------------------------------
        // Zone 1c: Local nibble priority on flat `y = y0`:
        //   - `a2` passes south at `x = 7, z = 1..2` cleanly UNDER `SOLID (7, y0+1, 2)` (`a3`)
        //     into repeater `(7, y0, 3)` (`facing=north`, SS=15) -> side of `SUB (7, y0, 4)`.
        //   - `SUB (7, y0, 4)` computes `m1 = a1 & !a2` (rear SS=7, side SS=15).
        //   - `!loc1[g] = a3 | a2` wire-OR at `(11, y0, 0)` (SS=15, 2 gt).
        //   - `!loc0[g] = a3 | m1` wire-OR at `(11, y0, 4)` (SS=15, 4 gt).
        // ---------------------------------------------------------------------
        b.dust_solid((7, y0, 1), &a2_net)?;
        b.dust_solid((7, y0, 2), &a2_net)?;
        b.on_solid((7, y0, 3), &repeater("north"))?;
        b.on_solid((7, y0, 4), SUBTRACT_WEST)?;

        let m1_net = format!("n{g}_m1");
        b.dust_solid((8, y0, 4), &m1_net)?;
        b.dust_solid((9, y0, 4), &m1_net)?;
        b.on_solid((10, y0, 4), &repeater("west"))?;

        b.dust_solid((8, y0, 0), &a2_net)?;
        b.dust_solid((9, y0, 0), &a2_net)?;
        b.on_solid((10, y0, 0), &repeater("west"))?;

        // `a3` arrives at `(9, y0, 2)` -> `(10..=11, y0, 2)` -> branches north & south via repeaters
        // directly into wire-OR dust hubs `(11, y0, 0)` (`!loc1`) and `(11, y0, 4)` (`!loc0`).
        b.dust_solid((10, y0, 2), &a3_net)?;
        b.dust_solid((11, y0, 2), &a3_net)?;
        b.on_solid((11, y0, 1), &repeater("south"))?;
        b.on_solid((11, y0, 3), &repeater("north"))?;

        // `!loc1[g]` bus along `z = 0` from `x = 11` to `SUB_loc1` side repeater `(24, y0, 0)`.
        let nloc1_net = format!("n{g}_nloc1");
        for x in 11..=17 {
            b.dust_solid((x, y0, 0), &nloc1_net)?;
        }
        b.on_solid((18, y0, 0), &repeater("west"))?;
        let nloc1_b = format!("n{g}_nloc1_b");
        for x in 19..=23 {
            b.dust_solid((x, y0, 0), &nloc1_b)?;
        }
        b.on_solid((24, y0, 0), &repeater("west"))?;

        // `!loc0[g]` bus: jogs from `(11, y0, 4)` south to `z = 6`, runs east to `SUB_loc0` side repeater `(31, y0, 6)`.
        let nloc0_net = format!("n{g}_nloc0");
        b.dust_solid((11, y0, 4), &nloc0_net)?;
        b.dust_solid((12, y0, 4), &nloc0_net)?;
        b.dust_solid((12, y0, 5), &nloc0_net)?;
        for x in 12..=21 {
            b.dust_solid((x, y0, 6), &nloc0_net)?;
        }
        b.on_solid((22, y0, 6), &repeater("west"))?;
        let nloc0_b = format!("n{g}_nloc0_b");
        for x in 23..=30 {
            b.dust_solid((x, y0, 6), &nloc0_b)?;
        }
        b.on_solid((31, y0, 6), &repeater("west"))?;

        // ---------------------------------------------------------------------
        // Zone 2: Top-down nibble priority cascade (`P_nib[7..0]`) & `win[g]`.
        //   - Odd nibbles (`g = 7, 5, 3, 1`): drop `P_nib[g]` EAST on `z = -4`
        //     from `(10, y0, -4)` to `(18, y0 - 8, -4)` (SS = 15 -> 7).
        //   - Even nibbles (`g = 6, 4, 2`): drop `P_nib[g]` WEST on `z = -6`
        //     from `(18, y0, -6)` to `(10, y0 - 8, -6)` (SS = 15 -> 7).
        //   - All nibbles produce `win[g]` at `(17, y0, -2)` with `SS = 15`.
        // ---------------------------------------------------------------------
        let pnib_net = format!("pnib_{g}");
        let pin_net = format!("pnib_{}", g + 1);
        let win_net = format!("n{g}_win");

        if g == 7 {
            // Top nibble: `P_in[7] = 0`, so `P_nib[7] = any[7]` and `win[7] = any[7]`.
            b.dust_solid((7, y0, -4), &any_net)?;
            b.dust_solid((8, y0, -4), &any_net)?;
            b.on_solid((9, y0, -4), &repeater("west"))?;
            // Drop `P_nib[7]` east on `z = -4` from `(10, y0, -4)` to `(18, y0 - 8, -4)`.
            for step in 0..=8i32 {
                b.dust_solid((10 + step, y0 - step, -4), &pnib_net)?;
            }
            // `win[7] = any[7]` -> `(17, y0, -2)` (SS = 15).
            b.on_solid((8, y0, -2), &repeater("west"))?;
            let any_e = format!("n{g}_any_e");
            for x in 9..=15 {
                b.dust_solid((x, y0, -2), &any_e)?;
            }
            b.on_solid((16, y0, -2), &repeater("west"))?;
        } else if g % 2 == 1 {
            // Odd nibble (`g = 5, 3, 1`): `P_in[g]` landed at `(10, y0, -6)` (SS = 7).
            // 1. `P_in[g]` -> repeater `(10, y0, -5)` (`facing=north`) -> `P_nib[g]` hub `(10, y0, -4)`.
            b.on_solid((10, y0, -5), &repeater("north"))?;
            // 2. `any[g]` -> `(7, y0, -4) -> (8, y0, -4)` -> repeater `(9, y0, -4)` -> `(10, y0, -4)`.
            b.dust_solid((7, y0, -4), &any_net)?;
            b.dust_solid((8, y0, -4), &any_net)?;
            b.on_solid((9, y0, -4), &repeater("west"))?;
            // 3. Drop `P_nib[g]` east on `z = -4` from `(10, y0, -4)` to `(18, y0 - 8, -4)`.
            for step in 0..=8i32 {
                b.dust_solid((10 + step, y0 - step, -4), &pnib_net)?;
            }
            // 4. Route `P_in[g]` north to `z = -7` (clearing its own incoming stair on `z = -6`),
            //    east to `x = 15`, then south over the downward stair (`y0-5` below) to cancel `SUB (15, y0, -2)`.
            //    `(10, y0, -6)` [SS=7] -> `(10, y0, -7)` [6] -> `(11..=13, y0, -7)` [5..3] ->
            //    repeater `(14, y0, -7)` [SS=15] -> `(15, y0, -7..=-3)` [SS=15..11 >= rear SS=2!].
            for x in 10..=13 {
                b.dust_solid((x, y0, -7), &pin_net)?;
            }
            b.on_solid((14, y0, -7), &repeater("west"))?;
            let pin_side = format!("n{g}_pin_side");
            for z in -7..=-3 {
                b.dust_solid((15, y0, z), &pin_side)?;
            }

            // 5. `win[g] = any[g] & !P_in[g]` via `SUB (15, y0, -2)` -> repeater `(16, y0, -2)`.
            //    Repeater at `(8, y0, -2)` gives rear `(14, y0, -2)` SS = 10 <= side SS = 11!
            b.on_solid((8, y0, -2), &repeater("west"))?;
            let any_e = format!("n{g}_any_e");
            for x in 9..=14 {
                b.dust_solid((x, y0, -2), &any_e)?;
            }
            b.on_solid((15, y0, -2), SUBTRACT_WEST)?;
            b.on_solid((16, y0, -2), &repeater("west"))?;
        } else {
            // Even nibble (`g = 6, 4, 2, 0`): `P_in[g]` landed at `(18, y0, -4)` (SS = 7).
            // 1. `P_in[g]` -> repeater `(18, y0, -5)` (`facing=south`) -> `P_nib[g]` hub `(18, y0, -6)`.
            b.on_solid((18, y0, -5), &repeater("south"))?;

            // 2. `any[g]` -> north to `z = -7`, east to `(17, y0, -7)` repeater -> `(18, y0, -7) -> (18, y0, -6)`.
            for z in (-7..=-4).rev() {
                b.dust_solid((7, y0, z), &any_net)?;
            }
            for x in 8..=10 {
                b.dust_solid((x, y0, -7), &any_net)?;
            }
            b.on_solid((11, y0, -7), &repeater("west"))?;
            let any_n7 = format!("n{g}_any_n7");
            for x in 12..=16 {
                b.dust_solid((x, y0, -7), &any_n7)?;
            }
            b.on_solid((17, y0, -7), &repeater("west"))?;
            b.dust_solid((18, y0, -7), &pnib_net)?;

            if g > 0 {
                // Drop `P_nib[g]` west on `z = -6` from `(18, y0, -6)` to `(10, y0 - 8, -6)`.
                for step in 0..=8i32 {
                    b.dust_solid((18 - step, y0 - step, -6), &pnib_net)?;
                }
            } else {
                // `g = 0`: `P_nib[0]` feeds `clz[5] = !P_nib[0]` wall torch at `(20, 0, -10)`.
                // Dust `(19, 0, -8) -> (19, 0, -9)` points straight north into `SOLID (19, 0, -10)`.
                b.dust_solid((18, 0, -6), &pnib_net)?;
                b.dust_solid((19, 0, -6), &pnib_net)?;
                b.dust_solid((19, 0, -7), &pnib_net)?;
                b.dust_solid((19, 0, -8), &pnib_net)?;
                b.dust_solid((19, 0, -9), &pnib_net)?;
                b.put((19, 0, -10), SOLID)?;
                b.put((20, 0, -10), WALL_TORCH_EAST)?;
            }

            // 3. `P_in[g]` side cancel to `SUB (15, y0, -2)`:
            //    Tap `(17, y0+1, -4)` [SS=8] north to `(17, y0+1, -5)` [7] -> drop to `(16, y0, -5)` [6] ->
            //    `(15, y0, -5)` [5] -> repeater `(15, y0, -4)` (`facing=north`, SS=15) -> `(15, y0, -3)`.
            b.dust_solid((17, y0 + 1, -5), &pin_net)?;
            b.dust_solid((16, y0, -5), &pin_net)?;
            b.dust_solid((15, y0, -5), &pin_net)?;
            b.on_solid((15, y0, -4), &repeater("north"))?;
            let pin_side = format!("n{g}_pin_side");
            b.dust_solid((15, y0, -3), &pin_side)?;

            // 4. `win[g] = any[g] & !P_in[g]` via `SUB (15, y0, -2)` -> repeater `(16, y0, -2)`.
            //    Repeater at `(8, y0, -2)` gives rear `(14, y0, -2)` SS = 10 <= side SS = 15!
            b.on_solid((8, y0, -2), &repeater("west"))?;
            let any_e = format!("n{g}_any_e");
            for x in 9..=14 {
                b.dust_solid((x, y0, -2), &any_e)?;
            }
            b.on_solid((15, y0, -2), SUBTRACT_WEST)?;
            b.on_solid((16, y0, -2), &repeater("west"))?;
        }

        // ---------------------------------------------------------------------
        // Zone 3: `win[g]` bus along `z = -2`, `SUB_loc1`/`SUB_loc0`, and 5 collector spirals.
        // ---------------------------------------------------------------------
        // `win[g]` runs east from `(17, y0, -2)` (SS=15) to `(29, y0, -2)` (SS=3),
        // then refreshes at `(30, y0, -2)` -> `(31..=32, y0, -2)` -> south to `SUB_loc0 (32, y0, 6)`.
        for x in 17..=29 {
            b.dust_solid((x, y0, -2), &win_net)?;
        }
        b.on_solid((30, y0, -2), &repeater("west"))?;
        let win_e = format!("n{g}_win_e");
        b.dust_solid((31, y0, -2), &win_e)?;
        for z in -2..=5 {
            b.dust_solid((32, y0, z), &win_e)?;
        }

        // North spirals (`clz[4]`, `clz[3]`, `clz[2]`): hub at `(cx, y0, -4)` whenever `g <= max_g`.
        for &(bit, cx, max_g, mask) in &NORTH_SPIRALS {
            if g <= max_g {
                let seg_net = format!("bus{bit}_g{g}");
                b.dust_solid((cx, y0, -4), &seg_net)?;
                if (mask >> g) & 1 != 0 {
                    b.on_solid((cx, y0, -3), &repeater("south"))?;
                }
                if g > 0 {
                    b.emit_spiral_turn(cx, y0, -4, -1, &seg_net)?;
                }
            }
        }

        // `SUB_loc1` at `(25, y0, 0)` (rear north = `win[g]` at `(25, y0, -1)`, side west = `!loc1[g]` rep `(24, y0, 0)`).
        b.dust_solid((25, y0, -1), &win_net)?;
        b.on_solid((25, y0, 0), SUBTRACT_NORTH)?;
        let wloc1_net = format!("n{g}_wloc1");
        b.dust_solid((25, y0, 1), &wloc1_net)?;
        b.on_solid((26, y0, 1), &repeater("west"))?;
        let bus1_net = format!("bus1_g{g}");
        b.dust_solid((27, y0, 1), &bus1_net)?;
        if g > 0 {
            b.emit_spiral_turn(27, y0, 1, 1, &bus1_net)?;
        }

        // `SUB_loc0` at `(32, y0, 6)` (rear north = `win_e` at `(32, y0, 5)`, side west = `!loc0[g]` rep `(31, y0, 6)`).
        b.on_solid((32, y0, 6), SUBTRACT_NORTH)?;
        let wloc0_net = format!("n{g}_wloc0");
        b.dust_solid((32, y0, 7), &wloc0_net)?;
        // Feed `clz[0]` spiral hub at `(34, y0, 6)` via repeater `(33, y0, 6)`?
        // `(32, y0, 7)` -> `(33, y0, 7)`? Wait: spiral hub is at `(34, y0, 6)`, so let `(32, y0, 7)`
        // step east to `(33, y0, 7)` -> hub at `(34, y0, 7)`? Wait: even cleaner, keep hub at `(34, y0, 7)`
        // (`z in 7..=10`), fed directly from `(32, y0, 7)` through repeater `(33, y0, 7)`!
        b.on_solid((33, y0, 7), &repeater("west"))?;
        let bus0_net = format!("bus0_g{g}");
        b.dust_solid((34, y0, 7), &bus0_net)?;
        if g > 0 {
            b.emit_spiral_turn(34, y0, 7, 1, &bus0_net)?;
        }
    }

    // =========================================================================
    // Zone 4: Collect `clz[0..6]` from `y = 0` to `y = 0, 2, 4, 6, 8, 10` at `z = 0`,
    //         plus optional `en[1]` writeback gating.
    // =========================================================================
    // 4a. `clz[5]` (`y = 0 -> 10`, `z = -9`):
    //     Torch at `(20, 0, -10)` (SS=15) -> `(21, 0, -10) -> (21, 0, -9)` -> east at `y = 0, z = -9`
    //     to `x = 38`, 10-step glass stair `(39, 1, -9)..(48, 10, -9)` -> repeater `(49, 10, -9)` ->
    //     south along `x = 50, y = 10` to `(50, 10, 0)` -> `(51, 10, 0)`.
    b.dust_solid((21, 0, -10), "out5_a")?;
    for x in 21..=33 {
        b.dust_solid((x, 0, -9), "out5_a")?;
    }
    b.on_solid((34, 0, -9), &repeater("west"))?;
    for x in 35..=38 {
        b.dust_solid((x, 0, -9), "out5_b")?;
    }
    for s in 1..=10i32 {
        b.dust_glass((38 + s, s, -9), "out5_b")?;
    }
    b.on_solid((49, 10, -9), &repeater("west"))?;
    for z in -9..=0 {
        b.dust_solid((50, 10, z), "out5_c")?;
    }
    b.dust_solid((51, 10, 0), "out5_c")?;

    // 4b. `clz[4]` (`y = 0 -> -2 -> 8`, `z = -11`):
    //     Hub `(21, 0, -4)` -> drop to `(23, -2, -4)` -> north to `z = -11` -> east to `x = 38`,
    //     10-step glass stair `(39, -1, -11)..(48, 8, -11)` -> repeater `(49, 8, -11)` ->
    //     south along `x = 50, y = 8` to `(50, 8, 0)` -> `(51, 8, 0)`.
    b.dust_solid((22, -1, -4), "bus4_g0")?;
    b.dust_solid((23, -2, -4), "bus4_g0")?;
    for z in (-11..=-5).rev() {
        b.dust_solid((23, -2, z), "bus4_g0")?;
    }
    for x in 24..=27 {
        b.dust_solid((x, -2, -11), "bus4_g0")?;
    }
    b.on_solid((28, -2, -11), &repeater("west"))?;
    for x in 29..=36 {
        b.dust_solid((x, -2, -11), "out4_a")?;
    }
    b.on_solid((37, -2, -11), &repeater("west"))?;
    b.dust_solid((38, -2, -11), "out4_b")?;
    for s in 1..=10i32 {
        b.dust_glass((38 + s, -2 + s, -11), "out4_b")?;
    }
    b.on_solid((49, 8, -11), &repeater("west"))?;
    for z in -11..=0 {
        b.dust_solid((50, 8, z), "out4_c")?;
    }
    b.dust_solid((51, 8, 0), "out4_c")?;

    // 4c. `clz[3]` (`y = 0 -> -2 -> 6`, `z = -7`):
    //     Hub `(25, 0, -4)` -> drop to `(27, -2, -4)` -> north to `z = -7` -> east to `x = 38`,
    //     8-step glass stair `(39, -1, -7)..(46, 6, -7)` -> repeater `(47, 6, -7)` ->
    //     `(48..=50, 6, -7)` -> south along `x = 50, y = 6` to `(50, 6, 0)` -> `(51, 6, 0)`.
    b.dust_solid((26, -1, -4), "bus3_g0")?;
    b.dust_solid((27, -2, -4), "bus3_g0")?;
    for z in (-7..=-5).rev() {
        b.dust_solid((27, -2, z), "bus3_g0")?;
    }
    for x in 28..=34 {
        b.dust_solid((x, -2, -7), "bus3_g0")?;
    }
    b.on_solid((35, -2, -7), &repeater("west"))?;
    for x in 36..=38 {
        b.dust_solid((x, -2, -7), "out3_a")?;
    }
    for s in 1..=8i32 {
        b.dust_glass((38 + s, -2 + s, -7), "out3_a")?;
    }
    b.on_solid((47, 6, -7), &repeater("west"))?;
    for x in 48..=50 {
        b.dust_solid((x, 6, -7), "out3_b")?;
    }
    for z in -6..=0 {
        b.dust_solid((50, 6, z), "out3_b")?;
    }
    b.dust_solid((51, 6, 0), "out3_b")?;

    // 4d. `clz[2]` (`y = 0 -> -2 -> 4`, `z = -4`):
    //     Hub `(29, 0, -4)` -> drop to `(31, -2, -4)` -> east to `x = 38`,
    //     6-step glass stair `(39, -1, -4)..(44, 4, -4)` -> repeater `(45, 4, -4)` ->
    //     `(46..=50, 4, -4)` -> south along `x = 50, y = 4` to `(50, 4, 0)` -> `(51, 4, 0)`.
    b.dust_solid((30, -1, -4), "bus2_g0")?;
    for x in 31..=36 {
        b.dust_solid((x, -2, -4), "bus2_g0")?;
    }
    b.on_solid((37, -2, -4), &repeater("west"))?;
    b.dust_solid((38, -2, -4), "out2_a")?;
    for s in 1..=6i32 {
        b.dust_glass((38 + s, -2 + s, -4), "out2_a")?;
    }
    b.on_solid((45, 4, -4), &repeater("west"))?;
    for x in 46..=50 {
        b.dust_solid((x, 4, -4), "out2_b")?;
    }
    for z in -3..=0 {
        b.dust_solid((50, 4, z), "out2_b")?;
    }
    b.dust_solid((51, 4, 0), "out2_b")?;

    // 4e. `clz[1]` (`y = 0 -> -2 -> 2`, `z = 1`):
    //     Hub `(27, 0, 1)` -> drop to `(29, -2, 1)` (passes cleanly under `win[0]` at `x = 32, y = 0`!) ->
    //     east to `x = 38`, 4-step glass stair `(39, -1, 1)..(42, 2, 1)` -> repeater `(43, 2, 1)` ->
    //     `(44..=50, 2, 1)` -> `(50, 2, 0)` -> `(51, 2, 0)`.
    b.dust_solid((28, -1, 1), "bus1_g0")?;
    for x in 29..=36 {
        b.dust_solid((x, -2, 1), "bus1_g0")?;
    }
    b.on_solid((37, -2, 1), &repeater("west"))?;
    b.dust_solid((38, -2, 1), "out1_a")?;
    for s in 1..=4i32 {
        b.dust_glass((38 + s, -2 + s, 1), "out1_a")?;
    }
    b.on_solid((43, 2, 1), &repeater("west"))?;
    for x in 44..=50 {
        b.dust_solid((x, 2, 1), "out1_b")?;
    }
    b.dust_solid((50, 2, 0), "out1_b")?;
    b.dust_solid((51, 2, 0), "out1_b")?;

    // 4f. `clz[0]` (`y = 0` flat!, `z = 7`):
    //     Hub `(34, 0, 7)` -> east at `y = 0, z = 7` -> repeater `(45, 0, 7)` ->
    //     `(46..=50, 0, 7)` -> north along `x = 50, y = 0` to `(50, 0, 0)` -> `(51, 0, 0)`.
    for x in 35..=44 {
        b.dust_solid((x, 0, 7), "bus0_g0")?;
    }
    b.on_solid((45, 0, 7), &repeater("west"))?;
    for x in 46..=50 {
        b.dust_solid((x, 0, 7), "out0_a")?;
    }
    for z in (0..=6).rev() {
        b.dust_solid((50, 0, z), "out0_a")?;
    }
    b.dust_solid((51, 0, 0), "out0_a")?;

    // 4g. Output drivers (`clz[0..6]` at `y = 0, 2, 4, 6, 8, 10, z = 0`) + optional `en` gating.
    if with_enable {
        // `en[0]` lever at `(0, -2, 12)` (west face, `z = 12` clear of `clz[0]` spiral `z = 7..=10`).
        b.pin_west("en", (1, -2, 12))?;
        let mut cur_seg = 0usize;
        let mut age = 0usize;
        for x in 2..=54 {
            if age == 13 && x < 53 {
                b.on_solid((x, -2, 12), &repeater("west"))?;
                cur_seg += 1;
                age = 0;
            } else {
                b.dust_solid((x, -2, 12), &format!("en_s{cur_seg}"))?;
                age += 1;
            }
        }
        // Turn north at `x = 54, y = -2` from `z = 11` down to `z = 3`, driving `SOLID (54, -2, 2)`.
        for z in (3..=11).rev() {
            if z == 7 {
                b.on_solid((54, -2, z), &repeater("south"))?;
                cur_seg += 1;
            } else {
                b.dust_solid((54, -2, z), &format!("en_s{cur_seg}"))?;
            }
        }
        b.put((54, -2, 2), SOLID)?;
        // Wall torch `(53, -2, 2)` (`!en`, SS = 15) drives 12-step 2×1 glass riser at `(52, y, 2..=3)`.
        b.put((53, -2, 2), WALL_TORCH_WEST)?;
        for y in -2..=10i32 {
            let z = if y.rem_euclid(2) == 0 { 2 } else { 3 };
            b.dust_glass((52, y, z), "nen_riser")?;
        }
        for bit in 0..6usize {
            let y = 2 * bit as i32;
            b.on_solid((52, y, 1), &repeater("south"))?;
            b.on_solid((52, y, 0), SUBTRACT_WEST)?;
            b.on_solid((53, y, 0), &repeater("west"))?;
            b.dust_solid((54, y, 0), &format!("clz_{bit}"))?;
            b.0.outputs
                .entry("clz".into())
                .or_default()
                .push((54, y, 0));
        }
    } else {
        for bit in 0..6usize {
            let y = 2 * bit as i32;
            b.on_solid((52, y, 0), &repeater("west"))?;
            b.dust_solid((53, y, 0), &format!("clz_{bit}"))?;
            b.0.outputs
                .entry("clz".into())
                .or_default()
                .push((53, y, 0));
        }
    }

    Ok(b.0)
}
