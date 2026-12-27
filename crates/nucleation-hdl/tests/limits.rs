//! Coordinates, delays and slices no board can hold are errors. They must not
//! overflow, exhaust the memory or damage what the board already contains.

use std::time::{Duration, Instant};

use nucleation_hdl::pla::{DUST, LEVER_OFF};
use nucleation_hdl::routing::{repeater_delay, BoardRouter, Dir, DEFAULT_TIME_BUDGET, FLOOR, GLASS};
use nucleation_hdl::{AutoBoardPlanner, BusNetSpec, HdlError, MacroSpec, PlanObjective, Tile};

/// A stray coordinate must not overflow, or fill the memory block by block.
#[test]
fn wires_and_towers_stay_inside_the_world() {
    let far = [i32::MIN, i32::MAX, -30_000_000, 30_000_000];
    for (a, b) in far.iter().flat_map(|&a| far.map(|b| (a, b))) {
        if a == b {
            continue;
        }
        let mut r = BoardRouter::new();
        assert!(r.path("x", &[(a, 0, 0), (b, 0, 0)], true, true).is_err());
        assert!(r.path("z", &[(0, 0, a), (0, 0, b)], true, true).is_err());
        assert!(r.path("y", &[(0, a, 0), (1, b, 0)], true, true).is_err());
        let (lo, hi) = (a.min(b), a.max(b));
        let (w, e) = (Dir::West, Dir::East);
        assert!(r.glow_riser_up("glow", 0, 0, lo, hi, w, e).is_err());
        assert!(r.glass_tower_up("glass", 0, 0, lo, hi, w, e).is_err());
        assert!(r.spiral_drop_down("drop", 0, 0, hi, lo, w, e).is_err());
        assert!(r.tile.build.cells.is_empty(), "{a} {b}");
    }
    for far in [i32::MIN, i32::MAX] {
        let mut r = BoardRouter::new();
        let (w, e) = (Dir::West, Dir::East);
        assert!(r.glow_riser_up("glow", far, far, 0, 5, w, e).is_err());
        assert!(r.glass_tower_up("glass", far, far, 0, 5, w, e).is_err());
        assert!(r.spiral_drop_down("drop", far, far, 5, 0, w, e).is_err());
        assert!(r.path("one", &[(far, far, far)], true, true).is_err());
        assert!(r.put((far, 0, 0), "minecraft:stone").is_err());
        assert!(r.on_auto((0, far, 0), "minecraft:stone").is_err());
        assert!(r.equalize_delay((far, far, far), 1, 0, 2).is_err());
        assert!(r
            .feed_vertical_pin("v", &[(4, far, 0)], (0, far, 0))
            .is_err());
    }
}

#[test]
fn an_impossible_delay_is_an_error() {
    let mut r = BoardRouter::new();
    r.path("w", &[(0, 0, 0), (9, 0, 0)], true, true).unwrap();
    for gt in [u32::MAX, u32::MAX - 1, 1 << 31] {
        assert!(r.equalize_delay((1, 0, 0), 1, 0, gt).is_err());
    }
}

/// A refused edit keeps the block it found.
#[test]
fn refused_edits_keep_existing_blocks() {
    let mut r = BoardRouter::new();
    r.put((0, 0, 0), "minecraft:stone").unwrap();
    assert!(r.replace((0, 0, 0), "minecraft:glass").is_err());
    assert_eq!(r.tile.build.cells[&(0, 0, 0)], "minecraft:stone");

    // Another net's dust already runs through the top of the torch stack.
    let mut r = BoardRouter::new();
    r.put((0, 9, 0), DUST).unwrap();
    let before_cells = r.tile.build.cells.clone();
    let before_labels = r.tile.build.labels.clone();
    assert!(r.feed_vertical_pin("v", &[(8, 5, 0)], (0, 10, 0)).is_err());
    assert_eq!(r.tile.build.cells, before_cells);
    assert_eq!(r.tile.build.labels, before_labels);
    assert!(r.timing.is_empty());
}

/// Failed routing calls must be atomic: no half-placed wires, orphaned floor
/// blocks, dangling dust labels, or stale timing entries may remain.
#[test]
fn path_failure_leaves_no_partial_wire_behind() {
    // 1. Mid-wire block collision at x = 6 along a 12-block wire.
    let mut r = BoardRouter::new();
    r.put((6, 1, 0), "minecraft:stone").unwrap();
    let cells_before = r.tile.build.cells.clone();
    let labels_before = r.tile.build.labels.clone();
    assert!(r.path("blocked", &[(0, 1, 0), (12, 1, 0)], true, true).is_err());
    assert_eq!(r.tile.build.cells, cells_before);
    assert_eq!(r.tile.build.labels, labels_before);
    assert!(r.timing.is_empty());

    // 2. Strength-15 exhaustion mid-wire on an unbroken 18-step staircase.
    let mut r = BoardRouter::new();
    let cells_before = r.tile.build.cells.clone();
    let labels_before = r.tile.build.labels.clone();
    assert!(r.path("too_steep", &[(0, 1, 0), (18, 19, 0)], false, false).is_err());
    assert_eq!(r.tile.build.cells, cells_before);
    assert_eq!(r.tile.build.labels, labels_before);
    assert!(r.timing.is_empty());

    // 3. Invalid terminal drive (`last = true` ending on a stair step after flat lead).
    let mut r = BoardRouter::new();
    let cells_before = r.tile.build.cells.clone();
    let labels_before = r.tile.build.labels.clone();
    assert!(r
        .path("bad_end", &[(0, 1, 0), (5, 1, 0), (8, 4, 0)], true, true)
        .is_err());
    assert_eq!(r.tile.build.cells, cells_before);
    assert_eq!(r.tile.build.labels, labels_before);
    assert!(r.timing.is_empty());

    // 4. `route_bus` failing on bit 1 rolls back bit 0's cells, labels, and timing too.
    let mut r = BoardRouter::new();
    r.put((5, 1, 2), "minecraft:stone").unwrap();
    let cells_before = r.tile.build.cells.clone();
    let labels_before = r.tile.build.labels.clone();
    let bus_paths = vec![
        vec![(0, 1, 0), (10, 1, 0)],
        vec![(0, 1, 2), (10, 1, 2)],
    ];
    assert!(r.route_bus("b", &bus_paths, true, true).is_err());
    assert_eq!(r.tile.build.cells, cells_before);
    assert_eq!(r.tile.build.labels, labels_before);
    assert!(r.timing.is_empty());

    // 5. `on_auto` collision on occupied target cell does not orphan a floor block at y - 1.
    let mut r = BoardRouter::new();
    r.put((3, 5, 3), "minecraft:stone").unwrap();
    let cells_before = r.tile.build.cells.clone();
    assert!(r.on_auto((3, 5, 3), DUST).is_err());
    assert_eq!(r.tile.build.cells, cells_before);
}

#[test]
fn autoplan_time_budget_returns_deterministic_timeout() {
    let mut tile = Tile::default();
    let length = 6;
    for bit in 0..2usize {
        let y = (bit as i32) * 2;
        let lbl = format!("q[{bit}]");
        tile.build.force(
            0,
            y,
            0,
            "minecraft:lever[face=wall,facing=west,powered=false]",
        );
        tile.build.force(1, y, 0, FLOOR);
        tile.build.force(2, y - 1, 0, GLASS);
        tile.build.force(2, y, 0, &repeater_delay("west", 1));
        tile.inputs.entry("d".into()).or_default().push((0, y, 0));
        for x in 3..length {
            tile.build.force(x, y - 1, 0, GLASS);
            if x == length - 1 {
                tile.build.force(x, y, 0, &repeater_delay("west", 1));
            } else {
                tile.build.force(x, y, 0, DUST);
                tile.build.labels.insert((x, y, 0), lbl.clone());
            }
        }
        tile.build.force(length, y - 1, 0, GLASS);
        tile.build.force(length, y, 0, DUST);
        tile.build.labels.insert((length, y, 0), lbl);
        tile.outputs
            .entry("q".into())
            .or_default()
            .push((length, y, 0));
    }

    let mut planner = AutoBoardPlanner::new(PlanObjective::Balanced);
    assert_eq!(planner.time_budget(), Some(DEFAULT_TIME_BUDGET));
    planner.add_macro(MacroSpec::new("a", tile.clone()));
    planner.add_macro(MacroSpec::new("b", tile.clone()).group(1));
    planner.add_bus(BusNetSpec::new("n", "a", "q", "b", "d"));

    // 1. Default budget solves the simple board cleanly.
    let ok = planner.solve().expect("simple board solves within default budget");
    assert!(ok.drc_issues.is_empty());

    // 2. Zero budget triggers a deterministic immediate timeout error.
    let zero_planner = planner.clone().with_time_budget(Duration::ZERO);
    assert_eq!(zero_planner.time_budget(), Some(Duration::ZERO));
    let t0 = Instant::now();
    let err = zero_planner
        .solve()
        .expect_err("zero time budget must time out deterministically");
    assert!(t0.elapsed() < Duration::from_secs(1));
    match &err {
        HdlError::Layout(msg) => {
            assert!(
                msg.contains("timed out"),
                "expected timeout message, got: {msg}"
            );
        }
        other => panic!("expected HdlError::Layout timeout, got: {other:?}"),
    }

    // 3. Tiny budget on a wider multi-candidate search aborts promptly with timeout.
    let mut wide = AutoBoardPlanner::new(PlanObjective::Balanced)
        .with_datapath_search()
        .with_time_budget(Duration::from_nanos(1));
    for i in 0..4 {
        wide.add_macro(MacroSpec::new(format!("m{i}"), tile.clone()).group(i));
    }
    for i in 0..3 {
        wide.add_bus(BusNetSpec::new(
            format!("b{i}"),
            format!("m{i}"),
            "q",
            format!("m{}", i + 1),
            "d",
        ));
    }
    let err_tiny = wide
        .solve()
        .expect_err("1ns budget must time out before completing 11 topologies");
    assert!(
        err_tiny.to_string().contains("timed out"),
        "expected timeout error, got: {err_tiny}"
    );

    // 4. `without_time_budget()` disables the deadline and solves cleanly.
    let unbounded = planner.clone().without_time_budget();
    assert_eq!(unbounded.time_budget(), None);
    assert!(unbounded.solve().is_ok());

    // 5. `split_layers` preserves configured time budget on both subplanners.
    let custom = planner.with_time_budget(Duration::from_secs(7));
    let (compute, control, _) = custom.split_layers(|m| m.name == "a").unwrap();
    assert_eq!(compute.time_budget(), Some(Duration::from_secs(7)));
    assert_eq!(control.time_budget(), Some(Duration::from_secs(7)));
}

#[test]
fn bus_slices_beyond_a_port_are_errors() {
    let mut tile = Tile::default();
    for z in 0..2 {
        tile.build.force(0, 0, z * 4, LEVER_OFF);
        tile.build.force(4, 0, z * 4, DUST);
        tile.inputs
            .entry("d".into())
            .or_default()
            .push((0, 0, z * 4));
        tile.outputs
            .entry("q".into())
            .or_default()
            .push((4, 0, z * 4));
    }
    for (src, dst) in [(0, 3), (3, 0), (usize::MAX, 0), (0, usize::MAX)] {
        for width in [None, Some(1), Some(usize::MAX)] {
            let mut planner = AutoBoardPlanner::new(PlanObjective::Balanced);
            planner.add_macro(MacroSpec::new("a", tile.clone()));
            planner.add_macro(MacroSpec::new("b", tile.clone()).group(1));
            let mut bus = BusNetSpec::new("n", "a", "q", "b", "d")
                .src_offset(src)
                .dst_offset(dst);
            if let Some(w) = width {
                bus = bus.width(w);
            }
            planner.add_bus(bus);
            assert!(planner.solve().is_err(), "{src} {dst} {width:?}");
        }
    }
}
