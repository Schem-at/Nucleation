//! Item, mob and body physics parity plots for category `"entities"`.
//!
//! Every plot starts at rest (quiet across Vanilla's 40 `REST_TICKS`) and enables
//! the relevant entity capture channels (`items`, `bodies`, `inventories`,
//! `signals`, `blocks`) for tick-by-tick parity comparison.

use super::generate::Draft;

/// Every entity, item and body physics plot.
pub(super) fn all() -> Vec<Draft> {
    let mut plots = Vec::new();
    plots.extend(item_transport());
    plots.extend(hopper_suction());
    plots.extend(item_mechanics());
    plots.extend(bodies_and_mobs());
    plots
}

fn wire(power: u8) -> String {
    format!("redstone_wire[power={power}]")
}

/// Water streams, ice slipperiness and honey/chest alignment.
fn item_transport() -> Vec<Draft> {
    // 1. 7-block water stream pushing a dropped item into a hopper at the end.
    let water_stream = Draft::new(
        "item_water_stream_flow",
        "entities",
        "Item: water stream",
        [11, 4, 3],
    )
    .doc(
        "A dropped item floats along a 7-block water stream and is collected by the hopper at the \
         end of the channel.",
    )
    .tags(&["entities", "items", "fluids", "hopper"])
    .row([0, 1, 0], "stone*10")
    .row([0, 1, 2], "stone*10")
    .row([0, 2, 0], "stone*10")
    .row([0, 2, 2], "stone*10")
    .row([0, 1, 1], "stone*8 hopper:down stone")
    .row(
        [0, 2, 1],
        "stone water[level=0] water[level=1] water[level=2] water[level=3] \
         water[level=4] water[level=5] water[level=6] water[level=7] stone",
    )
    .items([8, 1, 1], &[])
    .drop_item(4, [1.5, 2.25, 1.5], "iron_ingot", 3)
    .watch_fields(&["blocks", "inventories", "items"])
    .horizon(90);

    // 2. Blue ice (0.989 friction) vs packed ice (0.98 friction) runway comparison.
    let blue_ice_slide = Draft::new(
        "item_blue_ice_slide",
        "entities",
        "Item: blue vs packed ice",
        [13, 4, 5],
    )
    .doc(
        "Parallel water-launched runways compare blue ice (slipperiness 0.989) against packed ice \
         (0.98). A stone pressure plate holds back each stream without catching the items.",
    )
    .tags(&["entities", "items", "fluids", "ice", "hopper"])
    .row([0, 1, 0], "stone*13")
    .row([0, 1, 2], "stone*13")
    .row([0, 1, 4], "stone*13")
    .row([0, 2, 0], "stone*13")
    .row([0, 2, 2], "stone*13")
    .row([0, 2, 4], "stone*13")
    // North lane (z = 1): blue ice
    .row([0, 1, 1], "stone blue_ice*10 hopper:down stone")
    .row(
        [0, 2, 1],
        "stone water[level=0] water[level=1] water[level=2] stone_pressure_plate",
    )
    .row([12, 2, 1], "stone")
    // South lane (z = 3): packed ice
    .row([0, 1, 3], "stone packed_ice*10 hopper:down stone")
    .row(
        [0, 2, 3],
        "stone water[level=0] water[level=1] water[level=2] stone_pressure_plate",
    )
    .row([12, 2, 3], "stone")
    .items([11, 1, 1], &[])
    .items([11, 1, 3], &[])
    .drop_item(4, [1.25, 2.1, 1.5], "iron_ingot", 1)
    .drop_item(4, [1.25, 2.1, 3.5], "gold_ingot", 1)
    .watch_fields(&["blocks", "inventories", "items"])
    .horizon(90);

    // 3. L-bend water aligner pressing an item against a chest & honey_block edge into a hopper.
    let honey_align = Draft::new(
        "item_honey_align",
        "entities",
        "Item: honey & chest align",
        [7, 4, 5],
    )
    .doc(
        "Water carries an item south into a chest's inset face (1/16 block) and then east along \
         honey blocks before dropping cleanly into the hopper.",
    )
    .tags(&["entities", "items", "fluids", "honey", "hopper"])
    .row([0, 1, 0], "stone*7")
    .row([0, 1, 1], "stone*7")
    .row([0, 1, 2], "stone packed_ice*3 hopper:down stone*2")
    .row([0, 1, 3], "stone*7")
    .row([0, 1, 4], "stone*7")
    .row([0, 2, 0], "stone*7")
    .row([0, 2, 1], "stone water[level=0] stone*5")
    .row(
        [0, 2, 2],
        "stone water[level=1] water[level=2] water[level=3] water[level=4] stone*2",
    )
    .row(
        [0, 2, 3],
        "stone chest[facing=north,type=single] honey_block*3 stone*2",
    )
    .row([0, 2, 4], "stone*7")
    .items([1, 2, 3], &[])
    .items([4, 1, 2], &[])
    .drop_item(4, [1.5, 2.25, 1.5], "iron_ingot", 1)
    .watch_fields(&["blocks", "inventories", "items"])
    .horizon(70);

    vec![water_stream, blue_ice_slide, honey_align]
}

/// Hopper suction through non-full-height blocks vs blocking by full cubes.
fn hopper_suction() -> Vec<Draft> {
    vec![
        // 4. Bottom slab permits hopper suction; full stone blocks it.
        Draft::new(
            "item_hopper_through_slab",
            "entities",
            "Hopper through slab",
            [7, 4, 3],
        )
        .doc(
            "A hopper sucks items straight through a bottom smooth-stone slab, whereas a full \
             stone cube above it blocks item pickup.",
        )
        .tags(&["entities", "items", "hopper"])
        .up([1, 1, 1], "hopper:down smooth_stone_slab[type=bottom]")
        .up([5, 1, 1], "hopper:down stone")
        .items([1, 1, 1], &[])
        .items([5, 1, 1], &[])
        .drop_item(4, [1.5, 2.75, 1.5], "iron_ingot", 3)
        .drop_item(4, [5.5, 3.25, 1.5], "gold_ingot", 3)
        .check(r#"{"tick":39,"expect":"items","region":[[1,1,1],[1,1,1]],"items":{"minecraft:iron_ingot":3}}"#)
        .check(r#"{"tick":39,"expect":"items","region":[[5,1,1],[5,1,1]],"items":{}}"#)
        .watch_fields(&["blocks", "inventories", "items"])
        .horizon(40),
        // 5. Soul sand and mud (collision height 14/16 < 1.0) both allow hopper suction.
        Draft::new(
            "item_hopper_through_soul_sand",
            "entities",
            "Hopper through soul sand & mud",
            [7, 4, 3],
        )
        .doc(
            "Both soul sand and mud have 14/16 collision height, so a hopper directly underneath \
             pulls dropped items through either block.",
        )
        .tags(&["entities", "items", "hopper"])
        .up([1, 1, 1], "hopper:down soul_sand")
        .up([5, 1, 1], "hopper:down mud")
        .items([1, 1, 1], &[])
        .items([5, 1, 1], &[])
        .drop_item(4, [1.5, 3.1, 1.5], "quartz", 2)
        .drop_item(4, [5.5, 3.1, 1.5], "clay_ball", 2)
        .check(r#"{"tick":39,"expect":"items","region":[[1,1,1],[1,1,1]],"items":{"minecraft:quartz":2}}"#)
        .check(r#"{"tick":39,"expect":"items","region":[[5,1,1],[5,1,1]],"items":{"minecraft:clay_ball":2}}"#)
        .watch_fields(&["blocks", "inventories", "items"])
        .horizon(40),
        // 6. Carpet (1/16 height) resting on a hopper allows pickup.
        Draft::new(
            "item_hopper_through_carpet",
            "entities",
            "Hopper through carpet",
            [5, 4, 3],
        )
        .doc("An item dropped on white carpet over a hopper is pulled through into the hopper.")
        .tags(&["entities", "items", "hopper"])
        .up([2, 1, 1], "hopper:down white_carpet")
        .items([2, 1, 1], &[])
        .drop_item(4, [2.5, 2.5, 1.5], "white_wool", 4)
        .check(r#"{"tick":39,"expect":"items","region":[[2,1,1],[2,1,1]],"items":{"minecraft:white_wool":4}}"#)
        .watch_fields(&["blocks", "inventories", "items"])
        .horizon(40),
    ]
}

/// Weighted plates, pistons, slime bounce, bubble columns, hazards, cobwebs & merging.
fn item_mechanics() -> Vec<Draft> {
    // 11. Soul sand bubble column lifting an item up into a tripwire.
    let mut bubble_up = Draft::new(
        "item_bubble_column_up",
        "entities",
        "Item: bubble column lift",
        [7, 9, 3],
    )
    .doc(
        "An item dropped near the base of a soul-sand upward bubble column rockets to the surface \
         and triggers the tripwire spanning the top.",
    )
    .tags(&["entities", "items", "fluids", "tripwire"])
    .as_authored()
    .up([2, 1, 1], "soul_sand bubble_column[drag=false]*4")
    .row(
        [0, 6, 1],
        "stone tripwire_hook[facing=east,attached=true] \
         tripwire[attached=true,east=true,west=true] \
         tripwire_hook[facing=west,attached=true] stone lamp",
    )
    .drop_item(4, [2.5, 2.25, 1.5], "stone", 1)
    .is(3, [3, 6, 1], "tripwire_hook[attached=true,powered=false]")
    .watch_fields(&["blocks", "items"])
    .horizon(50);
    for y in 1..=5 {
        bubble_up = bubble_up
            .row([1, y, 1], "glass")
            .row([3, y, 1], "glass")
            .row([2, y, 0], "glass")
            .row([2, y, 2], "glass");
    }

    vec![
        // 7. Light weighted pressure plate analog ladder 1 -> 2 -> 3 with distinct items.
        Draft::new(
            "item_weighted_plate_light",
            "entities",
            "Light weighted plate 1-2-3",
            [7, 3, 3],
        )
        .doc(
            "Three distinct item types dropped onto a light weighted pressure plate do not merge, \
             stepping its analog redstone output from 1 to 2 to 3.",
        )
        .tags(&["entities", "items", "pressure-plate", "analog"])
        .row([1, 1, 1], "light_weighted_pressure_plate dust*4")
        .drop_item(4, [1.5, 1.25, 1.5], "stone", 1)
        .drop_item(16, [1.5, 1.25, 1.5], "dirt", 1)
        .drop_item(32, [1.5, 1.25, 1.5], "cobblestone", 1)
        .is(14, [1, 1, 1], "light_weighted_pressure_plate[power=1]")
        .is(14, [2, 1, 1], &wire(1))
        .is(30, [1, 1, 1], "light_weighted_pressure_plate[power=2]")
        .is(30, [2, 1, 1], &wire(2))
        .is(48, [1, 1, 1], "light_weighted_pressure_plate[power=3]")
        .is(48, [2, 1, 1], &wire(3))
        .watch_fields(&["blocks", "signals", "items"])
        .horizon(55),
        // 8. Heavy weighted pressure plate outputs power 1 for 1..10 entities.
        Draft::new(
            "item_weighted_plate_heavy",
            "entities",
            "Heavy weighted plate",
            [6, 3, 3],
        )
        .doc(
            "A heavy weighted pressure plate scales at 10 entities per signal level: one item \
             outputs power 1, and adding two more distinct stacks keeps it at 1.",
        )
        .tags(&["entities", "items", "pressure-plate", "analog"])
        .row([1, 1, 1], "heavy_weighted_pressure_plate dust*3")
        .drop_item(4, [1.5, 1.25, 1.5], "iron_ingot", 1)
        .drop_item(16, [1.5, 1.25, 1.5], "gold_ingot", 1)
        .drop_item(16, [1.5, 1.25, 1.5], "copper_ingot", 1)
        .is(14, [1, 1, 1], "heavy_weighted_pressure_plate[power=1]")
        .is(14, [2, 1, 1], &wire(1))
        .is(34, [1, 1, 1], "heavy_weighted_pressure_plate[power=1]")
        .watch_fields(&["blocks", "signals", "items"])
        .horizon(40),
        // 9. Horizontal piston pushes a resting item onto a wooden pressure plate.
        Draft::new(
            "item_piston_push",
            "entities",
            "Piston pushes item",
            [8, 3, 3],
        )
        .doc(
            "An extending piston shoves a dropped item horizontally across smooth stone onto an \
             oak pressure plate, lighting the lamp.",
        )
        .tags(&["entities", "items", "piston", "pressure-plate"])
        .row(
            [0, 1, 1],
            "lever piston:east . oak_pressure_plate dust lamp",
        )
        .drop_item(4, [2.5, 1.0, 1.5], "stone", 1)
        .click([0, 1, 1], &[10, 26])
        .is(9, [3, 1, 1], "oak_pressure_plate[powered=false]")
        .is(20, [3, 1, 1], "oak_pressure_plate[powered=true]")
        .is(20, [5, 1, 1], "redstone_lamp[lit=true]")
        .is(36, [3, 1, 1], "oak_pressure_plate[powered=true]")
        .watch_fields(&["blocks", "items"])
        .horizon(45),
        // 10. Sticky piston + slime block launches an item vertically upward.
        Draft::new(
            "item_slime_bounce",
            "entities",
            "Slime block item launch",
            [5, 12, 3],
        )
        .doc(
            "A sticky piston pushing a slime block upward launches a resting item high into the \
             air before gravity brings it back down.",
        )
        .tags(&["entities", "items", "piston", "slime"])
        .row([1, 1, 1], "lever sticky:up")
        .row([2, 2, 1], "slime_block")
        .drop_item(4, [2.5, 3.0, 1.5], "slime_ball", 1)
        .click([1, 1, 1], &[10, 20])
        .is(16, [2, 1, 1], "sticky_piston[extended=true]")
        .is(28, [2, 1, 1], "sticky_piston[extended=false]")
        .watch_fields(&["blocks", "items"])
        .horizon(65),
        bubble_up,
        // 12. Item dropped into enclosed lava burns and despawns immediately.
        Draft::new(
            "item_lava_destroy",
            "entities",
            "Item burned in lava",
            [5, 4, 3],
        )
        .doc(
            "A dropped item falling into lava takes fire damage and disappears within a few ticks.",
        )
        .tags(&["entities", "items", "fluids"])
        .as_authored()
        .row([1, 1, 0], "stone*3")
        .row([1, 1, 2], "stone*3")
        .row([1, 1, 1], "stone lava[level=0] stone")
        .drop_item(4, [2.5, 2.25, 1.5], "oak_planks", 1)
        .watch_fields(&["blocks", "items"])
        .horizon(30),
        // 13. Item contacting a cactus (top and side) is destroyed immediately.
        Draft::new(
            "item_cactus_destroy",
            "entities",
            "Item destroyed by cactus",
            [5, 5, 5],
        )
        .doc(
            "Items touching a cactus—whether landing on its 15/16 top or grazing its side—are \
             destroyed immediately.",
        )
        .tags(&["entities", "items"])
        .as_authored()
        .up([2, 1, 2], "sand cactus[age=0]")
        .drop_item(4, [2.5, 3.25, 2.5], "stone", 1)
        .drop_item(12, [1.93, 2.5, 2.5], "dirt", 1)
        .watch_fields(&["blocks", "items"])
        .horizon(30),
        // 14. Free-fall vs cobweb-arrested fall onto oak pressure plates.
        Draft::new(
            "item_cobweb_slow_fall",
            "entities",
            "Item: cobweb fall arrest",
            [7, 7, 3],
        )
        .doc(
            "Two items drop simultaneously from the same height: the open lane reaches its oak \
             pressure plate immediately while the cobweb lane is caught and creeps downward.",
        )
        .tags(&["entities", "items", "cobweb", "pressure-plate"])
        .row([1, 1, 1], "oak_pressure_plate")
        .row([1, 1, 2], "lamp")
        .row([5, 1, 1], "oak_pressure_plate")
        .row([5, 1, 2], "lamp")
        .row([5, 2, 1], "cobweb")
        .drop_item(4, [1.5, 4.5, 1.5], "stone", 1)
        .drop_item(4, [5.5, 4.5, 1.5], "dirt", 1)
        .is(30, [1, 1, 1], "oak_pressure_plate[powered=true]")
        .is(30, [5, 1, 1], "oak_pressure_plate[powered=false]")
        .watch_fields(&["blocks", "items"])
        .horizon(40),
        // 15. Same-type item stacks merge on a light weighted plate vs distinct stacks.
        Draft::new(
            "item_merge_weighted_plate",
            "entities",
            "Item merging on plate",
            [6, 3, 5],
        )
        .doc(
            "Two iron ingot stacks dropped close together merge into one entity (power 1), while \
             an iron and a gold ingot stay separate (power 2).",
        )
        .tags(&["entities", "items", "pressure-plate", "analog"])
        .row([1, 1, 1], "light_weighted_pressure_plate dust*3")
        .row([1, 1, 3], "light_weighted_pressure_plate dust*3")
        .drop_item(4, [1.3, 1.4, 1.5], "iron_ingot", 3)
        .drop_item(4, [1.7, 1.4, 1.5], "iron_ingot", 5)
        .drop_item(4, [1.3, 1.4, 3.5], "iron_ingot", 3)
        .drop_item(4, [1.7, 1.4, 3.5], "gold_ingot", 5)
        .is(55, [1, 1, 1], "light_weighted_pressure_plate[power=1]")
        .is(55, [1, 1, 3], "light_weighted_pressure_plate[power=2]")
        .watch_fields(&["blocks", "signals", "items"])
        .horizon(60),
    ]
}

/// Armor stands, boats and confined mobs.
fn bodies_and_mobs() -> Vec<Draft> {
    // 19. Oak boat resting in a dry stone basin rises when a dispenser pours water underneath.
    let boat_buoyancy = Draft::new(
        "boat_water_buoyancy",
        "entities",
        "Boat: water buoyancy",
        [7, 4, 5],
    )
    .doc(
        "An oak boat rests dry on the basin floor; when a dispenser pours a water bucket into \
         the basin, the boat floats upward onto the water surface.",
    )
    .tags(&["entities", "boat", "fluids", "dispenser"])
    .row([1, 1, 0], "stone*5")
    .row([1, 1, 4], "stone*5")
    .row([1, 2, 0], "stone*5")
    .row([1, 2, 4], "stone*5")
    .row([0, 1, 2], "lever dispenser:east")
    .col([1, 1, 1], "stone")
    .col([1, 1, 3], "stone")
    .col([1, 2, 1], "stone*3")
    .col([5, 1, 1], "stone*3")
    .col([5, 2, 1], "stone*3")
    .items([1, 1, 2], &[(4, "water_bucket", 1)])
    .entity(
        [3.5, 1.0, 2.5],
        r#"{id:"minecraft:oak_boat",OnGround:1b,Motion:[0.0d,0.0d,0.0d],Rotation:[0.0f,0.0f]}"#,
    )
    .click([0, 1, 2], &[6])
    .is(12, [2, 1, 2], "water[level=0]")
    .watch_fields(&["blocks", "inventories", "bodies"])
    .horizon(50);

    vec![
        // 16. Armor stand pushed onto a stone pressure plate by one piston, then pushed off at head height.
        Draft::new(
            "stand_plate_piston_push",
            "entities",
            "Stand: piston onto & off plate",
            [8, 4, 5],
        )
        .doc(
            "A floor-level piston shoves an armor stand east onto a stone pressure plate; a \
             second piston at head height shoves it south off the plate without breaking it.",
        )
        .tags(&["entities", "armor-stand", "piston", "pressure-plate"])
        .row([0, 1, 2], "lever piston:east . stone_pressure_plate dust lamp")
        .col([3, 1, 0], "stone glass")
        .col([3, 2, 0], "lever piston:south")
        .act(r#"{"tick":4,"stand":[2,1,2]}"#)
        .click([0, 1, 2], &[8])
        .click([3, 2, 0], &[20])
        .is(18, [3, 1, 2], "stone_pressure_plate[powered=true]")
        .is(18, [5, 1, 2], "redstone_lamp[lit=true]")
        .is(54, [3, 1, 2], "stone_pressure_plate[powered=false]")
        .is(54, [5, 1, 2], "redstone_lamp[lit=false]")
        .watch_fields(&["blocks", "bodies"])
        .horizon(60),
        // 17. Gravity-driven armor stand standing on a closed top trapdoor drops onto a stone plate.
        Draft::new(
            "stand_trapdoor_drop",
            "entities",
            "Stand: trapdoor drop",
            [6, 7, 3],
        )
        .doc(
            "An armor stand with gravity enabled rests on a closed top oak trapdoor; opening the \
             trapdoor drops it three blocks onto the stone pressure plate below.",
        )
        .tags(&["entities", "armor-stand", "trapdoor", "pressure-plate"])
        .row([1, 3, 1], "stone oak_trapdoor[facing=north,half=top,open=false]")
        .row([1, 4, 1], "lever")
        .row([2, 1, 1], "stone_pressure_plate dust lamp")
        .entity(
            [2.5, 4.0, 1.5],
            r#"{id:"minecraft:armor_stand",NoGravity:0b,OnGround:1b,Health:20.0f,Motion:[0.0d,-0.0784000015258789d,0.0d]}"#,
        )
        .click([1, 4, 1], &[6])
        .is(5, [2, 1, 1], "stone_pressure_plate[powered=false]")
        .is(7, [2, 3, 1], "oak_trapdoor[open=true]")
        .is(24, [2, 1, 1], "stone_pressure_plate[powered=true]")
        .is(24, [4, 1, 1], "redstone_lamp[lit=true]")
        .watch_fields(&["blocks", "bodies"])
        .horizon(35),
        // 18. Oak boat pushed by piston onto a heavy weighted pressure plate.
        Draft::new(
            "boat_pressure_plate",
            "entities",
            "Boat: piston onto plate",
            [8, 3, 5],
        )
        .doc(
            "An extending piston pushes a resting oak boat east onto a heavy weighted pressure \
             plate, raising its output to 1; retracting leaves the boat holding it down.",
        )
        .tags(&["entities", "boat", "piston", "pressure-plate"])
        .row(
            [0, 1, 2],
            "lever piston:east . . heavy_weighted_pressure_plate dust lamp",
        )
        .entity(
            [3.0, 1.0, 2.5],
            r#"{id:"minecraft:oak_boat",OnGround:1b,Motion:[0.0d,0.0d,0.0d],Rotation:[0.0f,0.0f]}"#,
        )
        .click([0, 1, 2], &[6, 20])
        .is(5, [4, 1, 2], "heavy_weighted_pressure_plate[power=0]")
        .is(16, [4, 1, 2], "heavy_weighted_pressure_plate[power=1]")
        .is(16, [5, 1, 2], &wire(1))
        .is(32, [4, 1, 2], "heavy_weighted_pressure_plate[power=1]")
        .watch_fields(&["blocks", "signals", "bodies"])
        .horizon(35),
        boat_buoyancy,
        // 20. Confined chicken in a glass-covered hopper lays an egg into the hopper.
        Draft::new(
            "mob_chicken_egg_hopper",
            "entities",
            "Chicken: egg into hopper",
            [5, 4, 5],
        )
        .doc(
            "An adult chicken confined inside a glass-covered hopper lays an egg directly into \
             the hopper on tick 60, when its saved EggLayTime of 60 runs out.",
        )
        .tags(&["entities", "mob", "hopper"])
        .as_authored()
        .row([0, 1, 2], "lever")
        .up([2, 1, 2], "hopper:down glass")
        .row([1, 2, 2], "glass")
        .row([3, 2, 2], "glass")
        .row([2, 2, 1], "glass")
        .row([2, 2, 3], "glass")
        .items([2, 1, 2], &[])
        .entity(
            [2.5, 1.6875, 2.5],
            r#"{id:"minecraft:chicken",NoAI:1b,NoGravity:0b,OnGround:1b,Health:4.0f,Age:0,IsChickenJockey:0b,EggLayTime:60,Motion:[0.0d,-0.0784000015258789d,0.0d]}"#,
        )
        .click([0, 1, 2], &[2])
        .check(r#"{"tick":58,"expect":"items","region":[[2,1,2],[2,1,2]],"items":{}}"#)
        .check(r#"{"tick":79,"expect":"items","region":[[2,1,2],[2,1,2]],"items":{"minecraft:egg":1}}"#)
        .watch_fields(&["blocks", "inventories", "bodies"])
        .horizon(80),
    ]
}
