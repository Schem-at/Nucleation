//! RV32I-G "Teapot-1" v1.2 Hardware Synthesizer & End-to-End Firmware Verification Runner.
//!
//! Builds:
//! 1. The ultra-dense `128 × 128 × 47` monolithic schematic (`riscv_teapot_v1.schem`) +
//!    its `nucleation-flash-map/1` JSON flash map (`riscv_teapot_v1.map.json`).
//! 2. `riscv_teapot_flashed_teapot.schem` with the REAL Round-3 hidden-line
//!    `firmware/roms/teapot.{imem,dmem}.bin` flashed and frame 3 rendered onto the
//!    128×128 `waxed_copper_bulb` front display wall.
//! 3. `riscv_teapot_live_core.schem` — the 100% wired, 100% real `mc-tick`-executable &
//!    `mc-tick-jit`-compilable Redstone RV32I-G Live Core (pre-flashed with Program A).
//!
//! Verifies all four Round-3 ROMs (`selftest`, `life`, `bouncing_cube`, hidden-line `teapot`),
//! 0 support-validity DRC, 0 AutoBoardPlanner DRC, and physical `mc-tick` + `mc-tick-jit` execution.

use std::path::PathBuf;
use std::time::Instant;

use mc_tick::Pos;
use mc_tick_jit::TickGraph;
use riscv_teapot_synth::cells::{build_copper_bulb_bit_cell, synth_routed_cpu_datapath_board};
use riscv_teapot_synth::display::{
    build_testable_display_patch, pulse_display_patch_pixel, read_display_patch_pixel,
};
use riscv_teapot_synth::live_core::{
    build_live_redstone_core, load_schematic_into_mc_tick, read_live_display_from_mc_tick,
    read_live_halt_lamp, read_live_reg_x1, LIVE_RUN_LEVER,
};
use riscv_teapot_synth::rtl::{
    enc, load_words_le, TeapotCpu, FB_HEIGHT, FB_WIDTH, REG_FB_PLOT_PACKED, SCHEM_DMEM_WORDS,
    SCHEM_IMEM_WORDS,
};
use riscv_teapot_synth::schematic::{
    build_riscv_teapot_schematic, check_schematic_support_validity, export_flash_map_json,
    export_schem, flash_program, load_schem, read_dmem, read_framebuffer, read_imem,
    write_framebuffer,
};

fn load_firmware_rom(name: &str) -> Result<(Vec<u32>, Vec<u32>), Box<dyn std::error::Error>> {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("firmware")
        .join("roms");
    let imem = load_words_le(&std::fs::read(dir.join(format!("{name}.imem.bin")))?);
    let dmem = load_words_le(&std::fs::read(dir.join(format!("{name}.dmem.bin")))?);
    Ok((imem, dmem))
}

fn live_core_demo_program_a() -> Vec<u32> {
    let pack = |px: u32, py: u32| ((py << 8) | px) as i32;
    vec![
        enc::addi(1, 0, pack(0, 0)),
        enc::sw(1, 10, REG_FB_PLOT_PACKED as i32),
        enc::xori(1, 1, pack(1, 1)),
        enc::sw(1, 10, REG_FB_PLOT_PACKED as i32),
        enc::addi(1, 0, pack(2, 2)),
        enc::sw(1, 10, REG_FB_PLOT_PACKED as i32),
        enc::xori(1, 1, pack(1, 1)),
        enc::sw(1, 10, REG_FB_PLOT_PACKED as i32),
        enc::ebreak(),
        enc::sw(1, 10, REG_FB_PLOT_PACKED as i32),
    ]
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    println!("=== RV32I-G \"Teapot-1\" v1.2 Hardware Synthesis & End-to-End Firmware Verification ===");

    let synth_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));

    // 1. Verify AutoBoardPlanner 0-DRC routed CPU core datapath.
    let t_plan = Instant::now();
    let planned = synth_routed_cpu_datapath_board(8)?;
    assert!(planned.drc_issues.is_empty());
    println!(
        "[DRC]   AutoBoardPlanner 8-bit core datapath ({}): {} blocks, dims={:?}, fill={:.2}%, 0 DRC ({:.1}ms)",
        planned.selected_topology,
        planned.blocks,
        planned.report.dims,
        planned.fill_density_pct,
        t_plan.elapsed().as_secs_f64() * 1000.0
    );

    // 2. Build ultra-dense 128x128x47 base schematic + verify 0 floating redstone components!
    let t_synth = Instant::now();
    let (mut schem, metrics) = build_riscv_teapot_schematic(&[], &[], None, None)?;
    let support_issues = check_schematic_support_validity(&schem);
    assert!(
        support_issues.is_empty(),
        "floating redstone components: {:?}",
        &support_issues[..support_issues.len().min(5)]
    );

    let base_path = synth_dir.join("riscv_teapot_v1.schem");
    let map_path = synth_dir.join("riscv_teapot_v1.map.json");
    let base_bytes = export_schem(&schem, &base_path)?;
    export_flash_map_json(&map_path)?;
    println!(
        "[SCHEM] Built {} ({} KB) + {} in {:.1}ms: dims={}x{}x{} (vol={}), total_blocks={}, fill={:.2}%, 0 support DRC",
        base_path.display(),
        base_bytes / 1024,
        map_path.file_name().unwrap().to_string_lossy(),
        t_synth.elapsed().as_secs_f64() * 1000.0,
        metrics.dims.0,
        metrics.dims.1,
        metrics.dims.2,
        metrics.bounding_volume,
        metrics.total_blocks,
        metrics.fill_density_pct
    );
    println!(
        "        breakdown: IMEM={}, DMEM={}, CPU_core={} (alu_blif={}, br_blif={}, autoplan={}), GPU_MMIO={}, Display_128x128={}",
        metrics.imem_blocks,
        metrics.dmem_blocks,
        metrics.cpu_core_blocks,
        metrics.alu_slice_blif_blocks,
        metrics.branch_eval_blif_blocks,
        metrics.autoplan_datapath_blocks,
        metrics.gpu_mmio_blocks,
        metrics.display_blocks
    );

    // 3. Flash & verify REAL `selftest` ROM on the base schematic!
    let (st_imem, st_dmem) = load_firmware_rom("selftest")?;
    flash_program(&mut schem, &st_imem, &st_dmem);
    let mut st_cpu = TeapotCpu::new();
    st_cpu.load_imem(&read_imem(&schem, SCHEM_IMEM_WORDS));
    st_cpu.load_dmem(&read_dmem(&schem, SCHEM_DMEM_WORDS));
    st_cpu.run(50_000);
    assert!(st_cpu.halted && st_cpu.dmem[0] == 0);
    println!(
        "[FW]    selftest.bin:      PASS (dmem[0]=0, {} instrs, CPI={:.2}, checkmark={} lit px)",
        st_cpu.instr_retired,
        st_cpu.cpi(),
        st_cpu.front_lit_count()
    );

    // 4. Flash & execute REAL `life` ROM on the same schematic!
    let (life_imem, life_dmem) = load_firmware_rom("life")?;
    flash_program(&mut schem, &life_imem, &life_dmem);
    let mut life_cpu = TeapotCpu::new();
    life_cpu.load_imem(&read_imem(&schem, SCHEM_IMEM_WORDS));
    life_cpu.load_dmem(&read_dmem(&schem, SCHEM_DMEM_WORDS));
    life_cpu.run_until_frame(241, 10_000_000);
    let life_steady0 = life_cpu.front_buf.clone();
    life_cpu.run_until_frame(271, 5_000_000);
    assert_eq!(life_steady0, life_cpu.front_buf, "life steady period-30 mismatch");
    println!(
        "[FW]    life.bin:          PASS (271 gens, ~{} instr/gen, CPI={:.2}, steady period-30 exact, steady0={} lit px)",
        life_cpu.instr_retired / 271,
        life_cpu.cpi(),
        life_steady0.iter().filter(|&&b| b).count()
    );

    // 5. Flash & execute REAL `bouncing_cube` ROM on the same schematic!
    let (bc_imem, bc_dmem) = load_firmware_rom("bouncing_cube")?;
    flash_program(&mut schem, &bc_imem, &bc_dmem);
    let mut bc_cpu = TeapotCpu::new();
    bc_cpu.load_imem(&read_imem(&schem, SCHEM_IMEM_WORDS));
    bc_cpu.load_dmem(&read_dmem(&schem, SCHEM_DMEM_WORDS));
    bc_cpu.run_until_frame(1, 500_000);
    let bc_frame0 = bc_cpu.front_buf.clone();
    bc_cpu.run_until_frame(65, 5_000_000);
    assert_eq!(bc_frame0, bc_cpu.front_buf, "bouncing_cube 64-frame periodicity mismatch");
    println!(
        "[FW]    bouncing_cube.bin: PASS (65 frames, ~{} instr/frame, CPI={:.2}, 64-frame exact loop, frame0={} lit px)",
        bc_cpu.instr_retired / 65,
        bc_cpu.cpi(),
        bc_frame0.iter().filter(|&&b| b).count()
    );

    // 6. Flash REAL Round-3 hidden-line `teapot` ROM onto the SAME schematic, execute rotating
    //    Utah Teapot frames, render iconic 3/4 view (frame 3) onto the 128x128 copper-bulb wall,
    //    and export `riscv_teapot_flashed_teapot.schem` for 3D Minecraft showcase rendering!
    let (tp_imem, tp_dmem) = load_firmware_rom("teapot")?;
    flash_program(&mut schem, &tp_imem, &tp_dmem);
    let mut tp_cpu = TeapotCpu::new();
    tp_cpu.load_imem(&read_imem(&schem, SCHEM_IMEM_WORDS));
    tp_cpu.load_dmem(&read_dmem(&schem, SCHEM_DMEM_WORDS));
    tp_cpu.run_until_frame(4, 2_000_000);
    let showcase_front = tp_cpu.front_buf.clone();
    tp_cpu.run_until_frame(5, 2_000_000);
    let showcase_back = tp_cpu.front_buf.clone();

    write_framebuffer(&mut schem, &showcase_front, &showcase_back);
    let flashed_path = synth_dir.join("riscv_teapot_flashed_teapot.schem");
    let flashed_bytes = export_schem(&schem, &flashed_path)?;
    let reloaded = load_schem(&flashed_path)?;
    assert_eq!(read_imem(&reloaded, tp_imem.len()), tp_imem);
    assert_eq!(read_dmem(&reloaded, tp_dmem.len()), tp_dmem);
    assert_eq!(read_framebuffer(&reloaded), showcase_front);
    println!(
        "[FW]    teapot.bin:        PASS (~{} instr/frame, CPI={:.2}, hidden-line frame3={} / {} lit px) -> {} ({} KB)",
        tp_cpu.instr_retired / 5,
        tp_cpu.cpi(),
        showcase_front.iter().filter(|&&b| b).count(),
        FB_WIDTH * FB_HEIGHT,
        flashed_path.display(),
        flashed_bytes / 1024
    );

    // 7. Verify physical 1x1 waxed_copper_bulb display wall in mc-tick + mc-tick-jit on teapot pixels!
    let _bit_cell = build_copper_bulb_bit_cell(true);
    let mut disp_sim = build_testable_display_patch(32, 32)?;
    let tg = TickGraph::compile(&disp_sim).map_err(|e| format!("mc-tick-jit compile: {e:?}"))?;
    let t_sim = Instant::now();
    let mut pulsed = 0usize;
    for py in 0..32i32 {
        for px in 0..32i32 {
            let sx = (px + 48) as usize;
            let sy = (py + 48) as usize;
            if showcase_front[sy * FB_WIDTH + sx] {
                pulse_display_patch_pixel(&mut disp_sim, 32, px, py);
                pulsed += 1;
            }
        }
    }
    let sim_ms = t_sim.elapsed().as_secs_f64() * 1000.0;
    for py in 0..32i32 {
        for px in 0..32i32 {
            let sx = (px + 48) as usize;
            let sy = (py + 48) as usize;
            assert_eq!(
                read_display_patch_pixel(&disp_sim, 32, px, py),
                showcase_front[sy * FB_WIDTH + sx],
                "pixel crosstalk at ({px},{py})!"
            );
        }
    }
    println!(
        "[SIM]   mc-tick 32x32 1x1-pitch Utah Teapot crop ({} lit px) verified: 0 crosstalk ({:.2}ms), mc-tick-jit total_gates={}",
        pulsed,
        sim_ms,
        tg.stats().total_gates
    );

    // 8. Build, verify in pure mc-tick + mc-tick-jit, and export `riscv_teapot_live_core.schem`!
    let t_live = Instant::now();
    let live_schem = build_live_redstone_core(&live_core_demo_program_a());
    let live_support = check_schematic_support_validity(&live_schem);
    assert!(
        live_support.is_empty(),
        "live core has {} floating redstone components!",
        live_support.len()
    );
    let live_dims = live_schem.get_dimensions();
    let live_blocks = live_schem
        .iter_blocks()
        .filter(|(_, bs)| bs.name != "minecraft:air")
        .count();
    let live_path = synth_dir.join("riscv_teapot_live_core.schem");
    let live_bytes = export_schem(&live_schem, &live_path)?;
    let mut live_sim = load_schematic_into_mc_tick(&live_schem, 80)?;
    let live_tg =
        TickGraph::compile(&live_sim).map_err(|e| format!("live core mc-tick-jit: {e:?}"))?;
    live_sim.use_block(Pos::new(LIVE_RUN_LEVER.0, LIVE_RUN_LEVER.1, LIVE_RUN_LEVER.2));
    live_sim.run(750);
    assert!(read_live_halt_lamp(&live_sim));
    assert_eq!(read_live_reg_x1(&live_sim), 0b1111);
    assert_eq!(
        read_live_display_from_mc_tick(&live_sim),
        [
            [true, false, false, false],
            [false, true, false, false],
            [false, false, true, false],
            [false, false, false, true],
        ]
    );
    println!(
        "[LIVE]  Built {} ({} KB) in {:.1}ms: dims={}x{}x{}, non_air_blocks={}, 0 support DRC, mc-tick-jit total_gates={}, pure mc-tick Program A PASS (HALT=1, x1=0b1111, main diagonal lit!)",
        live_path.display(),
        live_bytes / 1024,
        t_live.elapsed().as_secs_f64() * 1000.0,
        live_dims.0,
        live_dims.1,
        live_dims.2,
        live_blocks,
        live_tg.stats().total_gates,
    );
    Ok(())
}
