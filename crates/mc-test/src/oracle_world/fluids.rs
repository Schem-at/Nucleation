//! Fluid dynamics, waterlogging, lava reactions, bubble columns, and falling
//! block physics parity plots.
//!
//! Every plot starts 100% at rest (all fluids enclosed or dry until triggered,
//! all gravity blocks supported) so Vanilla 26.2 stays quiescent during the
//! pre-capture rest window.

use super::generate::Draft;

const WATCH_FLUID: &[&str] = &["blocks", "signals", "inventories"];
const WATCH_FALL: &[&str] = &["blocks", "signals", "inventories", "bodies"];
const WATCH_FALL_BREAK: &[&str] = &["blocks", "signals", "inventories", "items", "bodies"];

/// All fluid and falling-block parity plots in the `"fluids"` category.
pub(super) fn all() -> Vec<Draft> {
    let mut plots = Vec::new();
    plots.extend(water_flow_and_sources());
    plots.extend(waterlogging_and_wash());
    plots.extend(lava_reactions());
    plots.extend(water_contraptions());
    plots.extend(falling_blocks());
    plots
}

/// Infinite water sources, shortest-path slope finding, and downhill flow reset.
fn water_flow_and_sources() -> Vec<Draft> {
    vec![
        Draft::new(
            "fluid_water_infinite_2x2",
            "fluids",
            "Infinite 2x2 water pool",
            [6, 3, 6],
        )
        .doc(
            "Scooping one corner of a 2x2 water pool with a dispenser bucket, or removing \
             the opposite corner directly, regenerates a full water source block from its two \
             adjacent sources above a solid floor.",
        )
        .tags(&["fluids", "water", "dispenser"])
        .row([1, 1, 1], "stone*4")
        .row([0, 1, 2], "lever dispenser:east water[level=0]*2 stone")
        .row([1, 1, 3], "stone water[level=0]*2 stone")
        .row([1, 1, 4], "stone*4")
        .items([1, 1, 2], &[(4, "bucket", 1)])
        .watch_fields(WATCH_FLUID)
        .click([0, 1, 2], &[4, 10])
        .dig(24, [3, 1, 3])
        .is(3, [2, 1, 2], "water[level=0]")
        .is(20, [2, 1, 2], "water[level=0]")
        .is(38, [3, 1, 3], "water[level=0]")
        .horizon(44),
        Draft::new(
            "fluid_water_infinite_line",
            "fluids",
            "Infinite 3x1 water line",
            [5, 3, 5],
        )
        .doc(
            "Replacing the middle of a 3x1 water line with air over a solid floor regenerates \
             a full water source, just like removing a divider between two sources.",
        )
        .tags(&["fluids", "water"])
        .row([0, 1, 0], "stone*5")
        .row([0, 1, 1], "stone water[level=0]*3 stone")
        .row([0, 1, 2], "stone*5")
        .row([0, 1, 3], "stone water[level=0] stone water[level=0] stone")
        .row([0, 1, 4], "stone*5")
        .watch_fields(WATCH_FLUID)
        .place(4, [2, 1, 1], "air")
        .dig(4, [2, 1, 3])
        .dig(20, [2, 1, 1])
        .is(16, [2, 1, 1], "water[level=0]")
        .is(16, [2, 1, 3], "water[level=0]")
        .is(34, [2, 1, 1], "water[level=0]")
        .horizon(40),
        {
            let mut plot = Draft::new(
                "fluid_water_shortest_path",
                "fluids",
                "Water shortest path to drop",
                [9, 4, 7],
            )
            .doc(
                "Water placed three blocks from a one-block hole flows exclusively east toward \
                 the downhill drop instead of spreading in all four directions.",
            )
            .tags(&["fluids", "water", "pathfinding"])
            .watch_fields(WATCH_FLUID);
            for z in 0..7 {
                plot = plot.row([0, 1, z], "stone*9");
            }
            plot = plot
                .row([6, 1, 3], "air")
                .row([0, 2, 0], "stone*9")
                .row([0, 2, 6], "stone*9")
                .col([0, 2, 0], "stone*7")
                .col([8, 2, 0], "stone*7")
                .place(2, [3, 2, 3], "water[level=0]")
                .is(36, [4, 2, 3], "water[level=1]")
                .is(36, [6, 1, 3], "water[level=8]")
                .is(36, [2, 2, 3], "air")
                .is(36, [3, 2, 2], "air")
                .is(36, [3, 2, 4], "air")
                .horizon(44);
            plot
        },
        Draft::new(
            "fluid_water_downhill_reset",
            "fluids",
            "Water downhill level reset",
            [11, 4, 8],
        )
        .doc(
            "Water flows five blocks along an upper trough, drops down a one-block step into \
             a lower channel, and resets to flow another seven blocks.",
        )
        .tags(&["fluids", "water"])
        // Lower layer (y = 1): upper channel floor + lower channel walls.
        .col([0, 1, 0], "stone*8")
        .col([1, 1, 0], "stone*6")
        .row([1, 1, 7], "stone*10")
        .col([2, 1, 0], "stone*6")
        .row([3, 1, 5], "stone*8")
        .col([10, 1, 5], "stone*3")
        // Upper layer (y = 2): enclosed 1-wide trough along x = 1, z = 1..=6.
        .col([0, 2, 0], "stone*8")
        .col([2, 2, 0], "stone*8")
        .row([1, 2, 0], "stone")
        .row([1, 2, 7], "stone")
        .watch_fields(WATCH_FLUID)
        .place(2, [1, 2, 1], "water[level=0]")
        .is(85, [1, 2, 6], "water[level=5]")
        .is(85, [1, 1, 6], "water[level=8]")
        .is(85, [8, 1, 6], "water[level=7]")
        .is(85, [9, 1, 6], "air")
        .horizon(90),
    ]
}

/// Waterlogged trapdoors, stairs, slabs, and water washing redstone vs signs.
fn waterlogging_and_wash() -> Vec<Draft> {
    let mut trapdoor = Draft::new(
        "fluid_waterlog_trapdoor",
        "fluids",
        "Waterlogged trapdoor faces",
        [8, 4, 5],
    )
    .doc(
        "A closed bottom waterlogged trapdoor blocks downward flow while spilling sideways; \
         opening it drops water into the pit below. An open west-facing trapdoor blocks \
         outflow on its east face until closed.",
    )
    .tags(&["fluids", "water", "waterlogged", "trapdoor"])
    .watch_fields(WATCH_FLUID);
    for z in 0..5 {
        trapdoor = trapdoor.row([0, 1, z], "stone*8");
    }
    trapdoor = trapdoor
        .row([2, 1, 1], "air")
        .row([0, 2, 0], "stone*8")
        .row([0, 2, 2], "stone*8")
        .row([0, 2, 4], "stone*8")
        .row(
            [0, 2, 1],
            "stone*2 oak_trapdoor[facing=east,half=bottom,open=false,waterlogged=false] stone",
        )
        .row([7, 2, 1], "stone")
        .row(
            [0, 2, 3],
            "stone*2 oak_trapdoor[facing=west,half=bottom,open=true,waterlogged=false] stone",
        )
        .row([7, 2, 3], "stone")
        .place(
            2,
            [2, 2, 1],
            "oak_trapdoor[facing=east,half=bottom,open=false,waterlogged=true]",
        )
        .place(
            2,
            [2, 2, 3],
            "oak_trapdoor[facing=west,half=bottom,open=true,waterlogged=true]",
        )
        .dig(3, [3, 2, 1])
        .dig(3, [3, 2, 3])
        .click([2, 2, 1], &[24])
        .click([2, 2, 3], &[24])
        .is(20, [2, 1, 1], "air")
        .is(20, [3, 2, 1], "water")
        .is(20, [3, 2, 3], "air")
        .is(55, [2, 1, 1], "water")
        .is(55, [3, 2, 3], "water")
        .horizon(60);

    let mut stairs = Draft::new(
        "fluid_waterlog_stairs",
        "fluids",
        "Waterlogged stairs and slabs",
        [9, 4, 7],
    )
    .doc(
        "Waterlogged stairs block flow through their full back face while spilling out the \
         open step. A bottom slab blocks downward flow while a top slab lets water fall \
         straight through.",
    )
    .tags(&["fluids", "water", "waterlogged"])
    .watch_fields(WATCH_FLUID);
    for z in 0..7 {
        stairs = stairs.row([0, 1, z], "stone*9");
    }
    stairs = stairs
        .row([4, 1, 3], "air")
        .row([4, 1, 5], "air")
        .row([0, 2, 0], "stone*9")
        .row([0, 2, 2], "stone*9")
        .row([0, 2, 4], "stone*9")
        .row([0, 2, 6], "stone*9")
        .col([0, 2, 1], "stone . stone . stone")
        .col([8, 2, 1], "stone . stone . stone")
        .row(
            [3, 2, 1],
            "stone stone_stairs[facing=east,half=bottom,shape=straight,waterlogged=false]",
        )
        .row(
            [3, 2, 3],
            "stone smooth_stone_slab[type=bottom,waterlogged=false]",
        )
        .row(
            [3, 2, 5],
            "stone smooth_stone_slab[type=top,waterlogged=false]",
        )
        .place(
            2,
            [4, 2, 1],
            "stone_stairs[facing=east,half=bottom,shape=straight,waterlogged=true]",
        )
        .place(
            2,
            [4, 2, 3],
            "smooth_stone_slab[type=bottom,waterlogged=true]",
        )
        .place(2, [4, 2, 5], "smooth_stone_slab[type=top,waterlogged=true]")
        .dig(3, [3, 2, 1])
        .dig(3, [3, 2, 3])
        .dig(3, [3, 2, 5])
        .is(36, [3, 2, 1], "water")
        .is(36, [5, 2, 1], "air")
        .is(36, [4, 1, 3], "air")
        .is(36, [4, 1, 5], "water")
        .horizon(44);

    let wash = Draft::new(
        "fluid_water_spares_lever_button",
        "fluids",
        "Water vs redstone and sign",
        [11, 3, 5],
    )
    .doc(
        "Flowing water washes away redstone wire, repeaters, and torches in one channel, \
         while testing levers, oak buttons, and a water-blocking oak sign in the other.",
    )
    .tags(&["fluids", "water", "power"])
    .row([0, 1, 0], "stone*11")
    .row([0, 1, 2], "stone*11")
    .row([0, 1, 4], "stone*11")
    .row(
        [0, 1, 1],
        "stone water[level=0] stone dust rep:east torch . . . . stone",
    )
    .row(
        [0, 1, 3],
        "stone water[level=0] stone lever oak_button[face=floor] oak_sign[rotation=0] . . . . stone",
    )
    .watch_fields(WATCH_FLUID)
    .dig(4, [2, 1, 1])
    .dig(4, [2, 1, 3])
    .is(55, [3, 1, 1], "water")
    .is(55, [4, 1, 1], "water")
    .is(55, [5, 1, 1], "water")
    .is(55, [5, 1, 3], "oak_sign")
    .is(55, [6, 1, 3], "air")
    .horizon(60);

    vec![trapdoor, stairs, wash]
}

/// Lava + water reactions: cobblestone, obsidian, and stone generation.
fn lava_reactions() -> Vec<Draft> {
    let mut cobble = Draft::new(
        "fluid_lava_cobblestone_gen",
        "fluids",
        "Lava + water -> cobblestone",
        [7, 4, 3],
    )
    .doc(
        "Water drops into a one-block step so it never reaches the lava source; flowing lava \
         meets the water stream and solidifies into cobblestone, regenerating when mined.",
    )
    .tags(&["fluids", "lava", "water"])
    .as_authored()
    .watch_fields(WATCH_FLUID);
    for z in 0..3 {
        cobble = cobble.row([0, 1, z], "stone*7");
    }
    cobble = cobble
        .row([2, 1, 1], "air")
        .row([0, 2, 0], "stone*7")
        .row([0, 2, 2], "stone*7")
        .row(
            [0, 2, 1],
            "stone water[level=0] stone . stone lava[level=0] stone",
        )
        .dig(4, [2, 2, 1])
        .dig(4, [4, 2, 1])
        .dig(80, [3, 2, 1])
        .is(75, [3, 2, 1], "cobblestone")
        .is(125, [3, 2, 1], "cobblestone")
        .is(125, [5, 2, 1], "lava[level=0]")
        .horizon(130);

    let obsidian = Draft::new(
        "fluid_lava_obsidian_gen",
        "fluids",
        "Water hits lava source -> obsidian",
        [7, 3, 3],
    )
    .doc(
        "Faster flowing water reaches a stationary lava source before it spreads, turning the \
         lava source directly into obsidian.",
    )
    .tags(&["fluids", "lava", "water"])
    .as_authored()
    .row([0, 1, 0], "stone*7")
    .row([0, 1, 2], "stone*7")
    .row(
        [0, 1, 1],
        "stone water[level=0] stone . stone lava[level=0] stone",
    )
    .watch_fields(WATCH_FLUID)
    .dig(4, [2, 1, 1])
    .dig(4, [4, 1, 1])
    .is(3, [5, 1, 1], "lava[level=0]")
    .is(30, [5, 1, 1], "obsidian")
    .is(30, [4, 1, 1], "water[level=3]")
    .horizon(44);

    let mut stone_gen = Draft::new(
        "fluid_lava_stone_gen",
        "fluids",
        "Falling lava on water -> stone",
        [5, 5, 5],
    )
    .doc(
        "Lava flowing straight down onto a water source converts the water block into smooth \
         minecraft:stone instead of cobblestone or obsidian.",
    )
    .tags(&["fluids", "lava", "water"])
    .as_authored()
    .watch_fields(WATCH_FLUID);
    for y in 1..=3 {
        stone_gen = stone_gen
            .row([1, y, 1], "stone*3")
            .row([1, y, 3], "stone*3")
            .row([1, y, 2], "stone . stone");
    }
    stone_gen = stone_gen
        .row([2, 1, 2], "water[level=0]")
        .row([2, 2, 2], "stone")
        .row([2, 3, 2], "lava[level=0]")
        .dig(4, [2, 2, 2])
        .is(3, [2, 1, 2], "water[level=0]")
        .is(3, [2, 3, 2], "lava[level=0]")
        .is(80, [2, 1, 2], "stone")
        .horizon(90);

    vec![cobble, obsidian, stone_gen]
}

/// Piston-gated water channel and soul-sand vs magma-block bubble column swapper.
fn water_contraptions() -> Vec<Draft> {
    let piston_gate = Draft::new(
        "fluid_piston_blocks_water",
        "fluids",
        "Piston gates a water stream",
        [10, 3, 4],
    )
    .doc(
        "Extending a piston head into a flowing water channel cuts off the stream so the \
         downstream cells drain to air; retracting the piston restores the full channel.",
    )
    .tags(&["fluids", "water", "piston"])
    .row([3, 1, 0], "lever")
    .row([0, 1, 1], "stone*3 piston:south stone*6")
    .row([0, 1, 2], "stone water[level=0] stone . . . . . . stone")
    .row([0, 1, 3], "stone*10")
    .watch_fields(WATCH_FLUID)
    .dig(2, [2, 1, 2])
    .click([3, 1, 0], &[42, 94])
    .is(40, [6, 1, 2], "water[level=5]")
    .is(90, [3, 1, 2], "piston_head")
    .is(90, [6, 1, 2], "air")
    .is(140, [6, 1, 2], "water[level=5]")
    .horizon(145);

    let mut bubble = Draft::new(
        "fluid_bubble_soul_vs_magma",
        "fluids",
        "Bubble column: soul sand vs magma",
        [6, 7, 6],
    )
    .doc(
        "Pistons swap soul sand and magma block underneath a four-block water column, \
         flipping the entire column between upward bubbles (drag=false) and whirlpool \
         (drag=true) while an observer watches the top.",
    )
    .tags(&["fluids", "water", "bubble-column", "piston", "observer"])
    .watch_fields(WATCH_FLUID)
    // Swapper base at y = 1 (stone sits under the water column at rest).
    .row([0, 1, 2], "lever piston:east soul_sand stone")
    .col([3, 1, 3], "magma_block piston:north lever")
    .row([3, 1, 0], "piston:south lever");
    for y in 2..=5 {
        bubble = bubble
            .row([2, y, 2], "glass water[level=0] glass")
            .row([3, y, 1], "glass")
            .row([3, y, 3], "glass");
    }
    bubble = bubble
        .row([4, 5, 2], "obs:east lamp")
        .click([0, 1, 2], &[4, 12])
        .click([3, 1, 5], &[44, 52])
        .click([4, 1, 0], &[84, 92])
        .is(3, [3, 5, 2], "water[level=0]")
        .is(36, [3, 2, 2], "bubble_column[drag=false]")
        .is(36, [3, 5, 2], "bubble_column[drag=false]")
        .is(76, [3, 2, 2], "bubble_column[drag=true]")
        .is(76, [3, 5, 2], "bubble_column[drag=true]")
        .is(116, [3, 2, 2], "bubble_column[drag=false]")
        .is(116, [3, 5, 2], "bubble_column[drag=false]")
        .horizon(125);

    vec![piston_gate, bubble]
}

/// Gravity blocks: anvils, slabs/torches, mid-air concrete powder, slime bounce,
/// piston stack timing, and collapsing scaffolding support.
fn falling_blocks() -> Vec<Draft> {
    let anvil = Draft::new(
        "fall_anvil_lands_and_breaks",
        "fluids",
        "Anvil lands vs breaks on torch",
        [6, 5, 5],
    )
    .doc(
        "An anvil dropping one block onto stone lands intact without chipping, while an anvil \
         pushed one block over a torch drops onto it and breaks into an anvil item entity.",
    )
    .tags(&["falling", "anvil", "piston", "entities"])
    .row([2, 1, 1], "stone")
    .row([2, 2, 1], "anvil[facing=north]")
    .row([0, 1, 3], "stone*3 soul_torch")
    .row([0, 2, 3], "lever piston:east anvil[facing=north]")
    .watch_fields(WATCH_FALL_BREAK)
    .dig(4, [2, 1, 1])
    .click([0, 2, 3], &[4])
    .is(30, [2, 1, 1], "anvil[facing=north]")
    .is(30, [3, 1, 3], "soul_torch")
    .is(30, [3, 2, 3], "air")
    .horizon(40);

    let slab_vs_torch = Draft::new(
        "fall_sand_onto_slab_vs_torch",
        "fluids",
        "Sand onto slabs and torch",
        [7, 7, 3],
    )
    .doc(
        "Falling sand breaks into an item on a bottom slab or a redstone torch, but lands as \
         a solid sand block on top of a top slab.",
    )
    .tags(&["falling", "entities"])
    .row(
        [1, 1, 1],
        "smooth_stone_slab[type=bottom] . smooth_stone_slab[type=top] . torch",
    )
    .row([1, 4, 1], "stone . stone . stone")
    .row([1, 5, 1], "sand . sand . sand")
    .watch_fields(WATCH_FALL_BREAK)
    .dig(4, [1, 4, 1])
    .dig(4, [3, 4, 1])
    .dig(4, [5, 4, 1])
    .is(36, [1, 1, 1], "smooth_stone_slab[type=bottom]")
    .is(36, [1, 2, 1], "air")
    .is(36, [3, 1, 1], "smooth_stone_slab[type=top]")
    .is(36, [3, 2, 1], "sand")
    .is(36, [5, 1, 1], "redstone_torch")
    .is(36, [5, 2, 1], "air")
    .horizon(40);

    let mut midair_powder = Draft::new(
        "fall_concrete_powder_midair_water",
        "fluids",
        "Powder solidifies mid-air",
        [5, 8, 5],
    )
    .doc(
        "Blue concrete powder falling through a water block placed mid-air immediately \
         solidifies into blue concrete at the water cell, leaving air beneath it.",
    )
    .tags(&["falling", "fluids", "water", "entities"])
    .watch_fields(WATCH_FALL);
    for y in 1..=5 {
        midair_powder = midair_powder
            .row([1, y, 2], "glass . glass")
            .row([2, y, 1], "glass")
            .row([2, y, 3], "glass");
    }
    midair_powder = midair_powder
        .up([2, 5, 2], "stone blue_concrete_powder")
        .dig(2, [2, 5, 2])
        .place(11, [2, 3, 2], "water[level=0]")
        .is(30, [2, 3, 2], "blue_concrete")
        .is(30, [2, 2, 2], "air")
        .is(30, [2, 1, 2], "air")
        .horizon(40);

    let slime_bounce = Draft::new(
        "fall_sand_slime_bounce",
        "fluids",
        "Sand bounced by slime piston",
        [5, 16, 3],
    )
    .doc(
        "Falling sand meets an upward-extending sticky piston topped with a slime block, \
         launching the falling sand high into the air before it lands back on the slime block.",
    )
    .tags(&["falling", "slime", "piston", "entities"])
    .row([1, 1, 1], "lever sticky:up")
    .up([2, 2, 1], "slime_block . stone sand")
    .watch_fields(WATCH_FALL)
    .dig(2, [2, 4, 1])
    .click([1, 1, 1], &[10])
    .is(3, [2, 5, 1], "sand")
    .is(75, [2, 3, 1], "slime_block")
    .is(75, [2, 4, 1], "sand")
    .horizon(80);

    let piston_timing = Draft::new(
        "fall_sand_piston_timing",
        "fluids",
        "5-sand stack piston timing",
        [6, 10, 3],
    )
    .doc(
        "A five-block sand column rests on an extended sticky piston's stone shelf. Retracting \
         the shelf releases the sand one by one, re-extending catches the upper stack, and a \
         second retraction drops the rest.",
    )
    .tags(&["falling", "piston", "timing", "entities"])
    .row([0, 1, 1], "stone*2")
    .row([0, 2, 1], "stone*2")
    .row(
        [0, 3, 1],
        "lever[face=floor,powered=true] sticky_piston[facing=east,extended=true] \
         piston_head[facing=east,type=sticky] stone",
    )
    .up([3, 4, 1], "sand*5")
    .watch_fields(WATCH_FALL)
    .click([0, 3, 1], &[4, 14, 46])
    .is(3, [3, 4, 1], "sand")
    .is(3, [3, 8, 1], "sand")
    .horizon(80);

    let scaffolding = Draft::new(
        "fall_red_sand_on_scaffolding",
        "fluids",
        "Red sand & gravel on scaffolding",
        [7, 6, 3],
    )
    .doc(
        "Red sand and gravel rest on a cantilevered scaffolding bridge. Knocking out the \
         support post collapses the bridge step by step, dropping both the scaffolding and \
         the gravity blocks onto the floor.",
    )
    .tags(&["falling", "scaffolding", "entities"])
    .up([1, 1, 1], "scaffolding[distance=0] scaffolding[distance=0]")
    .row(
        [2, 2, 1],
        "scaffolding[distance=1,bottom=true] scaffolding[distance=2,bottom=true] \
         scaffolding[distance=3,bottom=true]",
    )
    .row([2, 3, 1], "red_sand gravel red_sand")
    .row([4, 4, 1], "gravel")
    .watch_fields(WATCH_FALL)
    .dig(4, [1, 1, 1])
    .is(3, [2, 3, 1], "red_sand")
    .is(3, [3, 3, 1], "gravel")
    .is(3, [4, 4, 1], "gravel")
    .is(55, [1, 1, 1], "air")
    .is(55, [2, 1, 1], "red_sand")
    .is(55, [3, 1, 1], "gravel")
    .is(55, [4, 1, 1], "red_sand")
    .is(55, [4, 2, 1], "gravel")
    .horizon(60);

    vec![
        anvil,
        slab_vs_torch,
        midair_powder,
        slime_bounce,
        piston_timing,
        scaffolding,
    ]
}
