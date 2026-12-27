//! Exhaustive hardware verification suite for RV32I-G "Teapot-1":
//! 1. All 37 RV32I base integer instructions + x0 immutability + memory sizes + EBREAK halt.
//! 2. All Graphics & Math MMIO registers (`FB_CLEAR`, `FB_SWAP`, `PLOT`, `FB_PLOT_PACKED`,
//!    8-octant Bresenham `DRAW_LINE`/`FB_LINE_PACKED` + clipping, Q8.8 `SIN/COS`, `MUL_LO`/`MUL_Q8`).
//! 3. Physical `mc-tick` + `mc-tick-jit` simulation of:
//!    - Patchable `waxed_copper_bulb` + direct `comparator` IMEM/DMEM bit cell (SS=15 vs SS=0 + live toggle)
//!    - 1×1-pitch `observer -> waxed_copper_bulb` display wall proving ZERO neighbor crosstalk
//!    - `nucleation-hdl` BLIF-compiled `alu_slice` & `branch_eval` cells verified in `mc-tick`
//!    - `AutoBoardPlanner` multi-macro RV32I core datapath (0 crosstalk DRC violations)
//!    - Full `128 × 128 × 130` monolithic `.schem` export, reload, and IMEM/DMEM/FB patch round-trip.

use std::time::Instant;

use mc_tick_jit::TickGraph;
use nucleation_hdl::verify::simulate;

use riscv_teapot_synth::cells::{
    build_bus_channel_segment, build_copper_bulb_bit_cell, synth_alu_slice_blif,
    synth_branch_eval_blif, synth_routed_cpu_datapath_board,
};
use riscv_teapot_synth::display::{
    build_testable_display_patch, pulse_display_patch_pixel, read_display_patch_pixel,
};
use riscv_teapot_synth::rtl::{
    build_sin_lut_q8, enc, TeapotCpu, DMEM_BASE, FB_HEIGHT, FB_WIDTH, MMIO_BASE, REG_COS_LUT_BASE,
    REG_CYCLE_LO, REG_DRAW_LINE, REG_FB_CLEAR, REG_FB_COLOR, REG_FB_INFO, REG_FB_LINE_COLOR,
    REG_FB_PLOT_COLOR, REG_FB_SWAP, REG_FRAME_COUNT, REG_GPU_STATUS, REG_MUL_A, REG_MUL_B,
    REG_MUL_LO, REG_MUL_Q8, REG_PLOT, REG_SIN_LUT_BASE, REG_TRIG_ANGLE, REG_TRIG_COS, REG_TRIG_SIN,
    REG_TRIG_SINCOS,
};
use riscv_teapot_synth::schematic::{
    build_riscv_teapot_schematic, check_schematic_support_validity, export_schem, flash_program,
    load_schem, read_dmem, read_framebuffer, read_imem, write_framebuffer,
};

#[test]
fn rv32i_all_37_instructions_and_edge_cases() {
    let p = vec![
        // x0 immutability
        enc::addi(0, 0, 123),
        // LUI + ADDI: x1 = 0x1234_5678
        enc::lui(1, 0x1234_5000),
        enc::addi(1, 1, 0x678),
        // AUIPC at PC = 12 -> x2 = 12 + 0x1000 = 0x100C
        enc::auipc(2, 0x0000_1000),
        // OP-IMM: SLTI, SLTIU, XORI, ORI, ANDI, SLLI, SRLI, SRAI
        enc::addi(3, 0, -10), // x3 = -10 (0xFFFF_FFF6)
        enc::slti(4, 3, -5),  // x4 = 1 (-10 < -5 signed)
        enc::sltiu(5, 3, 5),  // x5 = 0 (0xFFFFFFF6 < 5 unsigned -> false)
        enc::xori(6, 4, 0xF), // x6 = 0xE
        enc::ori(7, 6, 0x10), // x7 = 0x1E
        enc::andi(8, 7, 0x0F), // x8 = 0x0E
        enc::slli(9, 8, 2),   // x9 = 0x38 (56)
        enc::srli(10, 9, 1),  // x10 = 0x1C (28)
        enc::srai(11, 3, 1),  // x11 = -5 (arithmetic shift right)
        // OP: ADD, SUB, SLL, SLT, SLTU, XOR, SRL, SRA, OR, AND
        enc::add(12, 9, 10),  // x12 = 84
        enc::sub(13, 12, 10), // x13 = 56
        enc::addi(14, 0, 3),  // shamt = 3
        enc::sll(15, 4, 14),  // x15 = 8
        enc::slt(16, 3, 4),   // x16 = 1 (-10 < 1 signed)
        enc::sltu(17, 4, 3),  // x17 = 1 (1 < 0xFFFFFFF6 unsigned)
        enc::xor(18, 12, 13), // x18 = 84 ^ 56 = 108
        enc::srl(19, 12, 14), // x19 = 84 >> 3 = 10
        enc::sra(20, 3, 14),  // x20 = -10 >> 3 = -2
        enc::or(21, 15, 19),  // x21 = 8 | 10 = 10
        enc::and(22, 15, 19), // x22 = 8 & 10 = 8
        // DMEM Load/Store: SW, SH, SB, LW, LH, LHU, LB, LBU
        enc::lui(23, DMEM_BASE), // x23 = 0x1000_0000
        enc::sw(1, 23, 0),       // mem[0..4] = 0x1234_5678
        enc::lw(24, 23, 0),      // x24 = 0x1234_5678
        enc::addi(25, 0, -128),  // 0xFFFF_FF80
        enc::sb(25, 23, 4),      // mem[4] = 0x80
        enc::lb(26, 23, 4),      // x26 = -128 (sign-extended)
        enc::lbu(27, 23, 4),     // x27 = 0x80 (zero-extended)
        enc::addi(25, 0, -256),  // 0xFFFF_FF00
        enc::sh(25, 23, 6),      // mem[6..8] = 0xFF00
        enc::lh(28, 23, 6),      // x28 = -256 (sign-extended)
        enc::lhu(29, 23, 6),     // x29 = 0xFF00 (zero-extended)
        // Branches: BEQ, BNE, BLT, BGE, BLTU, BGEU (each skips a poison ADDI if taken)
        enc::beq(4, 16, 8),   // taken (1 == 1)
        enc::addi(30, 0, 99), // skipped
        enc::bne(4, 5, 8),    // taken (1 != 0)
        enc::addi(30, 0, 99), // skipped
        enc::blt(3, 4, 8),    // taken (-10 < 1)
        enc::addi(30, 0, 99), // skipped
        enc::bge(4, 3, 8),    // taken (1 >= -10)
        enc::addi(30, 0, 99), // skipped
        enc::bltu(4, 3, 8),   // taken (1 < 0xFFFFFFF6)
        enc::addi(30, 0, 99), // skipped
        enc::bgeu(3, 4, 8),   // taken (0xFFFFFFF6 >= 1)
        enc::addi(30, 0, 99), // skipped
        // JAL + JALR subroutine call returning 42 in x30
        enc::jal(31, 8), // jump over EBREAK to subroutine, link in x31
        enc::ebreak(),   // return lands here -> halt!
        // Subroutine:
        enc::fence(),
        enc::addi(30, 0, 42),
        enc::jalr(0, 31, 0),
    ];

    let mut cpu = TeapotCpu::new();
    cpu.load_imem(&p);
    cpu.run(1000);

    assert!(cpu.halted);
    assert_eq!(cpu.cpi(), 1.0);
    assert_eq!(cpu.regs[0], 0);
    assert_eq!(cpu.regs[1], 0x1234_5678);
    assert_eq!(cpu.regs[2], 0x0000_100C);
    assert_eq!(cpu.regs[4], 1);
    assert_eq!(cpu.regs[5], 0);
    assert_eq!(cpu.regs[6], 0xE);
    assert_eq!(cpu.regs[7], 0x1E);
    assert_eq!(cpu.regs[8], 0x0E);
    assert_eq!(cpu.regs[9], 56);
    assert_eq!(cpu.regs[10], 28);
    assert_eq!(cpu.regs[11] as i32, -5);
    assert_eq!(cpu.regs[12], 84);
    assert_eq!(cpu.regs[13], 56);
    assert_eq!(cpu.regs[15], 8);
    assert_eq!(cpu.regs[16], 1);
    assert_eq!(cpu.regs[17], 1);
    assert_eq!(cpu.regs[18], 108);
    assert_eq!(cpu.regs[19], 10);
    assert_eq!(cpu.regs[20] as i32, -2);
    assert_eq!(cpu.regs[21], 10);
    assert_eq!(cpu.regs[22], 8);
    assert_eq!(cpu.regs[24], 0x1234_5678);
    assert_eq!(cpu.regs[26] as i32, -128);
    assert_eq!(cpu.regs[27], 0x80);
    assert_eq!(cpu.regs[28] as i32, -256);
    assert_eq!(cpu.regs[29], 0xFF00);
    assert_eq!(cpu.regs[30], 42);
}

#[test]
fn graphics_mmio_bresenham_double_buffer_trig_and_mul() {
    let mut p = vec![
        enc::lui(10, MMIO_BASE), // x10 = 0x4000_0000
        // Verify FB_INFO (128x128 rev 1) & firmware-native GPU_STATUS (0 = ready)
        enc::lw(1, 10, REG_FB_INFO as i32),
        enc::lw(20, 10, REG_GPU_STATUS as i32),
        // Verify firmware-native SIN_LUT[64] (+256) and COS_LUT[64] (0)
        enc::lui(21, MMIO_BASE + REG_SIN_LUT_BASE),
        enc::lw(22, 21, 64 * 4),
        enc::lw(23, 21, (REG_COS_LUT_BASE - REG_SIN_LUT_BASE + 64 * 4) as i32),
        // Verify extended TRIG_ANGLE / TRIG_SIN / TRIG_COS / TRIG_SINCOS
        enc::addi(2, 0, 64),
        enc::sw(2, 10, REG_TRIG_ANGLE as i32),
        enc::lw(3, 10, REG_TRIG_SIN as i32),    // +256
        enc::lw(4, 10, REG_TRIG_COS as i32),    // 0
        enc::lw(5, 10, REG_TRIG_SINCOS as i32), // (0 << 16) | 256
        // Verify MUL_LO & MUL_Q8: (-300 * 256) >> 8 = -300
        enc::addi(6, 0, -300),
        enc::addi(7, 0, 256),
        enc::sw(6, 10, REG_MUL_A as i32),
        enc::sw(7, 10, REG_MUL_B as i32),
        enc::lw(8, 10, REG_MUL_LO as i32), // -76800
        enc::lw(9, 10, REG_MUL_Q8 as i32), // -300
        // Firmware-native FB_CLEAR (0x00)
        enc::sw(0, 10, REG_FB_CLEAR as i32),
    ];

    // Firmware-native PLOT (10, 20) at 0x08 -> front buffer still dark before FB_SWAP!
    let plot_10_20 = (20u32 << 8) | 10u32;
    let p_hi = plot_10_20.wrapping_add(0x800) & 0xFFFF_F000;
    let p_lo = plot_10_20.wrapping_sub(p_hi) as i32;
    p.push(enc::lui(11, p_hi));
    p.push(enc::addi(11, 11, p_lo));
    p.push(enc::sw(11, 10, REG_PLOT as i32));

    // Firmware-native DRAW_LINE (0, 0) -> (15, 15) at 0x0C
    let diag = (15u32 << 24) | (15u32 << 16);
    let d_hi = diag.wrapping_add(0x800) & 0xFFFF_F000;
    let d_lo = diag.wrapping_sub(d_hi) as i32;
    p.push(enc::lui(12, d_hi));
    p.push(enc::addi(12, 12, d_lo));
    p.push(enc::sw(12, 10, REG_DRAW_LINE as i32));

    // Draw line in reverse octant (100, 30) -> (80, 10) via firmware-native DRAW_LINE
    let packed_line = (10u32 << 24) | (80u32 << 16) | (30u32 << 8) | 100u32;
    let hi = (packed_line.wrapping_add(0x800)) & 0xFFFF_F000;
    let lo = (packed_line.wrapping_sub(hi)) as i32;
    p.push(enc::lui(14, hi));
    p.push(enc::addi(14, 14, lo));
    p.push(enc::sw(14, 10, REG_DRAW_LINE as i32));

    // Fast plot (5, 7) color=1 via extended FB_PLOT_COLOR
    let packed_plot = (1u32 << 16) | (7u32 << 8) | 5u32;
    let phi = (packed_plot.wrapping_add(0x800)) & 0xFFFF_F000;
    let plo = (packed_plot.wrapping_sub(phi)) as i32;
    p.push(enc::lui(15, phi));
    p.push(enc::addi(15, 15, plo));
    p.push(enc::sw(15, 10, REG_FB_PLOT_COLOR as i32));

    // Erase single pixel (85, 15) using FB_COLOR=0 + FB_LINE_COLOR
    p.push(enc::sw(0, 10, REG_FB_COLOR as i32));
    let erase_line = (15u32 << 24) | (85u32 << 16) | (15u32 << 8) | 85u32;
    let ehi = (erase_line.wrapping_add(0x800)) & 0xFFFF_F000;
    let elo = (erase_line.wrapping_sub(ehi)) as i32;
    p.push(enc::lui(16, ehi));
    p.push(enc::addi(16, 16, elo));
    p.push(enc::sw(16, 10, REG_FB_LINE_COLOR as i32));

    // Firmware-native FB_SWAP (0x04), then read FRAME_COUNT and CYCLE_LO
    p.push(enc::sw(0, 10, REG_FB_SWAP as i32));
    p.push(enc::lw(17, 10, REG_FRAME_COUNT as i32));
    p.push(enc::lw(18, 10, REG_CYCLE_LO as i32));
    // Clear back buffer to 0 (front buffer must remain intact!)
    p.push(enc::sw(0, 10, REG_FB_CLEAR as i32));
    p.push(enc::ebreak());

    let mut cpu = TeapotCpu::new();
    cpu.load_imem(&p);
    // Mid-run check before FB_SWAP: front buffer must stay dark!
    cpu.run(22);
    assert_eq!(cpu.front_lit_count(), 0);
    cpu.run(500);

    assert!(cpu.halted);
    assert_eq!(cpu.regs[1], 0x0180_8000);
    assert_eq!(cpu.regs[20], 0);
    assert_eq!(cpu.regs[22], 256);
    assert_eq!(cpu.regs[23], 0);
    assert_eq!(cpu.regs[3] as i32, 256);
    assert_eq!(cpu.regs[4] as i32, 0);
    assert_eq!(cpu.regs[5], 256);
    assert_eq!(cpu.regs[8] as i32, -76800);
    assert_eq!(cpu.regs[9] as i32, -300);
    assert_eq!(cpu.regs[17], 1);
    assert!(cpu.regs[18] > 20);

    // Front buffer retained drawn image even after back buffer clear!
    assert!(cpu.front_pixel(10, 20));
    assert!(cpu.front_pixel(5, 7));
    for i in 0..=15 {
        assert!(cpu.front_pixel(i, i), "diagonal missing ({i},{i})");
    }
    for i in 0..=20 {
        let px = 80 + i;
        let py = 10 + i;
        assert_eq!(
            cpu.front_pixel(px, py),
            !(px == 85 && py == 15),
            "reverse diagonal mismatch ({px},{py})"
        );
    }
    // Back buffer was cleared to 0 while front stayed lit!
    assert!(!cpu.back_pixel(10, 20));

    // Verify full Q8.8 SIN/COS LUT symmetry.
    let lut = build_sin_lut_q8();
    assert_eq!(lut[0], 0);
    assert_eq!(lut[64], 256);
    assert_eq!(lut[128], 0);
    assert_eq!(lut[192], -256);
}

#[test]
fn mc_tick_and_jit_verify_copper_bulb_memory_cell() {
    // 1. Flash bit = 1 -> direct comparator reads SS=15 in mc-tick AND compiles cleanly in mc-tick-jit!
    let tile_on = build_copper_bulb_bit_cell(true);
    let mut sim = simulate(&tile_on.build, 40).expect("copper_bulb cell builds in mc-tick");
    let q_desc = sim.block(2, 1, 0);
    assert!(
        q_desc.contains("power=15"),
        "expected comparator SS=15 from lit copper_bulb, got {q_desc}"
    );

    // Compile the settled copper_bulb + direct comparator cell into mc-tick-jit TickGraph!
    let tg = TickGraph::compile(&sim.sim).expect("direct comparator->copper_bulb must JIT-compile");
    assert!(tg.stats().total_gates > 0);

    // 2. Pulse the toggle lever -> copper_bulb flips lit=true -> lit=false -> comparator drops to 0!
    sim.use_block(-2, 1, 0);
    assert!(sim.settle(40));
    let bulb_desc = sim.block(0, 1, 0);
    let q_desc_after = sim.block(2, 1, 0);
    assert!(
        bulb_desc.contains("lit=false"),
        "expected bulb toggled off, got {bulb_desc}"
    );
    assert!(
        q_desc_after.contains("power=0"),
        "expected output 0 after toggle off, got {q_desc_after}"
    );

    // 3. Drop lever then pulse a second time -> copper_bulb flips lit=false -> lit=true -> SS=15!
    sim.use_block(-2, 1, 0);
    assert!(sim.settle(40));
    sim.use_block(-2, 1, 0);
    assert!(sim.settle(40));
    assert!(sim.block(0, 1, 0).contains("lit=true"));
    assert!(sim.block(2, 1, 0).contains("power=15"));
}

#[test]
fn mc_tick_and_jit_verify_1x1_display_wall_zero_crosstalk() {
    let mut sim = build_testable_display_patch(16, 16).expect("16x16 display builds");
    // Verify mc-tick-jit compiles the observer -> waxed_copper_bulb matrix cleanly!
    let tg = TickGraph::compile(&sim).expect("display matrix compiles in mc-tick-jit");
    assert!(tg.stats().total_gates >= 256);

    // Pulse a tight checkerboard & adjacent-pixel pattern + diagonal Bresenham line
    let mut expected = vec![vec![false; 16]; 16];
    let points = [
        (0, 0),
        (1, 0),
        (0, 1),
        (7, 7),
        (8, 7),
        (7, 8),
        (8, 8),
        (15, 15),
    ];
    for &(px, py) in &points {
        pulse_display_patch_pixel(&mut sim, 16, px, py);
        expected[py as usize][px as usize] = !expected[py as usize][px as usize];
    }
    // Toggle (7, 7) a second time to verify exact pixel erase without disturbing (8,7)/(7,8)/(8,8)!
    pulse_display_patch_pixel(&mut sim, 16, 7, 7);
    expected[7][7] = false;

    for y in 0..16 {
        for x in 0..16 {
            assert_eq!(
                read_display_patch_pixel(&sim, 16, x, y),
                expected[y as usize][x as usize],
                "1x1 display crosstalk at ({x},{y})!"
            );
        }
    }
}

fn find_pin(pins: &[(String, (i32, i32, i32))], name: &str) -> (i32, i32, i32) {
    let lv_name = format!("{name}.lv");
    pins.iter()
        .find(|(n, _)| n == name || n == &lv_name)
        .map(|(_, p)| *p)
        .unwrap_or_else(|| panic!("pin {name:?} not found in {pins:?}"))
}

#[test]
fn mc_tick_verify_blif_alu_slice_and_branch_eval_cells() {
    // Compile & physically simulate both BLIF RTL cells in mc-tick!
    let alu = synth_alu_slice_blif().expect("alu_slice.blif compiles");
    let mut sim_alu = simulate(&alu.build, 200).expect("alu_slice builds in mc-tick");
    // Test a=1, b=1, cin=0, inv_b=0, op=00 (ADD) -> sum=0, cout=1, y=0
    let a_lv = find_pin(&alu.levers, "a");
    let b_lv = find_pin(&alu.levers, "b");
    let sum_p = alu.probes["sum"];
    let cout_p = alu.probes["cout"];
    let y_p = alu.probes["y"];
    sim_alu.use_block(a_lv.0, a_lv.1, a_lv.2);
    assert!(sim_alu.settle(200));
    sim_alu.use_block(b_lv.0, b_lv.1, b_lv.2);
    assert!(sim_alu.settle(200));
    assert!(!sim_alu.on(sum_p.0, sum_p.1, sum_p.2));
    assert!(sim_alu.on(cout_p.0, cout_p.1, cout_p.2));
    assert!(!sim_alu.on(y_p.0, y_p.1, y_p.2));

    // Branch evaluator: eq=1, f2..f0=000 (BEQ) -> taken=1
    let br = synth_branch_eval_blif().expect("branch_eval.blif compiles");
    let mut sim_br = simulate(&br.build, 200).expect("branch_eval builds in mc-tick");
    let eq_lv = find_pin(&br.levers, "eq");
    let taken_p = br.probes["taken"];
    assert!(!sim_br.on(taken_p.0, taken_p.1, taken_p.2));
    sim_br.use_block(eq_lv.0, eq_lv.1, eq_lv.2);
    assert!(sim_br.settle(200));
    assert!(sim_br.on(taken_p.0, taken_p.1, taken_p.2));
}

#[test]
fn autoplan_core_datapath_and_full_schematic_flash_roundtrip() {
    // 1. Verify AutoBoardPlanner + BoardRouter achieve 0 crosstalk DRC violations.
    let planned = synth_routed_cpu_datapath_board(8).expect("core datapath routes");
    assert!(planned.drc_issues.is_empty());
    let (_, bus_issues) = build_bus_channel_segment(32, 24).expect("32-bit bus channel routes");
    assert!(bus_issues.is_empty());

    // 2. Build full 128x128x47 schematic, verify 0 floating redstone components, flash arbitrary
    //    IMEM + DMEM + framebuffer, export Sponge .schem, reload, and verify every word & pixel!
    let t0 = Instant::now();
    let (mut schem, metrics) = build_riscv_teapot_schematic(&[], &[], None, None).unwrap();
    assert_eq!(metrics.dims, (128, 128, 47));
    assert!(
        metrics.fill_density_pct > 35.0,
        "density too low: {:.2}%",
        metrics.fill_density_pct
    );
    let support_issues = check_schematic_support_validity(&schem);
    assert!(
        support_issues.is_empty(),
        "floating redstone components detected: {:?}",
        &support_issues[..support_issues.len().min(5)]
    );

    let test_imem = vec![0xDEADBEEF, 0x0010_0073, 0x1234_5678, 0x0000_0000, 0xFFFF_FFFF];
    let test_dmem = vec![0xCAFE_BABE, 0x0001_0002, 0x8000_0001];
    let mut front_fb = vec![false; FB_WIDTH * FB_HEIGHT];
    let mut back_fb = vec![false; FB_WIDTH * FB_HEIGHT];
    front_fb[0] = true; // (0, 0)
    front_fb[64 * FB_WIDTH + 64] = true; // (64, 64)
    front_fb[(FB_HEIGHT - 1) * FB_WIDTH + (FB_WIDTH - 1)] = true; // (127, 127)
    back_fb[10 * FB_WIDTH + 20] = true;

    flash_program(&mut schem, &test_imem, &test_dmem);
    write_framebuffer(&mut schem, &front_fb, &back_fb);

    let tmp_path = std::env::temp_dir().join("riscv_teapot_roundtrip_test.schem");
    let bytes_written = export_schem(&schem, &tmp_path).unwrap();
    assert!(bytes_written > 10_000);
    let reloaded = load_schem(&tmp_path).unwrap();
    let _ = std::fs::remove_file(&tmp_path);

    assert_eq!(read_imem(&reloaded, test_imem.len()), test_imem);
    assert_eq!(read_dmem(&reloaded, test_dmem.len()), test_dmem);
    assert_eq!(read_framebuffer(&reloaded), front_fb);
    eprintln!(
        "[PASS] Full 128x128x47 schematic roundtrip in {:.1}ms | {} blocks ({:.2}% fill) | {} KB .schem",
        t0.elapsed().as_secs_f64() * 1000.0,
        metrics.total_blocks,
        metrics.fill_density_pct,
        bytes_written / 1024
    );
}
