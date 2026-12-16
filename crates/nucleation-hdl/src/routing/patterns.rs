//! Deterministic 3D busing & routing patterns distilled from `bycl.schem`.
//!
//! Complements `routing::{board, vertical, timing, drc}` with four reusable,
//! crosstalk-free-by-construction architectural primitives:
//!
//! 1. [`BusPitch`]: vertical bit-slice coordinate convention supporting both standard
//!    packed 2-block Y pitch (`Packed2`, `y = 2 * bit`) and `bycl`-style 4×8-bit
//!    byte-sliced slabs (`ByteSliced { byte_gap: 5 }`, stride `19`:
//!    `0..=14`, `19..=33`, `38..=52`, `57..=71`).
//! 2. [`even_odd_bus_cross`]: deterministic N-bit (32-bit) perpendicular Y-stacked bus
//!    crossing. Splits both orthogonal buses into 4-pitch even/odd lanes (`ΔZ = 2` on the
//!    crossing bus, `ΔX = 6` on the orthogonal bus), hops `+2` cleanly over the matching
//!    parity plane while passing flat through the opposite parity plane, and rejoins with
//!    identical latency across all bits and zero crosstalk by construction.
//! 3. [`top_bottom_control_fanout`]: `bycl`-style dual-end control injection driving a
//!    vertical N-bit (32-bit) bus from both bottom (`Y = y(0)`) and top (`Y = y(N-1)`),
//!    using 2×1 [`glow_riser_up`] risers (0-blister 8-bit byte segments on the bottom half
//!    plus an optional express `glow_riser_up` from bottom to top with bottom-path delay
//!    equalization) and compact 2×2 downward helices on the top half to more than halve
//!    vertical control skew (`<= 4 gt` across all 32 bits).
//! 4. [`target_tap_array`]: deterministic N-bit parallel `minecraft:target[power=0]` tap
//!    primitive at 2-block pitch supporting:
//!    - zero-stub side taps off a Y-stacked bus (non-inverting repeater or inverting wall torch),
//!    - horizontal 2-pitch bus-to-vertical [`glow_riser_up`] array taps, and
//!    - continuing horizontal 2-pitch under-bus `target` taps.

#![warn(missing_docs)]

use crate::{
    hardware::Point,
    pla::{repeater, DUST},
    routing::{BoardRouter, Dir, NetTiming, TowerEndpoints, FLOOR, GLASS, TARGET},
    HdlError,
};

fn err(msg: impl Into<String>) -> HdlError {
    HdlError::Layout(msg.into())
}

// ============================================================================
// 1. BusPitch: Packed2 & ByteSliced { byte_gap: 5 }
// ============================================================================

/// Vertical Y-pitch convention for bit-sliced multi-bit redstone buses.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BusPitch {
    /// Standard packed 2-block Y pitch (`y(bit) = 2 * bit`, e.g. `0..=62` for 32 bits).
    Packed2,
    /// `bycl.schem`-style 4×8-bit vertical byte-sliced layout.
    ///
    /// Within each 8-bit byte, bits sit at 2-block Y pitch (`0, 2, …, 14`). Between bit 7
    /// of byte `b` and bit 0 of byte `b + 1`, an inter-byte spacing of `byte_gap` blocks
    /// is inserted (yielding a byte stride of `14 + byte_gap`).
    ///
    /// With `byte_gap = 5` ([`BusPitch::BYCL_BYTE_SLICED`]), the byte stride is `19`:
    /// - Byte 0 (`bits 0..=7`): `0, 2, 4, 6, 8, 10, 12, 14`
    /// - Byte 1 (`bits 8..=15`): `19, 21, 23, 25, 27, 29, 31, 33`
    /// - Byte 2 (`bits 16..=23`): `38, 40, 42, 44, 46, 48, 50, 52`
    /// - Byte 3 (`bits 24..=31`): `57, 59, 61, 63, 65, 67, 69, 71`
    ByteSliced {
        /// Vertical delta between bit 7 of byte `b` and bit 0 of byte `b + 1` (default `5`).
        byte_gap: i32,
    },
}

impl BusPitch {
    /// Canonical `bycl.schem` byte-sliced pitch (`byte_gap = 5`, stride `19`).
    pub const BYCL_BYTE_SLICED: Self = Self::ByteSliced { byte_gap: 5 };

    /// Deterministic Y coordinate offset for `bit` (`0`-indexed, LSB first).
    pub const fn y_of_bit(self, bit: usize) -> i32 {
        match self {
            BusPitch::Packed2 => 2 * (bit as i32),
            BusPitch::ByteSliced { byte_gap } => {
                let byte = (bit / 8) as i32;
                let within = (bit % 8) as i32;
                byte * (14 + byte_gap) + 2 * within
            }
        }
    }

    /// Vertical stride between corresponding bits in adjacent 8-bit bytes (`16` for
    /// `Packed2`, `14 + byte_gap` = `19` for `ByteSliced { byte_gap: 5 }`).
    pub const fn byte_stride(self) -> i32 {
        match self {
            BusPitch::Packed2 => 16,
            BusPitch::ByteSliced { byte_gap } => 14 + byte_gap,
        }
    }

    /// Inclusive Y height spanned by `width` bits (`y_of_bit(width - 1) + 1`, or `0` if empty).
    pub const fn span_y(self, width: usize) -> i32 {
        if width == 0 {
            0
        } else {
            self.y_of_bit(width - 1) + 1
        }
    }

    /// Inclusive `(y_lo, y_hi)` coordinates of the empty corridor between byte `byte_idx`
    /// and byte `byte_idx + 1`, or `None` for `Packed2` (or `byte_gap < 2`).
    pub const fn inter_byte_gap_range(self, byte_idx: usize) -> Option<(i32, i32)> {
        match self {
            BusPitch::Packed2 => None,
            BusPitch::ByteSliced { byte_gap } => {
                if byte_gap < 2 {
                    None
                } else {
                    let top_prev = self.y_of_bit(byte_idx * 8 + 7);
                    let bot_next = self.y_of_bit((byte_idx + 1) * 8);
                    Some((top_prev + 1, bot_next - 1))
                }
            }
        }
    }

    /// Collect all `width` bit Y coordinates shifted by `y_base`.
    pub fn ys(self, y_base: i32, width: usize) -> Vec<i32> {
        (0..width).map(|b| y_base + self.y_of_bit(b)).collect()
    }
}

// ============================================================================
// 2. even_odd_bus_cross: 32-bit Perpendicular Y-Stacked Bus Crossing
// ============================================================================

/// Entry and exit contact coordinates and propagation delays for [`even_odd_bus_cross`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BusCrossEndpoints {
    /// Input dust contacts for the Z-running orthogonal bus (`north` end, at `x = cx`).
    pub ortho_in: Vec<Point>,
    /// Output dust contacts for the Z-running orthogonal bus (`south` end, at `x = cx`).
    pub ortho_out: Vec<Point>,
    /// Input dust contacts for the X-running crossing bus (`west` end, at `z = cz`).
    pub cross_in: Vec<Point>,
    /// Output dust contacts for the X-running crossing bus (`east` end, at `z = cz`).
    pub cross_out: Vec<Point>,
    /// Nominal propagation delay in game ticks through the orthogonal Z-bus (`4 gt`).
    pub ortho_delay_gt: u32,
    /// Nominal propagation delay in game ticks through the crossing X-bus (`4 gt`).
    pub cross_delay_gt: u32,
}

/// Build a deterministic `width`-bit perpendicular Y-stacked bus crossing centered at
/// `(cx, y_base, cz)` using the specified [`BusPitch`].
///
/// - **Orthogonal bus (`ortho`, running `+Z` at `x = cx`)**: splits at `z = cz - 4` into
///   two 4-pitch parity planes (`x = cx - 3` for even bits, `x = cx + 3` for odd bits),
///   passes flat through the crossing zone, and rejoins to `x = cx` at `z = cz + 6`.
/// - **Crossing bus (`cross`, running `+X` at `z = cz`)**: splits at `x = cx - 9` into
///   even (`z = cz`) and odd (`z = cz + 2`, `ΔZ = 2`) lanes. Even bits hop `+2 Y` over the
///   orthogonal even plane (`x = cx - 3`) and pass flat through the orthogonal odd plane
///   (`x = cx + 3`); odd bits pass flat through `x = cx - 3` and hop `+2 Y` over `x = cx + 3`.
///   Both parity lanes rejoin to `z = cz` at `x = cx + 10` with matched 2-repeater (`4 gt`)
///   latency across every bit.
///
/// Because every plane inside the crossing zone carries `>= 4`-block vertical separation
/// between bits (`ΔY = 4`, or `>= 5` across byte gaps) and every hop bridge stays `|dx| >= 2`
/// or `|dy| >= 2` clear of the orthogonal bus, the crossing has **zero crosstalk by
/// construction** for both [`BusPitch::Packed2`] and [`BusPitch::ByteSliced`].
#[allow(clippy::too_many_arguments)]
pub fn even_odd_bus_cross(
    router: &mut BoardRouter,
    ortho_prefix: &str,
    cross_prefix: &str,
    cx: i32,
    y_base: i32,
    cz: i32,
    width: usize,
    pitch: BusPitch,
) -> Result<BusCrossEndpoints, HdlError> {
    if width == 0 {
        return Err(err("even_odd_bus_cross: width must be >= 1"));
    }
    if let BusPitch::ByteSliced { byte_gap } = pitch {
        if byte_gap < 2 {
            return Err(err(format!(
                "even_odd_bus_cross: byte_gap ({byte_gap}) must be >= 2"
            )));
        }
    }

    let xa_even = cx - 3;
    let xa_odd = cx + 3;
    let z_split = cz - 4;
    let z_rejoin = cz + 6;
    let x_split = cx - 9;
    let x_rejoin = cx + 10;

    let mut ortho_in = Vec::with_capacity(width);
    let mut ortho_out = Vec::with_capacity(width);
    let mut cross_in = Vec::with_capacity(width);
    let mut cross_out = Vec::with_capacity(width);

    for bit in 0..width {
        let y = y_base + pitch.y_of_bit(bit);
        let is_even = bit % 2 == 0;

        // ---------------------------------------------------------------------
        // 1) Orthogonal bus (running +Z): split at z_split into xa_even / xa_odd,
        //    refresh at cz - 2 and cz + 4 (4 gt total, ss >= 10 across crossing).
        // ---------------------------------------------------------------------
        let o_net = format!("{ortho_prefix}_{bit}");
        let xa = if is_even { xa_even } else { xa_odd };
        let o_start = (cx, y, z_split - 1);
        let o_end = (cx, y, z_rejoin + 1);

        put_labeled_dust(router, o_start, GLASS, &o_net)?;
        // Jog along z_split from cx to xa (inclusive).
        let x_step = (xa - cx).signum();
        let mut x_cur = cx;
        loop {
            put_labeled_dust(router, (x_cur, y, z_split), GLASS, &o_net)?;
            if x_cur == xa {
                break;
            }
            x_cur += x_step;
        }
        put_labeled_dust(router, (xa, y, cz - 3), GLASS, &o_net)?;
        router.rep((xa, y, cz - 2), Dir::South.repeater_toward())?;
        for z in (cz - 1)..=(cz + 3) {
            put_labeled_dust(router, (xa, y, z), GLASS, &o_net)?;
        }
        router.rep((xa, y, cz + 4), Dir::South.repeater_toward())?;
        put_labeled_dust(router, (xa, y, cz + 5), GLASS, &o_net)?;
        // Rejoin along z_rejoin from xa back to cx.
        x_cur = xa;
        loop {
            put_labeled_dust(router, (x_cur, y, z_rejoin), GLASS, &o_net)?;
            if x_cur == cx {
                break;
            }
            x_cur -= x_step;
        }
        put_labeled_dust(router, o_end, GLASS, &o_net)?;

        router
            .timing
            .record(NetTiming::new(&o_net, 2, 0, 18, 4));
        ortho_in.push(o_start);
        ortho_out.push(o_end);

        // ---------------------------------------------------------------------
        // 2) Crossing bus (running +X): even bits stay at z = cz and hop +2 over
        //    xa_even (cx - 3); odd bits jog to z = cz + 2 and hop +2 over xa_odd (cx + 3).
        //    Both lanes have input rep at cx - 7 and output rep at cx + 7 (4 gt matched!).
        // ---------------------------------------------------------------------
        let c_net = format!("{cross_prefix}_{bit}");
        let zb = if is_even { cz } else { cz + 2 };
        let c_start = (x_split - 1, y, cz);
        let c_end = (x_rejoin + 1, y, cz);

        put_labeled_dust(router, c_start, GLASS, &c_net)?;
        if is_even {
            put_labeled_dust(router, (x_split, y, cz), GLASS, &c_net)?;
            put_labeled_dust(router, (cx - 8, y, cz), GLASS, &c_net)?;
        } else {
            // Jog south from cz to cz + 2 at x_split = cx - 9 (both planes flat -> |dy| >= 2).
            for z in cz..=zb {
                put_labeled_dust(router, (x_split, y, z), GLASS, &c_net)?;
            }
            put_labeled_dust(router, (cx - 8, y, zb), GLASS, &c_net)?;
        }

        // Input repeater at cx - 7 -> power 15 entering the crossing zone.
        router.rep((cx - 7, y, zb), Dir::East.repeater_toward())?;

        if is_even {
            // Even bit: hop +2 over xa_even = cx - 3, descend back to y at cx, pass flat through xa_odd = cx + 3.
            put_labeled_dust(router, (cx - 6, y, zb), GLASS, &c_net)?;
            put_labeled_dust(router, (cx - 5, y + 1, zb), GLASS, &c_net)?;
            put_labeled_dust(router, (cx - 4, y + 2, zb), GLASS, &c_net)?;
            put_labeled_dust(router, (cx - 3, y + 2, zb), GLASS, &c_net)?;
            // Top & tread of downward ramp sit on conductive FLOOR so dust propagates down cleanly.
            put_labeled_dust(router, (cx - 2, y + 2, zb), FLOOR, &c_net)?;
            put_labeled_dust(router, (cx - 1, y + 1, zb), FLOOR, &c_net)?;
            for x in cx..=(cx + 6) {
                put_labeled_dust(router, (x, y, zb), GLASS, &c_net)?;
            }
        } else {
            // Odd bit: pass flat through xa_even = cx - 3, hop +2 over xa_odd = cx + 3, descend back to y at cx + 6.
            for x in (cx - 6)..=cx {
                put_labeled_dust(router, (x, y, zb), GLASS, &c_net)?;
            }
            put_labeled_dust(router, (cx + 1, y + 1, zb), GLASS, &c_net)?;
            put_labeled_dust(router, (cx + 2, y + 2, zb), GLASS, &c_net)?;
            put_labeled_dust(router, (cx + 3, y + 2, zb), GLASS, &c_net)?;
            put_labeled_dust(router, (cx + 4, y + 2, zb), FLOOR, &c_net)?;
            put_labeled_dust(router, (cx + 5, y + 1, zb), FLOOR, &c_net)?;
            put_labeled_dust(router, (cx + 6, y, zb), GLASS, &c_net)?;
        }

        // Matched output repeater at cx + 7 -> power 15 exiting both parity lanes.
        router.rep((cx + 7, y, zb), Dir::East.repeater_toward())?;
        put_labeled_dust(router, (cx + 8, y, zb), GLASS, &c_net)?;
        put_labeled_dust(router, (cx + 9, y, zb), GLASS, &c_net)?;

        if is_even {
            put_labeled_dust(router, (x_rejoin, y, cz), GLASS, &c_net)?;
        } else {
            for z in (cz..=zb).rev() {
                put_labeled_dust(router, (x_rejoin, y, z), GLASS, &c_net)?;
            }
        }
        put_labeled_dust(router, c_end, GLASS, &c_net)?;

        router
            .timing
            .record(NetTiming::new(&c_net, 2, 0, if is_even { 21 } else { 25 }, 4));
        cross_in.push(c_start);
        cross_out.push(c_end);
    }

    Ok(BusCrossEndpoints {
        ortho_in,
        ortho_out,
        cross_in,
        cross_out,
        ortho_delay_gt: 4,
        cross_delay_gt: 4,
    })
}

// ============================================================================
// 3. top_bottom_control_fanout: Dual-End Control Injection (Bottom + Top)
// ============================================================================

/// How the top and bottom halves of [`top_bottom_control_fanout`] are driven.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DualEndDrive {
    /// Expose independent `bottom_entry` (at `y(0)`) and `top_entry` (at `y(width-1)`)
    /// contacts for a caller that distributes control on both bottom and top decks.
    IndependentBottomAndTop,
    /// Drive the entire vertical bus from a single bottom input (`entry` at `y(0)`):
    /// automatically builds an express 2×1 [`crate::routing::glow_riser_up`] from `y(0)`
    /// to `y(width - 1)` to feed the top half, and wave-equalizes the bottom feed via
    /// [`BoardRouter::equalize_delay`] so both halves launch on the exact same game tick.
    SingleBottomWithExpressRiser,
}

/// Geometry and timing summary returned by [`top_bottom_control_fanout`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DualFanoutEndpoints {
    /// Single unified bottom entry contact when [`DualEndDrive::SingleBottomWithExpressRiser`]
    /// is used, or `None` for independent dual-end drive.
    pub unified_entry: Option<Point>,
    /// Bottom-half injection contact at `y_base + pitch.y_of_bit(0)`.
    pub bottom_entry: Point,
    /// Top-half injection contact at `y_base + pitch.y_of_bit(width - 1)`.
    pub top_entry: Point,
    /// Express bottom-to-top 2×1 [`crate::routing::glow_riser_up`] endpoints, if built.
    pub express_riser: Option<TowerEndpoints>,
    /// Aligned power-15 output dust contacts for all `width` bits (`y = y_base + pitch.y_of_bit(bit)`).
    pub outputs: Vec<Point>,
    /// Minimum theoretical arrival delay across all bits (in game ticks).
    pub min_delay_gt: u32,
    /// Maximum theoretical arrival delay across all bits (in game ticks).
    pub max_delay_gt: u32,
    /// Theoretical vertical skew (`max_delay_gt - min_delay_gt`, in game ticks).
    pub skew_gt: u32,
}

/// Build a `bycl`-style dual-end vertical control fanout for a `width`-bit bus (typically
/// `32` bits, any multiple of 8 in `16..=32` supported, or `width = 16 / 24 / 32`) anchored
/// at `(x, y_base, z)` with outputs aligned at `(x, y_base + pitch.y_of_bit(bit), z + 4)`.
///
/// Architecture (for 32 bits, `mid = 16`):
/// - **Bottom half (`bits 0..16`, `Y = 0..30` packed / `0..33` byte-sliced)**:
///   Two chained 0-blister **2×1 `glow_riser_up`** byte risers (`bits 0..8` and `bits 8..16`)
///   climbing upward from `bottom_entry` (`y(0)`), tapped on every bit via zero-stub
///   `minecraft:target[power=0]` + repeater taps into `(x, y(bit), z + 4)`.
/// - **Top half (`bits 16..32`, `Y = 32..62` packed / `38..71` byte-sliced)**:
///   Two chained 0-tick **2×2 solid-concrete downward helices** (`bits 31..24` and
///   `bits 23..16`) descending from `top_entry` (`y(31)`), tapped on every bit into the
///   exact same `(x, y(bit), z + 4)` output column with matched tap latency.
/// - **Skew**: Within each half, the two 8-bit byte segments differ by only `4 gt`
///   (2 redstone ticks), vs `12 gt` for a single-ended bottom-to-top 32-bit chain —
///   cutting vertical control skew by **3×**!
/// - With [`DualEndDrive::SingleBottomWithExpressRiser`], an express 2×1 `glow_riser_up`
///   at `(x - 10, z - 5)` climbs `y(0) → y(width - 1)` to feed `top_entry`, while the bottom
///   branch is delay-equalized via [`BoardRouter::equalize_delay`] to match the express
///   riser's exact propagation delay.
#[allow(clippy::too_many_arguments)]
pub fn top_bottom_control_fanout(
    router: &mut BoardRouter,
    name: &str,
    x: i32,
    y_base: i32,
    z: i32,
    width: usize,
    pitch: BusPitch,
    drive: DualEndDrive,
) -> Result<DualFanoutEndpoints, HdlError> {
    if width < 16 || width > 32 || width % 8 != 0 {
        return Err(err(format!(
            "top_bottom_control_fanout {name}: width must be 16, 24, or 32 (got {width})"
        )));
    }
    let num_bytes = width / 8;
    let bottom_bytes = num_bytes / 2; // 1 for 16b, 1 for 24b, 2 for 32b
    let top_bytes = num_bytes - bottom_bytes; // 1 for 16b, 2 for 24b, 2 for 32b

    let mut outputs = vec![(0, 0, 0); width];
    let mut bit_delays = vec![0u32; width];

    // -------------------------------------------------------------------------
    // 1. Bottom half: `bottom_bytes` chained 0-blister 2x1 `glow_riser_up` segments
    //    at `(x, z)` with `entry_from = Dir::West`, `exit_to = Dir::West`.
    //    Because each byte spans 14 vertical blocks, `glow_riser_up` uses 0 blisters
    //    and places dust on `col 0 = (x, y_bit, z)` for every bit in the byte!
    // -------------------------------------------------------------------------
    let mut bottom_entry = (0, 0, 0);
    let mut prev_exit: Option<Point> = None;

    for byte_idx in 0..bottom_bytes {
        let bit_lo = byte_idx * 8;
        let bit_hi = bit_lo + 7;
        let y_lo = y_base + pitch.y_of_bit(bit_lo);
        let y_hi = y_base + pitch.y_of_bit(bit_hi);
        let seg_label = format!("{name}_bot_b{byte_idx}");

        let ep = router.glow_riser_up(&seg_label, x, z, y_lo, y_hi, Dir::West, Dir::West)?;
        if byte_idx == 0 {
            bottom_entry = ep.entry;
        }
        if let Some(pe) = prev_exit {
            // Connect previous byte's exit `(x - 2, y_prev_hi, z)` to this byte's entry `(x - 2, y_lo, z)`:
            // climb `dy` steps north along `x - 2`, then return flat south along `x - 3` (`2*dy + 1`
            // dust steps = 5 for Packed2, 11 for ByteSliced(5) -> 0 extra repeaters and power >= 4!).
            let dy = y_lo - pe.1;
            let bridge_label = format!("{name}_bot_link_{byte_idx}");
            router.tile.build.labels.insert(pe, bridge_label.clone());
            router
                .tile
                .build
                .labels
                .insert(ep.entry, bridge_label.clone());
            let mut pts = vec![
                pe,
                (pe.0, y_lo, z - dy),
                (pe.0 - 1, y_lo, z - dy),
                (pe.0 - 1, y_lo, z),
                ep.entry,
            ];
            pts.dedup();
            route_between_existing_dust(router, &bridge_label, &pts)?;
        }
        prev_exit = Some(ep.exit);

        // Tap all 8 bits on the south face of `col 0` (`x, y_bit, z`) via `TGT` + 2 repeaters
        // -> aligned power-15 output dust at `(x, y_bit, z + 4)`.
        // Segment arrival at `col 0`: byte 0 = 2 gt (entry rep), byte 1 = 6 gt (b0 entry + b0 exit + b1 entry).
        let seg_arr_gt = 2 + (byte_idx as u32) * 4;
        for within in 0..8 {
            let bit = bit_lo + within;
            let y = y_base + pitch.y_of_bit(bit);
            let tap_net = format!("{name}_out_{bit}");
            router.put((x, y, z + 1), TARGET)?;
            router.rep((x, y, z + 2), Dir::South.repeater_toward())?;
            router.rep((x, y, z + 3), Dir::South.repeater_toward())?;
            let out_p = (x, y, z + 4);
            put_labeled_dust(router, out_p, GLASS, &tap_net)?;
            outputs[bit] = out_p;
            bit_delays[bit] = seg_arr_gt + 4; // 2 tap repeaters = 4 gt
        }
    }

    // -------------------------------------------------------------------------
    // 2. Top half: `top_bytes` chained 0-tick 2x2 solid-concrete downward helices
    //    at `(x..=x+1, z-1..=z)`, descending from `y(width - 1)` down to `y(bottom_bytes * 8)`.
    //    Each 8-bit byte drops 14 vertical blocks (ss 15 -> 1) in 0 ticks and taps
    //    every bit into the exact same `(x, y(bit), z + 4)` output column!
    // -------------------------------------------------------------------------
    let y_top_all = y_base + pitch.y_of_bit(width - 1);
    let top_entry = (x - 2, y_top_all, z - 1);

    for step_idx in 0..top_bytes {
        let byte_idx = num_bytes - 1 - step_idx; // e.g. 3, then 2 for 32-bit
        let bit_hi = byte_idx * 8 + 7;
        let bit_lo = byte_idx * 8;
        let y_hi = y_base + pitch.y_of_bit(bit_hi);
        let y_lo = y_base + pitch.y_of_bit(bit_lo);
        let seg_label = format!("{name}_top_b{byte_idx}");

        // Entry into `(x, y_hi, z - 1)` via repeater at `(x - 1, y_hi, z - 1)`.
        if step_idx == 0 {
            put_labeled_dust(router, top_entry, GLASS, &seg_label)?;
        }
        router.rep((x - 1, y_hi, z - 1), Dir::East.repeater_toward())?;

        // Build 15-step (k = 0..=14) 2x2 solid-concrete downward helix:
        //   k % 4 == 0: (x,     y, z - 1)  [ss = 15, 11, 7, 3]
        //   k % 4 == 1: (x,     y, z    )  [ss = 14, 10, 6, 2]
        //   k % 4 == 2: (x + 1, y, z    )  [ss = 13,  9, 5, 1]
        //   k % 4 == 3: (x + 1, y, z - 1)  [ss = 12,  8, 4, -]
        for k in 0..=14i32 {
            let y = y_hi - k;
            let (hx, hz) = match k % 4 {
                0 => (x, z - 1),
                1 => (x, z),
                2 => (x + 1, z),
                _ => (x + 1, z - 1),
            };
            put_labeled_dust(router, (hx, y, hz), FLOOR, &seg_label)?;
        }

        // Tap all 8 bits (k = 0, 2, 4, 6, 8, 10, 12, 14) into `(x, y, z + 4)` with 2 repeaters (4 gt):
        // - k % 4 == 0 (`(x, y, z-1)` ss=15..3): west detour `(x-1, y, z-1)`? No, `(x-1, y_hi, z-1)` is entry rep!
        //   Wait: at `k == 0` (`y == y_hi`), `(x - 1, y_hi, z - 1)` is the entry repeater, so use `(x, y, z - 2)` ->
        //   `(x - 1, y, z - 2)`? No, `k = 12` has power 3, so `z-2` -> `x-1,z-2` -> `x-1,z-1` -> `x-1,z` is 4 dust (dies!).
        //   Instead: tap `k % 4 == 0` via NORTH `(x, y, z - 2)` -> `rep("south")`? No, even cleaner:
        //   tap `k == 0` directly from `top_entry`? No: rotate the 2x2 helix by 1 step so `k == 0` is at `(x, y_hi, z-1)`
        //   with entry rep on NORTH `(x, y_hi, z - 2)`! Wait: then `(x - 1, y, z - 1)` is 100% FREE on ALL levels `k = 0, 4, 8, 12`!
        //   Let's check! If we instead route `k % 4 == 0` (`(x, y, z-1)`):
        //   Wait: we ALREADY placed `rep((x - 1, y_hi, z - 1), East)` above — so for `k == 0`, `(x - 1, y_hi, z - 1)` is occupied!
        //   Fix: move `k = 0` entry rep to `(x, y_hi, z - 2)` (facing north, outputting south into `(x, y_hi, z - 1)`)?
        //   Wait: then `(x - 1, y, z - 1)` is 100% FREE at `k = 0, 4, 8, 12`!
        //   Let's trace `k % 4 == 0` with `(x - 1, y, z - 1)` free:
        //     `(x, y, z - 1)` [15,11,7,3] -> `(x - 1, y, z - 1)` [14,10,6,2] -> `(x - 1, y, z)` [13,9,5,1]
        //     -> `rep("north")` at `(x - 1, y, z + 1)` -> `(x - 1, y, z + 2)` [15] -> `(x, y, z + 2)` [14]
        //     -> `rep("north")` at `(x, y, z + 3)` -> `out` at `(x, y, z + 4)` [15]!
        //   Every single bit (`k = 0, 4, 8, 12` AND `k = 2, 6, 10, 14`) reaches `rep("north")` at `z + 1` with ss >= 1!
        let seg_arr_gt = 2 + (step_idx as u32) * 4;
        for within in 0..8usize {
            let k = (within * 2) as i32;
            let bit = bit_hi - within;
            let y = y_hi - k;
            let tap_net = format!("{name}_out_{bit}");
            if k == 0 {
                // At k == 0 (`y == y_hi`), `(x - 1, y_hi, z - 1)` is the entry repeater (already
                // outputs 15 to `(x, y_hi, z - 1)`), so tap `k == 0` via `z`? Wait: `(x, y_hi, z)`
                // is AIR at `y_hi` (k=1 is at `y_hi - 1`)!
                // Power at `(x, y_hi, z - 1)` = 15 -> `(x, y_hi, z)` [14] -> `rep("north")` at `(x, y_hi, z + 1)`
                // -> `(x, y_hi, z + 2)` [15] -> `rep("north")` at `(x, y_hi, z + 3)` -> `out(x, y_hi, z + 4)` [15]!
                // Check DRC: `(x, y_hi, z)` sits over `GLASS(x, y_hi - 1, z)`? NO — `k = 1` dust is at `(x, y_hi - 1, z)`!
                // So `(x, y_hi, z)` cannot have glass at `y_hi - 1`.
                // Tap `k == 0` via `(x + 1, y_hi, z - 1)` (k=3 is at `y_hi - 3`, 3 blocks below!) -> `(x + 1, y_hi, z)` [13] -> `rep(x + 1, y_hi, z + 1)`!
                // Check `(x + 1, y_hi, z)`: `k = 2` is at `(x + 1, y_hi - 2, z)` (2 blocks below -> `GLASS` at `y_hi - 1` is AIR! Clear!).
                put_labeled_dust(router, (x + 1, y, z - 1), GLASS, &seg_label)?;
                put_labeled_dust(router, (x + 1, y, z), GLASS, &seg_label)?;
                router.rep((x + 1, y, z + 1), Dir::South.repeater_toward())?;
                put_labeled_dust(router, (x + 1, y, z + 2), GLASS, &tap_net)?;
                put_labeled_dust(router, (x, y, z + 2), GLASS, &tap_net)?;
            } else if k % 4 == 0 {
                // k = 4, 8, 12: `(x, y, z - 1)` [11, 7, 3] -> `(x - 1, y, z - 1)` [10, 6, 2] -> `(x - 1, y, z)` [9, 5, 1]
                put_labeled_dust(router, (x - 1, y, z - 1), GLASS, &seg_label)?;
                put_labeled_dust(router, (x - 1, y, z), GLASS, &seg_label)?;
                router.rep((x - 1, y, z + 1), Dir::South.repeater_toward())?;
                put_labeled_dust(router, (x - 1, y, z + 2), GLASS, &tap_net)?;
                put_labeled_dust(router, (x, y, z + 2), GLASS, &tap_net)?;
            } else {
                // k = 2, 6, 10, 14: `(x + 1, y, z)` [13, 9, 5, 1] -> `rep("north")` at `(x + 1, y, z + 1)`
                router.rep((x + 1, y, z + 1), Dir::South.repeater_toward())?;
                put_labeled_dust(router, (x + 1, y, z + 2), GLASS, &tap_net)?;
                put_labeled_dust(router, (x, y, z + 2), GLASS, &tap_net)?;
            }
            router.rep((x, y, z + 3), Dir::South.repeater_toward())?;
            let out_p = (x, y, z + 4);
            put_labeled_dust(router, out_p, GLASS, &tap_net)?;
            outputs[bit] = out_p;
            bit_delays[bit] = seg_arr_gt + 4;
        }

        // If another top byte sits below this one, link `k = 14` (`(x + 1, y_lo, z)`, ss = 1)
        // east -> drop on `FLOOR` along `x + 3` -> return west at `z_ret` (`|dz| >= 2` north of `z - 1`)
        // -> south into next byte's entry repeater `(x - 1, y_next_hi, z - 1)`.
        if step_idx + 1 < top_bytes {
            let next_byte_hi_bit = (byte_idx - 1) * 8 + 7;
            let y_next_hi = y_base + pitch.y_of_bit(next_byte_hi_bit);
            let link_net = format!("{name}_top_link_{step_idx}");
            let dy = y_lo - y_next_hi; // 2 for Packed2, 5 for ByteSliced(5)
            let z_ret = (z - dy).min(z - 3); // always |dz| >= 2 north of z - 1

            // Extract power-15 east from `k = 14` at `(x + 1, y_lo, z)`:
            router.rep((x + 2, y_lo, z), Dir::East.repeater_toward())?;
            put_labeled_dust(router, (x + 3, y_lo, z), FLOOR, &link_net)?;
            // Drop `dy` blocks north along `x + 3` on conductive `FLOOR`:
            for s in 1..=dy {
                put_labeled_dust(router, (x + 3, y_lo - s, z - s), FLOOR, &link_net)?;
            }
            // If `z_ret < z - dy`, step north flat to `z_ret`:
            for zn in (z_ret..(z - dy)).rev() {
                put_labeled_dust(router, (x + 3, y_next_hi, zn), GLASS, &link_net)?;
            }
            // Walk west along `z_ret` from `x + 2` to `x - 2`:
            for xw in ((x - 2)..=(x + 2)).rev() {
                put_labeled_dust(router, (xw, y_next_hi, z_ret), GLASS, &link_net)?;
            }
            // Walk south along `x - 2` from `z_ret + 1` to `z - 1` (feeds entry rep at `x - 1, y_next_hi, z - 1`):
            for zs in (z_ret + 1)..=(z - 1) {
                put_labeled_dust(router, (x - 2, y_next_hi, zs), GLASS, &link_net)?;
            }
        }
    }

    // -------------------------------------------------------------------------
    // 3. Optional single-bottom express 2x1 `glow_riser_up` (`y(0) -> y(width-1)`)
    //    + wave-equalized bottom feed so BOTH halves launch on the exact same tick!
    // -------------------------------------------------------------------------
    let (unified_entry, express_riser, launch_delay_gt) = match drive {
        DualEndDrive::IndependentBottomAndTop => (None, None, 0u32),
        DualEndDrive::SingleBottomWithExpressRiser => {
            let y0 = y_base + pitch.y_of_bit(0);
            let y_top = y_base + pitch.y_of_bit(width - 1);
            // Express 2x1 glow_riser_up at `(x - 10, z - 5)` (entry West -> exit East),
            // completely clear of both bottom links (`z - 2`) and top links (`x - 2..x + 3`).
            let rx = x - 10;
            let rz = z - 5;
            let express_label = format!("{name}_express_up");
            let ep = router.glow_riser_up(&express_label, rx, rz, y0, y_top, Dir::West, Dir::East)?;

            // Route express riser exit `(rx + 3, y_top, rz)` -> `top_entry = (x - 2, y_top, z - 1)`.
            // Both endpoints sit behind stub/entry repeaters, so unify them onto `top_feed_label`.
            let top_feed_label = format!("{name}_express_top");
            router
                .tile
                .build
                .labels
                .insert(ep.exit, top_feed_label.clone());
            router
                .tile
                .build
                .labels
                .insert(top_entry, top_feed_label.clone());
            let top_pts = [ep.exit, (x - 2, y_top, rz), top_entry];
            let top_link_reps = route_between_existing_dust(router, &top_feed_label, &top_pts)?;
            let total_top_gt = ep.delay_gt + (top_link_reps as u32) * 2;

            // Unified bottom hub sits west of `ep.entry` at `(rx - 6, y0, rz)`.
            let hub = (rx - 6, y0, rz);
            let hub_net = format!("{name}_hub");
            put_labeled_dust(router, hub, GLASS, &hub_net)?;

            // Feed express riser entry `(rx - 2, y0, rz)` directly from `hub` (unified onto `hub_net`).
            router.tile.build.labels.insert(ep.entry, hub_net.clone());
            for hx in (hub.0 + 1)..ep.entry.0 {
                put_labeled_dust(router, (hx, y0, rz), GLASS, &hub_net)?;
            }

            // Feed `bottom_entry = (x - 2, y0, z)` from `hub` via a south turn with an isolating
            // repeater at `(hub.0, y0, rz + 1)`, then equalize delay on the straight east run!
            let bot_feed_label = format!("{name}_bot_eq");
            router
                .tile
                .build
                .labels
                .insert(bottom_entry, bot_feed_label.clone());
            let bot_pts = [hub, (hub.0, y0, z), bottom_entry];
            let bot_reps = route_between_existing_dust_with_first(router, &bot_feed_label, &bot_pts)?;
            let base_bot_gt = (bot_reps as u32) * 2;
            if total_top_gt > base_bot_gt {
                let need = total_top_gt - base_bot_gt;
                router.equalize_delay((hub.0 + 1, y0, z), 1, 0, need)?;
            }
            let final_launch_gt = total_top_gt.max(base_bot_gt);
            (Some(hub), Some(ep), final_launch_gt)
        }
    };

    let min_delay_gt = bit_delays.iter().copied().min().unwrap_or(0) + launch_delay_gt;
    let max_delay_gt = bit_delays.iter().copied().max().unwrap_or(0) + launch_delay_gt;
    let skew_gt = max_delay_gt - min_delay_gt;

    Ok(DualFanoutEndpoints {
        unified_entry,
        bottom_entry,
        top_entry,
        express_riser,
        outputs,
        min_delay_gt,
        max_delay_gt,
        skew_gt,
    })
}

// ============================================================================
// 4. target_tap_array: Deterministic N-Bit Parallel Target-Block Tap Array
// ============================================================================

/// Tap topology for [`target_tap_array`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TargetTapKind {
    /// Zero-stub side tap off a continuing `width`-bit Y-stacked bus running along `bus_axis`
    /// at `(x, y_base + pitch.y_of_bit(bit), z)`.
    ///
    /// Places `minecraft:target[power=0]` at `bus_pos + branch_dir`, followed by either a
    /// delay-1 repeater (`invert = false`) or a `redstone_wall_torch` (`invert = true`), and
    /// a readable power-15 output dust cell at `bus_pos + 3 * branch_dir`.
    StackedSideBranch {
        /// Vertical pitch of the Y-stacked trunk bus.
        pitch: BusPitch,
        /// Horizontal direction perpendicular to the trunk bus toward which branches exit.
        branch_dir: Dir,
        /// If `true`, emit a 1-voxel `target + wall_torch` inverter tap (`!bit`); otherwise a repeater tap (`bit`).
        invert: bool,
    },
    /// Parallel 2-block-pitch horizontal-to-vertical bus tap using `minecraft:target[power=0]`:
    /// `width` parallel horizontal dust lanes approaching along `approach_dir` at 2-block
    /// perpendicular pitch terminate into `minecraft:target[power=0]` blocks, each driving a
    /// compact 2×1 [`crate::routing::glow_riser_up`] climbing from `y_base` to `y_hi`.
    HorizontalToVertical {
        /// Horizontal direction along which the `width` parallel lanes travel into the targets.
        approach_dir: Dir,
        /// Target upper Y elevation for the vertical 2×1 `glow_riser_up` array (`y_hi > y_base`).
        y_hi: i32,
        /// Exit direction of the risers at `y_hi` (typically `approach_dir`).
        exit_dir: Dir,
    },
    /// Parallel 2-block-pitch under-bus tap off `width` continuing horizontal dust lanes at
    /// `y = y_base`: inserts a strongly-powered `repeater -> minecraft:target[power=0] -> repeater`
    /// tap inline on each upper lane (`y_base`), extracting a clean power-15 copy directly
    /// underneath (`y_base - 1 -> y_base - 2`) along `extract_dir` while leaving the continuing
    /// upper horizontal bus at full power 15 and exact 2-block pitch.
    HorizontalUnderTap {
        /// Horizontal direction along which both the continuing upper bus and lower tapped copies travel.
        extract_dir: Dir,
    },
}

/// Entry/trunk and tapped output contacts returned by [`target_tap_array`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TargetTapEndpoints {
    /// Trunk dust contact coordinates that feed each `minecraft:target[power=0]` block.
    pub tap_contacts: Vec<Point>,
    /// Coordinates of all placed `minecraft:target[power=0]` blocks.
    pub target_blocks: Vec<Point>,
    /// Power-15 output dust coordinates for all `width` tapped bits.
    pub outputs: Vec<Point>,
    /// Vertical riser endpoints if [`TargetTapKind::HorizontalToVertical`] was selected.
    pub risers: Vec<TowerEndpoints>,
    /// Propagation delay from each tap contact to its output in game ticks.
    pub delay_gt: u32,
}

/// Build a deterministic `width`-bit parallel `minecraft:target[power=0]` tap array at
/// 2-block pitch anchored at `(x, y_base, z)`.
///
/// - For [`TargetTapKind::StackedSideBranch`], bit `i` taps `(x, y_base + pitch.y_of_bit(i), z)`.
///   If trunk dust already exists at that coordinate it is reused without collision; otherwise
///   it is placed on [`GLASS`].
/// - For [`TargetTapKind::HorizontalToVertical`] and [`TargetTapKind::HorizontalUnderTap`],
///   the `width` lanes are spaced at **2-block pitch** perpendicular to `approach_dir` /
///   `extract_dir` (`+Z` when running along X, `+X` when running along Z).
#[allow(clippy::too_many_arguments)]
pub fn target_tap_array(
    router: &mut BoardRouter,
    prefix: &str,
    x: i32,
    y_base: i32,
    z: i32,
    width: usize,
    kind: TargetTapKind,
) -> Result<TargetTapEndpoints, HdlError> {
    if width == 0 {
        return Err(err(format!("target_tap_array {prefix}: width must be >= 1")));
    }

    let mut tap_contacts = Vec::with_capacity(width);
    let mut target_blocks = Vec::with_capacity(width);
    let mut outputs = Vec::with_capacity(width);
    let mut risers = Vec::new();
    let mut delay_gt = 2u32;

    match kind {
        TargetTapKind::StackedSideBranch {
            pitch,
            branch_dir,
            invert,
        } => {
            let (bdx, bdz) = branch_dir.delta();
            for bit in 0..width {
                let y = y_base + pitch.y_of_bit(bit);
                let contact = (x, y, z);
                let tgt = (x + bdx, y, z + bdz);
                let net = format!("{prefix}_{bit}");
                let out_p = if invert {
                    router.target_invert(&net, contact, tgt, branch_dir)?
                } else {
                    router.target_corner(&net, contact, tgt, branch_dir)?
                };
                tap_contacts.push(contact);
                target_blocks.push(tgt);
                outputs.push(out_p);
            }
        }
        TargetTapKind::HorizontalToVertical {
            approach_dir,
            y_hi,
            exit_dir,
        } => {
            if y_hi <= y_base {
                return Err(err(format!(
                    "target_tap_array {prefix}: y_hi ({y_hi}) must exceed y_base ({y_base})"
                )));
            }
            let (adx, adz) = approach_dir.delta();
            // Pitch axis is perpendicular to `approach_dir` at 2-block pitch (`GLOW_RISER_MIN_PITCH`).
            let (pdx, pdz) = if adx != 0 { (0, 2) } else { (2, 0) };
            let entry_from = approach_dir.opposite();

            for bit in 0..width {
                let lx = x + pdx * (bit as i32);
                let lz = z + pdz * (bit as i32);
                let contact = (lx, y_base, lz);
                let tgt = (lx + adx, y_base, lz + adz);
                let tap_net = format!("{prefix}_tap_{bit}");
                let riser_net = format!("{prefix}_riser_{bit}");

                // Reuse existing lane dust at `contact` if present; otherwise place on GLASS.
                if !router
                    .tile
                    .build
                    .cells
                    .get(&contact)
                    .is_some_and(|s| s.starts_with("minecraft:redstone_wire"))
                {
                    put_labeled_dust(router, contact, GLASS, &tap_net)?;
                }
                router.put(tgt, TARGET)?;
                // Repeater out of `tgt` drives `glow_riser_up`'s entry stub cleanly.
                let rep_p = (tgt.0 + adx, y_base, tgt.2 + adz);
                router.rep(rep_p, approach_dir.repeater_toward())?;

                // Compute `(rx, rz)` of the 2x1 `glow_riser_up` so its `entry` lands at `tgt + 2 * approach_dir`!
                // In `glow_riser_up`, `entry = col(start_col) + 2 * entry_from`, where `entry_from = -approach_dir`,
                // so `col(start_col) = entry + 2 * approach_dir`!
                let entry_want = (tgt.0 + 2 * adx, y_base, tgt.2 + 2 * adz);
                let (rx, rz) = match entry_from {
                    Dir::West => (entry_want.0 + 2, entry_want.2),
                    Dir::East => (entry_want.0 - 3, entry_want.2),
                    Dir::North => (entry_want.0, entry_want.2 + 2),
                    Dir::South => (entry_want.0, entry_want.2 - 3),
                };
                let ep = router.glow_riser_up(
                    &riser_net, rx, rz, y_base, y_hi, entry_from, exit_dir,
                )?;
                debug_assert_eq!(ep.entry, entry_want);

                delay_gt = 2 + ep.delay_gt;
                tap_contacts.push(contact);
                target_blocks.push(tgt);
                outputs.push(ep.exit);
                risers.push(ep);
            }
        }
        TargetTapKind::HorizontalUnderTap { extract_dir } => {
            let (edx, edz) = extract_dir.delta();
            let (pdx, pdz) = if edx != 0 { (0, 2) } else { (2, 0) };
            let rep_state = repeater(extract_dir.repeater_toward());

            for bit in 0..width {
                let lx = x + pdx * (bit as i32);
                let lz = z + pdz * (bit as i32);
                let rep_in = (lx - edx, y_base, lz - edz);
                let tgt = (lx, y_base, lz);
                let rep_out = (lx + edx, y_base, lz + edz);
                let lower_net = format!("{prefix}_sub_{bit}");

                // Inline strongly-powered `rep_in -> TARGET -> rep_out` on the upper lane (`y_base`),
                // cleanly replacing any pre-existing lane dust/floor at those 3 cells.
                router.tile.build.labels.remove(&rep_in);
                router
                    .tile
                    .build
                    .cells
                    .entry((rep_in.0, y_base - 1, rep_in.2))
                    .or_insert_with(|| GLASS.to_owned());
                router.tile.build.cells.insert(rep_in, rep_state.clone());

                router.tile.build.labels.remove(&tgt);
                router.tile.build.cells.remove(&(lx, y_base - 1, lz));
                router.tile.build.cells.insert(tgt, TARGET.to_owned());

                router.tile.build.labels.remove(&rep_out);
                router
                    .tile
                    .build
                    .cells
                    .entry((rep_out.0, y_base - 1, rep_out.2))
                    .or_insert_with(|| GLASS.to_owned());
                router.tile.build.cells.insert(rep_out, rep_state.clone());

                // Extract directly underneath strongly-powered `TARGET` at `(lx, y_base - 1, lz)`
                // (on conductive `FLOOR` at `y_base - 2`), step down to `(lx + edx, y_base - 2, lz + edz)`,
                // and drive out through a repeater at `(lx + 2*edx, y_base - 2, lz + 2*edz)`.
                let drop_top = (lx, y_base - 1, lz);
                let drop_bot = (lx + edx, y_base - 2, lz + edz);
                let sub_rep = (lx + 2 * edx, y_base - 2, lz + 2 * edz);
                let out_p = (lx + 3 * edx, y_base - 2, lz + 3 * edz);

                put_labeled_dust(router, drop_top, FLOOR, &lower_net)?;
                put_labeled_dust(router, drop_bot, GLASS, &lower_net)?;
                router.rep(sub_rep, extract_dir.repeater_toward())?;
                put_labeled_dust(router, out_p, GLASS, &lower_net)?;

                delay_gt = 4; // rep_in (2 gt) + sub_rep (2 gt)
                router
                    .timing
                    .record(NetTiming::new(&lower_net, 2, 0, 5, 4));
                tap_contacts.push((lx - 2 * edx, y_base, lz - 2 * edz));
                target_blocks.push(tgt);
                outputs.push(out_p);
            }
        }
    }

    Ok(TargetTapEndpoints {
        tap_contacts,
        target_blocks,
        outputs,
        risers,
        delay_gt,
    })
}

// ============================================================================
// Internal helpers
// ============================================================================

fn put_labeled_dust(
    router: &mut BoardRouter,
    p: Point,
    floor: &str,
    label: &str,
) -> Result<(), HdlError> {
    router.put((p.0, p.1 - 1, p.2), floor)?;
    router.put(p, DUST)?;
    router.tile.build.labels.insert(p, label.to_owned());
    Ok(())
}

/// Route interior points between two already-placed dust endpoints `pts[0]` and `pts[last]`,
/// placing repeaters automatically when dust age exceeds 13. Returns the number of repeaters placed.
fn route_between_existing_dust(
    router: &mut BoardRouter,
    name: &str,
    pts: &[Point],
) -> Result<usize, HdlError> {
    route_between_existing_dust_inner(router, name, pts, false)
}

fn route_between_existing_dust_with_first(
    router: &mut BoardRouter,
    name: &str,
    pts: &[Point],
) -> Result<usize, HdlError> {
    route_between_existing_dust_inner(router, name, pts, true)
}

fn route_between_existing_dust_inner(
    router: &mut BoardRouter,
    name: &str,
    pts: &[Point],
    force_first_rep: bool,
) -> Result<usize, HdlError> {
    let mut steps = vec![pts[0]];
    for pair in pts.windows(2) {
        let [(x, y, z), (a, b, c)] = [pair[0], pair[1]];
        let n = (x - a).abs() + (z - c).abs();
        if (x != a && z != c) || (b - y).abs() > n {
            return Err(err(format!("invalid segment in {name}: {pair:?}")));
        }
        for j in 1..=n {
            steps.push((
                x + (a - x).signum() * j,
                y + (b - y).signum() * j.min((b - y).abs()),
                z + (c - z).signum() * j,
            ));
        }
    }
    if steps.len() <= 2 {
        return Ok(0);
    }

    // Relabel start & end dust if needed? No — keep existing labels? Wait:
    // If start and end are on different labels (e.g. `bot_b0` and `bot_b1`), putting dust
    // directly adjacent to them would trigger `HorizontalDust` DRC unless we separate them
    // with a repeater OR share the net label!
    // Always place an isolating repeater at the first straight flat cell (or check labels):
    // Here we use the caller's `name` on interior dust and ensure start/end dust touching
    // interior dust is isolated by a repeater when labels differ!
    let start_lbl = router.tile.build.labels.get(&steps[0]).cloned();
    let end_lbl = router.tile.build.labels.get(steps.last().unwrap()).cloned();

    let mut age = 1usize; // `steps[0]` is dust at ss=15
    let mut reps = 0usize;
    let last_idx = steps.len() - 1;

    for j in 1..last_idx {
        let prev = steps[j - 1];
        let p = steps[j];
        let next = steps[j + 1];
        let dir = Dir::from_delta(p.0 - prev.0, p.2 - prev.2).unwrap();
        let next_dir = Dir::from_delta(next.0 - p.0, next.2 - p.2).unwrap();
        let straight = dir == next_dir;
        let flat = prev.1 == p.1 && next.1 == p.1;

        let need_start_iso = j == 1 && force_first_rep;
        let need_rep = flat && straight && (need_start_iso || age >= 13);
        if need_rep {
            router.rep(p, dir.repeater_toward())?;
            age = 0;
            reps += 1;
        } else {
            age += 1;
            if age > 15 {
                return Err(err(format!("bridge {name} exceeded strength 15 at {p:?}")));
            }
            let floor = if next.1 < p.1 { FLOOR } else { GLASS };
            // Use the matching endpoint label before the first repeater / after the last repeater
            // so `check_crosstalk` sees one clean contiguous net per wire segment!
            let lbl = if reps == 0 {
                start_lbl.as_deref().unwrap_or(name)
            } else {
                end_lbl.as_deref().unwrap_or(name)
            };
            put_labeled_dust(router, p, floor, lbl)?;
        }
    }

    // If `reps == 0` and `start_lbl != end_lbl`, unify the interior + end label to `start_lbl`
    // (or verify they are the same net!).
    if reps == 0 {
        if let Some(ref sl) = start_lbl {
            if end_lbl.as_deref() != Some(sl.as_str()) {
                // Place a repeater on the first flat straight interior slot to cleanly isolate labels!
                for j in 1..last_idx {
                    let prev = steps[j - 1];
                    let p = steps[j];
                    let next = steps[j + 1];
                    let dir = Dir::from_delta(p.0 - prev.0, p.2 - prev.2).unwrap();
                    let next_dir = Dir::from_delta(next.0 - p.0, next.2 - p.2).unwrap();
                    if dir == next_dir && prev.1 == p.1 && next.1 == p.1 {
                        router.tile.build.labels.remove(&p);
                        router
                            .tile
                            .build
                            .cells
                            .insert(p, repeater(dir.repeater_toward()));
                        // Relabel subsequent interior dust cells to `end_lbl`
                        if let Some(ref el) = end_lbl {
                            for &q in &steps[(j + 1)..last_idx] {
                                router.tile.build.labels.insert(q, el.clone());
                            }
                        }
                        reps += 1;
                        break;
                    }
                }
            }
        }
    }

    router
        .timing
        .record(NetTiming::new(name, reps, 0, last_idx, (reps as u32) * 2));
    Ok(reps)
}
