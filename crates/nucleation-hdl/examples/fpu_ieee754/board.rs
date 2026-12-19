//! Declarative physical IEEE-754 `binary32` FPU board synthesis through [`AutoBoardPlanner`].
//!
//! Assembles the complete 19-macro, 72-bus microcoded FPU datapath and control plane
//! without a single manual macro coordinate — letting [`AutoBoardPlanner`] place all
//! macros, evaluate candidate 3D floorplans, pack Left-Edge routing channels, insert
//! automatic 3D bus crossings and N-way Wire-OR writeback spines, route all 3D
//! single/multi-bit control nets, and enforce 0 crosstalk DRC violations.

use crate::{
    decode::{
        build_cca_post32, build_clock_reset_hub, build_mmio_input, build_micro_decoder_width,
        build_pc_ctrl10, build_rom_bank_compact,
    },
    microcode::{build_fpu_rom, FpuRom},
};
use nucleation_hdl::{
    hardware::{
        BarrelShifter, Bitwise, CarryCancelAdder, Clz32, Mul32, PipelineReg, Point,
        WordMux,
    },
    AutoBoardPlanner, BusNetSpec, BusRouteMode, HdlError, MacroSpec, PlanObjective, PlannedBoard,
};

/// Conservative clock period in game ticks (one redstone tick = 2 gt).
/// Verify each new placement including the branch/PC feedback path
/// and the multiplier-to-register writeback path before speeding it up.
pub const DEFAULT_PERIOD_GT: usize = 700;

/// Build the complete physical IEEE-754 `binary32` FPU board through [`AutoBoardPlanner`].
pub fn build_fpu_board(objective: PlanObjective) -> Result<(PlannedBoard, FpuRom), HdlError> {
    let rom = build_fpu_rom();
    let board = build_fpu_board_with_rom(&rom, objective)?;
    Ok((board, rom))
}

/// Build the complete physical IEEE-754 `binary32` FPU board for a supplied [`FpuRom`].
pub fn build_fpu_board_with_rom(
    rom: &FpuRom,
    objective: PlanObjective,
) -> Result<PlannedBoard, HdlError> {
    fpu_netlist(rom, objective)?.solve()
}

pub fn fpu_netlist(rom:&FpuRom, objective:PlanObjective) -> Result<AutoBoardPlanner,HdlError> {
    // Live instruction bit-width: all FPU microinstructions use bits 0..29 (bits 29..31 = 0).
    let urom_bits = if rom.urom.iter().all(|&w| (w >> 29) == 0) {
        29
    } else {
        32
    };

    // Split the microcode ROM across three compact center-fed 29-bit banks (`pc[9:8] == 0, 1, 2`).
    let u0_end = rom.urom.len().min(256);
    let u1_end = rom.urom.len().min(512);
    let urom0_words = &rom.urom[..u0_end];
    let urom1_words = if u0_end < u1_end {
        &rom.urom[u0_end..u1_end]
    } else {
        &[]
    };
    let urom2_words = if u1_end < rom.urom.len() {
        &rom.urom[u1_end..]
    } else {
        &[]
    };

    let ctl_hub = build_clock_reset_hub()?;
    let pc_reg = PipelineReg::new(10).with_stall().with_flush().build()?.tile()?;
    let done_reg = PipelineReg::new(1).with_flush().build()?.tile()?;

    let urom0 = build_rom_bank_compact(urom0_words, 10, urom_bits, Some(0), false)?;
    let urom1 = build_rom_bank_compact(urom1_words, 10, urom_bits, Some(1), false)?;
    let urom2 = build_rom_bank_compact(urom2_words, 10, urom_bits, Some(2), false)?;

    let dec = build_micro_decoder_width(urom_bits)?;

    let rf = nucleation_hdl::hardware::straight_ram::straight_register_file(4, 32)?;
    let rhs_mux = WordMux::new(32).build()?.tile()?;

    let cca = CarryCancelAdder::alu(33).build()?.tile()?;
    let bitwise = Bitwise::new(32).build()?.tile()?;
    let shifter = BarrelShifter::new(32).build()?.tile()?;
    let mul = Mul32::new().build()?.tile()?;
    let clz = Clz32::gated().build()?.tile()?;
    let inp = build_mmio_input()?;

    let cca_post = build_cca_post32()?;

    let crom = build_rom_bank_compact(&rom.crom, 8, 32, None, true)?;
    let pc_ctrl = build_pc_ctrl10()?;
    let y_reg = crate::decode::build_mmio_result()?;

    let mut planner = AutoBoardPlanner::new(objective).with_datapath_search();
    // ---- 19 Hardware Macros (grouped by pipeline/dataflow stage; 0 manual coordinates) ----
    // Stage 0: Clock/reset hub + Architectural state (PC, Done)
    planner
        .add_macro(MacroSpec::new("ctl_hub", ctl_hub).group(0))
        .add_macro(MacroSpec::new("pc_reg", pc_reg).group(0))
        .add_macro(MacroSpec::new("done_reg", done_reg).group(0))
        // Stage 1: 3-bank compact center-fed 29-bit Microcode ROM
        .add_macro(MacroSpec::new("urom0", urom0).group(1))
        .add_macro(MacroSpec::new("urom1", urom1).group(1))
        .add_macro(MacroSpec::new("urom2", urom2).group(1))
        // Stage 2: Micro-instruction Decoder
        .add_macro(MacroSpec::new("dec", dec).group(2))
        // Stage 3: Dual-read 16x32 Register File (r0 hardwired 0 via decoder rf_we gating)
        .add_macro(MacroSpec::new("rf", rf).group(3))
        // Stage 4: RHS Immediate / rs2 Mux
        .add_macro(MacroSpec::new("rhs_mux", rhs_mux).group(4))
        // Stage 5: Parallel Execution Units
        .add_macro(MacroSpec::new("cca", cca).group(5))
        .add_macro(MacroSpec::new("bitwise", bitwise).group(5))
        .add_macro(MacroSpec::new("shifter", shifter).group(5))
        .add_macro(MacroSpec::new("mul", mul).group(5))
        .add_macro(MacroSpec::new("clz", clz).group(5))
        .add_macro(MacroSpec::new("inp", inp).group(5))
        // Stage 6: CCA Post-Processor (WB gate, SLTU, BR condition evaluator, LDC addr tap)
        .add_macro(MacroSpec::new("cca_post", cca_post).group(6))
        // Stage 7: Constant ROM (104 words), Next-PC Controller, Output Latch
        .add_macro(MacroSpec::new("crom", crom).group(7))
        .add_macro(MacroSpec::new("pc_ctrl", pc_ctrl).group(7))
        .add_macro(MacroSpec::new("y_reg", y_reg).group(7));

    // ---- 31 Multi-bit Datapath Buses (Channel / Wire-OR / AutoCross) ----
    planner
        // PC fanout -> 3 uROM banks + PC controller
        .add_bus(BusNetSpec::new("pc_u0", "pc_reg", "q", "urom0", "addr").weight(3))
        .add_bus(BusNetSpec::new("pc_u1", "pc_reg", "q", "urom1", "addr").weight(3))
        .add_bus(BusNetSpec::new("pc_u2", "pc_reg", "q", "urom2", "addr").weight(3))
        .add_bus(BusNetSpec::new("pc_ctl", "pc_reg", "q", "pc_ctrl", "pc").weight(2))
        // 3-bank uROM Wire-OR -> Decoder
        .add_bus(
            BusNetSpec::new("u0_dec", "urom0", "q", "dec", "insn")
                .mode(BusRouteMode::WireOr)
                .weight(4),
        )
        .add_bus(
            BusNetSpec::new("u1_dec", "urom1", "q", "dec", "insn")
                .mode(BusRouteMode::WireOr)
                .weight(4),
        )
        .add_bus(
            BusNetSpec::new("u2_dec", "urom2", "q", "dec", "insn")
                .mode(BusRouteMode::WireOr)
                .weight(4),
        )
        // Decoder imm10 -> rhs_mux.b[0..10] + pc_ctrl.imm10
        .add_bus(
            BusNetSpec::new("imm_rhs", "dec", "imm10", "rhs_mux", "b")
                .slice(0, 0, 10)
                .weight(2),
        )
        .add_bus(BusNetSpec::new("imm_pc", "dec", "imm10", "pc_ctrl", "imm10").weight(1))
        // RF port 1 (rs2) -> rhs_mux.a
        .add_bus(BusNetSpec::new("rs2_rhs", "rf", "q1", "rhs_mux", "a").weight(4))
        // RF port 0 (rs1) fanout -> all execution units + y_reg + jr
        .add_bus(
            BusNetSpec::new("rs1_cca", "rf", "q0", "cca", "a")
                .slice(0, 0, 32)
                .weight(4),
        )
        .add_bus(BusNetSpec::new("rs1_bit", "rf", "q0", "bitwise", "a").weight(3))
        .add_bus(BusNetSpec::new("rs1_shf", "rf", "q0", "shifter", "a").weight(3))
        .add_bus(BusNetSpec::new("rs1_mul", "rf", "q0", "mul", "a").weight(3))
        .add_bus(BusNetSpec::new("rs1_clz", "rf", "q0", "clz", "a").weight(2))
        .add_bus(BusNetSpec::new("rs1_y", "rf", "q0", "y_reg", "d").weight(1))
        .add_bus(
            BusNetSpec::new("rs1_jr", "rf", "q0", "pc_ctrl", "rs1_lo")
                .slice(0, 0, 10)
                .weight(1),
        )
        // RHS mux fanout -> CCA, Bitwise, Mul32 (+ VerticalControl shamt below)
        .add_bus(
            BusNetSpec::new("rhs_cca", "rhs_mux", "y", "cca", "b")
                .slice(0, 0, 32)
                .weight(4),
        )
        .add_bus(BusNetSpec::new("rhs_bit", "rhs_mux", "y", "bitwise", "b").weight(3))
        .add_bus(BusNetSpec::new("rhs_mul", "rhs_mux", "y", "mul", "b").weight(3))
        // CCA -> CCA post-processor -> Constant ROM
        .add_bus(BusNetSpec::new("cca_post_in", "cca", "y", "cca_post", "y_in").weight(4))
        .add_bus(BusNetSpec::new("ldc_addr", "cca_post", "ldc_addr", "crom", "addr").weight(3))
        // Next-PC feedback loop (`AutoCross`)
        .add_bus(
            BusNetSpec::new("next_pc_fb", "pc_ctrl", "next_pc", "pc_reg", "d")
                .mode(BusRouteMode::AutoCross)
                .weight(2),
        )
        // 8-way Writeback Wire-OR Spine -> rf.data
        .add_bus(
            BusNetSpec::new("wb_cca", "cca_post", "wb", "rf", "data")
                .mode(BusRouteMode::WireOr)
                .weight(4),
        )
        .add_bus(
            BusNetSpec::new("wb_bit", "bitwise", "y", "rf", "data")
                .mode(BusRouteMode::WireOr)
                .weight(3),
        )
        .add_bus(
            BusNetSpec::new("wb_shf", "shifter", "y", "rf", "data")
                .mode(BusRouteMode::WireOr)
                .weight(3),
        )
        .add_bus(
            BusNetSpec::new("wb_mul", "mul", "y", "rf", "data")
                .mode(BusRouteMode::WireOr)
                .weight(3),
        )
        .add_bus(
            BusNetSpec::new("wb_clz", "clz", "clz", "rf", "data")
                .slice(0, 0, 6)
                .mode(BusRouteMode::WireOr)
                .weight(2),
        )
        .add_bus(
            BusNetSpec::new("wb_crom", "crom", "q", "rf", "data")
                .mode(BusRouteMode::WireOr)
                .weight(3),
        )
        .add_bus(
            BusNetSpec::new("wb_inp", "inp", "y", "rf", "data")
                .mode(BusRouteMode::WireOr)
                .weight(2),
        )
        .add_bus(
            BusNetSpec::new("wb_jal", "pc_ctrl", "jal_wb", "rf", "data")
                .slice(0, 0, 10)
                .mode(BusRouteMode::WireOr)
                .weight(2),
        );

    // ---- 41 Control / Clock / Reset Buses (`VerticalControl`, 1-bit & multi-bit) ----
    let vctl = |name: &str, fi: &str, fp: &str, ti: &str, tp: &str| {
        BusNetSpec::new(name, fi, fp, ti, tp).mode(BusRouteMode::VerticalControl)
    };
    planner
        .add_bus(vctl("status", "done_reg", "q", "y_reg", "read.b"))
        // Shifter shift amount (5-bit VerticalControl tapping rhs_mux.y[0..5]!)
        .add_bus(vctl("rhs_shamt", "rhs_mux", "y", "shifter", "shamt").slice(0, 0, 5))
        // Register File addresses & write enable
        .add_bus(vctl("dec_rs1", "dec", "rs1", "rf", "read_addr0"))
        .add_bus(vctl("dec_rs2", "dec", "rs2", "rf", "read_addr1"))
        .add_bus(vctl("dec_rd", "dec", "rd", "rf", "write_addr"))
        .add_bus(vctl("dec_rf_we", "dec", "rf_we", "rf", "enable"))
        // RHS mux select
        .add_bus(vctl("dec_use_imm", "dec", "use_imm", "rhs_mux", "sel"))
        // CCA controls
        .add_bus(vctl("dec_cca_sub", "dec", "cca_sub", "cca", "sub"))
        .add_bus(vctl("dec_cca_logic", "dec", "cca_logic", "cca", "logic"))
        // CCA post-processor controls + branch-taken feedback
        .add_bus(vctl("dec_en_cca_wb", "dec", "en_cca_wb", "cca_post", "en_cca_wb"))
        .add_bus(vctl("dec_en_sltu", "dec", "en_sltu", "cca_post", "en_sltu"))
        .add_bus(vctl("dec_is_br", "dec", "is_br", "cca_post", "is_br"))
        .add_bus(vctl("dec_br_cond", "dec", "br_cond", "cca_post", "br_cond"))
        .add_bus(vctl("cca_br_taken", "cca_post", "br_taken", "pc_ctrl", "br_taken"))
        // Bitwise, Shifter, Mul32, Clz32, cROM, InpMux controls
        .add_bus(vctl("dec_bit_and", "dec", "bit_and_en", "bitwise", "and_en"))
        .add_bus(vctl("dec_bit_or", "dec", "bit_or_en", "bitwise", "or_en"))
        .add_bus(vctl("dec_shf_en", "dec", "shf_en", "shifter", "enable"))
        .add_bus(vctl("dec_shf_right", "dec", "shf_right", "shifter", "right"))
        .add_bus(vctl("dec_shf_arith", "dec", "shf_arith", "shifter", "arith"))
        .add_bus(vctl("dec_en_mul", "dec", "en_mul", "mul", "en"))
        .add_bus(vctl("dec_en_clz", "dec", "en_clz", "clz", "en"))
        .add_bus(vctl("dec_en_ldc", "dec", "en_ldc", "crom", "en"))
        .add_bus(vctl("dec_en_inp", "dec", "en_inp", "inp", "en"))
        .add_bus(vctl("dec_inp_sel", "dec", "inp_sel", "inp", "sel"))
        // PC controller & done/stall state
        .add_bus(vctl("dec_is_jal", "dec", "is_jal", "pc_ctrl", "is_jal"))
        .add_bus(vctl("dec_is_jr", "dec", "is_jr", "pc_ctrl", "is_jr"))
        .add_bus(vctl("dec_en_jal", "dec", "en_jal", "pc_ctrl", "en_jal"))
        .add_bus(vctl("dec_is_halt", "dec", "is_halt", "pc_ctrl", "is_halt"))
        .add_bus(vctl("done_to_dec", "done_reg", "q", "dec", "done"))
        .add_bus(vctl("done_to_pc", "done_reg", "q", "pc_ctrl", "done"))
        .add_bus(vctl("done_next", "pc_ctrl", "done_next", "done_reg", "d"))
        .add_bus(vctl("pc_stall", "pc_ctrl", "pc_stall", "pc_reg", "stall"))
        .add_bus(vctl("y_stall", "pc_ctrl", "y_stall", "y_reg", "stall"))
        // Global clock distribution tree (1-to-4 VerticalControl fanout)
        .add_bus(vctl("clk_pc", "ctl_hub", "clk_out", "pc_reg", "clk"))
        .add_bus(vctl("clk_done", "ctl_hub", "clk_out", "done_reg", "clk"))
        .add_bus(vctl("clk_rf", "ctl_hub", "clk_out", "rf", "clk"))
        .add_bus(vctl("clk_y", "ctl_hub", "clk_out", "y_reg", "clk"))
        // Global reset distribution tree (1-to-4 VerticalControl fanout)
        .add_bus(vctl("rst_pc", "ctl_hub", "reset_out", "pc_reg", "flush"))
        .add_bus(vctl("rst_done", "ctl_hub", "reset_out", "done_reg", "flush"))
        .add_bus(vctl("rst_dec", "ctl_hub", "reset_out", "dec", "reset"))
        .add_bus(vctl("rst_pc_ctrl", "ctl_hub", "reset_out", "pc_ctrl", "reset"));

    Ok(planner)
}

/// World coordinate of storage bit `(reg, bit)` inside the placed `rf` register file
/// (port-0 latch repeater at local `(4 * (reg + 1), 2 * bit, +2)`).
#[allow(dead_code)]
pub fn rf_storage_bit(board: &PlannedBoard, reg: usize, bit: usize) -> Point {
    let o = board.placements["rf"];
    (o.0 + 4 * (reg as i32 + 1), o.1 + 2 * bit as i32, o.2 + 2)
}

/// World coordinate of storage bit `(reg, bit)` in the second read copy of `rf`
/// (port-1 latch repeater at local `(4 * (reg + 1), 2 * bit, -2)`).
#[allow(dead_code)]
pub fn rf_storage_bit_copy1(board: &PlannedBoard, reg: usize, bit: usize) -> Point {
    let o = board.placements["rf"];
    (o.0 + 4 * (reg as i32 + 1), o.1 + 2 * bit as i32, o.2 - 2)
}

/// Export a synthesized [`PlannedBoard`] to a valid Sponge Schematic v2 (`.schem`) file
/// using pure-Rust streaming RFC 1952 gzip + fixed-Huffman RLE DEFLATE + big-endian NBT
/// (zero external dependencies, < 4 MB memory even for 500M+ voxel bounding volumes).
pub fn export_schem(board: &PlannedBoard, path: &str) -> Result<u64, String> {
    export_tile(&board.tile, path)
}

#[path = "../common/sponge.rs"]
mod sponge;
pub use sponge::export_tile;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fpu_board_autoplan_zero_drc() {
        let (board, _rom) = build_fpu_board(PlanObjective::Speed).expect("AutoBoardPlanner failed");
        println!("{}", board.report.summary());
        assert_eq!(
            board.drc_issues.len(),
            0,
            "expected 0 DRC violations, got {}:\n{:#?}",
            board.drc_issues.len(),
            &board.drc_issues[..board.drc_issues.len().min(10)]
        );
    }
}
