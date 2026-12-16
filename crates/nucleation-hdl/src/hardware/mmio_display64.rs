//! Procedural 2-word MMIO wrapper [`Tile`] around [`ShiftDisplay::new(64, 64)`]
//! (128 × 128 = 16,384 redstone lamps) for a 32-bit RV32IM CPU.
//!
//! ## 2-Word MMIO Protocol
//! - `wdata[32]` at `(X_IN, 2 * bit, 0)` (`y = 0, 2, ..., 62`): 32-bit CPU write data bus.
//! - `we_lo[1]`  at `(X_IN, 0, 4)` (MMIO `0x100`): on rising `clk`, latches `wdata[31:0]`
//!   into the internal 32-bit [`Memory`] holding register (top 32 display rows `0..31`,
//!   bit 0 = topmost row 0) without shifting `ShiftDisplay`.
//! - `we_hi[1]`  at `(X_IN, 0, 6)` (MMIO `0x104`): presents the held top 32 rows on
//!   `ShiftDisplay.data[0..32]` (`y = 126..64`) and live `wdata[31:0]` on
//!   `ShiftDisplay.data[32..64]` (`y = 62..0`), and pulses `ShiftDisplay(64, 64).clk`
//!   through a glitch-free De Morgan `(we_hi & clk)` gate.
//! - `clk[1]`    at `(X_IN, 0, 8)`: shared CPU clock.
//!
//! ## Compact Vertical-Tower Routing
//! - `ShiftDisplay(64, 64)` sits at `(0, 0, 0)` so [`ShiftDisplay::pixel`] indexes the
//!   unobstructed 128 × 128 lamp face at `z = 8` directly.
//! - All 32→64 fanout and vertical bit-reversal (`wdata[bit]` at `y = 2*bit` →
//!   `ShiftDisplay.data[row]` at `y = 2*(63 - row)`) uses compact vertical towers:
//!   - **Bank T** (top rows `0..31`, `hold_reg.q0[0..32]` rising `+2..+126`): 32
//!     [`VerticalBus::rising`] glass towers at 2-block X pitch (`z ∈ -26..-20`).
//!   - **Bank B_UP** (bottom rows `32..47`, live `wdata[0..16]` rising `+2..+62`): 16
//!     [`VerticalBus::rising`] glass towers at 2-block X pitch (`z ∈ -14..-8`).
//!   - **Bank B_DN** (bottom rows `48..63`, live `wdata[16..32]` falling `-2..-62`): 16
//!     compact 2×2 solid descending spirals at 3-block X pitch (`z ∈ -14..-11`).
//! - Total Z depth is only 41 blocks (`z = -28..12`) with zero horizontal or diagonal
//!   dust crosstalk.
//! - **Vanilla `DiodeBlock.shouldPrioritize` rule:** every `ShiftDisplay` data input at
//!   `(-1, y, 0)` is driven as `DUST` fed by a `repeater("west")` at `(-2, y, 0)` (never a
//!   repeater directly abutting `(0, y, 0)`), preserving exact lever priority semantics so
//!   `col 1` (`VeryHigh`) always evaluates before `col 0` (`High`) on `1 → 0 → 1` gaps.

use crate::{
    components::Component,
    hardware::{Hardware, Memory, Point, ShiftDisplay, Tile, VerticalBus},
    pla::{repeater, DUST, LEVER_OFF},
    HdlError,
};

const GLASS: &str = "minecraft:glass";
const FLOOR: &str = "minecraft:light_gray_concrete";
const SOLID: &str = "minecraft:orange_concrete";

/// X coordinate of all CPU-facing wrapper input pins (`wdata[32]`, `we_lo`, `we_hi`, `clk`).
pub const X_IN: i32 = -126;
const X_HOLD: i32 = -110;
const Z_HOLD: i32 = -24;

/// Procedural 64×64 MMIO display wrapper around [`ShiftDisplay::new(64, 64)`].
#[derive(Debug, Clone, Copy, Default)]
pub struct MmioDisplay64;

impl MmioDisplay64 {
    /// Create a 64×64 MMIO display wrapper generator.
    pub fn new() -> Self {
        Self
    }

    /// Build a structural [`Hardware`] wrapper around the procedural [`Tile`].
    #[allow(dead_code)]
    pub fn build(self) -> Result<Hardware, HdlError> {
        let mut c = Component::new("mmio_display64")?;
        let clk = c.input("clk", 1)?[0];
        let we_lo = c.input("we_lo", 1)?[0];
        let we_hi = c.input("we_hi", 1)?[0];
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

        // Structural 64-column shift register advancing when we_hi = 1.
        let mut prev_col: Vec<_> = hold.into_iter().chain(wdata.into_iter()).collect();
        for col in 0..64 {
            let q = c.state(&format!("column{col}"), clk, &[false; 64])?;
            let mut next_q = Vec::with_capacity(64);
            for row in 0..64 {
                next_q.push(c.lut(
                    &format!("shift_mux_{col}_{row}"),
                    [we_hi, prev_col[row], q[row]],
                    |[we, d, cur]| if we { d } else { cur },
                )?);
            }
            c.next(&q, &next_q)?;
            let dark: Vec<_> = q
                .iter()
                .enumerate()
                .map(|(row, &b)| c.lut(&format!("dark_inv_{col}_{row}"), [b], |[v]| !v))
                .collect::<Result<Vec<_>, _>>()?;
            c.output(&format!("dark{col}"), &dark)?;
            prev_col = q;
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
                "mmio_display64 collision at {p:?}: {prev} vs {s}"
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

    /// Place a child tile and assign `net` to every unlabeled dust block inside it
    /// (used for single-bit `VerticalBus::rising` towers so crosstalk DRC covers all dust).
    fn place_labeled(
        &mut self,
        instance: &str,
        child: &Tile,
        offset: Point,
        net: &str,
    ) -> Result<(), HdlError> {
        self.0.place(instance, child, offset)?;
        for (&(x, y, z), state) in &child.build.cells {
            if state.starts_with("minecraft:redstone_wire") {
                let wp = (x + offset.0, y + offset.1, z + offset.2);
                self.0.build.labels.entry(wp).or_insert_with(|| net.to_owned());
            }
        }
        Ok(())
    }

    /// Route a horizontal `+X` segment on glass at `(y, z)` from `x_start` to `x_end` (inclusive),
    /// starting with `run_in` dust steps since the last repeater and refreshing every 12 blocks
    /// (never placing a repeater on `x_end` so corner turns stay dust).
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
    /// refreshing with `repeater("north")` every 12 blocks (never on `z_end`).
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

    /// Route a horizontal `-Z` segment on glass at `(x, y)` from `z_start` down to `z_end` (inclusive),
    /// refreshing with `repeater("south")` every 12 blocks (never on `z_end`).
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

    /// Route the final 4 blocks into `ShiftDisplay.data` at `(-1, y_dst, 0)`:
    /// `(-4, y_dst, 0)` dust -> `(-3, y_dst, 0)` dust -> `(-2, y_dst, 0)` repeater("west")
    /// -> `(-1, y_dst, 0)` DUST (replacing ShiftDisplay's lever, preserving vanilla
    /// `DiodeBlock.shouldPrioritize` priority on col-0!).
    fn finish_into_display(&mut self, y_dst: i32, net: &str) -> Result<(), HdlError> {
        self.on_glass((-4, y_dst, 0), DUST, Some(net))?;
        self.on_glass((-3, y_dst, 0), DUST, Some(net))?;
        self.on_glass((-2, y_dst, 0), &repeater("west"), None)?;
        self.replace_lever((-1, y_dst, 0), DUST, Some(net))
    }

    /// Build a compact 2×2 solid descending spiral for drop `d ∈ {2, 6, 10, ..., 62}`
    /// (all `2 mod 4`) at `(x0, y_top, z0 = -12)`, occupying `x ∈ {x0, x0+1}`,
    /// `z ∈ {-14..-11}`. Enters at `(x0, y_top, -15)` from the north `z = -16` rail
    /// and exits at `(x0 + 1, y_top - d, -10)` heading south to the `z = -6` rail.
    fn build_falling_spiral(
        &mut self,
        x0: i32,
        y_top: i32,
        drop: i32,
        net: &str,
    ) -> Result<(), HdlError> {
        debug_assert!(drop >= 2 && drop % 4 == 2);
        const Z0: i32 = -12;
        const CORNERS: [(i32, i32); 4] = [(0, 0), (1, 0), (1, 1), (0, 1)];

        // Entry from z = -16 rail -> (-15 dust) -> (-14 dust) -> (-13 repeater("north")) -> corner 0 (-12)
        self.on_glass((x0, y_top, -15), DUST, Some(net))?;
        self.on_floor((x0, y_top, -14), DUST, Some(net))?;
        self.on_floor((x0, y_top, -13), &repeater("north"), None)?;

        let mut s = 0i32;
        while s <= drop {
            let (dx, dz) = CORNERS[(s % 4) as usize];
            let y = y_top - s;
            self.on_floor((x0 + dx, y, Z0 + dz), DUST, Some(net))?;

            // Every 8 steps (2 full turns, back on corner 0), detour north with a refresh
            // repeater and step down TWO levels (`y -> y-1 -> y-2`) before re-entering at
            // `(x0 + 1, y - 2, -12)` (Δy = 2 below `(x0, y, -12)` -> zero self-loop backfeed!),
            // then resume on corner 2 at `s + 2` (`y - 2`).
            if s > 0 && s % 8 == 0 && s + 2 <= drop {
                self.on_floor((x0, y, -13), &repeater("south"), None)?;
                self.on_floor((x0, y, -14), DUST, Some(net))?;
                self.on_floor((x0 + 1, y - 1, -14), DUST, Some(net))?;
                self.on_floor((x0 + 1, y - 2, -13), DUST, Some(net))?;
                self.on_floor((x0 + 1, y - 2, -12), DUST, Some(net))?;
                s += 2;
            } else {
                s += 1;
            }
        }

        // Because `drop % 4 == 2`, every bit lands cleanly on south-east corner (x0 + 1, y_bot, -11).
        let y_bot = y_top - drop;
        self.on_glass((x0 + 1, y_bot, -10), &repeater("north"), None)?;
        self.run_south_glass(x0 + 1, y_bot, -9, -6, 0, net)?;
        Ok(())
    }

    /// Descend 15 blocks north along `-Z` at fixed `x`, from `(x, 0, z_start)` down to
    /// `(x, -15, z_start - 17)` with a flat repeater landing at `y = -8`.
    /// Returns the final `(z_end, run)` at `y = -15`.
    fn descend_15_north(
        &mut self,
        x: i32,
        z_start: i32,
        net: &str,
    ) -> Result<(i32, i32), HdlError> {
        let mut z = z_start;
        // Steps 1..=8: descend y = -1 .. -8
        for k in 1..=8i32 {
            z -= 1;
            self.on_floor((x, -k, z), DUST, Some(net))?;
        }
        // Flat repeater landing at y = -8
        z -= 1;
        self.on_floor((x, -8, z), &repeater("south"), None)?;
        z -= 1;
        self.on_floor((x, -8, z), DUST, Some(net))?;
        // Steps 9..=15: descend y = -9 .. -15
        for k in 9..=15i32 {
            z -= 1;
            self.on_floor((x, -k, z), DUST, Some(net))?;
        }
        Ok((z, 8))
    }
}

fn generate() -> Result<Tile, HdlError> {
    let disp_tile = ShiftDisplay::new(64, 64).build()?.tile()?;
    let hold_tile = Memory::register()
        .word_width(32)
        .parallel_outputs()
        .build()?
        .tile()?;

    let mut b = Builder(Tile::default());

    // 1. Place ShiftDisplay(64, 64) at (0, 0, 0) so ShiftDisplay::pixel(col, row) matches directly.
    b.0.place("disp", &disp_tile, (0, 0, 0))?;
    for col in 0..64 {
        let key = format!("dark{col}");
        let pts = b.0.outputs.remove(&format!("disp.{key}")).unwrap();
        b.0.outputs.insert(key, pts);
    }
    let disp_data = b.0.inputs.remove("disp.data").unwrap();
    let disp_clk = b.0.inputs.remove("disp.clk").unwrap()[0];
    assert_eq!(disp_data.len(), 64);
    assert_eq!(disp_clk, (130, 0, 7));

    // 2. Place 32-bit holding register (Memory::register) at (X_HOLD, 0, Z_HOLD).
    b.0.place("hold", &hold_tile, (X_HOLD, 0, Z_HOLD))?;
    let hold_data = b.0.inputs.remove("hold.data").unwrap();
    let hold_clk = b.0.inputs.remove("hold.clk").unwrap()[0];
    let hold_en = b.0.inputs.remove("hold.enable").unwrap()[0];
    let hold_q0 = b.0.outputs.remove("hold.q0").unwrap();
    assert_eq!(hold_data.len(), 32);
    assert_eq!(hold_q0.len(), 32);
    assert_eq!(hold_clk, (X_HOLD - 5, -15, Z_HOLD + 3));
    assert_eq!(hold_en, (X_HOLD - 5, -15, Z_HOLD + 6));

    // 3. Expose CPU wrapper input pins at X_IN = -126.
    let mut wdata_pins = Vec::with_capacity(32);
    for bit in 0..32usize {
        let y = 2 * bit as i32;
        let p = (X_IN, y, 0);
        b.on_glass(p, LEVER_OFF, None)?;
        wdata_pins.push(p);
    }
    let we_lo_pin = (X_IN, 0, 4);
    let we_hi_pin = (X_IN, 0, 6);
    let clk_pin = (X_IN, 0, 8);
    b.on_glass(we_lo_pin, LEVER_OFF, None)?;
    b.on_glass(we_hi_pin, LEVER_OFF, None)?;
    b.on_glass(clk_pin, LEVER_OFF, None)?;
    b.0.inputs.insert("wdata".into(), wdata_pins);
    b.0.inputs.insert("we_lo".into(), vec![we_lo_pin]);
    b.0.inputs.insert("we_hi".into(), vec![we_hi_pin]);
    b.0.inputs.insert("clk".into(), vec![clk_pin]);

    // 4. Route wdata[0..32] (at y = 2*bit, z = 0):
    //    - Shared north spine at x = -124 (X_IN + 2) feeds BOTH:
    //      * Branch B (live bottom rows 32..63) tapping east at z = -16
    //      * Branch A (holding register data[0..32]) tapping east at z = -24
    for bit in 0..32usize {
        let y = 2 * bit as i32;
        let net_w = format!("wdata_{bit}");
        // Isolate wdata lever with repeater at X_IN + 1 -> tee dust at X_IN + 2 (-124)
        b.on_glass((X_IN + 1, y, 0), &repeater("west"), None)?;
        b.on_glass((X_IN + 2, y, 0), DUST, Some(&net_w))?;

        // North along x = -124 from z = -1 down to z = -24 (refresh at z = -12 and z = -19)
        let r = b.run_north_glass(X_IN + 2, y, -1, -16, 1, &net_w)?;
        // Refresh cleanly past the z = -16 tee before continuing to z = -24
        b.on_glass((X_IN + 2, y, -17), DUST, Some(&net_w))?;
        b.on_glass((X_IN + 2, y, -18), &repeater("south"), None)?;
        let r2 = b.run_north_glass(X_IN + 2, y, -19, Z_HOLD, 0, &net_w)?;
        let _ = (r, r2);

        // East into hold_reg.data[bit] at (X_HOLD - 5, y, Z_HOLD) = (-115, y, -24)
        b.run_east_glass(X_IN + 3, X_HOLD - 7, y, Z_HOLD, 6, &net_w)?;
        b.on_glass((X_HOLD - 6, y, Z_HOLD), &repeater("west"), None)?;
        b.replace_lever(hold_data[bit], DUST, Some(&net_w))?;

        // --------------------------------------------------------------------
        // Bank T (TOP 32 rows 0..31): hold_reg.q0[bit] at (-110, 2*bit, -19)
        // -> VerticalBus::rising(1, 126 - 4*bit) at (x_top, 2*bit, -24)
        // -> ShiftDisplay.data[bit] at (-1, 126 - 2*bit, 0)
        // --------------------------------------------------------------------
        let net_top = format!("top_{bit}");
        let x_top = -12 - 2 * bit as i32;
        let y_top_dst = 2 * (63 - bit) as i32; // 126 down to 64
        let rise_top = (y_top_dst - y) as usize;
        assert_eq!(disp_data[bit], (-1, y_top_dst, 0));

        // Label hold_reg's own output dust cell with net_top so DRC recognizes it as same net.
        b.label_dust(hold_q0[bit], &net_top);
        b.on_glass((X_HOLD + 1, y, Z_HOLD + 5), &repeater("west"), None)?;
        b.on_glass((X_HOLD + 2, y, Z_HOLD + 5), DUST, Some(&net_top))?;
        let r_tn = b.run_north_glass(X_HOLD + 2, y, Z_HOLD + 4, -28, 1, &net_top)?;
        // East along z = -28 from X_HOLD + 3 (-107) to x_top
        b.on_glass((X_HOLD + 3, y, -28), &repeater("west"), None)?;
        let _ = (r_tn, b.run_east_glass(X_HOLD + 4, x_top, y, -28, 0, &net_top)?);
        b.on_glass((x_top, y, -27), DUST, Some(&net_top))?;

        let riser_top = VerticalBus::rising(1, rise_top)?.tile()?;
        let t_in = riser_top.inputs["d"][0];
        let t_out = riser_top.outputs["q"][0];
        let t_off = (x_top, y, -24);
        b.place_labeled(&format!("rise_top_{bit}"), &riser_top, t_off, &net_top)?;
        b.0.inputs.remove(&format!("rise_top_{bit}.d"));
        b.0.outputs.remove(&format!("rise_top_{bit}.q"));
        // Replace VerticalBus input lever with repeater("north") per VerticalBus spec.
        b.replace_lever(
            (t_in.0 + t_off.0, t_in.1 + t_off.1, t_in.2 + t_off.2),
            &repeater("north"),
            None,
        )?;
        // Take output northward with repeater("south") at z = -27 -> dust at z = -28.
        let out_p = (t_out.0 + t_off.0, t_out.1 + t_off.1, t_out.2 + t_off.2);
        assert_eq!(out_p, (x_top, y_top_dst, -26));
        b.on_glass((x_top, y_top_dst, -27), &repeater("south"), None)?;
        b.on_glass((x_top, y_top_dst, -28), DUST, Some(&net_top))?;
        let r_te = b.run_east_glass(x_top + 1, -5, y_top_dst, -28, 1, &net_top)?;
        b.run_south_glass(-5, y_top_dst, -27, 0, r_te, &net_top)?;
        b.finish_into_display(y_top_dst, &net_top)?;

        // --------------------------------------------------------------------
        // Bank B (BOTTOM 32 rows 32..63): live wdata[bit] from (-124, 2*bit, -16)
        // -> ShiftDisplay.data[32 + bit] at (-1, 62 - 2*bit, 0)
        // --------------------------------------------------------------------
        let net_bot = format!("bot_{bit}");
        let y_bot_dst = 2 * (31 - bit) as i32; // 62 down to 0
        assert_eq!(disp_data[32 + bit], (-1, y_bot_dst, 0));

        // Diode-isolate Branch B onto z = -16 eastbound rail at X_IN + 3 (-123)
        b.on_glass((X_IN + 3, y, -16), &repeater("west"), None)?;

        if bit < 16 {
            // Bank B_UP: bit 0..15 rises from y = 2*bit (0..30) to y_bot_dst (62..32)
            let x_bup = -12 - 2 * bit as i32;
            let rise_bot = (y_bot_dst - y) as usize;
            b.run_east_glass(X_IN + 4, x_bup, y, -16, 0, &net_bot)?;
            b.on_glass((x_bup, y, -15), DUST, Some(&net_bot))?;

            let riser_bot = VerticalBus::rising(1, rise_bot)?.tile()?;
            let b_in = riser_bot.inputs["d"][0];
            let b_out = riser_bot.outputs["q"][0];
            let b_off = (x_bup, y, -12);
            b.place_labeled(&format!("rise_bot_{bit}"), &riser_bot, b_off, &net_bot)?;
            b.0.inputs.remove(&format!("rise_bot_{bit}.d"));
            b.0.outputs.remove(&format!("rise_bot_{bit}.q"));
            b.replace_lever(
                (b_in.0 + b_off.0, b_in.1 + b_off.1, b_in.2 + b_off.2),
                &repeater("north"),
                None,
            )?;
            let out_p = (b_out.0 + b_off.0, b_out.1 + b_off.1, b_out.2 + b_off.2);
            assert_eq!(out_p, (x_bup, y_bot_dst, -14));
            b.on_glass((x_bup, y_bot_dst, -15), &repeater("south"), None)?;
            b.on_glass((x_bup, y_bot_dst, -16), DUST, Some(&net_bot))?;
            let r_be = b.run_east_glass(x_bup + 1, -5, y_bot_dst, -16, 1, &net_bot)?;
            b.run_south_glass(-5, y_bot_dst, -15, 0, r_be, &net_bot)?;
            b.finish_into_display(y_bot_dst, &net_bot)?;
        } else {
            // Bank B_DN: bit 16..31 falls from y = 2*bit (32..62) to y_bot_dst (30..0)
            let k = (bit - 16) as i32;
            let x_bdn = -50 - 3 * k; // -50, -53, ..., -95 (3-block X pitch -> air column between towers)
            let drop = y - y_bot_dst;
            b.run_east_glass(X_IN + 4, x_bdn, y, -16, 0, &net_bot)?;
            b.build_falling_spiral(x_bdn, y, drop, &net_bot)?;
            // Exit east along z = -6 from (x_bdn + 2) to -5 (refresh at x_bdn + 2 for clean start)
            b.on_glass((x_bdn + 2, y_bot_dst, -6), &repeater("west"), None)?;
            let r_de = b.run_east_glass(x_bdn + 3, -5, y_bot_dst, -6, 0, &net_bot)?;
            b.run_south_glass(-5, y_bot_dst, -5, 0, r_de, &net_bot)?;
            b.finish_into_display(y_bot_dst, &net_bot)?;
        }
    }

    // ------------------------------------------------------------------------
    // 5. Control routing:
    //    (a) we_lo -> hold_reg.enable at (-115, -15, -18)
    //    (b) clk   -> hold_reg.clk    at (-115, -15, -21)
    //    (c) (we_hi & clk) glitch-free De Morgan AND -> ShiftDisplay.clk at (130, 0, 7)
    // ------------------------------------------------------------------------

    // (a) we_lo: (-126, 0, 4) -> (-125, 0, 4) rep -> (-124..-122, 0, 4) -> descend 15 north at x = -122
    let net_welo = "ctrl_we_lo";
    b.on_glass((X_IN + 1, 0, 4), &repeater("west"), None)?;
    b.on_glass((X_IN + 2, 0, 4), DUST, Some(net_welo))?;
    b.on_glass((X_IN + 3, 0, 4), DUST, Some(net_welo))?;
    b.on_floor((X_IN + 4, 0, 4), DUST, Some(net_welo))?;
    let (z_welo, r_welo) = b.descend_15_north(X_IN + 4, 4, net_welo)?; // ends at (-122, -15, -13)
    // Continue north along x = -122 at y = -15 from z_welo - 1 down to z = -18 (hold_en.2) inclusive!
    let mut r_w = r_welo;
    for z in (hold_en.2..=z_welo - 1).rev() {
        if r_w >= 12 && z > hold_en.2 {
            b.on_floor((X_IN + 4, -15, z), &repeater("south"), None)?;
            r_w = 0;
        } else {
            b.on_floor((X_IN + 4, -15, z), DUST, Some(net_welo))?;
            r_w += 1;
        }
    }
    // East along z = -18 at y = -15 into hold_reg.enable at (-115, -15, -18)
    for x in (X_IN + 5)..=(hold_en.0 - 2) {
        if r_w >= 12 && x < hold_en.0 - 2 {
            b.on_floor((x, -15, hold_en.2), &repeater("west"), None)?;
            r_w = 0;
        } else {
            b.on_floor((x, -15, hold_en.2), DUST, Some(net_welo))?;
            r_w += 1;
        }
    }
    b.on_floor((hold_en.0 - 1, -15, hold_en.2), &repeater("west"), None)?;
    b.replace_lever(hold_en, DUST, Some(net_welo))?;

    // (b) clk fanout: (-126, 0, 8) -> (-125, 0, 8) rep -> (-124, 0, 8) dust tee:
    //     * East into De Morgan AND gate
    //     * South-west to x = -128 -> descend 15 north at x = -128 -> east at y = -15, z = -21 into hold_reg.clk
    let net_clk = "ctrl_clk";
    b.on_glass((X_IN + 1, 0, 8), &repeater("west"), None)?;
    b.on_floor((X_IN + 2, 0, 8), DUST, Some(net_clk))?;
    // Detour south to z = 10, west to x = -128 (2 blocks west of X_IN, 100% clear of all levers)
    b.on_floor((X_IN + 2, 0, 9), DUST, Some(net_clk))?;
    b.on_floor((X_IN + 2, 0, 10), DUST, Some(net_clk))?;
    for x in (X_IN - 2..=X_IN + 1).rev() {
        b.on_floor((x, 0, 10), DUST, Some(net_clk))?;
    }
    b.on_floor((X_IN - 2, 0, 9), &repeater("south"), None)?;
    b.on_floor((X_IN - 2, 0, 8), DUST, Some(net_clk))?;
    let (z_clk, mut r_c) = b.descend_15_north(X_IN - 2, 8, net_clk)?; // ends at (-128, -15, -9)
    for z in (hold_clk.2..=z_clk - 1).rev() {
        if r_c >= 12 && z > hold_clk.2 {
            b.on_floor((X_IN - 2, -15, z), &repeater("south"), None)?;
            r_c = 0;
        } else {
            b.on_floor((X_IN - 2, -15, z), DUST, Some(net_clk))?;
            r_c += 1;
        }
    }
    // East along z = -21 at y = -15 from x = -127 to hold_clk.0 - 1 (-116)
    for x in (X_IN - 1)..=(hold_clk.0 - 2) {
        if r_c >= 12 && x < hold_clk.0 - 2 {
            b.on_floor((x, -15, hold_clk.2), &repeater("west"), None)?;
            r_c = 0;
        } else {
            b.on_floor((x, -15, hold_clk.2), DUST, Some(net_clk))?;
            r_c += 1;
        }
    }
    b.on_floor((hold_clk.0 - 1, -15, hold_clk.2), &repeater("west"), None)?;
    // Replace hold_reg's clk lever with DUST so both pulse-generator branches receive power.
    b.replace_lever(hold_clk, DUST, Some(net_clk))?;

    // (c) Glitch-free De Morgan AND gate: clk_gated = we_hi & clk at y = 0, z = 6..8, x = -125..-117
    let net_wehi = "ctrl_we_hi";
    let net_nor = "ctrl_and_nor";
    let net_gated = "ctrl_clk_gated";
    b.on_glass((X_IN + 1, 0, 6), &repeater("west"), None)?;
    b.on_floor((X_IN + 2, 0, 6), DUST, Some(net_wehi))?;
    // Matched input repeaters into solid inverter bases at X_IN + 4 (-122)
    b.on_floor((X_IN + 3, 0, 6), &repeater("west"), None)?;
    b.on_floor((X_IN + 3, 0, 8), &repeater("west"), None)?;
    b.put((X_IN + 4, 0, 6), SOLID)?;
    b.put((X_IN + 4, 0, 8), SOLID)?;
    b.put(
        (X_IN + 5, 0, 6),
        "minecraft:redstone_wall_torch[facing=east,lit=true]",
    )?;
    b.put(
        (X_IN + 5, 0, 8),
        "minecraft:redstone_wall_torch[facing=east,lit=true]",
    )?;
    // Wire-OR (~we_hi | ~clk) at X_IN + 6 (-120), z = 6..=8
    for z in 6..=8 {
        b.on_floor((X_IN + 6, 0, z), DUST, Some(net_nor))?;
    }
    // Output inverter: repeater -> solid block -> wall torch (= we_hi & clk) at X_IN + 9 (-117, 0, 7)
    b.on_floor(
        (X_IN + 7, 0, 7),
        "minecraft:repeater[facing=west,delay=1,locked=false,powered=true]",
        None,
    )?;
    b.put((X_IN + 8, 0, 7), SOLID)?;
    b.put(
        (X_IN + 9, 0, 7),
        "minecraft:redstone_wall_torch[facing=east,lit=false]",
    )?;

    // Descend 4 blocks from (X_IN + 10, 0, 7) to (X_IN + 14, -4, 7)
    for k in 0..=4i32 {
        b.on_floor((X_IN + 10 + k, -k, 7), DUST, Some(net_gated))?;
    }
    let mut gx = X_IN + 14;
    let mut grun = 5i32;

    // Run east underneath ShiftDisplay(64, 64) at y = -4, z = 7 to x = 128 (2 blocks west of climb x = 130)
    while gx < 128 {
        gx += 1;
        if grun >= 12 && gx < 128 {
            b.on_floor((gx, -4, 7), &repeater("west"), None)?;
            grun = 0;
        } else {
            b.on_floor((gx, -4, 7), DUST, Some(net_gated))?;
            grun += 1;
        }
    }
    // Turn south at x = 128, y = -4 from z = 8 to z = 12
    for z in 8..=12 {
        if grun >= 12 && z < 12 {
            b.on_floor((128, -4, z), &repeater("north"), None)?;
            grun = 0;
        } else {
            b.on_floor((128, -4, z), DUST, Some(net_gated))?;
            grun += 1;
        }
    }
    // Refresh repeater at (129, -4, 12) -> dust at (130, -4, 12) with power 15
    b.on_floor((129, -4, 12), &repeater("west"), None)?;
    b.on_floor((130, -4, 12), DUST, Some(net_gated))?;
    // Climb 4 blocks north along -Z at x = 130 (east of 128x128 lamp face, 100% unobstructed)
    for k in 1..=4i32 {
        b.on_floor((130, -4 + k, 12 - k), DUST, Some(net_gated))?;
    }
    b.replace_lever(disp_clk, &repeater("south"), None)?;

    Ok(b.0)
}
