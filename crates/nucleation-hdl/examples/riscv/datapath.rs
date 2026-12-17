//! 32-bit parallel RV32I execution datapath:
//! register file (32x32), operand muxes, 33-bit ALU + zero detector,
//! gated bitwise AND/OR, 32-bit logarithmic barrel shifter, 4-lane 256-byte Data RAM,
//! link gate, and wire-OR writeback return bus.
#![allow(dead_code)]

use crate::{
    ram_v2 as ram,
    vert::{spiral_drop_down, Dir},
    wire::{mirror, push_stair, Board, WiringResult, GLASS, SOLID},
};
use nucleation_hdl::{
    hardware::Point,
    pla::{repeater, DUST},
    Alu, BarrelShifter, Bitwise, CachePhys, Memory, MmioDisplay64, Mul32, WordMux,
};

pub const FILE_ORIGIN: Point = (0, 0, 0);
/// X-mirrored vertical-tower-compacted `DataRam` (`ram_v2`, 295x96x219, -157 blocks narrower!):
/// flows WEST (`X = 452 -> 158`, `Z = -270..-51`), exiting `ram.rdata` on its SOUTH face at `(158, 2*b, -88)`,
/// cutting 154 blocks (~26 gt) off `ram_wb` AND opening the entire northwest bay (`X = 0..154`) for L1 Cache!
pub const RAM_ORIGIN: Point = (396, 0, -198);
/// Coherent 16-line 32-bit direct-mapped L1 Write-Through Data Cache (50 gt read-hit!) in the northwest bay.
pub const CACHE_ORIGIN: Point = (28, 0, -126);
/// Procedural single-cycle 32-bit Radix-4 Booth + 4:2 CSA RV32M hardware multiplier,
/// 3D-stacked directly ABOVE Stage-1 `ctrl_rom`/`imm_rom` (`Y = -30`) to eliminate the east wing
/// and cut ~98 gt off the `mux -> mul -> wb -> file` critical path!
pub const MUL_ORIGIN: Point = (290, 0, 96);
/// Procedural 64x64 logical pixel (128x128 = 16,384 redstone lamps) MMIO display facing SOUTH.
pub const DISP_ORIGIN: Point = (604, 0, -200);
pub const WB_Z: i32 = 72;

/// Coordinates of register `reg` (`0..32`), bit `bit` (`0..32`), port copy `z in [2, -2]`
/// inside the 32x32 standard register file (`word_pitch(32) = 7`).
pub fn reg_storage_bit(reg: usize, bit: usize, port_z: i32) -> Point {
    (
        FILE_ORIGIN.0 + 7 * reg as i32,
        FILE_ORIGIN.1 + 2 * bit as i32,
        FILE_ORIGIN.2 + port_z,
    )
}

/// Coordinates of RAM byte `addr` (`0..256`), bit `bit` (`0..8`) on the assembled board
/// (accounts for `mirror(ram, -1, 1)` X-reflection).
pub fn ram_storage_bit(addr: usize, bit: usize) -> Point {
    let (x, y, z) = ram::storage_bit(addr, bit);
    (RAM_ORIGIN.0 - x, RAM_ORIGIN.1 + y, RAM_ORIGIN.2 + z)
}

/// Internal signal taps produced by `build_datapath` for `control.rs` to consume.
pub struct DatapathPins {
    /// `alu.y[31:0] == 0` at `Y = -2`.
    pub eq: Point,
    /// `alu.y[32]` (`lt_u`, unsigned `op_a < op_b`) at `Y = 64`.
    pub lt_u: Point,
    /// `op_a[31]` sign bit at `Y = 62`.
    pub op_a31: Point,
    /// `op_b[31]` sign bit at `Y = 62`.
    pub op_b31: Point,
    /// `alu.y[2..10]` (8-bit JALR word target) at `Y = 4..18`.
    pub jalr_target: [Point; 8],
    /// `alu.y[2]` (`ea[2]`, MMIO `0x100` vs `0x104` select) at `Y = 4`.
    pub ea2: Point,
    /// `alu.y[8]` (`ea[8]`, MMIO vs RAM select) at `Y = 16`.
    pub ea8: Point,
    /// Entry point on `wb[0]` (`Y = 0, Z = WB_Z`) for `slt_wb` (`or_into` target).
    pub slt_wb_target: Point,
}

/// Build a compact 32-bit vertical OR + inverter (`eq = !(OR of 32 bits)`) from
/// `bits[0..32]` arriving at `(x_in, 2*b, z_in)` (dust on `alu.y`).
/// Uses 4 solid descending 8-bit collectors (`Y = 0..14, 16..30, 32..46, 48..62`),
/// combines the 4 group outputs down a single stair to `Y = 0`, and inverts with a wall torch.
/// Returns the `eq` output dust coordinate at `(x_in + 22, -2, z_in + 10)`.
fn build_zero_detector(b: &mut Board, x_in: i32, z_in: i32) -> WiringResult<Point> {
    // Place the collector 10 blocks south of `z_in` (`Z = z_in + 10`, i.e., `Z = +7`..`+14`,
    // cleanly in the corridor between `alu` (`Z <= 3`) and `shift` (`Z >= 21`)!).
    let z_tap = z_in + 10; // z = +7 (alu.y is at z = -3)
    let z_stair = z_tap + 2; // z = +9 (group 8-bit collectors)
    let z_merge = z_stair + 2; // z = +11 (4-group final descent)

    let mut group_out = [0i32; 4];
    for g in 0..4 {
        let y_lo = 16 * g as i32;
        let y_hi = y_lo + 14;
        // Solid descending stair along `+X` from `(x_in + 2, y_hi, z_stair)` down to `y_lo` (14 steps + 1 repeater at step 8):
        let mut cx = x_in + 2;
        let mut cy = y_hi;
        let mut run = 0;
        b.on_solid((cx, cy, z_stair), DUST)?;
        // Tap bit `8*g + 7` (`y_hi`) onto `(cx, y_hi, z_stair)`:
        b.path(
            &format!("zd_b_{}_{}", g, 7),
            &[
                (x_in, y_hi, z_in),
                (x_in, y_hi, z_tap),
                (cx, y_hi, z_tap),
                (cx, y_hi, z_stair - 1),
            ],
            true,
            true,
        )?;
        for s in 0..14 {
            cx += 1;
            cy -= 1;
            b.on_solid((cx, cy, z_stair), DUST)?;
            if cy % 2 == 0 {
                let bit_in_g = (cy - y_lo) / 2;
                // Tap south from `(x_in, cy, z_in)` to `z_tap`, east to `cx`, south repeater into `(cx, cy, z_stair)`:
                b.path(
                    &format!("zd_b_{g}_{bit_in_g}"),
                    &[
                        (x_in, cy, z_in),
                        (x_in, cy, z_tap),
                        (cx, cy, z_tap),
                        (cx, cy, z_stair - 1),
                    ],
                    true,
                    true,
                )?;
            }
            run += 1;
            if run == 8 && s + 1 < 14 {
                cx += 1;
                b.on_solid((cx, cy, z_stair), &repeater("west"))?;
                cx += 1;
                b.on_solid((cx, cy, z_stair), DUST)?;
                run = 0;
            }
        }
        // Group `g` OR output sits at `(cx, y_lo, z_stair)`!
        group_out[g] = cx;
    }

    // Now combine the 4 group ORs at `(group_out[g], 16*g, z_stair)` down one descending stair on `z_merge`!
    // Group 3 starts at `(cx3, 48, z_merge)` and descends `-48` to `Y = 0` (`48 + 4*3 = 60` blocks in X)!
    // Wait: `cx` for each group is IDENTICAL (`x_in + 2 + 14 + 2 = x_in + 18`), so group 3 is at `Y = 48`,
    // group 2 at `Y = 32`, group 1 at `Y = 16`, group 0 at `Y = 0`!
    let x0 = group_out[3] + 2;
    let mut pts = vec![(group_out[3], 48, z_stair), (x0, 48, z_stair), (x0, 48, z_merge), (x0 + 2, 48, z_merge)];
    let mut cur = (x0 + 2, 48, z_merge);
    let mut land_x = [0i32; 4];
    for g in (0..3).rev() {
        // Descend 16 blocks (`10 + 3 + 6 = 19` in X) from `16*(g+1)` to `16*g`, plus 3-block flat landing so we can OR group `g` in cleanly!
        cur = push_stair(&mut pts, cur, -16, 1, 0);
        // Add 4-block flat landing: `+1` (dust), `+2` (repeater), `+3` (DUST = merge target!), `+4` (dust before next drop):
        pts.push((cur.0 + 4, 16 * g as i32, z_merge));
        land_x[g] = cur.0 + 3;
        cur = (cur.0 + 4, 16 * g as i32, z_merge);
    }
    b.path("zd_master", &pts, true, false)?;

    // Merge groups 2, 1, 0 into `zd_master` at `(land_x[g], 16*g, z_merge)` via `or_into`:
    for g in 0..3 {
        let y = 16 * g as i32;
        let target = (land_x[g], y, z_merge);
        // Ensure `target` is dust; if `path` happened to put a repeater at `land_x[g]`, shift by -1:
        let mx = if b.0.build.cells.get(&target).map(String::as_str) == Some(DUST) {
            land_x[g]
        } else {
            land_x[g] - 1
        };
        b.or_into(
            &format!("zd_grp_{g}"),
            &[
                (group_out[g], y, z_stair),
                (mx, y, z_stair),
                (mx, y, z_merge - 1),
            ],
            (mx, y, z_merge),
        )?;
    }

    // Invert the combined 32-bit OR at `(cur.0, 0, z_merge)` -> wall torch -> `eq` at `Y = -2`!
    // Repeater facing west at `(cur.0 + 1, 0, z_merge)` drives solid block at `(cur.0 + 2, 0, z_merge)`,
    // east-facing wall torch at `(cur.0 + 3, 0, z_merge)` drives dust at `(cur.0 + 4, 0, z_merge)` -> drop to `Y = -2`:
    b.on((cur.0 + 1, 0, z_merge), &repeater("west"))?;
    b.put((cur.0 + 2, 0, z_merge), SOLID)?;
    b.put((cur.0 + 2, -1, z_merge), GLASS)?;
    b.put(
        (cur.0 + 3, 0, z_merge),
        "minecraft:redstone_wall_torch[facing=east,lit=true]",
    )?;
    let eq_top = (cur.0 + 4, 0, z_merge);
    b.on(eq_top, DUST)?;
    let eq_out = (cur.0 + 8, -2, z_merge);
    b.path("zd_eq_drop", &[eq_top, (cur.0 + 6, 0, z_merge), eq_out], true, false)?;
    Ok(eq_out)
}

/// Place and wire the entire 32-bit execution datapath on `b`.
pub fn build_datapath(b: &mut Board) -> WiringResult<DatapathPins> {
    // 1. Place all 32-bit execution tiles at disjoint 3D coordinates:
    let file = Memory::register_file().word_width(32).depth(32).east_data().build()?.tile()?;
    let mux32 = WordMux::new(32).build()?.tile()?;
    let mux8 = WordMux::new(8).build()?.tile()?;
    let bit = Bitwise::new(32).build()?.tile()?;
    let alu = mirror(Alu::new().word_width(33).build()?.tile()?, 1, -1);
    let shift = BarrelShifter::new(32).build()?.tile()?;
    let ram = mirror(ram::build_ram_v2()?, -1, 1);
    let cache = CachePhys::new()
        .lines(16)
        .address_width(6)
        .word_width(32)
        .tile()?;
    let mul = Mul32::new().build()?.tile()?;
    let disp = MmioDisplay64::new().tile()?;

    b.0.place("file", &file, FILE_ORIGIN)?;
    b.0.place("mux_a", &mux32, (252, 0, 8))?;
    b.0.place("mux_b", &mirror(WordMux::new(32).build()?.tile()?, 1, -1), (252, 0, -8))?;
    b.0.place("bit", &bit, (290, 0, -26))?;
    b.0.place("alu", &alu, (316, 0, 0))?;
    b.0.place("alu_gate", &mux32, (392, 0, 0))?;
    b.0.place("shift", &shift, (300, 0, 26))?;
    b.0.place("ram", &ram, RAM_ORIGIN)?;
    b.0.place("cache", &cache, CACHE_ORIGIN)?;
    b.0.place("cache_gate", &mux32, (144, 0, -126))?;
    b.0.place("mul", &mul, MUL_ORIGIN)?;
    b.0.place("disp", &disp, DISP_ORIGIN)?;
    b.0.place("link_gate", &mux8, (240, 4, 78))?;

    // 2. Register file read ports -> operand muxes & RAM store data:
    //    Split `rs1` (`Z = +6` even, `+12` odd) and `rs2` (`Z = -6` even, `-12` odd) across `X = 224..242`
    //    so south writeback (`wb`) and north `ram.rdata` hop cleanly over `rs1`/`rs2` directly into east-side `file.data (218, y, 0)`!
    for bit_i in 0..32 {
        let y = 2 * bit_i as i32;
        let q0 = b.0.outputs["file.q0"][bit_i];
        let q1 = b.0.outputs["file.q1"][bit_i];
        let ma = b.0.inputs["mux_a.a"][bit_i];
        let mb = b.0.inputs["mux_b.a"][bit_i];
        if bit_i % 2 == 0 {
            b.path(
                &format!("rs1_{bit_i}"),
                &[q0, (240, y, 6), (240, y, ma.2), ma],
                true,
                true,
            )?;
            b.path(
                &format!("rs2_{bit_i}"),
                &[q1, (240, y, -6), (240, y, mb.2), mb],
                true,
                true,
            )?;
        } else {
            b.path(
                &format!("rs1_{bit_i}"),
                &[q0, (224, y, 6), (224, y, 12), (240, y, 12), (240, y, ma.2), ma],
                true,
                true,
            )?;
            b.path(
                &format!("rs2_{bit_i}"),
                &[q1, (224, y, -6), (224, y, -12), (240, y, -12), (240, y, mb.2), mb],
                true,
                true,
            )?;
        }
        // Tap `rs2` at `(242, y, -8)` (EAST of rejoin at 240, WEST of `imm_ex` at 246!) -> `ram.wdata` AND `disp.wdata`:
        let ram_wd = b.0.inputs["ram.wdata"][bit_i];
        let disp_wd = b.0.inputs["disp.wdata"][bit_i]; // (468, y, -200)
        b.path(
            &format!("rs2_ram_{bit_i}"),
            &[
                (242, y, -8),
                (242, y, -46),
                (462, y, -46),
                (462, y, ram_wd.2),
                ram_wd,
            ],
            true,
            true,
        )?;
        // 6-block stub from corner `(462, y, -198)` straight into 64x64 MMIO `disp.wdata` (`(478, y, -200)`):
        b.path(
            &format!("rs2_disp_{bit_i}"),
            &[(462, y, ram_wd.2), (462, y, disp_wd.2), disp_wd],
            true,
            true,
        )?;
        // Tap `rs2` at `(222, y, -6)` (WEST of `ram_wb` at 232/234 -> ZERO hops!) -> L1 `cache.wdata`:
        let cache_wd = b.0.inputs["cache.wdata"][bit_i]; // (27, y, -126)
        b.path(
            &format!("rs2_cache_{bit_i}"),
            &[
                (222, y, -6),
                (222, y, -46),
                (2, y, -46),
                (2, y, cache_wd.2),
                cache_wd,
            ],
            true,
            true,
        )?;
    }

    // 3. Operand B (`mux_b.y` at `(258, 2*b, -10)`) -> `alu.b` (`(308, 2*b, -3)`) & `bit.b` (`(288, 2*b, -26)`):
    //    Split into even bits at `Z = -10` and odd bits at `Z = -16` across `X = 260..278` so `op_a`
    //    can cross cleanly over `op_b` with 4-block vertical pitch and zero coupling!
    for bit_i in 0..32 {
        let y = 2 * bit_i as i32;
        let src = b.0.outputs["mux_b.y"][bit_i];
        let alu_b = b.0.inputs["alu.b"][bit_i];
        let bit_b = b.0.inputs["bit.b"][bit_i];
        // 3D-stacked `Mul32` at `(290, 0, 96)`: planar outer/inner pairing —
        // inner (EAST) `op_b` (`X = 270` even / `272` odd) turns EAST earlier at `Z = 92/90` -> `mul.a`,
        // outer (WEST) `op_a` (`X = 262` even / `264` odd) turns EAST later at `Z = 96/94` -> `mul.b`!
        let mul_a = b.0.inputs["mul.a"][bit_i]; // (290, y, 92)
        if bit_i % 2 == 0 {
            b.path(
                &format!("opb_{bit_i}"),
                &[src, (278, y, -10), (278, y, alu_b.2), alu_b],
                true,
                true,
            )?;
            b.path(
                &format!("opb_bit_{bit_i}"),
                &[(278, y, -10), (278, y, bit_b.2), bit_b],
                true,
                true,
            )?;
            b.path(
                &format!("opb_mul_{bit_i}"),
                &[
                    (270, y, -10),
                    (270, y, 7),
                    (270, y + 2, 9),
                    (270, y + 2, 11),
                    (270, y, 13),
                    (270, y, 69),
                    (270, y + 2, 71),
                    (270, y + 2, 73),
                    (270, y, 75),
                    (270, y, mul_a.2),
                    mul_a,
                ],
                true,
                true,
            )?;
        } else {
            b.path(
                &format!("opb_{bit_i}"),
                &[src, (260, y, -10), (260, y, -16), (278, y, -16), (278, y, alu_b.2), alu_b],
                true,
                true,
            )?;
            b.path(
                &format!("opb_bit_{bit_i}"),
                &[(278, y, -16), (278, y, bit_b.2), bit_b],
                true,
                true,
            )?;
            b.path(
                &format!("opb_mul_{bit_i}"),
                &[
                    (272, y, -16),
                    (272, y, 11),
                    (272, y + 2, 13),
                    (272, y + 2, 15),
                    (272, y, 17),
                    (272, y, 73),
                    (272, y + 2, 75),
                    (272, y + 2, 77),
                    (272, y, 79),
                    (272, y, 90),
                    (284, y, 90),
                    (284, y, mul_a.2),
                    mul_a,
                ],
                true,
                true,
            )?;
        }
    }

    // 4. Operand A (`mux_a.y` at `(258, 2*b, +10)`) -> `shift.a` (`(279, 2*b, +26)`),
    //    `alu.a` (`(308, 2*b, 0)`), `bit.a` (`(288, 2*b, -26)`), and `mul.b` (`(290, 2*b, 96)`):
    //    Split `opa_alu` into even (`Z = 10`) and odd (`Z = 14`) across `X = 260..274` for 4-block vertical clearance!
    for bit_i in 0..32 {
        let y = 2 * bit_i as i32;
        let src = b.0.outputs["mux_a.y"][bit_i];
        let alu_a = b.0.inputs["alu.a"][bit_i];
        let shift_a = b.0.inputs["shift.a"][bit_i];
        let bit_a = b.0.inputs["bit.a"][bit_i];
        let mul_b = b.0.inputs["mul.b"][bit_i]; // (290, y, 96)

        if bit_i % 2 == 0 {
            b.path(
                &format!("opa_alu_{bit_i}"),
                &[src, (278, y, 10), (278, y, alu_a.2), alu_a],
                true,
                true,
            )?;
            b.path(
                &format!("opa_mul_{bit_i}"),
                &[
                    (262, y, 10),
                    (262, y, 69),
                    (262, y + 2, 71),
                    (262, y + 2, 73),
                    (262, y, 75),
                    (262, y, mul_b.2),
                    mul_b,
                ],
                true,
                true,
            )?;
            // Hop +2 over `op_b` even (`Z = -10`, flat bridge `Z = -9..-11`), sail under `op_b` odd (`Z = -16`):
            b.path(
                &format!("opa_bit_{bit_i}"),
                &[
                    (266, y, 10),
                    (266, y, -7),
                    (266, y + 2, -9),
                    (266, y + 2, -11),
                    (266, y, -13),
                    (266, y, bit_a.2),
                    bit_a,
                ],
                true,
                true,
            )?;
        } else {
            b.path(
                &format!("opa_alu_{bit_i}"),
                &[
                    src,
                    (260, y, 10),
                    (260, y, 14),
                    (274, y, 14),
                    (274, y, 10),
                    (278, y, 10),
                    (278, y, alu_a.2),
                    alu_a,
                ],
                true,
                true,
            )?;
            b.path(
                &format!("opa_mul_{bit_i}"),
                &[
                    (264, y, 14),
                    (264, y, 73),
                    (264, y + 2, 75),
                    (264, y + 2, 77),
                    (264, y, 79),
                    (264, y, 94),
                    (284, y, 94),
                    (284, y, mul_b.2),
                    mul_b,
                ],
                true,
                true,
            )?;
            // Sail through `opa_alu` even (`Z = 10`) and `op_b` even (`Z = -10`), hop +2 over `op_b` odd (`Z = -16`):
            b.path(
                &format!("opa_bit_{bit_i}"),
                &[
                    (268, y, 14),
                    (268, y, -13),
                    (268, y + 2, -15),
                    (268, y + 2, -17),
                    (268, y, -19),
                    (268, y, bit_a.2),
                    bit_a,
                ],
                true,
                true,
            )?;
        }
        b.path(
            &format!("opa_sh_{bit_i}"),
            &[(276, y, 10), (276, y, shift_a.2), shift_a],
            true,
            true,
        )?;
    }

    // 5. Tap `op_b[0..5]` (from `alu.b` lead at `X = 280..288, Z = -3`) down to `Y = -12`
    //    and under `alu` into `shift.shamt[0..5]` (all `sh.0 >= 316 > x_south`, so all 5 go EAST planarly!):
    for k in 0..5 {
        let y = 2 * k as i32;
        let raw_x = 280 + 2 * (4 - k as i32);
        let tap_x = if b.0.build.cells.get(&(raw_x, y, -3)).map(String::as_str) == Some(DUST) {
            raw_x
        } else {
            raw_x - 1
        };
        let z_drop = -5 - 2 * k as i32;
        let sh = b.0.inputs["shift.shamt"][k]; // (sx >= 316, -4, 21), facing north
        let mut pts = vec![(tap_x, y, -3), (tap_x, y, z_drop), (tap_x + 2, y, z_drop)];
        let bot = push_stair(&mut pts, (tap_x + 2, y, z_drop), -(y + 12), 1, 0);
        let x_south = 306 + 2 * k as i32; // 306..314, all west of sh[0..5].0!
        let z_bus = 12 - 2 * k as i32;
        pts.push((x_south, -12, z_drop));
        pts.push((x_south, -12, z_bus));
        pts.push((sh.0, -12, z_bus));
        pts.push((sh.0, -12, 12));
        pts.push((sh.0, -4, 20));
        pts.push(sh);
        pts.dedup();
        b.path(&format!("shamt_{k}"), &pts, true, true)?;
        let _ = bot;
    }

    // 6. Connect `bit.y` -> `alu_gate.a` and `alu.y[0..32]` -> `alu_gate.b`:
    for bit_i in 0..32 {
        let y = 2 * bit_i as i32;
        let by = b.0.outputs["bit.y"][bit_i];
        let ay = b.0.outputs["alu.y"][bit_i];
        let aga = b.0.inputs["alu_gate.a"][bit_i];
        let agb = b.0.inputs["alu_gate.b"][bit_i];

        if bit_i % 2 == 0 {
            b.path(
                &format!("bity_{bit_i}"),
                &[by, (388, y, by.2), (388, y, aga.2), aga],
                true,
                true,
            )?;
        } else {
            b.path(
                &format!("bity_{bit_i}"),
                &[by, (380, y, by.2), (380, y, -8), (388, y, -8), (388, y, aga.2), aga],
                true,
                true,
            )?;
        }
        b.path(
            &format!("aluy_{bit_i}"),
            &[ay, (385, y, ay.2), (385, y, agb.2), agb],
            true,
            true,
        )?;
    }

    // 7. 32-bit zero detector on `alu.y[0..32]` tapped at `X = 359, Z = -3` (flat dust on `aluy`,
    //    completely EAST of `JALR_X` (`334..350`) so `jalr_tgt` drops south with zero collision!):
    //    Check: `aluy` starts at `(331, y, -3)` with `first=true, span=14` -> repeaters at `332, 347, 362, 377`.
    let eq = build_zero_detector(b, 359, -3)?;

    // 8. Tap `alu.y[0..8]` -> X-mirrored `ram.addr[0..8]` via 8 compact 3x3 `spiral_drop_down` towers
    //    at `Z = -11..-9` (completely SOUTH of `opb_mul` at `Z = -15`, dropping straight down to `Y = -38`/`-14`!):
    //    All 8 tap columns `tx + 1` (`359, 363, 355, 351, 346, 342, 338, 334`) are flat DUST on `aluy`
    //    and keep >= 2 blocks clearance from `eg_ea2` at `X = 366`!
    const RAM_TOWER_X: [i32; 8] = [358, 362, 354, 350, 345, 341, 337, 333];
    for k in 0..8 {
        let y = 2 * k as i32;
        let tx = RAM_TOWER_X[k];
        let xk = tx + 1;
        let dst = b.0.inputs["ram.addr"][k];
        let lbl = format!("ram_a{k}");
        if k < 2 {
            let (t_in, t_out) =
                spiral_drop_down(&mut b.0, &lbl, tx, -11, y, -38, Dir::South, Dir::North)?;
            // Entry at `(xk, y, -7)`, exit at `(xk, -38, -13)`:
            b.or_into(&lbl, &[(xk, y, -3), (xk, y, t_in.2 + 1)], t_in)?;
            let z_turn = -204 + 2 * k as i32; // k=0 (W, 359) -> -204 -> 442; k=1 (E, 363) -> -202 -> 446 — planar!
            let pts = vec![t_out, (xk, -38, z_turn), (dst.0, -38, z_turn)];
            b.feed_ram_bottom_pin(&lbl, &pts, dst)?;
        } else {
            let (t_in, t_out) =
                spiral_drop_down(&mut b.0, &lbl, tx, -11, y, -14, Dir::South, Dir::North)?;
            b.or_into(&lbl, &[(xk, y, -3), (xk, y, t_in.2 + 1)], t_in)?;
            let idx = (k - 2) as i32;
            let z_east = -34 - 2 * idx; // idx=0 (355, E) -> -34 (S); idx=5 (335, W) -> -44 (N)
            let x_lane = 464 - 2 * idx; // idx=0 -> 464 (E, outer); idx=5 -> 454 (W, inner)
            let z_north = -251 + 2 * idx; // idx=0 (dst=424, W) -> -251 (N, outer); idx=5 (dst=444, E) -> -241 (S, inner)
            let pts = vec![
                t_out,
                (xk, -14, z_east),
                (x_lane, -14, z_east),
                (x_lane, -14, z_north),
                (dst.0, -14, z_north),
                (dst.0, -14, -230),
                (dst.0, -9, -225),
                dst,
            ];
            b.path(&lbl, &pts, true, true)?;
            // Also branch `addr[2..8]` from `(xk, -14, -20)` into the open gap `xk - 2`, drop `-2` to `Y = -16`
            // (sailing cleanly under `ram_a` at `Y = -14`, south of `ram_v2` at `Z <= -51`!) -> WEST into L1 `cache.addr[0..6]`:
            let cdst = b.0.inputs["cache.addr"][idx as usize];
            let x_cw = -2 - 2 * idx; // -2, -4, -6, -8, -10, -12 (west of `cache` X >= 4!)
            let z_cw = -48 + 2 * idx; // idx=0 (E, 353) -> -48 (N) -> x_cw=-2 (E); idx=5 (W, 333) -> -38 (S) -> x_cw=-12 (W) — planar!
            if idx < 4 {
                // Index pins live at DISTINCT altitudes `Y = -9, -11, -13, -15` (`X = 10, 8, 6, 4`):
                // climb `-16 -> cdst.1` along `-X` on `z_cw` BEFORE turning north so all 4 lanes run at disjoint Y!
                let dy = cdst.1 - (-16);
                let mut cp = vec![
                    (xk, -14, -20),
                    (xk - 2, -14, -20),
                    (xk - 2, -16, -22),
                    (xk - 2, -16, z_cw),
                    (x_cw + dy.abs() + 2, -16, z_cw),
                    (x_cw + 2, cdst.1, z_cw),
                    (x_cw, cdst.1, z_cw),
                    (x_cw, cdst.1, cdst.2),
                    cdst,
                ];
                cp.dedup();
                b.path(&format!("cache_a{idx}"), &cp, true, true)?;
            } else {
                // Tag pins live at `Y = 0, 2`, `X = 20`, `Z = -164`: climb `-16 -> cdst.1` along `+X`!
                let z_tag = cdst.2 - 2 * (idx - 4); // -164 for bit 0 (Y=0), -166 for bit 1 (Y=2)
                let mut cp = vec![
                    (xk, -14, -20),
                    (xk - 2, -14, -20),
                    (xk - 2, -16, -22),
                    (xk - 2, -16, z_cw),
                    (x_cw, -16, z_cw),
                    (x_cw, -16, z_tag),
                    (x_cw + 2, -16, z_tag),
                ];
                push_stair(&mut cp, (x_cw + 2, -16, z_tag), cdst.1 - (-16), 1, 0);
                cp.push((cdst.0 - 3, cdst.1, z_tag));
                cp.push((cdst.0 - 3, cdst.1, cdst.2));
                cp.push(cdst);
                cp.dedup();
                b.path(&format!("cache_a{idx}"), &cp, true, true)?;
            }
        }
    }

    // 9. Ultra-Tight East-Side Writeback Merge (ZERO wraparound around `file`!):
    //    - `alu_gate.y` -> `(448, y, WB_Z)` -> westbound trunk along `Z = WB_Z = 66` -> hops `+2` over `rs1`
    //      at `X = 232` (even) / `X = 234` (odd) straight into east-side `file.data (218, y, 0)`!
    //    - `ram.rdata` (`(4, y, -88)`) -> `(4, y, -50)` -> east to `X = 232/234` -> hops `+2` over `rs2`
    //      straight into `or_into (232/234, y, 0)`!
    //    - `shift.y` (`X = 446`), `link_gate.y` (`X = 268`), and `slt_wb` (`X = 236`) wire-OR onto `wb` along `Z = WB_Z`!
    for bit_i in 0..32 {
        let y = 2 * bit_i as i32;
        let agy = b.0.outputs["alu_gate.y"][bit_i];
        let fdata = b.0.inputs["file.data"][bit_i]; // (218, y, 0), entering WEST
        let rdata = b.0.outputs["ram.rdata"][bit_i]; // (4, y, -88)
        let shy = b.0.outputs["shift.y"][bit_i];

        if bit_i % 2 == 0 {
            b.path(
                &format!("ag_wb_{bit_i}"),
                &[agy, (462, y, agy.2), (462, y, WB_Z)],
                true,
                false,
            )?;
        } else {
            b.path(
                &format!("ag_wb_{bit_i}"),
                &[agy, (456, y, agy.2), (456, y, 24), (462, y, 24), (462, y, WB_Z)],
                true,
                false,
            )?;
        }
        if bit_i % 2 == 0 {
            b.path(
                &format!("wb_{bit_i}"),
                &[
                    (462, y, WB_Z),
                    (232, y, WB_Z),
                    (232, y, 9),
                    (232, y + 2, 7),
                    (232, y + 2, 5),
                    (232, y, 3),
                    (232, y, 0),
                    fdata,
                ],
                true,
                true,
            )?;
            b.or_into(
                &format!("ram_wb_{bit_i}"),
                &[
                    rdata,
                    (rdata.0 - 2, y, rdata.2),
                    (rdata.0 - 2, y, -50),
                    (232, y, -50),
                    (232, y, -9),
                    (232, y + 2, -7),
                    (232, y + 2, -5),
                    (232, y, -3),
                    (232, y, -1),
                ],
                (232, y, 0),
            )?;
        } else {
            b.path(
                &format!("wb_{bit_i}"),
                &[
                    (462, y, WB_Z),
                    (276, y, WB_Z),
                    (276, y, WB_Z + 4),
                    (258, y, WB_Z + 4),
                    (258, y, WB_Z),
                    (234, y, WB_Z),
                    (234, y, 15),
                    (234, y + 2, 13),
                    (234, y + 2, 11),
                    (234, y, 9),
                    (234, y, 0),
                    fdata,
                ],
                true,
                true,
            )?;
            b.or_into(
                &format!("ram_wb_{bit_i}"),
                &[
                    rdata,
                    (rdata.0 - 2, y, rdata.2),
                    (rdata.0 - 2, y, -50),
                    (234, y, -50),
                    (234, y, -15),
                    (234, y + 2, -13),
                    (234, y + 2, -11),
                    (234, y, -9),
                    (234, y, -1),
                ],
                (234, y, 0),
            )?;
        }

        // Connect L1 `cache.rdata` -> `cache_gate.b` -> wire-OR onto `ram_wb` at `(156, y, -60)`!
        let crd = b.0.outputs["cache.rdata"][bit_i]; // (142, y, -126)
        let cgb = b.0.inputs["cache_gate.b"][bit_i];
        let cgy = b.0.outputs["cache_gate.y"][bit_i];
        b.path(&format!("cache_rd_{bit_i}"), &[crd, (cgb.0 - 2, y, crd.2), (cgb.0 - 2, y, cgb.2), cgb], true, true)?;
        b.or_into(
            &format!("cache_wb_{bit_i}"),
            &[cgy, (152, y, cgy.2), (152, y, -60), (155, y, -60)],
            (156, y, -60),
        )?;

        // Merge `shift.y` (`wb_shift ? shifted : 0`) at EVEN `X = 448` into `wb`:
        b.or_into(
            &format!("sh_wb_{bit_i}"),
            &[shy, (448, y, shy.2), (448, y, WB_Z - 1)],
            (448, y, WB_Z),
        )?;

        // Merge 3D-stacked `mul.y` (`(434, y, 117)`) 4 blocks east + straight NORTH 45 blocks into `(438, y, WB_Z)` (`8 gt` vs `54 gt`!):
        let muly = b.0.outputs["mul.y"][bit_i]; // (434, y, 117)
        b.or_into(
            &format!("mul_wb_{bit_i}"),
            &[muly, (438, y, muly.2), (438, y, WB_Z + 1)],
            (438, y, WB_Z),
        )?;
    }

    // Merge `link_gate.y[0..8]` (`PC_EX_P4[7:0]` -> `wb[2..10]`, `Y = 4..18`) at EVEN `X = 248` from SOUTH (`WB_Z + 1`):
    for k in 0..8 {
        let y = 4 + 2 * k as i32;
        let ly = b.0.outputs["link_gate.y"][k];
        b.or_into(
            &format!("link_wb_{k}"),
            &[ly, (248, y, ly.2), (248, y, WB_Z + 1)],
            (248, y, WB_Z),
        )?;
    }

    // Record key scalar/8-bit taps for `control.rs`:
    // `aluy` repeaters land at X = 332, 344, 356, 368, 380 -> all 8 `JALR_X` below are DUST and WEST of `zd` (`359`)!
    const JALR_X: [i32; 8] = [334, 336, 338, 340, 342, 346, 348, 350];
    let lt_u = b.0.outputs["alu.y"][32];
    let op_a31 = (284, 62, 0);
    let op_b31 = (275, 62, -16);
    let mut jalr_target = [(0, 0, 0); 8];
    for k in 0..8 {
        jalr_target[k] = (JALR_X[k], 4 + 2 * k as i32, -3);
    }

    Ok(DatapathPins {
        eq,
        lt_u,
        op_a31,
        op_b31,
        jalr_target,
        ea2: (364, 4, -3),
        ea8: (366, 16, -3),
        slt_wb_target: (238, 0, WB_Z),
    })
}
