//! Compact 2-word random-access MMIO wrapper [`Tile`] around
//! [`BarrelDisplay::new(64, 64)`](crate::hardware::BarrelDisplay) (128 × 128 = 16,384
//! redstone lamps) for a 32-bit RV32IM CPU.
//!
//! ## 2-Word Random-Access MMIO Protocol
//! - `wdata[32]` at `(X_IN, 2 * bit, 1)` (`y = 0, 2, ..., 62`): 32-bit CPU write data bus.
//! - `col_addr[6]` at `(X_IN, rail_y, 5)` (`y = -5, -9, -13, -19, -23, -27`): 6-bit binary
//!   column address selecting column `0..=63` in O(1).
//! - `we_lo[1]` at `(X_IN, -15, 15)`: on rising `clk`, latches `wdata[31:0]` into the internal
//!   32-bit [`Memory`] holding register for the top 32 display rows (`row = 0..=31`, bit 0 =
//!   topmost row `0`) without modifying the display.
//! - `we_hi[1]` at `(X_IN, -3, 5)`: presents the held top 32 rows on
//!   `BarrelDisplay.data[0..32]` (`y = 127..=65`) and live `wdata[31:0]` on
//!   `BarrelDisplay.data[32..64]` (`y = 63..=1`), and writes column `col_addr` of
//!   `BarrelDisplay(64, 64)` on rising `clk` while all other 63 columns stay locked.
//! - `clk[1]` at `(X_IN, -15, 12)`: shared CPU clock routed to both the holding register and
//!   `BarrelDisplay`'s internal glitch-free rising-edge `(we & clk)` pulse generator.
//!
//! ## Ultra-Compact `glow_riser_up` Fanout (`Z = -4..=15`, 20 Blocks Deep Total)
//! - `BarrelDisplay(64, 64)` sits at `(0, 0, 0)` so [`Self::pixel`] forwards directly to
//!   [`BarrelDisplay::pixel`] on the unobstructed 128 × 128 lamp face at `z = FACE_Z` (`15`),
//!   with **zero wrapper blocks protruding in front of `z = 15`**.
//! - All 32→64 fanout and vertical bit-reversal (`wdata[bit]` at `y = 2*bit` →
//!   `BarrelDisplay.data[row]` at `y = 2*(63 - row) + 1`) packs tightly inside `Z = -4..=15`:
//!   - **Bank T** (top rows `0..=31`, `hold_reg.q0[0..32]` rising `+3..+127`): 32 pitch-2
//!     [`glow_riser_up`] risers (`x = -72..-10`, `Z = 10..=15`, flush with `FACE_Z = 15`).
//!   - **Bank B_UP** (bottom rows `32..=47`, live `wdata[0..16]` rising `+3..+63`): 16 pitch-2
//!     [`glow_riser_up`] risers (`x = -40..-10`, `Z = 3..=8`).
//!   - **Bank B_DN** (bottom rows `48..=63`, live `wdata[16..32]` falling `-1..-61`): 1 direct
//!     1-block step (`bit = 16`) + 15 compact 2×2 solid descending spirals at 3-block X pitch
//!     (`x = -56..-11`, `Z = -4..=1`).
//! - Total envelope is **`218 × 158 × 20`** (2.05× thinner in Z and 43 blocks narrower in X
//!   than [`crate::hardware::MmioDisplay64`]'s `261 × 144 × 41`), with 0 horizontal or
//!   diagonal dust crosstalk.

use crate::{
    components::Component,
    hardware::{BarrelDisplay, Hardware, Memory, Point, Tile},
    pla::{repeater, DUST, LEVER_OFF},
    routing::vertical::{glow_riser_up, Dir},
    HdlError,
};

const GLASS: &str = "minecraft:glass";
const FLOOR: &str = "minecraft:light_gray_concrete";

/// Z coordinate of the unobstructed front 128 × 128 lamp face (`+Z`).
#[allow(dead_code)]
pub const FACE_Z: i32 = 15;

/// X coordinate of all CPU-facing wrapper input pins (`wdata`, `col_addr`, `we_lo`, `we_hi`, `clk`).
pub const X_IN: i32 = -90;

const X_HOLD: i32 = -78;
const Z_HOLD: i32 = 9;

/// Y coordinates of `BarrelDisplay(64, 64)`'s 6 binary `col_addr` rails (`bit = 0..6`).
const COL_ADDR_Y: [i32; 6] = [-5, -9, -13, -19, -23, -27];

/// Procedural 2-word random-access MMIO wrapper around [`BarrelDisplay::new(64, 64)`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MmioBarrelDisplay64;

impl MmioBarrelDisplay64 {
    /// Create a 64×64 random-access MMIO barrel display wrapper generator.
    pub fn new() -> Self {
        Self
    }

    /// The four physical `minecraft:redstone_lamp` coordinates of logical pixel `(col, row)` in
    /// reading order (`[top_left, top_right, bottom_left, bottom_right]`), where `row = 0` is
    /// the topmost row and `col = 0` is the leftmost column.
    ///
    /// Returns `None` if `col >= 64` or `row >= 64`.
    pub fn pixel(self, col: usize, row: usize) -> Option<[Point; 4]> {
        BarrelDisplay::new(64, 64).pixel(col, row)
    }

    /// Build a structural [`Hardware`] wrapper pairing a checked [`Component`] netlist with
    /// the procedural [`Tile`] generator.
    #[allow(dead_code)]
    pub fn build(self) -> Result<Hardware, HdlError> {
        let mut c = Component::new("mmio_barrel_display64")?;
        let clk = c.input("clk", 1)?[0];
        let we_lo = c.input("we_lo", 1)?[0];
        let we_hi = c.input("we_hi", 1)?[0];
        let col_addr = c.input("col_addr", 6)?;
        let wdata = c.input("wdata", 32)?;

        // Structural holding register for top 32 rows (latches on clk when we_lo = 1).
        let hold = c.state("hold_top", clk, &[false; 32])?;
        let mut hold_next = Vec::with_capacity(32);
        for bit in 0..32 {
            hold_next.push(c.lut(
                &format!("hold_mux_{bit}"),
                [we_lo, wdata[bit], hold[bit]],
                |[we, d, q]| if we { d } else { q },
            )?);
        }
        c.next(&hold, &hold_next)?;

        // Combined 64-row column data: top 32 rows from `hold`, bottom 32 rows live from `wdata`.
        let col_data: Vec<_> = hold.into_iter().chain(wdata.into_iter()).collect();

        // 64 random-access columns updated when `we_hi = 1` and `col_addr == col`.
        for col in 0..64 {
            let mut col_en = we_hi;
            for (b, &ab) in col_addr.iter().enumerate() {
                let want = ((col >> b) & 1) != 0;
                col_en = c.lut(
                    &format!("col_en_{col}_{b}"),
                    [col_en, ab],
                    move |[acc, bit]| acc && (bit == want),
                )?;
            }
            let q = c.state(&format!("column{col}"), clk, &[false; 64])?;
            let mut next_q = Vec::with_capacity(64);
            for row in 0..64 {
                next_q.push(c.lut(
                    &format!("col_mux_{col}_{row}"),
                    [col_en, col_data[row], q[row]],
                    |[en, d, cur]| if en { d } else { cur },
                )?);
            }
            c.next(&q, &next_q)?;
            let dark: Vec<_> = q
                .iter()
                .enumerate()
                .map(|(row, &b)| c.lut(&format!("dark_inv_{col}_{row}"), [b], |[v]| !v))
                .collect::<Result<Vec<_>, _>>()?;
            c.output(&format!("dark{col}"), &dark)?;
        }

        Hardware::new(c, generate)
    }

    /// Directly generate the procedural [`Tile`] without building the structural netlist.
    pub fn tile(self) -> Result<Tile, HdlError> {
        generate()
    }
}

struct Builder(Tile);

impl Builder {
    fn put(&mut self, p: Point, s: &str) -> Result<(), HdlError> {
        if let Some(prev) = self.0.build.cells.insert(p, s.to_owned()) {
            return Err(HdlError::Layout(format!(
                "mmio_barrel_display64 collision at {p:?}: {prev} vs {s}"
            )));
        }
        Ok(())
    }

    fn label_dust(&mut self, p: Point, net: &str) {
        self.0.build.labels.insert(p, net.to_owned());
    }

    fn on_glass(&mut self, (x, y, z): Point, s: &str, net: Option<&str>) -> Result<(), HdlError> {
        self.put((x, y - 1, z), GLASS)?;
        self.put((x, y, z), s)?;
        if let Some(n) = net {
            if s.starts_with("minecraft:redstone_wire") {
                self.label_dust((x, y, z), n);
            }
        }
        Ok(())
    }

    fn on_floor(&mut self, (x, y, z): Point, s: &str, net: Option<&str>) -> Result<(), HdlError> {
        self.put((x, y - 1, z), FLOOR)?;
        self.put((x, y, z), s)?;
        if let Some(n) = net {
            if s.starts_with("minecraft:redstone_wire") {
                self.label_dust((x, y, z), n);
            }
        }
        Ok(())
    }

    fn replace_lever(&mut self, p: Point, s: &str, net: Option<&str>) -> Result<(), HdlError> {
        let prev = self
            .0
            .build
            .cells
            .remove(&p)
            .ok_or_else(|| HdlError::Layout(format!("missing lever at {p:?}")))?;
        if !prev.starts_with("minecraft:lever") {
            return Err(HdlError::Layout(format!(
                "expected lever at {p:?}, found {prev}"
            )));
        }
        self.put(p, s)?;
        if let Some(n) = net {
            if s.starts_with("minecraft:redstone_wire") {
                self.label_dust(p, n);
            }
        }
        Ok(())
    }

    /// Route a horizontal `+X` segment on glass at `(y, z)` from `x_start` to `x_end` (inclusive),
    /// refreshing with `repeater("west")` every 12 dust steps (never placing a repeater on `x_end`).
    fn run_east_glass(
        &mut self,
        x_start: i32,
        x_end: i32,
        y: i32,
        z: i32,
        mut run: i32,
        net: &str,
    ) -> Result<i32, HdlError> {
        for x in x_start..=x_end {
            if run >= 12 && x < x_end {
                self.on_glass((x, y, z), &repeater("west"), None)?;
                run = 0;
            } else {
                self.on_glass((x, y, z), DUST, Some(net))?;
                run += 1;
            }
        }
        Ok(run)
    }

    /// Route a horizontal `+Z` segment on glass at `(x, y)` from `z_start` to `z_end` (inclusive),
    /// refreshing with `repeater("north")` every 12 dust steps (never placing a repeater on `z_end`).
    fn run_south_glass(
        &mut self,
        x: i32,
        y: i32,
        z_start: i32,
        z_end: i32,
        mut run: i32,
        net: &str,
    ) -> Result<i32, HdlError> {
        for z in z_start..=z_end {
            if run >= 12 && z < z_end {
                self.on_glass((x, y, z), &repeater("north"), None)?;
                run = 0;
            } else {
                self.on_glass((x, y, z), DUST, Some(net))?;
                run += 1;
            }
        }
        Ok(run)
    }

    /// Route a horizontal `-Z` segment on glass at `(x, y)` from `z_start` down to `z_end`
    /// (inclusive), refreshing with `repeater("south")` every 12 dust steps (never on `z_end`).
    fn run_north_glass(
        &mut self,
        x: i32,
        y: i32,
        z_start: i32,
        z_end: i32,
        mut run: i32,
        net: &str,
    ) -> Result<i32, HdlError> {
        for z in (z_end..=z_start).rev() {
            if run >= 12 && z > z_end {
                self.on_glass((x, y, z), &repeater("south"), None)?;
                run = 0;
            } else {
                self.on_glass((x, y, z), DUST, Some(net))?;
                run += 1;
            }
        }
        Ok(run)
    }

    /// Finish routing from collector spine `(-7, y_dst, 3)` into `BarrelDisplay.data` at
    /// `(-4, y_dst, 3)`: `(-6, y_dst, 3)` dust -> `(-5, y_dst, 3)` repeater("west") ->
    /// `(-4, y_dst, 3)` dust (replacing `BarrelDisplay`'s lever).
    fn finish_into_barrel_display(&mut self, y_dst: i32, net: &str) -> Result<(), HdlError> {
        self.on_glass((-6, y_dst, 3), DUST, Some(net))?;
        self.on_glass((-5, y_dst, 3), &repeater("west"), None)?;
        self.replace_lever((-4, y_dst, 3), DUST, Some(net))
    }

    /// Build a compact 2×2 solid descending spiral for drop `d ∈ {5, 9, 13, ..., 61}` (`1 mod 4`)
    /// at `(x0..=x0+1, z = -2..=-1)` with north refresh blisters at `z = -4..=-3`.
    ///
    /// Enters from the south rail `(x0 + 1, y_top, 1)` via `repeater("south")` at `(x0 + 1, y_top, 0)`
    /// into Corner 2 `(x0 + 1, y_top, -1)`, and exits from Corner 3 `(x0, y_bot, -1)` via
    /// `repeater("north")` at `(x0, y_bot, 0)` onto power-15 dust at `(x0, y_bot, 1)`.
    fn build_falling_spiral_mod1(
        &mut self,
        x0: i32,
        y_top: i32,
        drop: i32,
        net: &str,
    ) -> Result<(), HdlError> {
        debug_assert!(drop >= 5 && drop % 4 == 1);
        const Z0: i32 = -2;
        const CORNERS: [(i32, i32); 4] = [(0, 0), (1, 0), (1, 1), (0, 1)];

        // Entry repeater from z = 1 south rail pointing north into Corner 2 (x0 + 1, y_top, -1).
        self.on_floor((x0 + 1, y_top, 0), &repeater("south"), None)?;

        let mut s = 0i32;
        while s <= drop {
            let corner = ((s + 2) % 4) as usize;
            let (dx, dz) = CORNERS[corner];
            let y = y_top - s;
            self.on_floor((x0 + dx, y, Z0 + dz), DUST, Some(net))?;

            // Every 8 steps at Corner 0 (`s = 6, 14, 22, ...`), detour north to z = -4..-3 with a
            // refresh repeater and step down two levels before rejoining Corner 2 at `s + 2`.
            if s % 8 == 6 && s + 2 <= drop {
                self.on_floor((x0, y, Z0 - 1), &repeater("south"), None)?;
                self.on_floor((x0, y, Z0 - 2), DUST, Some(net))?;
                self.on_floor((x0 + 1, y - 1, Z0 - 2), DUST, Some(net))?;
                self.on_floor((x0 + 1, y - 2, Z0 - 1), DUST, Some(net))?;
                self.on_floor((x0 + 1, y - 2, Z0), DUST, Some(net))?;
                s += 2;
            } else {
                s += 1;
            }
        }

        // Because `drop % 4 == 1`, `s = drop` always lands on Corner 3 `(x0, y_bot, -1)`.
        let y_bot = y_top - drop;
        self.on_glass((x0, y_bot, 0), &repeater("north"), None)?;
        self.on_glass((x0, y_bot, 1), DUST, Some(net))?;
        Ok(())
    }
}

fn generate() -> Result<Tile, HdlError> {
    let disp_tile = BarrelDisplay::new(64, 64).tile()?;
    let hold_tile = Memory::register()
        .word_width(32)
        .parallel_outputs()
        .build()?
        .tile()?;

    let mut b = Builder(Tile::default());

    // 1. Place BarrelDisplay(64, 64) at (0, 0, 0) so `BarrelDisplay::pixel(col, row)` matches directly.
    b.0.place("disp", &disp_tile, (0, 0, 0))?;
    for col in 0..64 {
        let key = format!("dark{col}");
        let pts = b.0.outputs.remove(&format!("disp.{key}")).unwrap();
        b.0.outputs.insert(key, pts);
    }
    let disp_data = b.0.inputs.remove("disp.data").unwrap();
    let disp_col_addr = b.0.inputs.remove("disp.col_addr").unwrap();
    let disp_we = b.0.inputs.remove("disp.we").unwrap()[0];
    let disp_clk = b.0.inputs.remove("disp.clk").unwrap()[0];
    assert_eq!(disp_data.len(), 64);
    assert_eq!(disp_col_addr.len(), 6);
    assert_eq!(disp_we, (-14, -3, 5));
    assert_eq!(disp_clk, (-14, -3, 7));

    // 2. Place 32-bit holding register at (X_HOLD = -78, 0, Z_HOLD = 9) inside Z = 7..=15.
    b.0.place("hold", &hold_tile, (X_HOLD, 0, Z_HOLD))?;
    let hold_data = b.0.inputs.remove("hold.data").unwrap();
    let hold_clk = b.0.inputs.remove("hold.clk").unwrap()[0];
    let hold_en = b.0.inputs.remove("hold.enable").unwrap()[0];
    let hold_q0 = b.0.outputs.remove("hold.q0").unwrap();
    assert_eq!(hold_data.len(), 32);
    assert_eq!(hold_q0.len(), 32);
    assert_eq!(hold_clk, (X_HOLD - 5, -15, Z_HOLD + 3));
    assert_eq!(hold_en, (X_HOLD - 5, -15, Z_HOLD + 6));

    // 3. Expose all CPU-facing wrapper input pins along X = X_IN (-90) within Z = 1..=15.
    let mut wdata_pins = Vec::with_capacity(32);
    for bit in 0..32usize {
        let p = (X_IN, 2 * bit as i32, 1);
        b.on_glass(p, LEVER_OFF, None)?;
        wdata_pins.push(p);
    }
    let mut col_addr_pins = Vec::with_capacity(6);
    for &yt in &COL_ADDR_Y {
        let p = (X_IN, yt, 5);
        b.on_glass(p, LEVER_OFF, None)?;
        col_addr_pins.push(p);
    }
    let we_lo_pin = (X_IN, -15, Z_HOLD + 6); // (-90, -15, 15)
    let we_hi_pin = (X_IN, -3, 5); // (-90, -3, 5)
    let clk_pin = (X_IN, -15, Z_HOLD + 3); // (-90, -15, 12)
    b.on_glass(we_lo_pin, LEVER_OFF, None)?;
    b.on_glass(we_hi_pin, LEVER_OFF, None)?;
    b.on_glass(clk_pin, LEVER_OFF, None)?;

    b.0.inputs.insert("wdata".into(), wdata_pins);
    b.0.inputs.insert("col_addr".into(), col_addr_pins);
    b.0.inputs.insert("we_lo".into(), vec![we_lo_pin]);
    b.0.inputs.insert("we_hi".into(), vec![we_hi_pin]);
    b.0.inputs.insert("clk".into(), vec![clk_pin]);

    // 4. Route `wdata[0..32]` -> holding register + 32->64 vertical bit-reversal fanout.
    for bit in 0..32usize {
        let y = 2 * bit as i32;
        let net_w = format!("wdata_{bit}");

        // Isolate wdata lever -> tee at (X_IN + 2, y, 1) = (-88, y, 1).
        b.on_glass((X_IN + 1, y, 1), &repeater("west"), None)?;
        b.on_glass((X_IN + 2, y, 1), DUST, Some(&net_w))?;

        // Branch A: South along x = -88 from z = 2 to z = 9 (Z_HOLD), east into hold.data[bit].
        let r_s = b.run_south_glass(X_IN + 2, y, 2, Z_HOLD, 1, &net_w)?;
        b.run_east_glass(X_IN + 3, X_HOLD - 7, y, Z_HOLD, r_s, &net_w)?;
        b.on_glass((X_HOLD - 6, y, Z_HOLD), &repeater("west"), None)?;
        b.replace_lever(hold_data[bit], DUST, Some(&net_w))?;

        // --------------------------------------------------------------------
        // Bank T (TOP 32 rows 0..31): hold.q0[bit] at (-78, 2*bit, 14)
        // -> glow_riser_up(x_top, z=12, y -> 127-2*bit, South, South) [Z = 10..=15]
        // -> BarrelDisplay.data[bit] at (-4, 127-2*bit, 3)
        // --------------------------------------------------------------------
        let net_top = format!("top_{bit}");
        let x_top = -10 - 2 * bit as i32; // -10, -12, ..., -72 (pitch 2)
        let y_top_dst = 2 * (63 - bit) as i32 + 1; // 127 down to 65 (odd)
        assert_eq!(disp_data[bit], (-4, y_top_dst, 3));

        b.label_dust(hold_q0[bit], &net_top);
        b.on_glass((X_HOLD + 1, y, Z_HOLD + 5), &repeater("west"), None)?;
        b.on_glass((X_HOLD + 2, y, Z_HOLD + 5), DUST, Some(&net_top))?;
        b.on_glass((X_HOLD + 2, y, 15), DUST, Some(&net_top))?;
        b.run_east_glass(X_HOLD + 3, x_top - 1, y, 15, 2, &net_top)?;

        let ep_top = glow_riser_up(
            &mut b.0,
            &net_top,
            x_top,
            12,
            y,
            y_top_dst,
            Dir::South,
            Dir::South,
        )?;
        assert_eq!(ep_top.entry, (x_top, y, 15));
        assert_eq!(ep_top.exit, (x_top, y_top_dst, 15));

        let r_te = b.run_east_glass(x_top + 1, -7, y_top_dst, 15, 1, &net_top)?;
        let _ = b.run_north_glass(-7, y_top_dst, 14, 3, r_te, &net_top)?;
        b.finish_into_barrel_display(y_top_dst, &net_top)?;

        // --------------------------------------------------------------------
        // Bank B (BOTTOM 32 rows 32..63): live wdata[bit] from (-88, 2*bit, 1)
        // -> BarrelDisplay.data[32 + bit] at (-4, 63-2*bit, 3)
        // --------------------------------------------------------------------
        let net_bot = format!("bot_{bit}");
        let y_bot_dst = 2 * (31 - bit) as i32 + 1; // 63 down to 1 (odd)
        assert_eq!(disp_data[32 + bit], (-4, y_bot_dst, 3));

        // Diode-isolate Branch B onto z = 1 eastbound rail at X_IN + 3 (-87).
        b.on_glass((X_IN + 3, y, 1), &repeater("west"), None)?;

        if bit < 16 {
            // Bank B_UP (bit = 0..15): rises from y = 0..30 to y_bot_dst = 63..33
            // via glow_riser_up(x_bup, z=5, y -> y_bot_dst, South, South) [Z = 3..=8].
            let x_bup = -10 - 2 * bit as i32; // -10, -12, ..., -40 (pitch 2)
            let r_e = b.run_east_glass(X_IN + 4, -75, y, 1, 0, &net_bot)?;
            let r_s = b.run_south_glass(-75, y, 2, 8, r_e, &net_bot)?;
            b.run_east_glass(-74, x_bup - 1, y, 8, r_s, &net_bot)?;

            let ep_bot = glow_riser_up(
                &mut b.0,
                &net_bot,
                x_bup,
                5,
                y,
                y_bot_dst,
                Dir::South,
                Dir::South,
            )?;
            assert_eq!(ep_bot.entry, (x_bup, y, 8));
            assert_eq!(ep_bot.exit, (x_bup, y_bot_dst, 8));

            let r_be = b.run_east_glass(x_bup + 1, -7, y_bot_dst, 8, 1, &net_bot)?;
            let _ = b.run_north_glass(-7, y_bot_dst, 7, 3, r_be, &net_bot)?;
            b.finish_into_barrel_display(y_bot_dst, &net_bot)?;
        } else if bit == 16 {
            // Direct 1-block step down from y = 32 to y = 31 at x = -11 -> -10 along z = 1.
            b.run_east_glass(X_IN + 4, -13, y, 1, 0, &net_bot)?;
            b.on_glass((-12, y, 1), &repeater("west"), None)?;
            b.on_floor((-11, y, 1), DUST, Some(&net_bot))?;
            let r_de = b.run_east_glass(-10, -7, y_bot_dst, 1, 2, &net_bot)?;
            let _ = b.run_south_glass(-7, y_bot_dst, 2, 3, r_de, &net_bot)?;
            b.finish_into_barrel_display(y_bot_dst, &net_bot)?;
        } else {
            // Bank B_DN (bit = 17..31): drops 5, 9, ..., 61 via compact 2×2 solid spiral
            // at x_bdn = -14, -17, ..., -56 (pitch 3) inside Z = -4..=1.
            let k = (bit - 16) as i32; // 1..=15
            let x_bdn = -11 - 3 * k; // -14, -17, ..., -56
            let drop = y - y_bot_dst;
            b.run_east_glass(X_IN + 4, x_bdn + 1, y, 1, 0, &net_bot)?;
            b.build_falling_spiral_mod1(x_bdn, y, drop, &net_bot)?;
            let r_de = b.run_east_glass(x_bdn + 1, -7, y_bot_dst, 1, 1, &net_bot)?;
            let _ = b.run_south_glass(-7, y_bot_dst, 2, 3, r_de, &net_bot)?;
            b.finish_into_barrel_display(y_bot_dst, &net_bot)?;
        }
    }

    // 5. Route `col_addr[0..6]` straight east along z = 5 into BarrelDisplay.col_addr[0..6].
    for (bit, &yt) in COL_ADDR_Y.iter().enumerate() {
        assert_eq!(disp_col_addr[bit], (-7, yt, 5));
        let net_a = format!("ctrl_col_addr_{bit}");
        b.on_glass((X_IN + 1, yt, 5), &repeater("west"), None)?;
        b.run_east_glass(X_IN + 2, -9, yt, 5, 0, &net_a)?;
        b.on_glass((-8, yt, 5), &repeater("west"), None)?;
        let disp_net = format!("disp.addr_in_{bit}");
        b.replace_lever(disp_col_addr[bit], DUST, Some(&disp_net))?;
    }

    // 6. Route `we_hi` straight east along y = -3, z = 5 into BarrelDisplay.we at (-14, -3, 5).
    let net_wehi = "ctrl_we_hi";
    b.on_glass((X_IN + 1, -3, 5), &repeater("west"), None)?;
    b.run_east_glass(X_IN + 2, -16, -3, 5, 0, net_wehi)?;
    b.on_glass((-15, -3, 5), &repeater("west"), None)?;
    b.replace_lever(disp_we, DUST, Some("disp.we_in"))?;

    // 7. Route `we_lo` straight east along y = -15, z = 15 into hold.enable at (-83, -15, 15).
    let net_welo = "ctrl_we_lo";
    b.on_glass((X_IN + 1, -15, Z_HOLD + 6), &repeater("west"), None)?;
    b.run_east_glass(X_IN + 2, X_HOLD - 7, -15, Z_HOLD + 6, 0, net_welo)?;
    b.on_glass((X_HOLD - 6, -15, Z_HOLD + 6), &repeater("west"), None)?;
    b.replace_lever(hold_en, DUST, Some(net_welo))?;

    // 8. Route `clk` from (-90, -15, 12) to BOTH:
    //    (a) hold.clk at (-83, -15, 12) (straight east)
    //    (b) disp.clk at (-14, -3, 7) (north at x = -88 to z = 3, east to x = -24, south to
    //        z = 7, rise -15 -> -3 via glow_riser_up at (-24, 9), then east to (-14, -3, 7)).
    let net_clk = "ctrl_clk";
    b.on_glass((X_IN + 1, -15, Z_HOLD + 3), &repeater("west"), None)?;
    b.on_glass((X_IN + 2, -15, Z_HOLD + 3), DUST, Some(net_clk))?;

    // (a) Straight east into hold.clk at (-83, -15, 12).
    b.run_east_glass(X_IN + 3, X_HOLD - 7, -15, Z_HOLD + 3, 1, net_clk)?;
    b.on_glass((X_HOLD - 6, -15, Z_HOLD + 3), &repeater("west"), None)?;
    b.replace_lever(hold_clk, DUST, Some(net_clk))?;

    // (b) North at x = -88 to z = 3, east to x = -24, south to z = 6, glow_riser_up -> (-14, -3, 7).
    let r_cn = b.run_north_glass(X_IN + 2, -15, Z_HOLD + 2, 3, 1, net_clk)?;
    let r_ce = b.run_east_glass(X_IN + 3, -24, -15, 3, r_cn, net_clk)?;
    let _ = b.run_south_glass(-24, -15, 4, 6, r_ce, net_clk)?;

    let ep_clk = glow_riser_up(
        &mut b.0,
        net_clk,
        -24,
        9,
        -15,
        -3,
        Dir::North,
        Dir::North,
    )?;
    assert_eq!(ep_clk.entry, (-24, -15, 7));
    assert_eq!(ep_clk.exit, (-24, -3, 7));

    b.run_east_glass(-23, -16, -3, 7, 1, net_clk)?;
    b.on_glass((-15, -3, 7), &repeater("west"), None)?;
    b.replace_lever(disp_clk, DUST, Some("disp.clk_in"))?;

    Ok(b.0)
}
