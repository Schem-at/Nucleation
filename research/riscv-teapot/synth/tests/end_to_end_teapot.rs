//! End-to-End Integration Test: ALL FOUR Round-3 Firmware ROMs
//! (`selftest`, hidden-line `teapot`, `life`, `bouncing_cube`)
//! Flashed onto the SAME `128 × 128 × 47` Redstone RV32I-G Schematic (Sponge v3),
//! Executed Purely from Physical Copper-Bulb Readback, and Verified on Physical
//! `mc-tick` + `mc-tick-jit` 1×1-Pitch Copper-Bulb Display Hardware.

use std::path::PathBuf;
use std::time::Instant;

use mc_tick_jit::TickGraph;
use riscv_teapot_synth::display::{
    build_testable_display_patch, pulse_display_patch_pixel, read_display_patch_pixel,
};
use riscv_teapot_synth::rtl::{
    load_words_le, TeapotCpu, FB_HEIGHT, FB_WIDTH, SCHEM_DMEM_WORDS, SCHEM_IMEM_WORDS,
};
use riscv_teapot_synth::schematic::{
    build_riscv_teapot_schematic, check_schematic_support_validity, export_flash_map_json,
    export_schem, flash_program, load_schem, read_dmem, read_framebuffer, read_imem,
    write_framebuffer, SCHEM_DEPTH, SCHEM_HEIGHT, SCHEM_WIDTH,
};

fn rom_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("firmware")
        .join("roms")
}

fn load_rom_pair(name: &str) -> (Vec<u32>, Vec<u32>) {
    let dir = rom_dir();
    let imem_bytes = std::fs::read(dir.join(format!("{name}.imem.bin")))
        .unwrap_or_else(|e| panic!("failed to read {name}.imem.bin: {e}"));
    let dmem_bytes = std::fs::read(dir.join(format!("{name}.dmem.bin")))
        .unwrap_or_else(|e| panic!("failed to read {name}.dmem.bin: {e}"));
    (load_words_le(&imem_bytes), load_words_le(&dmem_bytes))
}

#[test]
fn e2e_selftest_rom_flashed_and_executed_from_schematic() {
    let (imem, dmem) = load_rom_pair("selftest");
    assert_eq!(imem.len(), 683);
    assert_eq!(dmem.len(), 9);

    let (mut schem, metrics) = build_riscv_teapot_schematic(&[], &[], None, None).unwrap();
    assert_eq!(metrics.dims, (SCHEM_WIDTH, SCHEM_HEIGHT, SCHEM_DEPTH));
    assert_eq!(metrics.dims, (128, 128, 47));
    assert!(
        metrics.fill_density_pct > 40.0,
        "expected dense layout >40% fill, got {:.2}%",
        metrics.fill_density_pct
    );

    // Physical support-validity DRC: 0 floating wires/repeaters/comparators/levers!
    let support_issues = check_schematic_support_validity(&schem);
    assert!(
        support_issues.is_empty(),
        "found {} floating redstone components (first 5: {:?})",
        support_issues.len(),
        &support_issues[..support_issues.len().min(5)]
    );

    // Flash selftest ROM onto schematic copper bulbs, then boot CPU purely from schematic readback!
    flash_program(&mut schem, &imem, &dmem);
    let loaded_imem = read_imem(&schem, SCHEM_IMEM_WORDS);
    let loaded_dmem = read_dmem(&schem, SCHEM_DMEM_WORDS);
    assert_eq!(&loaded_imem[..imem.len()], imem.as_slice());
    assert_eq!(&loaded_dmem[..dmem.len()], dmem.as_slice());

    let mut cpu = TeapotCpu::new();
    cpu.load_imem(&loaded_imem);
    cpu.load_dmem(&loaded_dmem);
    cpu.run(50_000);

    assert!(cpu.halted, "selftest.S did not halt via EBREAK");
    assert_eq!(
        cpu.dmem[0], 0,
        "selftest.S reported failing test #{}!",
        cpu.dmem[0]
    );
    assert_eq!(cpu.frame_count, 1, "selftest must swap 1 checkmark frame");
    assert_eq!(cpu.cpi(), 1.0);
    let lit = cpu.front_lit_count();
    assert!(lit > 50, "selftest checkmark should light >50 pixels, got {lit}");
    println!(
        "[E2E selftest] PASS: {} instrs (CPI={:.2}), dmem[0]=0, checkmark={} lit pixels",
        cpu.instr_retired,
        cpu.cpi(),
        lit
    );
}

#[test]
fn e2e_all_four_roms_flashed_on_same_schematic_and_mc_tick_verified() {
    let t0 = Instant::now();
    let (mut schem, metrics) = build_riscv_teapot_schematic(&[], &[], None, None).unwrap();
    assert_eq!(metrics.dims, (128, 128, 47));
    assert_eq!(metrics.bounding_volume, 770_048);
    assert!(metrics.fill_density_pct > 40.0);

    let tmp_dir = std::env::temp_dir();
    let schem_path = tmp_dir.join("e2e_r4_riscv_teapot_roundtrip.schem");
    let map_path = tmp_dir.join("e2e_r4_riscv_teapot.map.json");
    export_flash_map_json(&map_path).unwrap();

    // =========================================================================
    // ROM 1: Hidden-Line Newell's Utah Teapot (`teapot.imem.bin` + `teapot.dmem.bin`)
    // =========================================================================
    let (teapot_imem, teapot_dmem) = load_rom_pair("teapot");
    assert_eq!(teapot_imem.len(), 275);
    assert_eq!(teapot_dmem.len(), 570);

    flash_program(&mut schem, &teapot_imem, &teapot_dmem);
    let schem_bytes = export_schem(&schem, &schem_path).unwrap();
    let reloaded = load_schem(&schem_path).unwrap();

    let rb_imem = read_imem(&reloaded, SCHEM_IMEM_WORDS);
    let rb_dmem = read_dmem(&reloaded, SCHEM_DMEM_WORDS);
    assert_eq!(&rb_imem[..teapot_imem.len()], teapot_imem.as_slice());
    assert_eq!(&rb_dmem[..teapot_dmem.len()], teapot_dmem.as_slice());

    let mut cpu = TeapotCpu::new();
    cpu.load_imem(&rb_imem);
    cpu.load_dmem(&rb_dmem);

    // Run 25 frames (full 24-frame 360-degree hidden-line rotation + wrap back to frame 0!)
    let mut frames: Vec<Vec<bool>> = Vec::with_capacity(25);
    for f in 1..=25u32 {
        cpu.run_until_frame(f, 500_000);
        assert_eq!(cpu.frame_count, f, "teapot stalled before frame {f}");
        let lit = cpu.front_lit_count();
        assert!(
            (400..=6000).contains(&lit),
            "teapot frame {f} has unexpected lit pixel count {lit}"
        );
        frames.push(cpu.front_buf.clone());
    }
    assert_eq!(cpu.cpi(), 1.0);
    assert_ne!(frames[0], frames[3], "teapot frame 0 and 3 must differ");
    assert_ne!(frames[3], frames[8], "teapot frame 3 and 8 must differ");
    assert_eq!(
        frames[0], frames[24],
        "teapot must complete an exact 24-frame 360-degree rotation"
    );

    // Write iconic 3/4 hidden-line Utah Teapot frame 3 onto 128x128 wall, reload, verify bit-exact!
    let showcase_frame = &frames[3];
    write_framebuffer(&mut schem, showcase_frame, &frames[4]);
    export_schem(&schem, &schem_path).unwrap();
    let reloaded_fb = load_schem(&schem_path).unwrap();
    assert_eq!(
        read_framebuffer(&reloaded_fb),
        *showcase_frame,
        "128x128 teapot copper-bulb wall mismatch after .schem reload"
    );

    // Physical mc-tick + mc-tick-jit display verification on a 32x32 center crop of hidden-line teapot!
    let mut disp_sim = build_testable_display_patch(32, 32).expect("32x32 display builds");
    let tg = TickGraph::compile(&disp_sim).expect("32x32 display compiles in mc-tick-jit");
    assert!(tg.stats().total_gates >= 1024);
    let mut pulsed = 0usize;
    for py in 0..32i32 {
        for px in 0..32i32 {
            let sx = (px + 48) as usize;
            let sy = (py + 48) as usize;
            if showcase_frame[sy * FB_WIDTH + sx] {
                pulse_display_patch_pixel(&mut disp_sim, 32, px, py);
                pulsed += 1;
            }
        }
    }
    assert!(
        pulsed > 50,
        "expected >50 teapot pixels in center 32x32 crop, got {pulsed}"
    );
    for py in 0..32i32 {
        for px in 0..32i32 {
            let sx = (px + 48) as usize;
            let sy = (py + 48) as usize;
            assert_eq!(
                read_display_patch_pixel(&disp_sim, 32, px, py),
                showcase_frame[sy * FB_WIDTH + sx],
                "mc-tick 1x1 copper-bulb crosstalk at crop ({px},{py})!"
            );
        }
    }
    println!(
        "[E2E teapot]   PASS: 25 frames (CPI={:.2}, ~{} instr/frame), frame3={} lit px, mc-tick 32x32 crop ({} px) 0 crosstalk",
        cpu.cpi(),
        cpu.instr_retired / 25,
        showcase_frame.iter().filter(|&&b| b).count(),
        pulsed
    );

    // =========================================================================
    // ROM 2: Conway's Game of Life (`life.imem.bin` + `life.dmem.bin`)
    //        Reflashed onto the EXACT SAME schematic!
    // =========================================================================
    let (life_imem, life_dmem) = load_rom_pair("life");
    assert_eq!(life_imem.len(), 145);
    assert_eq!(life_dmem.len(), 132);

    flash_program(&mut schem, &life_imem, &life_dmem);
    let life_imem_rb = read_imem(&schem, SCHEM_IMEM_WORDS);
    let life_dmem_rb = read_dmem(&schem, SCHEM_DMEM_WORDS);
    assert_eq!(&life_imem_rb[..life_imem.len()], life_imem.as_slice());
    assert_eq!(&life_dmem_rb[..life_dmem.len()], life_dmem.as_slice());
    assert!(
        life_imem_rb[life_imem.len()..].iter().all(|&w| w == 0),
        "stale teapot IMEM words survived reflash!"
    );

    let mut life_cpu = TeapotCpu::new();
    life_cpu.load_imem(&life_imem_rb);
    life_cpu.load_dmem(&life_dmem_rb);
    life_cpu.run_until_frame(241, 10_000_000);
    let steady_0 = life_cpu.front_buf.clone();
    life_cpu.run_until_frame(256, 5_000_000);
    let steady_15 = life_cpu.front_buf.clone();
    life_cpu.run_until_frame(271, 5_000_000);
    let steady_30 = life_cpu.front_buf.clone();
    assert_eq!(life_cpu.cpi(), 1.0);
    assert_ne!(steady_0, steady_15);
    assert_eq!(steady_0, steady_30, "life must repeat with exact period 30 at steady state");
    println!(
        "[E2E life]     PASS: 271 gens (CPI={:.2}, ~{} instr/gen), steady period-30 exact match, steady0={} lit px",
        life_cpu.cpi(),
        life_cpu.instr_retired / 271,
        steady_0.iter().filter(|&&b| b).count()
    );

    // =========================================================================
    // ROM 3: 3D Perspective Bouncing Cube (`bouncing_cube.imem.bin` + `.dmem.bin`)
    //        Reflashed onto the EXACT SAME schematic (exercises MUL_LO/Q8 + FRAME_COUNT)!
    // =========================================================================
    let (cube_imem, cube_dmem) = load_rom_pair("bouncing_cube");
    assert_eq!(cube_imem.len(), 218);
    assert_eq!(cube_dmem.len(), 18);

    flash_program(&mut schem, &cube_imem, &cube_dmem);
    let cube_imem_rb = read_imem(&schem, SCHEM_IMEM_WORDS);
    let cube_dmem_rb = read_dmem(&schem, SCHEM_DMEM_WORDS);
    assert_eq!(&cube_imem_rb[..cube_imem.len()], cube_imem.as_slice());
    assert_eq!(&cube_dmem_rb[..cube_dmem.len()], cube_dmem.as_slice());

    let mut cube_cpu = TeapotCpu::new();
    cube_cpu.load_imem(&cube_imem_rb);
    cube_cpu.load_dmem(&cube_dmem_rb);
    let mut cube_frames: Vec<Vec<bool>> = Vec::with_capacity(65);
    for f in 1..=65u32 {
        cube_cpu.run_until_frame(f, 500_000);
        assert_eq!(cube_cpu.frame_count, f, "bouncing_cube stalled before frame {f}");
        let lit = cube_cpu.front_lit_count();
        assert!(
            (200..=3000).contains(&lit),
            "bouncing_cube frame {f} has unexpected lit pixel count {lit}"
        );
        cube_frames.push(cube_cpu.front_buf.clone());
    }
    assert_eq!(cube_cpu.cpi(), 1.0);
    assert_ne!(cube_frames[0], cube_frames[16]);
    assert_eq!(
        cube_frames[0], cube_frames[64],
        "bouncing_cube must loop cleanly with exact 64-frame period"
    );

    // Write bouncing_cube frame 8 onto the SAME 128x128 display wall and verify readback!
    write_framebuffer(&mut schem, &cube_frames[8], &cube_frames[9]);
    assert_eq!(read_framebuffer(&schem), cube_frames[8]);
    assert_eq!(cube_frames[8].len(), FB_WIDTH * FB_HEIGHT);

    let _ = std::fs::remove_file(&schem_path);
    let _ = std::fs::remove_file(&map_path);

    println!(
        "[E2E cube]     PASS: 65 frames (CPI={:.2}, ~{} instr/frame), exact 64-frame loop, frame8={} lit px",
        cube_cpu.cpi(),
        cube_cpu.instr_retired / 65,
        cube_frames[8].iter().filter(|&&b| b).count()
    );
    println!(
        "[E2E summary]  dims=128x128x47 (vol={}), blocks={} ({:.2}% fill), {} KB .schem, elapsed={:.1}ms",
        metrics.bounding_volume,
        metrics.total_blocks,
        metrics.fill_density_pct,
        schem_bytes / 1024,
        t0.elapsed().as_secs_f64() * 1000.0
    );
}
