//! Stage-1 instruction fetch/decode, pipeline registers (`issue` & `imm_reg`),
//! branch/SLT/PC-update logic, execution control distribution, HALT lamp, and clock/oscillator.
#![allow(dead_code)]

use crate::{
    datapath::DatapathPins,
    decode::{self, *},
    vert::{glass_tower_up, spiral_drop_down, Dir},
    wire::{push_stair, Board, WiringResult, FLOOR, GLASS, SOLID},
};
use nucleation_hdl::{
    hardware::Point,
    pla::{repeater, DUST},
    Alu, ControlRom, Oscillator, RegisterStrip, WordMux,
};

pub const ISSUE_ORIGIN: Point = (-32, -30, 100);
pub const IMM_REG_ORIGIN: Point = (400, -30, 100);
pub const PROGRAM_ORIGIN: Point = (240, -48, 270);

pub const B_PC_IF: usize = 0; // 0..8
pub const B_PC_EX: usize = 8; // 8..16
pub const B_PC_EX_P4: usize = 16; // 16..24
pub const B_VALID: usize = 24;
pub const B_STOP: usize = 25;
pub const B_RS1: usize = 26; // 26..31
pub const B_RS2: usize = 31; // 31..36
pub const B_RD: usize = 36; // 36..41
pub const B_CTRL: usize = 41; // 41..69 (RV32IM)
pub const ISSUE_WIDTH: usize = 69;

/// Master clock input lever (dust 1 block north at `(CLK_LEVER.0, CLK_LEVER.1, CLK_LEVER.2 - 1)`
/// so `Oscillator::mount` attaches directly). Placed centrally north of `file` and south of `ram`
/// so all four clock branches (`file.clk`, `ram.clk`, `issue.clk`, `imm_reg.clk`) equalize cleanly.
pub const CLK_LEVER: Point = (160, -20, -170);

/// Physical HALT indicator lamp driven by `issue.q[B_STOP]`.
pub const HALT_LAMP: Point = (152, -20, -170);

/// Helper: deliver a signal from `issue.q` (`Y = -30`) into one of the bottom `ram` control pins
/// at `(dst.0, -32, -380)` by routing on `Y = -27` (5 blocks above `ram`'s `ld_*` at `-32`,
/// 11 blocks below `banks` at `-16`), then dropping `-5` along `X = dst.0 - 2` (`Z = -375 -> -380`).
fn route_to_ram_ctrl(
    b: &mut Board,
    name: &str,
    src: Point,
    z_east: i32,
    x_lane: i32,
    z_turn_north: i32,
    dst: Point,
) -> WiringResult {
    // Run north on `Y = -30` to `z_east`, climb `+2` to `Y = -28` going east, north along `x_lane` to `Z = -176`,
    // drop `-10` to `Y = -38`, east on `z_turn_north` to `dst.0`, then 2-torch vertical feed straight up into `dst`!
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

/// Build Stage-1, pipeline registers, PC/branch logic, control routing, and clock distribution.
pub fn build_control(b: &mut Board, dp: &DatapathPins, period: Option<u64>) -> WiringResult {
    // =========================================================================
    // 1. Place all Stage-1, pipeline, and control tiles
    // =========================================================================
    let issue = RegisterStrip::new(ISSUE_WIDTH).center_clock(true).build()?.tile()?;
    let imm_reg = RegisterStrip::new(32).center_clock(true).build()?.tile()?;
    let ctrl_rom = decode::ctrl_im_rom()?
        .folded(2, &[-1, -2, -3, -4, -5, -6, -7, -8, -9, -10], 0)?
        .tile()?;
    let imm_rom = decode::imm_rom()?
        .folded(4, &(0..30).map(|i| -(i as i32) - 1).collect::<Vec<_>>(), 0)?
        .tile()?;
    let program = ControlRom::image(8, 32, &[], 16)?.tile()?;
    let pc_inc = ControlRom::incrementer(8)?
        .folded(2, &[-1, -2, -3, -4, -5, -6, -7, -8, 8], 0)?
        .tile()?;
    let br_slt = decode::branch_slt_rom()?
        .folded(2, &(0..14).map(|i| -(i as i32) - 1).collect::<Vec<_>>(), 0)?
        .tile()?;
    let exec_gate = decode::exec_gate_rom()?
        .folded(1, &[-1, -2, -3, -4, -5, -6, -7], 0)?
        .tile()?;
    let mmio_demux = decode::mmio_demux_rom()?
        .folded(1, &[-1, -2, -3, -4, -5, -6], 0)?
        .tile()?;
    let cache_ctrl = decode::cache_ctrl_rom()?
        .folded(1, &[-1, -2, -3], 0)?
        .tile()?;
    let pc_add = Alu::new().word_width(8).build()?.tile()?;
    let mux8 = WordMux::new(8).build()?.tile()?;

    b.0.place("issue", &issue, ISSUE_ORIGIN)?;
    b.0.place("imm_reg", &imm_reg, IMM_REG_ORIGIN)?;
    b.0.place("ctrl_rom", &ctrl_rom, (132, -30, 138))?;
    b.0.place("imm_rom", &imm_rom, (400, -30, 126))?;
    b.0.place("program", &program, PROGRAM_ORIGIN)?;
    b.0.place("pc_inc", &pc_inc, (32, -30, 126))?;
    b.0.place("br_slt", &br_slt, (-60, -30, 146))?;
    b.0.place("exec_gate", &exec_gate, (-60, -30, 214))?;
    b.0.place("mmio_demux", &mmio_demux, (402, -38, -40))?;
    b.0.place("cache_ctrl", &cache_ctrl, (162, -26, -112))?;
    b.0.place("pc_add", &pc_add, (-70, 0, 110))?;
    b.0.place("pc_mux_tgt", &mux8, (-46, 0, 110))?;
    b.0.place("pc_mux_next", &mux8, (-34, 0, 110))?;

    // =========================================================================
    // 2. Direct Stage-1 outputs -> pipeline register inputs (`Z = 126 -> 100`)
    // =========================================================================
    for c in 0..CTRL_IM_OUTPUTS {
        b.path(
            &format!("ctrl_to_iss_{c}"),
            &[b.0.outputs["ctrl_rom.q"][c], b.0.inputs["issue.data"][B_CTRL + c]],
            true,
            true,
        )?;
    }
    for i in 0..32 {
        b.path(
            &format!("imm_to_reg_{i}"),
            &[b.0.outputs["imm_rom.q"][i], b.0.inputs["imm_reg.data"][i]],
            true,
            true,
        )?;
    }
    for i in 0..8 {
        let src = b.0.outputs["pc_inc.q"][i]; // (32 + 4*i, -30, 126)
        let dst = b.0.inputs["issue.data"][B_PC_EX_P4 + i]; // (32 + 4*i, -30, 100)
        // `first = true, span = 13` -> period 14 = even, so ALL EVEN Z (`124, 122, ..., 104`) are DUST!
        b.path_with_span(&format!("pcinc_to_p4_{i}"), &[src, dst], true, true, 13)?;
    }

    // =========================================================================
    // 3. Stage-1 Instruction ROM `program.q[2..32]` -> `imm_rom`, `ctrl_rom`, `issue.data[RS1/RS2/RD]`
    //    2-layer crossbar: N-S stems & taps run at `Y = -48`, E-W rails run at `Y = -52`!
    // =========================================================================
    let z_of_bit = |inst_bit: usize| -> i32 { 260 - 4 * (inst_bit as i32 - 2) }; // 260..144 (compact step-4!)
    let ctrl_bits: [usize; 10] = [2, 3, 4, 5, 6, 12, 13, 14, 30, 25];
    let reg_field_bits: [(usize, usize); 15] = [
        (15, B_RS1), (16, B_RS1 + 1), (17, B_RS1 + 2), (18, B_RS1 + 3), (19, B_RS1 + 4),
        (20, B_RS2), (21, B_RS2 + 1), (22, B_RS2 + 2), (23, B_RS2 + 3), (24, B_RS2 + 4),
        (7, B_RD), (8, B_RD + 1), (9, B_RD + 2), (10, B_RD + 3), (11, B_RD + 4),
    ];

    for inst_bit in 2..32 {
        let src = b.0.outputs["program.q"][inst_bit]; // (240 + 4*inst_bit, -48, 270)
        let zb = z_of_bit(inst_bit); // 260..144
        let imm_dst = b.0.inputs["imm_rom.addr"][inst_bit - 2];
        let imm_x = imm_dst.0 + 2;
        let mut x_min = src.0.min(imm_x - 6);
        let mut x_max = src.0.max(imm_x);

        let ctrl_idx = ctrl_bits.iter().position(|&cb| cb == inst_bit);
        let ctrl_x = ctrl_idx.map(|ci| b.0.inputs["ctrl_rom.addr"][ci].0 + 2);
        if let Some(cx) = ctrl_x {
            x_min = x_min.min(cx - 6);
            x_max = x_max.max(cx);
        }
        let field_slot = reg_field_bits.iter().find(|&&(fb, _)| fb == inst_bit).map(|&(_, s)| s);
        let field_x = field_slot.map(|s| b.0.inputs["issue.data"][s].0);
        if let Some(fx) = field_x {
            x_min = x_min.min(fx - 6);
            x_max = x_max.max(fx);
        }

        // Stem north at `Y = -48` then drop `-4` to `Y = -52` at `zb`:
        b.path(
            &format!("pq_stem_{inst_bit}"),
            &[src, (src.0, -48, zb + 4), (src.0, -52, zb)],
            true,
            false,
        )?;
        // E-W rails at `Y = -52` (`span = 13` -> period 14 = even, so ALL EVEN X are guaranteed DUST!):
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

        // Compact 3-layer crossbar: drop `-4` (`-52 -> -56`) EAST on `Z = zb - 2` (`dz = 2` from both adjacent rails,
        // and 8 blocks BELOW `pq_stem` at `-48` -> ZERO diagonal coupling AND ZERO `pq_stem` collision!):
        let mut pi = vec![
            (imm_x - 6, -52, zb),
            (imm_x - 6, -52, zb - 2),
            (imm_x - 4, -52, zb - 2),
            (imm_x, -56, zb - 2),
            (imm_x, -56, 102),
            (imm_dst.0, -56, 102),
            (imm_dst.0, -56, 104),
        ];
        push_stair(&mut pi, (imm_dst.0, -56, 104), 18, 0, 1); // 104 -> 125 (`Y = -38`)
        pi.push(imm_dst);
        b.path(&format!("pq_imm_{inst_bit}"), &pi, true, true)?;

        // Branch to `ctrl_rom.addr` (`Z = 138`):
        if let (Some(ci), Some(cx)) = (ctrl_idx, ctrl_x) {
            let cdst = b.0.inputs["ctrl_rom.addr"][ci];
            let mut pc = vec![
                (cx - 6, -52, zb),
                (cx - 6, -52, zb - 2),
                (cx - 4, -52, zb - 2),
                (cx, -56, zb - 2),
                (cx, -56, 140),
            ];
            let top = push_stair(&mut pc, (cx, -56, 140), 18, 0, -1); // 140 -> 119 (`Y = -38`)
            pc.push((cdst.0, -38, top.2));
            pc.push(cdst);
            b.path(&format!("pq_ctrl_{ci}"), &pc, true, true)?;
        }

        // Branch to `issue.data[RS1/RS2/RD]`:
        if let (Some(slot), Some(fx)) = (field_slot, field_x) {
            let fdst = b.0.inputs["issue.data"][slot];
            let mut pts = vec![
                (fx - 6, -52, zb),
                (fx - 6, -52, zb - 2),
                (fx - 4, -52, zb - 2),
                (fx, -56, zb - 2),
                (fx, -56, 134),
            ];
            push_stair(&mut pts, (fx, -56, 134), 26, 0, -1); // 134 -> 102 (`Y = -30`)
            pts.push(fdst);
            b.path(&format!("pq_fld_{slot}"), &pts, true, true)?;
        }
    }

    // =========================================================================
    // 4. `imm_reg.q[0..32]` -> `mux_b.b[0..32]` via 32 parallel 3x2 `glass_tower_up` towers
    //    at `X = 399 + 4*i, Z = -40..-39` (exact 4-block X pitch!), replacing 119-block horizontal ramps!
    // =========================================================================
    for i in 0..32 {
        let src = b.0.outputs["imm_reg.q"][i]; // (400 + 4*i, -30, 96)
        let y = 2 * i as i32;
        let mb = b.0.inputs["mux_b.b"][i]; // (251, y, -12)
        let lbl = format!("imm_ex_{i}");
        let (entry, exit) = glass_tower_up(
            &mut b.0,
            &lbl,
            src.0 - 1,
            -31,
            -30,
            y,
            Dir::South,
            Dir::North,
        )?;
        // Flat north under `shift`/`alu`/`ag_wb` at `Y = -30` (`span = 13` -> even period 14, ALL EVEN Z = DUST!):
        b.path_with_span(&lbl, &[src, (src.0, -30, entry.2 + 1)], true, true, 13)?;
        // Exit at `(src.0, y, -33)` -> straight WEST along `Z = -33` (clear of `bit` and `ram_a2..7`!) -> `mux_b.b`:
        b.path(&lbl, &[exit, (246, y, exit.2), (246, y, mb.2), mb], true, true)?;
    }
    // Tap `imm_reg.q[2..10]` (`imm_ex[9:2]`) at EVEN Z (`92, 90, ..., 78` = guaranteed DUST on `imm_ex`!),
    // run west at `Y = -52` and shoot STRAIGHT UP via 8 compact `glass_tower_up` towers at `X = -98, Z = 114 + 3*k`!
    for k in 0..8 {
        let src_x = 400 + 4 * (k as i32 + 2);
        let z_tap = 92 - 2 * k as i32; // ALL EVEN = DUST!
        let dst = b.0.inputs["pc_add.b"][k]; // (-78, 2*k, 113)
        let y = 2 * k as i32;
        let lbl = format!("imm_pcadd_{k}");
        let (entry, exit) = glass_tower_up(
            &mut b.0,
            &lbl,
            -137,
            114 + 3 * k as i32,
            -52,
            y,
            Dir::West,
            Dir::East,
        )?;
        let x_turn = -141 - 2 * k as i32; // -141..-155 (west of redir_eg at -132!)
        let mut pts = vec![
            (src_x, -30, z_tap),
            (src_x + 2, -30, z_tap),
            (src_x + 2, -30, z_tap - 2),
        ];
        push_stair(&mut pts, (src_x + 2, -30, z_tap - 2), -22, 0, -1); // lands Z <= 62
        let z_run = 46 - 2 * k as i32; // 46..32 at `Y = -52`!
        pts.push((src_x + 2, -52, z_run));
        pts.push((x_turn, -52, z_run));
        pts.push((x_turn, -52, entry.2));
        pts.push((entry.0 - 1, -52, entry.2));
        b.or_into(&lbl, &pts, entry)?;
        b.path(&lbl, &[exit, (-82, y, exit.2), (-82, y, dst.2), dst], true, true)?;
    }

    // =========================================================================
    // 5. `PC_IF[0..8]` (`issue.q[0..8]`) -> `issue.data[PC_EX]`, `pc_inc.addr[0..8]`, `program.addr[0..8]`
    //    Runs east on `Y = -44` (`Z = 44 + 4*i`, step 4 so all 3 southbound branches clear neighbors!).
    // =========================================================================
    for i in 0..8 {
        let src = b.0.outputs["issue.q"][B_PC_IF + i]; // (-32 + 4*i, -30, 96)
        // Step 6 in Z (`24..66`) so `+4`/`-4` branch ramps reach `Y = -40/-48` BEFORE adjacent `z_bus + 6` and `rdnz_spine` (`Z = 74`):
        let z_bus = 24 + 6 * i as i32;
        let pcex_dst = b.0.inputs["issue.data"][B_PC_EX + i]; // (4*i, -30, 100)
        let pcinc_dst = b.0.inputs["pc_inc.addr"][i]; // (28 - 4*i, -38, 126)
        let prog_dst = b.0.inputs["program.addr"][i]; // (236 - 4*i, -56, 270)
        let x_max = pcex_dst.0.max(pcinc_dst.0 + 2).max(prog_dst.0 + 2);

        // Stem down to `(src.0, -44, z_bus)`:
        let mut stem = vec![src, (src.0, -30, 92)];
        push_stair(&mut stem, (src.0, -30, 92), -14, 0, -1); // 92 -> 75
        stem.push((src.0, -44, z_bus));
        b.path(&format!("pcif_stem_{i}"), &stem, true, false)?;
        // East trunk at `Y = -44, Z = z_bus` (`src.0` is `4k`, `first=true, span=13` -> repeaters on ODD X, ALL EVEN X = DUST!):
        b.path_with_span(
            &format!("pcif_e_{i}"),
            &[(src.0, -44, z_bus), (x_max, -44, z_bus)],
            true,
            false,
            13,
        )?;

        // Branch A: -> `issue.data[B_PC_EX + i]` (`(4*i, -30, 100)`):
        // Climb `+4` to `Y = -40` immediately (`z_bus + 2 -> z_bus + 6`, clearing all `Y = -44` rails!),
        // run south under `issue` (`Y = -39`) at `Y = -40` on `X = pcex_dst.0 + 2` to `Z = 116`, jog west to `pcex_dst.0`,
        // climb `+10` (`-40 -> -30`, `114 -> 104`) straight into `pcex_dst` (`Z = 100`)!
        b.path(
            &format!("pcif_to_ex_{i}"),
            &[
                (pcex_dst.0 + 2, -44, z_bus),
                (pcex_dst.0 + 2, -44, z_bus + 2),
                (pcex_dst.0 + 2, -40, z_bus + 6),
                (pcex_dst.0 + 2, -40, 116),
                (pcex_dst.0, -40, 116),
                (pcex_dst.0, -40, 114),
                (pcex_dst.0, -30, 104),
                pcex_dst,
            ],
            true,
            true,
        )?;

        // Branch B: -> `pc_inc.addr[i]` (`(28 - 4*i, -38, 126)`, facing north):
        b.path(
            &format!("pcif_to_inc_{i}"),
            &[
                (pcinc_dst.0, -44, z_bus),
                (pcinc_dst.0, -44, z_bus + 2),
                (pcinc_dst.0, -48, z_bus + 6),
                (pcinc_dst.0, -48, 114),
                (pcinc_dst.0, -38, 124),
                pcinc_dst,
            ],
            true,
            true,
        )?;

        // Branch C: -> `program.addr[i]` (`(236 - 4*i, -56, 330)`): drop south of `imm_pcadd` (`Z <= 46`)!
        let z_dp = (z_bus + 2).max(52);
        let mut pc = vec![(prog_dst.0, -44, z_bus), (prog_dst.0, -44, z_dp)];
        push_stair(&mut pc, (prog_dst.0, -44, z_dp), -12, 0, 1);
        pc.push(prog_dst);
        b.path(&format!("pcif_to_prog_{i}"), &pc, true, true)?;
    }

    // =========================================================================
    // 6. `PC_EX[0..8]` -> `pc_add.a` & `mux_a.b[2..10]`, and `PC_EX_P4[0..8]` -> `link_gate.b`
    // =========================================================================
    for k in 0..8 {
        let src = b.0.outputs["issue.q"][B_PC_EX + k]; // (4*k, -30, 96)
        let y_add = 2 * k as i32;
        let y_mux = 4 + 2 * k as i32;
        // Stem north on `Y = -30` to `Z = 92 - 2*k` (`span = 13` -> ALL EVEN = DUST!):
        let z_west = 92 - 2 * k as i32; // 92..78
        b.path_with_span(&format!("pcex_stem_{k}"), &[src, (src.0, -30, z_west)], true, false, 13)?;

        let add_dst = b.0.inputs["pc_add.a"][k]; // (-78, 2*k, 110)
        let lbl_add = format!("pcex_add_{k}");
        let (add_in, add_out) = glass_tower_up(
            &mut b.0,
            &lbl_add,
            -98,
            88 + 3 * k as i32,
            -24,
            y_add,
            Dir::West,
            Dir::East,
        )?;
        let x_turn = -102 - 2 * k as i32; // -102..-116 (34 blocks tighter than -136..-150!)
        let pw = vec![
            (src.0, -30, z_west),
            (src.0 - 2, -30, z_west),
            (src.0 - 2, -24, z_west - 6),
            (x_turn, -24, z_west - 6),
            (x_turn, -24, add_in.2),
            (add_in.0 - 1, -24, add_in.2),
        ];
        b.or_into(&lbl_add, &pw, add_in)?;
        b.path(
            &lbl_add,
            &[add_out, (-82, y_add, add_out.2), (-82, y_add, add_dst.2), add_dst],
            true,
            true,
        )?;

        // East branch -> `mux_a.b[2 + k]` (`(251, 4 + 2*k, 12)`):
        // Run east on `Y = -34, Z = 34 + 2*k` to `X = 184`, climb `-34 -> -6` (`184 -> 218`, clearing `eg_memwe` at `X = 196`!),
        // sail under `wb` (`X = 232/234, Y >= 0`) at `Y = -6` to `x_col = 236 + 2*k`, then climb `-6 -> 4 + 2*k`
        // going NORTH (`13..30` blocks -> lands cleanly at `Z = 18..21`, well south of the turn at `Z = 14`!) into `mux_a.b`!
        let ma_dst = b.0.inputs["mux_a.b"][2 + k];
        let z_east = 34 + 2 * k as i32; // 34..48
        let x_col = 236 + 2 * k as i32; // k=0 (z=34) -> 236 (westmost); k=7 (z=48) -> 250 (eastmost): 100% planar!
        let mut pe = vec![
            (src.0, -30, z_west),
            (src.0, -30, z_west - 2),
            (src.0, -34, z_west - 6),
            (src.0, -34, z_east),
            (184, -34, z_east),
        ];
        push_stair(&mut pe, (184, -34, z_east), 28, 1, 0); // 184 -> 218 (`Y = -6`)
        pe.push((x_col, -6, z_east));
        let top_m = push_stair(&mut pe, (x_col, -6, z_east), 6 + y_mux, 0, -1); // lands Z = 18..21
        pe.push((x_col, y_mux, 14));
        pe.push((248, y_mux, 14));
        pe.push((248, y_mux, ma_dst.2));
        pe.push(ma_dst);
        let _ = top_m;
        pe.dedup();
        b.path(&format!("pcex_muxa_{k}"), &pe, true, true)?;

        // `PC_EX_P4[k]` (`issue.q[B_PC_EX_P4 + k]` at `(32 + 4*k, -30, 96)`) -> `link_gate.b[k]` (`(257, 4 + 2*k, 82)`):
        // Climb `+8` (`-30 -> -22`) going NORTH on `p4_src.0` (`z_lg + 8 -> z_lg`), sail east on `Y = -22`
        // (8 blocks ABOVE `br_valid` and `RS1/RS2/RD`!) to `X = 192`, then climb `-22 -> y_mux` into `link_gate.b`!
        let p4_src = b.0.outputs["issue.q"][B_PC_EX_P4 + k];
        let lg_dst = b.0.inputs["link_gate.b"][k]; // (257, 4 + 2*k, 82)
        let z_lg = 74 + 2 * k as i32; // 74..88 (z_lg + 6 = 80..94 <= 94, all SOUTH of WB_Z = 72!)
        let mut pl = vec![
            p4_src,
            (p4_src.0, -30, z_lg + 6),
            (p4_src.0, -24, z_lg),
            (176, -24, z_lg),
        ];
        push_stair(&mut pl, (176, -24, z_lg), 24 + y_mux, 1, 0);
        pl.push((236, y_mux, z_lg));
        pl.push((236, y_mux, lg_dst.2));
        pl.push(lg_dst);
        b.path(&format!("p4_link_{k}"), &pl, true, true)?;
    }

    // =========================================================================
    // 7. Next-PC Mux Chain: `pc_add` + `jalr_target` -> `pc_mux_tgt` + `pc_inc` -> `pc_mux_next` -> `issue.data[PC_IF]`
    // =========================================================================
    for k in 0..8 {
        let y = 2 * k as i32;
        // `pc_add.y[k]` (`(-55, y, 113)`) -> `pc_mux_tgt.a[k]` (`(-47, y, 110)`):
        let pay = b.0.outputs["pc_add.y"][k];
        let pta = b.0.inputs["pc_mux_tgt.a"][k];
        b.path(&format!("pcadd_tgt_{k}"), &[pay, (-51, y, pay.2), (-51, y, pta.2), pta], true, true)?;

        // `dp.jalr_target[k]` -> 8 compact 3x3 `spiral_drop_down` towers at `tz = 0` (`Z = 0..2`,
        // north of `shamt` at `Z = 4..12`, straddling `zd` at `X = 359`, 16 blocks north of `opa_mul` at `Z = 18`!)
        // directly tapping flat DUST on `aluy` (`Z = -3`) into `jd_in` (`Z = -2`) -> sail west at `Y = -16` ->
        // climb straight UP via `glass_tower_up` at `X = -62, Z = 143 - 3*k`!
        const JALR_TOWER_X: [i32; 8] = [332, 336, 340, 344, 348, 352, 362, 366];
        let _jsrc = dp.jalr_target[k];
        let ptb = b.0.inputs["pc_mux_tgt.b"][k];
        let z_west = 14 + 2 * k as i32; // planar: k=0 (W, 333) -> 14 (N) -> 252 (W); k=7 (E, 367) -> 28 (S) -> 266 (E)!
        let x_south = 252 + 2 * k as i32;
        let z_j = 180 + 2 * k as i32;
        let lbl_j = format!("jalr_tgt_{k}");
        let (_jd_in, jd_out) = spiral_drop_down(
            &mut b.0,
            &format!("aluy_{}", k + 2),
            JALR_TOWER_X[k],
            0,
            4 + 2 * k as i32,
            -16,
            Dir::North,
            Dir::South,
        )?; // entry = (tx+1, y, -2) directly touching `aluy_{k+2}` at `Z = -3`; exit = (tx+1, -16, 4)
        let (j_in, j_out) = glass_tower_up(
            &mut b.0,
            &lbl_j,
            -62,
            143 - 3 * k as i32,
            -16,
            y,
            Dir::West,
            Dir::East,
        )?;
        let x_jt = -66 - 2 * k as i32;
        let mut pj = vec![
            jd_out,
            (jd_out.0, -16, z_west),
            (x_south, -16, z_west),
            (x_south, -16, z_j),
            (x_jt, -16, z_j),
            (x_jt, -16, j_in.2),
            (j_in.0 - 1, -16, j_in.2),
        ];
        pj.dedup();
        b.or_into(&lbl_j, &pj, j_in)?;
        b.path(&lbl_j, &[j_out, (-50, y, j_out.2), (-50, y, ptb.2), ptb], true, true)?;

        // `pc_mux_tgt.y[k]` (`(-40, y, 112)`) -> `pc_mux_next.b[k]` (`(-35, y, 114)`):
        let pty = b.0.outputs["pc_mux_tgt.y"][k];
        let pnb = b.0.inputs["pc_mux_next.b"][k];
        b.path(&format!("tgt_nxt_{k}"), &[pty, (-38, y, pty.2), (-38, y, pnb.2), pnb], true, true)?;

        // `pc_inc.q[k]` (tapped at `(32 + 4*k, -30, 124 - 2*k)` — ALL EVEN = DUST on `pcinc_to_p4`!)
        // -> climb `-30 -> y` going WEST? No, climb `-30 -> y` going NORTH? Wait: `pc_mux_next.a` is at `(-35, y, 110)`.
        // Go WEST at **`Y = -20`** (climb `+10` north `Z = 124 -> 114`? Wait: `X = 32 + 4*k` going WEST at `Y = -20` passes 10 blocks ABOVE `issue` `-30` and `pc_inc` `-18`? Use **`Y = -16`**, 2 blocks above `pc_inc` `-18`!):
        // Even cleaner: tap `pcinc_to_p4` at `(32 + 4*k, -30, 122 - 2*k)` -> jog +2 east -> climb `+16` (`-30 -> -14`, `19` blocks) going NORTH (`122 -> 103`? No, at `X = 34..62` `issue` is at `Y = -39..-30, Z = 96..100` -> `Y = -14` is 16 blocks ABOVE `issue`!!),
        // wait: `jalr_tgt` uses `Y = -14, Z = 132..146`. So run `pc_inc` west at **`Y = -10`** (`Z = 104 - 2*k`? No, `Z = 102 + 2*k` = `102..116`, completely NORTH of `jalr_tgt` `132..146`!) to `X = -70`? Wait: `pc_add` is at `X = -79..-55, Y = -3..14, Z = 107..120`, so `Y = -10` passes 7 blocks UNDER `pc_add`!
        // Climb `-10 -> y` (`10..24` -> `13..30` blocks) along `+X` on `Z = 94 + 2*k` (`94..108`, NORTH of `pc_add` at `107..120`? Use `Z = 88 + 2*k` = `88..102` -> completely NORTH of `pc_add`, `pc_mux_tgt`, `pc_mux_next`!!):
        // Starts at `X = -72`, climbs `-10 -> y` (`-72 + 30 = -42`), turns south at `X = -38` (flat vertical stack!) into `pc_mux_next.a[k]` (`(-35, y, 110)`)!
        // WAIT: `pc_mux_tgt` is at `X = -47..-40, Z = 107..117`, so `X = -38` (`Z = 88..110`) is EAST of `pc_mux_tgt` (`-40`) and WEST of `pc_mux_next` (`-35`)!!
        //Wait: `tgt_nxt` ALSO uses `X = -38` (`Z = 112..114`), which is SOUTH of `Z = 110`! ZERO COLLISION!!
        let z_itap = 122 - 2 * k as i32; // 122..108 (ALL EVEN = DUST!)
        let z_in = 88 - 2 * k as i32; // 88..74 (westbound at `Y = -10`)
        let z_out = 90 + 2 * k as i32; // 90..104 (eastbound climb `-10 -> y`, planar nesting!)
        let x_it = -72 - 2 * k as i32;
        let pna = b.0.inputs["pc_mux_next.a"][k]; // (-35, y, 110)
        let mut pi = vec![
            (32 + 4 * k as i32, -30, z_itap),
            (34 + 4 * k as i32, -30, z_itap),
            (34 + 4 * k as i32, -30, z_itap - 2),
        ];
        // Climb `+20` (`-30 -> -10`, `23` blocks) going NORTH on `X = 34 + 4*k`!
        push_stair(&mut pi, (34 + 4 * k as i32, -30, z_itap - 2), 20, 0, -1);
        pi.push((34 + 4 * k as i32, -10, z_in));
        pi.push((x_it, -10, z_in));
        pi.push((x_it, -10, z_out));
        pi.push((x_it + 2, -10, z_out));
        let top_i = push_stair(&mut pi, (x_it + 2, -10, z_out), 10 + y, 1, 0);
        pi.push((top_i.0.max(-38), y, z_out));
        pi.push((-38, y, z_out));
        pi.push((-38, y, pna.2));
        pi.push(pna);
        pi.dedup();
        b.path(&format!("pcinc_nxt_{k}"), &pi, true, true)?;

        // `pc_mux_next.y[k]` (`(-28, y, 112)`) -> `issue.data[B_PC_IF + k]` (`(-32 + 4*k, -30, 100)`):
        // Each bit `k` exits east at `(-28, 2*k, 112)` -> jogs east to `X = -32 + 4*k`? Wait: `-32 + 4*0 = -32` is WEST of `-28`!
        // Run `pc_mux_next.y[k]` EAST 2 blocks to `X = -26`, then SOUTH to `Z = 156 + 2*k` (`156..170`? Wait: `br_slt` is at `X = -116..-56`, `pc_inc` is at `X = -4..60`, so `X = -52..-8, Z = 104..200` is 100% OPEN AIR from `Y = -30` to `Y = +100`!!):
        // Even cleaner: from `(-28, y, 112)`, run EAST to `X = -26 + 4*k`? Wait: `k = 0..7` -> `-26, -22, -18, -14, -10, -6, -2, +2`!
        // Turn SOUTH at `X = -26 + 4*k` (`Z = 112 -> 116`), drop `y -> -30` (`30..44` -> `36..56` blocks along `+Z`: lands at `Z = 152..172`),
        // turn WEST/NORTH? Wait: `issue.data[k]` (`(-32 + 4*k, -30, 100)`) enters from SOUTH going NORTH!
        // So drop `y -> -30` going **SOUTH** on `X = -30 + 4*k` (`-30, -26, -22, -18, -14, -10, -6, -2`), then jog west 2 blocks to `X = -32 + 4*k` at `Z = 176`, then straight NORTH at `Y = -30` into `issue.data[k]` (`(-32 + 4*k, -30, 100)`)!
        // Check `k = 0` (`X = -30` vs `-28`): `pc_mux_next.y[k]` is at `(-28, y, 112)` -> go east to `(-24, y, 112)`, south to `Z = 114 + 2*k`?
        // Better: `pc_mux_next.y[k]` is at DIFFERENT Y (`0, 2, ..., 14`)! So at `Z = 112`, all 8 bits go EAST to `(-24, y, 112)` -> SOUTH to `Z = 118` (all 8 stacked vertically!), then fan EAST/WEST to `X = -30 + 4*k` (`k = 0` goes west to `-30` at `Y = 0` — wait: `pc_mux_next` ends at `Z = 117`, so `Z = 118` is SOUTH of `pc_mux_next`! `k = 0` can go west to `-30` cleanly at `Z = 118`!), drop `y -> -30` going SOUTH (`Z = 120..176`), jog west 2 to `X = -32 + 4*k`, then straight NORTH at `Y = -30` into `issue.data[k]` (`Z = 100`)!!
        // `pc_mux_next.y[k]` (`(-28, y, 112)`) -> `issue.data[B_PC_IF + k]` (`(-32 + 4*k, -30, 100)`)
        // via 8 compact 3x3 `spiral_drop_down` towers at `X = -33 + 4*k, Z = 123..125` (replaces 56-block south ramp!):
        let pny = b.0.outputs["pc_mux_next.y"][k]; // (-28, y, 112)
        let idst = b.0.inputs["issue.data"][B_PC_IF + k]; // (-32 + 4*k, -30, 100)
        let lbl_n = format!("nxt_pcif_{k}");
        let (n_in, n_out) = spiral_drop_down(
            &mut b.0,
            &lbl_n,
            idst.0 - 1,
            123,
            y,
            -30,
            Dir::North,
            Dir::North,
        )?; // entry = (idst.0, y, 121), exit = (idst.0, -30, 121)
        let mut pn = vec![pny, (-24, y, 112), (-24, y, 119), (idst.0, y, 119), (idst.0, y, n_in.2 - 1)];
        pn.dedup();
        b.or_into(&lbl_n, &pn, n_in)?;
        b.path(&lbl_n, &[n_out, idst], true, true)?;
    }

    // =========================================================================
    // 8. Register Addresses `RS1`, `RS2`, `RD` (`issue.q[26..41]`) -> `file` + `rd_nz` OR
    // =========================================================================
    // `RS1` (`issue.q[26..31]` at `X = 72..88, Y = -30, Z = 96`) -> `file.read_addr0` (`(-5, -9, 7..23)`)
    // `RS2` (`issue.q[31..36]` at `X = 92..108, Y = -30, Z = 96`) -> `file.read_addr1` (`(-5, -9, -7..-23)`)
    // `RD`  (`issue.q[36..41]` at `X = 112..128, Y = -30, Z = 96`) -> `file.write_addr` (`(-5, -15, 10..26)`)
    // Note: planar order! For each group, northernmost Z must be westmost or eastmost so horizontal turns don't cross vertical stems!
    // Look at `RS1` (`X = 72, 76, 80, 84, 88`, `dst.2 = 7, 11, 15, 19, 23`):
    //   `i = 0` (`X = 72`, westmost) turns west at `Z = 7` (northmost) -> NEVER crosses `76..88`!
    //   `i = 4` (`X = 88`, eastmost) turns west at `Z = 23` (southmost) -> crosses `72..84` at `Z = 23`!!
    //   HOLD ON! `i = 0` runs north on `X = 72` from `Z = 96` to `Z = 7`, passing through `Z = 23`!
    //   So `i = 4` turning west at `Z = 23` WOULD cross `i = 0..3` at `Z = 23`!
    //   REVERSE THE Y FOR WESTBOUND TURNS: step UP `+2`? No, step UP `+4` to **`Y = -26`** when turning west?
    //   Wait: `Y = -26` is for eastbound controls! Use **`Y = -30` for north stems and step UP to `Y = -22` for westbound `RS1`/`RS2`/`RD` runs** (completely above `Y = -26` AND 6 blocks below `file` `-16`)!!
    //   Check `Y = -22`:
    //     - `file` bottoms out at `Y = -16` (`6` blocks above `-22`!)
    //     - Every `RS1[i]`, `RS2[i]`, `RD[i]` runs NORTH on its own `X = 72 + 4*j` at `Y = -30` to `Z = dst.2 + 10`,
    //       climbs `+8` (`-30 -> -22`) going NORTH (`Z = dst.2 + 10 -> dst.2 + 2`) to `Y = -22`,
    //       turns WEST at **`Y = -22`** (8 blocks ABOVE all `Y = -30` north stems!! ZERO CROSSING WITH ANY OTHER STEM!!)
    //       to `X = -22`, climbs `-22 -> dst.1` (`+13` for `-9`, `+7` for `-15`) along `+X` straight into `dst` (`X = -5`)!!
    //   WAIT A SECOND!! Check `Z = dst.2`:
    //     - `RS1`: `7, 11, 15, 19, 23`
    //     - `RD`: `10, 14, 18, 22, 26`
    //     - `RS2`: `-7, -11, -15, -19, -23`
    //     - At `Y = -22`, ALL 15 Zs are COMPLETELY DISTINCT! Only `7` and `10` are 3 blocks apart, `10` and `11` are 1 block apart (`RD[0]` at `Z = 10`, `RS1[1]` at `Z = 11` — ADJACENT Zs!!)!
    //   WHOA!! WHAT A CATCH!! `RD[i]` (`10, 14, 18, 22, 26`) is 1 block NORTH of `RS1[i+1]` (`11, 15, 19, 23`)!
    //   Put `RD[0..5]` westbound at **`Y = -20`** (`+10` climb from `-30`), and `RS1/RS2` westbound at **`Y = -24`** (`+6` climb from `-30`) — wait: `Y = -20` and `Y = -24` are 4 FULL BLOCKS APART VERTICALLY, ZERO COUPLING!!
    //   Check `RS1` (`Y = -24`) vs `file` (`Y = -16`): 8 blocks clear!
    //   Check `RD` (`Y = -20`) vs `file` (`Y = -16`): 4 blocks clear!
    //   Check `RD` climb `-20 -> -15` (`+5` blocks: `X = -14 -> -9`) vs `RS1` climb `-24 -> -9` (`+15` blocks -> `18` blocks: `X = -26 -> -8`):
    //     At `X = -14..-9`, `RS1` is at `Y = -13..-9` while `RD` is at `Y = -20..-15` -> 6 blocks apart vertically -> ZERO COUPLING!!
    for i in 0..5 {
        // RS1[i] -> file.read_addr0[i] (`(-5, -9, 7 + 4*i)`): approach WEST on `d1.2 + 2`, turn north onto `d1.2` at `-28`, climb EAST!
        let s1 = b.0.outputs["issue.q"][B_RS1 + i];
        let d1 = b.0.inputs["file.read_addr0"][i];
        let mut p1 = vec![
            s1,
            (s1.0, -30, d1.2 + 8),
            (s1.0, -24, d1.2 + 2),
            (-28, -24, d1.2 + 2),
            (-28, -24, d1.2),
            (-26, -24, d1.2),
        ];
        push_stair(&mut p1, (-26, -24, d1.2), 15, 1, 0); // -26 -> -8
        p1.push(d1);
        b.path(&format!("rs1_a_{i}"), &p1, true, true)?;

        // RS2[i] -> file.read_addr1[i] (`(-5, -9, -7 - 4*i)`): approach WEST on `d2.2 - 2`, turn south onto `d2.2` at `-28`, climb EAST!
        let s2 = b.0.outputs["issue.q"][B_RS2 + i];
        let d2 = b.0.inputs["file.read_addr1"][i];
        let mut p2 = vec![
            s2,
            (s2.0, -30, d2.2 + 6),
            (s2.0, -24, d2.2),
            (s2.0, -24, d2.2 - 2),
            (-28, -24, d2.2 - 2),
            (-28, -24, d2.2),
            (-26, -24, d2.2),
        ];
        push_stair(&mut p2, (-26, -24, d2.2), 15, 1, 0);
        p2.push(d2);
        b.path(&format!("rs2_a_{i}"), &p2, true, true)?;

        // RD[i] -> file.write_addr[i] (`(-5, -15, 10 + 4*i)`): approach WEST on `dd.2 + 2`, turn north onto `dd.2` at `-16`, climb EAST!
        let sd = b.0.outputs["issue.q"][B_RD + i];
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
        b.path(&format!("rd_a_{i}"), &pd, true, true)?;
    }

    // Build 5-input OR `rd_nz = RD[0] | RD[1] | RD[2] | RD[3] | RD[4]` on `Y = -42, Z = 74`
    // (4 blocks below `br_*` on `Y = -38` and 2 blocks south of `pcif_to_ex_7` climb ending at `Z = 72`!):
    {
        let eg_rdnz = b.0.inputs["exec_gate.addr"][3]; // (-76, -38, 236)
        b.on((130, -42, 74), DUST)?;
        b.path_with_span("rdnz_spine", &[(130, -42, 74), (-126, -42, 74)], true, false, 13)?;
        for i in 0..5 {
            let rx = 112 + 4 * i as i32; // EVEN (112, 116, 120, 124, 128)
            let mut pts = vec![(rx, -30, 94), (rx + 2, -30, 94), (rx + 2, -30, 92)];
            push_stair(&mut pts, (rx + 2, -30, 92), -12, 0, -1); // 92 -> 77
            pts.push((rx + 2, -42, 75));
            b.or_into(&format!("rdnz_{i}"), &pts, (rx + 2, -42, 74))?;
        }
        b.path(
            "rdnz_eg",
            &[
                (-126, -42, 74),
                (-126, -42, 76),
                (-126, -38, 80),
                (-126, -38, 200),
                (eg_rdnz.0, -38, 200),
                eg_rdnz,
            ],
            true,
            true,
        )?;
    }

    // =========================================================================
    // 9. Scalar Controls (`issue.q[B_VALID, B_STOP, B_CTRL..]` + `dp` flags -> Execution Units, `br_slt`, `exec_gate`)
    // =========================================================================
    // Helper closure for eastbound execution controls: 2-layer crossbar!
    // Runs north on `Y = -30` along its own `4k` column to `z_lane`, climbs `+4` going EAST (`src.0 -> src.0 + 4`)
    // to `Y = -26` (already 4 blocks ABOVE the next `4k` stem!), runs east at `Y = -26` to `x_turn`, then climbs into `dst`!
    let route_east_ctl = |b: &mut Board,
                          name: &str,
                          slot: usize,
                          z_lane: i32,
                          x_turn: i32,
                          dst: Point|
     -> WiringResult {
        let src = b.0.outputs["issue.q"][slot]; // (x, -30, 96)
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

    // 9a. Eastbound controls to `mux_a`, `mux_b`, `alu`, `alu_gate`, `bit`, `shift`, `link_gate`, `ram.wb_load`:
    // Private `z_lane`s in `Z = 68..88` (all at `Y = -26`, clear of `Y = -30` and `Y = -24/-20`!):
    //   Wait: `RS1/RS2` are at `Y = -24` (Z <= 23), `RD` at `Y = -20` (Z <= 26), `PC_EX` at `Y = -34`!
    //   So `Y = -26` at `Z = -35..+88` is 100% OPEN EAST OF `X = 132`!
    route_east_ctl(b, "ctl_aispc", B_CTRL + C_A_IS_PC, 4, 212, b.0.inputs["mux_a.sel"][0])?;
    route_east_ctl(b, "ctl_bisimm", B_CTRL + C_B_IS_IMM, -4, 212, b.0.inputs["mux_b.sel"][0])?;
    // `alu.sub` & `alu.logic`: climb `-26 -> -2` (`30` blocks: `X = 262 -> 292`) on `Z = -15` & `Z = -17`
    // (2 & 4 blocks NORTH of `shamt_4` at `Z = -13`!), sail east past `shamt`'s drops to `X = 312` / `dst.0`, then turn south!
    {
        let src = b.0.outputs["issue.q"][B_CTRL + C_ALU_SUB];
        let dst = b.0.inputs["alu.sub"][0];
        let mut pts = vec![src, (src.0, -30, -15), (src.0 + 4, -26, -15), (262, -26, -15)];
        push_stair(&mut pts, (262, -26, -15), 24, 1, 0); // 262 -> 292 (`Y = -2`)
        pts.push((dst.0 - 2, -2, -15));
        pts.push((dst.0 - 2, -2, dst.2));
        pts.push(dst);
        b.path("ctl_alusub", &pts, true, true)?;
    }
    {
        // `alu.logic` at `(327, -2, -9)` enters from the NORTH (mirrored `alu`!):
        let src = b.0.outputs["issue.q"][B_CTRL + C_ALU_LOGIC];
        let dst = b.0.inputs["alu.logic"][0]; // (327, -2, -9)
        let mut pts = vec![src, (src.0, -30, -17), (src.0 + 4, -26, -17), (262, -26, -17)];
        push_stair(&mut pts, (262, -26, -17), 24, 1, 0); // 262 -> 292 (`Y = -2`)
        pts.push((dst.0, -2, -17));
        pts.push(dst);
        b.path("ctl_alulog", &pts, true, true)?;
    }
    route_east_ctl(b, "ctl_alucpy", B_CTRL + C_ALU_COPY, 2, 272, b.0.inputs["alu.copy"][0])?;
    route_east_ctl(b, "ctl_wbalu", B_CTRL + C_WB_ALU, -2, 346, b.0.inputs["alu_gate.sel"][0])?;
    // `mul.en` (`(290, 0, 90)`): run east on `Y = -26, Z = 84` -> compact `glass_tower_up` at `(282, 84)`!
    {
        let src = b.0.outputs["issue.q"][B_CTRL + C_WB_MUL];
        let dst = b.0.inputs["mul.en"][0]; // (290, 0, 90)
        let (entry, exit) = glass_tower_up(&mut b.0, "ctl_wbmul", 282, 84, -26, 0, Dir::West, Dir::East)?;
        b.or_into(
            "ctl_wbmul",
            &[src, (src.0, -30, 84), (src.0 + 4, -26, 84), (entry.0 - 1, -26, entry.2)],
            entry,
        )?;
        b.path("ctl_wbmul", &[exit, (exit.0, 0, dst.2), dst], true, true)?;
    }
    route_east_ctl(b, "ctl_anden", B_CTRL + C_AND_EN, -32, 250, b.0.inputs["bit.and_en"][0])?;
    route_east_ctl(b, "ctl_oren", B_CTRL + C_OR_EN, -20, 250, b.0.inputs["bit.or_en"][0])?;
    // Shift controls (`enable` at `(sh_x, -4, 21)`, `right` at `(sh_x, -4, 55)`, `arith` at `(277, -2, 66)`):
    let sh_en = b.0.inputs["shift.enable"][0];
    let sh_rt = b.0.inputs["shift.right"][0];
    let sh_ar = b.0.inputs["shift.arith"][0];
    route_east_ctl(b, "ctl_shen", B_CTRL + C_WB_SHIFT, 21, sh_en.0 - 30, sh_en)?;
    {
        // `shift.right` (`SOLID` at `(sh_rt.0 + 1, -4, 55)`): remove the west wall lever at `sh_rt`
        // (which is 2 blocks east of `!shamt[4]` at `sh_rt.0 - 2`) and drive the `SOLID` block straight from the SOUTH
        // via `repeater("south")` at `(sh_rt.0 + 1, -4, 56)` (3 blocks east of `!shamt[4]` -> ZERO coupling!):
        let src = b.0.outputs["issue.q"][B_CTRL + C_SH_RIGHT];
        let sh_rt_drv = (sh_rt.0 + 1, sh_rt.1, sh_rt.2 + 1); // (420, -4, 56), pointing north into SOLID at (420, -4, 55)
        b.0.build.cells.remove(&sh_rt);
        let mut pts = vec![
            src,
            (src.0, -30, 88),
            (src.0 + 4, -26, 88),
            (sh_rt_drv.0, -26, 88),
            (sh_rt_drv.0, -26, 86),
        ];
        push_stair(&mut pts, (sh_rt_drv.0, -26, 86), 22, 0, -1); // 86 -> 58 (`Y = -4`)
        pts.push(sh_rt_drv);
        b.path("ctl_shrt", &pts, true, true)?;
        b.0.inputs.get_mut("shift.right").unwrap()[0] = sh_rt_drv;
    }
    route_east_ctl(b, "ctl_shar", B_CTRL + C_SH_ARITH, 66, 262, sh_ar)?;
    // `link_gate.sel` (`(239, 2, 76)`): climb along `Z = 92` (south of `p4_link` 74..88!) from `X = 198 -> 232`, jog north at `X = 235, Y = 2`!
    {
        let src = b.0.outputs["issue.q"][B_CTRL + C_WB_LINK];
        let dst = b.0.inputs["link_gate.sel"][0]; // (239, 2, 76)
        let mut pts = vec![
            src,
            (src.0, -30, 92),
            (src.0 + 4, -26, 92),
            (198, -26, 92),
        ];
        push_stair(&mut pts, (198, -26, 92), 28, 1, 0); // 198 + 34 = 232
        pts.push((235, 2, 92));
        pts.push((235, 2, dst.2));
        pts.push(dst);
        b.path("ctl_wblink", &pts, true, true)?;
    }
    // 9a. `wb_load` -> `cache_ctrl.addr[0]` (`(158, -34, -112)`), plus `cache_ctrl` outputs
    //     `q[0]` (`cache_out_en`) -> `cache_gate.sel` (`(143, -2, -128)`) and `q[1]` (`ram_out_en`) -> `ram.wb_load` (`(170, -2, -92)`)!
    {
        let src = b.0.outputs["issue.q"][B_CTRL + C_WB_LOAD];
        let cc_wbl = b.0.inputs["cache_ctrl.addr"][0]; // (158, -34, -112)
        b.path(
            "ctl_wbload",
            &[
                src,
                (src.0, -30, 94),
                (src.0 - 4, -26, 94),
                (54, -26, 94),
                (54, -26, -126),
                (cc_wbl.0, -26, -126),
                (cc_wbl.0, -34, -118),
                cc_wbl,
            ],
            true,
            true,
        )?;

        // `cache.hit` (`(73, 4, -154)`) -> `spiral_drop_down` at `(76, -155)` (`4 -> -34`) -> `cache_ctrl.addr[2]` (`(150, -34, -112)`)!
        let chit = b.0.outputs["cache.hit"][0];
        let cc_hit = b.0.inputs["cache_ctrl.addr"][2];
        let (ch_in, ch_out) =
            spiral_drop_down(&mut b.0, "cache_hit_dn", chit.0 + 5, chit.2 - 1, chit.1, -34, Dir::West, Dir::South)?;
        b.or_into("cache_hit_dn", &[chit, (ch_in.0 - 1, chit.1, chit.2)], ch_in)?;
        b.path(
            "cache_hit_dn",
            &[ch_out, (ch_out.0, -34, -116), (cc_hit.0, -34, -116), cc_hit],
            false,
            true,
        )?;

        // `cache_ctrl.q[0]` (`cache_out_en`, `(162, -26, -112)`) -> `glass_tower_up` north-west of `cache_gate` ->
        // approach `cache_gate.sel` (`(143, -2, -128)`) heading EAST so `last=true` repeater drives straight into `cache_gate`!
        let cg_sel = b.0.inputs["cache_gate.sel"][0]; // (143, -2, -128)
        let cc_q0 = b.0.outputs["cache_ctrl.q"][0];
        let (cg_in, cg_out) =
            glass_tower_up(&mut b.0, "ctl_cgate", cg_sel.0 - 6, cg_sel.2 - 5, -26, cg_sel.1, Dir::East, Dir::East)?;
        b.or_into(
            "ctl_cgate",
            &[cc_q0, (cc_q0.0, -26, cg_in.2), (cg_in.0 + 1, -26, cg_in.2)],
            cg_in,
        )?;
        b.path("ctl_cgate", &[cg_out, (cg_out.0, cg_sel.1, cg_sel.2), cg_sel], false, true)?;

        // `cache_ctrl.q[1]` (`ram_out_en`, `(166, -26, -112)`) -> `glass_tower_up` at `(174, -93)` -> `ram.wb_load` (`(170, -2, -92)`):
        let r_wbl = b.0.inputs["ram.wb_load"][0];
        let cc_q1 = b.0.outputs["cache_ctrl.q"][1];
        let (wl_in, wl_out) =
            glass_tower_up(&mut b.0, "ctl_rwbl", r_wbl.0 + 4, r_wbl.2 - 1, -26, r_wbl.1, Dir::West, Dir::West)?;
        b.or_into(
            "ctl_rwbl",
            &[cc_q1, (cc_q1.0, -26, -116), (168, -26, -116), (168, -26, wl_in.2), (wl_in.0 - 1, -26, wl_in.2)],
            wl_in,
        )?;
        b.path("ctl_rwbl", &[wl_out, r_wbl], false, true)?;
    }

    // 9b. `ram.size[0..2]` and `ram.unsigned` -> `Y = -38` planar fan (`-208, -206, -200` nested cleanly with `ram_we`/`ram_a0/1`!):
    route_to_ram_ctrl(
        b,
        "ctl_msize0",
        b.0.outputs["issue.q"][B_CTRL + C_MEM_SIZE0],
        76,
        342,
        -208,
        b.0.inputs["ram.size"][0],
    )?;
    route_to_ram_ctrl(
        b,
        "ctl_msize1",
        b.0.outputs["issue.q"][B_CTRL + C_MEM_SIZE1],
        78,
        346,
        -206,
        b.0.inputs["ram.size"][1],
    )?;
    // Tap `ctl_msize1` (`X = 346, Y = -28`) -> `cache_ctrl.addr[1]` (`(154, -34, -112)`) AND `mmio_demux.addr[5]` (`(378, -46, -40)`):
    {
        let z_cc = if b.0.build.cells.get(&(346, -28, -126)).map(String::as_str) == Some(DUST) {
            -126
        } else {
            -127
        };
        let cc_s1 = b.0.inputs["cache_ctrl.addr"][1]; // (154, -34, -112)
        b.path(
            "cc_size1",
            &[
                (346, -28, z_cc),
                (348, -28, z_cc),
                (348, -34, z_cc - 6),
                (cc_s1.0, -34, z_cc - 6),
                cc_s1,
            ],
            true,
            true,
        )?;
        let z_dm = if b.0.build.cells.get(&(346, -28, -50)).map(String::as_str) == Some(DUST) {
            -50
        } else {
            -51
        };
        let dm_s1 = b.0.inputs["mmio_demux.addr"][5]; // (378, -46, -40)
        let (ds_in, ds_out) =
            spiral_drop_down(&mut b.0, "dm_size1", dm_s1.0 - 1, -46, -28, -46, Dir::North, Dir::South)?;
        b.or_into(
            "dm_size1",
            &[
                (346, -28, z_dm),
                (369, -28, z_dm),
                (371, -26, z_dm),
                (373, -26, z_dm),
                (375, -28, z_dm),
                (ds_in.0, -28, z_dm),
                (ds_in.0, -28, ds_in.2 - 1),
            ],
            ds_in,
        )?;
        b.path("dm_size1", &[ds_out, dm_s1], false, true)?;
    }
    route_to_ram_ctrl(
        b,
        "ctl_loadu",
        b.0.outputs["issue.q"][B_CTRL + C_LOAD_U],
        80,
        372,
        -200,
        b.0.inputs["ram.unsigned"][0],
    )?;

    // 9c. Westbound controls -> `br_slt.addr[0..14]` (`(-64..-116, -38, 146)`) & `exec_gate.addr[0..7]` (`(-64..-88, -38, 224)`):
    // Drop each signal from `issue.q[slot]` (`Y = -30, Z = 96`) down `-8` to `Y = -38` (`Z = 94 -> 86`),
    // turn WEST on private Z lane `z_w` (`80, 78, ..., 48` at `Y = -38` — completely clear of `rdnz_spine` at `Z = 82`!).
    // Note: `br_slt.addr[i]` is at `X = -64 - 4*i` (`-64` for `i=0`, `-116` for `i=13`)!
    // Planarity: westmost destination (`i=13`, `-116`) turns south at the NORTHMOST `z_w`? No, check:
    //   All wires come from the EAST (`X >= 64`) heading WEST on `z_w`, then turn SOUTH at `dst.0`!
    //   For ZERO crossings: WESTMOST `dst.0` (`-116`) gets the **NORTHMOST** `z_w`, and EASTMOST `dst.0` (`-64`) gets the **SOUTHMOST** `z_w`!
    //   Check: `-64` turns south at `z_w = 80` (southmost) -> never goes north of `80`! `-116` sails west at `z_w = 54` (north of `80`!) -> turns south at `-116` (west of `-64`!) -> ZERO CROSSINGS!
    let route_to_br = |b: &mut Board, name: &str, slot: usize, br_i: usize| -> WiringResult {
        let src = b.0.outputs["issue.q"][slot];
        let dst = b.0.inputs["br_slt.addr"][br_i]; // (-64 - 4*br_i, -38, 146)
        let z_w = 80 - 2 * br_i as i32; // br_i=0 (-64) -> 80 (southmost); br_i=13 (-116) -> 54 (northmost)!
        // Walk north at `Y = -30` to `z_w + 8`, drop `-8` directly into `(src.0, -38, z_w)` ->
        // at `z_w + 2` (next EVEN lane south!) `Y = -36` (floor `-37`, clears `Y = -38`!), zero crossings!
        b.path(
            name,
            &[
                src,
                (src.0, -30, z_w + 8),
                (src.0, -38, z_w),
                (dst.0, -38, z_w),
                dst,
            ],
            true,
            true,
        )
    };
    // `br_slt` inputs from `issue.q`:
    //   0: valid, 1: stop, 2: is_jal, 3: is_jalr, 4: is_branch, 5..8: br_f3[0..3], 12: wb_slt, 13: wb_sltu
    //   (8: eq, 9: lt_u, 10: op_a31, 11: op_b31 come from `dp`!)
    route_to_br(b, "br_valid", B_VALID, 0)?;
    route_to_br(b, "br_stop", B_STOP, 1)?;
    route_to_br(b, "br_jal", B_CTRL + C_IS_JAL, 2)?;
    route_to_br(b, "br_jalr", B_CTRL + C_IS_JALR, 3)?;
    route_to_br(b, "br_branch", B_CTRL + C_IS_BRANCH, 4)?;
    route_to_br(b, "br_f3_0", B_CTRL + C_BR_F3_0, 5)?;
    route_to_br(b, "br_f3_1", B_CTRL + C_BR_F3_1, 6)?;
    route_to_br(b, "br_f3_2", B_CTRL + C_BR_F3_2, 7)?;
    route_to_br(b, "br_wbslt", B_CTRL + C_WB_SLT, 12)?;
    route_to_br(b, "br_wbsltu", B_CTRL + C_WB_SLTU, 13)?;

    // Also tap `br_jalr` (`Z = 74, Y = -38` at `X = -76`, west of `pc_mux_tgt`!) -> climb `-38 -> -2` into `pc_mux_tgt.sel` (`(-47, -2, 108)`)!
    // Wait: `br_jalr` runs south along `X = -76` from `Z = 74` to `Z = 146` (`Y = -38`)!
    // Tap west at `(-76, -38, 108)`? Check parity: `br_jalr` is `src -> (232,-38,74) -> (-76,-38,74) -> (-76,-38,146)` -> tap at `(-76, -38, 74)` (corner = DUST!) going WEST to `X = -100`, climb `+36` (`-38 -> -2`, `42` blocks: `-96 -> -54`) on `Z = 108`? Wait: `Z = 108` at `Y = -38..-2` hits `pc_add` (`X = -79..-55, Y = -3..14, Z = 107..120`) at `Y = -3..-2`!
    // Put `pc_mux_tgt.sel` climb on **`Z = 104`** (3 blocks NORTH of `pc_add` at `107`!), then jog south 4 blocks at `X = -50, Y = -2` into `(-47, -2, 108)`!
    // Wait: check if `X = -100..-76` at `Z = 74, Y = -38` crosses `br_branch..br_wbsltu` (going south on `X = -80..-116` from `Z = 72..54` to `146`)! YES!
    // So tap `br_jalr` at **`(-76, -38, 74)`** going **EAST**? No, going **UP**! Climb `+36` (`-38 -> -2`) going SOUTH on `X = -74`? No, climb `+36` going **NORTH** from `Z = 74 -> 32` on `X = -74`, wait: `br_branch..` run WEST on `Z = 72..54` at `Y = -38`! Climbing UP from `Z = 72` is ALREADY at `Y = -36` at `Z = 72` (glass at `-37` -> dust at `-38`, clear!), and by `Z = 68` is at `Y = -32`!
    // Even cleaner: tap `issue.q[B_CTRL + C_IS_JALR]` (`(232, -30, 96)`) at `(232, -30, 94)` going UP to `Y = -26` (eastbound layer!), run west on `Y = -26, Z = 84` to `X = -96`, climb `+24` (`-26 -> -2`, `30` blocks: `-96 -> -66`) along `+X` on `Z = 104`, jog south at `X = -50, Y = -2` to `(-47, -2, 108)`!!
    {
        let dst = b.0.inputs["pc_mux_tgt.sel"][0]; // (-47, -2, 108)
        let src = b.0.outputs["issue.q"][B_CTRL + C_IS_JALR]; // (232, -30, 96)
        // Tap `(232, -30, 84)` stepping EAST 2 blocks to `X = 234`, run NORTH at `Y = -30` under `ctl_msize*/loadu` (`Z = 76..80, Y = -28`)
        // to `Z = 72`, climb `+8` (`72 -> 64`, `Y = -30 -> -22`), then sail WEST on `Z = 64, Y = -22` to `-96` -> `104`:
        let mut pts = vec![
            (src.0, -30, 84),
            (src.0 + 2, -30, 84),
            (src.0 + 2, -30, 62),
            (src.0 + 2, -22, 54),
            (140, -22, 54),
            (140, -22, 70),
            (-90, -22, 70),
            (-90, -22, 104),
            (-88, -22, 104),
        ];
        push_stair(&mut pts, (-88, -22, 104), 20, 1, 0); // -88 + 23 = -65
        pts.push((-50, -2, 104));
        pts.push((-50, -2, dst.2));
        pts.push(dst);
        b.path("jalr_muxsel", &pts, true, true)?;
    }

    // 9d. Route `dp.eq`, `dp.lt_u`, `dp.op_a31`, `dp.op_b31` -> `br_slt.addr[8, 9, 10, 11]`
    //     using compact 3x3 `spiral_drop_down` towers RIGHT BESIDE `alu`/`mux` (`~20 gt` drop instead of
    //     138-block northern sky staircases, shaving ~330 blocks and ~60 gt off the branch/SLT critical path!):
    {
        let dst = b.0.inputs["br_slt.addr"][8]; // (-96, -38, 146)
        // Place `br_eq` spiral drop at `X = 394..396, Z = 14..16` (west of `imm_ex_0` at 400, south of `alu_gate`, north of `shift`!):
        let (entry, exit) = spiral_drop_down(
            &mut b.0,
            "br_eq",
            394,
            14,
            dp.eq.1,
            -38,
            Dir::East,
            Dir::South,
        )?; // entry = (398, -2, 15), exit = (395, -38, 18)
        b.or_into(
            "br_eq",
            &[dp.eq, (dp.eq.0, dp.eq.1, entry.2), (entry.0 + 1, dp.eq.1, entry.2)],
            entry,
        )?;
        b.path("br_eq", &[exit, (exit.0, -38, 64), (dst.0, -38, 64), dst], true, true)?;
    }
    {
        let dst = b.0.inputs["br_slt.addr"][9]; // (-100, -38, 146)
        let (entry, exit) = spiral_drop_down(&mut b.0, "br_ltu", 320, -28, 64, -38, Dir::South, Dir::South)?;
        b.or_into(
            "br_ltu",
            &[dp.lt_u, (334, 64, dp.lt_u.2), (334, 64, -22), (entry.0, 64, -22), (entry.0, 64, entry.2 + 1)],
            entry,
        )?;
        b.path("br_ltu", &[exit, (exit.0, -38, 62), (dst.0, -38, 62), dst], true, true)?;
    }
    {
        let dst = b.0.inputs["br_slt.addr"][10]; // (-104, -38, 146)
        let (entry, exit) = spiral_drop_down(&mut b.0, "br_a31", 316, -28, 66, -38, Dir::South, Dir::South)?;
        b.or_into(
            "br_a31",
            &[
                dp.op_a31,
                (dp.op_a31.0, 62, 2),
                (dp.op_a31.0, 66, 6),
                (entry.0, 66, 6),
                (entry.0, 66, entry.2 + 1),
            ],
            entry,
        )?;
        b.path("br_a31", &[exit, (exit.0, -38, 60), (dst.0, -38, 60), dst], true, true)?;
    }
    {
        let dst = b.0.inputs["br_slt.addr"][11]; // (-108, -38, 146)
        let (entry, exit) = spiral_drop_down(&mut b.0, "br_b31", 312, -28, 66, -38, Dir::South, Dir::South)?;
        b.or_into(
            "br_b31",
            &[
                dp.op_b31,
                (dp.op_b31.0, 62, -18),
                (dp.op_b31.0 + 4, 66, -18),
                (entry.0, 66, -18),
                (entry.0, 66, entry.2 + 1),
            ],
            entry,
        )?;
        b.path("br_b31", &[exit, (exit.0, -38, 58), (dst.0, -38, 58), dst], true, true)?;
    }

    // 9e. Route `exec_gate.addr[0, 1, 2, 4, 5]` (`valid, stop, reg_we, mem_we, is_halt`; `3`=`rd_nz`, `6`=`redirect`):
    //     All pass WEST of `br_slt` (`X = -120..-132`, `Y = -38`) with monotonic planar turns at `Z = 220..232`!
    //       eg 0 (`-64`, valid):   x_w = -120, z_turn = 220, z_w = 52
    //       eg 1 (`-68`, stop):    x_w = -122, z_turn = 222, z_w = 50
    //       eg 2 (`-72`, reg_we):  x_w = -124, z_turn = 224, z_w = 48
    //       eg 3 (`-76`, rd_nz):   x_w = -126, z_turn = 226 (already wired above!)
    //       eg 4 (`-80`, mem_we):  x_w = -128, z_turn = 228, z_w = 46
    //       eg 5 (`-84`, is_halt): x_w = -130, z_turn = 230, z_w = 44
    //       eg 6 (`-88`, redir):   x_w = -132, z_turn = 232 (wired in 9f below!)
    //     Wait: `valid` and `stop` ALREADY routed to `br_slt.addr[0, 1]` via `br_valid` (`Z = 80`) and `br_stop` (`Z = 78`)!
    //     Tap `br_valid` at `(-64, -38, 80)`? No, `(-64, -38, 80)` is already tapped; tap `issue.q[B_VALID]` at `(64, -30, 94)` going east 2 blocks?
    //     Wait: `br_valid` ran `[(64,-30,96), (64,-30,94), (64,-38,86), (64,-38,80), (-64,-38,80), (-64,-38,146)]`.
    //     Look at `(64, -38, 80)`: that's a corner (DUST!) on `br_valid`! Tapping NORTH from `(64, -38, 80)` to `(64, -38, 52)` crosses `br_stop..br_wbsltu` (`Z = 78..54` at `Y = -38`)!
    //     So tap `br_valid` and `br_stop` AFTER they pass WEST of `-116`? They stop at `-64` and `-68`!
    //     Just tap `(src.0, -30, 94)` (DUST on `br_valid` and `br_stop`!) going EAST 2 blocks to `(src.0 + 2, -30, 94)`,
    //     drop to **`Y = -42`** (4 blocks BELOW `Y = -38`!), run WEST at `Y = -42` on `Z = 52 / 50` to `X = -120 / -122`, climb `+4` to `Y = -38` at `Z = 52..56` (ALREADY WEST of `br_slt` at `-116`!!), then straight south to `z_turn` -> `exec_gate.addr`!!
    for (name, slot, eg_i, x_w, z_turn, z_w) in [
        ("eg_valid", B_VALID, 0usize, -120i32, 194i32, 16i32),
        ("eg_stop", B_STOP, 1, -122, 196, 14),
    ] {
        let src = b.0.outputs["issue.q"][slot]; // (64 or 68, -30, 96)
        let dst = b.0.inputs["exec_gate.addr"][eg_i];
        let mut pts = vec![
            (src.0, -30, 94),
            (src.0 + 2, -30, 94),
            (src.0 + 2, -30, 92),
        ];
        // Drop `-16` (`92 -> 73`, `Y = -30 -> -46`) so both pass 2 blocks UNDER `pcif_e` (`-44`) and 4 blocks UNDER `rdnz_spine` (`-42`)!
        push_stair(&mut pts, (src.0 + 2, -30, 92), -16, 0, -1); // lands at `(src.0 + 2, -46, 73)`
        pts.push((src.0 + 2, -46, z_w));
        pts.push((x_w, -46, z_w));
        pts.push((x_w, -46, z_w + 2));
        pts.push((x_w, -38, z_w + 10));
        pts.push((x_w, -38, z_turn));
        pts.push((dst.0, -38, z_turn));
        pts.push(dst);
        b.path(name, &pts, true, true)?;
    }
    for (name, slot, eg_i, x_w, z_turn, z_w) in [
        ("eg_regwe", B_CTRL + C_REG_WE, 2usize, -124i32, 198i32, 12i32),
        ("eg_memwe", B_CTRL + C_MEM_WE, 4, -128, 202, 10),
        ("eg_halt", B_CTRL + C_IS_HALT, 5, -130, 204, 8),
    ] {
        let src = b.0.outputs["issue.q"][slot];
        let dst = b.0.inputs["exec_gate.addr"][eg_i];
        let mut pts = vec![src, (src.0, -30, z_w + 12)];
        push_stair(&mut pts, (src.0, -30, z_w + 12), -12, 0, -1); // lands at `(src.0, -42, z_w)`!
        pts.push((x_w, -42, z_w));
        pts.push((x_w, -42, z_w + 2));
        pts.push((x_w, -38, z_w + 6));
        pts.push((x_w, -38, z_turn));
        pts.push((dst.0, -38, z_turn));
        pts.push(dst);
        b.path(name, &pts, true, true)?;
    }

    // Route `mem_we`, `stop`, `valid` directly from `issue.q` eastbound into local `mmio_demux.addr[0, 1, 2]`
    // (cutting ~150 gt by bypassing the 1,100-block round trip to `exec_gate` at `X = -60`!
    //  Note: `mmio_demux` is symmetric in `addr[0]` and `addr[2]` since both are active-high AND inputs!).
    {
        // `dm_memwe` (`mw_x = 196`, east of `clk_issue` at `97`) -> `mmio_demux.addr[0]` (`(392, -46, -36)`):
        let d0 = b.0.inputs["mmio_demux.addr"][0];
        let mw_x = b.0.outputs["issue.q"][B_CTRL + C_MEM_WE].0;
        b.path(
            "dm_memwe",
            &[
                (mw_x, -42, 10),
                (mw_x + 2, -42, 10),
                (mw_x + 6, -46, 10),
                (256, -46, 10),
                (256, -46, -56),
                (d0.0, -46, -56),
                d0,
            ],
            true,
            true,
        )?;
        // `dm_stop` -> `mmio_demux.addr[1]` (`(388, -46, -40)`): drop -2 to `Y = -48` under `clk_issue` (`X = 97`),
        // then climb back to `Y = -46` at `X = 260`!
        let d1 = b.0.inputs["mmio_demux.addr"][1];
        let z_st = if b.0.build.cells.get(&(70, -46, 20)).map(String::as_str) == Some(DUST) {
            20
        } else {
            19
        };
        b.path(
            "dm_stop",
            &[
                (70, -46, z_st),
                (72, -46, z_st),
                (74, -48, z_st),
                (260, -48, z_st),
                (260, -46, z_st - 2),
                (260, -46, -54),
                (d1.0, -46, -54),
                d1,
            ],
            true,
            true,
        )?;
        // `dm_valid` -> `mmio_demux.addr[2]` (`(384, -46, -40)`): drop -2 to `Y = -48` going SOUTH at `X = 66`
        // BEFORE crossing `eg_stop` (`X = 70`) and `clk_issue` (`X = 97`), then climb back to `Y = -46` at `X = 264`!
        let d2 = b.0.inputs["mmio_demux.addr"][2];
        let z_va = if b.0.build.cells.get(&(66, -46, 24)).map(String::as_str) == Some(DUST) {
            24
        } else {
            23
        };
        b.path(
            "dm_valid",
            &[
                (66, -46, z_va),
                (64, -46, z_va),
                (64, -46, z_va + 2),
                (64, -48, z_va + 4),
                (264, -48, z_va + 4),
                (264, -46, z_va + 2),
                (264, -46, -52),
                (d2.0, -46, -52),
                d2,
            ],
            true,
            true,
        )?;
    }

    // Route `ea[8]` (`dp.ea8`) and `ea[2]` (`dp.ea2`) -> local `mmio_demux.addr[4, 3]` directly below `alu.y`!
    // Planarity at `Y = -46`: `ea8` (X=375, E) -> Z=-44 (S) -> addr[4] (X=376); `ea2` (X=367, W) -> Z=-46 (N) -> addr[3] (X=380).
    for (name, src, dm_i, tx, z_turn) in [
        ("eg_ea8", dp.ea8, 4usize, 374i32, -48i32),
        ("eg_ea2", dp.ea2, 3usize, 366i32, -50i32),
    ] {
        let dst = b.0.inputs["mmio_demux.addr"][dm_i];
        let (entry, exit) = spiral_drop_down(&mut b.0, name, tx, -11, src.1, -46, Dir::South, Dir::North)?;
        b.or_into(
            name,
            &[src, (src.0, src.1, -5), (entry.0, src.1, -5), (entry.0, src.1, entry.2 + 1)],
            entry,
        )?;
        b.path(
            name,
            &[exit, (exit.0, -46, z_turn), (dst.0, -46, z_turn), dst],
            true,
            true,
        )?;
    }

    // 9f. Outputs of `br_slt`: `redirect` (`br_slt.q[0]` at `(-60, -30, 146)`) & `slt_wb` (`br_slt.q[1]` at `(-56, -30, 146)`):
    {
        // `redirect` -> `pc_mux_next.sel` (`(-35, -2, 108)`):
        // Climb `+28` (`-30 -> -2`, `34` blocks: `Z = 142 -> 108`) straight NORTH along `X = -38`
        // (clean gap between `pc_mux_tgt` at `-40` and `pc_mux_next` at `-35`, below `tgt_nxt`/`pcinc_nxt` at `Y >= 0`!):
        let src = b.0.outputs["br_slt.q"][0]; // (-60, -30, 146)
        let dst = b.0.inputs["pc_mux_next.sel"][0]; // (-35, -2, 108)
        let mut pts = vec![src, (-60, -30, 142), (-38, -30, 142)];
        push_stair(&mut pts, (-38, -30, 142), 28, 0, -1); // 142 -> 108 (`Y = -2`)
        pts.push(dst);
        b.path("redir_pcmux", &pts, true, true)?;

        // `redirect` -> `exec_gate.addr[6]` (`(-88, -38, 236)`):
        // Tap `(-60, -30, 142)` (corner = DUST!) going WEST at `Y = -30, Z = 142` (north of `br_slt` at `146`) to `X = -132`,
        // drop `-8` to `Y = -38` going south (`146 -> 154`), south to `Z = 232`, east to `-88`, south to `236`!
        let eg_r = b.0.inputs["exec_gate.addr"][6];
        b.path(
            "redir_eg",
            &[
                (-60, -30, 142),
                (-132, -30, 142),
                (-132, -30, 146),
                (-132, -38, 154),
                (-132, -38, 206),
                (eg_r.0, -38, 206),
                eg_r,
            ],
            true,
            true,
        )?;
    }
    {
        // `slt_wb` (`(-56, -30, 146)`) -> `dp.slt_wb_target` (`(330, 0, WB_Z = 80)`):
        // Turn east at `Z = 144` (2 blocks south of `redir_pcmux` at `Z = 142`) to `-50`,
        // climb `+30` going SOUTH along `X = -50` (`Z = 144 -> 180` — clear east of `br_slt` which ends at `-56` and west of `nxt_pcif` at `-30`!),
        // then at `Y = 0, Z = 182` sail straight EAST to `X = 330` (completely SOUTH of `nxt_pcif` which ends at `Z = 176`,
        // and 18–30 blocks ABOVE `pc_inc`, `ctrl_rom`, `imm_rom`!), then straight NORTH along `X = 330, Y = 0` into `or_into (330, 0, 80)`!
        let src = b.0.outputs["br_slt.q"][1]; // (-56, -30, 146)
        let mut pts = vec![src, (-56, -30, 144), (-50, -30, 144)];
        let top = push_stair(&mut pts, (-50, -30, 144), 30, 0, 1); // 144 -> 180
        pts.push((-50, 0, top.2 + 2));
        pts.push((dp.slt_wb_target.0, 0, top.2 + 2));
        pts.push((dp.slt_wb_target.0, 0, dp.slt_wb_target.2 + 1));
        b.or_into("slt_wb", &pts, dp.slt_wb_target)?;
    }

    // 9g. Outputs of `exec_gate` (`(-60, -30, 236)`):
    //   0: `file_we`    -> `file.enable` (`(-5, -15, 6)`)
    //   1: `ram_we`     -> `ram.mem_we`  (`(516, -32, -380)`)
    //   2: `next_STOP`  -> `issue.data[B_STOP]` (`(68, -30, 100)`) AND `pc_inc.addr[8]` (`(-4, -38, 126)`)
    //   3: `next_VALID` -> `issue.data[B_VALID]` (`(64, -30, 100)`)
    {
        // `file_we` (`(-60, -30, 236)`) -> west to `X = -180` at `Y = -30, Z = 234` (west of `imm_pcadd` at `-168`),
        // north along `X = -180, Y = -30` to `Z = 6`, east to `-30`, climb `+15` (`-30 -> -15`, `18` blocks: `-30 -> -12`)
        // straight into `file.enable` (`(-5, -15, 6)`)!
        let src = b.0.outputs["exec_gate.q"][0];
        let dst = b.0.inputs["file.enable"][0]; // (-5, -15, 6)
        let mut pts = vec![src, (-60, -30, 212), (-158, -30, 212), (-158, -30, dst.2), (-30, -30, dst.2)];
        push_stair(&mut pts, (-30, -30, dst.2), 15, 1, 0); // -30 -> -12
        pts.push(dst);
        b.path("eg_file_we", &pts, true, true)?;
    }
    {
        // Local `mmio_demux.q[0]` (`ram_we`, `(396, -38, -36)`) -> `ram.mem_we` (`(430, -32, -218)`)
        // planar outer lane `X = 338 -> Z = -210 -> X = 430` -> 2-torch vertical feed straight up into `ram.mem_we`!
        let r_src = b.0.outputs["mmio_demux.q"][0];
        let r_dst = b.0.inputs["ram.mem_we"][0];
        b.feed_ram_bottom_pin(
            "eg_ram_we",
            &[
                r_src,
                (r_src.0, -38, -60),
                (r_src.0 - 2, -40, -60),
                (338, -40, -60),
                (338, -38, -62),
                (338, -38, -210),
                (r_dst.0, -38, -210),
            ],
            r_dst,
        )?;

        // Local `mmio_demux.q[3]` (`cache_we`) & `q[4]` (`cache_inv`) -> west at `Y = -40` -> `glass_tower_up` west of `cache_a`!
        for (name, qi, z_w, x_w, dst_key) in [
            ("eg_cache_we", 3usize, -68i32, -18i32, "cache.we"),
            ("eg_cache_inv", 4usize, -66i32, -22i32, "cache.invalidate"),
        ] {
            let src = b.0.outputs["mmio_demux.q"][qi];
            let dst = b.0.inputs[dst_key][0]; // (10, -19, -120 or -158)
            let (t_in, t_out) =
                glass_tower_up(&mut b.0, name, x_w + 5, dst.2, -40, dst.1, Dir::West, Dir::East)?;
            b.or_into(
                name,
                &[
                    src,
                    (src.0, -38, z_w),
                    (src.0 - 2, -40, z_w),
                    (x_w, -40, z_w),
                    (x_w, -40, t_in.2),
                    (t_in.0 - 1, -40, t_in.2),
                ],
                t_in,
            )?;
            b.path(name, &[t_out, dst], false, true)?;
        }
    }
    {
        let src = b.0.outputs["exec_gate.q"][2]; // (-52, -30, 214)
        let dst_stop = b.0.inputs["issue.data"][B_STOP]; // (68, -30, 100)
        let dst_hold = b.0.inputs["pc_inc.addr"][8]; // (64, -38, 126)
        let mut stem = vec![src, (-52, -30, 212)];
        push_stair(&mut stem, (-52, -30, 212), -12, 0, -1); // 212 -> 197 (`Y = -42`)
        stem.push((-52, -42, 186));
        b.path("eg_stop_stem", &stem, true, false)?;
        // East trunk starting at EVEN `-52` (`first=true, span=13` -> repeaters on ODD X, ALL EVEN X = DUST!):
        b.path_with_span("eg_stop_e", &[(-52, -42, 186), (dst_stop.0, -42, 186)], true, false, 13)?;
        let mut p_stop = vec![(dst_stop.0, -42, 186), (dst_stop.0, -42, 118)];
        push_stair(&mut p_stop, (dst_stop.0, -42, 118), 12, 0, -1); // 118 -> 103
        p_stop.push(dst_stop);
        b.path("eg_to_stop", &p_stop, true, true)?;
        b.path(
            "eg_to_hold",
            &[
                (dst_hold.0 - 4, -42, 186),
                (dst_hold.0 - 4, -42, 118),
                (dst_hold.0 - 2, -42, 118),
                (dst_hold.0 - 2, -38, 122),
                (dst_hold.0 - 2, -38, 124),
                (dst_hold.0, -38, 124),
                dst_hold,
            ],
            true,
            true,
        )?;
    }
    {
        let src = b.0.outputs["exec_gate.q"][3]; // (-48, -30, 214)
        let dst = b.0.inputs["issue.data"][B_VALID]; // (64, -30, 100)
        let mut pts = vec![src, (-48, -30, 212)];
        push_stair(&mut pts, (-48, -30, 212), -14, 0, -1); // 212 -> 195 (`Y = -44`)
        pts.push((-48, -44, 190));
        pts.push((dst.0, -44, 190));
        pts.push((dst.0, -44, 120));
        push_stair(&mut pts, (dst.0, -44, 120), 14, 0, -1); // 120 -> 103
        pts.push(dst);
        b.path("eg_to_valid", &pts, true, true)?;
    }
    // Local 64x64 MMIO Display write-enables: `mmio_demux.q[1]` (`mmio_we_lo`) & `mmio_demux.q[2]` (`mmio_we_hi`)
    // run cleanly north at `Y = -38` (4 blocks above `clk_disp`, 10 below `ctl_loadu`) -> `glass_tower_up` into `disp`!
    for (name, qi, tx, tz, dst_key) in [
        ("eg_mmio_lo", 1usize, 469i32, -197i32, "disp.we_lo"),
        ("eg_mmio_hi", 2usize, 468i32, -194i32, "disp.we_hi"),
    ] {
        let src = b.0.outputs["mmio_demux.q"][qi];
        let dst = b.0.inputs[dst_key][0]; // (478, 0, -196/-194)
        let (entry, exit) = glass_tower_up(&mut b.0, name, tx, tz, -38, 0, Dir::West, Dir::East)?;
        b.or_into(
            name,
            &[src, (src.0, -38, entry.2), (entry.0 - 1, -38, entry.2)],
            entry,
        )?;
        if qi == 2 {
            // Place a repeater directly at `X_IN - 2` (`dst.0 - 2`) so `disp.ctrl_clk` descending below
            // at `(dst.0 - 2, -1, -193)` cannot diagonally couple upward into `eg_mmio_hi`!
            b.path(name, &[exit, (dst.0 - 3, 0, dst.2)], false, false)?;
            b.rep((dst.0 - 2, 0, dst.2), "west")?;
            b.on((dst.0 - 1, 0, dst.2), DUST)?;
            b.0.build.labels.insert((dst.0 - 1, 0, dst.2), name.into());
            b.replace(dst, DUST)?;
            b.0.build.labels.insert(dst, name.into());
        } else {
            let mut out_pts = vec![exit, (exit.0, 0, dst.2), dst];
            out_pts.dedup();
            b.path(name, &out_pts, false, true)?;
        }
    }

    // =========================================================================
    // 10. HALT Lamp, Central Clock Tree (`file.clk`, `ram.clk`, delayed `issue.clk` & `imm_reg.clk`), and Oscillator
    // =========================================================================
    // 10a. Place `HALT_LAMP` at `(152, -20, -170)`, driven from `STOP` tapped at `issue.q[B_STOP]` -> `(70, -42, 50)`?
    //      Even shorter! Tap `eg_stop` at `(70, -30, 92)` (DUST on `eg_stop` right before drop!) -> climb `+10` (`-30 -> -20`)
    //      going north on `X = 70`? Wait: `RS1` uses `X = 72..88` at `Y = -30`. `X = 70` is 2 blocks WEST of `72`, AND `Y = -20` is ABOVE `RS1` (`-24`)!
    //      Wait: `RD` uses `Y = -20` (`Z = 10..26`)! So climb `STOP -> HALT_LAMP` to **`Y = -18`** (2 blocks above `RD` `-20`, 2 blocks below `file` `-16`? No, `file` has floor at `-17`! Use **`Y = -28`** — 2 blocks ABOVE `Y = -30`, 2 blocks BELOW `Y = -26`! Wait: dust at `-28` has glass at `-29`, clear of `-30` dust and `-27` glass!!).
    //      Even cleaner: `STOP` ALREADY sits at `(-68, -38, 78)` (`br_stop`!) — tap `issue.q[B_STOP]` at `(68, -30, 94)`? No, `br_stop` used `(68, -30, 94)` and `eg_stop` tapped `(68, -30, 94)` going EAST to `(70, -30, 94)`!
    //      So tap `eg_stop` at **`(70, -42, 50)`** (corner = DUST!) going NORTH at `Y = -42` (`4` blocks below `Y = -38` — 100% EMPTY AIR all the way from `Z = 50` to `Z = -170`!!), east to `X = 122`, climb `+22` (`-42 -> -20`, `28` blocks: `122 -> 150`) straight into `repeater("west")` at `(151, -20, -170)` -> **`HALT_LAMP` `(152, -20, -170)`**!!
    b.put(HALT_LAMP, "minecraft:redstone_lamp[lit=false]")?;
    b.put((HALT_LAMP.0, HALT_LAMP.1 - 1, HALT_LAMP.2), GLASS)?;
    {
        // Tap `eg_stop` corner `(70, -44, 14)` going EAST to `X = 74` (2 blocks BELOW `eg_*` at `-42`,
        // 2 blocks ABOVE `clk_issue` at `-46`!), run NORTH along `X = 74, Y = -44` to `Z = -170`, east to `118`,
        // climb `+24` (`118 -> 148`) into `HALT_LAMP`!
        let mut pts = vec![
            (70, -46, 14),
            (72, -46, 14),
            (74, -44, 14),
            (74, -44, -170),
            (118, -44, -170),
        ];
        push_stair(&mut pts, (118, -44, -170), 24, 1, 0); // 118 -> 148
        pts.push((HALT_LAMP.0 - 1, HALT_LAMP.1, HALT_LAMP.2)); // (151, -20, -170)
        b.path("halt_lamp_drv", &pts, true, true)?;
    }

    // 10b. Master Clock Lever at `CLK_LEVER = (160, -20, -170)` with `DUST` immediately north at `(160, -20, -171)`:
    let (cx, cy, cz) = CLK_LEVER;
    let clk_out = (cx, cy, cz - 1); // (160, -20, -171)
    b.input("clk", CLK_LEVER)?;
    b.on(clk_out, DUST)?;

    // Fast Clock Branch 1: `clk_out` `(160, -20, -171)` -> `ram.clk` `(546, -19, -381)` (~597 blocks = ~100 gt!):
    // Go NORTH at `X = 160, Y = -20` to `Z = -381` (west of `ram` at `X >= 390` and west of `rs2_ram` at `X = 222`!),
    // wait: `ram_a2..7` turned east at `Z = -415..-405` at `Y = -14`, `ram` itself starts at `X = 390, Z = -431..-192`!
    // At `Z = -381`, `ram` has `ram.clk` at `(546, -19, -381)`, and `rc` is at `X = 496..520, Z = -431..-386, Y = -33..-24`,
    // `ram.addr[2..8]` are at `X = 468..488, Z = -395`, `ram.wdata` is at `Z = -360, Y = 0..62`!
    // So `Z = -381, Y = -20` is 100% OPEN AIR from `X = 160` to `X = 546` (12 blocks ABOVE `Y = -32`, 1 block BELOW `ram.clk` at `-19`!)!!
    // Check `Z = -381` vs `ram_a0/a1`: `ram_a0/a1` climbed `-38 -> -32` at `Z = -374..-380`, NEVER touching `Z = -381`!
    // Check `Z = -381` vs `rc`: `rc` starts north at `Z = -386`, NEVER touching `Z = -381`!
    // Fast Clock Branch 1: `clk_out` `(160, -20, -171)` -> X-mirrored `ram.clk` `(364, -19, -243)` (~280 blocks = ~48 gt + 2 delay-4 = ~64 gt!):
    {
        let dst = b.0.inputs["ram.clk"][0]; // (364, -19, -243)
        // Run east on `Z = -230, Y = -20` (north of `ram_v2` load-control towers at `-220`, 4 blocks above `rc` `-24`),
        // climb `-20 -> -19` at `X = dst.0 - 3`, then turn SOUTH at `X = dst.0` into `ram_v2.clk`!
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
        // Equalize `clk_ram` via `BoardRouter::equalize_delay` (+14 gt -> ~52 gt, matched to `clk_file`!)
        b.equalize_delay((170, -20, z_clk), 1, 0, 14)?;

        // Fast Clock Branch 1b: tap `clk_ram` at `(160, -20, -190)` -> drop to `Y = -42` (cleanly under `ram`!) ->
        // 50-gt rising-edge pulse former at `X = 300..308, Z = -190..-186` (so `disp.clk` falls cleanly at ~116 gt,
        // 18 gt BEFORE `clk_issue` fires at ~134 gt -> 100% immune to combinational `we_hi`/`we_lo` glitches!) ->
        // `glass_tower_up` at `(469, -191)` -> 2-torch non-inverting vertical riser directly beneath `disp.clk`!
        let disp_clk = b.0.inputs["disp.clk"][0]; // (478, 0, -192)
        let (c_in, c_out) = glass_tower_up(&mut b.0, "clk_disp", 469, -191, -42, -5, Dir::West, Dir::East)?;
        let mut pc_pre = vec![(160, -20, -190), (162, -20, -190)];
        push_stair(&mut pc_pre, (162, -20, -190), -22, 1, 0);
        pc_pre.push((299, -42, -190));
        pc_pre.dedup();
        b.path("clk_disp_pre", &pc_pre, true, true)?;
        // 50-gt rising-edge pulse former (`clk & !delayed(clk, 50 gt)`) at `(302, -42, -190)`:
        // Repeater at `(299)` drives tee DUST `(300)` at strength 15 -> rear `(301)` AND north delay branch `(300,-191)`!
        b.on((300, -42, -190), DUST)?;
        b.0.build.labels.insert((300, -42, -190), "clk_disp_pre".into());
        b.on((301, -42, -190), DUST)?;
        b.0.build.labels.insert((301, -42, -190), "clk_disp_pre".into());
        b.on(
            (302, -42, -190),
            "minecraft:comparator[facing=west,mode=subtract,powered=false]",
        )?;
        b.rep((303, -42, -190), "west")?;
        b.on((304, -42, -190), DUST)?;
        b.0.build.labels.insert((304, -42, -190), "clk_disp".into());
        // Side delay branch (+34 gt = 4 delay-4 repeaters heading north on X=300, returning south on X=302
        // into comparator NORTH side `(302, -42, -191)` via `repeater("north")` -> falls at ~88 gt, well before
        // `clk_issue` (~84 gt) + combinational `mmio_demux` (~20 gt) = ~104 gt!):
        let rep4_s = repeater("south").replace("delay=1", "delay=4");
        b.on((300, -42, -191), DUST)?;
        b.0.build.labels.insert((300, -42, -191), "clk_disp_pre".into());
        for z in (-195..=-192).rev() {
            b.on((300, -42, z), &rep4_s)?;
        }
        b.on((300, -42, -196), DUST)?;
        b.0.build.labels.insert((300, -42, -196), "clk_disp_d".into());
        b.path(
            "clk_disp_d",
            &[(300, -42, -196), (302, -42, -196), (302, -42, -192)],
            false,
            false,
        )?;
        b.rep((302, -42, -191), "north")?;
        b.or_into(
            "clk_disp",
            &[
                (304, -42, -190),
                (465, -42, -190),
                (465, -42, c_in.2),
                (c_in.0 - 1, -42, c_in.2),
            ],
            c_in,
        )?;
        b.path(
            "clk_disp",
            &[c_out, (c_out.0, -5, disp_clk.2), (disp_clk.0 - 2, -5, disp_clk.2)],
            false,
            false,
        )?;
        b.rep((disp_clk.0 - 1, -5, disp_clk.2), "west")?;
        b.put((disp_clk.0, -5, disp_clk.2), SOLID)?;
        b.put((disp_clk.0, -4, disp_clk.2), "minecraft:redstone_torch[lit=true]")?;
        b.put((disp_clk.0, -3, disp_clk.2), SOLID)?;
        b.put((disp_clk.0, -2, disp_clk.2), "minecraft:redstone_torch[lit=false]")?;
        // Replace the glass directly under `disp.clk` with SOLID so the top torch strongly powers `disp.clk`!
        b.0.build.cells.insert((disp_clk.0, -1, disp_clk.2), SOLID.into());
        b.replace(disp_clk, DUST)?;
    }

    // Fast Clock Branch 2: `clk_out` `(160, -20, -171)` -> `file.clk` `(-5, -15, 3)` (~390 blocks = ~66 gt):
    {
        let dst = b.0.inputs["file.clk"][0]; // (-5, -15, 3)
        // Drive `file.clk` as `DUST` (not a repeater!) so it feeds BOTH the east repeater AND the north pulse-former delay branch!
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
        // Fast Clock Branch 2b: tap `clk_file` at `(-24, -20, -173)` -> drop `-2` to `Y = -22` -> east into `cache.clk` (`(10, -22, -138)`):
        let cclk = b.0.inputs["cache.clk"][0];
        let x_tap = if b.0.build.cells.get(&(-24, -20, -173)).map(String::as_str) == Some(DUST) {
            -24
        } else {
            -25
        };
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

    // Delayed Pipeline Clock Branch 3 & 4 (`issue.clk` & `imm_reg.clk`, ~46 gt AFTER `file.clk` & `ram.clk` -> ~112 gt!):
    {
        let mut trunk = vec![clk_out, (166, -20, -171)];
        let bot = push_stair(&mut trunk, (166, -20, -171), -26, 1, 0); // 166 -> 198 (`Y = -46`)
        trunk.push((bot.0 + 2, -46, -171));
        b.path("clk_pipe_stem", &trunk, true, false)?;
        let split_x = bot.0 + 2;

        let iss_clk = b.0.inputs["issue.clk"][0]; // (97, -38, 96)
        b.path(
            "clk_issue",
            &[
                (split_x, -46, -171),
                (split_x, -46, -175),
                (iss_clk.0, -46, -175),
                (iss_clk.0, -46, 84),
                (iss_clk.0, -38, 92),
                (iss_clk.0, -38, 95),
            ],
            true,
            true,
        )?;
        b.replace(iss_clk, DUST)?;
        // `clk_issue` (~48 gt) + `equalize_delay(+36 gt)` ≈ 84 gt (~32 gt hold margin after `file`/`ram`!):
        b.equalize_delay((iss_clk.0, -46, -160), 0, 1, 36)?;

        let imm_clk = b.0.inputs["imm_reg.clk"][0]; // (457, -38, 96)
        b.path(
            "clk_immreg",
            &[
                (split_x, -46, -171),
                (split_x + 2, -46, -171),
                (split_x + 4, -48, -171),
                (imm_clk.0, -48, -171),
                (imm_clk.0, -48, 82),
                (imm_clk.0, -38, 92),
                (imm_clk.0, -38, 95),
            ],
            true,
            true,
        )?;
        b.replace(imm_clk, DUST)?;
        // `clk_immreg` (~68 gt) + `equalize_delay(+16 gt)` ≈ 84 gt (0 gt skew vs `clk_issue`!):
        b.equalize_delay((imm_clk.0, -48, -160), 0, 1, 16)?;
    }

    // 10c. Optional On-Board Oscillator (`Oscillator::new(period).mount`) with locked-high HALT inhibit:
    if let Some(p) = period {
        Oscillator::new(p).mount(&mut b.0, "clk", "osc")?;
        let (hx, hy, hz) = HALT_LAMP; // (152, -20, -170)
        // Tap HALT_LAMP underside (replace GLASS at `hy - 1` with `DUST` on `FLOOR` at `hy - 2`):
        b.0.build.cells.insert((hx, hy - 2, hz), FLOOR.into());
        b.0.build.cells.insert((hx, hy - 1, hz), DUST.into());
        // Drop to `Y = -22, Z = cz + 2` (`-168`), climb back to `Y = -20` at `(cx - 4, -20, cz + 2)` ->
        // locked penultimate repeater at `(cx - 2, cy, cz + 2)` -> comparator side repeater at `(cx - 1, cy, cz + 2)`!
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
        // Lock `(cx - 2, cy, cz + 2)` while `osc.clk` (`(cx, cy, cz - 1)`) is HIGH:
        // `(cx, cy, cz - 1)` ALREADY has `clk_file` heading west across `(cx - 1, cy, cz - 1)` (repeater!) and `(cx - 2, cy, cz - 1)` (DUST!).
        b.on((cx - 2, cy, cz), DUST)?;
        b.rep((cx - 2, cy, cz + 1), "north")?;
    }

    Ok(())
}
