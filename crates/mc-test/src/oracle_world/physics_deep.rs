//! Deep physics, minecart, Breeze, fluid, and redstone contraption parity plots
//! for the Vanilla 26.2 oracle.
//!
//! Every plot starts completely at rest across Vanilla's 40 `REST_TICKS` before
//! the first `#act`, uses distinct `x` block cells for multiple authored
//! entities (since `generate::place_entity` keys entity UUIDs on `cell[0]`),
//! and selects the relevant capture channels (`blocks`, `signals`,
//! `inventories`, `carts`, `items`, `projectiles`, `bodies`).

use super::generate::Draft;

const CART_REST: &str = "OnGround:0b,Motion:[0.0d,0.0d,0.0d]";
const STATIONARY_BREEZE: &str = r#"{id:"minecraft:breeze",NoAI:1b,NoGravity:1b,Silent:1b,Invulnerable:1b,PersistenceRequired:1b,OnGround:1b,Rotation:[90.0f,0.0f],Motion:[0.0d,0.0d,0.0d]}"#;
const GRAVITY_STAND: &str = r#"{id:"minecraft:armor_stand",NoGravity:0b,OnGround:1b,Health:20.0f,Motion:[0.0d,-0.0784000015258789d,0.0d]}"#;
const REST_BOAT: &str =
    r#"{id:"minecraft:oak_boat",OnGround:1b,Motion:[0.0d,0.0d,0.0d],Rotation:[0.0f,0.0f]}"#;

fn cart(kind: &str, more: &str) -> String {
    format!(r#"{{id:"minecraft:{kind}",{CART_REST}{more}}}"#)
}

fn wire(power: u8) -> String {
    format!("redstone_wire[power={power}]")
}

/// Build a 3x3 stone backstop wall at `x` spanning `y = 1..=3` and `z = z0..=z0+2`.
fn wall_3x3(mut draft: Draft, x: i32, z0: i32) -> Draft {
    for y in 1..=3 {
        draft = draft.col([x, y, z0], "stone*3");
    }
    draft
}

/// All 25 deep physics, minecart, Breeze, fluid, and contraption parity plots.
pub(super) fn all() -> Vec<Draft> {
    vec![
        // Category: "rails" (1..=8)
        cart_waterlogged_rail(),
        cart_slime_bounce(),
        cart_piston_launcher(),
        cart_armor_stand_bump(),
        cart_double_hopper_drain(),
        cart_hopper_pull_chest_above(),
        cart_ascending_turn(),
        cart_chest_vs_hopper_comp(),
        // Category: "projectiles" (9..=16)
        breeze_multi_arrow_deflect(),
        wind_charge_chain_openables(),
        wind_charge_candle_extinguish(),
        arrow_vertical_drop_plate(),
        arrow_double_tripwire(),
        arrow_open_vs_closed_door(),
        arrow_slime_vs_honey(),
        arrow_waterlogged_slab(),
        // Category: "entities" (17..=20)
        boat_ice_piston_launch(),
        stand_stacked_drop(),
        item_magma_vs_soul_column(),
        item_ice_corner_turn(),
        // Category: "fluids" (21..=22)
        fluid_water_cauldron_trough(),
        fall_sand_through_cobweb(),
        // Category: "machines" (23..=25)
        mach_triple_extender_horiz(),
        mach_comparator_sub_clock(),
        mach_redstone_mux_4to1(),
    ]
}

/// Plot 1: Parallel dry rail vs submerged waterlogged rail channel comparing
/// underwater rail speed against dry track.
fn cart_waterlogged_rail() -> Draft {
    Draft::new(
        "phys_cart_waterlogged_rail",
        "rails",
        "Waterlogged vs dry rail",
        [13, 4, 6],
    )
    .doc(
        "Two identical minecarts launch side by side: the north lane runs on dry track \
         while the south lane runs through submerged waterlogged rails inside a sealed \
         water channel, comparing underwater rail drag against dry speed.",
    )
    .tags(&["rail", "minecart", "waterlogged", "fluids"])
    .as_authored()
    .watch_fields(&["blocks", "signals", "carts"])
    // North lane (z = 1, dry): x = 0..=11.
    .row([1, 1, 0], "lever")
    .row([8, 1, 0], "lamp")
    .row(
        [0, 1, 1],
        "stone powered_rail[shape=east_west]*2 rail[shape=east_west]*5 \
         detector_rail[shape=east_west] rail[shape=east_west]*2 stone",
    )
    // South lane (z = 4, sealed submerged waterlogged rail): x = 1..=12.
    .row([1, 1, 3], "stone*12")
    .row([1, 2, 3], "stone*12")
    .row([9, 1, 3], "lamp")
    .row([1, 1, 5], "glass*12")
    .row([1, 2, 5], "glass*12")
    .row([3, 1, 2], "wlever:north")
    .row(
        [1, 1, 4],
        "stone powered_rail[shape=east_west,waterlogged=true]*2 \
         rail[shape=east_west,waterlogged=true]*5 \
         detector_rail[shape=east_west,waterlogged=true] \
         rail[shape=east_west,waterlogged=true]*2 stone",
    )
    .row([1, 2, 4], "stone water[level=0]*10 stone")
    .entity([1.5, 1.0625, 1.5], &cart("minecart", ""))
    .entity([2.5, 1.0625, 4.5], &cart("minecart", ""))
    .click([1, 1, 0], &[4])
    .click([3, 1, 2], &[4])
    .horizon(100)
}

/// Plot 2: Elevated minecart launches off track onto an upward-extending sticky
/// piston and 3-wide slime block pad.
fn cart_slime_bounce() -> Draft {
    Draft::new(
        "phys_cart_slime_bounce",
        "rails",
        "Minecart slime piston bounce",
        [12, 12, 4],
    )
    .doc(
        "A minecart accelerates off an elevated powered rail, drops onto a 3-wide slime \
         block pad driven by an upward sticky piston, and gets launched skyward.",
    )
    .tags(&["rail", "minecart", "slime", "piston"])
    .watch_fields(&["blocks", "signals", "carts"])
    .row([0, 1, 1], "stone*4")
    .row([0, 2, 1], "stone*4")
    .row([0, 3, 1], "stone*4")
    .row([0, 4, 1], "stone powered_rail[shape=east_west]*3")
    .up([1, 1, 2], "stone*3 lever")
    .row([7, 1, 1], "sticky:up")
    .row([7, 1, 2], "lever")
    .row([6, 2, 1], "slime_block*3")
    .up([10, 1, 1], "stone*8")
    .entity([1.5, 4.0625, 1.5], &cart("minecart", ""))
    .click([1, 4, 2], &[4])
    .click([7, 1, 2], &[20, 32])
    .horizon(90)
}

/// Plot 3: Compact piston-shove minecart launcher kicking a parked cart from a
/// ledge rail down a sloped rail onto a live booster track.
fn cart_piston_launcher() -> Draft {
    Draft::new(
        "phys_cart_piston_launcher",
        "rails",
        "Piston-shove slope launcher",
        [12, 5, 4],
    )
    .doc(
        "A piston shoves a parked minecart off an elevated flat rail onto a descending \
         slope, launching it into a live booster rail and across a detector rail.",
    )
    .tags(&["rail", "minecart", "piston", "slope"])
    .watch_fields(&["blocks", "signals", "carts", "items"])
    .row([5, 0, 1], "rs")
    .row(
        [0, 1, 1],
        "stone*3 rail[shape=ascending_west] powered_rail[shape=east_west]*2 \
         rail[shape=east_west]*3 detector_rail[shape=east_west] rail[shape=east_west] stone",
    )
    .row([0, 2, 1], "lever piston:east rail[shape=east_west]")
    .row([9, 1, 2], "lamp")
    .entity([2.5, 2.0625, 1.5], &cart("minecart", ""))
    .click([0, 2, 1], &[4, 14])
    .horizon(90)
}

/// Plot 4: Moving minecart collides with a stationary armor stand standing on
/// the track.
fn cart_armor_stand_bump() -> Draft {
    Draft::new(
        "phys_cart_armor_stand_bump",
        "rails",
        "Minecart bumps armor stand",
        [12, 4, 4],
    )
    .doc(
        "A launched minecart strikes a stationary armor stand standing directly on the \
         rail, recording momentum transfer and collision push across carts and bodies.",
    )
    .tags(&["rail", "minecart", "armor-stand", "collision"])
    .watch_fields(&["blocks", "signals", "carts", "bodies"])
    .row(
        [0, 1, 1],
        "stone powered_rail[shape=east_west]*2 rail[shape=east_west]*5 \
         detector_rail[shape=east_west] rail[shape=east_west]*2 stone",
    )
    .row([1, 1, 2], "lever")
    .row([8, 1, 2], "lamp")
    .entity([1.5, 1.0625, 1.5], &cart("minecart", ""))
    .entity([5.5, 1.0, 1.5], GRAVITY_STAND)
    .click([1, 1, 2], &[4])
    .horizon(80)
}

/// Plot 5: Chest minecart parks against an oak fence post spanning two adjacent
/// hoppers, draining cargo at double speed into two barrels.
fn cart_double_hopper_drain() -> Draft {
    let cargo = r#",Items:[{Slot:0b,id:"minecraft:iron_ingot",count:16}]"#;
    Draft::new(
        "phys_cart_double_hopper_drain",
        "rails",
        "Dual-hopper chest cart drain",
        [9, 4, 4],
    )
    .doc(
        "A loaded chest minecart rolls into an oak fence bumper positioned over the \
         second of two adjacent hoppers, parking astride both cells so both hoppers drain \
         its cargo simultaneously.",
    )
    .tags(&["rail", "minecart", "hopper", "containers"])
    .watch_fields(&["blocks", "signals", "inventories", "carts"])
    .row([0, 1, 1], "stone*5 hopper:south hopper:south stone")
    .row([1, 1, 2], "stone")
    .row([5, 1, 2], "barrel barrel")
    .items([5, 1, 1], &[])
    .items([6, 1, 1], &[])
    .items([5, 1, 2], &[])
    .items([6, 1, 2], &[])
    .row(
        [0, 2, 1],
        "stone powered_rail[shape=east_west]*2 rail[shape=east_west]*3 oak_fence",
    )
    .row([1, 2, 2], "lever")
    .entity([1.5, 2.0625, 1.5], &cart("chest_minecart", cargo))
    .click([1, 2, 2], &[4])
    .horizon(100)
}

/// Plot 6: Hopper minecart rolls beneath two loaded chests, pulling items at
/// 20 items/sec before parking on a detector rail read by a comparator.
fn cart_hopper_pull_chest_above() -> Draft {
    Draft::new(
        "phys_cart_hopper_pull_chest_above",
        "rails",
        "Hopper cart pulls chest above",
        [11, 5, 4],
    )
    .doc(
        "A rolling hopper minecart passes beneath two loaded chests, pulling items at one \
         item per game tick (far faster than a stationary hopper) before stopping on a \
         detector rail read by a comparator.",
    )
    .tags(&["rail", "minecart", "hopper", "containers", "comparator"])
    .watch_fields(&["blocks", "signals", "inventories", "carts"])
    .row(
        [0, 1, 1],
        "stone powered_rail[shape=east_west]*2 rail[shape=east_west]*5 \
         detector_rail[shape=east_west] stone",
    )
    .row([4, 2, 1], "chest[facing=south,type=single]")
    .row([6, 2, 1], "chest[facing=south,type=single]")
    .items([4, 2, 1], &[(0, "iron_ingot", 32)])
    .items([6, 2, 1], &[(0, "gold_ingot", 32)])
    .row([1, 1, 2], "lever")
    .col([8, 1, 2], "comp:south dust")
    .entity([1.5, 1.0625, 1.5], &cart("hopper_minecart", ""))
    .click([1, 1, 2], &[4])
    .horizon(70)
}

/// Plot 7: Cart accelerates down a 3-block ascending slope directly into a
/// 90-degree curved rail (`south_west`) and detector rail.
fn cart_ascending_turn() -> Draft {
    Draft::new(
        "phys_cart_ascending_turn",
        "rails",
        "Slope directly into 90-deg curve",
        [10, 6, 7],
    )
    .doc(
        "A minecart accelerates down a three-block ascending_west ramp directly into a \
         90-degree south_west curve and across a south-bound detector rail.",
    )
    .tags(&["rail", "minecart", "slope", "curve"])
    .watch_fields(&["blocks", "signals", "carts"])
    .row(
        [0, 1, 1],
        "stone*5 rail[shape=ascending_west] rail[shape=south_west]",
    )
    .row([0, 2, 1], "stone*4 rail[shape=ascending_west]")
    .row([0, 3, 1], "stone*3 rail[shape=ascending_west]")
    .row(
        [0, 4, 1],
        "stone powered_rail[shape=east_west] rail[shape=east_west]",
    )
    .up([1, 1, 2], "stone*3 lever")
    .col(
        [6, 1, 2],
        "rail[shape=north_south] detector_rail[shape=north_south] rail[shape=north_south] stone",
    )
    .row([7, 1, 3], "lamp")
    .entity([1.5, 4.0625, 1.5], &cart("minecart", ""))
    .click([1, 4, 2], &[4])
    .horizon(80)
}

/// Plot 8: Side-by-side chest minecart (27 slots) vs hopper minecart (5 slots)
/// holding the exact same 64 stone on detector rails -> comparator 1 vs 3.
fn cart_chest_vs_hopper_comp() -> Draft {
    let one_stack = r#",Items:[{Slot:0b,id:"minecraft:stone",count:64}]"#;
    Draft::new(
        "phys_cart_chest_vs_hopper_comp",
        "rails",
        "Chest vs hopper cart comparator",
        [10, 3, 6],
    )
    .doc(
        "A chest minecart (27 slots) and a hopper minecart (5 slots) each carry one stack \
         of 64 stone onto detector rails; their comparators output analog strength 1 vs 3.",
    )
    .tags(&["rail", "minecart", "comparator", "analog", "containers"])
    .watch_fields(&["blocks", "signals", "inventories", "carts"])
    // West lane (x = 2): chest_minecart -> strength 1.
    .col(
        [2, 1, 0],
        "stone powered_rail[shape=north_south] rail[shape=north_south] \
         detector_rail[shape=north_south] stone",
    )
    .row([1, 1, 1], "lever")
    .row([3, 1, 3], "comp:east dust")
    .entity([2.5, 1.0625, 1.5], &cart("chest_minecart", one_stack))
    // East lane (x = 6): hopper_minecart -> strength 3.
    .col(
        [6, 1, 0],
        "stone powered_rail[shape=north_south] rail[shape=north_south] \
         detector_rail[shape=north_south] stone",
    )
    .row([5, 1, 1], "lever")
    .row([7, 1, 3], "comp:east dust")
    .entity([6.5, 1.0625, 1.5], &cart("hopper_minecart", one_stack))
    .click([1, 1, 1], &[4])
    .click([5, 1, 1], &[4])
    .is(55, [4, 1, 3], &wire(1))
    .is(55, [8, 1, 3], &wire(3))
    .horizon(60)
}

/// Plot 9: Stationary Breeze in a glass pen deflects three consecutive arrows
/// fired 6 ticks apart back toward a west target wall.
fn breeze_multi_arrow_deflect() -> Draft {
    let mut draft = Draft::new(
        "phys_breeze_multi_arrow_deflect",
        "projectiles",
        "Breeze deflects 3 consecutive arrows",
        [11, 6, 5],
    )
    .doc(
        "A stationary invulnerable Breeze confined in a glass pen deflects three \
         consecutive arrows fired 6 ticks apart back toward the west target wall.",
    )
    .tags(&["breeze", "arrow", "deflection", "target"])
    .as_authored()
    .watch_fields(&["blocks", "signals", "projectiles", "bodies"]);
    for y in 1..=4 {
        draft = draft.col([1, y, 1], "stone*3").col([9, y, 1], "stone*3");
    }
    draft
        .up([6, 1, 1], "glass*2")
        .up([6, 1, 3], "glass*2")
        .up([7, 1, 2], "stone*2")
        .row([0, 2, 2], "lamp target")
        .entity([6.5, 1.0, 2.5], STATIONARY_BREEZE)
        .arrow(2, [2.5, 2.1, 2.5], [1.2, 0.05, 0.0], None)
        .arrow(8, [2.5, 2.1, 2.5], [1.2, 0.05, 0.0], None)
        .arrow(14, [2.5, 2.1, 2.5], [1.2, 0.05, 0.0], None)
        .horizon(55)
}

/// Plot 10: Wind charge opens an oak fence gate and oak trapdoor in one burst,
/// releasing a resting armor stand and dropped item onto a pressure plate below.
fn wind_charge_chain_openables() -> Draft {
    Draft::new(
        "phys_wind_charge_chain_openables",
        "projectiles",
        "Wind charge opens gate & trapdoor",
        [9, 7, 5],
    )
    .doc(
        "A wind charge impacts a closed oak fence gate directly beneath a closed top oak \
         trapdoor, opening both in one burst so the armor stand and dropped item resting \
         above fall straight onto the oak pressure plate below.",
    )
    .tags(&[
        "wind-charge",
        "trapdoor",
        "fence-gate",
        "armor-stand",
        "items",
    ])
    .watch_fields(&["blocks", "signals", "projectiles", "items", "bodies"])
    // Pressure plate + lamp on floor.
    .row([5, 1, 2], "oak_pressure_plate dust lamp")
    // Stacked fence gate + top trapdoor + backstop stone.
    .row([5, 2, 2], "oak_fence_gate[facing=north,open=false]")
    .row(
        [5, 3, 2],
        "oak_trapdoor[facing=west,half=top,open=false] stone",
    )
    // Glass chimney keeping the armor stand and item centered during the drop.
    .up([4, 4, 2], "glass*2")
    .up([6, 4, 2], "glass*2")
    .up([5, 4, 1], "glass*2")
    .up([5, 4, 3], "glass*2")
    .entity([5.5, 4.0, 2.5], GRAVITY_STAND)
    .drop_item(2, [5.5, 4.2, 2.5], "iron_ingot", 1)
    .wind_charge(6, [1.5, 3.2, 2.5], [1.0, 0.0, 0.0], None)
    .is(5, [5, 1, 2], "oak_pressure_plate[powered=false]")
    .is(16, [5, 2, 2], "oak_fence_gate[open=true]")
    .is(16, [5, 3, 2], "oak_trapdoor[open=true]")
    .horizon(45)
}

/// Plot 11: Wind charge hits a waxed copper bulb flanked by lit candles,
/// extinguishing the candles and toggling the bulb in one burst.
fn wind_charge_candle_extinguish() -> Draft {
    wall_3x3(
        Draft::new(
            "phys_wind_charge_candle_extinguish",
            "projectiles",
            "Wind charge extinguishes candles & bulb",
            [10, 5, 5],
        )
        .doc(
            "A player wind charge bursts on a waxed copper bulb right behind a cluster of \
             four lit candles and beneath a lit candle, extinguishing the candles and \
             toggling the copper bulb.",
        )
        .tags(&["wind-charge", "candle", "copper-bulb", "comparator"])
        .as_authored(),
        6,
        1,
    )
    .row([6, 2, 2], "waxed_copper_bulb")
    .row([6, 3, 2], "candle[lit=true,candles=1]")
    .row([5, 1, 2], "stone")
    .row([5, 2, 2], "candle[lit=true,candles=4]")
    .row([7, 1, 2], "stone*2")
    .row([7, 2, 2], "comp:east dust")
    .watch_fields(&["blocks", "signals", "projectiles"])
    .wind_charge(2, [1.5, 2.6, 2.5], [1.0, 0.0, 0.0], None)
    .is(1, [5, 2, 2], "candle[lit=true,candles=4]")
    .horizon(30)
}

/// Plot 12: Arrow shot straight upward stalls at apex under gravity and drops
/// straight back down onto an oak pressure plate.
fn arrow_vertical_drop_plate() -> Draft {
    Draft::new(
        "phys_arrow_vertical_drop_plate",
        "projectiles",
        "Vertical arrow apex & plate drop",
        [8, 10, 5],
    )
    .doc(
        "An arrow fired straight upward ([0.0, 0.7, 0.0]) climbs under gravity and air \
         drag, reverses at its apex, and falls straight back onto an oak pressure plate.",
    )
    .tags(&["arrow", "ballistics", "gravity", "pressure-plate"])
    .watch_fields(&["blocks", "signals", "projectiles"])
    .row([3, 1, 2], "oak_pressure_plate dust lamp")
    .arrow(2, [3.5, 1.5, 2.5], [0.0, 0.7, 0.0], None)
    .is(10, [3, 1, 2], "oak_pressure_plate[powered=false]")
    .is(45, [3, 1, 2], "oak_pressure_plate[powered=true]")
    .is(45, [5, 1, 2], "redstone_lamp[lit=true]")
    .horizon(50)
}

/// Plot 13: Horizontal arrow flies sequentially through two parallel tripwire
/// lines spaced 4 blocks apart, timing the propagation delay between hooks.
fn arrow_double_tripwire() -> Draft {
    Draft::new(
        "phys_arrow_double_tripwire",
        "projectiles",
        "Arrow through double tripwire",
        [11, 4, 7],
    )
    .doc(
        "A fast low horizontal arrow passes sequentially through two parallel tripwire \
         lines spaced four blocks apart, recording the propagation delay between the two \
         hook pulses.",
    )
    .tags(&["arrow", "tripwire", "timing"])
    .as_authored()
    .watch_fields(&["blocks", "signals", "projectiles"])
    // Tripwire line 1 at x = 3.
    .col(
        [3, 1, 0],
        "stone tripwire_hook[facing=south,attached=true] \
         tripwire[attached=true,north=true,south=true]*3 \
         tripwire_hook[facing=north,attached=true] stone",
    )
    .row([2, 1, 6], "lamp")
    // Tripwire line 2 at x = 7 (4 blocks east).
    .col(
        [7, 1, 0],
        "stone tripwire_hook[facing=south,attached=true] \
         tripwire[attached=true,north=true,south=true]*3 \
         tripwire_hook[facing=north,attached=true] stone",
    )
    .row([8, 1, 6], "lamp")
    // East backstop.
    .up([9, 1, 3], "stone*2")
    .arrow(2, [2.0, 1.04, 3.5], [2.2, 0.05, 0.0], None)
    .is(1, [3, 1, 5], "tripwire_hook[attached=true,powered=false]")
    .is(1, [7, 1, 5], "tripwire_hook[attached=true,powered=false]")
    .horizon(35)
}

/// Plot 14: Arrow fired at an oak door is blocked while closed and passes
/// straight through to strike a target block once opened.
fn arrow_open_vs_closed_door() -> Draft {
    wall_3x3(
        Draft::new(
            "phys_arrow_open_vs_closed_door",
            "projectiles",
            "Arrow: closed vs open oak door",
            [10, 5, 5],
        )
        .doc(
            "An arrow shot at a closed oak door embeds in the door without reaching the \
             target behind it; opening the door via lever lets a second arrow fly clean \
             through to light the target lamp.",
        )
        .tags(&["arrow", "door", "target"]),
        7,
        1,
    )
    .row([5, 1, 2], "oak_door[facing=east,half=lower,open=false]")
    .row([5, 2, 2], "oak_door[facing=east,half=upper,open=false]")
    .row([5, 1, 3], "lever")
    .row([7, 2, 2], "target lamp")
    .watch_fields(&["blocks", "signals", "projectiles"])
    .arrow(2, [2.5, 2.5, 2.5], [1.5, 0.0, 0.0], None)
    .click([5, 1, 3], &[12])
    .arrow(18, [2.5, 2.5, 2.5], [1.5, 0.0, 0.0], None)
    .is(10, [5, 2, 2], "oak_door[open=false]")
    .is(10, [8, 2, 2], "redstone_lamp[lit=false]")
    .is(16, [5, 2, 2], "oak_door[open=true]")
    .is(26, [8, 2, 2], "redstone_lamp[lit=true]")
    .horizon(50)
}

/// Plot 15: Parallel arrows shot into a slime block wall vs a honey block wall
/// verifying embed behavior and honey's inset collision box.
fn arrow_slime_vs_honey() -> Draft {
    Draft::new(
        "phys_arrow_slime_vs_honey",
        "projectiles",
        "Arrow embed: slime vs honey",
        [10, 5, 7],
    )
    .doc(
        "Two identical arrows fire side by side into a slime_block wall and a honey_block \
         wall, verifying exact embed positions and honey's 1/16-block inset collision box.",
    )
    .tags(&["arrow", "slime", "honey", "ballistics"])
    .watch_fields(&["blocks", "projectiles"])
    .up([6, 1, 1], "slime_block*3")
    .up([7, 1, 1], "stone*3")
    .up([6, 1, 5], "honey_block*3")
    .up([7, 1, 5], "stone*3")
    .arrow(2, [2.0, 2.5, 1.5], [1.4, 0.05, 0.0], None)
    .arrow(2, [2.0, 2.5, 5.5], [1.4, 0.05, 0.0], None)
    .horizon(30)
}

/// Plot 16: Parallel arrows flying through a dry bottom slab lane vs a sealed
/// waterlogged bottom slab lane.
fn arrow_waterlogged_slab() -> Draft {
    Draft::new(
        "phys_arrow_waterlogged_slab",
        "projectiles",
        "Arrow through waterlogged slab",
        [13, 5, 7],
    )
    .doc(
        "Two identical arrows fly through matching bottom smooth-stone slab troughs framed \
         by open oak fence gates: the dry lane zips across while the waterlogged lane \
         applies underwater drag and drops the arrow early.",
    )
    .tags(&["arrow", "waterlogged", "drag", "ballistics"])
    .as_authored()
    .watch_fields(&["blocks", "projectiles"])
    // North lane (z = 1, dry bottom slabs).
    .row(
        [2, 1, 1],
        "oak_fence_gate[facing=east,open=true] \
         smooth_stone_slab[type=bottom,waterlogged=false]*6 \
         oak_fence_gate[facing=east,open=true]",
    )
    .up([11, 1, 1], "stone*3")
    // South lane (z = 5, sealed waterlogged bottom slabs).
    .row([2, 1, 4], "glass*8")
    .row([2, 1, 6], "glass*8")
    .row(
        [2, 1, 5],
        "oak_fence_gate[facing=east,open=true] \
         smooth_stone_slab[type=bottom,waterlogged=true]*6 \
         oak_fence_gate[facing=east,open=true]",
    )
    .up([11, 1, 5], "stone*3")
    .arrow(2, [1.5, 1.78, 1.5], [1.2, 0.04, 0.0], None)
    .arrow(2, [1.5, 1.78, 5.5], [1.2, 0.04, 0.0], None)
    .horizon(35)
}

/// Plot 17: Three parallel oak boats pushed by pistons across blue_ice,
/// packed_ice, and stone runways.
fn boat_ice_piston_launch() -> Draft {
    let mut draft = Draft::new(
        "phys_boat_ice_piston_launch",
        "entities",
        "Boat piston slide: blue vs packed ice vs stone",
        [13, 3, 9],
    )
    .doc(
        "Three oak boats launched simultaneously by pistons slide across 3-wide strips of \
         blue_ice, packed_ice, and stone, comparing surface slipperiness and deceleration.",
    )
    .tags(&["entities", "boat", "ice", "piston", "friction"])
    .watch_fields(&["blocks", "bodies"]);
    for z in 0..=2 {
        draft = draft.row([2, 0, z], "blue_ice*10");
    }
    for z in 3..=5 {
        draft = draft.row([3, 0, z], "packed_ice*9");
    }
    for z in 6..=8 {
        draft = draft.row([4, 0, z], "stone*8");
    }
    draft
        .row([0, 1, 1], "lever piston:east")
        .row([12, 1, 1], "stone")
        .row([1, 1, 4], "lever piston:east")
        .row([12, 1, 4], "stone")
        .row([2, 1, 7], "lever piston:east")
        .row([12, 1, 7], "stone")
        // Staggered x cells (2, 3, 4) for unique entity UUIDs.
        .entity([2.7, 1.0, 1.5], REST_BOAT)
        .entity([3.7, 1.0, 4.5], REST_BOAT)
        .entity([4.7, 1.0, 7.5], REST_BOAT)
        .click([0, 1, 1], &[4])
        .click([1, 1, 4], &[4])
        .click([2, 1, 7], &[4])
        .horizon(60)
}

/// Plot 18: Two stacked armor stands dropped onto a light weighted pressure
/// plate (power=2) then pushed south off the plate at head height.
fn stand_stacked_drop() -> Draft {
    Draft::new(
        "phys_stand_stacked_drop",
        "entities",
        "Two stands drop onto weighted plate",
        [8, 7, 5],
    )
    .doc(
        "Two armor stands are summoned onto a closed top oak trapdoor, then dropped \
         together onto a light weighted pressure plate (outputting power 2) before a \
         head-height piston shoves both stands off the plate.",
    )
    .tags(&[
        "entities",
        "armor-stand",
        "pressure-plate",
        "piston",
        "analog",
    ])
    .watch_fields(&["blocks", "signals", "bodies"])
    .row([0, 1, 2], "lever piston:east . light_weighted_pressure_plate dust*2 lamp")
    .row(
        [2, 3, 2],
        "stone oak_trapdoor[facing=west,half=top,open=false]",
    )
    .row([2, 4, 2], "lever")
    .col([3, 1, 0], "stone glass")
    .col([3, 2, 0], "lever piston:south")
    .entity(
        [2.5, 1.0, 2.5],
        r#"{id:"minecraft:armor_stand",NoGravity:0b,OnGround:1b,Health:20.0f,Motion:[0.0d,-0.0784000015258789d,0.0d]}"#,
    )
    .entity(
        [3.5, 4.0, 2.5],
        r#"{id:"minecraft:armor_stand",NoGravity:0b,OnGround:1b,Health:20.0f,Motion:[0.0d,-0.0784000015258789d,0.0d]}"#,
    )
    .click([0, 1, 2], &[4, 14])
    .click([2, 4, 2], &[12])
    .click([3, 2, 0], &[32])
    .is(3, [3, 1, 2], "light_weighted_pressure_plate[power=0]")
    .is(28, [3, 1, 2], "light_weighted_pressure_plate[power=2]")
    .is(28, [4, 1, 2], &wire(2))
    .is(56, [3, 1, 2], "light_weighted_pressure_plate[power=0]")
    .horizon(60)
}

/// Plot 19: Side-by-side soul_sand upward bubble column pushing a dropped item
/// UP vs magma_block downward whirlpool pulling a dropped item DOWN.
fn item_magma_vs_soul_column() -> Draft {
    let mut draft = Draft::new(
        "phys_item_magma_vs_soul_column",
        "entities",
        "Item: soul vs magma bubble column",
        [9, 8, 3],
    )
    .doc(
        "Side-by-side glass bubble columns compare soul_sand (drag=false) lifting a \
         dropped iron ingot upward against magma_block (drag=true) dragging a dropped \
         gold ingot downward.",
    )
    .tags(&["entities", "items", "fluids", "bubble-column"])
    .as_authored()
    .watch_fields(&["blocks", "items"])
    .up([2, 1, 1], "soul_sand bubble_column[drag=false]*4")
    .up([6, 1, 1], "magma_block bubble_column[drag=true]*4");
    for y in 1..=5 {
        draft = draft
            .row([1, y, 1], "glass")
            .row([3, y, 1], "glass")
            .row([2, y, 0], "glass")
            .row([2, y, 2], "glass")
            .row([5, y, 1], "glass")
            .row([7, y, 1], "glass")
            .row([6, y, 0], "glass")
            .row([6, y, 2], "glass");
    }
    draft
        .drop_item(4, [2.5, 2.25, 1.5], "iron_ingot", 1)
        .drop_item(4, [6.5, 5.5, 1.5], "gold_ingot", 1)
        .horizon(55)
}

/// Plot 20: 90-degree L-turn water-over-blue-ice item highway with a honey
/// block corner bumper feeding a hopper.
fn item_ice_corner_turn() -> Draft {
    let mut draft = Draft::new(
        "phys_item_ice_corner_turn",
        "entities",
        "Blue ice L-turn honey bumper highway",
        [9, 4, 9],
    )
    .doc(
        "A dropped item rides a water-over-blue-ice stream east across a stone pressure \
         plate separator, bounces into a honey_block corner bumper, and turns 90 degrees \
         south down a second blue-ice water stream into a hopper.",
    )
    .tags(&["entities", "items", "fluids", "ice", "honey", "hopper"])
    .watch_fields(&["blocks", "inventories", "items"]);
    // Solid base on y = 1.
    for z in 0..=7 {
        draft = draft.row([0, 1, z], "stone*8");
    }
    // Blue-ice L-track + hopper on y = 1.
    draft = draft
        .row([1, 1, 1], "blue_ice*6")
        .col([6, 1, 2], "blue_ice*4 hopper:down")
        .items([6, 1, 6], &[])
        // Channel walls on y = 2.
        .row([0, 2, 0], "stone*8")
        .row([0, 2, 1], "stone")
        .row([7, 2, 1], "honey_block")
        .row([0, 2, 2], "stone*6")
        .col([5, 2, 2], "stone*6")
        .col([7, 2, 2], "stone*6")
        .row([6, 2, 7], "stone")
        // Segment 1 (eastbound water + stone_pressure_plate separator).
        .row(
            [1, 2, 1],
            "water[level=0] water[level=1] water[level=2] water[level=3] stone_pressure_plate",
        )
        // Segment 2 (southbound water from corner source over blue_ice into hopper).
        .col(
            [6, 2, 1],
            "water[level=0] water[level=1] water[level=2] water[level=3] \
             water[level=4] water[level=5]",
        )
        .drop_item(4, [1.25, 2.2, 1.5], "diamond", 2)
        .horizon(100);
    draft
}

/// Plot 21: Four parallel water troughs testing water-stopping blocks
/// (`oak_sign`, `oak_fence_gate[open=true]`, `stone_pressure_plate`) vs
/// washing away `redstone_wire`.
fn fluid_water_cauldron_trough() -> Draft {
    Draft::new(
        "phys_fluid_water_cauldron_trough",
        "fluids",
        "Water stoppers vs redstone wire",
        [10, 3, 9],
    )
    .doc(
        "Four parallel enclosed water troughs release simultaneously: oak_sign, an open \
         oak_fence_gate, and stone_pressure_plate all block the water stream cleanly, \
         while redstone_wire is washed away and flooded.",
    )
    .tags(&["fluids", "water", "power"])
    .watch_fields(&["blocks", "signals"])
    .row([0, 1, 0], "stone*10")
    .row([0, 1, 2], "stone*10")
    .row([0, 1, 4], "stone*10")
    .row([0, 1, 6], "stone*10")
    .row([0, 1, 8], "stone*10")
    // Lane 1 (z = 1): oak_sign blocks water.
    .row(
        [0, 1, 1],
        "stone water[level=0] stone . oak_sign[rotation=0] . . . . stone",
    )
    // Lane 2 (z = 3): open oak_fence_gate blocks water.
    .row(
        [0, 1, 3],
        "stone water[level=0] stone . oak_fence_gate[facing=east,open=true] . . . . stone",
    )
    // Lane 3 (z = 5): stone_pressure_plate blocks water.
    .row(
        [0, 1, 5],
        "stone water[level=0] stone . stone_pressure_plate . . . . stone",
    )
    // Lane 4 (z = 7): redstone_wire gets washed away.
    .row([0, 1, 7], "stone water[level=0] stone . dust . . . . stone")
    .dig(4, [2, 1, 1])
    .dig(4, [2, 1, 3])
    .dig(4, [2, 1, 5])
    .dig(4, [2, 1, 7])
    .is(50, [3, 1, 1], "water[level=2]")
    .is(50, [4, 1, 1], "oak_sign")
    .is(50, [5, 1, 1], "air")
    .is(50, [4, 1, 3], "oak_fence_gate[open=true]")
    .is(50, [5, 1, 3], "air")
    .is(50, [4, 1, 5], "stone_pressure_plate")
    .is(50, [5, 1, 5], "air")
    .is(50, [4, 1, 7], "water[level=3]")
    .is(50, [5, 1, 7], "water[level=4]")
    .horizon(60)
}

/// Plot 22: Sand falling through a cobweb slows dramatically before hitting the
/// floor inside the cobweb and breaking into a dropped item, compared beside a
/// free-falling sand control lane.
fn fall_sand_through_cobweb() -> Draft {
    Draft::new(
        "phys_fall_sand_through_cobweb",
        "fluids",
        "Falling sand slowed by cobweb",
        [6, 16, 3],
    )
    .doc(
        "Two sand blocks drop simultaneously from y=14: the east control lands intact on \
         the floor immediately, while the west sand enters a cobweb at y=1, slows to a \
         crawl, and eventually breaks into a dropped sand item.",
    )
    .tags(&["falling", "cobweb", "entities", "items"])
    .watch_fields(&["blocks", "bodies"])
    .row([2, 1, 1], "cobweb")
    .row([2, 13, 1], "stone . stone")
    .row([2, 14, 1], "sand . sand")
    .dig(4, [2, 13, 1])
    .dig(4, [4, 13, 1])
    .is(3, [2, 14, 1], "sand")
    .is(50, [4, 1, 1], "sand")
    .horizon(160)
}

/// Plot 23: Classic horizontal triple sticky-piston extender: extends a block
/// 3 cells east and retracts all three pistons and the block completely back to
/// flush on a single lever toggle cycle.
fn mach_triple_extender_horiz() -> Draft {
    Draft::new(
        "phys_mach_triple_extender_horiz",
        "machines",
        "Horizontal triple piston extender",
        [12, 4, 10],
    )
    .doc(
        "Three horizontal sticky pistons extend an oak_planks block three cells east on \
         rising edge, then execute a full six-stage retraction (three ordered retractions \
         interleaved with three falling-edge grab pulses) returning flush to rest.",
    )
    .tags(&["piston", "repeater", "comparator", "timing"])
    .watch_fields(&["blocks", "signals"])
    // Master lever + un-delayed vertical spine on x = 0.
    .col([0, 1, 0], "dust*6 lever dust*3")
    // Piston row on z = 4: P1@4, P2@5, P3@6, B@7 (extends B to x = 10).
    .row([4, 1, 4], "sticky:east sticky:east sticky:east oak_planks")
    // --- South side (z = 5..=9): main extension & ordered retraction drives ---
    // P1 (x = 4): fast ON (+4 gt) via z = 6; slow OFF (+32 gt) via z = 8 -> z = 7 -> z = 6.
    .row([1, 1, 6], "dust rep:east:1 dust*3")
    .row([4, 1, 5], "rep:north:1")
    .row([1, 1, 8], "dust rep:east:4 rep:east:4 rep:east:4 dust")
    .row([5, 1, 7], "rep:north:3")
    // Shared south bus on z = 9 (isolated from [5, 1, 8] via rep:east:1 at [5, 1, 9]).
    .row([1, 1, 9], "dust*4 rep:east:1 dust*5")
    // P2 (x = 6): symmetric +14 gt ON / +14 gt OFF.
    .col([6, 1, 5], "rep:north:4 rep:north:1 dust rep:north:1")
    // P3 (x = 8): slow ON (+20 gt) & fast OFF (+8 gt) via subtracting comparator.
    .col(
        [8, 1, 5],
        "comp:north:sub rep:north:2 rep:north:3 rep:north:3",
    )
    .row([9, 1, 5], "rep:west:1 dust")
    .col([10, 1, 6], "wtorch:north stone dust")
    // --- North side (z = 0..=3): falling-edge detector + 3 grab pulses (R3, R5, R6) ---
    // Falling-edge monostable delayed by +8 gt -> [5, 1, 0] pulses t_off + 12..18.
    .row(
        [1, 1, 0],
        "rep:east:4 dust rep:east:4 comp:east:sub dust rep:east:3 dust rep:east:4 rep:east:4 stone",
    )
    .col([2, 1, 1], "dust dust")
    .row([3, 1, 2], "dust dust")
    .row([4, 1, 1], "rep:north:1")
    // R3 grab pulse -> x = 7 (t_off + 20..26, pulls B: 9 -> 8).
    .col([7, 1, 1], "dust dust rep:south:1")
    // R5 grab pulse -> x = 5 (t_off + 36..42, pulls P3: 7 -> 6).
    .col([5, 1, 1], "rep:south:4 rep:south:4 rep:south:4")
    // R6 grab pulse -> x = 6 (t_off + 52..58, pulls B: 8 -> 7) bridging cleanly over [7, 1, 1].
    .row([6, 1, 1], "stone")
    .row([8, 1, 1], "stone*3")
    .row([7, 2, 1], "stone")
    .row([10, 2, 0], "dust")
    .row([6, 2, 1], "dust . dust rep:west:4 dust")
    .row([7, 3, 1], "dust")
    .col([6, 1, 2], "rep:south:4 rep:south:1")
    .click([0, 1, 6], &[4, 34])
    .is(3, [7, 1, 4], "oak_planks")
    .is(3, [10, 1, 4], "air")
    .is(30, [10, 1, 4], "oak_planks")
    .is(100, [7, 1, 4], "oak_planks")
    .is(100, [10, 1, 4], "air")
    .is(100, [4, 1, 4], "sticky_piston[extended=false]")
    .is(100, [5, 1, 4], "sticky_piston[extended=false]")
    .is(100, [6, 1, 4], "sticky_piston[extended=false]")
    .horizon(105)
}

/// Plot 24: Pure-redstone lever-gated 4-gt comparator subtraction clock driving
/// a 3-bit waxed copper bulb counter (Compiled and JIT eligible).
fn mach_comparator_sub_clock() -> Draft {
    Draft::new(
        "phys_mach_comparator_sub_clock",
        "machines",
        "Comparator sub clock -> bulb counter",
        [13, 2, 5],
    )
    .doc(
        "A lever-gated 2-redstone-tick comparator subtraction clock emits clean 13-to-0 \
         pulses into a 3-bit waxed copper bulb binary counter with parallel lamp readouts.",
    )
    .tags(&["comparator", "clock", "copper-bulb", "memory", "lamp"])
    .watch_fields(&["blocks", "signals"])
    .row(
        [0, 1, 1],
        "lever comp:east:sub dust*3 waxed_copper_bulb comp:east \
         waxed_copper_bulb comp:east waxed_copper_bulb comp:east lamp",
    )
    .row([1, 1, 2], "dust dust")
    .row([5, 1, 2], "comp:south . comp:south . comp:south")
    .row([5, 1, 3], "lamp . lamp . lamp")
    .click([0, 1, 1], &[4, 36])
    .is(3, [5, 1, 1], "waxed_copper_bulb[lit=false]")
    .is(3, [7, 1, 1], "waxed_copper_bulb[lit=false]")
    .is(3, [9, 1, 1], "waxed_copper_bulb[lit=false]")
    .horizon(50)
}

/// Plot 25: Pure-redstone 4-to-1 multiplexer with 2 select levers (`s0`, `s1`)
/// and 4 data levers (`d0..d3`), testing all four selector combinations
/// (Compiled and JIT eligible).
fn mach_redstone_mux_4to1() -> Draft {
    Draft::new(
        "phys_mach_redstone_mux_4to1",
        "machines",
        "Pure-redstone 4-to-1 multiplexer",
        [12, 4, 10],
    )
    .doc(
        "A two-stage subtracting-comparator 4-to-1 multiplexer selects among four input \
         levers (d0..d3) using select levers s0 and s1, verifying every selector state \
         blocks unselected channels and passes the chosen channel to the output lamp.",
    )
    .tags(&["comparator", "logic", "mux", "torch", "lamp"])
    .watch_fields(&["blocks", "signals"])
    // Four data input channels on y = 1 at z = 0, 3, 6, 9.
    .row([0, 1, 0], "lever dust comp:east:sub dust*3")
    .row([0, 1, 3], "lever dust*3 comp:east:sub dust")
    .row([0, 1, 6], "lever dust comp:east:sub dust*3")
    .row([0, 1, 9], "lever dust*3 comp:east:sub dust")
    // Stage 1 output combiners -> Stage 2 comparators C_A and C_B.
    .col([5, 1, 1], "dust dust")
    .row([6, 1, 2], "rep:east:1 comp:east:sub dust*2")
    .col([5, 1, 7], "dust dust")
    .row([6, 1, 7], "rep:east:1 comp:east:sub dust*2")
    // Final output OR bus -> repeater -> output lamp at [11, 1, 4].
    .col([9, 1, 3], "dust*4")
    .row([10, 1, 4], "rep:east:1 lamp")
    // Stage 1 selector s0 (lever at [2, 3, 5]) blocking d0/d2 when s0=1, d1/d3 when s0=0.
    .col([2, 1, 1], "rep:north:1 stone")
    .col([2, 1, 7], "rep:north:1 stone")
    .col([2, 2, 2], "dust stone*5 dust stone")
    .col([2, 3, 3], "dust dust lever dust dust")
    .row([3, 2, 5], "wtorch:east dust")
    .row([4, 1, 4], "rep:north:1")
    .row([4, 1, 5], "stone")
    .row([4, 2, 6], "stone")
    .row([4, 3, 6], "dust")
    .row([4, 1, 7], "stone")
    .row([4, 2, 7], "dust stone")
    .row([4, 1, 8], "rep:south:1")
    // Stage 2 selector s1 (lever at [7, 2, 4]) blocking Pair A when s1=1, Pair B when s1=0.
    .col([7, 1, 3], "rep:north:1 stone wtorch:south rep:south:1")
    .row([7, 2, 4], "lever")
    // Exercise all 4 selector combinations (s1, s0) = 00, 01, 10, 11.
    // 00: toggle d0 ON then OFF, then leave d0 ON to prove 01 blocks it.
    .click([0, 1, 0], &[4, 18, 26])
    // 01: assert s0 at 22, toggle d1 ON at 34.
    .click([2, 3, 5], &[22, 44, 64])
    .click([0, 1, 3], &[34])
    // 10: assert s1 at 44 (while s0 drops), toggle d2 ON at 54.
    .click([7, 2, 4], &[44])
    .click([0, 1, 6], &[54])
    // 11: re-assert s0 at 64, toggle d3 ON at 78.
    .click([0, 1, 9], &[78])
    .is(3, [11, 1, 4], "redstone_lamp[lit=false]")
    .is(14, [11, 1, 4], "redstone_lamp[lit=true]")
    .is(32, [11, 1, 4], "redstone_lamp[lit=false]")
    .is(42, [11, 1, 4], "redstone_lamp[lit=true]")
    .is(54, [11, 1, 4], "redstone_lamp[lit=false]")
    .is(62, [11, 1, 4], "redstone_lamp[lit=true]")
    .is(78, [11, 1, 4], "redstone_lamp[lit=false]")
    .is(88, [11, 1, 4], "redstone_lamp[lit=true]")
    .horizon(92)
}
