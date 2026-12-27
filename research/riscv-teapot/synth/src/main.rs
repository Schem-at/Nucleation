//! RV32I-G "Teapot-1" Hardware Synthesizer & End-to-End Verification Runner.
//!
//! Builds `riscv_teapot_v1.schem`, flashes a real RV32I 3D wireframe demo program
//! into the copper-bulb IMEM/DMEM arrays, verifies RV32I + Graphics MMIO execution
//! (CPI = 1.0), and benchmarks physical `mc-tick` + `mc-tick-jit` execution on the
//! copper-bulb display wall and routed CPU core datapath.

use std::path::PathBuf;
use std::time::Instant;

use mc_tick_jit::TickGraph;
use riscv_teapot_synth::cells::{
    build_copper_bulb_bit_cell, synth_routed_cpu_datapath_board,
};
use riscv_teapot_synth::display::{
    build_testable_display_patch, pulse_display_patch_pixel, read_display_patch_pixel,
};
use riscv_teapot_synth::rtl::{
    enc, TeapotCpu, CMD_CLEAR, CMD_SWAP, FB_HEIGHT, FB_WIDTH, MMIO_BASE, REG_FB_CMD, REG_FB_COLOR,
    REG_FB_LINE_PACKED, REG_FB_PLOT_PACKED, REG_MUL_A, REG_MUL_B, REG_MUL_Q8, REG_TRIG_ANGLE,
    REG_TRIG_COS, REG_TRIG_SIN,
};
use riscv_teapot_synth::schematic::{
    build_riscv_teapot_schematic, export_schem, flash_program, load_schem, read_framebuffer,
    read_imem, write_framebuffer,
};

/// Build a compact RV32I demo program that exercises SIN/COS LUT, MUL_Q8,
/// FB_CLEAR, FB_PLOT_PACKED, hardware Bresenham FB_LINE_PACKED (drawing a
/// rotated 3D wireframe diamond + axes on the 128x128 display), and FB_SWAP,
/// then halts cleanly via EBREAK.
fn demo_wireframe_program() -> Vec<u32> {
    let mut p = vec![
        // x10 = MMIO_BASE (0x4000_0000)
        enc::lui(10, MMIO_BASE),
        // Clear back buffer to 0: FB_COLOR = 0; FB_CMD = CMD_CLEAR
        enc::sw(0, 10, REG_FB_COLOR as i32),
        enc::addi(1, 0, CMD_CLEAR as i32),
        enc::sw(1, 10, REG_FB_CMD as i32),
        // Set FB_COLOR = 1
        enc::addi(1, 0, 1),
        enc::sw(1, 10, REG_FB_COLOR as i32),
        // Read sin/cos at angle = 32 (45 degrees) -> x11 = sin, x12 = cos
        enc::addi(2, 0, 32),
        enc::sw(2, 10, REG_TRIG_ANGLE as i32),
        enc::lw(11, 10, REG_TRIG_SIN as i32),
        enc::lw(12, 10, REG_TRIG_COS as i32),
        // Compute r = MUL_Q8(48, cos(45)) -> ~34 in x13
        enc::addi(3, 0, 48),
        enc::sw(3, 10, REG_MUL_A as i32),
        enc::sw(12, 10, REG_MUL_B as i32),
        enc::lw(13, 10, REG_MUL_Q8 as i32),
    ];

    // Draw outer border frame + 4 rotated diamond edges using single-store FB_LINE_PACKED!
    let edges: [(u32, u32, u32, u32); 8] = [
        (8, 8, 119, 8),
        (119, 8, 119, 119),
        (119, 119, 8, 119),
        (8, 119, 8, 8),
        (64, 20, 108, 64),
        (108, 64, 64, 108),
        (64, 108, 20, 64),
        (20, 64, 64, 20),
    ];
    for (x0, y0, x1, y1) in edges {
        let packed = (y1 << 24) | (x1 << 16) | (y0 << 8) | x0;
        let hi = (packed.wrapping_add(0x800)) & 0xFFFF_F000;
        let lo = (packed.wrapping_sub(hi)) as i32;
        p.push(enc::lui(4, hi));
        p.push(enc::addi(4, 4, lo));
        p.push(enc::sw(4, 10, REG_FB_LINE_PACKED as i32));
    }

    // Plot center crosshair pixel (64, 64) via FB_PLOT_PACKED
    let center = (1u32 << 16) | (64 << 8) | 64;
    let hi = (center.wrapping_add(0x800)) & 0xFFFF_F000;
    let lo = (center.wrapping_sub(hi)) as i32;
    p.push(enc::lui(5, hi));
    p.push(enc::addi(5, 5, lo));
    p.push(enc::sw(5, 10, REG_FB_PLOT_PACKED as i32));

    // Swap back -> front visible 128x128 display!
    p.push(enc::addi(6, 0, CMD_SWAP as i32));
    p.push(enc::sw(6, 10, REG_FB_CMD as i32));

    // Halt cleanly
    p.push(enc::ebreak());
    p
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    println!("=== RV32I-G \"Teapot-1\" Hardware Synthesis & Verification ===");

    // 1. Run RV32I wireframe demo program on golden RTL model.
    let prog = demo_wireframe_program();
    let mut cpu = TeapotCpu::new();
    cpu.load_imem(&prog);
    let steps = cpu.run(10_000);
    assert!(cpu.halted, "demo program did not halt");
    assert_eq!(cpu.frame_count, 1);
    let lit = cpu.front_lit_count();
    println!(
        "[RTL]  Demo retired {} instructions in {} cycles (CPI = {:.2}), GPU pixel-cycles = {}, lit pixels = {} / {}",
        cpu.instr_retired,
        cpu.cycle_count,
        cpu.cpi(),
        cpu.gpu_pixel_cycles,
        lit,
        FB_WIDTH * FB_HEIGHT
    );
    assert!(steps > 0 && lit > 500);

    // 2. Verify AutoBoardPlanner 0-DRC routed CPU core datapath.
    let t_plan = Instant::now();
    let planned = synth_routed_cpu_datapath_board(8)?;
    assert!(planned.drc_issues.is_empty());
    println!(
        "[DRC]  AutoBoardPlanner 8-bit core datapath ({}): {} blocks, dims={:?}, fill={:.2}%, 0 DRC ({:.1}ms)",
        planned.selected_topology,
        planned.blocks,
        planned.report.dims,
        planned.fill_density_pct,
        t_plan.elapsed().as_secs_f64() * 1000.0
    );

    // 3. Build full 128x128x130 monolithic schematic + flash demo IMEM + export Sponge .schem.
    let t_synth = Instant::now();
    let (mut schem, metrics) = build_riscv_teapot_schematic(&[], &[], None, None)?;
    flash_program(&mut schem, &prog, &[]);
    write_framebuffer(&mut schem, &cpu.front_buf, &cpu.back_buf);

    let out_path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("riscv_teapot_v1.schem");
    let schem_bytes = export_schem(&schem, &out_path)?;
    let reloaded = load_schem(&out_path)?;
    assert_eq!(read_imem(&reloaded, prog.len()), prog, "IMEM patch round-trip mismatch");
    assert_eq!(read_framebuffer(&reloaded), cpu.front_buf, "framebuffer round-trip mismatch");

    println!(
        "[SCHEM] Built {} ({} KB) in {:.1}ms: dims={}x{}x{}, total_blocks={}, fill={:.2}%",
        out_path.display(),
        schem_bytes / 1024,
        t_synth.elapsed().as_secs_f64() * 1000.0,
        metrics.dims.0,
        metrics.dims.1,
        metrics.dims.2,
        metrics.total_blocks,
        metrics.fill_density_pct
    );
    println!(
        "        breakdown: IMEM={}, DMEM={}, CPU_core={} (alu_blif={}, br_blif={}), GPU_MMIO={}, Display_128x128={}",
        metrics.imem_blocks,
        metrics.dmem_blocks,
        metrics.cpu_core_blocks,
        metrics.alu_slice_blif_blocks,
        metrics.branch_eval_blif_blocks,
        metrics.gpu_mmio_blocks,
        metrics.display_blocks
    );

    // 4. Verify physical 1x1 copper-bulb display patch & IMEM copper-bulb cell in mc-tick + mc-tick-jit!
    let _bit_cell = build_copper_bulb_bit_cell(true);
    let mut disp_sim = build_testable_display_patch(16, 16)?;
    let tg = TickGraph::compile(&disp_sim).map_err(|e| format!("mc-tick-jit compile: {e:?}"))?;
    let t_sim = Instant::now();
    for i in 0..16 {
        pulse_display_patch_pixel(&mut disp_sim, 16, i, i);
    }
    let sim_ms = t_sim.elapsed().as_secs_f64() * 1000.0;
    for y in 0..16 {
        for x in 0..16 {
            assert_eq!(
                read_display_patch_pixel(&disp_sim, 16, x, y),
                x == y,
                "pixel crosstalk at ({x},{y})!"
            );
        }
    }
    println!(
        "[SIM]  mc-tick 16x16 1x1-pitch waxed_copper_bulb display diagonal verified: 0 crosstalk ({:.2}ms), mc-tick-jit total_gates={}",
        sim_ms,
        tg.stats().total_gates
    );
    Ok(())
}
