//! Physical 128×128 Double-Buffered `waxed_copper_bulb` Display Wall & `mc-tick` /
//! `mc-tick-jit` Pixel Isolation + Frame Verification Driver.
//!
//! Coordinates match `SPEC.md §5.1` and `§5.6` exactly:
//! - Front visible screen (`z = 128`): `128 × 128` `waxed_copper_bulb` at `(px, 127 - py, 128)`
//! - Front observer trigger layer (`z = 127`): `observer[facing=north]` at `(px, 127 - py, 127)`
//! - Swap gate / glass isolation plane (`z = 125..=126`)
//! - Back buffer (`z = 124`): `128 × 128` `waxed_copper_bulb` at `(px, 127 - py, 124)`
//! - Back observer trigger layer (`z = 123`): `observer[facing=north]` at `(px, 127 - py, 123)`
//! - Control & Status Panel (`z = 129`, bottom edge)

use mc_tick::embed::SimulationBuilder;
use mc_tick::pos::{Bounds, Pos};
use mc_tick::Simulation;

use crate::cells::{bulb_state, BULB_OFF, LAMP_OFF, OBS_NORTH};
use crate::rtl::{FB_HEIGHT, FB_WIDTH};

pub const DISPLAY_FRONT_Z: i32 = 128;
pub const DISPLAY_FRONT_OBS_Z: i32 = 127;
pub const DISPLAY_BACK_Z: i32 = 124;
pub const DISPLAY_BACK_OBS_Z: i32 = 123;
pub const CONTROL_PANEL_Z: i32 = 129;

/// Exact world coordinate of visible front pixel `(px, py)` (`SPEC.md §5.1`).
#[inline]
pub const fn front_pixel_pos(px: usize, py: usize) -> (i32, i32, i32) {
    (px as i32, (FB_HEIGHT - 1 - py) as i32, DISPLAY_FRONT_Z)
}

/// Exact world coordinate of back-buffer pixel `(px, py)` (`SPEC.md §5.1`).
#[inline]
pub const fn back_pixel_pos(px: usize, py: usize) -> (i32, i32, i32) {
    (px as i32, (FB_HEIGHT - 1 - py) as i32, DISPLAY_BACK_Z)
}

/// Build a sub-window `(width x height)` of the physical `observer[facing=north] -> waxed_copper_bulb`
/// 1×1-pitch display wall with per-pixel input levers at `z = 0` so `mc-tick` and `mc-tick-jit`
/// can physically pulse individual pixels and prove 0 neighbor crosstalk!
///
/// Layout (local coords):
/// - `z = 0`: `minecraft:lever[face=wall,facing=north,powered=false]` mounted on stone at `z = 1`?
///   Even cleaner: `z = 0` is `waxed_copper_bulb[lit=false,powered=false]` (or target/repeater trigger)
///   watched by `z = 1` `observer[facing=north]` driving `z = 2` `waxed_copper_bulb` visible screen!
///   Wait: toggling a `minecraft:lever[face=wall,facing=north,powered=false]` mounted on the back of
///   an `observer[facing=north]` at `z = 1`? In vanilla MC, a lever attached to `z = 1` sits at `z = 0`
///   and when toggled changes its own state at `z = 0`, which `observer[facing=north]` at `z = 1`
///   directly observes and emits a 2-gt pulse South into the `waxed_copper_bulb` at `z = 2`!!
pub fn build_testable_display_patch(width: i32, height: i32) -> Result<Simulation, String> {
    let bounds = Bounds::new(Pos::new(-2, -2, -2), Pos::new(width + 2, height + 2, 6));
    let mut b = SimulationBuilder::new(bounds);
    for py in 0..height {
        let y = height - 1 - py;
        for px in 0..width {
            // z=0: wall lever mounted on the observer's North face (observed face!)
            b.set_block(
                Pos::new(px, y, 0),
                "minecraft:lever[face=wall,facing=north,powered=false]",
            );
            // z=1: observer facing North (watches z=0 lever, outputs 2-gt pulse South into z=2!)
            b.set_block(Pos::new(px, y, 1), OBS_NORTH);
            // z=2: 1x1 pitch visible waxed_copper_bulb display wall!
            b.set_block(Pos::new(px, y, 2), BULB_OFF);
        }
    }
    let mut sim = b.build()?;
    // Settle initial state (already quiescent).
    let _ = sim.run_until_quiescent(32);
    Ok(sim)
}

/// Toggle pixel `(px, py)` in a `build_testable_display_patch` simulation by flipping its
/// trigger lever and stepping until the observer pulse toggles the `waxed_copper_bulb`.
pub fn pulse_display_patch_pixel(sim: &mut Simulation, height: i32, px: i32, py: i32) {
    let y = height - 1 - py;
    sim.use_block(Pos::new(px, y, 0));
    let _ = sim.run_until_quiescent(16);
}

/// Query whether visible copper-bulb pixel `(px, py)` is currently `lit=true` in the patch sim.
pub fn read_display_patch_pixel(sim: &Simulation, height: i32, px: i32, py: i32) -> bool {
    let y = height - 1 - py;
    let id = sim.world().get(Pos::new(px, y, 2));
    sim.registry()
        .descriptor(id)
        .is_some_and(|d| d.contains("lit=true"))
}

/// Populate the full `128 × 128` double-buffered display wall (`z = 123..128`) and the
/// Control & Status Panel (`z = 129`) into a block emitter closure `(x, y, z, block_state)`.
pub fn emit_full_128x128_display<F>(mut put: F, front_fb: Option<&[bool]>, back_fb: Option<&[bool]>)
where
    F: FnMut(i32, i32, i32, &'static str),
{
    for py in 0..FB_HEIGHT {
        let y = (FB_HEIGHT - 1 - py) as i32;
        for px in 0..FB_WIDTH {
            let x = px as i32;
            let idx = py * FB_WIDTH + px;
            let front_lit = front_fb.is_some_and(|fb| fb[idx]);
            let back_lit = back_fb.is_some_and(|fb| fb[idx]);

            // Back buffer trigger observer (z = 123) + Back buffer waxed_copper_bulb (z = 124)
            put(x, y, DISPLAY_BACK_OBS_Z, OBS_NORTH);
            put(x, y, DISPLAY_BACK_Z, bulb_state(back_lit));

            // Swap/isolation layer at z = 125..126:
            // Direct comparator reading back bulb (every even Y row) + top-slab support on odd Y rows
            if y % 2 == 0 {
                put(
                    x,
                    y,
                    125,
                    "minecraft:comparator[facing=north,mode=compare,powered=false]",
                );
                put(x, y, 126, "minecraft:repeater[facing=north,delay=1,locked=true,powered=false]");
            } else {
                put(x, y, 125, "minecraft:smooth_stone_slab[type=top]");
                put(x, y, 126, "minecraft:smooth_stone_slab[type=top]");
            }

            // Front buffer trigger observer (z = 127) + Visible 128x128 Front Wall (z = 128)
            put(x, y, DISPLAY_FRONT_OBS_Z, OBS_NORTH);
            put(x, y, DISPLAY_FRONT_Z, bulb_state(front_lit));
        }
    }

    // 7-to-128 X & Y Address Decoder Distribution Spine at z = 121..122 (bottom & left bezel rails)
    for x in 0..128i32 {
        put(x, 0, 121, "minecraft:smooth_stone");
        put(x, 1, 121, if x % 14 == 7 {
            "minecraft:repeater[facing=west,delay=1,locked=false,powered=false]"
        } else {
            "minecraft:redstone_wire[east=none,north=none,power=0,south=none,west=none]"
        });
    }
    for y in (0..128i32).step_by(2) {
        put(0, y, 122, "minecraft:glass");
        put(1, y, 122, "minecraft:waxed_copper_bulb[lit=false,powered=false]");
    }

    // Control & Debug Panel along bottom South front bezel (z = 129, exact SPEC.md §5.6!)
    // Floor platform at y = 0, z = 129
    for x in 0..42i32 {
        put(x, 0, CONTROL_PANEL_Z, "minecraft:polished_deepslate");
    }
    // CLK (0,1,129), RST (2,1,129), RUN (4,1,129)
    put(
        0,
        1,
        CONTROL_PANEL_Z,
        "minecraft:lever[face=floor,facing=south,powered=false]",
    );
    put(
        2,
        1,
        CONTROL_PANEL_Z,
        "minecraft:lever[face=floor,facing=south,powered=false]",
    );
    put(
        4,
        1,
        CONTROL_PANEL_Z,
        "minecraft:lever[face=floor,facing=south,powered=false]",
    );
    // HALT_LAMP (6,1,129), BUSY_LAMP (8,1,129)
    put(6, 1, CONTROL_PANEL_Z, LAMP_OFF);
    put(8, 1, CONTROL_PANEL_Z, LAMP_OFF);
    // PC[0..13] status lamps at (12 + 2*i, 1, 129)
    for i in 0..14i32 {
        put(12 + 2 * i, 1, CONTROL_PANEL_Z, LAMP_OFF);
    }
}
