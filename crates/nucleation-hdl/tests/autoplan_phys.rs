//! Physical `mc-tick` and zero-crosstalk DRC verification of [`AutoBoardPlanner`] —
//! 3D multi-candidate macro auto-floorplanning, Left-Edge channel track packing,
//! automatic [`even_odd_bus_cross`] 3D crossing insertion, `WireOr` shared writeback hubs,
//! and `VerticalControl` routing — using generic synthetic procedural [`Tile`]s with ZERO
//! hardcoded CPU circuits or manual coordinates!
#![warn(missing_docs)]

use nucleation_hdl::{
    pla::DUST,
    routing::{repeater_delay, FLOOR, GLASS},
    AutoBoardPlanner, BusNetSpec, BusRouteMode, MacroSpec, PlanObjective, Tile,
};

/// Build a generic N-bit synthetic macro tile with West-facing wall-lever inputs and East dust
/// outputs at 2-block vertical pitch (`y = 0, 2, ...`).
///
/// - `a`: primary N-bit input bus at `z = 0`
/// - `b`: optional second N-bit input bus at `z = 2` wire-OR'd with `a` at `x = 3`
/// - `y`: N-bit output bus at `(length, 2*i, 0)`
/// - `top_flag`: optional 1-bit pass-through (`flag_in` -> `flag_out`) at `y = 2*bits`
/// - `bot_en`: optional 1-bit pass-through (`en` -> `en_out`) at `y = -2`
fn synth_bus_macro(
    bits: usize,
    length: i32,
    has_b: bool,
    top_flag: bool,
    bot_en: bool,
) -> Tile {
    synth_bus_macro_z(bits, length, has_b, top_flag, bot_en, 0)
}

fn synth_bus_macro_z(
    bits: usize,
    length: i32,
    has_b: bool,
    top_flag: bool,
    bot_en: bool,
    extra_south_z: i32,
) -> Tile {
    assert!(length >= 5, "synthetic macro length must be >= 5");
    let mut t = Tile::default();

    let add_lane = |t: &mut Tile, y: i32, in_port: &str, out_port: &str, bit: usize, wire_or_b: bool| {
        let lbl = format!("{out_port}[{bit}]");
        // Primary input `in_port` at (0, y, 0) -> solid (1, y, 0) -> repeater (2, y, 0)
        t.build.force(
            0,
            y,
            0,
            "minecraft:lever[face=wall,facing=west,powered=false]",
        );
        t.build.force(1, y, 0, FLOOR);
        t.build.force(2, y - 1, 0, GLASS);
        t.build.force(2, y, 0, &repeater_delay("west", 1));
        t.inputs.entry(in_port.into()).or_default().push((0, y, 0));

        if wire_or_b {
            // Secondary input `b` at (0, y, 2) -> solid (1, y, 2) -> repeater (2, y, 2)
            t.build.force(
                0,
                y,
                2,
                "minecraft:lever[face=wall,facing=west,powered=false]",
            );
            t.build.force(1, y, 2, FLOOR);
            t.build.force(2, y - 1, 2, GLASS);
            t.build.force(2, y, 2, &repeater_delay("west", 1));
            t.inputs.entry("b".into()).or_default().push((0, y, 2));

            // Wire-OR bridge at x = 3, z = 0..=2 on glass
            for z in 0..=2 {
                t.build.force(3, y - 1, z, GLASS);
                t.build.force(3, y, z, DUST);
                t.build.labels.insert((3, y, z), lbl.clone());
            }
        } else {
            t.build.force(3, y - 1, 0, GLASS);
            t.build.force(3, y, 0, DUST);
            t.build.labels.insert((3, y, 0), lbl.clone());
        }

        // Straight East run from x = 4..=length with repeater refresh every 10 blocks
        // and a final repeater at x = length - 1 so output dust always has ss = 15.
        for x in 4..length {
            t.build.force(x, y - 1, 0, GLASS);
            if x == length - 1 || (x - 2) % 10 == 0 {
                t.build.force(x, y, 0, &repeater_delay("west", 1));
            } else {
                t.build.force(x, y, 0, DUST);
                t.build.labels.insert((x, y, 0), lbl.clone());
            }
        }
        t.build.force(length, y - 1, 0, GLASS);
        t.build.force(length, y, 0, DUST);
        t.build.labels.insert((length, y, 0), lbl);
        t.outputs
            .entry(out_port.into())
            .or_default()
            .push((length, y, 0));
    };

    for i in 0..bits {
        add_lane(&mut t, (i as i32) * 2, "a", "y", i, has_b);
    }
    if top_flag {
        add_lane(&mut t, (bits as i32) * 2, "flag_in", "flag_out", 0, false);
    }
    if bot_en {
        add_lane(&mut t, -2, "en", "en_out", 0, false);
    }
    if extra_south_z > 0 {
        for x in 0..=length {
            t.build.force(x, -1, extra_south_z, FLOOR);
        }
    }
    t
}

/// Build a compact synthetic N-bit latch-style tile (`d` -> `q`) with West input `d`,
/// East output `q`, and configurable X length.
fn synth_stage_macro(bits: usize, length: i32) -> Tile {
    let mut t = synth_bus_macro(bits, length, false, false, false);
    if let Some(d) = t.inputs.remove("a") {
        t.inputs.insert("d".into(), d);
    }
    if let Some(q) = t.outputs.remove("y") {
        t.outputs.insert("q".into(), q);
    }
    t
}

/// Build the declarative 5-tile 32-bit datapath stress-test planner (ZERO manual coordinates!):
/// - `src` (group 0, 32-bit OR macro with top flag at `y = 64`)
/// - `lane_a` (group 1, 32-bit OR macro)
/// - `lane_b` (group 1, wide 32-bit macro)
/// - `ctrl_sink` (group 1, 32-bit macro with bottom enable pin at `y = -2`)
/// - `wb_stage` (group 2, compact 32-bit stage)
///
/// Interconnects:
/// - 3-way 32-bit fanout from `src.y` -> `lane_a.a`, `lane_b.a`, `ctrl_sink.a` (`DirectChannel`)
/// - 2-way 32-bit shared writeback bus into `wb_stage.d`: `lane_a.y` (`DirectChannel`) + `lane_b.y` (`WireOr`)
/// - 32-bit feedback bus `wb_stage.q` -> `src.b` (`AutoCross`)
/// - 66-block vertical flag drop `src.flag_out` (`y = 64`) -> `ctrl_sink.en` (`y = -2`) (`VerticalControl`)
fn build_stress_planner(objective: PlanObjective) -> AutoBoardPlanner {
    let src = synth_bus_macro(32, 24, true, true, false);
    let lane_a = synth_bus_macro(32, 14, true, false, false);
    let lane_b = synth_bus_macro(32, 36, false, false, false);
    let ctrl_sink = synth_bus_macro(32, 16, false, false, true);
    let wb_stage = synth_stage_macro(32, 6);

    let mut planner = AutoBoardPlanner::new(objective);
    planner
        .add_macro(MacroSpec::new("src", src).group(0))
        .add_macro(MacroSpec::new("lane_a", lane_a).group(1))
        .add_macro(MacroSpec::new("lane_b", lane_b).group(1))
        .add_macro(MacroSpec::new("ctrl_sink", ctrl_sink).group(1))
        .add_macro(MacroSpec::new("wb_stage", wb_stage).group(2))
        // 3-way 32-bit fanout from src.y
        .add_bus(
            BusNetSpec::new("src_to_a", "src", "y", "lane_a", "a")
                .weight(4)
                .mode(BusRouteMode::DirectChannel),
        )
        .add_bus(
            BusNetSpec::new("src_to_b", "src", "y", "lane_b", "a")
                .weight(3)
                .mode(BusRouteMode::DirectChannel),
        )
        .add_bus(
            BusNetSpec::new("src_to_ctrl", "src", "y", "ctrl_sink", "a")
                .weight(3)
                .mode(BusRouteMode::DirectChannel),
        )
        // Shared 32-bit writeback bus into wb_stage.d via WireOr
        .add_bus(
            BusNetSpec::new("a_to_wb", "lane_a", "y", "wb_stage", "d")
                .weight(4)
                .mode(BusRouteMode::DirectChannel),
        )
        .add_bus(
            BusNetSpec::new("b_to_wb", "lane_b", "y", "wb_stage", "d")
                .weight(4)
                .mode(BusRouteMode::WireOr),
        )
        // 32-bit feedback bus wrapping back across the datapath with AutoCross
        .add_bus(
            BusNetSpec::new("wb_feedback", "wb_stage", "q", "src", "b")
                .weight(5)
                .mode(BusRouteMode::AutoCross),
        )
        // 66-block vertical control drop (`src.flag_out` at y=64 -> `ctrl_sink.en` at y=-2)
        .add_bus(
            BusNetSpec::new("flag_drop", "src", "flag_out", "ctrl_sink", "en")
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
    use super::{build_stress_planner, synth_bus_macro, synth_bus_macro_z, synth_stage_macro};
    use nucleation_hdl::{
        verify::{simulate, Sim},
        AutoBoardPlanner, BusNetSpec, BusRouteMode, MacroSpec, PlanObjective, Tile,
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
            sim.settle(800),
            "{tag}: auto-planned board failed to settle within 800 gt"
        );
    }

    #[test]
    fn autoplan_5tile_32bit_datapath_physical_e2e() {
        let board = build_stress_planner(PlanObjective::Balanced)
            .solve()
            .expect("solve 5-tile 32-bit stress-test board");
        assert!(board.drc_issues.is_empty(), "expected 0 DRC violations");

        let tile = &board.tile;
        let mut sim = simulate(&tile.build, 1500).unwrap();
        sim.sim.discard_recording();

        // Drive distinct bit patterns across src.a (3-way fanout), lane_a.b (WireOr merge into
        // wb_stage -> AutoCross feedback into src.b), and src.flag_in (66-block VerticalControl drop).
        let p_src = 0x000F_A55Au64;
        let p_extra = 0xA0F0_0001u64;
        drive_bus(&mut sim, tile, "src.a", p_src);
        drive_bus(&mut sim, tile, "lane_a.b", p_extra);
        drive_bus(&mut sim, tile, "src.flag_in", 0);
        settle(&mut sim, "phase1");

        let want = p_src | p_extra;
        assert_eq!(read_bus_strict(&sim, tile, "wb_stage.q"), want);
        assert_eq!(read_bus_strict(&sim, tile, "src.y"), want);
        assert_eq!(read_bus_strict(&sim, tile, "ctrl_sink.y"), want);
        assert_eq!(read_bus_strict(&sim, tile, "ctrl_sink.en_out"), 0);

        // Assert the top flag at y = 64 -> must propagate 66 blocks down to ctrl_sink.en at y = -2.
        drive_bus(&mut sim, tile, "src.flag_in", 1);
        settle(&mut sim, "phase2_flag_high");
        assert_eq!(read_bus_strict(&sim, tile, "src.flag_out"), 1);
        assert_eq!(read_bus_strict(&sim, tile, "ctrl_sink.en_out"), 1);

        // Deassert flag -> must drop cleanly back to 0.
        drive_bus(&mut sim, tile, "src.flag_in", 0);
        settle(&mut sim, "phase3_flag_low");
        assert_eq!(read_bus_strict(&sim, tile, "ctrl_sink.en_out"), 0);
    }

    #[test]
    fn autoplan_explicit_32bit_orthogonal_autocross_physical() {
        let p0 = synth_stage_macro(32, 6);
        let p1 = synth_stage_macro(32, 6);
        let p2 = synth_stage_macro(32, 6);
        let a3 = synth_bus_macro(32, 24, true, false, false);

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

        let board = planner
            .solve()
            .expect("solve 32-bit orthogonal crossing board");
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

        let v1 = 0xA55A_3C3Cu64;
        drive_bus(&mut sim, tile, "p1.d", v1);
        settle(&mut sim, "xc_drive");
        assert_eq!(read_bus_strict(&sim, tile, "p1.q"), v1);
        assert_eq!(read_bus_strict(&sim, tile, "p2.q"), v1);
        assert_eq!(read_bus_strict(&sim, tile, "a3.y"), v1);
        assert_eq!(read_bus_strict(&sim, tile, "p0.q"), v1);
    }

    #[test]
    fn autoplan_directional_exit_and_slide_back_regression() {
        let narrow_src = synth_bus_macro(16, 14, true, false, false);
        let wide_sib = synth_bus_macro(16, 80, false, false, false);
        let consumer = synth_stage_macro(16, 6);
        let wide_east = synth_bus_macro(16, 80, false, false, false);
        let sink = synth_bus_macro(16, 24, true, false, false);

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
        let x_wide = board.placements["wide_sib"].0;
        let x_cons = board.placements["consumer"].0;
        assert!(
            x_cons < x_wide + wide_w,
            "expected consumer (x={x_cons}) to slide West inside wide_sib X shadow (< {})",
            x_wide + wide_w
        );
        let fb_gt = board.timing.get("fb_sink").map(|t| t.delay_gt).unwrap_or(0);
        assert!(
            fb_gt > 0,
            "expected non-zero aggregate timing recorded under 'fb_sink', got {fb_gt}"
        );

        let tile = &board.tile;
        let mut sim = simulate(&tile.build, 1500).unwrap();
        sim.sim.discard_recording();
        drive_bus(&mut sim, tile, "narrow_src.a", 0x1234);
        drive_bus(&mut sim, tile, "sink.b", 0x0001);
        settle(&mut sim, "sb_phase1");
        assert_eq!(read_bus_strict(&sim, tile, "sink.y"), 0x1235);
        assert_eq!(read_bus_strict(&sim, tile, "narrow_src.y"), 0x1235);
    }

    #[test]
    fn autoplan_compact_2d_cavity_grid_feedback_and_sink_regression() {
        let stage0 = synth_stage_macro(16, 6);
        let stage1 = synth_bus_macro_z(16, 64, true, false, false, 24);
        let stage2 = synth_bus_macro_z(16, 29, true, false, false, 2);
        let fb_ctrl = synth_bus_macro_z(16, 29, true, false, false, 2);
        let out_latch = synth_stage_macro(16, 6);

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

        let tile = &board.tile;
        let mut sim = simulate(&tile.build, 1500).unwrap();
        sim.sim.discard_recording();
        drive_bus(&mut sim, tile, "fb_ctrl.b", 0x0015);
        drive_bus(&mut sim, tile, "stage2.b", 0x0002);
        settle(&mut sim, "cav_drive");
        assert_eq!(read_bus_strict(&sim, tile, "stage0.q"), 0x0015);
        assert_eq!(read_bus_strict(&sim, tile, "out_latch.q"), 0x0015);
        assert_eq!(read_bus_strict(&sim, tile, "stage2.y"), 0x0017);
    }
}
