//! v8 3-Stage Pipelined RV32IM Execution Datapath (Carry-Cancel ALU Edition):
//! - Register file (`file`, 32×32 east_data) read in Stage 2 (`RF`), written in Stage 3 (`WB`)
//! - Inline vertical 32-bit pipeline registers (`id_ex_a`, `id_ex_b`, `wb_last`, `imm_rf`, `imm_ex`)
//! - Inline 16-gt `WB -> EX` forwarding muxes (`fwd_a`, `fwd_b` via `FwdMux32`)
//! - Inline 30-gt 32-bit RV32I immediate generator (`inline_imm` via `InlineImmGen32`)
//! - 33-bit solid-state Carry-Cancel ALU (`CarryCancelAdder::alu(33)`) + zero detector,
//!   Bitwise AND/OR, BarrelShifter, 3D-stacked `Mul32`
//! - X-mirrored `ram_v2` + 50-gt coherent L1 `CachePhys`
//! - Ultra-thin 20-block-deep random-access 64×64 `MmioBarrelDisplay64` (`0x100` `we_lo`, `0x200+4*c` `we_hi + col_addr`)
#![allow(dead_code)]

use crate::{
    ram_v2 as ram,
    wire::{mirror, push_stair, Board, WiringResult, GLASS, SOLID},
};
use nucleation_hdl::{
    hardware::Point,
    pla::{repeater, DUST},
    routing::Dir,
    BarrelShifter, Bitwise, CachePhys, CarryCancelAdder, FwdMux32, InlineImmGen32, Memory,
    MmioBarrelDisplay64, Mul32, PipelineReg, WordMux,
};

/// Horizontal shift east of `file` creating a clean 56-block `RF → EX` pipeline + forwarding bay.
pub const DX: i32 = 32;

pub const FILE_ORIGIN: Point = (0, 0, 0);
/// X-mirrored compacted `DataRam` (`ram_v2`, flows WEST `X = 484 -> 190`, `Z = -270..-51`).
pub const RAM_ORIGIN: Point = (396 + DX, 0, -198);
/// Coherent 16-line 32-bit direct-mapped L1 Write-Through Data Cache (50 gt hit) in the northwest bay.
pub const CACHE_ORIGIN: Point = (28 + DX, 0, -126);
/// Single-cycle 32-bit Radix-4 Booth + 4:2 CSA RV32M hardware multiplier, 3D-stacked above Stage-1/2 control.
pub const MUL_ORIGIN: Point = (290 + DX, 0, 96);
/// Ultra-thin 20-block-deep random-access 64×64 MMIO barrel display (`X_IN = 518`, `wdata` at `Z = -198`, lamp face at `Z = -184`).
pub const DISP_ORIGIN: Point = (608, 0, -199);
/// Inline 32-bit RV32I immediate extractor + 2-stage inline `PipelineReg(32)` chain in the open NW bay.
pub const IMM_GEN_ORIGIN: Point = (100, 0, -76);
pub const IMM_RF_ORIGIN: Point = (132, 0, -74);
pub const IMM_EX_ORIGIN: Point = (142, 0, -74);
pub const WB_Z: i32 = 72;

pub fn reg_storage_bit(reg: usize, bit: usize, port_z: i32) -> Point {
    (
        FILE_ORIGIN.0 + 7 * reg as i32,
        FILE_ORIGIN.1 + 2 * bit as i32,
        FILE_ORIGIN.2 + port_z,
    )
}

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
    /// `alu.y[8]` (`ea[8]`, MMIO `0x100` `we_lo` select) at `Y = 16`.
    pub ea8: Point,
    /// `alu.y[9]` (`ea[9]`, MMIO `0x200+4*c` `we_hi` select) at `Y = 18`.
    pub ea9: Point,
    /// Entry point on `wb[0]` (`Y = 0, Z = WB_Z`) for `slt_wb` (`or_into` target).
    pub slt_wb_target: Point,
    /// Taps on `imm_ex.q[2..10]` (`Y = 4..18`, `X = 148`) for `pc_add.b`!
    pub imm_ex_pc_taps: [Point; 8],
}

/// Compact 32-bit vertical OR + inverter (`eq = !(OR of 32 bits)`) tapped from `alu.y`.
fn build_zero_detector(b: &mut Board, x_in: i32, z_in: i32) -> WiringResult<Point> {
    let z_tap = z_in + 10;
    let z_stair = z_tap + 2;
    let z_merge = z_stair + 2;

    let mut group_out = [0i32; 4];
    for g in 0..4 {
        let y_lo = 16 * g as i32;
        let y_hi = y_lo + 14;
        let mut cx = x_in + 2;
        let mut cy = y_hi;
        let mut run = 0;
        b.on_solid((cx, cy, z_stair), DUST)?;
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
            if run == 8 && s < 13 {
                cx += 1;
                b.rep((cx, cy, z_stair), "west")?;
                cx += 1;
                b.on_solid((cx, cy, z_stair), DUST)?;
                run = 0;
            }
        }
        group_out[g] = cx;
    }

    let x0 = group_out[3] + 2;
    let mut pts = vec![
        (group_out[3], 48, z_stair),
        (x0, 48, z_stair),
        (x0, 48, z_merge),
        (x0 + 2, 48, z_merge),
    ];
    let mut cur = (x0 + 2, 48, z_merge);
    let mut land_x = [0i32; 4];
    for g in (0..3).rev() {
        cur = push_stair(&mut pts, cur, -16, 1, 0);
        pts.push((cur.0 + 4, 16 * g as i32, z_merge));
        land_x[g] = cur.0 + 3;
        cur = (cur.0 + 4, 16 * g as i32, z_merge);
    }
    b.path("zd_master", &pts, true, false)?;

    for g in 0..3 {
        let y = 16 * g as i32;
        let target = (land_x[g], y, z_merge);
        let mx = if b.0.build.cells.get(&target).map(String::as_str) == Some(DUST) {
            land_x[g]
        } else {
            land_x[g] - 1
        };
        b.or_into(
            &format!("zd_grp_{g}"),
            &[(group_out[g], y, z_stair), (mx, y, z_stair), (mx, y, z_merge - 1)],
            (mx, y, z_merge),
        )?;
    }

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

/// Place and wire the entire v8 3-stage pipelined execution datapath on `b`.
pub fn build_datapath(b: &mut Board) -> WiringResult<DatapathPins> {
    // 1. Place all 32-bit execution, inline pipeline, forwarding, memory, and display tiles:
    let file = Memory::register_file().word_width(32).depth(32).east_data().build()?.tile()?;
    let pipe32 = PipelineReg::new(32).build()?.tile()?;
    let pipe32_m = mirror(PipelineReg::new(32).build()?.tile()?, 1, -1);
    let fwd32 = FwdMux32::new().build()?.tile()?;
    let fwd32_m = mirror(FwdMux32::new().build()?.tile()?, 1, -1);
    let mux32 = WordMux::new(32).build()?.tile()?;
    let mux32_m = mirror(WordMux::new(32).build()?.tile()?, 1, -1);
    let mux8 = WordMux::new(8).build()?.tile()?;
    let bit = Bitwise::new(32).build()?.tile()?;
    let alu = mirror(CarryCancelAdder::alu(33).build()?.tile()?, 1, -1);
    let shift = BarrelShifter::new(32).build()?.tile()?;
    let ram = mirror(ram::build_ram_v2()?, -1, 1);
    let cache = CachePhys::new().lines(16).address_width(6).word_width(32).tile()?;
    let mul = Mul32::new().build()?.tile()?;
    let disp = MmioBarrelDisplay64::new().tile()?;
    let inline_imm = InlineImmGen32::new().tile()?;

    b.place("file", &file, FILE_ORIGIN)?;
    // Inline Stage-2 -> Stage-3 32-bit pipeline registers + WB forwarding latch:
    b.place("wb_last", &pipe32, (234, 0, 0))?;
    b.place("id_ex_a", &pipe32, (234, 0, 14))?;
    b.place("id_ex_b", &pipe32_m, (234, 0, -14))?;
    // Inline 16-gt WB -> EX forwarding muxes:
    b.place("fwd_a", &fwd32, (258, 0, 10))?;
    b.place("fwd_b", &fwd32_m, (258, 0, -10))?;
    // Execution core shifted east by `DX = 32`:
    b.place("mux_a", &mux32, (252 + DX, 0, 8))?;
    b.place("mux_b", &mux32_m, (252 + DX, 0, -8))?;
    b.place("bit", &bit, (290 + DX, 0, -26))?;
    // 33-bit Carry-Cancel ALU placed at `X = 313 + DX` so `alu.y` exits at `(331 + DX, 2*b, -3)`:
    b.place("alu", &alu, (313 + DX, 0, 0))?;
    b.place("alu_gate", &mux32, (392 + DX, 0, 0))?;
    b.place("shift", &shift, (300 + DX, 0, 26))?;
    b.place("ram", &ram, RAM_ORIGIN)?;
    b.place("cache", &cache, CACHE_ORIGIN)?;
    b.place("cache_gate", &mux32, (144 + DX, 0, -126))?;
    b.place("mul", &mul, MUL_ORIGIN)?;
    b.place("disp", &disp, DISP_ORIGIN)?;
    b.place("link_gate", &mux8, (240 + DX, 4, 78))?;
    // Inline immediate generator + 2-stage inline immediate pipeline in the open NW bay:
    b.place("inline_imm", &inline_imm, IMM_GEN_ORIGIN)?;
    b.place("imm_rf", &pipe32, IMM_RF_ORIGIN)?;
    b.place("imm_ex", &pipe32, IMM_EX_ORIGIN)?;

    // 2. Stage-2 Register File read ports -> `id_ex_a`/`id_ex_b` -> `fwd_a`/`fwd_b` -> `mux_a`/`mux_b` & store buses:
    //    Split `rs1` (`Z = +6` even, `+12` odd) and `rs2` (`Z = -6` even, `-12` odd) across `X = 224..232`
    //    so south `wb` (`X = 228` even / `230` odd) and north `ram_wb` hop cleanly into `file.data (218, y, 0)`!
    for bit_i in 0..32 {
        let y = 2 * bit_i as i32;
        let q0 = b.0.outputs["file.q0"][bit_i]; // (222, y, 6)
        let q1 = b.0.outputs["file.q1"][bit_i]; // (222, y, -6)
        let id_a_d = b.0.inputs["id_ex_a.d"][bit_i]; // (234, y, 14)
        let id_a_q = b.0.outputs["id_ex_a.q"][bit_i]; // (237, y, 14)
        let id_b_d = b.0.inputs["id_ex_b.d"][bit_i]; // (234, y, -14)
        let id_b_q = b.0.outputs["id_ex_b.q"][bit_i]; // (237, y, -14)
        let wb_l_q = b.0.outputs["wb_last.q"][bit_i]; // (237, y, 0)

        let fa_reg = b.0.inputs["fwd_a.reg_val"][bit_i]; // (259, y, 20)
        let fa_ex = b.0.inputs["fwd_a.ex_fwd"][bit_i]; // (259, y, 12)
        let fa_y = b.0.outputs["fwd_a.y"][bit_i]; // (267, y, 16)
        let fb_reg = b.0.inputs["fwd_b.reg_val"][bit_i]; // (259, y, -20)
        let fb_ex = b.0.inputs["fwd_b.ex_fwd"][bit_i]; // (259, y, -12)
        let fb_y = b.0.outputs["fwd_b.y"][bit_i]; // (267, y, -16)

        let ma = b.0.inputs["mux_a.a"][bit_i]; // (283, y, 12)
        let mb = b.0.inputs["mux_b.a"][bit_i]; // (283, y, -12)

        // 2a. `file.q0/q1` -> `id_ex_a.d / id_ex_b.d` (preserving clean even/odd hop corridor at X = 228/230):
        if bit_i % 2 == 0 {
            b.path(
                &format!("rf_a_{bit_i}"),
                &[q0, (232, y, 6), (232, y, id_a_d.2), id_a_d],
                true,
                true,
            )?;
            b.path(
                &format!("rf_b_{bit_i}"),
                &[q1, (232, y, -6), (232, y, id_b_d.2), id_b_d],
                true,
                true,
            )?;
        } else {
            b.path(
                &format!("rf_a_{bit_i}"),
                &[q0, (224, y, 6), (224, y, 12), (232, y, 12), (232, y, id_a_d.2), id_a_d],
                true,
                true,
            )?;
            b.path(
                &format!("rf_b_{bit_i}"),
                &[q1, (224, y, -6), (224, y, -12), (232, y, -12), (232, y, id_b_d.2), id_b_d],
                true,
                true,
            )?;
        }

        // 2b. `id_ex_a.q -> fwd_a.reg_val`, `id_ex_b.q -> fwd_b.reg_val`, and `wb_last.q -> fwd_a/b.ex_fwd`:
        b.path(
            &format!("idex_fa_{bit_i}"),
            &[id_a_q, (241, y, id_a_q.2), (241, y, fa_reg.2), fa_reg],
            true,
            true,
        )?;
        b.path(
            &format!("idex_fb_{bit_i}"),
            &[id_b_q, (241, y, id_b_q.2), (241, y, fb_reg.2), fb_reg],
            true,
            true,
        )?;
        // Stem `wb_last.q` 2 blocks east to `(239, y, 0)` (power-15 dust), then branch south -> `fwd_a.ex_fwd`
        // and north -> `fwd_b.ex_fwd` (zero crossing with `id_ex` at `X = 241`!):
        b.path(&format!("wbl_stem_{bit_i}"), &[wb_l_q, (239, y, 0)], true, false)?;
        if bit_i == 0 {
            // Hop under `fwd_a/b`'s `y = 0` `sel_ex` trunk at `X = 253` (`z_local = 0..8`) via `Y = -2`:
            b.path(
                "wbl_fa_0",
                &[
                    (239, 0, 0),
                    (239, 0, fa_ex.2),
                    (249, 0, fa_ex.2),
                    (251, -2, fa_ex.2),
                    (255, -2, fa_ex.2),
                    (257, 0, fa_ex.2),
                    fa_ex,
                ],
                true,
                true,
            )?;
            b.path(
                "wbl_fb_0",
                &[
                    (239, 0, 0),
                    (239, 0, fb_ex.2),
                    (249, 0, fb_ex.2),
                    (251, -2, fb_ex.2),
                    (255, -2, fb_ex.2),
                    (257, 0, fb_ex.2),
                    fb_ex,
                ],
                true,
                true,
            )?;
        } else {
            b.path(
                &format!("wbl_fa_{bit_i}"),
                &[(239, y, 0), (239, y, fa_ex.2), fa_ex],
                true,
                true,
            )?;
            b.path(
                &format!("wbl_fb_{bit_i}"),
                &[(239, y, 0), (239, y, fb_ex.2), fb_ex],
                true,
                true,
            )?;
        }

        // 2c. `fwd_a.y -> mux_a.a` and `fwd_b.y -> mux_b.a` + forwarded `rs2` store data to `ram`, `disp`, `cache`:
        //     Note: Z-mirrored `mux_b` has `mux_b.a` at `Z = -8` and `mux_b.b` at `Z = -12`.
        b.path(
            &format!("fa_ma_{bit_i}"),
            &[fa_y, (270, y, fa_y.2), (270, y, ma.2), ma],
            true,
            true,
        )?;
        let ram_wd = b.0.inputs["ram.wdata"][bit_i]; // (484, y, -198)
        let disp_wd = b.0.inputs["disp.wdata"][bit_i]; // (518, y, -198)
        let cache_wd = b.0.inputs["cache.wdata"][bit_i]; // (59, y, -126)
        if bit_i % 2 == 0 {
            b.path(
                &format!("fb_mb_{bit_i}"),
                &[fb_y, (270, y, fb_y.2), (270, y, mb.2), mb],
                true,
                true,
            )?;
            // Hop `+2` over even `imm_ex` (`Z = -34`) at `X = 270`:
            b.path(
                &format!("rs2_ram_{bit_i}"),
                &[
                    (270, y, -16),
                    (270, y, -31),
                    (270, y + 2, -33),
                    (270, y + 2, -35),
                    (270, y, -37),
                    (270, y, -46),
                    (462 + DX, y, -46),
                    (462 + DX, y, ram_wd.2),
                    ram_wd,
                ],
                true,
                true,
            )?;
            b.path(
                &format!("rs2_cache_{bit_i}"),
                &[
                    (270, y, -46),
                    (268, y, -46),
                    (268, y, -42),
                    (2 + DX, y, -42),
                    (2 + DX, y, cache_wd.2),
                    cache_wd,
                ],
                true,
                true,
            )?;
        } else {
            b.path(
                &format!("fb_mb_{bit_i}"),
                &[fb_y, (272, y, fb_y.2), (272, y, mb.2), mb],
                true,
                true,
            )?;
            // Hop `+2` over odd `imm_ex` (`Z = -38`) at `X = 272`:
            b.path(
                &format!("rs2_ram_{bit_i}"),
                &[
                    (272, y, -16),
                    (272, y, -35),
                    (272, y + 2, -37),
                    (272, y + 2, -39),
                    (272, y, -41),
                    (272, y, -46),
                    (462 + DX, y, -46),
                    (462 + DX, y, ram_wd.2),
                    ram_wd,
                ],
                true,
                true,
            )?;
            b.path(
                &format!("rs2_cache_{bit_i}"),
                &[
                    (272, y, -46),
                    (150, y, -46),
                    (150, y, -42),
                    (2 + DX, y, -42),
                    (2 + DX, y, -88),
                    (DX - 2, y, -88),
                    (DX - 2, y, -106),
                    (2 + DX, y, -106),
                    (2 + DX, y, cache_wd.2),
                    cache_wd,
                ],
                true,
                true,
            )?;
        }
        b.path(
            &format!("rs2_disp_{bit_i}"),
            &[(462 + DX, y, ram_wd.2), disp_wd],
            true,
            true,
        )?;
    }

    // 2d. Inline immediate pipeline: `inline_imm.imm` -> `imm_rf.d` -> `imm_ex.d` -> `mux_b.b`:
    let mut imm_ex_pc_taps = [(0, 0, 0); 8];
    for bit_i in 0..32 {
        let y = 2 * bit_i as i32;
        let gen_o = b.0.outputs["inline_imm.imm"][bit_i]; // (126, y, -74)
        let rf_d = b.0.inputs["imm_rf.d"][bit_i]; // (132, y, -74)
        let rf_q = b.0.outputs["imm_rf.q"][bit_i]; // (135, y, -74)
        let ex_d = b.0.inputs["imm_ex.d"][bit_i]; // (142, y, -74)
        let ex_q = b.0.outputs["imm_ex.q"][bit_i]; // (145, y, -74)
        let mb_b = b.0.inputs["mux_b.b"][bit_i]; // (283, y, -12)

        b.path(&format!("imm_g2r_{bit_i}"), &[gen_o, rf_d], true, true)?;
        b.path(&format!("imm_r2e_{bit_i}"), &[rf_q, ex_d], true, true)?;

        // Route `imm_ex.q` east to `X = 160/162`, hop `+2` over split `rs2_cache` (`Z = -42/-46`),
        // sail EAST on `Z = -34` (even) / `-38` (odd) straight into `mux_b.b (283, y, -12)`!
        if bit_i % 2 == 0 {
            b.path(
                &format!("imm_ex_{bit_i}"),
                &[
                    ex_q,
                    (160, y, -74),
                    (160, y, -45),
                    (160, y + 2, -43),
                    (160, y + 2, -41),
                    (160, y, -39),
                    (160, y, -34),
                    (276, y, -34),
                    (276, y, mb_b.2),
                    mb_b,
                ],
                true,
                true,
            )?;
        } else {
            b.path(
                &format!("imm_ex_{bit_i}"),
                &[
                    ex_q,
                    (162, y, -74),
                    (162, y, -49),
                    (162, y + 2, -47),
                    (162, y + 2, -45),
                    (162, y, -43),
                    (162, y, -38),
                    (278, y, -38),
                    (278, y, mb_b.2),
                    mb_b,
                ],
                true,
                true,
            )?;
        }
        if (2..10).contains(&bit_i) {
            imm_ex_pc_taps[bit_i - 2] = (150, y, -74); // guaranteed DUST on `imm_ex_{bit_i}` (rep at 146, next at 161)!
        }
    }

    // 3. Operand B (`mux_b.y` at `(258 + DX, 2*b, -10)`) -> `alu.b`, `bit.b`, `mul.a`:
    for bit_i in 0..32 {
        let y = 2 * bit_i as i32;
        let src = b.0.outputs["mux_b.y"][bit_i];
        let alu_b = b.0.inputs["alu.b"][bit_i];
        let bit_b = b.0.inputs["bit.b"][bit_i];
        let mul_a = b.0.inputs["mul.a"][bit_i];
        if bit_i % 2 == 0 {
            b.path(
                &format!("opb_{bit_i}"),
                &[src, (278 + DX, y, -10), (278 + DX, y, alu_b.2), alu_b],
                true,
                true,
            )?;
            b.path(
                &format!("opb_bit_{bit_i}"),
                &[(278 + DX, y, -10), (278 + DX, y, bit_b.2), bit_b],
                true,
                true,
            )?;
            b.path(
                &format!("opb_mul_{bit_i}"),
                &[
                    (270 + DX, y, -10),
                    (270 + DX, y, 7),
                    (270 + DX, y + 2, 9),
                    (270 + DX, y + 2, 11),
                    (270 + DX, y, 13),
                    (270 + DX, y, 69),
                    (270 + DX, y + 2, 71),
                    (270 + DX, y + 2, 73),
                    (270 + DX, y, 75),
                    (270 + DX, y, mul_a.2),
                    mul_a,
                ],
                true,
                true,
            )?;
        } else {
            b.path(
                &format!("opb_{bit_i}"),
                &[
                    src,
                    (260 + DX, y, -10),
                    (260 + DX, y, -16),
                    (278 + DX, y, -16),
                    (278 + DX, y, alu_b.2),
                    alu_b,
                ],
                true,
                true,
            )?;
            b.path(
                &format!("opb_bit_{bit_i}"),
                &[(278 + DX, y, -16), (278 + DX, y, bit_b.2), bit_b],
                true,
                true,
            )?;
            b.path(
                &format!("opb_mul_{bit_i}"),
                &[
                    (272 + DX, y, -16),
                    (272 + DX, y, 11),
                    (272 + DX, y + 2, 13),
                    (272 + DX, y + 2, 15),
                    (272 + DX, y, 17),
                    (272 + DX, y, 73),
                    (272 + DX, y + 2, 75),
                    (272 + DX, y + 2, 77),
                    (272 + DX, y, 79),
                    (272 + DX, y, 90),
                    (284 + DX, y, 90),
                    (284 + DX, y, mul_a.2),
                    mul_a,
                ],
                true,
                true,
            )?;
        }
    }

    // 4. Operand A (`mux_a.y` at `(258 + DX, 2*b, +10)`) -> `shift.a`, `alu.a`, `bit.a`, `mul.b`:
    for bit_i in 0..32 {
        let y = 2 * bit_i as i32;
        let src = b.0.outputs["mux_a.y"][bit_i];
        let alu_a = b.0.inputs["alu.a"][bit_i];
        let shift_a = b.0.inputs["shift.a"][bit_i];
        let bit_a = b.0.inputs["bit.a"][bit_i];
        let mul_b = b.0.inputs["mul.b"][bit_i];

        if bit_i % 2 == 0 {
            b.path(
                &format!("opa_alu_{bit_i}"),
                &[src, (278 + DX, y, 10), (278 + DX, y, alu_a.2), alu_a],
                true,
                true,
            )?;
            b.path(
                &format!("opa_mul_{bit_i}"),
                &[
                    (262 + DX, y, 10),
                    (262 + DX, y, 69),
                    (262 + DX, y + 2, 71),
                    (262 + DX, y + 2, 73),
                    (262 + DX, y, 75),
                    (262 + DX, y, mul_b.2),
                    mul_b,
                ],
                true,
                true,
            )?;
            b.path(
                &format!("opa_bit_{bit_i}"),
                &[
                    (266 + DX, y, 10),
                    (266 + DX, y, -7),
                    (266 + DX, y + 2, -9),
                    (266 + DX, y + 2, -11),
                    (266 + DX, y, -13),
                    (266 + DX, y, bit_a.2),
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
                    (260 + DX, y, 10),
                    (260 + DX, y, 14),
                    (274 + DX, y, 14),
                    (274 + DX, y, 10),
                    (278 + DX, y, 10),
                    (278 + DX, y, alu_a.2),
                    alu_a,
                ],
                true,
                true,
            )?;
            b.path(
                &format!("opa_mul_{bit_i}"),
                &[
                    (264 + DX, y, 14),
                    (264 + DX, y, 73),
                    (264 + DX, y + 2, 75),
                    (264 + DX, y + 2, 77),
                    (264 + DX, y, 79),
                    (264 + DX, y, 94),
                    (284 + DX, y, 94),
                    (284 + DX, y, mul_b.2),
                    mul_b,
                ],
                true,
                true,
            )?;
            b.path(
                &format!("opa_bit_{bit_i}"),
                &[
                    (268 + DX, y, 14),
                    (268 + DX, y, -13),
                    (268 + DX, y + 2, -15),
                    (268 + DX, y + 2, -17),
                    (268 + DX, y, -19),
                    (268 + DX, y, bit_a.2),
                    bit_a,
                ],
                true,
                true,
            )?;
        }
        b.path(
            &format!("opa_sh_{bit_i}"),
            &[(276 + DX, y, 10), (276 + DX, y, shift_a.2), shift_a],
            true,
            true,
        )?;
    }

    // 5. Tap `op_b[0..5]` -> `shift.shamt[0..5]`:
    for k in 0..5 {
        let y = 2 * k as i32;
        let raw_x = 280 + DX + 2 * (4 - k as i32);
        let tap_x = if b.0.build.cells.get(&(raw_x, y, -3)).map(String::as_str) == Some(DUST) {
            raw_x
        } else {
            raw_x - 1
        };
        let z_drop = -5 - 2 * k as i32;
        let sh = b.0.inputs["shift.shamt"][k];
        let mut pts = vec![(tap_x, y, -3), (tap_x, y, z_drop), (tap_x + 2, y, z_drop)];
        let _ = push_stair(&mut pts, (tap_x + 2, y, z_drop), -(y + 12), 1, 0);
        let x_south = 306 + DX + 2 * k as i32;
        let z_bus = 12 - 2 * k as i32;
        pts.push((x_south, -12, z_drop));
        pts.push((x_south, -12, z_bus));
        pts.push((sh.0, -12, z_bus));
        pts.push((sh.0, -12, 12));
        pts.push((sh.0, -4, 20));
        pts.push(sh);
        pts.dedup();
        b.path(&format!("shamt_{k}"), &pts, true, true)?;
    }

    // 6. Connect `bit.y` -> `alu_gate.a` and `alu.y[0..32]` -> `alu_gate.b`:
    for bit_i in 0..32 {
        let y = 2 * bit_i as i32;
        let by = b.0.outputs["bit.y"][bit_i];
        let ay = b.0.outputs["alu.y"][bit_i];
        let aga = b.0.inputs["alu_gate.a"][bit_i];
        let agb = b.0.inputs["alu_gate.b"][bit_i];

        if bit_i % 2 == 0 {
            b.path(&format!("bity_{bit_i}"), &[by, (388 + DX, y, by.2), (388 + DX, y, aga.2), aga], true, true)?;
        } else {
            b.path(
                &format!("bity_{bit_i}"),
                &[by, (380 + DX, y, by.2), (380 + DX, y, -8), (388 + DX, y, -8), (388 + DX, y, aga.2), aga],
                true,
                true,
            )?;
        }
        b.path(&format!("aluy_{bit_i}"), &[ay, (385 + DX, y, ay.2), (385 + DX, y, agb.2), agb], true, true)?;
    }

    // 7. 32-bit zero detector on `alu.y[0..32]` tapped at `X = 359 + DX, Z = -3`:
    let eq = build_zero_detector(b, 359 + DX, -3)?;

    // 8. Tap `alu.y[0..8]` -> `ram.addr[0..8]`, `cache.addr[0..6]`, AND `disp.col_addr[0..6]`!
    const RAM_TOWER_X: [i32; 8] = [358, 362, 354, 350, 345, 341, 337, 333];
    for k in 0..8 {
        let y = 2 * k as i32;
        let tx = RAM_TOWER_X[k] + DX;
        let xk = tx + 1;
        let dst = b.0.inputs["ram.addr"][k];
        let lbl = format!("ram_a{k}");
        if k < 2 {
            let ep = b.spiral_drop_down(&lbl, tx, -11, y, -38, Dir::South, Dir::North)?;
            b.or_into(&lbl, &[(xk, y, -3), (xk, y, ep.entry.2 + 1)], ep.entry)?;
            let z_turn = -204 + 2 * k as i32;
            let pts = vec![ep.exit, (xk, -38, z_turn), (dst.0, -38, z_turn)];
            b.feed_ram_bottom_pin(&lbl, &pts, dst)?;
        } else {
            let ep = b.spiral_drop_down(&lbl, tx, -11, y, -14, Dir::South, Dir::North)?;
            b.or_into(&lbl, &[(xk, y, -3), (xk, y, ep.entry.2 + 1)], ep.entry)?;
            let idx = (k - 2) as i32;
            let z_east = -34 - 2 * idx;
            let x_lane = 464 + DX - 2 * idx; // 496, 494, 492, 490, 488, 486
            let z_north = -251 + 2 * idx;
            let pts = vec![
                ep.exit,
                (xk, -14, z_east),
                (x_lane, -14, z_east),
                (x_lane, -14, z_north),
                (dst.0, -14, z_north),
                (dst.0, -14, -230),
                (dst.0, -9, -225),
                dst,
            ];
            // Even period 14 on `ram_a` -> guarantees safe dust taps for `disp.col_addr[0..6]`!
            b.path_with_span(&lbl, &pts, true, true, 13)?;

            // Branch `alu.y[2..8]` -> `disp.col_addr[0..6]` (`X = 518, Z = -194, Y = -5/-9/-13/-19/-23/-27`):
            // Tap `ram_a` right after `ep.exit` at `(xk, -14, -16)` (4-5 block X spacing!), step +2 east to `xk + 2`,
            // drop `-6` to `Y = -20` (6 blocks BELOW all `ram_a` at `Y = -14`!), sail EAST to `X = 500 + 2*idx`,
            // climb/drop going NORTH to `ddst.1`, and enter `disp.col_addr[idx]`!
            let ddst = b.0.inputs["disp.col_addr"][idx as usize];
            let z_disp = -170 - 2 * idx; // -170..-180
            let z_run = -22 - 2 * idx; // -22..-32 (southmost -> eastmost x_n = 510!)
            let x_n = 510 - 2 * idx; // 510, 508, 506, 504, 502, 500 — 100% planar!
            let mut dp = vec![
                (xk, -14, -16),
                (xk + 2, -14, -16),
                (xk + 2, -20, -22),
                (xk + 2, -20, z_run),
                (x_n, -20, z_run),
                (x_n, -20, -40 - 2 * idx),
            ];
            let dy_d = ddst.1 - (-20);
            if dy_d != 0 {
                let _ = push_stair(&mut dp, (x_n, -20, -40 - 2 * idx), dy_d, 0, -1);
            }
            dp.push((x_n, ddst.1, z_disp));
            dp.push((ddst.0 - 2, ddst.1, z_disp));
            dp.push((ddst.0 - 2, ddst.1, ddst.2));
            dp.push(ddst);
            dp.dedup();
            b.path(&format!("disp_ca{idx}"), &dp, true, true)?;

            // Branch `addr[2..8]` -> L1 `cache.addr[0..6]`:
            let cdst = b.0.inputs["cache.addr"][idx as usize];
            let x_cw = -2 + DX - 2 * idx; // 30, 28, 26, 24, 22, 20
            let z_cw = -48 + 2 * idx;
            if idx < 4 {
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
                let z_tag = cdst.2 - 2 * (idx - 4);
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

    // 9. East-side writeback merge (`wb` -> `file.data (218, y, 0)` AND tapped into `wb_last.d (234, y, 0)`!):
    for bit_i in 0..32 {
        let y = 2 * bit_i as i32;
        let agy = b.0.outputs["alu_gate.y"][bit_i];
        let fdata = b.0.inputs["file.data"][bit_i]; // (218, y, 0)
        let wb_l_d = b.0.inputs["wb_last.d"][bit_i]; // (234, y, 0)
        let rdata = b.0.outputs["ram.rdata"][bit_i]; // (190, y, -88)
        let shy = b.0.outputs["shift.y"][bit_i];

        if bit_i % 2 == 0 {
            b.path(&format!("ag_wb_{bit_i}"), &[agy, (462 + DX, y, agy.2), (462 + DX, y, WB_Z)], true, false)?;
            b.path(
                &format!("wb_{bit_i}"),
                &[
                    (462 + DX, y, WB_Z),
                    (228, y, WB_Z),
                    (228, y, 9),
                    (228, y + 2, 7),
                    (228, y + 2, 5),
                    (228, y, 3),
                    (228, y, 0),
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
                    (rdata.0 - 2, y, -52),
                    (228, y, -52),
                    (228, y, -45),
                    (228, y + 2, -43),
                    (228, y + 2, -41),
                    (228, y, -39),
                    (228, y, -37),
                    (228, y + 2, -35),
                    (228, y + 2, -33),
                    (228, y, -31),
                    (228, y, -9),
                    (228, y + 2, -7),
                    (228, y + 2, -5),
                    (228, y, -3),
                    (228, y, -1),
                ],
                (228, y, 0),
            )?;
            // Tap merged `wb` at `(228, y, 0)` -> 6 blocks straight EAST into `wb_last.d (234, y, 0)`!
            b.path(&format!("wb_to_last_{bit_i}"), &[(228, y, 0), wb_l_d], true, true)?;
        } else {
            b.path(
                &format!("ag_wb_{bit_i}"),
                &[agy, (456 + DX, y, agy.2), (456 + DX, y, 24), (462 + DX, y, 24), (462 + DX, y, WB_Z)],
                true,
                false,
            )?;
            b.path(
                &format!("wb_{bit_i}"),
                &[
                    (462 + DX, y, WB_Z),
                    (276 + DX, y, WB_Z),
                    (276 + DX, y, WB_Z + 4),
                    (258 + DX, y, WB_Z + 4),
                    (258 + DX, y, WB_Z),
                    (230, y, WB_Z),
                    (230, y, 15),
                    (230, y + 2, 13),
                    (230, y + 2, 11),
                    (230, y, 9),
                    (230, y, 0),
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
                    (rdata.0 - 2, y, -52),
                    (230, y, -52),
                    (230, y, -49),
                    (230, y + 2, -47),
                    (230, y + 2, -45),
                    (230, y, -43),
                    (230, y, -41),
                    (230, y + 2, -39),
                    (230, y + 2, -37),
                    (230, y, -35),
                    (230, y, -15),
                    (230, y + 2, -13),
                    (230, y + 2, -11),
                    (230, y, -9),
                    (230, y, -1),
                ],
                (230, y, 0),
            )?;
            b.path(&format!("wb_to_last_{bit_i}"), &[(230, y, 0), wb_l_d], true, true)?;
        }

        // L1 `cache.rdata` -> `cache_gate.b` -> wire-OR onto `ram_wb` at `(188, y, -60)`:
        let crd = b.0.outputs["cache.rdata"][bit_i];
        let cgb = b.0.inputs["cache_gate.b"][bit_i];
        let cgy = b.0.outputs["cache_gate.y"][bit_i];
        b.path(&format!("cache_rd_{bit_i}"), &[crd, (cgb.0 - 2, y, crd.2), (cgb.0 - 2, y, cgb.2), cgb], true, true)?;
        b.or_into(
            &format!("cache_wb_{bit_i}"),
            &[cgy, (152 + DX, y, cgy.2), (152 + DX, y, -60), (155 + DX, y, -60)],
            (156 + DX, y, -60),
        )?;

        // `shift.y` -> `wb` at `(448 + DX, y, WB_Z)`:
        b.or_into(
            &format!("sh_wb_{bit_i}"),
            &[shy, (448 + DX, y, shy.2), (448 + DX, y, WB_Z - 1)],
            (448 + DX, y, WB_Z),
        )?;

        // 3D-stacked `mul.y` -> `wb` at `(438 + DX, y, WB_Z)`:
        let muly = b.0.outputs["mul.y"][bit_i];
        b.or_into(
            &format!("mul_wb_{bit_i}"),
            &[muly, (438 + DX, y, muly.2), (438 + DX, y, WB_Z + 1)],
            (438 + DX, y, WB_Z),
        )?;
    }

    // Merge `link_gate.y[0..8]` onto `wb[2..10]` at `(248 + DX, y, WB_Z)`:
    for k in 0..8 {
        let y = 4 + 2 * k as i32;
        let ly = b.0.outputs["link_gate.y"][k];
        b.or_into(
            &format!("link_wb_{k}"),
            &[ly, (248 + DX, y, ly.2), (248 + DX, y, WB_Z + 1)],
            (248 + DX, y, WB_Z),
        )?;
    }

    const JALR_X: [i32; 8] = [334, 336, 338, 340, 342, 346, 348, 350];
    let lt_u = b.0.outputs["alu.y"][32];
    let op_a31 = (284 + DX, 62, 0);
    let op_b31 = (275 + DX, 62, -16);
    let mut jalr_target = [(0, 0, 0); 8];
    for k in 0..8 {
        jalr_target[k] = (JALR_X[k] + DX, 4 + 2 * k as i32, -3);
    }

    Ok(DatapathPins {
        eq,
        lt_u,
        op_a31,
        op_b31,
        jalr_target,
        ea8: (366 + DX, 16, -3),
        ea9: (368 + DX, 18, -3),
        slt_wb_target: (238 + DX, 0, WB_Z),
        imm_ex_pc_taps,
    })
}
