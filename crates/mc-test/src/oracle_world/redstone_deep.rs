//! Deep redstone and block-mechanics oracle plots.
//!
//! Covers 25 subtle vanilla mechanics and edge cases beyond the base catalog:
//! zero-tick piston chaining, diagonal quasi-connectivity BUDs, repeater locking
//! mid-pulse and OFF, comparator subtraction and analog block readers, observer
//! triggers on copper bulbs, composters, note blocks, crafters, and repeaters,
//! non-solid piston breakage, 1/2/3-redstone-tick pulses, parallel 12-block
//! slime/honey arms, glazed terracotta push-only rules, hopper push-vs-pull
//! priority, double-chest comparators, shaped crafter recipes with disabled
//! slots, calibrated sculk frequency discrimination, target redirection,
//! transparent block conduction, and a lever-gated torch-repeater clock.

use super::generate::Draft;

/// Every deep redstone and block-mechanics plot.
pub(super) fn all() -> Vec<Draft> {
    vec![
        rs_zero_tick_chain(),
        rs_qc_dispenser_bud(),
        rs_qc_piston_diagonal(),
        rs_repeater_lock_midpulse(),
        rs_repeater_lock_off(),
        rs_comp_subtract_container(),
        rs_comp_decorated_pot(),
        rs_comp_cake_bites(),
        rs_comp_respawn_anchor(),
        rs_obs_noteblock_instrument(),
        rs_obs_copper_bulb_states(),
        rs_obs_composter_fill(),
        rs_obs_crafter_pulse(),
        rs_obs_redstone_ore_lamp(),
        rs_piston_breaks_non_solid(),
        rs_piston_1_vs_2_vs_3_tick(),
        rs_piston_honey_slime_stack(),
        rs_piston_glazed_terracotta(),
        rs_hopper_push_vs_pull_order(),
        rs_double_chest_comparator(),
        rs_crafter_bucket_retention(),
        rs_sculk_calibrated_freq_1_vs_8(),
        rs_target_redirects_dust(),
        rs_transparent_redstone_blocks(),
        rs_torch_repeater_clock_gated(),
    ]
}

fn wire(power: u8) -> String {
    format!("redstone_wire[power={power}]")
}

/// Plot 1: Zero-tick sticky piston generator pulsing a second sticky piston via
/// an instantly spit conductor block.
fn rs_zero_tick_chain() -> Draft {
    Draft::new(
        "rs_zero_tick_chain",
        "pistons",
        "Zero-tick piston chain",
        [11, 2, 7],
    )
    .doc(
        "Two equal-delay repeater paths with different diode tick priorities power a sticky \
         piston and push its power block away in the same game tick. The zero-tick pulse spits \
         the stone into a live repeater, firing a second sticky piston.",
    )
    .tags(&["piston", "zero-tick", "pulse", "update-order"])
    .row([0, 1, 3], "lever")
    .col([1, 1, 2], "dust*4")
    // Power lane (priority -2 on the first repeater, runs first on tick 8).
    .row([2, 1, 2], "rep:east:1 rep:east:1 stone sticky:east stone")
    // Cut lane (priority -1, extends north on the same tick to cut [4, 1, 2]).
    .row([2, 1, 5], "rep:east:1 dust dust")
    .col([4, 1, 3], "sticky:north rep:north:1")
    // Second stage: live repeater strongly powers the spit stone at [7, 1, 2] to fire P2.
    .col([7, 1, 0], "rs rep:south:1 . sticky:east")
    .row([8, 1, 3], "oak_planks")
    .click([0, 1, 3], &[4, 20])
    .is(3, [6, 1, 2], "stone")
    .is(3, [8, 1, 3], "oak_planks")
    .is(18, [7, 1, 2], "stone")
    .is(18, [5, 1, 2], "sticky_piston[extended=false]")
    .is(18, [9, 1, 3], "oak_planks")
    .horizon(32)
}

/// Plot 2: Diagonal quasi-connected BUD dispenser and dropper triggered only
/// when an adjacent note block sends a block update.
fn rs_qc_dispenser_bud() -> Draft {
    Draft::new(
        "rs_qc_dispenser_bud",
        "containers",
        "QC BUD dispenser & dropper",
        [6, 4, 7],
    )
    .doc(
        "A redstone block placed diagonally above a dispenser and a dropper quasi-powers both \
         without sending a block update. Clicking the adjacent note blocks updates them so the \
         dispenser pours water and the dropper moves a stone into the barrel.",
    )
    .tags(&["dispenser", "dropper", "quasi-connectivity", "note-block"])
    .watch_fields(&["blocks", "signals", "inventories"])
    // North lane: BUD dispenser pouring water into a stone basin.
    .row([1, 1, 2], "note_block dispenser:east . stone")
    .row([3, 1, 1], "stone")
    .row([3, 1, 3], "stone")
    .items([2, 1, 2], &[(0, "water_bucket", 1)])
    // South lane: BUD dropper feeding a barrel.
    .row([1, 1, 5], "note_block dropper:east barrel")
    .items([2, 1, 5], &[(0, "stone", 4)])
    .items([3, 1, 5], &[])
    // Apply diagonal QC power at [+1, +1] above each component (no direct neighbor update).
    .place(4, [3, 2, 2], "rs")
    .place(4, [3, 2, 5], "rs")
    // Trigger both via note block updates.
    .click([1, 1, 2], &[12, 28])
    .click([1, 1, 5], &[12, 28])
    // Remove diagonal QC power before the second note-block update clears triggered=true.
    .dig(24, [3, 2, 2])
    .dig(24, [3, 2, 5])
    .is(10, [2, 1, 2], "dispenser[triggered=false]")
    .is(10, [3, 1, 2], "air")
    .is(10, [2, 1, 5], "dropper[triggered=false]")
    .is(20, [2, 1, 2], "dispenser[triggered=true]")
    .is(20, [3, 1, 2], "water[level=0]")
    .is(20, [2, 1, 5], "dropper[triggered=true]")
    .check(
        r#"{"tick":20,"expect":"items","region":[[3,1,5],[3,1,5]],"items":{"minecraft:stone":1}}"#,
    )
    .is(34, [2, 1, 2], "dispenser[triggered=false]")
    .is(34, [2, 1, 5], "dropper[triggered=false]")
    .horizon(36)
}

/// Plot 3: Diagonal quasi-connectivity powering a sticky piston from [+1, +1]
/// above, updated cleanly on both extension and retraction by a note block.
fn rs_qc_piston_diagonal() -> Draft {
    Draft::new(
        "rs_qc_piston_diagonal",
        "pistons",
        "Diagonal QC piston",
        [5, 4, 5],
    )
    .doc(
        "A redstone block at [+1, +1] above a sticky piston quasi-powers it through the air \
         above without updating it. Clicking a neighboring note block wakes the piston to \
         extend, and after removing the power a second click lets it retract.",
    )
    .tags(&["piston", "quasi-connectivity", "note-block"])
    .row([1, 1, 1], "note_block sticky:south")
    .row([2, 1, 2], "stone")
    .place(4, [3, 2, 1], "rs")
    .click([1, 1, 1], &[12, 30])
    .dig(22, [3, 2, 1])
    .is(10, [2, 1, 1], "sticky_piston[extended=false]")
    .is(10, [2, 1, 2], "stone")
    .is(18, [2, 1, 1], "sticky_piston[extended=true]")
    .is(18, [2, 1, 3], "stone")
    .is(28, [2, 1, 1], "sticky_piston[extended=true]")
    .is(38, [2, 1, 1], "sticky_piston[extended=false]")
    .is(38, [2, 1, 2], "stone")
    .horizon(40)
}

/// Plot 4: Locking a 4-tick repeater mid-pulse freezes its output HIGH past the
/// rear input dropping until the side lock releases.
fn rs_repeater_lock_midpulse() -> Draft {
    Draft::new(
        "rs_repeater_lock_midpulse",
        "diodes",
        "Repeater lock mid-pulse",
        [6, 2, 5],
    )
    .doc(
        "A 4-tick repeater locked while HIGH ignores its rear input dropping and holds the lamp \
         lit until the side lock releases, then drops after its 8-tick delay.",
    )
    .tags(&["repeater", "locking", "timing"])
    .row([0, 1, 1], "lever dust rep:east:4 dust lamp")
    .col([2, 1, 2], "rep:north:1 lever")
    .click([0, 1, 1], &[4, 20])
    .click([2, 1, 3], &[14, 38])
    .is(3, [2, 1, 1], "repeater[locked=false,powered=false]")
    .is(18, [2, 1, 1], "repeater[locked=true,powered=true]")
    .is(36, [2, 1, 1], "repeater[locked=true,powered=true]")
    .is(36, [4, 1, 1], "redstone_lamp[lit=true]")
    .is(44, [2, 1, 1], "repeater[locked=false,powered=true]")
    .is(54, [2, 1, 1], "repeater[locked=false,powered=false]")
    .is(54, [4, 1, 1], "redstone_lamp[lit=false]")
    .horizon(58)
}

/// Plot 5: Locking an OFF repeater blocks a pulse arriving at its rear input;
/// once unlocked, a subsequent pulse passes normally.
fn rs_repeater_lock_off() -> Draft {
    Draft::new(
        "rs_repeater_lock_off",
        "diodes",
        "Repeater lock while OFF",
        [6, 2, 5],
    )
    .doc(
        "Locking an unpowered repeater blocks a full pulse arriving at its rear input. Once the \
         lock releases, a later pulse passes through normally.",
    )
    .tags(&["repeater", "locking", "pulse"])
    .row([0, 1, 1], "lever dust rep:east:2 dust lamp")
    .col([2, 1, 2], "rep:north:1 lever")
    .click([2, 1, 3], &[4, 26])
    .click([0, 1, 1], &[10, 20, 34, 46])
    .is(18, [2, 1, 1], "repeater[locked=true,powered=false]")
    .is(18, [4, 1, 1], "redstone_lamp[lit=false]")
    .is(30, [2, 1, 1], "repeater[locked=false,powered=false]")
    .is(30, [4, 1, 1], "redstone_lamp[lit=false]")
    .is(42, [2, 1, 1], "repeater[locked=false,powered=true]")
    .is(42, [4, 1, 1], "redstone_lamp[lit=true]")
    .is(56, [4, 1, 1], "redstone_lamp[lit=false]")
    .horizon(60)
}

/// Plot 6: Comparator in subtract mode exercising both `15 - barrel` and
/// `chest - dust` analog subtraction in parallel.
fn rs_comp_subtract_container() -> Draft {
    let mut plot = Draft::new(
        "rs_comp_subtract_container",
        "diodes",
        "Comparator subtract container",
        [8, 2, 9],
    )
    .doc(
        "North lane subtracts a barrel's fill level from a full 15 lever (15 -> 9 -> 5). South \
         lane subtracts an attenuated 9-strength dust side signal from a chest reading 12 \
         (12 -> 3 -> 12).",
    )
    .tags(&["comparator", "analog", "containers"])
    // North lane: 15 (lever) - barrel (read via comp:north).
    .row([0, 1, 1], "lever comp:east:sub dust*2")
    .col([1, 1, 2], "comp:north barrel")
    .items([1, 1, 3], &[])
    // South lane: chest (12) - attenuated dust side (9).
    .row([0, 1, 5], "chest comp:east:sub dust*2")
    .items([0, 1, 5], &[])
    .col([1, 1, 6], "dust*2")
    .col([2, 1, 7], "dust*2")
    .row([3, 1, 8], "dust*3 lever")
    .click([0, 1, 1], &[4])
    .click([6, 1, 8], &[14, 26])
    .is(10, [2, 1, 1], &wire(15))
    .is(10, [2, 1, 5], &wire(12))
    .is(20, [2, 1, 1], &wire(9))
    .is(20, [2, 1, 5], &wire(3))
    .is(34, [2, 1, 1], &wire(5))
    .is(34, [2, 1, 5], &wire(12))
    .horizon(38);

    // Fill barrel to 10 stacks (signal 6) at tick 12, then 19 stacks (signal 10) at tick 24.
    for slot in 0..10 {
        plot = plot.insert(12, [1, 1, 3], slot, "stone", 64);
    }
    for slot in 10..19 {
        plot = plot.insert(24, [1, 1, 3], slot, "stone", 64);
    }
    // Fill chest to 23 stacks (signal 12) at tick 4.
    for slot in 0..23 {
        plot = plot.insert(4, [0, 1, 5], slot, "stone", 64);
    }
    plot
}

/// Plot 7: Comparator reading a hopper-filled decorated pot alongside a chiseled
/// bookshelf exercised across multiple slot insert and removal combinations.
fn rs_comp_decorated_pot() -> Draft {
    Draft::new(
        "rs_comp_decorated_pot",
        "diodes",
        "Decorated pot & bookshelf",
        [6, 3, 4],
    )
    .doc(
        "A hopper loads 16 bricks into a decorated pot while a comparator reads its rising \
         single-stack fullness (0 -> 4). Beside it, a chiseled bookshelf reports each slot last \
         touched across inserts and removals.",
    )
    .tags(&["comparator", "containers", "analog"])
    .watch_fields(&["blocks", "signals", "inventories"])
    // West lane: hopper feeds bricks into a decorated pot placed at tick 2.
    .up([1, 2, 0], "hopper:down")
    .items([1, 2, 0], &[])
    .col([1, 1, 1], "comp:south dust")
    .place(2, [1, 1, 0], "decorated_pot")
    .insert(4, [1, 2, 0], 0, "brick", 16)
    // East lane: chiseled bookshelf slot insert/remove combinations.
    .col([4, 1, 0], "chiseled_bookshelf comp:south dust")
    .insert(4, [4, 1, 0], 1, "book", 1)
    .insert(12, [4, 1, 0], 4, "enchanted_book", 1)
    .insert(20, [4, 1, 0], 2, "writable_book", 1)
    .insert(28, [4, 1, 0], 4, "book", 0)
    .insert(36, [4, 1, 0], 5, "book", 1)
    .is(8, [4, 1, 2], &wire(2))
    .is(16, [4, 1, 2], &wire(5))
    .is(24, [4, 1, 2], &wire(3))
    .is(32, [4, 1, 2], &wire(5))
    .is(40, [4, 1, 2], &wire(6))
    .is(150, [1, 1, 2], &wire(4))
    .horizon(156)
}

/// Plot 8: Comparator reading every `cake[bites=0..6]` state (`14, 12, 10, 8, 6,
/// 4, 2`) and returning to zero once cleared.
fn rs_comp_cake_bites() -> Draft {
    let mut plot = Draft::new(
        "rs_comp_cake_bites",
        "diodes",
        "Comparator: cake bites 0-6",
        [13, 2, 4],
    )
    .doc(
        "All seven cake bite states placed behind comparators emit exact even strengths 14 down \
         to 2, then drop back to 0 when removed.",
    )
    .tags(&["comparator", "analog"])
    .horizon(22);
    for bites in 0..7_u8 {
        let x = 2 * i32::from(bites);
        let power = (7 - bites) * 2;
        plot = plot
            .col([x, 1, 1], "comp:south dust")
            .place(4, [x, 1, 0], &format!("cake[bites={bites}]"))
            .is(10, [x, 1, 2], &wire(power))
            .dig(14, [x, 1, 0])
            .is(20, [x, 1, 2], &wire(0));
    }
    plot
}

/// Plot 9: Comparator reading every `respawn_anchor[charges=0..4]` state (`0, 3,
/// 7, 11, 15`) in parallel and stepped sequentially on lane 0.
fn rs_comp_respawn_anchor() -> Draft {
    let mut plot = Draft::new(
        "rs_comp_respawn_anchor",
        "diodes",
        "Comparator: respawn anchors",
        [9, 2, 4],
    )
    .doc(
        "Respawn anchors with 0 through 4 charges report comparator strengths 0, 3, 7, 11, and \
         15. Lane 0 also steps through all five charge levels in sequence.",
    )
    .tags(&["comparator", "analog"])
    .horizon(54);
    let levels = [(0_u8, 0_u8), (1, 3), (2, 7), (3, 11), (4, 15)];
    for (charges, power) in levels {
        let x = 2 * i32::from(charges);
        plot = plot
            .col([x, 1, 1], "comp:south dust")
            .place(4, [x, 1, 0], &format!("respawn_anchor[charges={charges}]"))
            .is(10, [x, 1, 2], &wire(power));
    }
    for (step, (charges, power)) in [(1, 3), (2, 7), (3, 11), (4, 15), (0, 0)]
        .into_iter()
        .enumerate()
    {
        let tick = 14 + 8 * step as u64;
        plot = plot
            .place(
                tick,
                [0, 1, 0],
                &format!("respawn_anchor[charges={charges}]"),
            )
            .is(tick + 6, [0, 1, 2], &wire(power));
    }
    plot
}

/// Plot 10: Observer detecting note block tune clicks, redstone power edges, and
/// instrument changes when the block underneath is swapped.
fn rs_obs_noteblock_instrument() -> Draft {
    Draft::new(
        "rs_obs_noteblock_instrument",
        "observers",
        "Observer: note block states",
        [7, 3, 4],
    )
    .doc(
        "An observer watching a note block fires on pitch tuning clicks, redstone power edges, \
         and instrument updates caused by swapping the block underneath (stone -> planks -> gold).",
    )
    .tags(&["observer", "note-block", "manual"])
    .row([1, 1, 1], "stone*5")
    .row(
        [1, 2, 1],
        "lever note_block[instrument=basedrum] obs:east dust lamp",
    )
    // Tune pitch once, toggle power ON/OFF, then swap instrument blocks below.
    .click([2, 2, 1], &[4])
    .click([1, 2, 1], &[14, 24])
    .place(34, [2, 1, 1], "oak_planks")
    .place(44, [2, 1, 1], "gold_block")
    .is(6, [2, 2, 1], "note_block[note=1,powered=false]")
    .is(18, [2, 2, 1], "note_block[note=1,powered=true]")
    .is(30, [2, 2, 1], "note_block[note=1,powered=false]")
    .is(40, [2, 2, 1], "note_block[instrument=bass]")
    .is(50, [2, 2, 1], "note_block[instrument=bell]")
    .horizon(56)
}

/// Plot 11: Observer watching a waxed copper bulb fires on both `lit` toggles
/// and `powered`-only falling edges, counted into a barrel by a dropper.
fn rs_obs_copper_bulb_states() -> Draft {
    Draft::new(
        "rs_obs_copper_bulb_states",
        "observers",
        "Observer: copper bulb states",
        [7, 2, 4],
    )
    .doc(
        "An observer watching a waxed copper bulb pulses on all four lever transitions: both \
         when lit toggles on rising edges and when only powered clears on falling edges, \
         dropping four stones into the barrel.",
    )
    .tags(&["observer", "copper-bulb", "comparator", "dropper"])
    .watch_fields(&["blocks", "signals", "inventories"])
    .row(
        [0, 1, 1],
        "lever waxed_copper_bulb obs:east dropper:east barrel",
    )
    .col([1, 1, 2], "comp:south dust")
    .items([3, 1, 1], &[])
    .items([4, 1, 1], &[])
    // Load counter dropper after startup settle so placement pulses are ignored.
    .insert(2, [3, 1, 1], 0, "stone", 8)
    .click([0, 1, 1], &[4, 14, 24, 34])
    .is(10, [1, 1, 1], "waxed_copper_bulb[lit=true,powered=true]")
    .is(10, [1, 1, 3], &wire(15))
    .is(20, [1, 1, 1], "waxed_copper_bulb[lit=true,powered=false]")
    .is(20, [1, 1, 3], &wire(15))
    .is(30, [1, 1, 1], "waxed_copper_bulb[lit=false,powered=true]")
    .is(30, [1, 1, 3], &wire(0))
    .is(40, [1, 1, 1], "waxed_copper_bulb[lit=false,powered=false]")
    .check(
        r#"{"tick":46,"expect":"items","region":[[4,1,1],[4,1,1]],"items":{"minecraft:stone":4}}"#,
    )
    .horizon(48)
}

/// Plot 12: Hopper feeding deterministic 100%-compostable pumpkin pies into a
/// composter triggers an observer on each level increment and yields bone meal
/// at level 8 into a lower hopper and barrel.
fn rs_obs_composter_fill() -> Draft {
    Draft::new(
        "rs_obs_composter_fill",
        "observers",
        "Observer: composter fill",
        [7, 5, 3],
    )
    .doc(
        "A top hopper feeds seven pumpkin pies (100% compost chance) into a composter, \
         triggering an observer on every level step 0 through 8 until the bottom hopper \
         extracts bone meal and resets the composter to 0.",
    )
    .tags(&["observer", "hopper", "comparator", "containers"])
    .watch_fields(&["blocks", "signals", "inventories"])
    .up([2, 1, 1], "barrel hopper:down composter[level=0] hopper:down")
    .items([2, 1, 1], &[])
    .items([2, 2, 1], &[])
    .items([2, 4, 1], &[])
    // Comparator readout on the west ledge and observer readout on the east ledge.
    .row([0, 2, 1], "stone*2")
    .row([0, 3, 1], "dust comp:west")
    .row([3, 2, 1], "stone*3")
    .row([3, 3, 1], "obs:east dust lamp")
    .insert(4, [2, 4, 1], 0, "pumpkin_pie", 7)
    .is(115, [2, 3, 1], "composter[level=0]")
    .check(r#"{"tick":115,"expect":"items","region":[[2,1,1],[2,1,1]],"items":{"minecraft:bone_meal":1}}"#)
    .horizon(120)
}

/// Plot 13: Observer watching a crafter fires on `triggered` and `crafting`
/// transitions across two crafting cycles.
fn rs_obs_crafter_pulse() -> Draft {
    Draft::new(
        "rs_obs_crafter_pulse",
        "observers",
        "Observer: crafter states",
        [5, 2, 7],
    )
    .doc(
        "An observer watching a crafter pulses on triggered and crafting state transitions as \
         two oak logs are crafted into eight planks and pushed into the output barrel.",
    )
    .tags(&["observer", "crafter", "containers"])
    .watch_fields(&["blocks", "signals", "inventories"])
    .row([0, 1, 1], "lever dust crafter[orientation=east_up] barrel")
    .col([2, 1, 2], "obs:south dust dropper:south barrel")
    .items([2, 1, 1], &[])
    .items([3, 1, 1], &[])
    .items([2, 1, 4], &[])
    .items([2, 1, 5], &[])
    .insert(2, [2, 1, 1], 0, "oak_log", 2)
    .insert(2, [2, 1, 4], 0, "stone", 16)
    .click([0, 1, 1], &[4, 24, 34, 54])
    .is(64, [2, 1, 1], "crafter[triggered=false,crafting=false]")
    .check(r#"{"tick":64,"expect":"items","region":[[3,1,1],[3,1,1]],"items":{"minecraft:oak_planks":8}}"#)
    .horizon(68)
}

/// Plot 14: Observers watching a repeater delay cycle (`1 -> 2 -> 3 -> 4 -> 1`)
/// and a redstone lamp's instant-on / 4-tick-delayed-off edges.
fn rs_obs_redstone_ore_lamp() -> Draft {
    Draft::new(
        "rs_obs_redstone_ore_lamp",
        "observers",
        "Observer: repeater & lamp",
        [7, 2, 6],
    )
    .doc(
        "North lane clicks a repeater through delays 1 -> 2 -> 3 -> 4 -> 1 while an observer \
         watches every state change. South lane watches a redstone lamp's immediate turn-on \
         and 4-tick-delayed turn-off.",
    )
    .tags(&["observer", "repeater", "lamp", "manual"])
    // North lane: repeater delay cycling.
    .row([1, 1, 1], "rep:east:1 obs:east dust lamp")
    // South lane: redstone lamp watched by observer.
    .row([0, 1, 4], "lever lamp obs:east dust lamp")
    .click([1, 1, 1], &[4, 14, 24, 34])
    .click([0, 1, 4], &[4, 16])
    .is(6, [1, 1, 1], "repeater[delay=2]")
    .is(16, [1, 1, 1], "repeater[delay=3]")
    .is(26, [1, 1, 1], "repeater[delay=4]")
    .is(36, [1, 1, 1], "repeater[delay=1]")
    .is(8, [1, 1, 4], "redstone_lamp[lit=true]")
    .is(18, [1, 1, 4], "redstone_lamp[lit=true]")
    .is(24, [1, 1, 4], "redstone_lamp[lit=false]")
    .horizon(46)
}

/// Plot 15: Pistons extending into five non-solid blocks (carpet, 1-layer snow,
/// redstone wire, wooden button, lever) pop them cleanly into item drops.
fn rs_piston_breaks_non_solid() -> Draft {
    let mut plot = Draft::new(
        "rs_piston_breaks_non_solid",
        "pistons",
        "Piston breaks non-solids",
        [6, 2, 10],
    )
    .doc(
        "Pistons extending into white carpet, 1-layer snow, redstone dust, an oak button, and \
         a lever destroy all five cleanly instead of pushing them, spawning item drops.",
    )
    .tags(&["piston", "entities"])
    .watch_fields(&["blocks", "signals", "items"])
    .row([0, 1, 4], "lever")
    .col([1, 1, 0], "dust*9")
    .click([0, 1, 4], &[4, 18])
    .horizon(30);

    let targets = [
        (0, "white_carpet"),
        (2, "snow[layers=1]"),
        (4, "dust"),
        (6, "oak_button[face=floor]"),
        (8, "lever"),
    ];
    for (z, block) in targets {
        plot = plot
            .row([2, 1, z], &format!("rep:east:1 piston:east {block}"))
            .is(14, [3, 1, z], "piston[extended=true]")
            .is(14, [4, 1, z], "piston_head")
            .is(26, [3, 1, z], "piston[extended=false]")
            .is(26, [4, 1, z], "air");
    }
    plot
}

/// Plot 16: Three parallel sticky pistons driven by 1-, 2-, and 3-redstone-tick
/// pulses (2, 4, and 6 game ticks): 1-rt spits and fetches on alternate pulses,
/// while 2-rt and 3-rt always retract their block.
fn rs_piston_1_vs_2_vs_3_tick() -> Draft {
    Draft::new(
        "rs_piston_1_vs_2_vs_3_tick",
        "pistons",
        "Sticky piston: 1/2/3 rt",
        [6, 2, 7],
    )
    .doc(
        "Three sticky pistons receive 1-rt (2 gt), 2-rt (4 gt), and 3-rt (6 gt) pulses twice. \
         The 1-rt lane spits its stone on the first pulse and fetches it back on the second; \
         the 2-rt and 3-rt lanes retract cleanly every time.",
    )
    .tags(&["piston", "pulse", "timing"])
    .row([1, 1, 1], "sticky:east stone")
    .row([1, 1, 3], "sticky:east stone")
    .row([1, 1, 5], "sticky:east stone")
    // First volley: 2 gt (1 rt), 4 gt (2 rt), 6 gt (3 rt).
    .pulse(4, [0, 1, 1], 2)
    .pulse(4, [0, 1, 3], 4)
    .pulse(4, [0, 1, 5], 6)
    // Second volley: 1-rt lane retrieves its spit stone; 2-rt and 3-rt retract again.
    .pulse(22, [0, 1, 1], 2)
    .pulse(22, [0, 1, 3], 4)
    .pulse(22, [0, 1, 5], 6)
    .is(18, [3, 1, 1], "stone")
    .is(18, [2, 1, 3], "stone")
    .is(18, [2, 1, 5], "stone")
    .is(38, [2, 1, 1], "stone")
    .is(38, [2, 1, 3], "stone")
    .is(38, [2, 1, 5], "stone")
    .horizon(40)
}

/// Plot 17: Adjacent 12-block slime and honey piston arms sliding independently
/// side-by-side at the exact push limit without sticking to each other.
fn rs_piston_honey_slime_stack() -> Draft {
    Draft::new(
        "rs_piston_honey_slime_stack",
        "pistons",
        "Parallel 12-block slime/honey",
        [11, 5, 6],
    )
    .doc(
        "Two adjacent 12-block arms — 6 slime blocks plus 6 stone beside 6 honey blocks plus 6 \
         planks — extend and retract independently past each other at the exact push limit.",
    )
    .tags(&["piston", "slime", "honey"])
    // Elevated support blocks for levers and repeaters (arms float at y = 2..=3).
    .row([0, 1, 2], "stone*2")
    .row([0, 1, 3], "stone*2")
    // Slime lane (z = 2): 6 slime + 6 stone = 12 blocks.
    .row([0, 2, 2], "lever rep:east:1 sticky:east slime_block*6")
    .row([3, 3, 2], "stone*6")
    // Honey lane (z = 3): 6 honey + 6 oak_planks = 12 blocks.
    .row([0, 2, 3], "lever rep:east:1 sticky:east honey_block*6")
    .row([3, 3, 3], "oak_planks*6")
    // Extend slime, extend honey, retract slime, retract honey.
    .click([0, 2, 2], &[4, 28])
    .click([0, 2, 3], &[16, 40])
    .is(14, [9, 2, 2], "slime_block")
    .is(14, [9, 3, 2], "stone")
    .is(14, [3, 2, 3], "honey_block")
    .is(14, [9, 2, 3], "air")
    .is(26, [9, 2, 3], "honey_block")
    .is(26, [9, 3, 3], "oak_planks")
    .is(26, [9, 2, 2], "slime_block")
    .is(38, [3, 2, 2], "slime_block")
    .is(38, [9, 2, 2], "air")
    .is(38, [9, 2, 3], "honey_block")
    .is(50, [3, 2, 3], "honey_block")
    .is(50, [9, 2, 3], "air")
    .horizon(52)
}

/// Plot 18: Glazed terracotta is push-only: a sticky piston pushes it forward
/// without pulling it back, and a slime block slides past it without dragging it.
fn rs_piston_glazed_terracotta() -> Draft {
    Draft::new(
        "rs_piston_glazed_terracotta",
        "pistons",
        "Glazed terracotta push-only",
        [6, 4, 7],
    )
    .doc(
        "North lane pushes white glazed terracotta with a sticky piston and leaves it behind on \
         retraction. South lane slides a slime block past glazed terracotta without dragging it, \
         while oak planks on the opposite face ride out and back.",
    )
    .tags(&["piston", "slime"])
    // North lane: sticky piston pushes glazed terracotta, cannot pull it back.
    .row([0, 1, 1], "lever sticky:east white_glazed_terracotta")
    // South lane (elevated at y = 2): slime drags planks but ignores glazed terracotta.
    .row([0, 1, 4], "stone")
    .row([0, 2, 4], "lever sticky:east slime_block")
    .row([2, 2, 3], "white_glazed_terracotta")
    .row([2, 2, 5], "oak_planks")
    .click([0, 1, 1], &[4, 16])
    .click([0, 2, 4], &[4, 16])
    .is(12, [3, 1, 1], "white_glazed_terracotta")
    .is(24, [1, 1, 1], "sticky_piston[extended=false]")
    .is(24, [3, 1, 1], "white_glazed_terracotta")
    .is(24, [2, 1, 1], "air")
    .is(12, [3, 2, 4], "slime_block")
    .is(12, [3, 2, 5], "oak_planks")
    .is(12, [2, 2, 3], "white_glazed_terracotta")
    .is(24, [2, 2, 4], "slime_block")
    .is(24, [2, 2, 5], "oak_planks")
    .is(24, [2, 2, 3], "white_glazed_terracotta")
    .horizon(28)
}

/// Plot 19: Vertical stack of three hoppers plus a side feeder testing vanilla
/// push-before-pull ordering and 8-gt cooldown transfer timing.
fn rs_hopper_push_vs_pull_order() -> Draft {
    Draft::new(
        "rs_hopper_push_vs_pull_order",
        "containers",
        "Hopper push vs pull order",
        [6, 5, 3],
    )
    .doc(
        "A top hopper and side hopper feed stone and dirt into a middle hopper pointing east \
         into a side barrel while a bottom hopper pulls downward. Vanilla's push-before-pull \
         order and 8-tick cooldown govern how items split between the two barrels.",
    )
    .tags(&["hopper", "containers", "update-order", "timing"])
    .watch_fields(&["blocks", "signals", "inventories"])
    .up([2, 1, 1], "barrel hopper:down hopper:east hopper:down")
    .row([1, 3, 1], "hopper:east")
    .row([3, 3, 1], "barrel")
    .items([2, 1, 1], &[])
    .items([2, 2, 1], &[])
    .items([2, 3, 1], &[])
    .items([2, 4, 1], &[])
    .items([1, 3, 1], &[])
    .items([3, 3, 1], &[])
    .insert(4, [2, 4, 1], 0, "stone", 6)
    .insert(4, [1, 3, 1], 0, "dirt", 6)
    .check(r#"{"tick":118,"expect":"items","region":[[2,1,1],[3,3,1]],"items":{"minecraft:stone":6,"minecraft:dirt":6}}"#)
    .horizon(120)
}

/// Plot 20: Double chest (`type=left` + `type=right`) read simultaneously by
/// comparators on both halves and drained by two hoppers into barrels.
fn rs_double_chest_comparator() -> Draft {
    let mut plot = Draft::new(
        "rs_double_chest_comparator",
        "containers",
        "Double chest comparator",
        [6, 3, 4],
    )
    .doc(
        "A joined double chest is read by comparators on both its left and right halves across \
         all 54 combined slots. Non-stackable wooden shovels raise both outputs to 2 then 3, \
         and unlocking the two hoppers below drains both halves back to 0.",
    )
    .tags(&["comparator", "hopper", "containers", "analog"])
    .watch_fields(&["blocks", "signals", "inventories"])
    // Ledge supports for the two side comparator outputs.
    .row([0, 1, 1], "stone*2")
    .row([4, 1, 1], "stone*2")
    // Locked drain hoppers underneath both chest halves, pointing south into barrels.
    .row([2, 1, 0], "rs*2")
    .row([2, 1, 1], "hopper:south*2")
    .row([2, 1, 2], "barrel*2")
    // Double chest (facing north: left connects east to right) with comparators on each end.
    .row(
        [0, 2, 1],
        "dust comp:west chest[facing=north,type=left] chest[facing=north,type=right] comp:east dust",
    )
    .items([2, 1, 1], &[])
    .items([3, 1, 1], &[])
    .items([2, 1, 2], &[])
    .items([3, 1, 2], &[])
    .items([2, 2, 1], &[])
    .items([3, 2, 1], &[])
    // Unlock both drain hoppers at tick 20.
    .dig(20, [2, 1, 0])
    .dig(20, [3, 1, 0])
    .is(10, [0, 2, 1], &wire(2))
    .is(10, [5, 2, 1], &wire(2))
    .is(18, [0, 2, 1], &wire(2))
    .is(18, [5, 2, 1], &wire(3))
    .is(85, [0, 2, 1], &wire(0))
    .is(85, [5, 2, 1], &wire(0))
    .check(r#"{"tick":85,"expect":"items","region":[[2,1,2],[3,1,2]],"items":{"minecraft:wooden_shovel":8}}"#)
    .horizon(90);

    // 4 non-stackable shovels (2 per half) -> floor(4/54 * 14) + 1 = 2;
    // 8 shovels total (4 per half) -> floor(8/54 * 14) + 1 = 3.
    for slot in 0..2 {
        plot = plot.insert(4, [2, 2, 1], slot, "wooden_shovel", 1).insert(
            4,
            [3, 2, 1],
            slot,
            "wooden_shovel",
            1,
        );
    }
    for slot in 2..4 {
        plot = plot.insert(12, [2, 2, 1], slot, "wooden_shovel", 1).insert(
            12,
            [3, 2, 1],
            slot,
            "wooden_shovel",
            1,
        );
    }
    plot
}

/// Plot 21: Three crafters with disabled slots loaded via hoppers and triggered
/// together to craft shaped recipes: 2x2 crafting table, 1x2 sticks, and 3x3
/// ring chest.
fn rs_crafter_bucket_retention() -> Draft {
    Draft::new(
        "rs_crafter_bucket_retention",
        "containers",
        "Crafter: shaped & disabled",
        [6, 3, 7],
    )
    .doc(
        "Hoppers spread oak planks into the enabled slots of three crafters with distinct \
         disabled-slot masks. One lever pulse crafts a crafting table (2x2), four sticks \
         (1x2), and a chest (3x3 ring with center disabled) into their output barrels.",
    )
    .tags(&["crafter", "hopper", "containers"])
    .watch_fields(&["blocks", "signals", "inventories"])
    .row([0, 1, 3], "lever")
    .col([1, 1, 1], "dust*5")
    // Lane 1 (z = 1): 2x2 oak_planks -> crafting_table (slots 0,1,3,4 enabled).
    .row([2, 1, 1], "rep:east:1 crafter[orientation=east_up] barrel")
    .up([3, 2, 1], "hopper:down")
    .nbt([3, 1, 1], "{disabled_slots:[I;2,5,6,7,8]}")
    // Lane 2 (z = 3): 1x2 oak_planks -> 4 sticks (slots 0,3 enabled).
    .row([2, 1, 3], "rep:east:1 crafter[orientation=east_up] barrel")
    .up([3, 2, 3], "hopper:down")
    .nbt([3, 1, 3], "{disabled_slots:[I;1,2,4,5,6,7,8]}")
    // Lane 3 (z = 5): 3x3 ring oak_planks -> chest (slot 4 disabled).
    .row([2, 1, 5], "rep:east:1 crafter[orientation=east_up] barrel")
    .up([3, 2, 5], "hopper:down")
    .nbt([3, 1, 5], "{disabled_slots:[I;4]}")
    .items([3, 1, 1], &[])
    .items([4, 1, 1], &[])
    .items([3, 2, 1], &[])
    .items([3, 1, 3], &[])
    .items([4, 1, 3], &[])
    .items([3, 2, 3], &[])
    .items([3, 1, 5], &[])
    .items([4, 1, 5], &[])
    .items([3, 2, 5], &[])
    // Feed exact plank counts into the hoppers; all finish loading by tick 72.
    .insert(4, [3, 2, 1], 0, "oak_planks", 4)
    .insert(4, [3, 2, 3], 0, "oak_planks", 2)
    .insert(4, [3, 2, 5], 0, "oak_planks", 8)
    // Trigger all three crafters simultaneously at tick 80.
    .click([0, 1, 3], &[80, 90])
    .check(r#"{"tick":96,"expect":"items","region":[[4,1,1],[4,1,1]],"items":{"minecraft:crafting_table":1}}"#)
    .check(r#"{"tick":96,"expect":"items","region":[[4,1,3],[4,1,3]],"items":{"minecraft:stick":4}}"#)
    .check(r#"{"tick":96,"expect":"items","region":[[4,1,5],[4,1,5]],"items":{"minecraft:chest":1}}"#)
    .horizon(100)
}

/// Plot 22: Two calibrated sculk sensors inside a wool chamber tuned to adjacent
/// frequencies (10 = block activate vs 9 = block deactivate), proving exact
/// mutually-exclusive frequency discrimination on lever ON vs lever OFF.
fn rs_sculk_calibrated_freq_1_vs_8() -> Draft {
    let [w, h, d] = [11, 5, 7];
    let mut plot = Draft::new(
        "rs_sculk_calibrated_freq_1_vs_8",
        "sculk",
        "Calibrated sculk: freq 10 vs 9",
        [w, h, d],
    )
    .doc(
        "Two calibrated sculk sensors sit equidistant from a lever inside a wool box. The north \
         sensor is tuned to frequency 10 (block activate) and fires only when the lever flips \
         ON; the south sensor is tuned to frequency 9 (block deactivate) and fires only when \
         the lever flips OFF.",
    )
    .tags(&["sculk", "vibration", "comparator"])
    .as_authored();

    // Wool sound-isolation enclosure so vibrations do not cross plot borders.
    for z in 0..d {
        plot = plot.row([0, h - 1, z], &format!("white_wool*{w}"));
    }
    for y in 1..h - 1 {
        plot = plot
            .row([0, y, 0], &format!("white_wool*{w}"))
            .row([0, y, d - 1], &format!("white_wool*{w}"))
            .col([0, y, 0], &format!("white_wool*{d}"))
            .col([w - 1, y, 0], &format!("white_wool*{d}"));
    }

    // Vibration source equidistant from both calibrated sensors.
    plot = plot
        .row([2, 1, 3], "lever")
        // North sensor: tuned to frequency 10 via cake[bites=2] placed at tick 2.
        .row([5, 1, 2], "calibrated_sculk_sensor[facing=west] comp:west")
        .row([5, 1, 1], "dust")
        .place(2, [7, 1, 2], "cake[bites=2]")
        // South sensor: tuned to frequency 9 via dropper filled to 5*64 + 16 stone at tick 2.
        .row(
            [5, 1, 4],
            "calibrated_sculk_sensor[facing=west] comp:west dropper:up",
        )
        .row([5, 1, 5], "dust")
        .items([7, 1, 4], &[]);

    for slot in 0..5 {
        plot = plot.insert(2, [7, 1, 4], slot, "stone", 64);
    }
    plot.insert(2, [7, 1, 4], 5, "stone", 16)
        // Tick 10: lever ON (freq 10) -> north active, south inactive.
        // Tick 65: lever OFF (freq 9) -> north inactive, south active.
        .click([2, 1, 3], &[10, 65])
        .is(
            16,
            [5, 1, 2],
            "calibrated_sculk_sensor[sculk_sensor_phase=active]",
        )
        .is(
            16,
            [5, 1, 4],
            "calibrated_sculk_sensor[sculk_sensor_phase=inactive]",
        )
        .is(
            71,
            [5, 1, 2],
            "calibrated_sculk_sensor[sculk_sensor_phase=inactive]",
        )
        .is(
            71,
            [5, 1, 4],
            "calibrated_sculk_sensor[sculk_sensor_phase=active]",
        )
        .horizon(110)
}

/// Plot 23: Target block redirects adjacent redstone wire into itself and acts
/// as a solid redstone conductor for strong power, contrasted against glass.
fn rs_target_redirects_dust() -> Draft {
    Draft::new(
        "rs_target_redirects_dust",
        "dust",
        "Target redirects & conducts",
        [7, 2, 8],
    )
    .doc(
        "North lane shows a target block redirecting perpendicular redstone dust into itself \
         and powering a repeater behind it, where glass does neither. South lane proves target \
         conducts strong repeater power into dust until replaced by glass.",
    )
    .tags(&["power", "target", "transparent"])
    // North lane: dust redirect + weak power through target vs glass.
    .row([0, 1, 1], "lever dust*4")
    .col([2, 1, 2], "target rep:south:1 lamp")
    .col([4, 1, 2], "glass rep:south:1 lamp")
    // South lane: strong conduction through target, then swapped to glass.
    .row([0, 1, 6], "lever rep:east:1 target dust lamp")
    .click([0, 1, 1], &[4, 28])
    .click([0, 1, 6], &[4, 28])
    .place(18, [2, 1, 6], "glass")
    .is(12, [2, 1, 1], "redstone_wire[south=side]")
    .is(12, [2, 1, 4], "redstone_lamp[lit=true]")
    .is(12, [4, 1, 4], "redstone_lamp[lit=false]")
    .is(12, [3, 1, 6], &wire(15))
    .is(12, [4, 1, 6], "redstone_lamp[lit=true]")
    .is(26, [3, 1, 6], &wire(0))
    .is(26, [4, 1, 6], "redstone_lamp[lit=false]")
    .is(38, [2, 1, 4], "redstone_lamp[lit=false]")
    .horizon(40)
}

/// Plot 24: Comparing tinted glass, copper grate, persistent oak leaves, slime
/// block, and honey block for strong and upward redstone conduction.
fn rs_transparent_redstone_blocks() -> Draft {
    let mut plot = Draft::new(
        "rs_transparent_redstone_blocks",
        "dust",
        "Transparent block conduction",
        [7, 3, 10],
    )
    .doc(
        "Repeaters drive tinted glass, a copper grate, persistent oak leaves, a slime block, \
         and a honey block in parallel. Only the slime block conducts strong power to the dust \
         and lamps behind and above it.",
    )
    .tags(&["power", "transparent", "slime", "honey"])
    .as_authored()
    .row([0, 1, 4], "lever")
    .col([1, 1, 0], "dust*9")
    .click([0, 1, 4], &[4, 16])
    .horizon(28);

    let lanes = [
        (0, "tinted_glass", false),
        (2, "copper_grate", false),
        (4, "oak_leaves[persistent=true]", false),
        (6, "slime_block", true),
        (8, "honey_block", false),
    ];
    for (z, block, conducts) in lanes {
        let power = if conducts { 15 } else { 0 };
        let lit = if conducts { "true" } else { "false" };
        plot = plot
            .row([2, 1, z], &format!("rep:east:1 {block} dust lamp"))
            .row([3, 2, z], "lamp")
            .is(12, [4, 1, z], &wire(power))
            .is(12, [5, 1, z], &format!("redstone_lamp[lit={lit}]"))
            .is(12, [3, 2, z], &format!("redstone_lamp[lit={lit}]"))
            .is(26, [4, 1, z], &wire(0))
            .is(26, [5, 1, z], "redstone_lamp[lit=false]");
    }
    plot
}

/// Plot 25: Pure-redstone lever-gated 5-stage torch-repeater clock that rests
/// cleanly OFF, oscillates for 40 ticks without torch burnout when gated ON, and
/// settles back OFF when gated OFF. Compiled and JIT eligible.
fn rs_torch_repeater_clock_gated() -> Draft {
    Draft::new(
        "rs_torch_repeater_clock_gated",
        "torches",
        "Gated torch-repeater clock",
        [10, 2, 5],
    )
    .doc(
        "An inverting gate torch holds a 5-stage torch-and-repeater ring oscillator quietly OFF \
         at rest. Flipping the lever ON releases the loop for 40 ticks (28-tick period, no \
         burnout), and flipping it OFF clamps the clock cleanly back to rest.",
    )
    .tags(&["torch", "repeater", "clock", "timing"])
    .watch_fields(&["blocks", "signals"])
    // Gate lever -> inverter torch -> merge node -> Stage 1 (torch) -> Stage 2 (rep:2) -> lamp.
    .row(
        [0, 1, 1],
        "wlever:west stone wtorch:east dust dust stone wtorch:east rep:east:2 stone lamp",
    )
    // Stage 3 (south torch) and vertical return wire on west side.
    .row([3, 1, 2], "dust")
    .row([8, 1, 2], "wtorch:south")
    // Return path: Stage 4 (rep:2) -> Stage 5 (west torch) -> merge node.
    .row([3, 1, 3], "dust dust wtorch:west stone rep:west:2 dust")
    .click([0, 1, 1], &[4, 44])
    .is(3, [9, 1, 1], "redstone_lamp[lit=false]")
    .is(16, [9, 1, 1], "redstone_lamp[lit=true]")
    .is(35, [9, 1, 1], "redstone_lamp[lit=false]")
    .is(44, [9, 1, 1], "redstone_lamp[lit=true]")
    .is(72, [9, 1, 1], "redstone_lamp[lit=false]")
    .is(72, [6, 1, 1], "redstone_wall_torch[lit=false]")
    .is(72, [8, 1, 2], "redstone_wall_torch[lit=true]")
    .horizon(76)
}
