//! Coordinates, delays and slices no board can hold are errors. They must not
//! overflow, exhaust the memory or damage what the board already contains.

use nucleation_hdl::pla::{DUST, LEVER_OFF};
use nucleation_hdl::routing::{BoardRouter, Dir};
use nucleation_hdl::{AutoBoardPlanner, BusNetSpec, MacroSpec, PlanObjective, Tile};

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
    assert!(r.feed_vertical_pin("v", &[(8, 5, 0)], (0, 10, 0)).is_err());
    assert_eq!(r.tile.build.cells[&(0, 9, 0)], DUST);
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
