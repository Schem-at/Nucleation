//! v8 3-Stage Pipelined Control (`IF+ID | RF | EX+MEM+WB`), `WB -> EX` Forwarding Hazard Units
//! (`RegEq5` + `wb_strip`), Carry-Cancel 8-bit `pc_add` (`CarryCancelAdder::new(8)`),
//! Local Under-ALU `br_slt` / `exec_gate` / `mmio_demux`, Inline Immediate Generator
//! (`InlineImmGen32`) instruction/format feeders, and Wave-Equalized Unified Clock Tree + Oscillator.
#![allow(dead_code)]

use crate::{
    datapath::{DatapathPins, DX},
    decode::{self, *},
    wire::{mirror, push_stair, Board, WiringResult, FLOOR, GLASS},
};
use nucleation_hdl::{
    hardware::Point,
    pla::{repeater, DUST},
    routing::Dir,
    CarryCancelAdder, ControlRom, Oscillator, RegEq5, RegisterStrip, WordMux,
};

// =========================================================================
// Pipeline Control Register Strips (`rf_strip`, `ex_strip`, `wb_strip`)
// =========================================================================

pub const RF_STRIP_ORIGIN: Point = (-32, -30, 128);
pub const EX_STRIP_ORIGIN: Point = (0, -30, 100);
pub const WB_STRIP_ORIGIN: Point = (252, -30, 100);
pub const PROGRAM_ORIGIN: Point = (220, -48, 296);

// `rf_strip` (68 bits, X = -32..236, Z = 124..128): Stage 1 (IF+ID) -> Stage 2 (RF)
pub const RF_PC_IF: usize = 0; // 0..8   (X = -32..-4)
pub const RF_PC_RF: usize = 8; // 8..16  (X =   0..28) -> straight north to EX_PC_EX
pub const RF_PC_P4_RF: usize = 16; // 16..24 (X =  32..60) -> straight north to EX_PC_P4_EX
pub const RF_VALID_RF: usize = 24; // 24     (X =  64)     -> feeds exec_gate.addr[4]
pub const RF_RS1_RF: usize = 25; // 25..30 (X =  68..84) -> straight north to EX_RS1_EX (+ file.ra)
pub const RF_RS2_RF: usize = 30; // 30..35 (X =  88..104)-> straight north to EX_RS2_EX (+ file.rb)
pub const RF_RD_RF: usize = 35; // 35..40 (X = 108..124)-> straight north to EX_RD_EX
pub const RF_CTRL_RF: usize = 40; // 40..68 (X = 128..236)-> straight north to EX_CTRL_EX
pub const RF_WIDTH: usize = 68;

// `ex_strip` (61 bits, X = 0..240, Z = 96..100): Stage 2 (RF) -> Stage 3 (EX+MEM+WB)
pub const EX_PC_EX: usize = 0; // 0..8   (X =   0..28)
pub const EX_PC_P4_EX: usize = 8; // 8..16  (X =  32..60)
pub const EX_VALID_EX: usize = 16; // 16     (X =  64)
pub const EX_RS1_EX: usize = 17; // 17..22 (X =  68..84)
pub const EX_RS2_EX: usize = 22; // 22..27 (X =  88..104)
pub const EX_RD_EX: usize = 27; // 27..32 (X = 108..124)
pub const EX_CTRL_EX: usize = 32; // 32..60 (X = 128..236)
pub const EX_STOP_EX: usize = 60; // 60     (X = 240)
pub const EX_WIDTH: usize = 61;

// `wb_strip` (6 bits, X = 252..272, Z = 96..100): Stage 3 (WB) -> Stage 3 (EX) Forwarding Tag
pub const WB_RD: usize = 0; // 0..5 (X = 252..268)
pub const WB_WE: usize = 5; // 5    (X = 272)
pub const WB_WIDTH: usize = 6;

/// Master clock input lever (`Oscillator::mount` attaches directly).
pub const CLK_LEVER: Point = (160, -20, -170);

/// Physical HALT indicator lamp driven by `ex_strip.q[EX_STOP_EX]`.
pub const HALT_LAMP: Point = (152, -20, -170);

/// Helper: deliver a signal from `ex_strip.q` (`Y = -30`) into a bottom `ram_v2` control pin.
fn route_to_ram_ctrl(
    b: &mut Board,
    name: &str,
    src: Point,
    z_east: i32,
    x_lane: i32,
    z_turn_north: i32,
    dst: Point,
) -> WiringResult {
    let pts = vec![
        src,
        (src.0, -30, z_east),
        (src.0 + 2, -28, z_east),
        (x_lane, -28, z_east),
        (x_lane, -28, -176),
        (x_lane, -38, -186),
        (x_lane, -38, z_turn_north),
        (dst.0, -38, z_turn_north),
    ];
    b.feed_ram_bottom_pin(name, &pts, dst)
}

/// Build Stage-1/2/3 control strips, forwarding hazard units, PC/branch logic,
/// local execution control ROMs, HALT lamp, and wave-equalized clock tree.
pub fn build_control(b: &mut Board, dp: &DatapathPins, period: Option<u64>) -> WiringResult {
    // =========================================================================
    // 1. Place all Stage-1/2/3 pipeline control, forwarding, and PC tiles
    // =========================================================================
    let rf_strip = RegisterStrip::new(RF_WIDTH).center_clock(true).build()?.tile()?;
    let ex_strip = RegisterStrip::new(EX_WIDTH).center_clock(true).build()?.tile()?;
    let wb_strip = RegisterStrip::new(WB_WIDTH).center_clock(true).build()?.tile()?;
    let eq_a = mirror(RegEq5::new().build()?.tile()?, -1, 1);
    let eq_b = mirror(RegEq5::new().build()?.tile()?, -1, -1);
    let ctrl_rom = decode::ctrl_v7_rom()?
        .folded(2, &[-1, -2, -3, -4, -5, -6, -7, -8, -9, -10], 0)?
        .tile()?;
    let program = ControlRom::image(8, 32, &[], 16)?.tile()?;
    let pc_inc = ControlRom::incrementer(8)?
        .folded(2, &[-1, -2, -3, -4, -5, -6, -7, -8, 8], 0)?
        .tile()?;
    let br_slt = decode::branch_slt_rom()?
        .folded(2, &(0..14).map(|i| -(i as i32) - 1).collect::<Vec<_>>(), 0)?
        .tile()?;
    let exec_gate = decode::exec_gate_v7_rom()?
        .folded(1, &[-1, -2, -3, -4, -5, -6, -7], 0)?
        .tile()?;
    let mmio_demux = decode::mmio_demux_v7_rom()?
        .folded(1, &[-1, -2, -3, -4, -5, -6], 0)?
        .tile()?;
    let cache_ctrl = decode::cache_ctrl_rom()?
        .folded(1, &[-1, -2, -3], 0)?
        .tile()?;
    let pc_add = CarryCancelAdder::new(8).build()?.tile()?;
    let mux8 = WordMux::new(8).build()?.tile()?;

    b.place("rf_strip", &rf_strip, RF_STRIP_ORIGIN)?;
    b.place("ex_strip", &ex_strip, EX_STRIP_ORIGIN)?;
    b.place("wb_strip", &wb_strip, WB_STRIP_ORIGIN)?;
    b.place("eq_a", &eq_a, (272, -18, 2))?;
    b.place("eq_b", &eq_b, (272, -18, -2))?;
    b.place("ctrl_rom", &ctrl_rom, (128, -30, 166))?;
    b.place("program", &program, PROGRAM_ORIGIN)?;
    b.place("pc_inc", &pc_inc, (32, -30, 154))?;
    // Local under-ALU/shift branch evaluator and 3-stage execution gate:
    b.place("br_slt", &br_slt, (360, -30, 146))?;
    b.place("exec_gate", &exec_gate, (360, -30, 214))?;
    b.place("mmio_demux", &mmio_demux, (402 + DX, -38, -40))?;
    b.place("cache_ctrl", &cache_ctrl, (162 + DX, -26, -112))?;
    b.place("pc_add", &pc_add, (-78, 0, 138))?;
    b.place("pc_mux_tgt", &mux8, (-46, 0, 138))?;
    b.place("pc_mux_next", &mux8, (-34, 0, 138))?;

    // =========================================================================
    // 2. Direct Aligned Connections:
    //    - `ctrl_rom.q[0..28]` -> `rf_strip.data[40..68]` (38 blocks straight north!)
    //    - `pc_inc.q[0..8]`    -> `rf_strip.data[16..24]` (26 blocks straight north, span=13 for dust taps!)
    //    - `rf_strip.q`        -> `ex_strip.data` (59 parallel 24-block straight pass-throughs!)
    // =========================================================================
    for c in 0..CTRL_EX_OUTPUTS {
        b.path(
            &format!("ctrl_to_rf_{c}"),
            &[b.0.outputs["ctrl_rom.q"][c], b.0.inputs["rf_strip.data"][RF_CTRL_RF + c]],
            true,
            true,
        )?;
    }
    for i in 0..8 {
        let src = b.0.outputs["pc_inc.q"][i]; // (32 + 4*i, -30, 154)
        let dst = b.0.inputs["rf_strip.data"][RF_PC_P4_RF + i]; // (32 + 4*i, -30, 128)
        b.path_with_span(&format!("pcinc_to_rf_{i}"), &[src, dst], true, true, 13)?;
    }
    // Straight pass-throughs from `rf_strip.q` (`Z = 124`) -> `ex_strip.data` (`Z = 100`):
    for (rf_slot, ex_slot, tag) in [
        (RF_PC_RF, EX_PC_EX, "rf2ex_pc"),
        (RF_PC_P4_RF, EX_PC_P4_EX, "rf2ex_p4"),
    ] {
        for i in 0..8 {
            b.path(
                &format!("{tag}_{i}"),
                &[b.0.outputs["rf_strip.q"][rf_slot + i], b.0.inputs["ex_strip.data"][ex_slot + i]],
                true,
                true,
            )?;
        }
    }
    for (rf_slot, ex_slot, tag) in [
        (RF_RS1_RF, EX_RS1_EX, "rf2ex_rs1"),
        (RF_RS2_RF, EX_RS2_EX, "rf2ex_rs2"),
        (RF_RD_RF, EX_RD_EX, "rf2ex_rd"),
    ] {
        for i in 0..5 {
            // `span = 13` -> even period 14, so EVEN Z (`122, 120, ...`) on `rf2ex_rs1/rs2` are DUST!
            b.path_with_span(
                &format!("{tag}_{i}"),
                &[b.0.outputs["rf_strip.q"][rf_slot + i], b.0.inputs["ex_strip.data"][ex_slot + i]],
                true,
                true,
                13,
            )?;
        }
    }
    for c in 0..CTRL_EX_OUTPUTS {
        b.path(
            &format!("rf2ex_ctl_{c}"),
            &[
                b.0.outputs["rf_strip.q"][RF_CTRL_RF + c],
                b.0.inputs["ex_strip.data"][EX_CTRL_EX + c],
            ],
            true,
            true,
        )?;
    }

    // =========================================================================
    // 3. Stage-1 Instruction ROM `program.q[2..32]` -> `ctrl_rom`, `rf_strip.data[RS1/RS2/RD]`,
    //    AND `inline_imm.inst[7..32]` (via 25 monotonic organ-pipe 2x1 `glow_riser_up` risers!)
    //    plus `ctrl_rom.q[28..33]` (`sel_u/j/i/b/s`) -> `inline_imm.sel_*`!
    // =========================================================================
    let z_of_bit = |inst_bit: usize| -> i32 { 288 - 4 * (inst_bit as i32 - 2) }; // 288..172 (all south of ctrl_rom 166!)
    let ctrl_bits: [usize; 10] = [2, 3, 4, 5, 6, 12, 13, 14, 30, 25];
    let reg_field_bits: [(usize, usize); 15] = [
        (15, RF_RS1_RF), (16, RF_RS1_RF + 1), (17, RF_RS1_RF + 2), (18, RF_RS1_RF + 3), (19, RF_RS1_RF + 4),
        (20, RF_RS2_RF), (21, RF_RS2_RF + 1), (22, RF_RS2_RF + 2), (23, RF_RS2_RF + 3), (24, RF_RS2_RF + 4),
        (7, RF_RD_RF), (8, RF_RD_RF + 1), (9, RF_RD_RF + 2), (10, RF_RD_RF + 3), (11, RF_RD_RF + 4),
    ];

    for inst_bit in 2..32 {
        let src = b.0.outputs["program.q"][inst_bit]; // (120 + 4*inst_bit, -48, 268)
        let zb = z_of_bit(inst_bit); // 260..144
        let mut x_min = src.0;
        let mut x_max = src.0;

        let ctrl_idx = ctrl_bits.iter().position(|&cb| cb == inst_bit);
        let ctrl_x = ctrl_idx.map(|ci| b.0.inputs["ctrl_rom.addr"][ci].0 + 2);
        if let Some(cx) = ctrl_x {
            x_min = x_min.min(cx - 6);
            x_max = x_max.max(cx);
        }
        let field_slot = reg_field_bits.iter().find(|&&(fb, _)| fb == inst_bit).map(|&(_, s)| s);
        let field_x = field_slot.map(|s| b.0.inputs["rf_strip.data"][s].0);
        if let Some(fx) = field_x {
            x_min = x_min.min(fx - 6);
            x_max = x_max.max(fx);
        }
        // Organ-pipe order (`inst_bit = 7` shortest -> EASTMOST `ix = 90`, `inst_bit = 31` tallest -> WESTMOST `ix = 42`):
        // Northbound on `src.0` (`248..344`) at `Y = -60`, drop `-4` to `Y = -64` at `z_turn = -70 + 2*(inst_bit - 7)`
        // (`-70` northmost for `inst_bit=7` .. `-22` southmost for `inst_bit=31`), then 100% planar L-shape at `Y = -64`!
        let imm_ix = if inst_bit >= 7 {
            Some(90 - 2 * (inst_bit as i32 - 7)) // risers at X = 90..42 (organ-pipe, clear of imm_sel at X = 95!)
        } else {
            None
        };

        // Stem north at `Y = -48` then drop `-4` to `Y = -52` at `zb`:
        b.path(
            &format!("pq_stem_{inst_bit}"),
            &[src, (src.0, -48, zb + 4), (src.0, -52, zb)],
            true,
            false,
        )?;
        // E-W rails at `Y = -52` (`span = 13` -> even period 14, ALL EVEN X = DUST!):
        if x_max > src.0 {
            b.path_with_span(
                &format!("pq_e_{inst_bit}"),
                &[(src.0, -52, zb), (x_max, -52, zb)],
                true,
                false,
                13,
            )?;
        }
        if x_min < src.0 {
            b.path_with_span(
                &format!("pq_w_{inst_bit}"),
                &[(src.0, -52, zb), (x_min, -52, zb)],
                true,
                false,
                13,
            )?;
        }

        // Branch to `ctrl_rom.addr` (`Z = 166`):
        if let (Some(ci), Some(cx)) = (ctrl_idx, ctrl_x) {
            let cdst = b.0.inputs["ctrl_rom.addr"][ci];
            let mut pc = vec![
                (cx - 6, -52, zb),
                (cx - 6, -52, zb - 2),
                (cx - 4, -52, zb - 2),
                (cx, -56, zb - 2),
                (cx, -56, 168),
            ];
            let top = push_stair(&mut pc, (cx, -56, 168), 18, 0, -1); // -> Y = -38
            pc.push((cdst.0, -38, top.2));
            pc.push(cdst);
            b.path(&format!("pq_ctrl_{ci}"), &pc, true, true)?;
        }

        // Branch to `rf_strip.data[RS1/RS2/RD]` (`Z = 128`):
        if let (Some(slot), Some(fx)) = (field_slot, field_x) {
            let fdst = b.0.inputs["rf_strip.data"][slot];
            let mut pts = vec![
                (fx - 6, -52, zb),
                (fx - 6, -52, zb - 2),
                (fx - 4, -52, zb - 2),
                (fx, -56, zb - 2),
                (fx, -56, 162),
            ];
            push_stair(&mut pts, (fx, -56, 162), 26, 0, -1); // -> Y = -30
            pts.push(fdst);
            b.path(&format!("pq_fld_{slot}"), &pts, true, true)?;
        }

        // Branch to `inline_imm.inst[inst_bit]` (`(100, 2*inst_bit, -76)`):
        // Drop `-8` north at `src.0` to `Y = -60`, run north to `z_turn = -70 + 2*(inst_bit - 7)` (`-70..-22`),
        // drop `-4` west to `Y = -64` (4 full blocks below all `Y = -60` legs!), then planar L-shape to riser `ix`!
        if let Some(ix) = imm_ix {
            let dst = b.0.inputs["inline_imm.inst"][inst_bit]; // (100, 2*inst_bit, -76)
            let z_turn = -70 + 2 * (inst_bit as i32 - 7); // -70 (inst_bit=7, ix=90) .. -22 (inst_bit=31, ix=42)
            let lbl = format!("pq_imm_{inst_bit}");
            let ep = b.glow_riser_up(&lbl, ix, -76, -64, dst.1, Dir::South, Dir::East)?;
            let mut pi = vec![
                (src.0, -52, zb),
                (src.0 + 2, -52, zb),
                (src.0 + 2, -60, zb - 8),
                (src.0 + 2, -60, z_turn),
                (src.0 - 2, -64, z_turn),
                (ix, -64, z_turn),
                (ix, -64, ep.entry.2 + 1),
            ];
            pi.dedup();
            b.or_into(&lbl, &pi, ep.entry)?;
            let mut po = vec![ep.exit];
            if ep.exit.2 != dst.2 {
                po.push((dst.0 - 2, dst.1, ep.exit.2));
                po.push((dst.0 - 2, dst.1, dst.2));
            }
            po.push(dst);
            po.dedup();
            b.path(&lbl, &po, false, true)?;
        }
    }

    // Route `ctrl_rom.q[28..33]` (`C_SEL_U, J, I, B, S` at `X = 240, 244, 248, 252, 256, Y = -30, Z = 166`)
    // -> `inline_imm.sel_u/j/i/b/s` (`(100, -2, -82/-79/-76/-73/-70)`) cleanly via `Y = -50` & 5 `glow_riser_up` risers!
    for (idx, (ctrl_bit, port_name)) in [
        (C_SEL_U, "inline_imm.sel_u"),
        (C_SEL_J, "inline_imm.sel_j"),
        (C_SEL_I, "inline_imm.sel_i"),
        (C_SEL_B, "inline_imm.sel_b"),
        (C_SEL_S, "inline_imm.sel_s"),
    ]
    .into_iter()
    .enumerate()
    {
        let src = b.0.outputs["ctrl_rom.q"][ctrl_bit]; // (240 + 4*idx, -30, 166)
        let dst = b.0.inputs[port_name][0]; // (100, -2, -82 + 3*idx)
        // Route NORTH at `X = 250..258, Y = -50` (72 blocks shorter than 286..294 -> `-10 gt`, clear of clk_wb_strip=246!):
        let x_n = 250 + 2 * idx as i32; // 250, 252, 254, 256, 258
        let z_s = 150 + 2 * idx as i32; // 150..158: idx=0 (240->250, W) uses N=150; idx=4 (256->258, E) uses S=158 -> planar!
        let z_w = -82 + 3 * idx as i32; // -82, -79, -76, -73, -70 (3-block Z pitch!)
        let lbl = format!("imm_sel_{idx}");
        // Riser right in front of `inline_imm.sel_*` at `X = 95` (`3` blocks east of `pq_imm` at `<= 92`, `exit` at `98` -> `100`!):
        let ep = b.glow_riser_up(&lbl, 95, z_w, -54, dst.1, Dir::East, Dir::East)?;
        let mut p = vec![src, (src.0, -30, z_s), (x_n, -30, z_s)];
        push_stair(&mut p, (x_n, -30, z_s), -20, 0, -1); // -> Y = -50 going NORTH!
        p.push((x_n, -50, z_w + 4));
        p.push((x_n, -54, z_w)); // drops to Y = -54 on its own x_n before crossing west!
        p.push((ep.entry.0 + 1, -54, z_w));
        p.dedup();
        b.or_into(&lbl, &p, ep.entry)?;
        b.path(&lbl, &[ep.exit, dst], false, true)?;
    }

    // =========================================================================
    // 4. `imm_ex.q[2..10]` (`dp.imm_ex_pc_taps` at `(150, 4+2*k, -74)`) -> `pc_add.b[0..8]` (`(-78, 2*k, 141)`)
    //    Razor-clean 8-bit stacked vertical bus across the open NW corridor (`Z = -96`, `X = -82`) — 0 towers!
    // =========================================================================
    for k in 0..8 {
        let tap = dp.imm_ex_pc_taps[k]; // (150, 4 + 2*k, -74)
        let dst = b.0.inputs["pc_add.b"][k]; // (-78, 2*k, 141)
        // Stagger the `-4 Y` drop by 4 blocks in Z (`k=0` northmost `100..104` .. `k=7` southmost `128..132`)
        // so bit `k+1`'s opaque `FLOOR` NEVER sits above and cuts bit `k`'s downward stair!
        let z_drop = 100 + 4 * k as i32;
        if k % 2 == 0 {
            // Even `y = 4, 8, 12, 16`: hop `+2` over even `rs2_cache` at `X = 34` (`2 + DX`)!
            b.path(
                &format!("imm_pcadd_{k}"),
                &[
                    tap,
                    (tap.0, tap.1, -96),
                    (37, tap.1, -96),
                    (35, tap.1 + 2, -96),
                    (33, tap.1 + 2, -96),
                    (31, tap.1, -96),
                    (-104, tap.1, -96),
                    (-104, tap.1, z_drop),
                    (-104, dst.1, z_drop + 4),
                    (-104, dst.1, dst.2),
                    dst,
                ],
                true,
                true,
            )?;
        } else {
            // Odd `y = 6, 10, 14, 18`: hop `+2` over odd `rs2_cache` at `X = 30` (`DX - 2`)!
            b.path(
                &format!("imm_pcadd_{k}"),
                &[
                    tap,
                    (tap.0, tap.1, -100),
                    (33, tap.1, -100),
                    (31, tap.1 + 2, -100),
                    (29, tap.1 + 2, -100),
                    (27, tap.1, -100),
                    (-104, tap.1, -100),
                    (-104, tap.1, z_drop),
                    (-104, dst.1, z_drop + 4),
                    (-104, dst.1, dst.2),
                    dst,
                ],
                true,
                true,
            )?;
        }
    }

    // =========================================================================
    // 5. `PC_IF[0..8]` (`rf_strip.q[0..8]` at `(-32 + 4*i, -30, 124)`)
    //    -> `rf_strip.data[RF_PC_RF]`, `pc_inc.addr[0..8]`, `program.addr[0..8]`
    //    Runs north past `ex_strip` (`X >= 0`), drops to `Y = -44`, fans east on `Z = 24 + 6*i`!
    // =========================================================================
    for i in 0..8 {
        let src = b.0.outputs["rf_strip.q"][RF_PC_IF + i]; // (-32 + 4*i, -30, 124)
        let z_bus = 24 + 6 * i as i32; // 24..66
        let pcrf_dst = b.0.inputs["rf_strip.data"][RF_PC_RF + i]; // (4*i, -30, 128)
        let pcinc_dst = b.0.inputs["pc_inc.addr"][i]; // (28 - 4*i, -38, 154)
        let prog_dst = b.0.inputs["program.addr"][i]; // (116 - 4*i, -56, 328)
        let x_max = (pcrf_dst.0 + 2).max(pcinc_dst.0 + 2);

        let mut stem = vec![src, (src.0, -30, 118)];
        push_stair(&mut stem, (src.0, -30, 118), -14, 0, -1); // 118 -> 101 (`Y = -44`)
        stem.push((src.0, -44, z_bus));
        b.path(&format!("pcif_stem_{i}"), &stem, true, false)?;
        b.path_with_span(
            &format!("pcif_e_{i}"),
            &[(src.0, -44, z_bus), (x_max, -44, z_bus)],
            true,
            false,
            13,
        )?;

        // Branch A: -> `rf_strip.data[RF_PC_RF + i]` (`(4*i, -30, 128)`):
        b.path(
            &format!("pcif_to_rf_{i}"),
            &[
                (pcrf_dst.0 + 2, -44, z_bus),
                (pcrf_dst.0 + 2, -44, z_bus + 2),
                (pcrf_dst.0 + 2, -40, z_bus + 6),
                (pcrf_dst.0 + 2, -40, 144),
                (pcrf_dst.0, -40, 144),
                (pcrf_dst.0, -40, 142),
                (pcrf_dst.0, -30, 132),
                pcrf_dst,
            ],
            true,
            true,
        )?;

        // Branch B: -> `pc_inc.addr[i]` (`(28 - 4*i, -38, 154)`):
        b.path(
            &format!("pcif_to_inc_{i}"),
            &[
                (pcinc_dst.0, -44, z_bus),
                (pcinc_dst.0, -44, z_bus + 2),
                (pcinc_dst.0, -48, z_bus + 6),
                (pcinc_dst.0, -48, 142),
                (pcinc_dst.0, -38, 152),
                pcinc_dst,
            ],
            true,
            true,
        )?;

        // Branch C: fast direct shortcut -> `program.addr[i]` (`(216 - 4*i, -56, 356)`)!
        // Tap `pcif_stem` at `Z = 100` (skipping the 100-block north detour to `Z = 24..66`!),
        // drop `-8` south on `src.0 - 2` to `Y = -52`, fan east on 4-block-spaced `z_prog = 144 - 4*i` (`144..116`,
        // planar at the west end!), then drop `-4` to `Y = -56` at `prog_dst.0` (4 full blocks under every south lane!).
        let z_prog = 144 - 4 * i as i32; // i=0 (W=-34 -> E=216) uses S=144; i=7 (E=-6 -> W=188) uses N=116!
        let pc = vec![
            (src.0, -44, 100),
            (src.0 - 2, -44, 100),
            (src.0 - 2, -52, 108),
            (src.0 - 2, -52, z_prog),
            (prog_dst.0, -52, z_prog),
            (prog_dst.0, -56, z_prog + 4),
            prog_dst,
        ];
        b.path(&format!("pcif_to_prog_{i}"), &pc, true, true)?;
    }

    // =========================================================================
    // 6. `PC_EX[0..8]` -> `pc_add.a` & `mux_a.b[2..10]`, and `PC_P4_EX[0..8]` -> `link_gate.b`
    // =========================================================================
    for k in 0..8 {
        let src = b.0.outputs["ex_strip.q"][EX_PC_EX + k]; // (4*k, -30, 96)
        let y_add = 2 * k as i32;
        let y_mux = 4 + 2 * k as i32;
        let z_west = 92 - 2 * k as i32; // 92..78
        b.path_with_span(&format!("pcex_stem_{k}"), &[src, (src.0, -30, z_west)], true, false, 13)?;

        // West branch -> `pc_add.a[k]` (`(-78, 2*k, 138)`) via `glass_tower_up` at `(-98, 116 + 3*k)`:
        let add_dst = b.0.inputs["pc_add.a"][k];
        let lbl_add = format!("pcex_add_{k}");
        let ep_add = b.glass_tower_up(&lbl_add, -98, 116 + 3 * k as i32, -24, y_add, Dir::West, Dir::East)?;
        let x_turn = -102 - 2 * k as i32;
        let pw = vec![
            (src.0, -30, z_west),
            (src.0 - 2, -30, z_west),
            (src.0 - 2, -24, z_west - 6),
            (x_turn, -24, z_west - 6),
            (x_turn, -24, ep_add.entry.2),
            (ep_add.entry.0 - 1, -24, ep_add.entry.2),
        ];
        b.or_into(&lbl_add, &pw, ep_add.entry)?;
        b.path(
            &lbl_add,
            &[ep_add.exit, (-84, y_add, ep_add.exit.2), (-84, y_add, add_dst.2), add_dst],
            true,
            true,
        )?;

        // East branch -> `mux_a.b[2 + k]` (`(283, 4 + 2*k, 12)`) via 8 compact 2x1 `glow_riser_up` risers
        // at `(266, 26 + 2*k)` (`26..40`: 3 blocks south of `clk_idex_a` at `Z = 23`!):
        let ma_dst = b.0.inputs["mux_a.b"][2 + k];
        let z_east = 26 + 2 * k as i32; // 26..40 (pitch 2!)
        let lbl_ma = format!("pcex_muxa_{k}");
        let ep_ma = b.glow_riser_up(&lbl_ma, 266, z_east, -34, y_mux, Dir::West, Dir::East)?;
        b.or_into(
            &lbl_ma,
            &[
                (src.0, -30, z_west),
                (src.0, -30, z_west - 2),
                (src.0, -34, z_west - 6),
                (src.0, -34, z_east),
                (ep_ma.entry.0 - 1, -34, z_east),
            ],
            ep_ma.entry,
        )?;
        b.path(
            &lbl_ma,
            &[ep_ma.exit, (280, y_mux, ep_ma.exit.2), (280, y_mux, ma_dst.2), ma_dst],
            false,
            true,
        )?;

        // `PC_P4_EX[k]` (`ex_strip.q[8 + k]` at `(32 + 4*k, -30, 96)`) -> `link_gate.b[k]` (`(271, 4+2*k, 82)`):
        // Route south on `Z = 110 + 2*k` (`110..124`, completely south of forwarding feeders at `Z <= 106`!),
        // climb `-24 -> y_mux` along `X = 200..264`, then turn north at `X = 266` into `link_gate.b`!
        let p4_src = b.0.outputs["ex_strip.q"][EX_PC_P4_EX + k];
        let lg_dst = b.0.inputs["link_gate.b"][k];
        let z_lg = 124 - 2 * k as i32; // 124..110: k=0 (W, 32) -> 124 (S); k=7 (E, 60) -> 110 (N) — 100% planar!
        let mut pl = vec![
            p4_src,
            (p4_src.0, -30, 94),
            (p4_src.0 + 2, -30, 94),
            (p4_src.0 + 2, -22, 102),
            (p4_src.0 + 2, -22, z_lg),
            (200, -22, z_lg),
        ];
        push_stair(&mut pl, (200, -22, z_lg), 22 + y_mux, 1, 0);
        pl.push((266, y_mux, z_lg));
        pl.push((266, y_mux, lg_dst.2));
        pl.push(lg_dst);
        b.path(&format!("p4_link_{k}"), &pl, true, true)?;
    }

    // =========================================================================
    // 7. Next-PC Mux Chain: `pc_add` + `jalr_target` -> `pc_mux_tgt` + `pc_inc` -> `pc_mux_next` -> `rf_strip.data[PC_IF]`
    // =========================================================================
    for k in 0..8 {
        let y = 2 * k as i32;
        let pay = b.0.outputs["pc_add.y"][k];
        let pta = b.0.inputs["pc_mux_tgt.a"][k];
        b.path(&format!("pcadd_tgt_{k}"), &[pay, (-51, y, pay.2), (-51, y, pta.2), pta], true, true)?;

        // `dp.jalr_target[k]` -> 8 `spiral_drop_down` towers at `tz = 0` -> west at `Y = -16` -> `glass_tower_up` -> `pc_mux_tgt.b`:
        const JALR_TOWER_X: [i32; 8] = [332, 336, 340, 344, 348, 352, 362, 366];
        let ptb = b.0.inputs["pc_mux_tgt.b"][k];
        let z_west = 14 + 2 * k as i32;
        let x_south = 322 + 2 * k as i32; // east of eq_a/b planar feeders (274..316)!
        let z_j = 180 + 2 * k as i32;
        let lbl_j = format!("jalr_tgt_{k}");
        let ep_jd = b.spiral_drop_down(
            &format!("aluy_{}", k + 2),
            JALR_TOWER_X[k] + DX,
            0,
            4 + 2 * k as i32,
            -16,
            Dir::North,
            Dir::South,
        )?;
        let ep_ju = b.glass_tower_up(&lbl_j, -62, 171 - 3 * k as i32, -16, y, Dir::West, Dir::East)?;
        let x_jt = -66 - 2 * k as i32;
        let mut pj = vec![
            ep_jd.exit,
            (ep_jd.exit.0, -16, z_west),
            (x_south, -16, z_west),
            (x_south, -16, z_j),
            (x_jt, -16, z_j),
            (x_jt, -16, ep_ju.entry.2),
            (ep_ju.entry.0 - 1, -16, ep_ju.entry.2),
        ];
        pj.dedup();
        b.or_into(&lbl_j, &pj, ep_ju.entry)?;
        b.path(&lbl_j, &[ep_ju.exit, (-50, y, ep_ju.exit.2), (-50, y, ptb.2), ptb], true, true)?;

        // `pc_mux_tgt.y[k]` -> `pc_mux_next.b[k]`:
        let pty = b.0.outputs["pc_mux_tgt.y"][k];
        let pnb = b.0.inputs["pc_mux_next.b"][k];
        b.path(&format!("tgt_nxt_{k}"), &[pty, (-38, y, pty.2), (-38, y, pnb.2), pnb], true, true)?;

        // `pc_inc.q[k]` (tapped at `(32 + 4*k, -30, 150 - 2*k)`, ALL EVEN = DUST on `pcinc_to_rf`!) -> `pc_mux_next.a[k]`
        // via 8 compact 2x1 `glow_riser_up` risers at `(34 + 4*k, 134)` (south of `p4_link` at `Z <= 124`!):
        let z_itap = 150 - 2 * k as i32; // 150..136 (ALL EVEN = DUST!)
        let z_in = 116 - 2 * k as i32; // 116..102 (westbound at `Y = -10`)
        let z_out = 118 + 2 * k as i32; // 118..132 (eastbound climb `-10 -> y`)
        let x_it = -72 - 2 * k as i32;
        let pna = b.0.inputs["pc_mux_next.a"][k]; // (-35, y, 138)
        let lbl_pi = format!("pcinc_nxt_{k}");
        let ep_pi = b.glow_riser_up(&lbl_pi, 34 + 4 * k as i32, 130, -30, -10, Dir::South, Dir::North)?;
        b.or_into(
            &lbl_pi,
            &[
                (32 + 4 * k as i32, -30, z_itap),
                (34 + 4 * k as i32, -30, z_itap),
                (34 + 4 * k as i32, -30, ep_pi.entry.2 + 1),
            ],
            ep_pi.entry,
        )?;
        let mut pi = vec![
            ep_pi.exit,
            (34 + 4 * k as i32, -10, z_in),
            (x_it, -10, z_in),
            (x_it, -10, z_out),
            (x_it + 2, -10, z_out),
        ];
        let top_i = push_stair(&mut pi, (x_it + 2, -10, z_out), 10 + y, 1, 0);
        pi.push((top_i.0.max(-38), y, z_out));
        pi.push((-38, y, z_out));
        pi.push((-38, y, pna.2));
        pi.push(pna);
        pi.dedup();
        b.path(&lbl_pi, &pi, false, true)?;

        // `pc_mux_next.y[k]` (`(-28, y, 140)`) -> `rf_strip.data[RF_PC_IF + k]` (`(-32 + 4*k, -30, 128)`):
        let pny = b.0.outputs["pc_mux_next.y"][k];
        let idst = b.0.inputs["rf_strip.data"][RF_PC_IF + k];
        let lbl_n = format!("nxt_pcif_{k}");
        let ep_n = b.spiral_drop_down(&lbl_n, idst.0 - 1, 151, y, -30, Dir::North, Dir::North)?;
        let mut pn = vec![pny, (-24, y, 140), (-24, y, 147), (idst.0, y, 147), (idst.0, y, ep_n.entry.2 - 1)];
        pn.dedup();
        b.or_into(&lbl_n, &pn, ep_n.entry)?;
        b.path(&lbl_n, &[ep_n.exit, idst], true, true)?;
    }

    // =========================================================================
    // 8. Stage-2 Register Read Addresses (`RS1_RF`, `RS2_RF` -> `file.read_addr0/1`),
    //    Stage-3 Register Write Address (`RD_EX` -> `file.write_addr`, `wb_strip.data[WB_RD]`, `rd_nz`),
    //    AND `WB -> EX` Forwarding Hazard Comparators (`eq_a`, `eq_b` -> `fwd_a/b.sel_ex`)!
    // =========================================================================
    // 8a/8b. Stage-2 `RS1_RF` & `RS2_RF` -> `file.read_addr0/1` (`(-5, -9, ±7..±23)`):
    //        Ordered strictly by `dst.2` from southmost (`+23`, rank 0 -> `z_w = 104, x_col = -28`)
    //        to northmost (`-23`, rank 9 -> `z_w = 122, x_col = -46`): 100% planar at `Y = -26` south of `ex_strip`!
    {
        let mut rf_reads: Vec<(String, i32, Point)> = Vec::with_capacity(10);
        for i in (0..5).rev() {
            rf_reads.push((
                format!("rs1_a_{i}"),
                b.0.outputs["rf_strip.q"][RF_RS1_RF + i].0,
                b.0.inputs["file.read_addr0"][i],
            ));
        }
        for i in 0..5 {
            rf_reads.push((
                format!("rs2_a_{i}"),
                b.0.outputs["rf_strip.q"][RF_RS2_RF + i].0,
                b.0.inputs["file.read_addr1"][i],
            ));
        }
        for (rank, (name, rx, dst)) in rf_reads.into_iter().enumerate() {
            let z_w = 104 + 2 * rank as i32; // 104..122 (ALL EVEN = DUST on `rf2ex_rs1/rs2`!)
            let x_col = -28 - 2 * rank as i32; // -28..-46 (100% planar!)
            let mut p = vec![
                (rx, -30, z_w),
                (rx - 2, -30, z_w),
                (rx - 6, -26, z_w),
                (x_col, -26, z_w),
                (x_col, -26, dst.2),
                (-26, -26, dst.2),
            ];
            push_stair(&mut p, (-26, -26, dst.2), 17, 1, 0); // -26 -> -6 (`Y = -9`)
            p.push(dst);
            p.dedup();
            b.path(&name, &p, true, true)?;
            // Place opaque `FLOOR` directly above adjacent `rf2ex` at `(rx - 4, -29, z_w)` so it
            // cleanly cuts diagonal upward coupling into `(rx - 3, -29, z_w)` while carrying `p` at `-28`!
            b.0.build.cells.insert((rx - 4, -29, z_w), FLOOR.into());
        }
    }

    for i in 0..5 {

        // 8c. Stage-3 `RD_EX[i]` (`ex_strip.q[EX_RD_EX + i]` at `(108 + 4*i, -30, 96)`) -> `file.write_addr[i]` (`(-5, -15, 10 + 4*i)`):
        let sd = b.0.outputs["ex_strip.q"][EX_RD_EX + i]; // 108, 112, 116, 120, 124
        let dd = b.0.inputs["file.write_addr"][i];
        let pd = vec![
            sd,
            (sd.0, -30, dd.2 + 12),
            (sd.0, -20, dd.2 + 2),
            (-16, -20, dd.2 + 2),
            (-16, -20, dd.2),
            (-14, -20, dd.2),
            (-9, -15, dd.2),
            dd,
        ];
        b.path_with_span(&format!("rd_a_{i}"), &pd, true, true, 13)?;

        // 8d. Tap `RD_EX[i]` at `(sd.0, -30, 72)` (`sd.0 = 108..124`, 4-pitch, NORTH of `rdnz` at `74..94`!),
        //     step +2 east to `sd.0 + 2`, drop `-12` (`-30 -> -42`) going NORTH (`72 -> 55`, strictly on `sd.0 + 2` ->
        //     ZERO `DIAG_UP` with adjacent `rd_a` at `sd.0 + 4`!), sail EAST at `Y = -42` on `Z = 54 - 2*i` (`54..46`)!
        let wb_rd_dst = b.0.inputs["wb_strip.data"][WB_RD + i]; // (252 + 4*i, -30, 100)
        // Straddle `br_valid` (`Z = 54, Y = -38`): `i = 0` drops south of `54` (`72 -> 60`), `i = 1..4` drop north (`52..40`)!
        let (z_start, z_run) = match i {
            0 => (74, 60),
            1 => (70, 56),
            2 => (66, 52),
            3 => (60, 46),
            _ => (56, 42),
        };
        let mut pw = vec![(sd.0, -30, z_start), (sd.0 + 2, -30, z_start)];
        push_stair(&mut pw, (sd.0 + 2, -30, z_start), -12, 0, -1); // -> Y = -42 at z_start - 12
        pw.push((sd.0 + 2, -42, z_run));
        pw.push((wb_rd_dst.0 - 2, -42, z_run));
        pw.push((wb_rd_dst.0 - 2, -42, 118));
        pw.push((wb_rd_dst.0, -42, 118));
        push_stair(&mut pw, (wb_rd_dst.0, -42, 118), 12, 0, -1); // 118 -> 103 (`Y = -30`)
        pw.push(wb_rd_dst);
        pw.dedup();
        b.path(&format!("rdex_to_wb_{i}"), &pw, true, true)?;

    }

    // 8e. Single-plane (`Y = -18`, `X = 274..316`) planar fanout for ALL 22 inputs of `eq_a` + `eq_b`!
    //     16 step-4 eastbound rails (`Z = 46, 50, ..., 106` at `Y = -14`) drop `-4` north onto `Y = -18`
    //     into their private planar X columns (`274..316`) with ZERO horizontal or diagonal crossings!
    {
        // `RS1_EX[0..5]` -> `eq_a.rs[i]` (`x_col = 294 - 4*i`, `z_rail = 46 + 4*i`):
        for i in 0..5 {
            let src = b.0.outputs["ex_strip.q"][EX_RS1_EX + i]; // (68 + 4*i, -30, 96)
            let dst = b.0.inputs["eq_a.rs"][i]; // (272, -18, 2 + 4*i)
            let z_rail = 46 + 4 * i as i32; // 46, 50, 54, 58, 62
            let x_col = 294 - 4 * i as i32; // 294, 290, 286, 282, 278
            let mut p = vec![src, (src.0, -30, z_rail + 22)];
            push_stair(&mut p, (src.0, -30, z_rail + 22), 16, 0, -1); // -> Y = -14
            p.push((src.0, -14, z_rail));
            p.push((x_col, -14, z_rail));
            p.push((x_col, -18, z_rail - 4));
            p.push((x_col, -18, dst.2));
            p.push(dst);
            p.dedup();
            b.path(&format!("rs1ex_eqa_{i}"), &p, true, true)?;
        }

        // `RS2_EX[0..5]` -> `eq_b.rs[i]` (`x_col = 296 + 4*i`, `z_rail = 66 + 4*i`):
        for i in 0..5 {
            let src = b.0.outputs["ex_strip.q"][EX_RS2_EX + i]; // (88 + 4*i, -30, 96)
            let dst = b.0.inputs["eq_b.rs"][i]; // (272, -18, -2 - 4*i)
            let z_rail = 66 + 4 * i as i32; // 66, 70, 74, 78, 82
            let x_col = 296 + 4 * i as i32; // 296, 300, 304, 308, 312
            let mut p = vec![src, (src.0, -30, z_rail + 22)];
            if z_rail + 22 <= 94 {
                push_stair(&mut p, (src.0, -30, z_rail + 22), 16, 0, -1);
                p.push((src.0, -14, z_rail));
                p.push((x_col, -14, z_rail));
                p.push((x_col, -18, z_rail - 4));
                p.push((x_col, -18, dst.2));
                p.push(dst);
                p.dedup();
                b.path(&format!("rs2ex_eqb_{i}"), &p, true, true)?;
            } else {
                // Use compact 2x1 `glow_riser_up` on its own `src.0` (`100, 104`, 4 blocks west of `rd_a_0` `108`!):
                let lbl = format!("rs2ex_eqb_{i}");
                let ep = b.glow_riser_up(&lbl, src.0, z_rail, -30, -14, Dir::South, Dir::East)?;
                b.or_into(&lbl, &[src, (src.0, -30, ep.entry.2 + 1)], ep.entry)?;
                let mut po = vec![ep.exit];
                if ep.exit.2 != z_rail {
                    po.push((ep.exit.0, -14, z_rail));
                }
                po.push((x_col, -14, z_rail));
                po.push((x_col, -18, z_rail - 4));
                po.push((x_col, -18, dst.2));
                po.push(dst);
                po.dedup();
                b.path(&lbl, &po, false, true)?;
            }
        }

        // `RD_WB[0..5]` (`wb_strip.q[0..5]`) -> BOTH `eq_a.rd[i]` (`x_a = 292 - 4*i`) AND `eq_b.rd[i]` (`x_b = 298 + 4*i`)!
        // All 6 risers (`RD_WB[0..5]` + `WE_WB`) sit cleanly at `Z = 82` (14 blocks north of `wb_strip`!),
        // exiting SOUTH at `Y = -14` onto monotonic `z_rail = 106 - 4*idx` (`106..86`, westmost=southmost -> 100% planar!).
        for i in 0..5 {
            let src = b.0.outputs["wb_strip.q"][WB_RD + i]; // (252 + 4*i, -30, 96)
            let dst_a = b.0.inputs["eq_a.rd"][i]; // (272, -18, 4 + 4*i)
            let dst_b = b.0.inputs["eq_b.rd"][i]; // (272, -18, -4 - 4*i)
            let z_rail = 110 - 4 * i as i32; // 110, 106, 102, 98, 94 (westmost -> southmost!)
            let x_a = 292 - 4 * i as i32; // 292, 288, 284, 280, 276 (ALL EVEN!)
            let x_b = 298 + 4 * i as i32; // 298, 302, 306, 310, 314 (ALL EVEN!)
            let ep = b.glow_riser_up(&format!("wbrd_{i}"), src.0, 86, -30, -14, Dir::South, Dir::South)?;
            b.or_into(&format!("wbrd_{i}"), &[src, (src.0, -30, ep.entry.2 + 1)], ep.entry)?;
            b.path(&format!("wbrd_{i}"), &[ep.exit, (src.0, -14, z_rail)], false, false)?;
            // `src.0` is EVEN, `first = true, span = 9` (period 10!) -> repeaters ONLY on ODD X so EVERY EVEN `x_a`/`x_b`
            // is guaranteed `DUST` with `ss >= 7` (plenty for 1-block north + 4-block drop), cutting `-22 gt` off forwarding!
            // Step 1 horizontal block north BEFORE dropping `-4` so the drop starts on opaque `FLOOR` (never `GLASS`)!
            b.path_with_span(&format!("wbrd_{i}"), &[(src.0, -14, z_rail), (x_b, -14, z_rail)], true, false, 9)?;
            b.path(&format!("wbrd_{i}"), &[(x_a, -14, z_rail), (x_a, -14, z_rail - 1), (x_a, -18, z_rail - 5)], false, false)?;
            b.path(&format!("wbrd_{i}"), &[(x_a, -18, z_rail - 5), (x_a, -18, dst_a.2), dst_a], true, true)?;
            b.path(&format!("wbrd_{i}"), &[(x_b, -14, z_rail), (x_b, -14, z_rail - 1), (x_b, -18, z_rail - 5)], false, false)?;
            b.path(&format!("wbrd_{i}"), &[(x_b, -18, z_rail - 5), (x_b, -18, dst_b.2), dst_b], true, true)?;
        }

        // `REG_WE_WB` (`wb_strip.q[WB_WE]` at `(272, -30, 96)`) -> BOTH `eq_a.we (272, -18, 22)` (`x_a = 274`)
        // AND `eq_b.we (272, -18, -22)` (`x_b = 316`) on `z_rail = 90` (eastmost -> northmost!):
        let src = b.0.outputs["wb_strip.q"][WB_WE]; // (272, -30, 96)
        let dst_a = b.0.inputs["eq_a.we"][0]; // (272, -18, 22)
        let dst_b = b.0.inputs["eq_b.we"][0]; // (272, -18, -22)
        let z_rail = 90;
        let ep = b.glow_riser_up("wbwe", 272, 86, -30, -14, Dir::South, Dir::South)?;
        b.or_into("wbwe", &[src, (272, -30, ep.entry.2 + 1)], ep.entry)?;
        b.path("wbwe", &[ep.exit, (272, -14, z_rail)], false, false)?;
        b.path_with_span("wbwe", &[(272, -14, z_rail), (316, -14, z_rail)], true, false, 9)?;
        b.path("wbwe", &[(274, -14, z_rail), (274, -14, z_rail - 1), (274, -18, z_rail - 5)], false, false)?;
        b.path("wbwe", &[(274, -18, z_rail - 5), (274, -18, dst_a.2), dst_a], true, true)?;
        b.path("wbwe", &[(316, -14, z_rail), (316, -14, z_rail - 1), (316, -18, z_rail - 5)], false, false)?;
        b.path("wbwe", &[(316, -18, z_rail - 5), (316, -18, dst_b.2), dst_b], true, true)?;
    }

    // 8f. `eq_a.hit (253, -18, 12)` -> `fwd_a.sel_ex (248, 0, 10)` AND `eq_b.hit (253, -18, -12)` -> `fwd_b.sel_ex (248, 0, -10)`:
    {
        let hit_a = b.0.outputs["eq_a.hit"][0];
        let sel_a = b.0.inputs["fwd_a.sel_ex"][0];
        let ep_a = b.glow_riser_up("fwd_sel_a", 244, 10, -18, 0, Dir::East, Dir::East)?;
        b.or_into("fwd_sel_a", &[hit_a, (hit_a.0, -18, 10), (ep_a.entry.0 + 1, -18, 10)], ep_a.entry)?;
        b.path("fwd_sel_a", &[ep_a.exit, sel_a], false, true)?;

        let hit_b = b.0.outputs["eq_b.hit"][0];
        let sel_b = b.0.inputs["fwd_b.sel_ex"][0];
        let ep_b = b.glow_riser_up("fwd_sel_b", 244, -10, -18, 0, Dir::East, Dir::East)?;
        b.or_into("fwd_sel_b", &[hit_b, (hit_b.0, -18, -10), (ep_b.entry.0 + 1, -18, -10)], ep_b.entry)?;
        b.path("fwd_sel_b", &[ep_b.exit, sel_b], false, true)?;
    }

    // 8g. 5-input OR `rd_nz = RD_EX[0..5]` on `Y = -44, Z = 74` (2 blocks below `rdex_to_wb` at `-42`!) -> `exec_gate.addr[3]`:
    {
        let eg_rdnz = b.0.inputs["exec_gate.addr"][3]; // (344, -38, 214)
        b.on((108, -44, 74), DUST)?;
        b.path_with_span("rdnz_spine", &[(108, -44, 74), (376, -44, 74)], true, false, 13)?;
        for i in 0..5 {
            let rx = 108 + 4 * i as i32; // EVEN (108, 112, 116, 120, 124)
            let mut pts = vec![(rx, -30, 94), (rx + 2, -30, 94)];
            push_stair(&mut pts, (rx + 2, -30, 94), -14, 0, -1); // 94 -> 77 (`Y = -44`)
            pts.push((rx + 2, -44, 75));
            b.or_into(&format!("rdnz_{i}"), &pts, (rx + 2, -44, 74))?;
        }
        b.path(
            "rdnz_eg",
            &[
                (376, -44, 74),
                (376, -44, 76),
                (376, -38, 82),
                (376, -38, 200),
                (eg_rdnz.0, -38, 200),
                eg_rdnz,
            ],
            true,
            true,
        )?;
    }

    // =========================================================================
    // 9. Scalar Execution Controls (`ex_strip.q`), Local `br_slt` / `exec_gate` /
    //    `mmio_demux` / `cache_ctrl`, and `MmioBarrelDisplay64` write enables!
    // =========================================================================
    let route_east_ctl = |b: &mut Board,
                          name: &str,
                          slot: usize,
                          z_lane: i32,
                          x_turn: i32,
                          dst: Point|
     -> WiringResult {
        let src = b.0.outputs["ex_strip.q"][slot]; // (x, -30, 96)
        let mut pts = vec![src, (src.0, -30, z_lane), (src.0 + 4, -26, z_lane)];
        pts.push((x_turn, -26, z_lane));
        let dy = dst.1 - (-26);
        if dy != 0 {
            let dir_x = (dst.0 - x_turn).signum();
            let need = dy.abs() + ((dy.abs() - 1) / 12) * 3 + 4;
            if dir_x != 0 && (dst.0 - x_turn).abs() >= need {
                let top = push_stair(&mut pts, (x_turn, -26, z_lane), dy, dir_x, 0);
                pts.push((top.0 + 2 * dir_x, dst.1, z_lane));
                pts.push((top.0 + 2 * dir_x, dst.1, dst.2));
            } else {
                let dir_z = (dst.2 - z_lane).signum();
                let top = push_stair(&mut pts, (x_turn, -26, z_lane), dy, 0, dir_z);
                pts.push((x_turn, dst.1, top.2 + 2 * dir_z));
                pts.push((x_turn, dst.1, dst.2));
            }
        } else {
            pts.push((x_turn, dst.1, dst.2));
        }
        pts.push(dst);
        pts.dedup();
        b.path(name, &pts, true, true)
    };

    // 9a. Execution unit controls (`mux_a/b`, `alu`, `alu_gate`, `mul`, `bit`, `shift`, `link_gate`):
    //     Keep climbs clear of `eq_a/b` (`X = 253..272, Y = -19..-14`) and their feeders (`X = 274..316, Y = -18`)!
    route_east_ctl(b, "ctl_aispc", EX_CTRL_EX + C_A_IS_PC, 2, 236, b.0.inputs["mux_a.sel"][0])?;
    route_east_ctl(b, "ctl_bisimm", EX_CTRL_EX + C_B_IS_IMM, -4, 224, b.0.inputs["mux_b.sel"][0])?;
    {
        let src = b.0.outputs["ex_strip.q"][EX_CTRL_EX + C_ALU_SUB];
        let dst = b.0.inputs["alu.sub"][0];
        let ep = b.glow_riser_up("ctl_alusub", dst.0 - 5, -15, -26, -2, Dir::West, Dir::East)?;
        b.or_into("ctl_alusub", &[src, (src.0, -30, -15), (src.0 + 4, -26, -15), (ep.entry.0 - 1, -26, -15)], ep.entry)?;
        b.path("ctl_alusub", &[ep.exit, (dst.0 - 2, -2, -15), (dst.0 - 2, -2, dst.2), dst], false, true)?;
    }
    {
        let src = b.0.outputs["ex_strip.q"][EX_CTRL_EX + C_ALU_LOGIC];
        let dst = b.0.inputs["alu.logic"][0]; // (325 + DX, -2, +2) = (357, -2, +2), facing=west
        let ep = b.glow_riser_up("ctl_alulog", dst.0 - 5, 2, -26, -2, Dir::South, Dir::East)?;
        b.or_into(
            "ctl_alulog",
            &[
                src,
                (src.0, -30, 10),
                (src.0 + 4, -26, 10),
                (ep.entry.0, -26, 10),
                (ep.entry.0, -26, ep.entry.2 + 1),
            ],
            ep.entry,
        )?;
        b.path("ctl_alulog", &[ep.exit, dst], false, true)?;
    }
    {
        let src = b.0.outputs["ex_strip.q"][EX_CTRL_EX + C_ALU_COPY];
        let dst = b.0.inputs["alu.copy"][0];
        // Place riser at `(dst.0 - 7, 0) = (335, 0)` (3 blocks west of `shamt_0` at `X = 338`!):
        let ep = b.glow_riser_up("ctl_alucpy", dst.0 - 7, 0, -26, -2, Dir::West, Dir::East)?;
        b.or_into("ctl_alucpy", &[src, (src.0, -30, 0), (src.0 + 4, -26, 0), (ep.entry.0 - 1, -26, 0)], ep.entry)?;
        b.path("ctl_alucpy", &[ep.exit, (ep.exit.0, -2, dst.2), dst], false, true)?;
    }
    route_east_ctl(b, "ctl_wbalu", EX_CTRL_EX + C_WB_ALU, -2, 346 + DX, b.0.inputs["alu_gate.sel"][0])?;
    {
        let src = b.0.outputs["ex_strip.q"][EX_CTRL_EX + C_WB_MUL];
        let dst = b.0.inputs["mul.en"][0];
        let ep = b.glow_riser_up("ctl_wbmul", 318, 84, -26, 0, Dir::West, Dir::West)?;
        b.or_into(
            "ctl_wbmul",
            &[src, (src.0, -30, 84), (src.0 + 4, -26, 84), (ep.entry.0 - 1, -26, ep.entry.2)],
            ep.entry,
        )?;
        b.path("ctl_wbmul", &[ep.exit, (ep.exit.0, 0, dst.2), dst], false, true)?;
    }
    route_east_ctl(b, "ctl_anden", EX_CTRL_EX + C_AND_EN, -32, 250 + DX, b.0.inputs["bit.and_en"][0])?;
    {
        let src = b.0.outputs["ex_strip.q"][EX_CTRL_EX + C_OR_EN];
        let dst = b.0.inputs["bit.or_en"][0];
        let ep = b.glow_riser_up("ctl_oren", 314, -24, -26, dst.1, Dir::West, Dir::East)?;
        b.or_into("ctl_oren", &[src, (src.0, -30, -24), (src.0 + 4, -26, -24), (ep.entry.0 - 1, -26, -24)], ep.entry)?;
        b.path("ctl_oren", &[ep.exit, (ep.exit.0, dst.1, dst.2), dst], false, true)?;
    }
    let sh_en = b.0.inputs["shift.enable"][0];
    let sh_rt = b.0.inputs["shift.right"][0];
    let sh_ar = b.0.inputs["shift.arith"][0];
    route_east_ctl(b, "ctl_shen", EX_CTRL_EX + C_WB_SHIFT, 21, sh_en.0 - 30, sh_en)?;
    {
        let src = b.0.outputs["ex_strip.q"][EX_CTRL_EX + C_SH_RIGHT];
        let sh_rt_drv = (sh_rt.0 + 1, sh_rt.1, sh_rt.2 + 1);
        b.0.build.cells.remove(&sh_rt);
        let mut pts = vec![
            src,
            (src.0, -30, 90),
            (src.0 + 4, -26, 90),
            (sh_rt_drv.0, -26, 90),
            (sh_rt_drv.0, -26, 86),
        ];
        push_stair(&mut pts, (sh_rt_drv.0, -26, 86), 22, 0, -1);
        pts.push(sh_rt_drv);
        b.path("ctl_shrt", &pts, true, true)?;
        b.0.inputs.get_mut("shift.right").unwrap()[0] = sh_rt_drv;
    }
    route_east_ctl(b, "ctl_shar", EX_CTRL_EX + C_SH_ARITH, 64, 240, sh_ar)?;
    {
        let src = b.0.outputs["ex_strip.q"][EX_CTRL_EX + C_WB_LINK];
        let dst = b.0.inputs["link_gate.sel"][0]; // (271, 2, 76)
        let mut pts = vec![src, (src.0, -30, 92), (src.0 + 4, -26, 92), (198 + DX, -26, 92)];
        push_stair(&mut pts, (198 + DX, -26, 92), 28, 1, 0);
        pts.push((235 + DX, 2, 92));
        pts.push((235 + DX, 2, dst.2));
        pts.push(dst);
        b.path("ctl_wblink", &pts, true, true)?;
    }

    // 9b. L1 `cache_ctrl` + `ram.wb_load` + `cache_gate.sel`:
    {
        let src = b.0.outputs["ex_strip.q"][EX_CTRL_EX + C_WB_LOAD];
        let cc_wbl = b.0.inputs["cache_ctrl.addr"][0];
        b.path(
            "ctl_wbload",
            &[
                src,
                (src.0, -30, 94),
                (src.0 - 4, -26, 94),
                (38, -26, 94),
                (38, -26, -126),
                (cc_wbl.0, -26, -126),
                (cc_wbl.0, -34, -118),
                cc_wbl,
            ],
            true,
            true,
        )?;

        let chit = b.0.outputs["cache.hit"][0];
        let cc_hit = b.0.inputs["cache_ctrl.addr"][2];
        let ep_ch = b.spiral_drop_down("cache_hit_dn", chit.0 + 5, chit.2 - 1, chit.1, -34, Dir::West, Dir::South)?;
        b.or_into("cache_hit_dn", &[chit, (ep_ch.entry.0 - 1, chit.1, chit.2)], ep_ch.entry)?;
        b.path(
            "cache_hit_dn",
            &[ep_ch.exit, (ep_ch.exit.0, -34, -116), (cc_hit.0, -34, -116), cc_hit],
            false,
            true,
        )?;

        let cg_sel = b.0.inputs["cache_gate.sel"][0];
        let cc_q0 = b.0.outputs["cache_ctrl.q"][0];
        let ep_cg = b.glass_tower_up("ctl_cgate", cg_sel.0 - 6, cg_sel.2 - 5, -26, cg_sel.1, Dir::East, Dir::East)?;
        b.or_into("ctl_cgate", &[cc_q0, (cc_q0.0, -26, ep_cg.entry.2), (ep_cg.entry.0 + 1, -26, ep_cg.entry.2)], ep_cg.entry)?;
        b.path("ctl_cgate", &[ep_cg.exit, (ep_cg.exit.0, cg_sel.1, cg_sel.2), cg_sel], false, true)?;

        let r_wbl = b.0.inputs["ram.wb_load"][0];
        let cc_q1 = b.0.outputs["cache_ctrl.q"][1];
        let ep_wl = b.glass_tower_up("ctl_rwbl", r_wbl.0 + 4, r_wbl.2 - 1, -26, r_wbl.1, Dir::West, Dir::West)?;
        b.or_into(
            "ctl_rwbl",
            &[cc_q1, (cc_q1.0, -26, -116), (168 + DX, -26, -116), (168 + DX, -26, ep_wl.entry.2), (ep_wl.entry.0 - 1, -26, ep_wl.entry.2)],
            ep_wl.entry,
        )?;
        b.path("ctl_rwbl", &[ep_wl.exit, r_wbl], false, true)?;
    }

    // 9c. `ram.size[0..2]` and `ram.unsigned` + `size1` taps to `cache_ctrl` & `mmio_demux`:
    route_to_ram_ctrl(
        b,
        "ctl_msize0",
        b.0.outputs["ex_strip.q"][EX_CTRL_EX + C_MEM_SIZE0],
        76,
        342 + DX,
        -208,
        b.0.inputs["ram.size"][0],
    )?;
    route_to_ram_ctrl(
        b,
        "ctl_msize1",
        b.0.outputs["ex_strip.q"][EX_CTRL_EX + C_MEM_SIZE1],
        78,
        346 + DX,
        -206,
        b.0.inputs["ram.size"][1],
    )?;
    {
        let x_s1 = 346 + DX;
        let z_cc = if b.0.build.cells.get(&(x_s1, -28, -126)).map(String::as_str) == Some(DUST) { -126 } else { -127 };
        let cc_s1 = b.0.inputs["cache_ctrl.addr"][1];
        b.path(
            "cc_size1",
            &[(x_s1, -28, z_cc), (x_s1 + 2, -28, z_cc), (x_s1 + 2, -34, z_cc - 6), (cc_s1.0, -34, z_cc - 6), cc_s1],
            true,
            true,
        )?;
        let z_dm = if b.0.build.cells.get(&(x_s1, -28, -50)).map(String::as_str) == Some(DUST) { -50 } else { -51 };
        let dm_s1 = b.0.inputs["mmio_demux.addr"][5];
        let ep_ds = b.spiral_drop_down("dm_size1", dm_s1.0 - 1, -46, -28, -46, Dir::North, Dir::South)?;
        b.or_into(
            "dm_size1",
            &[
                (x_s1, -28, z_dm),
                (369 + DX, -28, z_dm),
                (371 + DX, -26, z_dm),
                (373 + DX, -26, z_dm),
                (375 + DX, -28, z_dm),
                (ep_ds.entry.0, -28, z_dm),
                (ep_ds.entry.0, -28, ep_ds.entry.2 - 1),
            ],
            ep_ds.entry,
        )?;
        b.path("dm_size1", &[ep_ds.exit, dm_s1], false, true)?;
    }
    route_to_ram_ctrl(
        b,
        "ctl_loadu",
        b.0.outputs["ex_strip.q"][EX_CTRL_EX + C_LOAD_U],
        80,
        372 + DX,
        -200,
        b.0.inputs["ram.unsigned"][0],
    )?;

    // 9d. Local under-ALU `br_slt.addr[0..14]` (`(356 - 4*i, -38, 146)`)!
    //     Planar EASTBOUND lanes at `Y = -38`: `br_i = 0 (X=356, E)` gets NORTHMOST `z_e = 54`;
    //     `br_i = 13 (X=304, W)` gets SOUTHMOST `z_e = 80` -> ZERO CROSSINGS!
    let route_to_br = |b: &mut Board, name: &str, slot: usize, br_i: usize| -> WiringResult {
        let src = b.0.outputs["ex_strip.q"][slot];
        let dst = b.0.inputs["br_slt.addr"][br_i]; // (356 - 4*br_i, -38, 146)
        let z_e = 54 + 2 * br_i as i32; // br_i=0 (356, E) -> 54 (N); br_i=13 (304, W) -> 80 (S)!
        b.path(
            name,
            &[
                src,
                (src.0, -30, z_e + 8),
                (src.0, -38, z_e),
                (dst.0, -38, z_e),
                dst,
            ],
            true,
            true,
        )
    };
    route_to_br(b, "br_valid", EX_VALID_EX, 0)?;
    route_to_br(b, "br_stop", EX_STOP_EX, 1)?;
    route_to_br(b, "br_jal", EX_CTRL_EX + C_IS_JAL, 2)?;
    route_to_br(b, "br_jalr", EX_CTRL_EX + C_IS_JALR, 3)?;
    route_to_br(b, "br_branch", EX_CTRL_EX + C_IS_BRANCH, 4)?;
    route_to_br(b, "br_f3_0", EX_CTRL_EX + C_BR_F3_0, 5)?;
    route_to_br(b, "br_f3_1", EX_CTRL_EX + C_BR_F3_1, 6)?;
    route_to_br(b, "br_f3_2", EX_CTRL_EX + C_BR_F3_2, 7)?;
    route_to_br(b, "br_wbslt", EX_CTRL_EX + C_WB_SLT, 12)?;
    route_to_br(b, "br_wbsltu", EX_CTRL_EX + C_WB_SLTU, 13)?;

    // Also route `is_jalr` -> `pc_mux_tgt.sel` (`(-47, -2, 136)`):
    {
        let dst = b.0.inputs["pc_mux_tgt.sel"][0];
        let src = b.0.outputs["ex_strip.q"][EX_CTRL_EX + C_IS_JALR];
        let mut pts = vec![
            (src.0, -30, 84),
            (src.0 + 2, -30, 84),
            (src.0 + 2, -30, 62),
            (src.0 + 2, -22, 54),
            (140, -22, 54),
            (140, -22, 42),
            (-90, -22, 42),
            (-90, -22, 132),
            (-88, -22, 132),
        ];
        push_stair(&mut pts, (-88, -22, 132), 20, 1, 0);
        pts.push((-50, -2, 132));
        pts.push((-50, -2, dst.2));
        pts.push(dst);
        b.path("jalr_muxsel", &pts, true, true)?;
    }

    // 9e. Ultra-short local drops from `alu` (`dp.eq`, `dp.lt_u`, `dp.op_a31`, `dp.op_b31`) -> `br_slt.addr[8..12]`!
    //     Drop to `Y = -42` so all 4 sail cleanly 4 blocks UNDER eastbound `br_valid..br_f3_2` (`Y = -38, Z = 54..68`)
    //     and 2 blocks ABOVE `rdnz_spine` (`Y = -44, Z = 74`), climbing `+4` back to `Y = -38` at `Z = 100..104`!
    {
        let dst = b.0.inputs["br_slt.addr"][8]; // (324, -38, 146)
        let ep = b.spiral_drop_down("br_eq", 394 + DX, 14, dp.eq.1, -42, Dir::East, Dir::South)?;
        b.or_into("br_eq", &[dp.eq, (dp.eq.0, dp.eq.1, ep.entry.2), (ep.entry.0 + 1, dp.eq.1, ep.entry.2)], ep.entry)?;
        b.path("br_eq", &[ep.exit, (ep.exit.0, -42, 52), (dst.0, -42, 52), (dst.0, -42, 100), (dst.0, -38, 104), dst], true, true)?;
    }
    {
        let dst = b.0.inputs["br_slt.addr"][9]; // (320, -38, 146)
        let ep = b.spiral_drop_down("br_ltu", 320 + DX, -28, 64, -42, Dir::South, Dir::South)?;
        b.or_into(
            "br_ltu",
            &[dp.lt_u, (334 + DX, 64, dp.lt_u.2), (334 + DX, 64, -22), (ep.entry.0, 64, -22), (ep.entry.0, 64, ep.entry.2 + 1)],
            ep.entry,
        )?;
        b.path("br_ltu", &[ep.exit, (ep.exit.0, -42, 50), (dst.0, -42, 50), (dst.0, -42, 100), (dst.0, -38, 104), dst], true, true)?;
    }
    {
        let dst = b.0.inputs["br_slt.addr"][10]; // (316, -38, 146)
        let ep = b.spiral_drop_down("br_a31", 316 + DX, -28, 66, -42, Dir::South, Dir::South)?;
        b.or_into(
            "br_a31",
            &[dp.op_a31, (dp.op_a31.0, 62, 2), (dp.op_a31.0, 66, 6), (ep.entry.0, 66, 6), (ep.entry.0, 66, ep.entry.2 + 1)],
            ep.entry,
        )?;
        b.path("br_a31", &[ep.exit, (ep.exit.0, -42, 48), (dst.0, -42, 48), (dst.0, -42, 100), (dst.0, -38, 104), dst], true, true)?;
    }
    {
        let dst = b.0.inputs["br_slt.addr"][11]; // (312, -38, 146)
        let ep = b.spiral_drop_down("br_b31", 312 + DX, -28, 66, -42, Dir::South, Dir::South)?;
        b.or_into(
            "br_b31",
            &[dp.op_b31, (dp.op_b31.0, 62, -18), (dp.op_b31.0 + 4, 66, -18), (ep.entry.0, 66, -18), (ep.entry.0, 66, ep.entry.2 + 1)],
            ep.entry,
        )?;
        b.path("br_b31", &[ep.exit, (ep.exit.0, -42, 46), (dst.0, -42, 46), (dst.0, -42, 100), (dst.0, -38, 104), dst], true, true)?;
    }

    // 9f. Local `exec_gate.addr[0..7]` (`(356 - 4*i, -38, 214)`):
    //     0: valid_ex, 1: stop_ex, 2: reg_we_ex, 3: rd_nz_ex (wired above at X=376!),
    //     4: valid_rf (`rf_strip.q[RF_VALID_RF]`), 5: is_halt_ex, 6: redirect_ex (wired in 9h!)
    //     All pass EAST of `br_slt` (`X = 370..382, Y = -38`) with monotonic planar turns at `Z = 194..206`!
    // `eg_valid` (`X = 66`, `z_w = 8`, `x_e = 382`), `eg_regwe` (`128`, `z_w = 10`, `x_e = 378`), `eg_halt` (`232`, `z_w = 12`, `x_e = 372`):
    // All 3 are strictly nested at `Y = -46` (`66 < 128 < 232`, `8 < 10 < 12`, `382 > 378 > 372` -> ZERO crossings!),
    // while `eg_stop` (`X = 242`, `x_e = 380`) runs cleanly 2 blocks below at `Y = -48, z_w = 16`!
    {
        let src = b.0.outputs["ex_strip.q"][EX_VALID_EX];
        let dst = b.0.inputs["exec_gate.addr"][0];
        let mut pts = vec![(src.0, -30, 94), (src.0 + 2, -30, 94)];
        push_stair(&mut pts, (src.0 + 2, -30, 94), -16, 0, -1); // -> Y = -46
        pts.push((src.0 + 2, -46, 8));
        pts.push((382, -46, 8));
        pts.push((382, -46, 10));
        pts.push((382, -38, 18));
        pts.push((382, -38, 206));
        pts.push((dst.0, -38, 206));
        pts.push(dst);
        b.path("eg_valid", &pts, true, true)?;
    }
    {
        let src = b.0.outputs["ex_strip.q"][EX_STOP_EX];
        let dst = b.0.inputs["exec_gate.addr"][1];
        let mut pts = vec![(src.0, -30, 94), (src.0 + 2, -30, 94)];
        push_stair(&mut pts, (src.0 + 2, -30, 94), -18, 0, -1); // -> Y = -48 (2 blocks below Y = -46!)
        pts.push((src.0 + 2, -48, 16));
        pts.push((380, -48, 16));
        pts.push((380, -48, 18));
        pts.push((380, -38, 28));
        pts.push((380, -38, 204));
        pts.push((dst.0, -38, 204));
        pts.push(dst);
        b.path("eg_stop", &pts, true, true)?;
    }
    for (name, slot, eg_i, x_e, z_turn, z_w) in [
        ("eg_regwe", EX_CTRL_EX + C_REG_WE, 2usize, 378i32, 202i32, 10i32),
        ("eg_halt", EX_CTRL_EX + C_IS_HALT, 5, 372, 196, 12),
    ] {
        let src = b.0.outputs["ex_strip.q"][slot];
        let dst = b.0.inputs["exec_gate.addr"][eg_i];
        let mut pts = vec![src, (src.0, -30, 94)];
        push_stair(&mut pts, (src.0, -30, 94), -16, 0, -1); // -> Y = -46 (4 blocks below br_ltu/a31/b31!)
        pts.push((src.0, -46, z_w));
        pts.push((x_e, -46, z_w));
        pts.push((x_e, -46, z_w + 2));
        pts.push((x_e, -38, z_w + 10));
        pts.push((x_e, -38, z_turn));
        pts.push((dst.0, -38, z_turn));
        pts.push(dst);
        b.path(name, &pts, true, true)?;
    }
    // (`eg_valid_rf` is no longer needed on `exec_gate`: `next_valid_rf` & `next_valid_ex` are computed
    // locally right at `X = 64` from `redir_pcmux` + `next_stop` + `rf_strip.q[RF_VALID_RF]`, cutting `-56 gt`!)

    // 9g. Local `mmio_demux.addr[0..5]` (`mem_we, stop, valid, ea8, ea9`; `5 = size1` wired above!):
    {
        let d0 = b.0.inputs["mmio_demux.addr"][0];
        let mw_src = b.0.outputs["ex_strip.q"][EX_CTRL_EX + C_MEM_WE];
        let mut pmw = vec![mw_src, (mw_src.0, -30, 20)];
        push_stair(&mut pmw, (mw_src.0, -30, 20), -16, 0, -1); // 20 -> 1 (`Y = -46`, clears Z=8..16 well above!)
        pmw.push((mw_src.0, -46, 0));
        pmw.push((288, -46, 0));
        pmw.push((288, -46, -56));
        pmw.push((d0.0, -46, -56));
        pmw.push(d0);
        b.path("dm_memwe", &pmw, true, true)?;

        // Tap `eg_stop` directly at `(292, -48, 16)` -> straight NORTH to `mmio_demux.addr[1]`:
        let d1 = b.0.inputs["mmio_demux.addr"][1];
        let x_st = if b.0.build.cells.get(&(292, -48, 16)).map(String::as_str) == Some(DUST) { 292 } else { 293 };
        b.path(
            "dm_stop",
            &[
                (x_st, -48, 16),
                (x_st, -48, 4),
                (x_st, -46, 2),
                (x_st, -46, -54),
                (d1.0, -46, -54),
                d1,
            ],
            true,
            true,
        )?;

        // Tap `eg_valid` directly at `(296, -46, 8)` -> straight NORTH on `Y = -46` to `mmio_demux.addr[2]`:
        let d2 = b.0.inputs["mmio_demux.addr"][2];
        let x_va = if b.0.build.cells.get(&(296, -46, 8)).map(String::as_str) == Some(DUST) { 296 } else { 297 };
        b.path(
            "dm_valid",
            &[
                (x_va, -46, 8),
                (x_va, -46, -52),
                (d2.0, -46, -52),
                d2,
            ],
            true,
            true,
        )?;
    }
    // Tap `dp.ea8` -> `mmio_demux.addr[3]` AND `dp.ea9` -> `mmio_demux.addr[4]`:
    for (name, src, dm_i, tx, z_turn) in [
        ("eg_ea8", dp.ea8, 3usize, 366 + DX, -50i32),
        ("eg_ea9", dp.ea9, 4usize, 374 + DX, -48i32),
    ] {
        let dst = b.0.inputs["mmio_demux.addr"][dm_i];
        let ep = b.spiral_drop_down(name, tx, -11, src.1, -46, Dir::South, Dir::North)?;
        b.or_into(name, &[src, (src.0, src.1, -5), (ep.entry.0, src.1, -5), (ep.entry.0, src.1, ep.entry.2 + 1)], ep.entry)?;
        b.path(name, &[ep.exit, (ep.exit.0, -46, z_turn), (dst.0, -46, z_turn), dst], true, true)?;
    }

    // 9h. Outputs of local `br_slt` (`(360, -30, 146)`):
    //     `q[0] = redirect` -> `exec_gate.addr[6]` (tiny local drop!) AND `pc_mux_next.sel` (`(-35, -2, 136)`)!
    //     `q[1] = slt_wb`   -> `dp.slt_wb_target` (`(270, 0, 72)`) via ultra-fast local `glow_riser_up`!
    {
        let src = b.0.outputs["br_slt.q"][0]; // (360, -30, 146)
        let eg_r = b.0.inputs["exec_gate.addr"][6]; // (332, -38, 214)
        // `redirect` -> `exec_gate.addr[6]`: straight east to `X = 382`, drop `-8` to `Y = -38`, south to `206`, west to `eg_r`!
        b.path(
            "redir_eg",
            &[
                src,
                (360, -30, 142),
                (370, -30, 142),
                (370, -30, 146),
                (370, -38, 154),
                (370, -38, 194),
                (eg_r.0, -38, 194),
                eg_r,
            ],
            true,
            true,
        )?;
        // `redirect` -> `pc_mux_next.sel` (`(-35, -2, 136)`): tap `(360, -30, 142)` heading WEST!
        let dst_pc = b.0.inputs["pc_mux_next.sel"][0]; // (-35, -2, 136)
        let ep_rp = b.glow_riser_up("redir_pcmux", -40, 136, -34, -2, Dir::South, Dir::East)?;
        b.or_into(
            "redir_pcmux",
            &[
                (360, -30, 142),
                (356, -30, 142),
                (352, -34, 142),
                (-40, -34, 142),
                (-40, -34, ep_rp.entry.2 + 1),
            ],
            ep_rp.entry,
        )?;
        b.path("redir_pcmux", &[ep_rp.exit, (ep_rp.exit.0, -2, dst_pc.2), dst_pc], false, true)?;
    }
    {
        // `slt_wb` (`(364, -30, 146)`) -> `dp.slt_wb_target` (`(270, 0, 72)`) via local `glow_riser_up` at `(365, 144)`!
        let src = b.0.outputs["br_slt.q"][1]; // (364, -30, 146)
        let ep = b.glow_riser_up("slt_wb", 368, 144, -30, 0, Dir::West, Dir::West)?;
        b.or_into("slt_wb", &[src, (364, -30, 144), (ep.entry.0 - 1, -30, 144)], ep.entry)?;
        b.or_into(
            "slt_wb",
            &[ep.exit, (dp.slt_wb_target.0, 0, ep.exit.2), (dp.slt_wb_target.0, 0, dp.slt_wb_target.2 + 1)],
            dp.slt_wb_target,
        )?;
    }

    // 9i. Outputs of local `exec_gate` (`(360, -30, 214)`):
    //     0: `file_we`       -> `wb_strip.data[WB_WE]` (`(272, -30, 100)`) AND `file.enable` (`(-5, -15, 6)`)
    //     1: `next_stop`     -> `ex_strip.data[EX_STOP_EX]` (`(240, -30, 100)`)
    //     2: `next_valid_rf` -> `rf_strip.data[RF_VALID_RF]` (`(64, -30, 128)`)
    //     3: `next_valid_ex` -> `ex_strip.data[EX_VALID_EX]` (`(64, -30, 100)`)
    {
        // `file_we` (`(360, -30, 214)`) -> drop to `Y = -36` -> west to `wb_strip.data[WB_WE]` (`272, -30, 100`),
        // AND continue west on `Y = -36, Z = 136` to `-158`, north to `Z = 6`, climb into `file.enable (-5, -15, 6)`!
        let src = b.0.outputs["exec_gate.q"][EG_OUT_FILE_WE]; // (360, -30, 214)
        let wb_we = b.0.inputs["wb_strip.data"][WB_WE]; // (272, -30, 100)
        let f_en = b.0.inputs["file.enable"][0]; // (-5, -15, 6)
        // Route north on `X = 296, Y = -36` (14 blocks ABOVE `imm_sel` at `-50` and west of `br_slt` `304`!)
        b.path(
            "eg_fwe_stem",
            &[src, (360, -30, 210), (354, -36, 210), (298, -36, 210), (298, -36, 132), (272, -36, 132)],
            true,
            false,
        )?;
        b.path(
            "eg_wb_we",
            &[(272, -36, 132), (272, -36, 108), (272, -30, 102), wb_we],
            true,
            true,
        )?;
        // Climb `-36 -> -15` via compact `glow_riser_up` at `(-9, 6)` (6 blocks below `rs1_a_0` flat at `Y = -9` -> ZERO crosstalk!):
        let ep_fe = b.glow_riser_up("eg_file_we", -9, f_en.2, -36, f_en.1, Dir::West, Dir::East)?;
        b.or_into(
            "eg_file_we",
            &[
                (272, -36, 132),
                (-158, -36, 132),
                (-158, -36, f_en.2),
                (ep_fe.entry.0 - 1, -36, f_en.2),
            ],
            ep_fe.entry,
        )?;
        b.path("eg_file_we", &[ep_fe.exit, f_en], false, true)?;
    }
    {
        // `next_stop` (`(364, -30, 214)`) -> `ex_strip.data[EX_STOP_EX]` (`(240, -30, 100)`):
        let src = b.0.outputs["exec_gate.q"][EG_OUT_NEXT_STOP]; // (364, -30, 214)
        let dst = b.0.inputs["ex_strip.data"][EX_STOP_EX]; // (240, -30, 100)
        b.path(
            "eg_to_stop",
            &[
                src,
                (364, -30, 212),
                (358, -36, 212),
                (296, -36, 212),
                (296, -36, 138),
                (296, -40, 134),
                (240, -40, 134),
                (240, -40, 112),
                (240, -30, 102),
                dst,
            ],
            true,
            true,
        )?;
    }
    {
        // Local fast pipeline flush/halt gate right at `X = 64` (cuts `-56 gt` off `br_slt -> V_RF / V_EX`!):
        //   kill          = redirect_ex | next_stop          (2-input OR at `(64, -40, 137)`)
        //   next_valid_rf = !kill                            (torch NOR -> `glow_riser_up` -> `rf_strip.data[RF_VALID_RF]`)
        //   next_valid_ex = valid_rf & !kill                 (SUBTRACT comparator at `(64, -30, 102)` -> `ex_strip.data[EX_VALID_EX]`)
        let kill_node = (64, -40, 140);
        b.on(kill_node, DUST)?;
        b.0.build.labels.insert(kill_node, "fast_kill".into());

        // Feeder 1 (`next_stop`): tap `eg_to_stop` at `(240, -40, 134)` -> west on `Y = -40, Z = 134` -> `or_into` EAST side of `kill_node`:
        let x_st = if b.0.build.cells.get(&(240, -40, 134)).map(String::as_str) == Some(DUST) { 240 } else { 241 };
        b.or_into(
            "kill_stop",
            &[(x_st, -40, 134), (66, -40, 134), (66, -40, 140), (65, -40, 140)],
            kill_node,
        )?;

        // Feeder 2 (`redirect_ex`): tap `redir_pcmux` at `(64/65, -34, 142)` -> drop `-6` west on `Z = 145` -> `or_into` SOUTH side of `kill_node`:
        let x_r = if b.0.build.cells.get(&(64, -34, 142)).map(String::as_str) == Some(DUST) { 64 } else { 65 };
        b.or_into(
            "kill_redir",
            &[
                (x_r, -34, 142),
                (x_r, -34, 145),
                (x_r - 6, -40, 145),
                (x_r - 6, -40, 142),
                (64, -40, 142),
                (64, -40, 141),
            ],
            kill_node,
        )?;

        // Output A: `next_valid_rf = !kill` -> TARGET inverter `(64, -40, 139 -> 138)` -> `glow_riser_up` `(64, 134)` -> `rf_strip.data[RF_VALID_RF]`:
        // Use `TARGET` (not `SOLID`) so the T-junction `kill_node` dust at `(64, -40, 140)` always redirects into `(64, -40, 139)`!
        let dst_vrf = b.0.inputs["rf_strip.data"][RF_VALID_RF]; // (64, -30, 128)
        b.put((64, -40, 139), crate::wire::TARGET)?;
        b.put((64, -41, 139), GLASS)?;
        b.put((64, -40, 138), "minecraft:redstone_wall_torch[facing=north,lit=true]")?;
        let ep_vrf = b.glow_riser_up("fast_vrf", 64, 134, -40, -30, Dir::South, Dir::North)?;
        // `ep_vrf.entry == (64, -40, 137)` is directly powered to ss=15 by the north wall torch at `(64, -40, 138)`!
        b.path("fast_vrf", &[ep_vrf.exit, dst_vrf], false, true)?;

        // Output B: `next_valid_ex = valid_rf & !kill` via `SUBTRACT(back = valid_rf, side = kill)` at `(64, -30, 102)`:
        let src_vrf = b.0.outputs["rf_strip.q"][RF_VALID_RF]; // (64, -30, 124)
        let dst_vex = b.0.inputs["ex_strip.data"][EX_VALID_EX]; // (64, -30, 100)
        b.path("vrf_to_cmp", &[src_vrf, (64, -30, 103)], true, true)?;
        let ep_vex = b.glow_riser_up("fast_vex_kill", 66, 105, -42, -30, Dir::South, Dir::North)?;
        b.or_into(
            "fast_vex_kill",
            &[
                kill_node,
                (62, -40, 140),
                (62, -42, 138),
                (62, -42, 110),
                (66, -42, 110),
                (66, -42, ep_vex.entry.2 + 1),
            ],
            ep_vex.entry,
        )?;
        // `ep_vex.exit == (66, -30, 103)` -> `(66, -30, 102)` -> repeater `(65, -30, 102)` pointing WEST into comparator `(64, -30, 102)`:
        b.on((66, -30, 102), DUST)?;
        b.0.build.labels.insert((66, -30, 102), "fast_vex_kill".into());
        b.rep((65, -30, 102), "east")?;
        b.on((64, -30, 102), "minecraft:comparator[facing=south,mode=subtract,powered=false]")?;
        b.on((64, -30, 101), DUST)?;
        b.0.build.labels.insert((64, -30, 101), "fast_vex_out".into());
        b.replace(dst_vex, &repeater("south"))?;
    }

    // 9j. Local `mmio_demux` outputs -> `ram.mem_we`, `cache.we`, `cache.invalidate`, `disp.we_lo`, `disp.we_hi`:
    {
        let r_src = b.0.outputs["mmio_demux.q"][MMIO_OUT_RAM_WE];
        let r_dst = b.0.inputs["ram.mem_we"][0];
        b.feed_ram_bottom_pin(
            "eg_ram_we",
            &[
                r_src,
                (r_src.0, -38, -60),
                (r_src.0 - 2, -40, -60),
                (338 + DX, -40, -60),
                (338 + DX, -38, -62),
                (338 + DX, -38, -210),
                (r_dst.0, -38, -210),
            ],
            r_dst,
        )?;

        for (name, qi, z_w, x_w, dst_key) in [
            ("eg_cache_we", MMIO_OUT_CACHE_WE, -68i32, -18 + DX, "cache.we"),
            ("eg_cache_inv", MMIO_OUT_CACHE_INV, -66i32, -22 + DX, "cache.invalidate"),
        ] {
            let src = b.0.outputs["mmio_demux.q"][qi];
            let dst = b.0.inputs[dst_key][0];
            let ep = b.glass_tower_up(name, x_w + 5, dst.2, -40, dst.1, Dir::West, Dir::East)?;
            b.or_into(
                name,
                &[
                    src,
                    (src.0, -38, z_w),
                    (src.0 - 2, -40, z_w),
                    (x_w, -40, z_w),
                    (x_w, -40, ep.entry.2),
                    (ep.entry.0 - 1, -40, ep.entry.2),
                ],
                ep.entry,
            )?;
            b.path(name, &[ep.exit, dst], false, true)?;
        }

        // `MmioBarrelDisplay64` write enables:
        //   `disp.we_lo` = `(518, -15, -185)`
        //   `disp.we_hi` = `(518, -3, -195)`
        // Use clean `glow_riser_up` risers at `(508, -185)` and `(508, -195)` east of `ram_a` (`486..496`)!
        for (name, qi, dst_key, y_run) in [
            ("eg_mmio_lo", MMIO_OUT_DISP_WE_LO, "disp.we_lo", -36i32),
            ("eg_mmio_hi", MMIO_OUT_DISP_WE_HI, "disp.we_hi", -38i32),
        ] {
            let src = b.0.outputs["mmio_demux.q"][qi];
            let dst = b.0.inputs[dst_key][0];
            let ep = b.glow_riser_up(name, 508, dst.2, y_run, dst.1, Dir::West, Dir::East)?;
            let mut pm = vec![src];
            if y_run != src.1 {
                pm.push((src.0, src.1, src.2 - 2));
                pm.push((src.0, y_run, src.2 - 2 - (src.1 - y_run).abs()));
            }
            pm.push((src.0, y_run, ep.entry.2));
            pm.push((ep.entry.0 - 1, y_run, ep.entry.2));
            b.or_into(name, &pm, ep.entry)?;
            b.path(name, &[ep.exit, dst], false, true)?;
        }
    }

    // =========================================================================
    // 10. HALT Lamp, Wave-Equalized 12-Endpoint Clock Tree, and On-Board Oscillator
    // =========================================================================
    // 10a. Physical `HALT_LAMP` at `(152, -20, -170)` driven by `ex_strip.q[EX_STOP_EX]` tapped off `eg_stop`:
    b.put(HALT_LAMP, "minecraft:redstone_lamp[lit=false]")?;
    b.put((HALT_LAMP.0, HALT_LAMP.1 - 1, HALT_LAMP.2), GLASS)?;
    {
        let st_x = b.0.outputs["ex_strip.q"][EX_STOP_EX].0 + 2; // 242
        let mut pts = vec![
            (st_x, -48, 16),
            (st_x - 2, -48, 16),
            (st_x - 6, -44, 16),
            (38, -44, 16),
            (38, -44, -170),
            (118, -44, -170),
        ];
        push_stair(&mut pts, (118, -44, -170), 24, 1, 0);
        pts.push((HALT_LAMP.0 - 1, HALT_LAMP.1, HALT_LAMP.2));
        b.path("halt_lamp_drv", &pts, true, true)?;
    }

    // 10b. Master Clock Lever at `CLK_LEVER = (160, -20, -170)`:
    let (cx, cy, cz) = CLK_LEVER;
    let clk_out = (cx, cy, cz - 1);
    b.input("clk", CLK_LEVER)?;
    b.on(clk_out, DUST)?;

    // --- Group A (~56 gt): `file`, `ram`, `cache`, `disp` (24-gt pulse!), `imm_ex`, `wb_last`, `id_ex_a`, `id_ex_b` ---
    // A1: `ram.clk` + `disp.clk` (24-gt glitch-free rising-edge pulse former):
    {
        let dst = b.0.inputs["ram.clk"][0];
        let z_clk = -230;
        b.path(
            "clk_ram",
            &[
                clk_out,
                (160, -20, z_clk),
                (dst.0 - 4, -20, z_clk),
                (dst.0 - 3, dst.1, z_clk),
                (dst.0, dst.1, z_clk),
                dst,
            ],
            true,
            true,
        )?;
        b.equalize_delay((170, -20, z_clk), 1, 0, 12)?;

        // `disp.clk` (`(518, -15, -188)`) with 24-gt pulse former at `(302, -42, -190)` -> `glow_riser_up` at `(508, -188)`:
        let disp_clk = b.0.inputs["disp.clk"][0];
        let mut pc_pre = vec![(160, -20, -190), (162, -20, -190)];
        push_stair(&mut pc_pre, (162, -20, -190), -22, 1, 0);
        pc_pre.push((299, -42, -190));
        pc_pre.dedup();
        b.path("clk_disp_pre", &pc_pre, true, true)?;
        b.on((300, -42, -190), DUST)?;
        b.0.build.labels.insert((300, -42, -190), "clk_disp_pre".into());
        b.on((301, -42, -190), DUST)?;
        b.0.build.labels.insert((301, -42, -190), "clk_disp_pre".into());
        b.on((302, -42, -190), "minecraft:comparator[facing=west,mode=subtract,powered=false]")?;
        b.rep((303, -42, -190), "west")?;
        b.on((304, -42, -190), DUST)?;
        b.0.build.labels.insert((304, -42, -190), "clk_disp".into());
        let rep4_s = repeater("south").replace("delay=1", "delay=4");
        b.on((300, -42, -191), DUST)?;
        b.0.build.labels.insert((300, -42, -191), "clk_disp_pre".into());
        for z in (-194..=-192).rev() {
            b.on((300, -42, z), &rep4_s)?;
        }
        b.on((300, -42, -195), DUST)?;
        b.0.build.labels.insert((300, -42, -195), "clk_disp_d".into());
        b.path("clk_disp_d", &[(300, -42, -195), (302, -42, -195), (302, -42, -192)], false, false)?;
        b.rep((302, -42, -191), "north")?;
        let ep_dc = b.glow_riser_up("clk_disp", 508, disp_clk.2, -42, disp_clk.1, Dir::West, Dir::East)?;
        b.or_into(
            "clk_disp",
            &[(304, -42, -190), (504, -42, -190), (504, -42, ep_dc.entry.2), (ep_dc.entry.0 - 1, -42, ep_dc.entry.2)],
            ep_dc.entry,
        )?;
        b.path("clk_disp", &[ep_dc.exit, disp_clk], false, true)?;
    }

    // A2: `file.clk` + `cache.clk`:
    {
        let dst = b.0.inputs["file.clk"][0];
        b.path(
            "clk_file",
            &[
                clk_out,
                (156, -20, -171),
                (156, -20, -173),
                (-32, -20, -173),
                (-32, -20, dst.2),
                (-28, -20, dst.2),
                (-23, dst.1, dst.2),
                (dst.0 - 1, dst.1, dst.2),
            ],
            true,
            true,
        )?;
        b.replace(dst, DUST)?;

        let cclk = b.0.inputs["cache.clk"][0];
        let x_tap = if b.0.build.cells.get(&(-24, -20, -173)).map(String::as_str) == Some(DUST) { -24 } else { -25 };
        b.path(
            "clk_cache",
            &[
                (x_tap, -20, -173),
                (x_tap, -20, cclk.2),
                (x_tap + 2, -20, cclk.2),
                (x_tap + 4, cclk.1, cclk.2),
                cclk,
            ],
            true,
            true,
        )?;
    }

    // A3 + Group B clocks: share `clk_pipe_stem` (`(160,-20,-171)` -> `(split_x, -46, -171)`),
    // cleanly under `cache`/`ram` with zero conflict with `halt_lamp`!
    {
        let mut trunk = vec![clk_out, (166, -20, -171)];
        let bot = push_stair(&mut trunk, (166, -20, -171), -26, 1, 0); // -> Y = -46
        trunk.push((bot.0 + 2, -46, -171));
        b.path("clk_pipe_stem", &trunk, true, false)?;
        let split_x = bot.0 + 2;

        // Fast Group-A inline `PipelineReg(32)` clocks (`imm_ex`, `id_ex_b`, `wb_last`, `id_ex_a`) at ~56 gt:
        // Run south on `X = split_x, Y = -46` -> drop to `Y = -48` (under `eg_valid/regwe/halt` at `-46`,
        // west of `eg_stop` at `X >= 242`!) -> `glow_riser_up` straight into each `PipelineReg.clk` (`Y = -3`)!
        let imex_c = b.0.inputs["imm_ex.clk"][0]; // (144, -3, -69)
        let idb_c = b.0.inputs["id_ex_b.clk"][0]; // (236, -3, -19)
        let wbl_c = b.0.inputs["wb_last.clk"][0]; // (236, -3, 5)
        let ida_c = b.0.inputs["id_ex_a.clk"][0]; // (236, -3, 19)

        b.path(
            "clk_pipe_fast",
            &[
                (split_x, -46, -171),
                (split_x, -46, -167),
                (split_x, -48, -165),
                (split_x, -48, -58),
                (225, -48, -58),
            ],
            true,
            false,
        )?;
        b.equalize_delay((split_x, -48, -154), 0, 1, 24)?; // align inline PipelineRegs (~52 gt) with file.clk/ram.clk (~56 gt)!

        // Branch `imm_ex.clk` (`(144, -3, -69)`): `PipelineReg.clk` MUST be `DUST` so it drives BOTH
        // the north fast branch AND the west delayed branch of its internal rising-edge pulse former!
        // Riser at `Z = -63` (`ep_ie.entry = (144, -48, -60)`) so `Z = -58` turns cleanly NORTH onto `Z = -59`!
        let ep_ie = b.glow_riser_up("clk_imm_ex", imex_c.0, -63, -48, imex_c.1, Dir::South, Dir::North)?;
        b.or_into(
            "clk_imm_ex",
            &[(split_x, -48, -58), (ep_ie.entry.0, -48, -58), (ep_ie.entry.0, -48, ep_ie.entry.2 + 1)],
            ep_ie.entry,
        )?;
        b.path("clk_imm_ex", &[ep_ie.exit, (imex_c.0, imex_c.1, imex_c.2 + 1)], false, true)?;
        b.replace(imex_c, DUST)?;

        // Branch `id_ex_b.clk`, `wb_last.clk`, `id_ex_a.clk` along `X = 225, Y = -48` -> risers at `X = 229`:
        b.path_with_span("clk_idex_rail", &[(225, -48, -58), (225, -48, 24)], true, false, 13)?;
        for (name, dst, rz, z_app, dz_in) in [
            ("clk_idex_b", idb_c, idb_c.2 - 2, idb_c.2 - 2, -1i32), // Z = -21 -> repeater at -20 pointing south into DUST -19
            ("clk_wblast", wbl_c, wbl_c.2, wbl_c.2 + 2, 1),         // riser Z = 5 -> jog Z = 7 -> repeater at 6 pointing north into DUST 5
            ("clk_idex_a", ida_c, ida_c.2 + 4, ida_c.2 + 4, 1),     // Z = +23 -> repeater at 20 pointing north into DUST 19
        ] {
            let ep = b.glow_riser_up(name, 229, rz, -48, dst.1, Dir::West, Dir::East)?;
            b.or_into(name, &[(225, -48, ep.entry.2), (ep.entry.0 - 1, -48, ep.entry.2)], ep.entry)?;
            let mut po = vec![ep.exit];
            if ep.exit.2 != z_app {
                po.push((ep.exit.0, dst.1, z_app));
            }
            po.push((dst.0, dst.1, z_app));
            po.push((dst.0, dst.1, dst.2 + dz_in));
            po.dedup();
            b.path(name, &po, false, true)?;
            b.replace(dst, DUST)?;
        }

        // B1a: `ex_strip.clk` (`(ex_c.0, -38, 96)`): run at `Y = -48` (2 blocks below `eg_valid/regwe/halt` at `-46`!):
        let ex_clk = b.0.inputs["ex_strip.clk"][0];
        b.path(
            "clk_ex_strip",
            &[
                (split_x, -46, -171),
                (split_x, -46, -175),
                (split_x - 2, -48, -175),
                (ex_clk.0, -48, -175),
                (ex_clk.0, -48, 82),
                (ex_clk.0, -38, 92),
                (ex_clk.0, -38, 95),
            ],
            true,
            true,
        )?;
        b.replace(ex_clk, DUST)?;
        b.equalize_delay((ex_clk.0, -48, -160), 0, 1, 10)?; // ~48 + 10 = ~58 gt (+2 gt after Group A, +8 gt EX budget!)

        // B1b: `wb_strip.clk` (`(wb_c.0, -38, 96)`): climb `-50 -> -38` at `X = 246` (west of ALL `rdex_to_wb` >= 250!),
        // then east at `Y = -38, Z = 92` (`4` blocks above `rdex_to_wb` at `-42`!) into `wb_strip.clk`!
        let wb_clk = b.0.inputs["wb_strip.clk"][0];
        let mut pwb = vec![
            (split_x, -46, -171),
            (split_x + 2, -46, -171),
            (split_x + 6, -50, -171),
            (246, -50, -171),
            (246, -50, 74),
        ];
        push_stair(&mut pwb, (246, -50, 74), 12, 0, 1); // 74 -> 89 (`Y = -38`)
        pwb.push((246, -38, 92));
        pwb.push((wb_clk.0, -38, 92));
        pwb.push((wb_clk.0, -38, 95));
        b.path("clk_wb_strip", &pwb, true, true)?;
        b.replace(wb_clk, DUST)?;
        b.equalize_delay((246, -50, -160), 0, 1, 6)?; // ~52 + 6 = ~58 gt (aligned 1:1 with ex_strip.clk!)

        // B1c: `imm_rf.clk` (`(134, -3, -69)`): tap `clk_ex_strip` at `(ex_clk.0, -48, -58)`,
        // equalize `+8 gt` so `imm_rf` keeps its full `+14 gt` hold margin after `imm_ex`!
        let imrf_c = b.0.inputs["imm_rf.clk"][0];
        let z_ir = if b.0.build.cells.get(&(ex_clk.0, -48, -58)).map(String::as_str) == Some(DUST) { -58 } else { -57 };
        let ep_ir = b.glow_riser_up("clk_imm_rf", imrf_c.0, -63, -48, imrf_c.1, Dir::South, Dir::North)?;
        b.or_into(
            "clk_imm_rf",
            &[(ex_clk.0, -48, z_ir), (ep_ir.entry.0, -48, z_ir), (ep_ir.entry.0, -48, ep_ir.entry.2 + 1)],
            ep_ir.entry,
        )?;
        b.equalize_delay((ex_clk.0 + 2, -48, z_ir), 1, 0, 8)?;
        b.path("clk_imm_rf", &[ep_ir.exit, (imrf_c.0, imrf_c.1, imrf_c.2 + 1)], false, true)?;
        b.replace(imrf_c, DUST)?;

        // B2: `rf_strip.clk` (`(rf_c.0, -38, 124)`): tap `clk_ex_strip` at `(ex_clk.0, -48, 78)` + `+6 gt` delay (~80 gt)!
        let rf_clk = b.0.inputs["rf_strip.clk"][0];
        let z_rf = if b.0.build.cells.get(&(ex_clk.0, -48, 78)).map(String::as_str) == Some(DUST) { 78 } else { 77 };
        b.path(
            "clk_rf_strip",
            &[
                (ex_clk.0, -48, z_rf),
                (rf_clk.0, -48, z_rf),
                (rf_clk.0, -48, 110),
                (rf_clk.0, -38, 120),
                (rf_clk.0, -38, 123),
            ],
            true,
            true,
        )?;
        b.replace(rf_clk, DUST)?;
        b.equalize_delay((rf_clk.0, -48, 86), 0, 1, 6)?;
    }

    // 10c. Optional On-Board Oscillator with locked-high HALT inhibit:
    if let Some(p) = period {
        Oscillator::new(p).mount(&mut b.0, "clk", "osc")?;
        let (hx, hy, hz) = HALT_LAMP;
        b.0.build.cells.insert((hx, hy - 2, hz), FLOOR.into());
        b.0.build.cells.insert((hx, hy - 1, hz), DUST.into());
        b.path(
            "halt_inhibit",
            &[
                (hx, hy - 1, hz),
                (hx, hy - 2, hz + 1),
                (hx, hy - 2, cz + 2),
                (cx - 6, hy - 2, cz + 2),
                (cx - 4, cy, cz + 2),
                (cx - 2, cy, cz + 2),
            ],
            false,
            true,
        )?;
        b.rep((cx - 1, cy, cz + 2), "west")?;
        b.on((cx - 2, cy, cz), DUST)?;
        b.rep((cx - 2, cy, cz + 1), "north")?;
    }

    Ok(())
}
