//! Physical `mc-tick` verification and DRC tests for the 3D board-level routing library.
#![warn(missing_docs)]

pub use nucleation_hdl::{hardware, pla, HdlError, Tile};

#[allow(dead_code, unused_imports)]
#[path = "../src/routing/mod.rs"]
mod routing;

#[cfg(feature = "mc-tick")]
use hardware::Point;
use routing::{check_crosstalk, mirror, BoardRouter, CrosstalkKind, FLOOR, GLASS, TARGET};
#[cfg(feature = "mc-tick")]
use routing::{
    glass_tower_array_up, glow_riser_array_up, horizontal_to_vertical_bus, push_stair,
    spiral_drop_array_down, Dir, RiserStyle,
};

#[cfg(feature = "mc-tick")]
use nucleation_hdl::verify::{simulate, Sim};

/// Toggle a lever at `lever` to `want_on` and measure the exact game-tick arrival time
/// until `probe` reads `want_probe_on`.
#[cfg(feature = "mc-tick")]
fn toggle_and_measure_gt(
    sim: &mut Sim,
    lever: Point,
    want_on: bool,
    probe: Point,
    want_probe_on: bool,
    max_gt: u32,
) -> u32 {
    if sim.powered(lever.0, lever.1, lever.2).unwrap() != want_on {
        sim.use_block(lever.0, lever.1, lever.2);
    }
    if sim.on(probe.0, probe.1, probe.2) == want_probe_on {
        assert!(sim.settle(200), "sim failed to settle after 0-gt toggle");
        assert_eq!(
            sim.on(probe.0, probe.1, probe.2),
            want_probe_on,
            "probe {probe:?} did not hold {want_probe_on}"
        );
        return 0;
    }
    let mut arrived = None;
    for gt in 1..=max_gt {
        sim.run_gt(1);
        if sim.on(probe.0, probe.1, probe.2) == want_probe_on {
            arrived = Some(gt);
            break;
        }
    }
    let gt = arrived.unwrap_or_else(|| {
        panic!(
            "probe {probe:?} never reached {want_probe_on} within {max_gt} gt (power={})",
            sim.power(probe.0, probe.1, probe.2)
        )
    });
    assert!(sim.settle(200), "sim failed to settle after arrival");
    assert_eq!(
        sim.on(probe.0, probe.1, probe.2),
        want_probe_on,
        "probe {probe:?} bounced after settling"
    );
    gt
}

/// 1. 64-block straight + cornered + stair `BoardRouter::path` verifying exact 15-block
///    repeater spacing (<= 5 repeaters instead of 6+), exact measured `mc-tick` delay matching
///    `NetTiming.delay_gt`, and clean 0->1 / 1->0 transitions.
#[cfg(feature = "mc-tick")]
#[test]
fn path_64_straight_corner_stair_exact_timing() {
    let mut r = BoardRouter::new();

    // (a) 64-block straight path from lever (0,0,0) -> (64,0,0), first=false, last=false.
    //     With 15-block spacing (span=14): repeaters at x=15,30,45,60 => 4 repeaters (8 gt).
    r.input("straight", (0, 0, 0)).unwrap();
    let t_straight = r
        .path("straight", &[(0, 0, 0), (64, 0, 0)], false, false)
        .unwrap();
    assert!(
        t_straight.repeaters <= 5,
        "expected <= 5 repeaters on 64-block straight path, got {}",
        t_straight.repeaters
    );
    assert_eq!(t_straight.repeaters, 4);
    assert_eq!(t_straight.delay_gt, 8);
    assert_eq!(t_straight.length, 64);

    // (b) 64-block cornered + ascending + descending stair path, placed at Z = 4.
    //     12 flat + corner + 6 climb + 4 flat + corner + 12 flat + 6 drop + corner + 24 flat = 64 blocks.
    let p0 = (0, 0, 4);
    r.input("zigzag_stair", p0).unwrap();
    let pts = vec![
        p0,
        (12, 0, 4),  // 12 flat east
        (12, 0, 10), // 6 flat south (corner at (12,0,4))
        (18, 6, 10), // 6 climb east (corner at (12,0,10) -> immediate climb!)
        (22, 6, 10), // 4 flat east
        (22, 6, 22), // 12 flat south (corner at (22,6,10))
        (28, 0, 22), // 6 drop east (corner at (22,6,22) -> immediate drop!)
        (46, 0, 22), // 18 flat east
    ];
    let t_stair = r.path("zigzag_stair", &pts, false, false).unwrap();
    assert_eq!(t_stair.length, 64);
    assert!(
        t_stair.repeaters <= 5,
        "expected <= 5 repeaters on 64-block corner+stair path, got {}",
        t_stair.repeaters
    );

    // (c) Also verify `push_stair` + `feed_vertical_pin` on a separate lane at Z = 30.
    let mut stair_pts = vec![(0, 0, 30), (3, 0, 30)];
    let top_end = push_stair(&mut stair_pts, (3, 0, 30), 16, 1, 0);
    r.input("pushed", (0, 0, 30)).unwrap();
    let t_pushed = r.path("pushed", &stair_pts, true, false).unwrap();

    // Zero crosstalk DRC issues.
    let issues = r.check_crosstalk();
    assert!(issues.is_empty(), "unexpected DRC issues: {issues:?}");

    println!("{}", r.timing.summary());

    let mut sim = simulate(&r.tile.build, 200).expect("simulate paths");
    // Straight 64-block verification: 0->1 and 1->0 exact gt match!
    let rise_s = toggle_and_measure_gt(&mut sim, (0, 0, 0), true, (64, 0, 0), true, 40);
    let fall_s = toggle_and_measure_gt(&mut sim, (0, 0, 0), false, (64, 0, 0), false, 40);
    assert_eq!(rise_s, t_straight.delay_gt, "straight rise delay mismatch");
    assert_eq!(fall_s, t_straight.delay_gt, "straight fall delay mismatch");

    // Corner + climb + drop 64-block verification: exact gt match!
    let rise_z = toggle_and_measure_gt(&mut sim, p0, true, (46, 0, 22), true, 40);
    let fall_z = toggle_and_measure_gt(&mut sim, p0, false, (46, 0, 22), false, 40);
    assert_eq!(rise_z, t_stair.delay_gt, "corner+stair rise delay mismatch");
    assert_eq!(fall_z, t_stair.delay_gt, "corner+stair fall delay mismatch");

    // `push_stair` verification: exact gt match!
    let rise_p = toggle_and_measure_gt(&mut sim, (0, 0, 30), true, top_end, true, 40);
    let fall_p = toggle_and_measure_gt(&mut sim, (0, 0, 30), false, top_end, false, 40);
    assert_eq!(rise_p, t_pushed.delay_gt, "push_stair rise delay mismatch");
    assert_eq!(fall_p, t_pushed.delay_gt, "push_stair fall delay mismatch");

    println!(
        "PASS test 1: straight={} rep ({rise_s} gt), corner+stair={} rep ({rise_z} gt), push_stair={} rep ({rise_p} gt)",
        t_straight.repeaters, t_stair.repeaters, t_pushed.repeaters
    );
}

/// 2. `glow_riser_up` (height 40, 2 parallel adjacent risers at **X pitch = 2**!) verifying
///    zero crosstalk between the two lanes, exact delay, and clean 0->1 / 1->0 transitions.
#[cfg(feature = "mc-tick")]
#[test]
fn glow_riser_height_40_pitch_2_zero_crosstalk() {
    let mut r = BoardRouter::new();
    let eps = glow_riser_array_up(
        &mut r.tile,
        "glow",
        2,
        0,
        0,
        0,
        40,
        Dir::North,
        Dir::South,
    )
    .expect("build 2 parallel glow risers at X pitch = 2");

    // Confirm exact X pitch = 2!
    assert_eq!(eps[0].entry.0, 0);
    assert_eq!(eps[1].entry.0, 2);
    assert_eq!(eps[0].exit.0, 0);
    assert_eq!(eps[1].exit.0, 2);
    assert_eq!(eps[0].exit.1, 40);
    assert_eq!(eps[1].exit.1, 40);
    // 40-block climb at 14-step spacing => entry + 2 internal + exit = 4 repeaters (8 gt)!
    assert_eq!(eps[0].repeaters, 4);
    assert_eq!(eps[0].delay_gt, 8);

    // Place levers directly behind each entry dust (`entry.2 - 1`).
    let lev0 = (eps[0].entry.0, eps[0].entry.1, eps[0].entry.2 - 1);
    let lev1 = (eps[1].entry.0, eps[1].entry.1, eps[1].entry.2 - 1);
    r.input("g0", lev0).unwrap();
    r.input("g1", lev1).unwrap();

    // Also test a BoardRouter wrapper with same-side North->North height 23 and West->East Z-pitch=2 array!
    let ep_nn = r
        .glow_riser_up("glow_nn", 6, 0, 0, 23, Dir::North, Dir::North)
        .expect("glow North->North h=23");
    let lev_nn = (ep_nn.entry.0, ep_nn.entry.1, ep_nn.entry.2 - 1);
    r.input("gnn", lev_nn).unwrap();

    let eps_we = glow_riser_array_up(
        &mut r.tile,
        "glow_we",
        2,
        14,
        0,
        0,
        28,
        Dir::West,
        Dir::East,
    )
    .expect("2 parallel West->East glow risers at Z pitch = 2");
    assert_eq!(eps_we[1].entry.2 - eps_we[0].entry.2, 2);
    let lev_we0 = (eps_we[0].entry.0 - 1, eps_we[0].entry.1, eps_we[0].entry.2);
    let lev_we1 = (eps_we[1].entry.0 - 1, eps_we[1].entry.1, eps_we[1].entry.2);
    r.input("gwe0", lev_we0).unwrap();
    r.input("gwe1", lev_we1).unwrap();

    // DRC must be 100% clean!
    let issues = r.check_crosstalk();
    assert!(issues.is_empty(), "glow_riser DRC issues: {issues:?}");

    let mut sim = simulate(&r.tile.build, 200).expect("simulate glow risers");
    // Initial state: both off.
    assert!(!sim.on(eps[0].exit.0, eps[0].exit.1, eps[0].exit.2));
    assert!(!sim.on(eps[1].exit.0, eps[1].exit.1, eps[1].exit.2));

    // Toggle lane 0 ON: lane 0 arrives at exact delay_gt, lane 1 MUST stay OFF (0 crosstalk)!
    let rise0 = toggle_and_measure_gt(&mut sim, lev0, true, eps[0].exit, true, 40);
    assert_eq!(rise0, eps[0].delay_gt, "glow lane 0 rise delay mismatch");
    assert_eq!(
        sim.power(eps[0].exit.0, eps[0].exit.1, eps[0].exit.2),
        15,
        "exit must be power 15"
    );
    assert!(
        !sim.on(eps[1].exit.0, eps[1].exit.1, eps[1].exit.2),
        "CROSSTALK: lane 1 turned ON when only lane 0 was driven!"
    );

    // Toggle lane 1 ON while lane 0 is ON.
    let rise1 = toggle_and_measure_gt(&mut sim, lev1, true, eps[1].exit, true, 40);
    assert_eq!(rise1, eps[1].delay_gt, "glow lane 1 rise delay mismatch");
    assert!(sim.on(eps[0].exit.0, eps[0].exit.1, eps[0].exit.2));

    // Toggle lane 0 OFF while lane 1 stays ON: lane 0 MUST drop cleanly to 0, lane 1 stays 15!
    let fall0 = toggle_and_measure_gt(&mut sim, lev0, false, eps[0].exit, false, 40);
    assert_eq!(fall0, eps[0].delay_gt, "glow lane 0 fall delay mismatch");
    assert_eq!(sim.power(eps[0].exit.0, eps[0].exit.1, eps[0].exit.2), 0);
    assert_eq!(sim.power(eps[1].exit.0, eps[1].exit.1, eps[1].exit.2), 15);

    // Toggle lane 1 OFF.
    let fall1 = toggle_and_measure_gt(&mut sim, lev1, false, eps[1].exit, false, 40);
    assert_eq!(fall1, eps[1].delay_gt, "glow lane 1 fall delay mismatch");
    assert_eq!(sim.power(eps[1].exit.0, eps[1].exit.1, eps[1].exit.2), 0);

    // Verify North->North height 23 and West->East Z-pitch=2 risers too.
    let rise_nn = toggle_and_measure_gt(&mut sim, lev_nn, true, ep_nn.exit, true, 40);
    let fall_nn = toggle_and_measure_gt(&mut sim, lev_nn, false, ep_nn.exit, false, 40);
    assert_eq!(rise_nn, ep_nn.delay_gt);
    assert_eq!(fall_nn, ep_nn.delay_gt);

    let rise_we0 = toggle_and_measure_gt(&mut sim, lev_we0, true, eps_we[0].exit, true, 40);
    assert_eq!(rise_we0, eps_we[0].delay_gt);
    assert!(
        !sim.on(eps_we[1].exit.0, eps_we[1].exit.1, eps_we[1].exit.2),
        "CROSSTALK on West->East Z-pitch=2 glow risers!"
    );
    let fall_we0 = toggle_and_measure_gt(&mut sim, lev_we0, false, eps_we[0].exit, false, 40);
    assert_eq!(fall_we0, eps_we[0].delay_gt);

    println!(
        "PASS test 2: 2x glow_riser_up(h=40, X-pitch=2) => {} rep ({rise0}/{fall0} gt), 0 crosstalk; North->North(h=23) => {} rep ({rise_nn} gt); 2x West->East(h=28, Z-pitch=2) => {} rep ({rise_we0} gt)",
        eps[0].repeaters, ep_nn.repeaters, eps_we[0].repeaters
    );
}

/// 3. `glass_tower_up` (height 40) and `spiral_drop_down` (drop 40) at 14-step spacing
///    verifying clean 0->1 / 1->0, exact delay, and zero crosstalk in `mc-tick`.
#[cfg(feature = "mc-tick")]
#[test]
fn glass_tower_up_and_spiral_drop_down_40() {
    let mut r = BoardRouter::new();

    // 3x2 glass tower climbing 0 -> 40 (two parallel towers at Z pitch = 3).
    let g0 = r
        .glass_tower_up("glass0", 0, 0, 0, 40, Dir::West, Dir::East)
        .expect("glass0");
    let g1 = r
        .glass_tower_up("glass1", 0, 3, 0, 40, Dir::West, Dir::East)
        .expect("glass1");
    assert_eq!(g0.exit.1, 40);
    // Upgraded 14-step spacing uses <= 5 repeaters for height 40 (down from 6 in old 10-step version).
    assert!(
        g0.repeaters <= 5,
        "expected <= 5 repeaters for glass_tower_up(h=40), got {}",
        g0.repeaters
    );

    // 3x3 hollow spiral drop descending 40 -> 0 (two parallel drops at Z pitch = 4).
    let d0 = r
        .spiral_drop_down("drop0", 12, 0, 40, 0, Dir::West, Dir::East)
        .expect("drop0");
    let d1 = r
        .spiral_drop_down("drop1", 12, 4, 40, 0, Dir::West, Dir::East)
        .expect("drop1");
    assert_eq!(d0.exit.1, 0);
    assert!(
        d0.repeaters <= 5,
        "expected <= 5 repeaters for spiral_drop_down(drop=40), got {}",
        d0.repeaters
    );

    // Also test array helpers and `horizontal_to_vertical_bus` with both styles on separate X bands.
    let ga = glass_tower_array_up(&mut r.tile, "garr", 2, 24, 16, 0, 12, Dir::West, Dir::East)
        .expect("glass_tower_array_up");
    assert_eq!(ga[1].entry.2 - ga[0].entry.2, 3);
    let da = spiral_drop_array_down(&mut r.tile, "darr", 2, 34, 16, 12, 0, Dir::West, Dir::East)
        .expect("spiral_drop_array_down");
    assert_eq!(da[1].entry.2 - da[0].entry.2, 4);

    let bus_glow = horizontal_to_vertical_bus(
        &mut r.tile,
        "vbus_g",
        4,
        24,
        0,
        0,
        10,
        Dir::North,
        Dir::South,
        RiserStyle::GlowRiser,
    )
    .expect("horizontal_to_vertical_bus GlowRiser");
    assert_eq!(bus_glow.len(), 4);
    assert_eq!(bus_glow[1].entry.0 - bus_glow[0].entry.0, 2);
    assert_eq!(bus_glow[3].exit.1, 16);

    let bus_glass = horizontal_to_vertical_bus(
        &mut r.tile,
        "vbus_t",
        4,
        40,
        0,
        0,
        10,
        Dir::West,
        Dir::East,
        RiserStyle::GlassTower,
    )
    .expect("horizontal_to_vertical_bus GlassTower");
    assert_eq!(bus_glass.len(), 4);
    assert_eq!(bus_glass[1].entry.2 - bus_glass[0].entry.2, 3);
    assert_eq!(bus_glass[3].exit.1, 16);

    let lev_g0 = (g0.entry.0 - 1, g0.entry.1, g0.entry.2);
    let lev_g1 = (g1.entry.0 - 1, g1.entry.1, g1.entry.2);
    let lev_d0 = (d0.entry.0 - 1, d0.entry.1, d0.entry.2);
    let lev_d1 = (d1.entry.0 - 1, d1.entry.1, d1.entry.2);
    r.input("lg0", lev_g0).unwrap();
    r.input("lg1", lev_g1).unwrap();
    r.input("ld0", lev_d0).unwrap();
    r.input("ld1", lev_d1).unwrap();

    let issues = r.check_crosstalk();
    assert!(issues.is_empty(), "tower/drop DRC issues: {issues:?}");

    let mut sim = simulate(&r.tile.build, 200).expect("simulate towers & drops");

    // Verify glass_tower_up 0->1 and 1->0 with zero crosstalk onto neighbor at Z pitch 3.
    let g_rise = toggle_and_measure_gt(&mut sim, lev_g0, true, g0.exit, true, 40);
    assert_eq!(g_rise, g0.delay_gt);
    assert!(!sim.on(g1.exit.0, g1.exit.1, g1.exit.2), "glass tower crosstalk");
    let g_fall = toggle_and_measure_gt(&mut sim, lev_g0, false, g0.exit, false, 40);
    assert_eq!(g_fall, g0.delay_gt);

    // Verify spiral_drop_down 0->1 and 1->0 with zero self-shorting and zero crosstalk at Z pitch 4.
    let d_rise = toggle_and_measure_gt(&mut sim, lev_d0, true, d0.exit, true, 40);
    assert_eq!(d_rise, d0.delay_gt);
    assert!(!sim.on(d1.exit.0, d1.exit.1, d1.exit.2), "spiral drop crosstalk");
    let d_fall = toggle_and_measure_gt(&mut sim, lev_d0, false, d0.exit, false, 40);
    assert_eq!(d_fall, d0.delay_gt);

    println!(
        "PASS test 3: glass_tower_up(h=40) => {} rep ({g_rise}/{g_fall} gt), spiral_drop_down(d=40) => {} rep ({d_rise}/{d_fall} gt)",
        g0.repeaters, d0.repeaters
    );
}

/// 4. `target_corner` and `target_invert` next to an adjacent parallel bus (1 block away)
///    verifying zero crosstalk and clean signal transfer / inversion in `mc-tick`.
#[cfg(feature = "mc-tick")]
#[test]
fn target_corner_and_target_invert_beside_parallel_bus() {
    let mut r = BoardRouter::new();

    // --- Part A: `target_corner` turning 90° South from Bus A (z=0) with parallel Bus B at z=-2 (1-block air gap at z=-1) ---
    r.input("bus_a", (0, 0, 0)).unwrap();
    r.path("bus_a", &[(0, 0, 0), (5, 0, 0)], false, false)
        .unwrap();
    r.input("bus_b", (0, 0, -2)).unwrap();
    r.path("bus_b", &[(0, 0, -2), (10, 0, -2)], false, false)
        .unwrap();
    // Target block at (6,0,0) (1 block from Bus B at z=-2) redirects Bus A cleanly 90° South into repeater (6,0,1) -> dust (6,0,2)!
    let a_turn = r
        .target_corner("a_turn", (5, 0, 0), (6, 0, 0), Dir::South)
        .expect("target_corner");

    // --- Part B: `target_invert` tapping straight passing Bus C (z=10) with parallel Bus D at z=8 (1-block air gap at z=9) ---
    r.input("bus_c", (0, 0, 10)).unwrap();
    r.path("bus_c", &[(0, 0, 10), (10, 0, 10)], false, false)
        .unwrap();
    r.input("bus_d", (0, 0, 8)).unwrap();
    r.path("bus_d", &[(0, 0, 8), (10, 0, 8)], false, false)
        .unwrap();
    // Target block at (5,0,11) pulls passing dust (5,0,10) straight into wall torch at (5,0,12)!
    let c_inv = r
        .target_invert("c_inv", (5, 0, 10), (5, 0, 11), Dir::South)
        .expect("target_invert");

    // --- Part C: `feed_vertical_pin` 2-torch non-inverting stack + `or_into` ---
    r.input("vpin_in", (0, 0, 20)).unwrap();
    let vpin_out = (6, 5, 20);
    let t_vpin = r
        .feed_vertical_pin("vpin", &[(0, 0, 20), (4, 0, 20)], vpin_out)
        .expect("feed_vertical_pin");

    // Wire-OR test: two levers OR-ed into a common dust node at (6, 0, 30).
    r.input("or_a", (0, 0, 30)).unwrap();
    r.path("or_bus", &[(0, 0, 30), (8, 0, 30)], true, false)
        .unwrap();
    r.input("or_b", (6, 0, 35)).unwrap();
    r.or_into("or_b_branch", &[(6, 0, 35), (6, 0, 31)], (6, 0, 30))
        .expect("or_into");

    let issues = r.check_crosstalk();
    assert!(issues.is_empty(), "target primitives DRC issues: {issues:?}");

    let mut sim = simulate(&r.tile.build, 200).expect("simulate target primitives");

    // Test all 4 truth-table states of (Bus A, Bus B):
    for (a, b) in [(false, false), (true, false), (false, true), (true, true)] {
        if sim.powered(0, 0, 0).unwrap() != a {
            sim.use_block(0, 0, 0);
        }
        if sim.powered(0, 0, -2).unwrap() != b {
            sim.use_block(0, 0, -2);
        }
        assert!(sim.settle(200));
        assert_eq!(sim.on(5, 0, 0), a, "bus_a end mismatch for ({a},{b})");
        assert_eq!(sim.on(10, 0, -2), b, "bus_b end mismatch for ({a},{b})");
        assert_eq!(
            sim.on(a_turn.0, a_turn.1, a_turn.2),
            a,
            "target_corner mismatch for ({a},{b})"
        );
    }

    // Test all 4 truth-table states of (Bus C, Bus D):
    for (c, d) in [(false, false), (true, false), (false, true), (true, true)] {
        if sim.powered(0, 0, 10).unwrap() != c {
            sim.use_block(0, 0, 10);
        }
        if sim.powered(0, 0, 8).unwrap() != d {
            sim.use_block(0, 0, 8);
        }
        assert!(sim.settle(200));
        assert_eq!(sim.on(10, 0, 10), c, "bus_c end mismatch for ({c},{d})");
        assert_eq!(sim.on(10, 0, 8), d, "bus_d end mismatch for ({c},{d})");
        assert_eq!(
            sim.on(c_inv.0, c_inv.1, c_inv.2),
            !c,
            "target_invert mismatch for ({c},{d})"
        );
    }

    // Test `feed_vertical_pin` 0->1 and 1->0 exact delay!
    let vp_rise = toggle_and_measure_gt(&mut sim, (0, 0, 20), true, vpin_out, true, 40);
    let vp_fall = toggle_and_measure_gt(&mut sim, (0, 0, 20), false, vpin_out, false, 40);
    assert_eq!(vp_rise, t_vpin.delay_gt);
    assert_eq!(vp_fall, t_vpin.delay_gt);

    // Test `or_into` 4/4 truth table!
    for (oa, ob) in [(false, false), (true, false), (false, true), (true, true)] {
        if sim.powered(0, 0, 30).unwrap() != oa {
            sim.use_block(0, 0, 30);
        }
        if sim.powered(6, 0, 35).unwrap() != ob {
            sim.use_block(6, 0, 35);
        }
        assert!(sim.settle(200));
        assert_eq!(sim.on(8, 0, 30), oa || ob, "or_into mismatch for ({oa},{ob})");
    }

    println!(
        "PASS test 4: target_corner & target_invert verified 4/4 states beside 1-block-gap parallel bus (0 crosstalk); feed_vertical_pin={vp_rise}/{vp_fall} gt"
    );
}

/// 5. `equalize_delay` verifying exact measured game-tick arrival time matching
///    (e.g., matching a 10-gt short path to a 34-gt long path within 0 gt!).
#[cfg(feature = "mc-tick")]
#[test]
fn equalize_delay_exact_wave_arrival_match() {
    let mut r = BoardRouter::new();

    // Shared input lever at (0, 0, 0) driving two parallel paths:
    // - Short path (z = 2): 5 delay-1 repeaters = 10 gt initially (flat straight segment along x=1..=70).
    // - Long path (z = -2): 17 delay-1 repeaters = 34 gt (using span = 4 over 70 blocks, or 240 blocks).
    r.input("clk", (0, 0, 0)).unwrap();

    // Route short path: (0,0,0) -> (0,0,2) -> (65,0,2) with first=false, last=false, span=14 => 4 repeaters (8 gt)
    // Plus `first=true`? Let's make short path start from (0,0,2) with `path_with_span(..., 14)`:
    // Wait: let's tap from (0,0,0) cleanly to both (0,0,2) and (0,0,-2) via dust on glass, then route straight east!
    let t_short = r
        .path("short", &[(0, 0, 0), (0, 0, 2), (76, 0, 2)], false, false)
        .unwrap();
    // 2 + 76 = 78 blocks => repeaters at steps 15,30,45,60,75 => 5 repeaters = 10 gt!
    assert_eq!(t_short.delay_gt, 10, "expected 10-gt short path");

    // Long path: 17 repeaters = 34 gt using span=4 over (0,0,0)->(0,0,-2)->(85,0,-2).
    let t_long = r
        .path_with_span("long", &[(0, 0, 0), (0, 0, -2), (85, 0, -2)], false, false, 4)
        .unwrap();
    assert_eq!(t_long.delay_gt, 34, "expected 34-gt long path");

    // Equalize `short` by adding `34 - 10 = 24 gt` along its flat straight run starting at (1, 0, 2)!
    let delta = t_long.delay_gt - t_short.delay_gt;
    let added = r.equalize_delay((1, 0, 2), 1, 0, delta).unwrap();
    assert_eq!(added, 24);
    assert_eq!(r.timing.get("short").unwrap().delay_gt, 34);

    // Zero DRC issues (note short and long share dust at (0,0,0)? No, (0,0,0) is a lever,
    // (0,0,1) is short and (0,0,-1) is long — 2 blocks apart!).
    let issues = r.check_crosstalk();
    assert!(issues.is_empty(), "equalize_delay DRC issues: {issues:?}");

    let mut sim = simulate(&r.tile.build, 200).expect("simulate wave equalization");

    // Flip shared lever ON and observe BOTH outputs tick-by-tick!
    sim.use_block(0, 0, 0);
    let mut short_rise = None;
    let mut long_rise = None;
    for gt in 1..=60 {
        sim.run_gt(1);
        if short_rise.is_none() && sim.on(76, 0, 2) {
            short_rise = Some(gt);
        }
        if long_rise.is_none() && sim.on(85, 0, -2) {
            long_rise = Some(gt);
        }
    }
    let sr = short_rise.expect("short path never rose");
    let lr = long_rise.expect("long path never rose");
    assert_eq!(sr, 34, "equalized short rise delay");
    assert_eq!(lr, 34, "long rise delay");
    assert_eq!(sr, lr, "wave arrival mismatch on rising edge!");
    assert!(sim.settle(200));

    // Flip shared lever OFF and verify BOTH fall on the exact same game tick!
    sim.use_block(0, 0, 0);
    let mut short_fall = None;
    let mut long_fall = None;
    for gt in 1..=60 {
        sim.run_gt(1);
        if short_fall.is_none() && !sim.on(76, 0, 2) {
            short_fall = Some(gt);
        }
        if long_fall.is_none() && !sim.on(85, 0, -2) {
            long_fall = Some(gt);
        }
    }
    let sf = short_fall.expect("short path never fell");
    let lf = long_fall.expect("long path never fell");
    assert_eq!(sf, 34, "equalized short fall delay");
    assert_eq!(lf, 34, "long fall delay");
    assert_eq!(sf, lf, "wave arrival mismatch on falling edge!");

    println!(
        "PASS test 5: equalize_delay matched 10 gt -> 34 gt with 0 gt skew (rise={sr}/{lr} gt, fall={sf}/{lf} gt)"
    );
}

/// 6. `check_crosstalk` DRC catching intentional horizontal, diagonal, torch-bleed, and
///    target-coupling violations, returning 0 issues on valid routed circuits (plus `mirror`
///    and `BoardPlanner` checks).
#[test]
fn crosstalk_drc_and_board_planner() {
    // (a) Valid circuit: two lanes separated by 1 air block, plus ceiling-cut diagonal crossing.
    let mut ok = BoardRouter::new();
    ok.input("a", (0, 0, 0)).unwrap();
    ok.path("a", &[(0, 0, 0), (10, 0, 0)], false, false)
        .unwrap();
    ok.input("b", (0, 0, 2)).unwrap();
    ok.path("b", &[(0, 0, 2), (10, 0, 2)], false, false)
        .unwrap();
    // Place net `c` diagonally at y=1, z=1 with an opaque ceiling block directly over `a` at (5,1,0)
    // and over `b` at (5,1,2) so NEITHER couples diagonally!
    ok.put((5, 1, 0), FLOOR).unwrap();
    ok.put((5, 1, 2), FLOOR).unwrap();
    ok.on((5, 1, 1), pla::DUST).unwrap();
    ok.tile.build.labels.insert((5, 1, 1), "c".into());
    assert!(
        ok.check_crosstalk().is_empty(),
        "valid circuit should have 0 DRC issues, got {:?}",
        ok.check_crosstalk()
    );

    // (b) Horizontal dust crosstalk violation.
    let mut bad_h = BoardRouter::new();
    bad_h.on((0, 0, 0), pla::DUST).unwrap();
    bad_h.tile.build.labels.insert((0, 0, 0), "net_a".into());
    bad_h.on((1, 0, 0), pla::DUST).unwrap();
    bad_h.tile.build.labels.insert((1, 0, 0), "net_b".into());
    let ih = check_crosstalk(&bad_h.tile);
    assert!(
        ih.iter().any(|i| i.kind == CrosstalkKind::HorizontalDust),
        "expected HorizontalDust violation, got {ih:?}"
    );

    // (c) Diagonal dust crosstalk violation (glass floor => DiagonalDustUp; solid floor => DiagonalDustDown).
    let mut bad_du = BoardRouter::new();
    bad_du.on((0, 0, 0), pla::DUST).unwrap();
    bad_du.tile.build.labels.insert((0, 0, 0), "lo".into());
    bad_du.on((1, 1, 0), pla::DUST).unwrap(); // glass floor at (1,0,0), air at (0,1,0)
    bad_du.tile.build.labels.insert((1, 1, 0), "hi".into());
    let idu = check_crosstalk(&bad_du.tile);
    assert!(
        idu.iter().any(|i| i.kind == CrosstalkKind::DiagonalDustUp),
        "expected DiagonalDustUp violation, got {idu:?}"
    );

    let mut bad_dd = BoardRouter::new();
    bad_dd.on((0, 0, 0), pla::DUST).unwrap();
    bad_dd.tile.build.labels.insert((0, 0, 0), "lo".into());
    bad_dd.on_solid((1, 1, 0), pla::DUST).unwrap(); // opaque floor at (1,0,0), air at (0,1,0)
    bad_dd.tile.build.labels.insert((1, 1, 0), "hi".into());
    let idd = check_crosstalk(&bad_dd.tile);
    assert!(
        idd.iter().any(|i| i.kind == CrosstalkKind::DiagonalDustDown),
        "expected DiagonalDustDown violation, got {idd:?}"
    );

    // (d) Wall-torch upward bleed into opaque block.
    let mut bad_torch = BoardRouter::new();
    bad_torch
        .put((0, 0, 0), "minecraft:redstone_wall_torch[facing=east,lit=true]")
        .unwrap();
    bad_torch.put((0, 1, 0), FLOOR).unwrap();
    let it = check_crosstalk(&bad_torch.tile);
    assert!(
        it.iter().any(|i| i.kind == CrosstalkKind::TorchUpwardBleed),
        "expected TorchUpwardBleed violation, got {it:?}"
    );

    // (e) Unintended target-block coupling across two different dust nets.
    let mut bad_tgt = BoardRouter::new();
    bad_tgt.put((1, 0, 0), TARGET).unwrap();
    bad_tgt.on((0, 0, 0), pla::DUST).unwrap();
    bad_tgt.tile.build.labels.insert((0, 0, 0), "net_a".into());
    bad_tgt.on((1, 0, 1), pla::DUST).unwrap();
    bad_tgt.tile.build.labels.insert((1, 0, 1), "net_b".into());
    let itgt = check_crosstalk(&bad_tgt.tile);
    assert!(
        itgt.iter().any(|i| i.kind == CrosstalkKind::TargetCoupling),
        "expected TargetCoupling violation, got {itgt:?}"
    );

    // (f) `BoardRouter::place` + `mirror` + `BoardPlanner` report.
    let mut child = BoardRouter::new();
    child.input("in0", (0, 0, 0)).unwrap();
    child.path("sig", &[(0, 0, 0), (4, 0, 0)], true, false).unwrap();
    child.output("out0", (4, 0, 0));
    let child_tile = child.into_tile();
    let mirrored = mirror(child_tile, -1, 1);
    assert_eq!(mirrored.inputs["in0"], vec![(0, 0, 0)]);
    assert_eq!(mirrored.outputs["out0"], vec![(-4, 0, 0)]);
    // Repeater at (-1,0,0) originally facing=west must now face=east.
    assert!(mirrored.build.cells[&(-1, 0, 0)].contains("facing=east"));

    let mut board = BoardRouter::new();
    board.place("left", &mirrored, (10, 0, 0)).unwrap();
    board.place("right", &mirrored, (20, 0, 0)).unwrap();
    board.put((0, 0, 0), GLASS).unwrap();
    assert_eq!(board.planner.regions().len(), 2);
    assert!(board.planner.overlaps().is_empty());
    assert!(board.planner.fill_density_pct(&board.tile) > 0.0);
    let report = board.floorplan_report();
    assert!(report.contains("BoardFloorplan:"));
    assert!(report.contains("left"));
    assert!(report.contains("right"));
    println!("PASS test 6: DRC & BoardPlanner\n{report}");
}
