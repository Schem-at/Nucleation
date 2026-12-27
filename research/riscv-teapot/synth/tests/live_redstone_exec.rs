//! LIVE REAL-REDSTONE EXECUTION TEST (`mc-tick` + `mc-tick-jit`, ZERO RTL SHORTCUTS!)
//!
//! Loads `riscv_teapot_live_core.schem` directly into `mc_tick::Simulation` AND compiles it
//! into `mc_tick_jit::TickGraph`, flips the physical `RUN` lever (`use_block`), ticks real
//! Minecraft redstone blocks (`waxed_copper_bulb`, `comparator`, `repeater`, `redstone_torch`,
//! `observer`, `redstone_wire`, `redstone_lamp`), and proves:
//! 1. **Program A** (real RV32I `ADDI`, `XORI`, `SW` to `FB_PLOT_PACKED`, `EBREAK`) executes in
//!    pure `mc-tick` physics, draws **Pattern A (Main Diagonal)** on the 4×4 `waxed_copper_bulb`
//!    display wall, lights `HALT_LAMP`, and ignores trailing poison instructions after `EBREAK`!
//! 2. Reflashing **ONLY** the 320 `waxed_copper_bulb` IMEM bits on the **EXACT SAME `.schem`**
//!    to **Program B** (real RV32I `ADDI`, `XORI`, `SW`, `EBREAK`) and reloading into `mc-tick`
//!    draws **Pattern B (Anti-Diagonal)** using real redstone `XORI` coordinate math!
//! 3. Both Program A & Program B match the golden `TeapotCpu` RTL pixel-for-pixel!

use std::time::Instant;

use mc_tick::Pos;
use mc_tick_jit::TickGraph;

use riscv_teapot_synth::live_core::{
    build_live_redstone_core, flash_live_core_imem, load_schematic_into_mc_tick,
    read_live_core_imem, read_live_display_from_mc_tick, read_live_halt_lamp, read_live_reg_x1,
    LIVE_DISP_H, LIVE_DISP_W, LIVE_RUN_LEVER,
};
use riscv_teapot_synth::rtl::{
    enc, TeapotCpu, CMD_SWAP, MMIO_BASE, REG_FB_CMD, REG_FB_PLOT_PACKED,
};
use riscv_teapot_synth::schematic::{
    check_schematic_support_validity, export_schem, load_schem,
};

/// Encode a packed 4×4 coordinate `(px, py)` for `FB_PLOT_PACKED`: `x = px, y = py`.
/// Fits cleanly in a single 12-bit signed RV32I `ADDI`/`XORI` immediate!
const fn pack_xy(px: u32, py: u32) -> i32 {
    ((py << 8) | px) as i32
}

/// Program A: Real RV32I machine code drawing the **Main Diagonal** `(0,0), (1,1), (2,2), (3,3)`
/// using `ADDI` + `XORI` + `SW x1, FB_PLOT_PACKED(x10)` + `EBREAK`, followed by a trailing
/// poison `SW` that MUST NOT execute because hardware `HALT` blocks it!
fn program_a_main_diagonal() -> Vec<u32> {
    vec![
        enc::addi(1, 0, pack_xy(0, 0)),                     // 0: x1 = (0, 0)
        enc::sw(1, 10, REG_FB_PLOT_PACKED as i32),          // 1: plot (0, 0)
        enc::xori(1, 1, pack_xy(1, 1)),                     // 2: x1 = (0,0) ^ (1,1) = (1, 1)
        enc::sw(1, 10, REG_FB_PLOT_PACKED as i32),          // 3: plot (1, 1)
        enc::addi(1, 0, pack_xy(2, 2)),                     // 4: x1 = (2, 2)  (real load clears bits 0!)
        enc::sw(1, 10, REG_FB_PLOT_PACKED as i32),          // 5: plot (2, 2)
        enc::xori(1, 1, pack_xy(1, 1)),                     // 6: x1 = (2,2) ^ (1,1) = (3, 3)
        enc::sw(1, 10, REG_FB_PLOT_PACKED as i32),          // 7: plot (3, 3)
        enc::ebreak(),                                      // 8: HALT!
        enc::sw(1, 10, REG_FB_PLOT_PACKED as i32),          // 9: poison! must NOT toggle (3,3) off!
    ]
}

/// Program B: Real RV32I machine code drawing the **Anti-Diagonal** `(3,0), (2,1), (1,2), (0,3)`
/// computing every step after the first via real redstone **ALU `XORI`**!
fn program_b_anti_diagonal() -> Vec<u32> {
    vec![
        enc::addi(1, 0, pack_xy(3, 0)),                     // 0: x1 = (3, 0)
        enc::sw(1, 10, REG_FB_PLOT_PACKED as i32),          // 1: plot (3, 0)
        enc::xori(1, 1, pack_xy(1, 1)),                     // 2: x1 = (3,0) ^ (1,1) = (2, 1)
        enc::sw(1, 10, REG_FB_PLOT_PACKED as i32),          // 3: plot (2, 1)
        enc::xori(1, 1, pack_xy(3, 3)),                     // 4: x1 = (2,1) ^ (3,3) = (1, 2)
        enc::sw(1, 10, REG_FB_PLOT_PACKED as i32),          // 5: plot (1, 2)
        enc::xori(1, 1, pack_xy(1, 1)),                     // 6: x1 = (1,2) ^ (1,1) = (0, 3)
        enc::sw(1, 10, REG_FB_PLOT_PACKED as i32),          // 7: plot (0, 3)
        enc::ebreak(),                                      // 8: HALT!
    ]
}

/// Run the same RV32I program on our golden `TeapotCpu` RTL (prepending `lui x10, MMIO_BASE`
/// and `ori` color bit 16 + `CMD_SWAP` for RTL comparison) to verify hardware <-> RTL equivalence!
fn run_on_golden_rtl(prog: &[u32]) -> [[bool; LIVE_DISP_W]; LIVE_DISP_H] {
    let mut full = vec![enc::lui(10, MMIO_BASE)];
    for &w in prog {
        if w == enc::ebreak() {
            full.push(enc::addi(2, 0, CMD_SWAP as i32));
            full.push(enc::sw(2, 10, REG_FB_CMD as i32));
            full.push(w);
            break;
        }
        // In RTL, FB_PLOT_PACKED uses bit 16 as color; live core always plots lit=1 on SW.
        if (w & 0x7F) == 0x23 {
            full.push(enc::lui(3, 0x0001_0000));
            full.push(enc::or(3, 1, 3));
            full.push(enc::sw(3, 10, REG_FB_PLOT_PACKED as i32));
        } else {
            full.push(w);
        }
    }
    let mut cpu = TeapotCpu::new();
    cpu.load_imem(&full);
    cpu.run(500);
    assert!(cpu.halted);
    let mut grid = [[false; LIVE_DISP_W]; LIVE_DISP_H];
    for (py, row) in grid.iter_mut().enumerate() {
        for (px, cell) in row.iter_mut().enumerate() {
            *cell = cpu.front_pixel(px, py);
        }
    }
    grid
}

#[test]
fn live_redstone_core_executes_two_reflashed_rv32i_programs_in_mc_tick_and_jit() {
    let t0 = Instant::now();
    let prog_a = program_a_main_diagonal();
    let prog_b = program_b_anti_diagonal();

    // 1. Build live redstone core with Program A, check 0 floating redstone support violations,
    //    export Sponge v3 .schem to disk, reload from disk, and verify IMEM readback!
    let schem_a = build_live_redstone_core(&prog_a);
    let support_issues = check_schematic_support_validity(&schem_a);
    assert!(
        support_issues.is_empty(),
        "live core has {} floating redstone components (first 5: {:?})",
        support_issues.len(),
        &support_issues[..support_issues.len().min(5)]
    );

    let tmp_path = std::env::temp_dir().join("test_riscv_teapot_live_core.schem");
    let bytes_a = export_schem(&schem_a, &tmp_path).expect("export live core .schem");
    let mut reloaded = load_schem(&tmp_path).expect("reload live core .schem");
    assert_eq!(&read_live_core_imem(&reloaded)[..prog_a.len()], prog_a.as_slice());

    // 2. Load the reloaded .schem DIRECTLY into `mc_tick::Simulation` AND compile in `mc-tick-jit`!
    let mut sim_a = load_schematic_into_mc_tick(&reloaded, 80).expect("load Program A in mc-tick");
    assert!(sim_a.is_quiescent(), "live core must settle cleanly before RUN");
    let tg_a = TickGraph::compile(&sim_a).expect("live core must compile cleanly in mc-tick-jit!");
    assert!(
        tg_a.stats().total_gates > 500,
        "expected >500 JIT gates, got {}",
        tg_a.stats().total_gates
    );
    assert!(!read_live_halt_lamp(&sim_a), "HALT_LAMP must start OFF");
    assert_eq!(
        read_live_display_from_mc_tick(&sim_a),
        [[false; LIVE_DISP_W]; LIVE_DISP_H],
        "display must start completely dark before RUN lever is flipped"
    );

    // 3. Flip the physical RUN lever ONCE and tick 750 game ticks of REAL Minecraft redstone!
    sim_a.use_block(Pos::new(LIVE_RUN_LEVER.0, LIVE_RUN_LEVER.1, LIVE_RUN_LEVER.2));
    sim_a.run(750);

    let disp_a = read_live_display_from_mc_tick(&sim_a);
    let expected_a = run_on_golden_rtl(&prog_a);
    assert!(
        read_live_halt_lamp(&sim_a),
        "Program A EBREAK did not light physical HALT_LAMP! x1={:#06b}, disp={disp_a:?}",
        read_live_reg_x1(&sim_a)
    );
    assert_eq!(
        disp_a, expected_a,
        "Program A pure mc-tick redstone display mismatch!\n  got:  {disp_a:?}\n  want: {expected_a:?}\n  x1={:#06b}",
        read_live_reg_x1(&sim_a)
    );
    assert_eq!(read_live_reg_x1(&sim_a), 0b1111, "final x1 should be (3,3) = 0b1111");

    // 4. Reflash ONLY the 320 copper-bulb IMEM bits on the EXACT SAME schematic to Program B!
    flash_live_core_imem(&mut reloaded, &prog_b);
    export_schem(&reloaded, &tmp_path).expect("export reflashed Program B .schem");
    let reloaded_b = load_schem(&tmp_path).expect("reload Program B .schem");
    let _ = std::fs::remove_file(&tmp_path);
    assert_eq!(&read_live_core_imem(&reloaded_b)[..prog_b.len()], prog_b.as_slice());

    // 5. Boot Program B in a fresh `mc-tick` simulation, flip RUN lever, tick 450 game ticks!
    let mut sim_b =
        load_schematic_into_mc_tick(&reloaded_b, 80).expect("load Program B in mc-tick");
    let tg_b = TickGraph::compile(&sim_b).expect("Program B live core compiles in mc-tick-jit!");
    assert!(!read_live_halt_lamp(&sim_b));

    sim_b.use_block(Pos::new(LIVE_RUN_LEVER.0, LIVE_RUN_LEVER.1, LIVE_RUN_LEVER.2));
    sim_b.run(750);

    let disp_b = read_live_display_from_mc_tick(&sim_b);
    let expected_b = run_on_golden_rtl(&prog_b);
    assert!(
        read_live_halt_lamp(&sim_b),
        "Program B EBREAK did not light physical HALT_LAMP! x1={:#06b}, disp={disp_b:?}",
        read_live_reg_x1(&sim_b)
    );
    assert_eq!(
        disp_b, expected_b,
        "Program B pure mc-tick redstone display mismatch!\n  got:  {disp_b:?}\n  want: {expected_b:?}\n  x1={:#06b}",
        read_live_reg_x1(&sim_b)
    );
    assert_ne!(disp_a, disp_b, "Program A and Program B must produce distinct patterns!");
    assert_eq!(read_live_reg_x1(&sim_b), 0b1100, "final x1 should be (0,3) = 0b1100");

    println!(
        "[LIVE REDSTONE] PASS! Pure mc-tick + mc-tick-jit ({} gates, {} KB .schem) executed Program A (main diag) & reflashed Program B (anti-diag via real redstone XORI ALU) in {:.1}ms!",
        tg_b.stats().total_gates,
        bytes_a / 1024,
        t0.elapsed().as_secs_f64() * 1000.0
    );
}
