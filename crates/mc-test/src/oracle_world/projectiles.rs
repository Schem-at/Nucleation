//! Projectile, wind charge, and Breeze oracle parity plots.
//!
//! Covers Vanilla 26.2 behaviour for player `wind_charge` and `breeze_wind_charge`
//! block triggers and burst radii, stationary Breeze projectile deflection, arrow
//! ballistics (gravity, air drag, water drag, cobweb drag), arrow-block triggers
//! (target bullseye vs edge, wooden button hold, wood vs stone pressure plates,
//! tripwire, sticky-piston unstick), and dispenser projectile launches.

use super::generate::Draft;

/// Every projectile and Breeze parity plot (category `"projectiles"`).
pub(super) fn all() -> Vec<Draft> {
    let mut plots = Vec::new();
    plots.extend(wind_charge_triggers());
    plots.extend(breeze_deflection());
    plots.extend(arrow_mechanics());
    plots.extend(dispenser_projectiles());
    plots
}

fn wire(power: u8) -> String {
    format!("redstone_wire[power={power}]")
}

/// Stationary `minecraft:breeze` NBT that stays completely at rest during `REST_TICKS`.
const STATIONARY_BREEZE: &str = r#"{id:"minecraft:breeze",NoAI:1b,NoGravity:1b,Silent:1b,Invulnerable:1b,PersistenceRequired:1b,OnGround:1b,Rotation:[90.0f,0.0f],Motion:[0.0d,0.0d,0.0d]}"#;

/// Build a 3×3 stone backstop wall at `x` spanning `y = 1..=3` and `z = z0..=z0+2`.
fn wall_3x3(mut draft: Draft, x: i32, z0: i32) -> Draft {
    for y in 1..=3 {
        draft = draft.col([x, y, z0], "stone*3");
    }
    draft
}

/// Build the 5×7 lever-cross target wall shared by the two burst-radius plots.
fn burst_radius_wall(mut draft: Draft) -> Draft {
    for y in 1..=5 {
        draft = draft.col([6, y, 1], "stone*7");
    }
    draft
        .col([5, 3, 1], "wlever:west*7")
        .up([5, 1, 4], "wlever:west*5")
}

/// Wind charge block interactions and burst radii.
fn wind_charge_triggers() -> Vec<Draft> {
    vec![
        wall_3x3(
            Draft::new(
                "wind_charge_wood_button",
                "projectiles",
                "Wind charge: oak button",
                [9, 5, 5],
            )
            .doc(
                "A player wind charge bursts on the wall beside an oak button, pressing it for \
                 15 redstone ticks (30 game ticks) and lighting the lamp behind the wall.",
            )
            .tags(&["wind-charge", "button", "timing"]),
            6,
            1,
        )
        .row([5, 2, 2], "oak_button[face=wall,facing=west]")
        .row([7, 2, 2], "lamp")
        .watch_fields(&["blocks", "signals", "projectiles"])
        .wind_charge(2, [1.5, 2.5, 2.5], [1.0, 0.0, 0.0], None)
        .is(10, [5, 2, 2], "oak_button[powered=true]")
        .is(10, [7, 2, 2], "redstone_lamp[lit=true]")
        .is(45, [5, 2, 2], "oak_button[powered=false]")
        .is(45, [7, 2, 2], "redstone_lamp[lit=false]")
        .horizon(50),
        wall_3x3(
            Draft::new(
                "wind_charge_stone_button",
                "projectiles",
                "Wind charge: stone button",
                [9, 5, 5],
            )
            .doc(
                "A player wind charge activates a stone button for 10 redstone ticks (20 game \
                 ticks), noticeably shorter than an oak button's 15 redstone ticks.",
            )
            .tags(&["wind-charge", "button", "timing"]),
            6,
            1,
        )
        .row([5, 2, 2], "wbutton:west")
        .row([7, 2, 2], "lamp")
        .watch_fields(&["blocks", "signals", "projectiles"])
        .wind_charge(2, [1.5, 2.5, 2.5], [1.0, 0.0, 0.0], None)
        .is(10, [5, 2, 2], "stone_button[powered=true]")
        .is(10, [7, 2, 2], "redstone_lamp[lit=true]")
        .is(34, [5, 2, 2], "stone_button[powered=false]")
        .is(34, [7, 2, 2], "redstone_lamp[lit=false]")
        .horizon(40),
        wall_3x3(
            Draft::new(
                "wind_charge_lever_toggle",
                "projectiles",
                "Wind charge: lever toggle",
                [9, 5, 5],
            )
            .doc(
                "Two sequential wind charges strike the same wall-mounted lever, flipping it ON \
                 and then back OFF.",
            )
            .tags(&["wind-charge", "lever"]),
            6,
            1,
        )
        .row([5, 2, 2], "wlever:west")
        .row([7, 2, 2], "lamp")
        .watch_fields(&["blocks", "signals", "projectiles"])
        .wind_charge(2, [1.5, 2.5, 2.5], [1.0, 0.0, 0.0], None)
        .wind_charge(18, [1.5, 2.5, 2.5], [1.0, 0.0, 0.0], None)
        .is(12, [5, 2, 2], "lever[powered=true]")
        .is(12, [7, 2, 2], "redstone_lamp[lit=true]")
        .is(30, [5, 2, 2], "lever[powered=false]")
        .is(30, [7, 2, 2], "redstone_lamp[lit=false]")
        .horizon(36),
        wall_3x3(
            Draft::new(
                "wind_charge_copper_bulb",
                "projectiles",
                "Wind charge: copper bulb",
                [10, 5, 5],
            )
            .doc(
                "Two sequential wind charges hit a waxed copper bulb directly while a comparator \
                 reads its state, capturing Vanilla 26.2's exact explosion-hit behaviour.",
            )
            .tags(&["wind-charge", "copper-bulb", "comparator"]),
            6,
            1,
        )
        .row([6, 2, 2], "waxed_copper_bulb")
        .row([7, 1, 2], "stone*2")
        .row([7, 2, 2], "comp:east dust")
        .watch_fields(&["blocks", "signals", "projectiles"])
        .wind_charge(2, [1.5, 2.5, 2.5], [1.0, 0.0, 0.0], None)
        .wind_charge(16, [1.5, 2.5, 2.5], [1.0, 0.0, 0.0], None)
        .horizon(32),
        Draft::new(
            "wind_charge_trapdoor_door_gate",
            "projectiles",
            "Wind charge: openables vs iron",
            [9, 6, 7],
        )
        .doc(
            "One wind charge drops onto an iron trapdoor surrounded at equal distance by an oak \
             door, oak fence gate, oak trapdoor, and iron door. Wooden openables toggle open \
             together while iron door and iron trapdoor stay closed.",
        )
        .tags(&["wind-charge", "door", "trapdoor"])
        .row(
            [3, 1, 3],
            "stone iron_trapdoor[facing=north,half=top] stone",
        )
        .row([4, 1, 2], "stone")
        .row([4, 1, 4], "stone")
        .row([3, 2, 3], "oak_door[facing=east,half=lower]")
        .row([3, 3, 3], "oak_door[facing=east,half=upper]")
        .row([5, 2, 3], "iron_door[facing=west,half=lower]")
        .row([5, 3, 3], "iron_door[facing=west,half=upper]")
        .row([4, 2, 2], "oak_fence_gate[facing=south]")
        .row([4, 2, 4], "oak_trapdoor[facing=north,half=bottom]")
        .watch_fields(&["blocks", "signals", "projectiles"])
        .wind_charge(2, [4.5, 5.2, 3.5], [0.0, -1.0, 0.0], None)
        .is(12, [3, 2, 3], "oak_door[open=true]")
        .is(12, [3, 3, 3], "oak_door[open=true]")
        .is(12, [4, 2, 2], "oak_fence_gate[open=true]")
        .is(12, [4, 2, 4], "oak_trapdoor[open=true]")
        .is(12, [5, 2, 3], "iron_door[open=false]")
        .is(12, [4, 1, 3], "iron_trapdoor[open=false]")
        .horizon(25),
        Draft::new(
            "wind_charge_bell_ring",
            "projectiles",
            "Wind charge: bell & button",
            [9, 5, 5],
        )
        .doc(
            "A wind charge impacts a floor bell watched by an observer, ringing the bell and \
             pressing the oak button directly in front of it.",
        )
        .tags(&["wind-charge", "bell", "observer"])
        .row(
            [4, 1, 2],
            "oak_button[face=floor] bell[attachment=floor,facing=west] obs:east lamp",
        )
        .col([4, 1, 3], "dust lamp")
        .watch_fields(&["blocks", "signals", "projectiles"])
        .wind_charge(2, [1.5, 1.5, 2.5], [1.0, 0.0, 0.0], None)
        .is(12, [4, 1, 2], "oak_button[powered=true]")
        .horizon(45),
        burst_radius_wall(
            Draft::new(
                "wind_charge_burst_radius",
                "projectiles",
                "Wind charge: burst radius (1.2)",
                [9, 7, 9],
            )
            .doc(
                "A player wind charge (radius 1.2) strikes the center of a cross of levers spaced \
                 0, 1, 2, and 3 blocks away, toggling only the inner levers.",
            )
            .tags(&["wind-charge", "radius", "lever"]),
        )
        .watch_fields(&["blocks", "signals", "projectiles"])
        .wind_charge(2, [1.5, 3.5, 4.5], [1.0, 0.0, 0.0], None)
        .is(12, [5, 3, 4], "lever[powered=true]")
        .is(12, [5, 3, 1], "lever[powered=false]")
        .is(12, [5, 3, 7], "lever[powered=false]")
        .horizon(25),
        burst_radius_wall(
            Draft::new(
                "breeze_wind_charge_wide_radius",
                "projectiles",
                "Breeze wind charge: wide radius (3.0)",
                [9, 7, 9],
            )
            .doc(
                "A breeze wind charge (radius 3.0) strikes the identical lever cross, reaching \
                 levers 2+ blocks out where a player wind charge cannot.",
            )
            .tags(&["breeze-wind-charge", "radius", "lever"]),
        )
        .watch_fields(&["blocks", "signals", "projectiles"])
        .wind_charge(
            2,
            [1.5, 3.5, 4.5],
            [1.0, 0.0, 0.0],
            Some("breeze_wind_charge"),
        )
        .is(12, [5, 3, 4], "lever[powered=true]")
        .is(12, [5, 3, 3], "lever[powered=true]")
        .is(12, [5, 3, 5], "lever[powered=true]")
        .is(12, [5, 3, 2], "lever[powered=true]")
        .is(12, [5, 3, 6], "lever[powered=true]")
        .horizon(25),
    ]
}

/// Pen framing a stationary Breeze at `[6.5, 1.0, 2.5]` with backstop walls at `x = 1` and `x = 9`.
fn breeze_pen(mut draft: Draft) -> Draft {
    for y in 1..=4 {
        draft = draft.col([1, y, 1], "stone*3").col([9, y, 1], "stone*3");
    }
    draft
        .up([6, 1, 1], "glass*2")
        .up([6, 1, 3], "glass*2")
        .up([7, 1, 2], "stone*2")
        .as_authored()
        .entity([6.5, 1.0, 2.5], STATIONARY_BREEZE)
}

/// Stationary Breeze projectile deflection plots.
fn breeze_deflection() -> Vec<Draft> {
    vec![
        breeze_pen(
            Draft::new(
                "breeze_deflect_arrow_no_owner",
                "projectiles",
                "Breeze deflects unowned arrow",
                [11, 6, 5],
            )
            .doc(
                "A stationary Breeze in a glass pen deflects an incoming unowned arrow straight \
                 back toward the west backstop wall.",
            )
            .tags(&["breeze", "arrow", "deflection"]),
        )
        .row([1, 2, 2], "target")
        .watch_fields(&["blocks", "signals", "projectiles", "bodies"])
        .arrow(2, [2.5, 2.1, 2.5], [1.2, 0.05, 0.0], None)
        .horizon(35),
        breeze_pen(
            Draft::new(
                "breeze_deflect_arrow_aim",
                "projectiles",
                "Breeze deflects owned arrow",
                [11, 6, 5],
            )
            .doc(
                "A stationary Breeze deflects an incoming arrow carrying an Owner UUID back \
                 toward a target block and lamp behind the shooter.",
            )
            .tags(&["breeze", "arrow", "deflection", "target"]),
        )
        .row([0, 2, 2], "lamp target")
        .watch_fields(&["blocks", "signals", "projectiles", "bodies"])
        .arrow(
            2,
            [2.5, 2.2, 2.5],
            [1.4, 0.08, 0.0],
            Some([1001, 2002, 3003, 4004]),
        )
        .horizon(35),
        breeze_pen(
            Draft::new(
                "breeze_deflect_wind_charge",
                "projectiles",
                "Breeze vs incoming wind charge",
                [11, 6, 5],
            )
            .doc(
                "A player wind charge flies straight into a stationary Breeze in a glass pen \
                 beside a floor lever, recording Vanilla 26.2's deflection vs burst behaviour.",
            )
            .tags(&["breeze", "wind-charge", "deflection"]),
        )
        .row([5, 1, 2], "lever")
        .watch_fields(&["blocks", "signals", "projectiles", "bodies"])
        .wind_charge(2, [2.5, 2.0, 2.5], [0.9, 0.0, 0.0], None)
        .horizon(30),
    ]
}

/// Arrow redstone interactions and ballistic physics plots.
fn arrow_mechanics() -> Vec<Draft> {
    let mut water_drag = Draft::new(
        "arrow_water_drag",
        "projectiles",
        "Arrow water drag vs air",
        [13, 6, 7],
    )
    .doc(
        "Two identical arrows launch side by side: one flies through air (0.99 drag) while the \
         other plunges into a sealed water trough (0.6 drag) and drops much shorter.",
    )
    .tags(&["arrow", "water", "drag", "ballistics"])
    .up([11, 1, 1], "stone*4")
    .up([2, 1, 5], "stone*2")
    .up([11, 1, 5], "stone*4");
    for y in 1..=2 {
        water_drag = water_drag
            .row([2, y, 4], "glass*10")
            .row([2, y, 6], "glass*10")
            .row([3, y, 5], "water[level=0]*8");
    }
    water_drag = water_drag
        .watch_fields(&["blocks", "signals", "projectiles"])
        .arrow(2, [1.5, 3.5, 1.5], [1.0, -0.35, 0.0], None)
        .arrow(2, [1.5, 3.5, 5.5], [1.0, -0.35, 0.0], None)
        .horizon(35);

    let mut gravity_arc = Draft::new(
        "arrow_gravity_arc",
        "projectiles",
        "Arrow gravity arc & air drag",
        [13, 6, 3],
    )
    .doc(
        "A long horizontal arrow shot ([0.5, 3.5, 1.5], motion [1.0, 0.2, 0.0]) arcs across 11 \
         blocks under -0.05/tick gravity and 0.99/tick air drag into a wall target.",
    )
    .tags(&["arrow", "ballistics", "target"]);
    for y in 1..=4 {
        gravity_arc = gravity_arc.col([12, y, 0], "stone*3");
    }
    gravity_arc = gravity_arc
        .row([12, 2, 1], "target")
        .row([12, 3, 1], "lamp")
        .watch_fields(&["blocks", "signals", "projectiles"])
        .arrow(2, [0.5, 3.5, 1.5], [1.0, 0.2, 0.0], None)
        .is(18, [12, 3, 1], "redstone_lamp[lit=true]")
        .is(42, [12, 3, 1], "redstone_lamp[lit=false]")
        .horizon(45);

    vec![
        Draft::new(
            "arrow_target_center_vs_edge",
            "projectiles",
            "Arrow target: bullseye vs edge",
            [11, 5, 7],
        )
        .doc(
            "Two arrows hit identical target blocks: a dead-center bullseye outputs power 15 \
             while an edge hit 0.40 blocks off center outputs power 3, both decaying after 20 \
             ticks.",
        )
        .tags(&["arrow", "target", "analog"])
        .row([5, 1, 1], "target dust comp:east dust lamp")
        .row([5, 1, 5], "target dust comp:east dust lamp")
        .watch_fields(&["blocks", "signals", "projectiles"])
        .arrow(2, [3.5, 1.5, 1.5], [2.0, 0.0, 0.0], None)
        .arrow(2, [3.5, 1.5, 5.1], [2.0, 0.0, 0.0], None)
        .is(6, [5, 1, 1], "target[power=15]")
        .is(6, [6, 1, 1], &wire(15))
        .is(6, [5, 1, 5], "target[power=3]")
        .is(6, [6, 1, 5], &wire(3))
        .is(28, [5, 1, 1], "target[power=0]")
        .is(28, [5, 1, 5], "target[power=0]")
        .horizon(32),
        wall_3x3(
            Draft::new(
                "arrow_wooden_button_hold",
                "projectiles",
                "Arrow holds wooden button",
                [10, 5, 5],
            )
            .doc(
                "An arrow embeds through a wall oak button and holds it continuously powered well \
                 past its 30-tick release timer until the supporting stone block is broken.",
            )
            .tags(&["arrow", "button", "hold"]),
            6,
            1,
        )
        .row([5, 2, 2], "oak_button[face=wall,facing=west]")
        .row([7, 2, 2], "lamp")
        .watch_fields(&["blocks", "signals", "projectiles"])
        .arrow(2, [2.5, 2.4, 2.5], [1.8, 0.02, 0.0], None)
        .dig(52, [6, 2, 2])
        .is(10, [5, 2, 2], "oak_button[powered=true]")
        .is(10, [7, 2, 2], "redstone_lamp[lit=true]")
        .is(48, [5, 2, 2], "oak_button[powered=true]")
        .is(48, [7, 2, 2], "redstone_lamp[lit=true]")
        .is(60, [5, 2, 2], "air")
        .horizon(66),
        Draft::new(
            "arrow_wooden_pressure_plate",
            "projectiles",
            "Arrow on wood vs stone plate",
            [10, 6, 7],
        )
        .doc(
            "Identical arrows arc under gravity onto an oak pressure plate and a stone pressure \
             plate: the wooden plate activates and lights its lamp while the stone plate ignores \
             projectiles.",
        )
        .tags(&["arrow", "pressure-plate", "ballistics"])
        .row([6, 1, 1], "oak_pressure_plate dust lamp stone")
        .row([9, 2, 1], "stone")
        .row([6, 1, 5], "stone_pressure_plate dust lamp stone")
        .row([9, 2, 5], "stone")
        .watch_fields(&["blocks", "signals", "projectiles"])
        .arrow(2, [2.75, 2.3, 1.5], [0.5, 0.0, 0.0], None)
        .arrow(2, [2.75, 2.3, 5.5], [0.5, 0.0, 0.0], None)
        .is(20, [6, 1, 1], "oak_pressure_plate[powered=true]")
        .is(20, [8, 1, 1], "redstone_lamp[lit=true]")
        .is(20, [6, 1, 5], "stone_pressure_plate[powered=false]")
        .is(20, [8, 1, 5], "redstone_lamp[lit=false]")
        .horizon(35),
        Draft::new(
            "arrow_tripwire_trigger",
            "projectiles",
            "Arrow triggers tripwire",
            [9, 4, 7],
        )
        .doc(
            "A low arrow flies through a live tripwire line between two hooks, pulsing the hooks \
             and lamp on and letting them release once the arrow passes clear.",
        )
        .tags(&["arrow", "tripwire"])
        .as_authored()
        .col(
            [4, 1, 0],
            "stone tripwire_hook[facing=south,attached=true] \
             tripwire[attached=true,north=true,south=true]*3 \
             tripwire_hook[facing=north,attached=true] stone",
        )
        .row([5, 1, 6], "lamp")
        .up([7, 1, 3], "stone*2")
        .watch_fields(&["blocks", "signals", "projectiles"])
        .arrow(2, [2.5, 1.06, 3.5], [1.6, 0.02, 0.0], None)
        .is(1, [4, 1, 5], "tripwire_hook[attached=true,powered=false]")
        .is(6, [4, 1, 5], "tripwire_hook[attached=true,powered=true]")
        .is(6, [5, 1, 6], "redstone_lamp[lit=true]")
        .is(24, [4, 1, 5], "tripwire_hook[attached=true,powered=false]")
        .is(24, [5, 1, 6], "redstone_lamp[lit=false]")
        .horizon(30),
        Draft::new(
            "arrow_piston_retract_drop",
            "projectiles",
            "Sticky piston drops embedded arrow",
            [10, 6, 5],
        )
        .doc(
            "An arrow embeds in the top of an extended sticky piston's stone block. Retracting \
             the block unsticks the arrow so it drops straight onto an oak pressure plate below.",
        )
        .tags(&["arrow", "piston", "pressure-plate"])
        .row([3, 1, 2], "lamp dust oak_pressure_plate")
        .row([7, 2, 2], "stone*2")
        .row(
            [6, 3, 2],
            "stone sticky:west lever[face=floor,powered=true]",
        )
        .watch_fields(&["blocks", "signals", "projectiles"])
        .arrow(2, [5.5, 5.2, 2.5], [0.0, -0.5, 0.0], None)
        .click([8, 3, 2], &[12])
        .is(10, [5, 1, 2], "oak_pressure_plate[powered=false]")
        .is(10, [5, 3, 2], "stone")
        .is(18, [5, 3, 2], "air")
        .is(40, [5, 1, 2], "oak_pressure_plate[powered=true]")
        .is(40, [3, 1, 2], "redstone_lamp[lit=true]")
        .horizon(48),
        water_drag,
        Draft::new(
            "arrow_cobweb_slow",
            "projectiles",
            "Arrow slowed by cobweb",
            [12, 6, 7],
        )
        .doc(
            "Two identical horizontal arrows launch side by side: one flies freely into the back \
             wall while the other enters cobwebs and drops sharply to the floor.",
        )
        .tags(&["arrow", "cobweb", "drag", "ballistics"])
        .up([10, 1, 1], "stone*4")
        .up([10, 1, 5], "stone*4")
        .row([4, 2, 5], "cobweb*2")
        .row([4, 3, 5], "cobweb*2")
        .watch_fields(&["blocks", "signals", "projectiles"])
        .arrow(2, [1.5, 3.5, 1.5], [1.2, 0.0, 0.0], None)
        .arrow(2, [1.5, 3.5, 5.5], [1.2, 0.0, 0.0], None)
        .horizon(45),
        gravity_arc,
    ]
}

/// Dispenser projectile launch plots.
fn dispenser_projectiles() -> Vec<Draft> {
    let mut plot = Draft::new(
        "dispenser_shoots_wind_charge",
        "projectiles",
        "Dispenser shoots wind charge & arrow",
        [8, 5, 7],
    )
    .doc(
        "Two dispensers fired by levers launch a wind charge into a close lever wall and an arrow \
         into a close target block, tracking block changes, inventories, and projectile motion.",
    )
    .tags(&["dispenser", "wind-charge", "arrow", "target"])
    .row([0, 1, 1], "stone*2")
    .row([0, 2, 1], "lever dispenser:east")
    .items([1, 2, 1], &[(0, "wind_charge", 4)])
    .row([3, 2, 1], "wlever:west")
    .row([5, 2, 1], "lamp")
    .row([0, 1, 5], "stone*2")
    .row([0, 2, 5], "lever dispenser:east")
    .items([1, 2, 5], &[(0, "arrow", 4)])
    .row([5, 2, 5], "lamp");
    plot = wall_3x3(plot, 4, 0);
    plot = wall_3x3(plot, 4, 4);
    vec![plot
        .row([4, 2, 5], "target")
        // Watch blocks/signals/inventories (dispenser shot trajectories carry
        // per-run Gaussian spread in vanilla, while block impacts are deterministic).
        .watch_fields(&["blocks", "signals", "inventories"])
        .click([0, 2, 1], &[2])
        .click([0, 2, 5], &[2])
        .is(14, [3, 2, 1], "lever[powered=true]")
        .is(14, [5, 2, 1], "redstone_lamp[lit=true]")
        .is(14, [5, 2, 5], "redstone_lamp[lit=true]")
        .horizon(36)]
}
