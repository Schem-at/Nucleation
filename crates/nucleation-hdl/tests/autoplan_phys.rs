//! Physical `mc-tick` and zero-crosstalk DRC verification of [`AutoBoardPlanner`] —
//! 3D multi-candidate macro auto-floorplanning, Left-Edge channel track packing,
//! automatic [`even_odd_bus_cross`] 3D crossing insertion, `WireOr` shared writeback hubs,
//! and `VerticalControl` routing — with ZERO manual coordinates!
#![warn(missing_docs)]

use nucleation_hdl::{
    AutoBoardPlanner, BarrelShifter, Bitwise, BusNetSpec, BusRouteMode, CarryCancelAdder, Clz32,
    MacroSpec, PipelineReg, PlanObjective,
};

/// Build the declarative 5-tile 32-bit datapath stress-test planner (ZERO manual coordinates!):
/// - `adder` (`CarryCancelAdder(32)`, group 0)
/// - `bitwise` (`Bitwise(32)`, group 1)
/// - `shifter` (`BarrelShifter(32)`, group 1)
/// - `clz` (`Clz32::gated()`, group 1)
/// - `reg` (`PipelineReg(32)`, group 2)
///
/// Interconnects:
/// - 3-way 32-bit fanout from `adder.y` -> `bitwise.a`, `shifter.a`, `clz.a` (`DirectChannel`)
/// - 2-way 32-bit shared writeback bus into `reg.d`: `bitwise.y` (`DirectChannel`) + `shifter.y` (`WireOr`)
/// - 32-bit feedback bus `reg.q` -> `adder.b` (`AutoCross`)
/// - 66-block vertical flag drop `adder.cout` (`y = 64`) -> `clz.en` (`y = -2`) (`VerticalControl`)
fn build_stress_planner(objective: PlanObjective) -> AutoBoardPlanner {
    let adder = CarryCancelAdder::new(32).build().unwrap().tile().unwrap();
    let bitwise = Bitwise::new(32).build().unwrap().tile().unwrap();
    let shifter = BarrelShifter::new(32).build().unwrap().tile().unwrap();
    let clz = Clz32::new().with_enable().build().unwrap().tile().unwrap();
    let reg = PipelineReg::new(32).build().unwrap().tile().unwrap();

    let mut planner = AutoBoardPlanner::new(objective);
    planner
        .add_macro(MacroSpec::new("adder", adder).group(0))
        .add_macro(MacroSpec::new("bitwise", bitwise).group(1))
        .add_macro(MacroSpec::new("shifter", shifter).group(1))
        .add_macro(MacroSpec::new("clz", clz).group(1))
        .add_macro(MacroSpec::new("reg", reg).group(2))
        // 3-way 32-bit fanout from CarryCancelAdder.y
        .add_bus(
            BusNetSpec::new("add_to_bit", "adder", "y", "bitwise", "a")
                .weight(4)
                .mode(BusRouteMode::DirectChannel),
        )
        .add_bus(
            BusNetSpec::new("add_to_shf", "adder", "y", "shifter", "a")
                .weight(3)
                .mode(BusRouteMode::DirectChannel),
        )
        .add_bus(
            BusNetSpec::new("add_to_clz", "adder", "y", "clz", "a")
                .weight(3)
                .mode(BusRouteMode::DirectChannel),
        )
        // Shared 32-bit writeback bus into PipelineReg.d via WireOr
        .add_bus(
            BusNetSpec::new("bit_to_wb", "bitwise", "y", "reg", "d")
                .weight(4)
                .mode(BusRouteMode::DirectChannel),
        )
        .add_bus(
            BusNetSpec::new("shf_to_wb", "shifter", "y", "reg", "d")
                .weight(4)
                .mode(BusRouteMode::WireOr),
        )
        // 32-bit feedback bus wrapping back across the datapath with AutoCross
        .add_bus(
            BusNetSpec::new("wb_feedback", "reg", "q", "adder", "b")
                .weight(5)
                .mode(BusRouteMode::AutoCross),
        )
        // 66-block vertical control drop (`adder.cout` at y=64 -> `clz.en` at y=-2)
        .add_bus(
            BusNetSpec::new("cout_en_clz", "adder", "cout", "clz", "en")
                .weight(2)
                .mode(BusRouteMode::VerticalControl),
        );
    planner
}

#[test]
fn autoplan_multi_candidate_search_and_zero_drc() {
    for objective in [
        PlanObjective::Speed,
        PlanObjective::Compact,
        PlanObjective::Balanced,
    ] {
        let planner = build_stress_planner(objective);
        let board = planner
            .solve()
            .unwrap_or_else(|e| panic!("AutoBoardPlanner({objective:?}) failed: {e}"));

        println!("\n=== Objective: {objective:?} ===\n{}", board.report.summary());

        assert!(
            board.candidates_tried >= 3,
            "expected >= 3 candidate topologies evaluated, got {}",
            board.candidates_tried
        );
        assert_eq!(board.placements.len(), 5);
        assert_eq!(board.routed_buses, 7);
        assert_eq!(board.routed_bits, 32 * 6 + 1);
        assert!(board.channels_used >= 1);
        assert!(board.blocks > 0 && board.volume > 0);

        for iss in board.drc_issues.iter().take(20) {
            eprintln!("  [{objective:?}] DRC VIOLATION: {}", iss.message);
        }
        assert!(
            board.drc_issues.is_empty(),
            "AutoBoardPlanner({objective:?}) selected {} with {} crosstalk DRC violations",
            board.selected_topology,
            board.drc_issues.len()
        );

        // Verify ALL 3 candidate topologies achieved 0 DRC violations!
        for c in &board.report.candidates {
            assert!(
                c.valid_drc,
                "candidate {} had {} DRC violations",
                c.topology, c.drc_violations
            );
        }
    }
}

#[cfg(feature = "mc-tick")]
mod physical {
    use super::build_stress_planner;
    use nucleation_hdl::{
        verify::{simulate, Sim},
        AutoBoardPlanner, BarrelShifter, Bitwise, BusNetSpec, BusRouteMode, CarryCancelAdder,
        MacroSpec, PipelineReg, PlanObjective, Tile,
    };

    fn drive_bus(sim: &mut Sim, tile: &Tile, name: &str, value: u64) {
        for (bit, &(x, y, z)) in tile.inputs[name].iter().enumerate() {
            let want = ((value >> bit) & 1) != 0;
            if sim.powered(x, y, z).unwrap() != want {
                sim.use_block(x, y, z);
            }
        }
    }

    fn read_bus_strict(sim: &Sim, tile: &Tile, name: &str) -> u64 {
        let mut got = 0u64;
        for (i, &(x, y, z)) in tile.outputs[name].iter().enumerate() {
            let ss = sim.power(x, y, z);
            assert!(
                matches!(ss, 0 | 14 | 15),
                "port {name}[{i}] at ({x},{y},{z}) had non-digital ss={ss}"
            );
            got |= u64::from(ss > 0) << i;
        }
        got
    }

    fn settle(sim: &mut Sim, tag: &str) {
        assert!(
            sim.settle(600),
            "{tag}: auto-planned board failed to settle within 600 gt"
        );
    }

    fn pulse_clock(sim: &mut Sim, tile: &Tile, clk_port: &str) {
        drive_bus(sim, tile, clk_port, 1);
        settle(sim, "clk_high");
        drive_bus(sim, tile, clk_port, 0);
        settle(sim, "clk_low");
    }

    #[test]
    fn autoplan_5tile_32bit_datapath_physical_e2e() {
        let board = build_stress_planner(PlanObjective::Balanced)
            .solve()
            .expect("solve 5-tile 32-bit stress-test board");
        assert!(board.drc_issues.is_empty(), "expected 0 DRC violations");

        println!(
            "\n[mc-tick E2E] Simulating {} ({} blocks, {} crossings, max_bus_delay={} gt)...",
            board.selected_topology,
            board.blocks,
            board.crossings_inserted,
            board.max_bus_delay_gt
        );

        let tile = &board.tile;
        let mut sim = simulate(&tile.build, 1500).unwrap();
        sim.sim.discard_recording();

        // Phase 1: Initial state — reg.q == 0 (so adder.b == 0 via AutoCross feedback!).
        // Drive adder.a = 0x000F_A55A, cin = 0 -> adder.y = 0x000F_A55A, adder.cout = 0.
        // Because adder.cout == 0 -> VerticalControl spiral_drop_down drives clz.en = 0 -> clz.clz == 0!
        // Enable Bitwise OR with bitwise.b = 0x00F0_0001 -> bitwise.y = 0x00FF_A55B -> WireOr -> reg.d!
        drive_bus(&mut sim, tile, "adder.a", 0x000F_A55A);
        drive_bus(&mut sim, tile, "adder.cin", 0);
        drive_bus(&mut sim, tile, "bitwise.b", 0x00F0_0001);
        drive_bus(&mut sim, tile, "bitwise.and_en", 0);
        drive_bus(&mut sim, tile, "bitwise.or_en", 1);
        drive_bus(&mut sim, tile, "shifter.enable", 0);
        drive_bus(&mut sim, tile, "shifter.shamt", 0);
        drive_bus(&mut sim, tile, "shifter.right", 0);
        drive_bus(&mut sim, tile, "shifter.arith", 0);
        settle(&mut sim, "phase1");

        assert_eq!(read_bus_strict(&sim, tile, "adder.y"), 0x000F_A55A);
        assert_eq!(read_bus_strict(&sim, tile, "adder.cout"), 0);
        assert_eq!(read_bus_strict(&sim, tile, "bitwise.y"), 0x00FF_A55B);
        assert_eq!(read_bus_strict(&sim, tile, "shifter.y"), 0);
        // `clz.en == adder.cout == 0` -> gated output must be 0!
        assert_eq!(read_bus_strict(&sim, tile, "clz.clz"), 0);

        // Phase 2: Clock PipelineReg -> latches 0x00FF_A55B onto reg.q!
        // reg.q propagates ALL 32 BITS back via `wb_feedback` (AutoCross) into `adder.b`!
        // Now drive adder.a = 0xFF00_5AA5 + reg.q(0x00FF_A55B) + cin(0) = 0x1_0000_0000
        // -> wait: let's make adder.y = 0x0000_1234 with cout = 1!
        // 0xFF00_6CD9 + 0x00FF_A55B = 0x1_0000_1234 (y = 0x0000_1234, cout = 1 -> clz(0x1234) = 19!).
        pulse_clock(&mut sim, tile, "reg.clk");
        assert_eq!(read_bus_strict(&sim, tile, "reg.q"), 0x00FF_A55B);

        drive_bus(&mut sim, tile, "adder.a", 0xFF00_6CD9);
        drive_bus(&mut sim, tile, "adder.cin", 0);
        // Switch WireOr writeback driver from Bitwise to BarrelShifter (left shift by 4)!
        drive_bus(&mut sim, tile, "bitwise.or_en", 0);
        drive_bus(&mut sim, tile, "bitwise.and_en", 0);
        drive_bus(&mut sim, tile, "shifter.enable", 1);
        drive_bus(&mut sim, tile, "shifter.right", 0);
        drive_bus(&mut sim, tile, "shifter.shamt", 4);
        settle(&mut sim, "phase2");

        let want_sum = 0xFF00_6CD9u32.wrapping_add(0x00FF_A55Bu32);
        assert_eq!(want_sum, 0x0000_1234);
        assert_eq!(read_bus_strict(&sim, tile, "adder.y"), u64::from(want_sum));
        assert_eq!(read_bus_strict(&sim, tile, "adder.cout"), 1);
        // `adder.cout == 1` dropped 66 blocks vertically -> enables `clz.en = 1`!
        assert_eq!(
            read_bus_strict(&sim, tile, "clz.clz"),
            u64::from(want_sum.leading_zeros()),
            "VerticalControl cout->clz.en + 32-bit fanout adder.y->clz.a mismatch"
        );
        assert_eq!(read_bus_strict(&sim, tile, "bitwise.y"), 0);
        assert_eq!(
            read_bus_strict(&sim, tile, "shifter.y"),
            u64::from(want_sum << 4)
        );

        // Phase 3: Clock PipelineReg again -> latches BarrelShifter's `0x0001_2340` through the
        // WireOr hub, feeding it back across the 32-bit feedback bus into `adder.b`!
        pulse_clock(&mut sim, tile, "reg.clk");
        assert_eq!(
            read_bus_strict(&sim, tile, "reg.q"),
            u64::from(want_sum << 4)
        );

        drive_bus(&mut sim, tile, "adder.a", 0x8000_0000);
        drive_bus(&mut sim, tile, "adder.cin", 1);
        settle(&mut sim, "phase3");

        let want_sum3 = 0x8000_0000u32
            .wrapping_add(want_sum << 4)
            .wrapping_add(1);
        assert_eq!(read_bus_strict(&sim, tile, "adder.y"), u64::from(want_sum3));
        assert_eq!(read_bus_strict(&sim, tile, "adder.cout"), 0);
        assert_eq!(read_bus_strict(&sim, tile, "clz.clz"), 0);
        println!(
            "[mc-tick E2E] PASSED bit-for-bit across all 5 tiles, 3-way fanout, WireOr, AutoCross feedback, and 66-block VerticalControl!"
        );
    }

    #[test]
    fn autoplan_explicit_32bit_orthogonal_autocross_physical() {
        // 4-tile crossing stress-test:
        // Group 0: `p0` (PipelineReg 32), Group 1: `p1` (PipelineReg 32),
        // Group 2: `p2` (PipelineReg 32), Group 3: `a3` (CarryCancelAdder 32).
        // Buses:
        //   - `p0.q -> a3.a` (`AutoCross` — spans the entire board across `p1` and `p2`!)
        //   - `p1.q -> p2.d` (`DirectChannel` — sits inside `p0 -> a3`'s X span!)
        //   - `p2.q -> a3.b` (`DirectChannel` — also sits inside `p0 -> a3`'s X span!)
        //   - `a3.y -> p0.d` (`AutoCross` — full wrap-around feedback!)
        let p0 = PipelineReg::new(32).build().unwrap().tile().unwrap();
        let p1 = PipelineReg::new(32).build().unwrap().tile().unwrap();
        let p2 = PipelineReg::new(32).build().unwrap().tile().unwrap();
        let a3 = CarryCancelAdder::new(32).build().unwrap().tile().unwrap();

        // Use `PlanObjective::Compact` so the selected winner (`CompactMultiBankGrid`) physically
        // contains an auto-inserted 32-bit `even_odd_bus_cross` bridge (`crossings_inserted >= 1`)!
        let mut planner = AutoBoardPlanner::new(PlanObjective::Compact);
        planner
            .add_macro(MacroSpec::new("p0", p0).group(0))
            .add_macro(MacroSpec::new("p1", p1).group(1))
            .add_macro(MacroSpec::new("p2", p2).group(2))
            .add_macro(MacroSpec::new("a3", a3).group(3))
            .add_bus(
                BusNetSpec::new("cross_p0_a3a", "p0", "q", "a3", "a")
                    .weight(5)
                    .mode(BusRouteMode::AutoCross),
            )
            .add_bus(
                BusNetSpec::new("hop_p1_p2", "p1", "q", "p2", "d")
                    .weight(3)
                    .mode(BusRouteMode::DirectChannel),
            )
            .add_bus(
                BusNetSpec::new("hop_p2_a3b", "p2", "q", "a3", "b")
                    .weight(3)
                    .mode(BusRouteMode::DirectChannel),
            )
            .add_bus(
                BusNetSpec::new("fb_a3_p0", "a3", "y", "p0", "d")
                    .weight(4)
                    .mode(BusRouteMode::AutoCross),
            );

        let board = planner.solve().expect("solve 32-bit orthogonal crossing board");
        println!("\n=== Explicit 32-bit AutoCross Test ===\n{}", board.report.summary());

        assert!(
            board.drc_issues.is_empty(),
            "AutoCross board had {} DRC violations",
            board.drc_issues.len()
        );
        assert!(
            board.crossings_inserted >= 1,
            "expected selected board ({}) to contain >= 1 auto-inserted 32-bit even_odd_bus_cross bridge",
            board.selected_topology
        );

        let tile = &board.tile;
        let mut sim = simulate(&tile.build, 1500).unwrap();
        sim.sim.discard_recording();

        // Drive distinct 32-bit patterns into `p1.d` (which feeds p2 -> a3.b) and `a3.cin`,
        // propagating through the entire multi-register + AutoCross loop!
        let v1 = 0xA55A_3C3Cu64;
        drive_bus(&mut sim, tile, "p1.d", v1);
        drive_bus(&mut sim, tile, "a3.cin", 1);
        settle(&mut sim, "xc_init");

        // Clock p1 -> p1.q = v1 -> travels across `hop_p1_p2` to p2.d
        pulse_clock(&mut sim, tile, "p1.clk");
        assert_eq!(read_bus_strict(&sim, tile, "p1.q"), v1);

        // Clock p2 -> p2.q = v1 -> travels to a3.b -> a3.y = 0 + v1 + 1
        pulse_clock(&mut sim, tile, "p2.clk");
        assert_eq!(read_bus_strict(&sim, tile, "p2.q"), v1);
        assert_eq!(read_bus_strict(&sim, tile, "a3.y"), (v1 + 1) & 0xFFFF_FFFF);

        // Clock p0 -> latches `a3.y = v1 + 1` via `fb_a3_p0` -> travels across `cross_p0_a3a` to a3.a!
        // Now `a3.y = (v1 + 1) + v1 + 1 = 2*v1 + 2`!
        pulse_clock(&mut sim, tile, "p0.clk");
        assert_eq!(read_bus_strict(&sim, tile, "p0.q"), (v1 + 1) & 0xFFFF_FFFF);
        let want_final = (v1.wrapping_mul(2).wrapping_add(2)) & 0xFFFF_FFFF;
        assert_eq!(read_bus_strict(&sim, tile, "a3.y"), want_final);
        println!("[AutoCross mc-tick] PASSED bit-for-bit (0x{want_final:08x}) with 0 DRC violations!");
    }

    #[test]
    fn autoplan_directional_exit_and_slide_back_regression() {
        // General heterogeneous-width board (zero FPU macros) exercising:
        //   1) Short-consumer slide-back: `consumer` (PipelineReg 16, width 5, height 6) in
        //      group 1 reads from narrow `narrow_src` (Bitwise 16, width 14, height 18) sharing
        //      group 0 with wide `wide_sib` (BarrelShifter 16, width ~100). `consumer` slides West
        //      into the open East pocket behind `narrow_src`, strictly inside `wide_sib`'s X shadow!
        //   2) Per-macro directional exit clearance: `sink` (CarryCancelAdder 16, width 29) shares
        //      group 2 with wide `wide_east` (BarrelShifter 16); its South feedback bus `fb_sink`
        //      exits directly behind `sink` without detouring past `wide_east`!
        //   3) Aggregate bus timing recording: every channel bus records non-zero delay under its
        //      exact declared name (no `0 gt` fallback!).
        let narrow_src = Bitwise::new(16).build().unwrap().tile().unwrap();
        let wide_sib = BarrelShifter::new(16).build().unwrap().tile().unwrap();
        let consumer = PipelineReg::new(16).build().unwrap().tile().unwrap();
        let wide_east = BarrelShifter::new(16).build().unwrap().tile().unwrap();
        let sink = CarryCancelAdder::new(16).build().unwrap().tile().unwrap();

        let wide_w = {
            let (lo, hi) = wide_sib.build.bounds();
            hi.0 - lo.0 + 1
        };

        let mut planner = AutoBoardPlanner::new(PlanObjective::Compact);
        planner
            .add_macro(MacroSpec::new("narrow_src", narrow_src).group(0))
            .add_macro(MacroSpec::new("wide_sib", wide_sib).group(0))
            .add_macro(MacroSpec::new("consumer", consumer).group(1))
            .add_macro(MacroSpec::new("wide_east", wide_east).group(2))
            .add_macro(MacroSpec::new("sink", sink).group(2))
            .add_bus(
                BusNetSpec::new("narrow_to_cons", "narrow_src", "y", "consumer", "d")
                    .weight(4)
                    .mode(BusRouteMode::DirectChannel),
            )
            .add_bus(
                BusNetSpec::new("wide_to_east", "wide_sib", "y", "wide_east", "a")
                    .weight(2)
                    .mode(BusRouteMode::DirectChannel),
            )
            .add_bus(
                BusNetSpec::new("cons_to_sink", "consumer", "q", "sink", "a")
                    .weight(4)
                    .mode(BusRouteMode::DirectChannel),
            )
            .add_bus(
                BusNetSpec::new("fb_sink", "sink", "y", "narrow_src", "b")
                    .weight(5)
                    .mode(BusRouteMode::AutoCross),
            );

        let board = planner
            .solve()
            .expect("solve directional-exit + slide-back regression board");
        println!(
            "\n=== Directional Exit & Slide-Back Regression ===\n{}",
            board.report.summary()
        );
        assert!(
            board.drc_issues.is_empty(),
            "board had {} DRC violations",
            board.drc_issues.len()
        );
        assert!(
            board
                .report
                .candidates
                .iter()
                .any(|c| c.topology == "CompactMultiBankGrid" && c.valid_drc),
            "expected CompactMultiBankGrid to pass with 0 DRC"
        );
        // Verify short-consumer slide-back tucked `consumer` strictly inside `wide_sib`'s X shadow!
        let x_wide = board.placements["wide_sib"].0;
        let x_cons = board.placements["consumer"].0;
        assert!(
            x_cons < x_wide + wide_w,
            "expected consumer (x={x_cons}) to slide West inside wide_sib X shadow (< {})",
            x_wide + wide_w
        );
        // Verify aggregate timing is recorded directly under `fb_sink` (not 0!).
        let fb_gt = board
            .timing
            .get("fb_sink")
            .map(|t| t.delay_gt)
            .unwrap_or(0);
        assert!(
            fb_gt > 0,
            "expected non-zero aggregate timing recorded under exact bus name 'fb_sink', got {fb_gt}"
        );

        // Physical mc-tick verification across the feedback loop!
        let tile = &board.tile;
        let mut sim = simulate(&tile.build, 1500).unwrap();
        sim.sim.discard_recording();
        drive_bus(&mut sim, tile, "narrow_src.a", 0x1234);
        drive_bus(&mut sim, tile, "narrow_src.or_en", 1);
        drive_bus(&mut sim, tile, "narrow_src.and_en", 0);
        drive_bus(&mut sim, tile, "sink.b", 0x0001);
        drive_bus(&mut sim, tile, "sink.cin", 0);
        settle(&mut sim, "sb_phase1");
        // Initially consumer.q = 0 -> sink.y = 0 + 1 = 1 -> fb_sink -> narrow_src.b = 1
        // -> narrow_src.y = 0x1234 | 1 = 0x1235!
        assert_eq!(read_bus_strict(&sim, tile, "sink.y"), 0x0001);
        assert_eq!(read_bus_strict(&sim, tile, "narrow_src.y"), 0x1235);

        // Clock consumer -> consumer.q = 0x1235 -> sink.y = 0x1235 + 1 = 0x1236!
        pulse_clock(&mut sim, tile, "consumer.clk");
        assert_eq!(read_bus_strict(&sim, tile, "consumer.q"), 0x1235);
        assert_eq!(read_bus_strict(&sim, tile, "sink.y"), 0x1236);
        assert_eq!(read_bus_strict(&sim, tile, "narrow_src.y"), 0x1234 | 0x1236);
    }

    #[test]
    fn autoplan_compact_2d_cavity_grid_feedback_and_sink_regression() {
        // General 4-stage pipeline with a trailing feedback loop macro (`fb_ctrl`) and a trailing
        // compact pure-sink latch (`out_latch`) exercising `TopologyKind::Compact2DCavityGrid`!
        let stage0 = PipelineReg::new(16).build().unwrap().tile().unwrap();
        let stage1 = BarrelShifter::new(16).build().unwrap().tile().unwrap();
        let stage2 = CarryCancelAdder::new(16).build().unwrap().tile().unwrap();
        let fb_ctrl = CarryCancelAdder::new(16).build().unwrap().tile().unwrap();
        let out_latch = PipelineReg::new(16).build().unwrap().tile().unwrap();

        let mut planner = AutoBoardPlanner::new(PlanObjective::Compact);
        planner
            .add_macro(MacroSpec::new("stage0", stage0).group(0))
            .add_macro(MacroSpec::new("stage1", stage1).group(1))
            .add_macro(MacroSpec::new("stage2", stage2).group(2))
            .add_macro(MacroSpec::new("fb_ctrl", fb_ctrl).group(3))
            .add_macro(MacroSpec::new("out_latch", out_latch).group(3))
            .add_bus(
                BusNetSpec::new("s0_to_s1", "stage0", "q", "stage1", "a")
                    .weight(4)
                    .mode(BusRouteMode::DirectChannel),
            )
            .add_bus(
                BusNetSpec::new("s0_to_fb", "stage0", "q", "fb_ctrl", "a")
                    .weight(4)
                    .mode(BusRouteMode::DirectChannel),
            )
            .add_bus(
                BusNetSpec::new("s1_to_s2", "stage1", "y", "stage2", "a")
                    .weight(4)
                    .mode(BusRouteMode::DirectChannel),
            )
            .add_bus(
                BusNetSpec::new("s1_to_latch", "stage1", "y", "out_latch", "d")
                    .weight(3)
                    .mode(BusRouteMode::DirectChannel),
            )
            .add_bus(
                BusNetSpec::new("fb_to_s0", "fb_ctrl", "y", "stage0", "d")
                    .weight(5)
                    .mode(BusRouteMode::AutoCross),
            );

        let board = planner
            .solve()
            .expect("solve Compact2DCavityGrid regression board");
        println!(
            "\n=== Compact2DCavityGrid Regression ===\n{}",
            board.report.summary()
        );
        assert!(
            board.drc_issues.is_empty(),
            "Compact2DCavityGrid board had {} DRC violations",
            board.drc_issues.len()
        );
        let cavity = board
            .report
            .candidates
            .iter()
            .find(|c| c.topology == "Compact2DCavityGrid")
            .expect("expected Compact2DCavityGrid candidate in report");
        assert!(
            cavity.valid_drc,
            "Compact2DCavityGrid had {} DRC violations",
            cavity.drc_violations
        );
        let grid = board
            .report
            .candidates
            .iter()
            .find(|c| c.topology == "CompactMultiBankGrid")
            .expect("expected CompactMultiBankGrid candidate in report");
        assert!(
            cavity.dims.0 <= grid.dims.0 && cavity.weighted_hpwl < grid.weighted_hpwl,
            "expected Compact2DCavityGrid (dims={:?}, hpwl={}) to tighten X and HPWL vs CompactMultiBankGrid (dims={:?}, hpwl={})",
            cavity.dims,
            cavity.weighted_hpwl,
            grid.dims,
            grid.weighted_hpwl
        );

        // Physical mc-tick verification of the winning board!
        let tile = &board.tile;
        let mut sim = simulate(&tile.build, 1500).unwrap();
        sim.sim.discard_recording();
        drive_bus(&mut sim, tile, "fb_ctrl.b", 0x0010);
        drive_bus(&mut sim, tile, "fb_ctrl.cin", 1);
        drive_bus(&mut sim, tile, "stage1.enable", 1);
        drive_bus(&mut sim, tile, "stage1.right", 0);
        drive_bus(&mut sim, tile, "stage1.shamt", 1);
        drive_bus(&mut sim, tile, "stage2.b", 0x0003);
        drive_bus(&mut sim, tile, "stage2.cin", 0);
        settle(&mut sim, "cav_init");
        // Initially stage0.q = 0 -> fb_ctrl.y = 0 + 0x10 + 1 = 0x11
        assert_eq!(read_bus_strict(&sim, tile, "fb_ctrl.y"), 0x0011);

        // Clock stage0 -> stage0.q = 0x11 -> stage1.y = 0x22 -> out_latch.d = 0x22, stage2.y = 0x25
        pulse_clock(&mut sim, tile, "stage0.clk");
        assert_eq!(read_bus_strict(&sim, tile, "stage0.q"), 0x0011);
        assert_eq!(read_bus_strict(&sim, tile, "stage1.y"), 0x0022);
        assert_eq!(read_bus_strict(&sim, tile, "stage2.y"), 0x0025);
        assert_eq!(read_bus_strict(&sim, tile, "fb_ctrl.y"), 0x0022);

        pulse_clock(&mut sim, tile, "out_latch.clk");
        assert_eq!(read_bus_strict(&sim, tile, "out_latch.q"), 0x0022);
    }
}
