//! Ultra-thin IRIS-B-inspired barrel-isolated locked-repeater random-access pixel display.
//!
//! [`BarrelDisplay`] implements a parametric `cols × rows` (`2..=64` columns and `2..=64`
//! rows) random-access monochrome framebuffer with an unobstructed `(2 * cols) × (2 * rows)`
//! front face of `minecraft:redstone_lamp` blocks (2 × 2 lamps per logical pixel) facing `+Z`.
//!
//! ## Architecture (`Z = 0..=15`, 16 blocks total Z depth)
//! Unlike [`crate::ShiftDisplay`] (shift-only) and [`crate::MmioDisplay64`] (41 blocks deep),
//! `BarrelDisplay` writes **any single column `col_addr`** in one clock pulse while leaving
//! every other column locked and undisturbed — all within a **16-block Z envelope** including
//! the binary column address decoder and rising-edge `(we & clk)` pulse generator:
//!
//! - **`Z = 0..=2` (Vertical Column Lock Towers):** 1-block-wide vertical redstone torch
//!   towers at odd X (`x = 2 * col + 1`, 2-block X pitch, zero horizontal crosstalk) carry the
//!   selected column's unlock pulse vertically across all rows (`0..rows`), synchronizing every
//!   pair of rows via alternating wall-torch (`y % 4 == 0`) and dust (`y % 4 == 2`) taps.
//! - **`Z = 3` (Barrel-Isolated Data/Lock Crossing):** Empty `minecraft:barrel` blocks at
//!   even `Y = y` isolate the horizontal `data_bar[row]` bus running along `Y = y + 1`
//!   (`DUST` at even X, `repeater("west")` at odd X) from the perpendicular `lock[col]`
//!   signals passing underneath at `Y = y`, with zero crosstalk and full SS = 15 at every
//!   column.
//! - **`Z = 4..=10` (Paired Locked-Repeater Pixel Latches):** Each 4-wide column pair
//!   `(2k, 2k + 1)` houses two independent side-locked repeater D-latches (`z = 5` for even
//!   columns, `z = 10` for odd columns) using `minecraft:barrel` conductor blocks so adjacent
//!   columns and rows never bleed.
//! - **`Z = 11..=15` (Staggered 2 × 2 Lamp Drivers & Unobstructed Lamp Face):** Staggered
//!   1-to-2 fanout (`z = 11` odd, `z = 12` even) feeds `minecraft:target` (even) and
//!   `minecraft:barrel` (odd) torch holders at `z = 13`, driving dual wall torches + solid
//!   upper posts at `z = 14` so all four lamps of pixel `(col, row)` at `z = 15` are weakly
//!   powered with zero bleed into neighboring pixels.
//! - **`Y < 0, Z = 0..=7` (Vertical-Stack Wired-OR NOR Column Decoder + Pulse Generator):**
//!   Stacks `2 * addr_bits + 1` horizontal address/strobe rails vertically beneath `y = 0`
//!   with 1-wide rising glass collectors per column and a glitch-free De Morgan `(we & clk)`
//!   subtracting edge detector, staying completely inside the `Z = 0..=15` envelope.
//!
//! ## Ports
//! - `col_addr[addr_bits]`: Binary column address (`0..cols`), LSB first, where
//!   `addr_bits = (cols - 1).checked_ilog2().map_or(1, |k| k + 1)`.
//! - `data[rows]`: Column pixel data, bit `0` = top row (`row = 0`), matching
//!   [`crate::ShiftDisplay`].
//! - `we[1]`: Active-high write enable (`0` inhibits writes on all clock edges).
//! - `clk[1]`: Rising-edge write clock.
//! - `dark0[rows]` .. `dark{cols-1}[rows]`: Active-high blanking dust taps (`!pixel`), bit `0`
//!   = top row (`row = 0`). Use [`Self::pixel`] for the four lamp coordinates of pixel
//!   `(col, row)`.

use crate::{
    components::Component,
    hardware::{Hardware, Point, Tile},
    pla::{repeater, DUST, LEVER_OFF, TORCH},
    HdlError,
};

const GLASS: &str = "minecraft:glass";
const SOLID: &str = "minecraft:gray_concrete";
const BARREL: &str = "minecraft:barrel[facing=up,open=false]";
const TARGET: &str = "minecraft:target[power=0]";
const LAMP: &str = "minecraft:redstone_lamp[lit=false]";
const TORCH_OFF: &str = "minecraft:redstone_torch[lit=false]";
const WALL_TORCH_SOUTH: &str = "minecraft:redstone_wall_torch[facing=south,lit=true]";
const WALL_TORCH_SOUTH_OFF: &str = "minecraft:redstone_wall_torch[facing=south,lit=false]";
const WALL_TORCH_EAST: &str = "minecraft:redstone_wall_torch[facing=east,lit=true]";
const SUBTRACT_WEST: &str = "minecraft:comparator[facing=west,mode=subtract,powered=false]";

fn rep_on(input_from: &str) -> String {
    format!("minecraft:repeater[facing={input_from},delay=1,locked=false,powered=true]")
}

fn rep_locked_on(input_from: &str) -> String {
    format!("minecraft:repeater[facing={input_from},delay=1,locked=true,powered=true]")
}

/// Z coordinate of the unobstructed front lamp face (`+Z`).
pub const FACE_Z: i32 = 15;

/// Parametric barrel-isolated locked-repeater random-access monochrome display facing `+Z`.
///
/// Each logical pixel `(col, row)` occupies a 2 × 2 square of `minecraft:redstone_lamp`
/// blocks at `z = FACE_Z` (`15`). On a rising edge of `clk` when `we = 1`, column `col_addr`
/// unlocks and latches `data[0..rows]` while every other column remains locked and unchanged.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BarrelDisplay {
    cols: usize,
    rows: usize,
}

impl BarrelDisplay {
    /// Create a random-access display of `cols` columns by `rows` rows.
    ///
    /// Both `cols` and `rows` must be in `2..=64`.
    pub fn new(cols: usize, rows: usize) -> Self {
        Self { cols, rows }
    }

    /// Number of logical pixel columns.
    pub fn cols(self) -> usize {
        self.cols
    }

    /// Number of logical pixel rows.
    pub fn rows(self) -> usize {
        self.rows
    }

    /// Bit width of the `col_addr` binary column address input (`1..=6`).
    pub fn addr_bits(self) -> usize {
        if self.cols <= 2 {
            1
        } else {
            ((self.cols - 1).ilog2() + 1) as usize
        }
    }

    fn valid(self) -> bool {
        (2..=64).contains(&self.cols) && (2..=64).contains(&self.rows)
    }

    /// The four physical `minecraft:redstone_lamp` coordinates of pixel `(col, row)` in
    /// reading order (`[top_left, top_right, bottom_left, bottom_right]`), where `row = 0`
    /// is the top row and `col = 0` is the leftmost column.
    ///
    /// Returns `None` if the display dimensions or pixel indices are out of range.
    pub fn pixel(self, col: usize, row: usize) -> Option<[Point; 4]> {
        if !self.valid() || col >= self.cols || row >= self.rows {
            return None;
        }
        let x = 2 * col as i32;
        let y_top = 2 * (self.rows - row) as i32 - 1;
        Some([
            (x, y_top, FACE_Z),
            (x + 1, y_top, FACE_Z),
            (x, y_top - 1, FACE_Z),
            (x + 1, y_top - 1, FACE_Z),
        ])
    }

    /// Build a structural [`Hardware`] wrapper pairing a checked [`Component`] netlist with
    /// the procedural 16-block-deep [`Tile`] generator.
    pub fn build(self) -> Result<Hardware, HdlError> {
        if !self.valid() {
            return Err(HdlError::Unsupported(
                "barrel display needs 2..=64 columns and 2..=64 rows".into(),
            ));
        }
        let addr_bits = self.addr_bits();
        let mut c = Component::new("barrel_display")?;
        let clk = c.input("clk", 1)?[0];
        let we = c.input("we", 1)?[0];
        let col_addr = c.input("col_addr", addr_bits)?;
        let data = c.input("data", self.rows)?;

        for col in 0..self.cols {
            let mut col_en = we;
            for (b, &ab) in col_addr.iter().enumerate() {
                let want = ((col >> b) & 1) != 0;
                col_en = c.lut(
                    &format!("col_en_{col}_{b}"),
                    [col_en, ab],
                    move |[acc, bit]| acc && (bit == want),
                )?;
            }
            let q = c.state(&format!("column{col}"), clk, &vec![false; self.rows])?;
            let mut next_q = Vec::with_capacity(self.rows);
            for row in 0..self.rows {
                next_q.push(c.lut(
                    &format!("col_mux_{col}_{row}"),
                    [col_en, data[row], q[row]],
                    |[en, d, cur]| if en { d } else { cur },
                )?);
            }
            c.next(&q, &next_q)?;
            let dark = q
                .iter()
                .enumerate()
                .map(|(row, &b)| c.lut(&format!("dark_{col}_{row}"), [b], |[v]| !v))
                .collect::<Result<Vec<_>, _>>()?;
            c.output(&format!("dark{col}"), &dark)?;
        }

        Hardware::new(c, move || generate(self))
    }

    /// Directly generate the procedural [`Tile`] without building the structural netlist.
    pub fn tile(self) -> Result<Tile, HdlError> {
        if !self.valid() {
            return Err(HdlError::Unsupported(
                "barrel display needs 2..=64 columns and 2..=64 rows".into(),
            ));
        }
        generate(self)
    }
}

/// Y coordinate of decoder horizontal rail `k` (`0` = `write_pulse_bar`, `1 + 2*b` = `addr_true[b]`,
/// `2 + 2*b` = `addr_false[b]`). Leaves a 2-block refresh gap between rail 6 (`y = -15`) and
/// rail 7 (`y = -19`) for displays with `addr_bits > 3` (`cols > 8`).
fn rail_y(k: usize) -> i32 {
    if k <= 6 {
        -3 - 2 * k as i32
    } else {
        -5 - 2 * k as i32
    }
}

struct Builder(Tile);

impl Builder {
    fn put(&mut self, p: Point, s: &str) -> Result<(), HdlError> {
        if let Some(prev) = self.0.build.cells.insert(p, s.to_owned()) {
            return Err(HdlError::Layout(format!(
                "barrel_display collision at {p:?}: {prev} vs {s}"
            )));
        }
        Ok(())
    }

    fn label(&mut self, p: Point, net: &str) {
        self.0.build.labels.insert(p, net.to_owned());
    }

    fn put_dust(&mut self, p: Point, net: &str) -> Result<(), HdlError> {
        self.put(p, DUST)?;
        self.label(p, net);
        Ok(())
    }

    fn on_glass(&mut self, (x, y, z): Point, s: &str, net: Option<&str>) -> Result<(), HdlError> {
        self.put((x, y - 1, z), GLASS)?;
        self.put((x, y, z), s)?;
        if let Some(n) = net {
            if s.starts_with("minecraft:redstone_wire") {
                self.label((x, y, z), n);
            }
        }
        Ok(())
    }

    fn on_solid(&mut self, (x, y, z): Point, s: &str, net: Option<&str>) -> Result<(), HdlError> {
        self.put((x, y - 1, z), SOLID)?;
        self.put((x, y, z), s)?;
        if let Some(n) = net {
            if s.starts_with("minecraft:redstone_wire") {
                self.label((x, y, z), n);
            }
        }
        Ok(())
    }

    fn pin(&mut self, p: Point, name: &str) -> Result<(), HdlError> {
        self.0.inputs.entry(name.into()).or_default().push(p);
        self.on_glass(p, LEVER_OFF, None)
    }
}

fn generate(screen: BarrelDisplay) -> Result<Tile, HdlError> {
    let mut b = Builder(Tile::default());
    let cols = screen.cols;
    let rows = screen.rows;
    let addr_bits = screen.addr_bits();
    let num_rails = 2 * addr_bits + 1;

    // ------------------------------------------------------------------------
    // 1. Pixel array (`X = 0..2*cols`, `Y = 0..2*rows`, `Z = 0..=15`)
    // ------------------------------------------------------------------------
    let rep_n = repeater("north");
    let rep_w = repeater("west");
    let rep_s = repeater("south");
    // Quiescent-idle powered repeaters so all pixel latches start locked at `dark = 1`
    // (lamps dark) without a startup race across wide X/Y arrays.
    let rep_n_on = rep_on("north");
    let rep_w_on = rep_on("west");
    let rep_e_locked_on = rep_locked_on("east");
    let rep_w_locked_on = rep_locked_on("west");

    // Pre-allocate dark{col} output vectors in row order (row 0 = top .. row rows-1 = bottom).
    for col in 0..cols {
        b.0.outputs
            .insert(format!("dark{col}"), Vec::with_capacity(rows));
    }

    for row in 0..rows {
        let y = 2 * (rows - 1 - row) as i32;
        let data_net = format!("data_bar_{row}");

        // Left-edge data[row] input lever + single-torch inverter at z = 3, Y = y + 1.
        b.pin((-4, y + 1, 3), "data")?;
        b.on_glass((-3, y + 1, 3), &rep_w, None)?;
        b.put((-2, y + 1, 3), SOLID)?;
        b.put((-1, y + 1, 3), WALL_TORCH_EAST)?;

        // Horizontal data_bar[row] bus at z = 3, Y = y + 1 sitting on BARREL blocks at Y = y.
        // If `cols` is odd, emit one extra helper column at `x = 2*cols` so the last even
        // column's latch at `x = 2*cols - 1` receives its `D0` feed cleanly.
        let bus_x_end = if cols % 2 == 1 {
            2 * cols as i32 + 1
        } else {
            2 * cols as i32
        };
        for x in 0..bus_x_end {
            b.put((x, y, 3), BARREL)?;
            if x % 2 == 0 {
                b.put_dust((x, y + 1, 3), &data_net)?;
            } else {
                b.put((x, y + 1, 3), &rep_w_on)?;
            }
        }

        // Per-column vertical torch tower at z = 0..2 (`x_lk = 2*col + 1`).
        for col in 0..cols {
            let x_lk = 2 * col as i32 + 1;
            b.put((x_lk, y, 0), SOLID)?;
            let tower_torch = if y % 4 == 0 { TORCH } else { TORCH_OFF };
            b.put((x_lk, y + 1, 0), tower_torch)?;

            if y % 4 == 0 {
                b.put((x_lk, y, 1), WALL_TORCH_SOUTH)?;
            } else {
                let lk_net = format!("lk_tap_{col}_{row}");
                b.on_glass((x_lk, y, 1), DUST, Some(&lk_net))?;
            }
            b.on_glass((x_lk, y, 2), &rep_n_on, None)?;
        }

        // Process columns in 4-wide pairs (even col = 2*k, odd col = 2*k + 1).
        let pairs = cols.div_ceil(2);
        for k in 0..pairs {
            let col_e = 2 * k;
            let has_odd = col_e + 1 < cols;
            let x0 = 4 * k as i32;

            // --- Even column `col_e` (`x0`, `x0 + 1`) + shared D0 feed at `x0 + 2` ---
            let d_net = format!("d_pair_{k}_{row}");
            let q0_net = format!("dark_{col_e}_{row}");

            // z = 4: R_lock[0] at x0+1, rep+Z(D) at x0+2
            b.on_glass((x0 + 1, y, 4), &rep_n_on, None)?;
            b.on_glass((x0 + 2, y, 4), &rep_n_on, None)?;

            // z = 5: Q0(BARREL) at x0, R_latch[0](-X) at x0+1, D0(BARREL) at x0+2
            b.put((x0, y, 5), BARREL)?;
            b.on_glass((x0 + 1, y, 5), &rep_e_locked_on, None)?;
            b.put((x0 + 2, y, 5), BARREL)?;

            // z = 6..=11: Q0 pipeline along x0
            for z in 6..=11 {
                b.on_glass((x0, y, z), &rep_n_on, None)?;
            }

            // z = 12..=15: Even column 1-to-2 lamp split + wall torches + 2x2 lamps
            b.on_glass((x0, y, 12), DUST, Some(&q0_net))?;
            b.on_glass((x0 + 1, y, 12), DUST, Some(&q0_net))?;
            b.put((x0, y, 13), TARGET)?;
            b.put((x0 + 1, y, 13), TARGET)?;
            for dx in 0..=1 {
                b.put((x0 + dx, y, 14), WALL_TORCH_SOUTH_OFF)?;
                b.put((x0 + dx, y + 1, 14), SOLID)?;
                b.put((x0 + dx, y, FACE_Z), LAMP)?;
                b.put((x0 + dx, y + 1, FACE_Z), LAMP)?;
            }
            b.0.outputs
                .get_mut(&format!("dark{col_e}"))
                .unwrap()
                .push((x0, y, 12));

            // --- Odd column `col_e + 1` (`x0 + 2`, `x0 + 3`) ---
            if has_odd {
                let col_o = col_e + 1;
                let lk1_net = format!("lk1_turn_{col_o}_{row}");
                let q1_net = format!("dark_{col_o}_{row}");

                // z = 4..=6: lk1 pipeline at x0 + 3
                b.on_glass((x0 + 3, y, 4), &rep_n_on, None)?;
                b.put((x0 + 3, y, 5), BARREL)?;
                b.on_glass((x0 + 3, y, 6), &rep_n_on, None)?;

                // z = 6: DUST(D) turning from x0+2 to x0+1
                b.on_glass((x0 + 1, y, 6), DUST, Some(&d_net))?;
                b.on_glass((x0 + 2, y, 6), DUST, Some(&d_net))?;

                // z = 7..=9: D pipeline at x0+1
                for z in 7..=9 {
                    b.on_glass((x0 + 1, y, z), &rep_n_on, None)?;
                }

                // z = 7..=8: lk1 turning from x0+3 to x0+2
                b.on_glass((x0 + 3, y, 7), DUST, Some(&lk1_net))?;
                b.on_glass((x0 + 3, y, 8), DUST, Some(&lk1_net))?;
                b.on_glass((x0 + 2, y, 8), DUST, Some(&lk1_net))?;

                // z = 9: R_lock[1](+Z) at x0+2
                b.on_glass((x0 + 2, y, 9), &rep_n_on, None)?;

                // z = 10: D1(BARREL) at x0+1, R_latch[1](+X) at x0+2, Q1(BARREL) at x0+3
                b.put((x0 + 1, y, 10), BARREL)?;
                b.on_glass((x0 + 2, y, 10), &rep_w_locked_on, None)?;
                b.put((x0 + 3, y, 10), BARREL)?;

                // z = 11..=15: Odd column 1-to-2 lamp split + wall torches + 2x2 lamps
                b.on_glass((x0 + 2, y, 11), DUST, Some(&q1_net))?;
                b.on_glass((x0 + 3, y, 11), DUST, Some(&q1_net))?;
                b.on_glass((x0 + 2, y, 12), &rep_n_on, None)?;
                b.on_glass((x0 + 3, y, 12), &rep_n_on, None)?;
                b.put((x0 + 2, y, 13), BARREL)?;
                b.put((x0 + 3, y, 13), BARREL)?;
                for dx in 2..=3 {
                    b.put((x0 + dx, y, 14), WALL_TORCH_SOUTH_OFF)?;
                    b.put((x0 + dx, y + 1, 14), SOLID)?;
                    b.put((x0 + dx, y, FACE_Z), LAMP)?;
                    b.put((x0 + dx, y + 1, FACE_Z), LAMP)?;
                }
                b.0.outputs
                    .get_mut(&format!("dark{col_o}"))
                    .unwrap()
                    .push((x0 + 3, y, 11));
            }
        }
    }

    // ------------------------------------------------------------------------
    // 2. Vertical-Stack Wired-OR NOR Column Decoder (`Y < 0`, `Z = 0..=6`)
    // ------------------------------------------------------------------------

    // 2a. Horizontal address & strobe rails at z = 5 (`x = 0..2*cols`).
    for k in 0..num_rails {
        let yk = rail_y(k);
        let mut seg = 0usize;
        for x in 0..(2 * cols as i32) {
            if x > 0 && x % 12 == 0 {
                // Refresh repeater on even X (never tapped by odd-X column collectors).
                b.on_glass((x, yk, 5), &rep_w, None)?;
                seg += 1;
            } else {
                let net = format!("dec_rail_{k}_s{seg}");
                b.on_glass((x, yk, 5), DUST, Some(&net))?;
            }
        }
    }

    // 2b. Per-column mismatch taps (`z = 4`) + 1-wide rising glass collectors (`z = 0..3`)
    //     + final NOR inverter feeding `(x_lk, 0, 0)`.
    let has_lower_seg = num_rails > 7;
    let y_hi_bot = rail_y((num_rails - 1).min(6));
    let y_lo_bot = rail_y(num_rails - 1);

    for col in 0..cols {
        let x_lk = 2 * col as i32 + 1;
        let hi_net = format!("dec_coll_hi_{col}");
        let lo_net = format!("dec_coll_lo_{col}");

        // Place mismatch tap repeaters at z = 4 pointing NORTH (-Z) into the collector at z = 3.
        for k in 0..num_rails {
            let tap = if k == 0 {
                // Rail 0 = write_pulse_bar (1 when idle, 0 during write pulse): every column taps!
                true
            } else {
                let bit = (k - 1) / 2;
                let is_true_rail = (k - 1) % 2 == 0;
                let col_bit = ((col >> bit) & 1) != 0;
                // Mismatch when addr_true == 1 and col_bit == 0, OR addr_false == 1 and col_bit == 1.
                if is_true_rail {
                    !col_bit
                } else {
                    col_bit
                }
            };
            if tap {
                b.on_glass((x_lk, rail_y(k), 4), &rep_s, None)?;
            }
        }

        // Lower collector segment (rails 7..num_rails-1, only present when cols > 8).
        if has_lower_seg {
            let y_lo_top = rail_y(7); // -19
            for yc in y_lo_bot..=y_lo_top {
                let zc = if (yc - y_lo_bot) % 2 == 0 { 3 } else { 2 };
                b.on_glass((x_lk, yc, zc), DUST, Some(&lo_net))?;
            }
            // 1-wide refresh bridge from (-19, 3) up to (-15, 3):
            b.on_glass((x_lk, -18, 2), DUST, Some(&lo_net))?;
            b.on_glass((x_lk, -18, 1), DUST, Some(&lo_net))?;
            b.on_glass((x_lk, -17, 0), DUST, Some(&lo_net))?;
            b.on_glass((x_lk, -16, 1), DUST, Some(&lo_net))?;
            b.on_glass((x_lk, -16, 2), &rep_n, None)?;
            b.put((x_lk, -16, 3), SOLID)?;
            // (-15, 3) is the bottom dust of the upper segment sitting directly on (-16, 3) SOLID.
            b.put_dust((x_lk, -15, 3), &hi_net)?;
        }

        // Upper collector segment: climbs from `y_hi_bot` (odd) up to `y = -2` (even, z = 2).
        let y_hi_start = if has_lower_seg { y_hi_bot + 1 } else { y_hi_bot };
        for yc in y_hi_start..=-2 {
            // Odd Y sits at z = 3 (aligned with rail_y(k)), even Y sits at z = 2.
            let zc = if yc.rem_euclid(2) == 1 { 3 } else { 2 };
            b.on_glass((x_lk, yc, zc), DUST, Some(&hi_net))?;
        }

        // Final NOR inversion: (-2, 2) -> rep_s at (-2, 1) -> SOLID(-2, 0) -> TORCH_OFF(-1, 0)
        // which drives the base SOLID block at (x_lk, 0, 0).
        b.on_glass((x_lk, -2, 1), &rep_s, None)?;
        b.put((x_lk, -2, 0), SOLID)?;
        b.put((x_lk, -1, 0), TORCH_OFF)?;
    }

    // ------------------------------------------------------------------------
    // 3. Left-Side Input Drivers (`x < 0`, all within `Z = 5..=7`)
    // ------------------------------------------------------------------------

    // 3a. `col_addr[0..addr_bits]` true/false splitters with matched 4 gt latency.
    for bit in 0..addr_bits {
        let yt = rail_y(1 + 2 * bit);
        let yf = rail_y(2 + 2 * bit);
        debug_assert_eq!(yt - yf, 2);

        let in_net = format!("addr_in_{bit}");
        let true_net = format!("addr_true_pre_{bit}");
        let false_net = format!("addr_false_pre_{bit}");

        // Input lever + branch dust at z = 5.
        b.pin((-7, yt, 5), "col_addr")?;
        b.on_glass((-6, yt, 5), DUST, Some(&in_net))?;

        // True rail (4 gt = 2 repeaters): -5 rep_w -> -4..-2 dust -> -1 rep_w -> (0, yt, 5)
        b.on_glass((-5, yt, 5), &rep_w, None)?;
        for x in -4..=-2 {
            b.on_glass((x, yt, 5), DUST, Some(&true_net))?;
        }
        b.on_glass((-1, yt, 5), &rep_w, None)?;

        // False rail (4 gt = wall torch + rep_w): descend 2 blocks on SOLID stairs at z = 6.
        b.on_solid((-6, yt, 6), DUST, Some(&in_net))?;
        b.on_solid((-5, yt - 1, 6), DUST, Some(&in_net))?;
        b.on_solid((-4, yf, 6), DUST, Some(&in_net))?;
        // TARGET at (-4, yf, 5) redirects (-4, yf, 6) dust NORTH into itself.
        b.put((-4, yf, 5), TARGET)?;
        b.put((-3, yf, 5), WALL_TORCH_EAST)?;
        b.on_glass((-2, yf, 5), DUST, Some(&false_net))?;
        b.on_glass((-1, yf, 5), &rep_w, None)?;
    }

    // 3b. Glitch-free rising-edge `(we & clk)` pulse generator at y = -3, z = 5..=7.
    let yp = rail_y(0); // -3
    b.pin((-14, yp, 5), "we")?;
    b.on_glass((-13, yp, 5), DUST, Some("we_in"))?;
    b.put((-12, yp, 5), SOLID)?;
    b.put((-11, yp, 5), WALL_TORCH_EAST)?;

    b.pin((-14, yp, 7), "clk")?;
    b.on_glass((-13, yp, 7), DUST, Some("clk_in"))?;
    b.put((-12, yp, 7), SOLID)?;
    b.put((-11, yp, 7), WALL_TORCH_EAST)?;

    // De Morgan OR of (!we, !clk) -> inverted by wall torch at (-8, yp, 5) => gated_clk = we & clk.
    for z in 5..=7 {
        b.on_glass((-10, yp, z), DUST, Some("we_clk_nor"))?;
    }
    b.put((-9, yp, 5), TARGET)?;
    b.put((-8, yp, 5), WALL_TORCH_EAST)?;

    // Subtracting rising-edge detector: direct path (delay=1 = 2 gt) minus side path (delay=4 = 8 gt)
    // produces a clean 6 gt HIGH pulse, inverted by wall torch at (-3, yp, 5) -> 6 gt LOW pulse
    // on write_pulse_bar (Rail 0).
    for p in [
        (-7, yp, 5),
        (-7, yp, 6),
        (-7, yp, 7),
        (-6, yp, 7),
        (-5, yp, 7),
    ] {
        b.on_glass(p, DUST, Some("gated_clk"))?;
    }
    b.on_glass((-6, yp, 5), &rep_w, None)?;
    b.on_glass((-5, yp, 5), SUBTRACT_WEST, None)?;
    b.on_glass((-5, yp, 6), &rep_s.replace("delay=1", "delay=4"), None)?;

    b.put((-4, yp, 5), SOLID)?;
    b.put((-3, yp, 5), WALL_TORCH_EAST)?;
    b.on_glass((-2, yp, 5), DUST, Some("write_pulse_bar_pre"))?;
    b.on_glass((-1, yp, 5), &rep_w, None)?;

    Ok(b.0)
}
