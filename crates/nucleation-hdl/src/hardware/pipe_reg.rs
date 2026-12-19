//! Compact vertical inline pipeline register (`PipelineReg`) using side-locked repeaters.
//!
//! Inspired by `bycl.schem`'s 3×3 side-locked repeater pipeline registers, this primitive drops
//! directly inline between 2-block-Y-pitch (`y = 2*b`) vertical datapath stages (`d[width]`
//! entering WEST at `x = 0`, `q[width]` exiting EAST at `x = 3`):
//!
//! - **Datapath cell (`z = 0`, `y = 2*b`)**:
//!   - `x = 0`: `d[b]` input lever (WEST face)
//!   - `x = 1`: subtract comparator (`d[b] & !flush`) when `.with_flush()` is enabled, or a
//!     1-rt (`2 gt`) input isolation repeater otherwise
//!   - `x = 2`: side-locked repeater storing `q[b]` (normally locked by the south lock rail at
//!     `(2, 2*b, 1)`)
//!   - `x = 3`: `q[b]` output dust (EAST face, clean digital power `0` or `15`)
//! - **Clock pulse-former & stall gate (`y = -3`, `z = 2..=5`)**:
//!   - A subtract-comparator rising-edge pulse generator (`delay=1` fast path vs `delay=3`
//!     delayed side path, producing a `4 gt` / `2 rt` pulse) inverted by a single torch at
//!     `(2, -2, 2)` drives a `2×1` glass clock ladder (`x = 2, z = 2..=3`) with zero-crosstalk
//!     repeater landings every 5 bits (7 bits in segment 0).
//!   - When `.with_stall()` is enabled, `stall[0]` drives the opposite side of the pulse-former
//!     comparator, suppressing the unlock pulse so `q` holds its stored value across rising
//!     clock edges.
//! - **Optional synchronous flush (`z = -3..=-1`)**:
//!   - When `.with_flush()` is enabled, `flush[0]` climbs a mirrored `2×1` glass tower on the
//!     north side (`x = 1, z = -2..=-3`) and gates every bit's subtract comparator at `(1, 2*b, 0)`,
//!     so `q` clears to `0` on the next non-stalled rising edge of `clk`.
//!
//! # Footprint & Timing (width = 32, stall + flush)
//! - X depth: **5 blocks** (`x = 0..=4`; **4 blocks** without stall)
//! - Z width: **9 blocks** (`z = -3..=5`; **6 blocks** without flush)
//! - Clock-to-Q latency: **10 gt** (bit 0) to **20 gt** (bit 31), full re-lock settle **<= 22 gt**

use crate::{
    components::Component,
    hardware::{Hardware, Point, Tile},
    pla::{repeater, DUST, LEVER_OFF, TORCH},
    HdlError,
};

const FLOOR: &str = "minecraft:light_gray_concrete";
const GLASS: &str = "minecraft:glass";
const SOLID: &str = "minecraft:orange_concrete";

/// First vertical tower segment covers bits `0..7` (`y = 0..=12`, `ss = 15..=3`).
const SEG0_BITS: usize = 7;
/// Each subsequent segment covers 5 bits (`10` vertical steps, `ss = 11..=3`).
const SEG_BITS: usize = 5;

fn err(msg: impl Into<String>) -> HdlError {
    HdlError::Layout(msg.into())
}

fn repeater_delay(input_from: &str, delay: u8) -> String {
    format!("minecraft:repeater[facing={input_from},delay={delay},locked=false,powered=false]")
}

fn comparator_sub(input_from: &str) -> String {
    format!("minecraft:comparator[facing={input_from},mode=subtract,powered=false]")
}

/// Parametric vertical inline pipeline register (`1..=64` bits, default 32).
///
/// Data enters WEST on `d[0..width]` at `y = 2*b` (`x = 0, z = 0`) and exits EAST on
/// `q[0..width]` at `y = 2*b` (`x = 3, z = 0`). Control inputs sit below the datapath at
/// `y = -3`: `clk[0]` at `(2, -3, 5)`, optional `stall[0]` at `(4, -3, 3)`, and optional
/// `flush[0]` at `(1, -3, -2)`.
///
/// Priority when both `.with_stall()` and `.with_flush()` are enabled: `stall == 1` holds `q`
/// unchanged regardless of `d` or `flush`; when `stall == 0 && flush == 1`, the next rising
/// edge of `clk` clears `q` to `0`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PipelineReg {
    width: usize,
    stall: bool,
    flush: bool,
    matched: bool,
}

impl Default for PipelineReg {
    fn default() -> Self {
        Self::new(32)
    }
}

impl PipelineReg {
    /// Create a pipeline register builder for `width` bits (`1..=64`).
    pub fn new(width: usize) -> Self {
        Self {
            width,
            stall: false,
            flush: false,
            matched: false,
        }
    }

    /// Enable the `stall[1]` input port (holds stored `q` when `stall == 1`).
    pub fn with_stall(mut self) -> Self {
        self.stall = true;
        self
    }

    /// Enable the `flush[1]` input port (clears `q` to `0` on next rising `clk` when `flush == 1`).
    pub fn with_flush(mut self) -> Self {
        self.flush = true;
        self
    }

    /// Match the clock path to each storage bit using the existing lock repeaters
    /// and a wider clock fanout where necessary. The data ports do not move.
    pub fn with_matched_clock(mut self) -> Self {
        self.matched = true;
        self
    }

    /// Return the configured bit width.
    pub fn width(&self) -> usize {
        self.width
    }

    /// Return whether the `stall` port is enabled.
    pub fn has_stall(&self) -> bool {
        self.stall
    }

    /// Return whether the `flush` port is enabled.
    pub fn has_flush(&self) -> bool {
        self.flush
    }

    /// Build the paired structural HDL component and procedural physical [`Tile`] generator.
    pub fn build(self) -> Result<Hardware, HdlError> {
        let width = self.width;
        if !(1..=64).contains(&width) {
            return Err(HdlError::Unsupported(format!(
                "PipelineReg width must be in 1..=64, got {width}"
            )));
        }

        let mut c = Component::new("pipeline_reg")?;
        let clk = c.input("clk", 1)?[0];
        let d = c.input("d", width)?;
        let stall_bit = if self.stall {
            Some(c.input("stall", 1)?[0])
        } else {
            None
        };
        let flush_bit = if self.flush {
            Some(c.input("flush", 1)?[0])
        } else {
            None
        };

        let q = c.state("stored", clk, &vec![false; width])?;
        let mut next_bits = Vec::with_capacity(width);
        for i in 0..width {
            let after_flush = match flush_bit {
                Some(fl) => c.lut(&format!("flushed_{i}"), [d[i], fl], |[di, f]| di && !f)?,
                None => d[i],
            };
            let nx = match stall_bit {
                Some(st) => c.lut(
                    &format!("next_{i}"),
                    [after_flush, q[i], st],
                    |[df, qi, s]| {
                        if s {
                            qi
                        } else {
                            df
                        }
                    },
                )?,
                None => after_flush,
            };
            next_bits.push(nx);
        }
        c.next(&q, &next_bits)?;
        c.output("q", &q)?;

        let has_stall = self.stall;
        let has_flush = self.flush;
        Hardware::new(c, move || {
            let mut tile = generate(width, has_stall, has_flush)?;
            if self.matched {
                match_clock(&mut tile, width)?;
            }
            Ok(tile)
        })
    }
}

struct Board(Tile);

impl Board {
    fn put(&mut self, p: Point, block: &str) -> Result<(), HdlError> {
        if let Some(prev) = self.0.build.cells.insert(p, block.to_owned()) {
            return Err(err(format!(
                "PipelineReg collision at {p:?}: {prev} vs {block}"
            )));
        }
        Ok(())
    }

    fn on_glass(&mut self, (x, y, z): Point, block: &str) -> Result<(), HdlError> {
        self.put((x, y - 1, z), GLASS)?;
        self.put((x, y, z), block)
    }

    fn on_floor(&mut self, (x, y, z): Point, block: &str) -> Result<(), HdlError> {
        self.put((x, y - 1, z), FLOOR)?;
        self.put((x, y, z), block)
    }

    fn dust_on_glass(&mut self, p: Point, label: &str) -> Result<(), HdlError> {
        self.on_glass(p, DUST)?;
        self.0.build.labels.insert(p, label.to_owned());
        Ok(())
    }

    fn dust_on_floor(&mut self, p: Point, label: &str) -> Result<(), HdlError> {
        self.on_floor(p, DUST)?;
        self.0.build.labels.insert(p, label.to_owned());
        Ok(())
    }
}

/// Returns true if `bit` is the last bit of a tower segment AND another bit exists above it.
fn is_landing_bit(bit: usize, width: usize) -> bool {
    if bit + 1 >= width {
        return false;
    }
    if bit + 1 == SEG0_BITS {
        return true;
    }
    bit + 1 > SEG0_BITS && (bit + 1 - SEG0_BITS) % SEG_BITS == 0
}

fn generate(width: usize, has_stall: bool, has_flush: bool) -> Result<Tile, HdlError> {
    let mut b = Board(Tile::default());

    // ---------------------------------------------------------------------
    // 1. Datapath bit-cells (z = 0, y = 2*bit, x = 0..=3)
    // ---------------------------------------------------------------------
    let rep_east = repeater("west"); // conducts WEST -> EAST (+X)
    let rep_north = repeater("south"); // conducts SOUTH -> NORTH (-Z)
    let rep_south = repeater("north"); // conducts NORTH -> SOUTH (+Z)
    let comp_east = comparator_sub("west"); // WEST -> EAST, side from NORTH

    let mut d_pins = Vec::with_capacity(width);
    let mut q_pins = Vec::with_capacity(width);

    for bit in 0..width {
        let y = 2 * bit as i32;
        let d_pt = (0, y, 0);
        let q_pt = (3, y, 0);
        d_pins.push(d_pt);
        q_pins.push(q_pt);

        // x = 0: data input lever on solid floor.
        b.on_floor(d_pt, LEVER_OFF)?;

        // x = 1: flush subtract comparator (if enabled) or 1-rt input buffer repeater.
        if has_flush {
            b.on_floor((1, y, 0), &comp_east)?;
            // Flush side-drive repeater pointing SOUTH into the comparator's north side.
            b.on_floor((1, y, -1), &rep_south)?;
        } else {
            b.on_floor((1, y, 0), &rep_east)?;
        }

        // x = 2: side-locked storage repeater (conducts +X) + south lock repeater (conducts -Z).
        b.on_floor((2, y, 0), &rep_east)?;
        b.on_floor((2, y, 1), &rep_north)?;

        // x = 3: clean digital output dust (0 or 15).
        b.dust_on_floor(q_pt, &format!("q_{bit}"))?;
    }

    b.0.inputs.insert("d".into(), d_pins);
    b.0.outputs.insert("q".into(), q_pins);

    // ---------------------------------------------------------------------
    // 2. Rising-edge pulse former & optional stall gate (y = -3, z = 2..=5)
    // ---------------------------------------------------------------------
    let clk_pt = (2, -3, 5);
    b.on_floor(clk_pt, LEVER_OFF)?;
    b.0.inputs.insert("clk".into(), vec![clk_pt]);

    // Fast branch: delay=1 repeater north into comparator back.
    b.on_floor((2, -3, 4), &rep_north)?;

    // Delayed branch: dust loop west around (1,-3,4) into delay=3 repeater on comparator west side.
    for p in [(1, -3, 5), (0, -3, 5), (0, -3, 4), (0, -3, 3)] {
        b.dust_on_floor(p, "clk_in")?;
    }
    b.on_floor((1, -3, 3), &repeater_delay("west", 3))?;

    // Subtract comparator outputting a 4-gt (2-rt) positive pulse north into solid block (2,-3,2).
    b.on_floor((2, -3, 3), &comparator_sub("south"))?;

    // Optional stall input driving the EAST side of the pulse-former comparator.
    if has_stall {
        let stall_pt = (4, -3, 3);
        b.on_floor(stall_pt, LEVER_OFF)?;
        b.on_floor((3, -3, 3), &repeater("east"))?;
        b.0.inputs.insert("stall".into(), vec![stall_pt]);
    }

    // Torch inverter: resting HIGH (locks all bits), pulses LOW for 4 gt on rising clk.
    b.put((2, -3, 2), SOLID)?;
    b.put((2, -2, 2), TORCH)?;

    // ---------------------------------------------------------------------
    // 3. Vertical 2x1 glass clock ladder (x = 0..=2, z = 2..=3)
    // ---------------------------------------------------------------------
    let mut clk_seg = 0usize;
    let rep_west = repeater("east"); // conducts EAST -> WEST (-X)
    for bit in 0..width {
        let y = 2 * bit as i32;
        let lbl = format!("clk_s{clk_seg}");
        if bit == 0 {
            // Bit 0 dust sits directly on the solid ceiling block above the torch (ss = 15).
            b.dust_on_floor((2, 0, 2), &lbl)?;
        } else if !is_landing_bit(bit - 1, width) {
            // Normal step up from previous bit's odd step at (2, y - 1, 3).
            b.dust_on_glass((2, y, 2), &lbl)?;
        }

        if is_landing_bit(bit, width) {
            // Only the two one-way rises need glass on each landing.
            // Keep the repeater and the three flat contacts on concrete.
            let next_lbl = format!("clk_s{}", clk_seg + 1);
            b.on_floor((1, y, 2), &rep_west)?;
            b.dust_on_floor((0, y, 2), &next_lbl)?;
            b.dust_on_glass((0, y + 1, 3), &next_lbl)?;
            b.dust_on_floor((1, y + 1, 3), &next_lbl)?;
            b.dust_on_glass((1, y + 2, 2), &next_lbl)?;
            b.dust_on_floor((2, y + 2, 2), &next_lbl)?;
            clk_seg += 1;
        } else if bit + 1 < width {
            // Odd vertical step at (2, y + 1, 3).
            b.dust_on_glass((2, y + 1, 3), &lbl)?;
        }
    }

    // ---------------------------------------------------------------------
    // 4. Optional vertical 2x1 glass flush ladder (x = 1..=3, z = -3..=-2)
    // ---------------------------------------------------------------------
    if has_flush {
        let flush_pt = (1, -3, -2);
        b.on_floor(flush_pt, LEVER_OFF)?;
        b.0.inputs.insert("flush".into(), vec![flush_pt]);

        // Climb from control deck y = -3 up to y = 0 along x = 2..=3, then enter (1, 0, -2) via repeater.
        b.dust_on_floor((2, -3, -2), "flush_in")?;
        for p in [(3, -2, -2), (3, -1, -3), (3, 0, -2)] {
            b.dust_on_glass(p, "flush_in")?;
        }
        b.on_floor((2, 0, -2), &rep_west)?;

        let mut fl_seg = 0usize;
        for bit in 0..width {
            let y = 2 * bit as i32;
            let lbl = format!("flush_s{fl_seg}");
            if bit == 0 {
                b.dust_on_floor((1, y, -2), &lbl)?;
            } else if !is_landing_bit(bit - 1, width) {
                b.dust_on_glass((1, y, -2), &lbl)?;
            }

            if is_landing_bit(bit, width) {
                // Zero-crosstalk +X landing at y -> y + 2 (keeps x in 1..=3).
                let next_lbl = format!("flush_s{}", fl_seg + 1);
                b.on_floor((2, y, -2), &rep_east)?;
                b.dust_on_floor((3, y, -2), &next_lbl)?;
                b.dust_on_glass((3, y + 1, -3), &next_lbl)?;
                b.dust_on_floor((2, y + 1, -3), &next_lbl)?;
                b.dust_on_glass((2, y + 2, -2), &next_lbl)?;
                b.dust_on_floor((1, y + 2, -2), &next_lbl)?;
                fl_seg += 1;
            } else if bit + 1 < width {
                // Odd vertical step at (1, y + 1, -3).
                b.dust_on_glass((1, y + 1, -3), &lbl)?;
            }
        }
    }

    Ok(b.0)
}

/// The clock ladder adds one redstone tick at each landing. Equalize BEFORE
/// the lock, so the capture windows themselves coincide. The side-lock driver
/// must remain a repeater. Never stretch its delay beyond the 4 gt low pulse.
fn match_clock(tile: &mut Tile, width: usize) -> Result<(), HdlError> {
    let levels = width.saturating_sub(SEG0_BITS).div_ceil(SEG_BITS);
    if levels == 0 {
        return Ok(());
    }
    // Each landing starts with five dust steps including the first tap.
    // A partial last group can have enough power to skip a whole stage.
    let last_bits = width - SEG0_BITS - (levels - 1) * SEG_BITS;
    let refresh = usize::from(5 + 2 * (last_bits - 1) + levels > 15);
    let extra = levels + refresh;
    let depth = extra as i32;
    let shift = |(x, y, z): Point| (x, y, if z >= 2 { z + depth } else { z });
    tile.build.cells = std::mem::take(&mut tile.build.cells)
        .into_iter()
        .map(|(p, v)| (shift(p), v))
        .collect();
    tile.build.labels = std::mem::take(&mut tile.build.labels)
        .into_iter()
        .map(|(p, v)| (shift(p), v))
        .collect();
    for p in tile.inputs.values_mut().flatten() {
        *p = shift(*p);
    }
    let mut segment = 0;
    for bit in 0..width {
        let y = 2 * bit as i32;
        let mut ticks = extra - segment;
        // A 4 gt low pulse can be swallowed by a delay-2 repeater if its
        // input recovers in the same tick. Keep each stage at delay 1.
        for z in (2..=1 + depth).rev() {
            let p = (2, y, z);
            let state = if ticks > 0 {
                ticks -= 1;
                repeater("south")
            } else {
                let label = if extra == segment {
                    format!("clk_s{segment}")
                } else {
                    format!("lock_{bit}")
                };
                tile.build.labels.insert(p, label);
                DUST.to_owned()
            };
            if tile.build.cells.insert(p, state).is_some()
                || tile
                    .build
                    .cells
                    .insert((2, y - 1, z), FLOOR.into())
                    .is_some()
            {
                return Err(err(format!("clock tap collision at {p:?}")));
            }
        }
        debug_assert_eq!(ticks, 0);
        if is_landing_bit(bit, width) {
            segment += 1;
        }
    }
    Ok(())
}
