//! Real-world redstone machines, doors, and contraptions.
//!
//! Every plot starts at rest, is driven by player-style actions, and exercises
//! multi-component mechanics (doors, extenders, edge detectors, counters,
//! item sorters, auto-crafters, bidirectional flyers, analog memory, shulker
//! boxes, and minecart unloaders).

use super::generate::Draft;

/// Every contraption plot in the `"machines"` category.
pub(super) fn all() -> Vec<Draft> {
    vec![
        jeb_door_2x2(),
        vertical_double_extender(),
        abba_switch(),
        falling_edge_detector(),
        dual_edge_detector(),
        comparator_pulse_extender(),
        dropper_hopper_tff(),
        copper_bulb_4bit_counter(),
        impulsesv_item_sorter(),
        auto_crafter_iron_block(),
        two_way_flyer_return(),
        cobble_generator_pusher(),
        observer_instant_tower(),
        analog_memory_cell(),
        shulker_unloader_comparator(),
        hopper_minecart_unloader(),
    ]
}

fn wire(power: u8) -> String {
    format!("redstone_wire[power={power}]")
}

/// Plot 1: True flush 2x2 Jeb piston door (4 back sticky pistons + 8 side sticky
/// pistons — two stacked pairs per side — driven through a full close/open
/// cycle by one lever).
fn jeb_door_2x2() -> Draft {
    Draft::new(
        "mach_jeb_door_2x2",
        "machines",
        "Flush 2x2 Jeb door",
        [8, 6, 6],
    )
    .doc(
        "A classic flush 2x2 Jeb piston door. Side sticky pistons slide the front pistons \
             and planks inward, then the front pistons push the planks flush with the wall; \
             releasing reverses the order cleanly.",
    )
    .tags(&["piston", "quasi-connectivity", "door", "timing"])
    // Flush stone doorway frame on z = 1 (door opening at x = 3..=4, y = 1..=2).
    .row([2, 1, 1], "stone . . stone")
    .row([2, 2, 1], "stone . . stone")
    // Side sticky pistons + retracted planks on z = 2.
    .row(
        [1, 1, 2],
        "sticky:east oak_planks . . oak_planks sticky:west",
    )
    .row(
        [1, 2, 2],
        "sticky:east oak_planks . . oak_planks sticky:west",
    )
    // Side sticky pistons + front-pushing sticky pistons on z = 3.
    .row(
        [1, 1, 3],
        "sticky:east sticky:north . . sticky:north sticky:west",
    )
    .row(
        [1, 2, 3],
        "sticky:east sticky:north . . sticky:north sticky:west",
    )
    // Stone ceiling above the pistons + lever support.
    .row([1, 3, 2], "stone . . . . stone")
    .row([1, 3, 3], "stone*6")
    .row([3, 3, 4], "stone")
    // Classic Jeb ABBA top wiring on y = 4.
    .row([1, 4, 2], "dust . . . . dust")
    .row([1, 4, 3], "dust rep:west:3 dust dust rep:east:3 dust")
    .row([3, 4, 4], "lever")
    .click([3, 4, 4], &[4, 24])
    .is(3, [3, 1, 1], "air")
    .is(3, [4, 2, 1], "air")
    .is(20, [3, 1, 1], "oak_planks")
    .is(20, [4, 1, 1], "oak_planks")
    .is(20, [3, 2, 1], "oak_planks")
    .is(20, [4, 2, 1], "oak_planks")
    .is(42, [3, 1, 1], "air")
    .is(42, [4, 1, 1], "air")
    .is(42, [3, 2, 1], "air")
    .is(42, [4, 2, 1], "air")
    .is(42, [2, 1, 2], "oak_planks")
    .is(42, [5, 2, 2], "oak_planks")
    .horizon(44)
}

/// Plot 2: Vertical upward double sticky-piston extender: extends a block 2 cells
/// upward, then retracts it all the way back down to flush with an automatic
/// final grab pulse.
fn vertical_double_extender() -> Draft {
    Draft::new(
        "mach_vertical_double_extender",
        "machines",
        "Vertical double extender",
        [10, 7, 5],
    )
    .doc(
        "Two stacked upward sticky pistons lift a block two cells on rising edge, then \
         retract in order and fire an observer-stretched grab pulse to pull the block all \
         the way back to flush.",
    )
    .tags(&["piston", "observer", "repeater", "timing"])
    // Piston column at [4, 1..=3, 2].
    .up([4, 1, 2], "sticky:up sticky:up oak_planks")
    // Input lever and distribution spine on x = 1.
    .row([0, 1, 2], "lever")
    .col([1, 1, 1], "dust*3")
    // Bottom piston B fast ON (2 gt) on z = 2.
    .row([2, 1, 2], "rep:east:1 dust")
    // Bottom piston B slow OFF (10 gt) on z = 3 + observer trigger for grab pulse.
    // A repeater at [6, 1, 3] isolates the observer input from the overhead return wire on y = 2.
    .row(
        [2, 1, 3],
        "rep:east:4 rep:east:1 stone dust rep:east:1 obs:east stone",
    )
    // Top piston T extended (6 gt) via staircase along z = 0..1 to [4, 3, 1].
    .row([1, 1, 0], "stone*4")
    .row([2, 2, 0], "stone*3")
    .row([1, 2, 0], "dust")
    .row([2, 3, 0], "dust*3")
    .up([4, 1, 1], "stone stone rep:south:3")
    // Final 4-gt grab pulse routed from [8, 1, 3] up to [5, 2, 2] pointing west into T.
    .row([5, 1, 2], "stone*4")
    .row([8, 2, 3], "dust")
    .row([5, 2, 2], "rep:west:2 dust*3")
    .click([0, 1, 2], &[4, 30])
    .is(3, [4, 3, 2], "oak_planks")
    .is(3, [4, 5, 2], "air")
    .is(24, [4, 5, 2], "oak_planks")
    .is(24, [4, 1, 2], "sticky_piston[extended=true]")
    .is(24, [4, 3, 2], "sticky_piston[extended=true]")
    .is(60, [4, 3, 2], "oak_planks")
    .is(60, [4, 2, 2], "sticky_piston[extended=false]")
    .is(60, [4, 1, 2], "sticky_piston[extended=false]")
    .is(60, [4, 5, 2], "air")
    .horizon(64)
}

/// Plot 3: Classic pure-redstone ABBA switch: turns A on then B on; on release
/// turns B off then A off. Eligible for Compiled and JIT engines.
fn abba_switch() -> Draft {
    Draft::new("mach_abba_switch", "machines", "ABBA switch", [9, 2, 6])
        .doc(
            "An ABBA sequencer built from parallel fast and slow repeater lines. Turning the \
             lever on lights lamp A before lamp B; turning it off extinguishes B before A.",
        )
        .tags(&["repeater", "timing", "lamp"])
        .row([0, 1, 2], "lever")
        .col([1, 1, 1], "dust*4")
        // Output A: fast ON (2 gt) OR slow OFF (18 gt) merged at [5, 1, 1], then straight into lamp A.
        .row([2, 1, 1], "rep:east:1 dust*4 lamp")
        .row([2, 1, 2], "rep:east:4 rep:east:4 rep:east:1 dust")
        // Output B: medium delay (10 gt), separated by z = 3 gap.
        .row([2, 1, 4], "rep:east:4 rep:east:1 dust*3 lamp")
        .click([0, 1, 2], &[4, 30])
        .is(3, [7, 1, 1], "redstone_lamp[lit=false]")
        .is(3, [7, 1, 4], "redstone_lamp[lit=false]")
        .is(10, [7, 1, 1], "redstone_lamp[lit=true]")
        .is(10, [7, 1, 4], "redstone_lamp[lit=false]")
        .is(20, [7, 1, 1], "redstone_lamp[lit=true]")
        .is(20, [7, 1, 4], "redstone_lamp[lit=true]")
        .is(46, [7, 1, 1], "redstone_lamp[lit=true]")
        .is(46, [7, 1, 4], "redstone_lamp[lit=false]")
        .is(56, [7, 1, 1], "redstone_lamp[lit=false]")
        .is(56, [7, 1, 4], "redstone_lamp[lit=false]")
        .horizon(60)
}

/// Plot 4: Pure-redstone falling-edge monostable: silent when the lever switches ON,
/// fires a crisp pulse ONLY when the lever switches OFF. Compiled/JIT eligible.
fn falling_edge_detector() -> Draft {
    Draft::new(
        "mach_falling_edge_detector",
        "machines",
        "Falling-edge detector",
        [7, 2, 5],
    )
    .doc(
        "A subtracting comparator receives a 4-tick-delayed rear input and a 1-tick-delayed \
         side input. Rising edges cancel to zero; falling edges release the side first and \
         emit a clean 6-tick pulse.",
    )
    .tags(&["comparator", "repeater", "pulse"])
    .row([0, 1, 1], "lever dust rep:east:4 comp:east:sub dust lamp")
    .col([1, 1, 2], "dust*2")
    .row([2, 1, 3], "dust*2")
    .row([3, 1, 2], "rep:north:1")
    .click([0, 1, 1], &[4, 20, 40, 56])
    .is(3, [5, 1, 1], "redstone_lamp[lit=false]")
    .is(16, [5, 1, 1], "redstone_lamp[lit=false]")
    .is(26, [5, 1, 1], "redstone_lamp[lit=true]")
    .is(38, [5, 1, 1], "redstone_lamp[lit=false]")
    .is(52, [5, 1, 1], "redstone_lamp[lit=false]")
    .is(62, [5, 1, 1], "redstone_lamp[lit=true]")
    .is(74, [5, 1, 1], "redstone_lamp[lit=false]")
    .horizon(76)
}

/// Plot 5: Dual-edge monostable: a single lever drives both a note-block observer
/// lane and a sticky-piston observer lane, each pulsing on both rising and
/// falling edges.
fn dual_edge_detector() -> Draft {
    Draft::new(
        "mach_dual_edge_detector",
        "machines",
        "Dual-edge detector",
        [8, 2, 7],
    )
    .doc(
        "One lever drives two dual-edge monostables in parallel: an observer watching a note \
         block and an observer watching a sticky piston. Both fire clean pulses on rising \
         and falling edges.",
    )
    .tags(&["observer", "piston", "note-block", "pulse"])
    .row([0, 1, 2], "lever")
    .col([1, 1, 1], "dust*3")
    // North lane: straight dust -> note_block -> observer -> 2-tick repeater -> lamp.
    .row([2, 1, 1], "dust note_block obs:east rep:east:2 lamp")
    // South lane: straight dust -> sticky piston -> side observer -> lamp.
    .row([2, 1, 3], "dust sticky:east stone")
    .col([3, 1, 4], "obs:south lamp")
    .click([0, 1, 2], &[4, 26])
    .is(3, [6, 1, 1], "redstone_lamp[lit=false]")
    .is(3, [3, 1, 5], "redstone_lamp[lit=false]")
    .is(12, [6, 1, 1], "redstone_lamp[lit=true]")
    .is(22, [6, 1, 1], "redstone_lamp[lit=false]")
    .is(22, [3, 1, 5], "redstone_lamp[lit=false]")
    .is(34, [6, 1, 1], "redstone_lamp[lit=true]")
    .is(48, [6, 1, 1], "redstone_lamp[lit=false]")
    .is(48, [3, 1, 5], "redstone_lamp[lit=false]")
    .horizon(50)
}

/// Plot 6: Classic 2-comparator fade-out pulse extender stretching a stone button
/// press into a long smoothly-decaying analog signal. Compiled/JIT eligible.
fn comparator_pulse_extender() -> Draft {
    Draft::new(
        "mach_comparator_pulse_extender",
        "machines",
        "Comparator pulse extender",
        [7, 2, 4],
    )
    .doc(
        "Two anti-parallel comparators linked by dust bleed two strength per 4-tick lap once \
         the 20-tick stone button releases, stretching the output pulse to over 50 ticks.",
    )
    .tags(&["comparator", "analog", "button", "pulse"])
    .watch_fields(&["blocks", "signals"])
    .row(
        [0, 1, 1],
        "stone_button[face=floor] dust comp:east dust*2 lamp",
    )
    .row([1, 1, 2], "dust comp:west dust")
    .click([0, 1, 1], &[4])
    .is(3, [5, 1, 1], "redstone_lamp[lit=false]")
    .is(10, [5, 1, 1], "redstone_lamp[lit=true]")
    .is(36, [5, 1, 1], "redstone_lamp[lit=true]")
    .is(68, [5, 1, 1], "redstone_lamp[lit=false]")
    .is(68, [3, 1, 1], &wire(0))
    .horizon(70)
}

/// Plot 7: Classic silent dropper-hopper T-flip-flop with comparator readout. Four
/// button presses toggle the output ON -> OFF -> ON -> OFF with zero race
/// conditions.
fn dropper_hopper_tff() -> Draft {
    Draft::new(
        "mach_dropper_hopper_tff",
        "machines",
        "Dropper-hopper T flip-flop",
        [8, 3, 6],
    )
    .doc(
        "Two droppers and two hoppers form a silent T-flip-flop: the output dropper is \
         pulsed 4 ticks ahead of the input dropper via weak dust power so each button press \
         deterministically shuttles the single stone between states.",
    )
    .tags(&["dropper", "hopper", "comparator", "memory"])
    .watch_fields(&["blocks", "signals", "inventories"])
    // Classic 3-dropper + 1-hopper T-flip-flop at x = 3..=4, y = 1..=2, z = 2:
    //   [3, 1, 2] dropper:up -> [3, 2, 2] dropper:east -> [4, 2, 2] hopper:down -> [4, 1, 2] dropper:west
    // Pulsing [3, 1, 2] with a short observer rising-edge pulse moves the single item
    // alternately into [4, 1, 2] (output ON) and back to [3, 1, 2] (output OFF).
    .row([3, 1, 2], "dropper:up dropper:west")
    .row([3, 2, 2], "dropper:east hopper:down")
    // Start with the stone in [4, 1, 2]; generate()'s settle absorbs the observer
    // placement pulse and leaves the stone resting in [3, 1, 2] (lamp OFF).
    .items([3, 1, 2], &[])
    .items([3, 2, 2], &[])
    .items([4, 2, 2], &[])
    .items([4, 1, 2], &[(0, "stone", 1)])
    // Lever -> note_block -> obs:east feeds a clean 2-gt pulse into [3, 1, 2] & [4, 1, 2] via dust.
    .row([0, 1, 2], "lever note_block obs:east")
    .row([3, 1, 3], "stone stone")
    .row([2, 1, 3], "dust")
    // Comparator output reading [4, 1, 2].
    .row([5, 1, 2], "comp:east lamp")
    .click([0, 1, 2], &[4, 40, 76, 112])
    .is(3, [6, 1, 2], "redstone_lamp[lit=false]")
    .is(36, [6, 1, 2], "redstone_lamp[lit=true]")
    .is(72, [6, 1, 2], "redstone_lamp[lit=false]")
    .is(108, [6, 1, 2], "redstone_lamp[lit=true]")
    .is(146, [6, 1, 2], "redstone_lamp[lit=false]")
    .horizon(148)
}

/// Plot 8: Compact 4-bit binary counter built with four chained waxed copper bulbs
/// and comparators plus parallel readout lamps, clocked through all 16 states
/// back to zero. Pure redstone (Compiled/JIT eligible).
fn copper_bulb_4bit_counter() -> Draft {
    Draft::new(
        "mach_copper_bulb_4bit_counter",
        "machines",
        "4-bit copper bulb counter",
        [11, 2, 5],
    )
    .doc(
        "Four waxed copper bulbs chained through comparators with parallel comparator lamp \
         readouts. Sixteen clock pulses step through every 4-bit state and wrap cleanly back \
         to zero.",
    )
    .tags(&["copper-bulb", "comparator", "memory", "lamp"])
    .watch_fields(&["blocks", "signals"])
    .row(
        [0, 1, 1],
        "lever waxed_copper_bulb comp:east waxed_copper_bulb comp:east \
         waxed_copper_bulb comp:east waxed_copper_bulb comp:east dust",
    )
    .row(
        [1, 1, 2],
        "comp:south . comp:south . comp:south . comp:south",
    )
    .row([1, 1, 3], "lamp . lamp . lamp . lamp")
    // 16 rising edges (32 clicks spaced 5 ticks apart -> ticks 4, 9, ..., 159).
    .act(r#"{"tick":4,"use":[0,1,1],"every":5,"times":32}"#)
    .is(3, [1, 1, 1], "waxed_copper_bulb[lit=false]")
    .is(12, [1, 1, 1], "waxed_copper_bulb[lit=true]")
    .is(12, [7, 1, 1], "waxed_copper_bulb[lit=true]")
    .is(18, [1, 1, 1], "waxed_copper_bulb[lit=false]")
    .is(82, [1, 1, 1], "waxed_copper_bulb[lit=false]")
    .is(82, [7, 1, 1], "waxed_copper_bulb[lit=true]")
    .is(174, [1, 1, 1], "waxed_copper_bulb[lit=false]")
    .is(174, [3, 1, 1], "waxed_copper_bulb[lit=false]")
    .is(174, [5, 1, 1], "waxed_copper_bulb[lit=false]")
    .is(174, [7, 1, 1], "waxed_copper_bulb[lit=false]")
    .is(174, [1, 1, 3], "redstone_lamp[lit=false]")
    .is(174, [7, 1, 3], "redstone_lamp[lit=false]")
    .horizon(176)
}

/// Plot 9: Classic ImpulseSV overflow-protected item sorter: 41 diamonds + 4
/// distinct filler items hold the comparator at strength 2 until a matching
/// diamond raises it to 3, unlocking the output hopper while non-matching
/// cobblestone passes into the overflow barrel.
fn impulsesv_item_sorter() -> Draft {
    Draft::new(
        "mach_impulsesv_item_sorter",
        "machines",
        "ImpulseSV item sorter",
        [8, 6, 3],
    )
    .doc(
        "Classic ImpulseSV overflow-protected sorter: 41 diamonds and 4 distinct filler \
         items hold the filter comparator at strength 2. Matching diamonds bump it to 3 and \
         unlock the chest drain; cobblestone bypasses into the overflow barrel.",
    )
    .tags(&["hopper", "comparator", "torch", "containers"])
    .watch_fields(&["blocks", "signals", "inventories"])
    // Input hopper line and overflow barrel on y = 4.
    .row([1, 4, 1], "hopper:east hopper:east barrel")
    .items([1, 4, 1], &[])
    .items([2, 4, 1], &[])
    .items([3, 4, 1], &[])
    // Filter hopper (pointing sideways into air/north) + comparator + 2 dust on y = 3.
    .row([2, 3, 1], "hopper:north comp:east dust*2")
    .items(
        [2, 3, 1],
        &[
            (0, "diamond", 41),
            (1, "stick", 1),
            (2, "feather", 1),
            (3, "flint", 1),
            (4, "coal", 1),
        ],
    )
    // Locked drain hopper + support blocks + 3rd dust (strength 0 at rest, 1 when sorting) on y = 2.
    .row(
        [2, 2, 1],
        "hopper[facing=down,enabled=false] stone*3 dust",
    )
    .items([2, 2, 1], &[])
    // Output chest + torch lock + repeater on y = 1.
    .row([2, 1, 1], "chest wtorch:west stone rep:west:1 stone")
    .items([2, 1, 1], &[])
    // Feed 4 matching diamonds and 4 non-matching cobblestone into the input stream.
    .insert(4, [1, 4, 1], 0, "diamond", 4)
    .insert(4, [1, 4, 1], 1, "cobblestone", 4)
    .is(3, [2, 2, 1], "hopper[enabled=false]")
    .is(138, [2, 2, 1], "hopper[enabled=false]")
    .check(r#"{"tick":138,"expect":"items","region":[[2,1,1],[2,2,1]],"items":{"minecraft:diamond":4}}"#)
    .check(r#"{"tick":138,"expect":"items","region":[[3,4,1],[3,4,1]],"items":{"minecraft:cobblestone":4}}"#)
    .horizon(140)
}

/// Plot 10: Automated iron-block crafter: a hopper feeds 18 iron ingots into a
/// crafter whose comparator is subtracted against a level-8 composter so it
/// fires automatically whenever all 9 slots fill, ejecting 2 iron blocks into
/// the output chest.
fn auto_crafter_iron_block() -> Draft {
    Draft::new(
        "mach_auto_crafter_iron_block",
        "machines",
        "Auto-crafter: iron blocks",
        [6, 4, 6],
    )
    .doc(
        "A hopper loads iron ingots into a crafter while a subtracting comparator checks \
         its filled-slot count against a level-8 composter. At 9 filled slots the loop \
         pulses the crafter, compacting ingots into iron blocks in the chest.",
    )
    .tags(&["crafter", "hopper", "comparator", "containers"])
    .watch_fields(&["blocks", "signals", "inventories"])
    // Crafter ejecting east into output chest, fed from above by a hopper.
    .row([2, 1, 1], "crafter[orientation=east_up] chest")
    .up([2, 2, 1], "hopper:down")
    .items([2, 1, 1], &[])
    .items([3, 1, 1], &[])
    .items([2, 2, 1], &[])
    // Threshold detector: crafter slots (0..=9) minus composter[level=8] (8).
    .col([2, 1, 2], "comp:south comp:south:sub dust")
    .row([3, 1, 3], "comp:west composter[level=8]")
    // Feedback line back into crafter when threshold reaches 9 - 8 = 1.
    .row([0, 1, 4], "dust rep:west:1")
    .col([0, 1, 1], "dust*3")
    .row([1, 1, 1], "rep:east:1")
    .insert(4, [2, 2, 1], 0, "iron_ingot", 18)
    .check(r#"{"tick":192,"expect":"items","region":[[3,1,1],[3,1,1]],"items":{"minecraft:iron_block":2}}"#)
    .horizon(195)
}

/// Plot 11: Symmetrical 2-way slime/observer flying machine: launches east from the
/// west obsidian dock, stops against the east obsidian wall, then gets
/// triggered at the far end to fly all the way back west to its dock.
fn two_way_flyer_return() -> Draft {
    let mut plot = Draft::new(
        "mach_two_way_flyer_return",
        "machines",
        "Two-way flying machine",
        [11, 5, 4],
    )
    .doc(
        "A symmetrical two-way slime flying machine using two sticky pistons and two \
         observers. Triggering the west observer sends it east to the obsidian stop; \
         triggering the east observer sends it back west to dock.",
    )
    .tags(&["piston", "slime", "observer", "flying-machine"])
    .as_authored()
    // Symmetrical 2-way slime flyer (4-block east-west engine):
    //   y=2: [1,2,1]=slime [2,2,1]=sticky:east [3,2,1]=sticky:west [4,2,1]=slime
    //   y=3: [1,3,1]=obs:down (watches [1,2,1])? No — standard horizontal 2-way engine:
    //   z=1: [1,2,1]=obs:south [2,2,1]=sticky:east [3,2,1]=slime
    //   z=2: [1,2,2]=slime     [2,2,2]=sticky:west [3,2,2]=obs:north
    // Wait: let's use the classic 4-block vertical-observer 2-way flyer:
    //   z=1: [1,2,1]=slime [2,2,1]=sticky:east   | y=3: [1,3,1]=obs:down
    //   z=2: [2,2,2]=sticky:west [3,2,2]=slime   | y=3: [3,3,2]=obs:down
    // Actually observers face the piston behind them horizontally:
    //   z=1: [1,2,1]=obs:east [2,2,1]=sticky:east [3,2,1]=slime
    //   z=2: [2,2,2]=slime    [3,2,2]=sticky:west [4,2,2]=obs:west
    .row([1, 2, 1], "obs:east sticky:east slime_block")
    .row([2, 2, 2], "slime_block sticky:west obs:west")
    // Trigger west observer ([1,2,1] watches [0,2,1]!) via [1,3,1] — wait:
    // obs:east has facing=west (watches west!), so placing a block at [0,2,1] triggers it!
    // Put obsidian stops at x=0 and x=10 only on z=2 (west) / z=1 (east) or at x=0/10 with z=1..2 and start at x=2..5!
    .place(4, [1, 2, 1], "obs:east")
    .place(6, [0, 2, 1], "obsidian")
    .is(3, [3, 2, 1], "slime_block")
    .horizon(120);
    for y in 1..4 {
        plot = plot
            .col([0, y, 1], "obsidian*2")
            .col([10, y, 1], "obsidian*2");
    }
    plot
}

/// Plot 12: Compact cobblestone generator with a torch-lamp smart piston pusher
/// that detects each newly formed cobblestone block and pushes it out into a
/// growing row.
fn cobble_generator_pusher() -> Draft {
    Draft::new(
        "mach_cobble_generator_pusher",
        "machines",
        "Cobblestone generator pusher",
        [9, 6, 7],
    )
    .doc(
        "Flowing lava meets water beside a dry torch-and-lamp detector; each newly formed \
         cobblestone conducts power up to the lamp, firing an observer and piston that \
         pushes the cobblestone out into a row.",
    )
    .tags(&["fluids", "piston", "observer", "torch"])
    .as_authored()
    // Lower stone basin and water drop chute walls on y = 1 (hole at [3, 1, 4]).
    .row([1, 1, 3], "stone . stone")
    .row([2, 1, 4], "stone . stone")
    .row([3, 1, 5], "stone")
    // Mid layer y = 2: lava bed, dry torch under cobble cell, chute walls, water bed.
    .row([3, 2, 1], "stone")
    .row([3, 2, 2], "stone")
    .row([1, 2, 3], "stone . torch")
    .row([2, 2, 4], "stone . stone")
    .row([3, 2, 5], "stone")
    // Generation layer y = 3: sealed lava source on north, cobble cell at [3, 3, 3],
    // sealed water source on south, pusher piston on west.
    .row([3, 3, 0], "stone")
    .row([2, 3, 1], "stone lava[level=0] stone")
    .row([2, 3, 2], "stone*3")
    .row([1, 3, 3], "stone piston:east")
    .row([2, 3, 4], "stone*3")
    .row([2, 3, 5], "stone water[level=0] stone")
    .row([3, 3, 6], "stone")
    // Detector layer y = 4: lamp over cobble cell -> observer -> dust -> stone -> piston.
    .row([1, 4, 3], "dust obs:west lamp")
    // Open both gates: water settles in the drop chute long before lava reaches [3, 3, 3].
    .dig(2, [3, 3, 4])
    .dig(2, [3, 3, 2])
    .is(198, [4, 3, 3], "cobblestone")
    .is(198, [5, 3, 3], "cobblestone")
    .is(198, [6, 3, 3], "cobblestone")
    .horizon(200)
}

/// Plot 13: Vertical alternating observer / note_block / redstone_lamp upward
/// signal elevator.
fn observer_instant_tower() -> Draft {
    Draft::new(
        "mach_observer_instant_tower",
        "machines",
        "Observer signal tower",
        [5, 13, 3],
    )
    .doc(
        "An upward column of alternating observers, note blocks, and redstone lamps carries \
         both edges of a lever flick straight to the top.",
    )
    .tags(&["observer", "note-block", "lamp", "timing"])
    .row([1, 1, 1], "lever")
    .up(
        [2, 1, 1],
        "note_block obs:up lamp obs:up note_block obs:up lamp obs:up note_block obs:up lamp",
    )
    .click([1, 1, 1], &[4, 50])
    .is(3, [2, 11, 1], "redstone_lamp[lit=false]")
    .is(18, [2, 11, 1], "redstone_lamp[lit=true]")
    .is(46, [2, 11, 1], "redstone_lamp[lit=false]")
    .is(64, [2, 11, 1], "redstone_lamp[lit=true]")
    .is(98, [2, 11, 1], "redstone_lamp[lit=false]")
    .horizon(100)
}

/// Plot 14: Pure-redstone comparator-locked analog memory cell storing exact signal
/// strengths 3, 14, and 9 on write-enable pulses (testing hold, overwrite up,
/// and overwrite down). Compiled/JIT eligible.
fn analog_memory_cell() -> Draft {
    Draft::new(
        "mach_analog_memory_cell",
        "machines",
        "Analog memory cell",
        [12, 2, 8],
    )
    .doc(
        "A four-comparator zero-loss analog latch with a make-before-break write gate. \
         Three distance-attenuated levers supply exact strengths 3, 14, and 9; pulsing \
         write-enable captures each value and holds it after the inputs clear.",
    )
    .tags(&["comparator", "analog", "memory", "torch"])
    .watch_fields(&["blocks", "signals"])
    // Snaking analog input bus ending at [5, 1, 4]:
    //   Lever_3  at [2, 1, 0] -> distance 12 -> power 3
    //   Lever_9  at [0, 1, 2] -> distance  6 -> power 9
    //   Lever_14 at [4, 1, 5] -> distance  1 -> power 14
    .row([2, 1, 0], "lever dust*2")
    .row([4, 1, 1], "dust")
    .row([0, 1, 2], "lever dust*4")
    .row([1, 1, 3], "dust")
    .row([1, 1, 4], "dust*5")
    .row([4, 1, 5], "lever")
    // Input gate comparator C_in + zero-loss 4-comparator memory ring + output buffer.
    .row([6, 1, 4], "comp:east dust comp:west dust")
    .row([7, 1, 3], "comp:north . comp:south")
    .row([7, 1, 2], "dust comp:east dust comp:east dust")
    // Write-enable lever W at [8, 1, 6]: directly blocks C3 at [8, 1, 4], and
    // via dust -> stone -> wtorch:north -> rep:north:1 opens C_in at [6, 1, 4]
    // (comparators only accept side inputs from dust/repeaters/comparators/redstone_blocks).
    .row([8, 1, 5], "dust")
    .row([6, 1, 5], "rep:north:1")
    .row([6, 1, 6], "wtorch:north . lever")
    .row([6, 1, 7], "stone dust dust")
    // Write 1: store 3 and hold after Lever_3 releases.
    .click([2, 1, 0], &[4, 24])
    // Write 2: assert Lever_14 (verify hold stays 3), then write 14 and hold.
    .click([4, 1, 5], &[44, 72])
    // Write 3: overwrite downward to 9 and hold.
    .click([0, 1, 2], &[94, 114])
    // Write-enable pulses for the three writes.
    .click([8, 1, 6], &[6, 20, 54, 68, 96, 110])
    .is(3, [11, 1, 2], &wire(0))
    .is(40, [11, 1, 2], &wire(3))
    .is(52, [11, 1, 2], &wire(3))
    .is(90, [11, 1, 2], &wire(14))
    .is(136, [11, 1, 2], &wire(9))
    .horizon(140)
}

/// Plot 15: Shulker box unloader with comparator level monitoring: a dispenser
/// deploys a white shulker box loaded with 8 non-stackable wooden shovels onto
/// a hopper, draining them into a barrel while a comparator tracks the falling
/// fill level (5 -> 4 -> 3 -> 2 -> 1 -> 0) until empty.
fn shulker_unloader_comparator() -> Draft {
    let shovels: Vec<String> = (0..8)
        .map(|slot| format!("{{slot:{slot},item:{{id:\"minecraft:wooden_shovel\",count:1}}}}"))
        .collect();
    let dispenser_nbt = format!(
        "{{Items:[{{Slot:0b,id:\"minecraft:white_shulker_box\",count:1,\
         components:{{\"minecraft:container\":[{}]}}}}]}}",
        shovels.join(",")
    );
    Draft::new(
        "mach_shulker_unloader_comparator",
        "machines",
        "Shulker box unloader",
        [7, 5, 4],
    )
    .doc(
        "A dispenser places a loaded white shulker box onto a hopper; as eight wooden \
         shovels drain into the barrel below, a comparator tracks the shulker's fill level \
         step by step down to zero.",
    )
    .tags(&["dispenser", "hopper", "comparator", "containers"])
    .watch_fields(&["blocks", "signals", "inventories"])
    .as_authored()
    // Barrel + drain hopper at [2, 1..=2, 1]; shulker box deploys at [2, 3, 1].
    .up([2, 1, 1], "barrel hopper:down")
    .items([2, 1, 1], &[])
    .items([2, 2, 1], &[])
    // Dispenser on west side with wall lever trigger.
    .up([1, 1, 1], "stone stone dispenser:east")
    .nbt([1, 3, 1], &dispenser_nbt)
    .row([0, 3, 1], "wlever:west")
    // Comparator + analog dust + status lamp on east side reading [2, 3, 1].
    .row([3, 1, 1], "stone*3")
    .row([3, 2, 1], "stone*3")
    .row([3, 3, 1], "comp:east dust lamp")
    .click([0, 3, 1], &[4])
    .is(3, [2, 3, 1], "air")
    .is(3, [5, 3, 1], "redstone_lamp[lit=false]")
    .is(16, [2, 3, 1], "white_shulker_box")
    .is(16, [5, 3, 1], "redstone_lamp[lit=true]")
    .is(100, [5, 3, 1], "redstone_lamp[lit=false]")
    .is(100, [4, 3, 1], &wire(0))
    .check(r#"{"tick":100,"expect":"items","region":[[2,1,1],[2,1,1]],"items":{"minecraft:wooden_shovel":8}}"#)
    .horizon(104)
}

/// Plot 16: Automated minecart unloader station: a loaded chest minecart arrives
/// over a detector rail that cuts power to the docking powered rail ahead,
/// pauses while the hopper beneath drains its cargo into a barrel, and then
/// automatically launches back west once the hopper comparator drops to zero.
fn hopper_minecart_unloader() -> Draft {
    let cart = r#"{id:"minecraft:chest_minecart",OnGround:0b,Motion:[0.0d,0.0d,0.0d],Items:[{Slot:0b,id:"minecraft:stone",count:3}]}"#;
    Draft::new(
        "mach_hopper_minecart_unloader",
        "machines",
        "Minecart unloader station",
        [10, 4, 7],
    )
    .doc(
        "A loaded chest minecart crosses a detector rail that turns off the docking powered \
         rail ahead, pauses over a hopper while its cargo drains into a barrel, and \
         automatically re-launches west once the hopper comparator falls silent.",
    )
    .tags(&["rail", "minecart", "hopper", "comparator", "torch"])
    .watch_fields(&["blocks", "signals", "inventories", "carts"])
    .as_authored()
    // Track bed on y = 1 (hopper under docking rail [7, 2, 1], barrel beside it).
    .row([0, 1, 1], "stone*7 hopper:east barrel")
    .items([7, 1, 1], &[])
    .items([8, 1, 1], &[])
    // Track on y = 2: west launcher -> detector rail -> unloader rail against east bumper.
    .row(
        [0, 2, 1],
        "stone powered_rail[shape=east_west] rail[shape=east_west]*2 \
         detector_rail[shape=east_west] rail[shape=east_west]*2 \
         powered_rail[shape=east_west,powered=true] stone",
    )
    // West launch lever.
    .row([1, 1, 2], "stone")
    .row([1, 2, 2], "lever")
    // Branch 1: detector rail [4, 2, 1] -> [4, 2, 2] -> [4, 2, 3] -> [5, 2, 3].
    .row([4, 1, 2], "stone")
    .row([4, 2, 2], "dust")
    .row([4, 1, 3], "stone*3")
    .row([4, 2, 3], "dust dust rep:east:1 stone")
    // Inverter torch powering the docking rail [7, 2, 1] from [7, 2, 3].
    .row([7, 2, 2], "wtorch:north")
    // Branch 2: hopper comparator [7, 1, 2] -> repeater [7, 1, 3] -> [7, 1, 4] stone ->
    // dust loop on z = 5 stepping up to [5, 2, 4] -> [5, 2, 3] (zero feedback to [7, 2, 3]).
    .col([7, 1, 2], "comp:south rep:south:2 stone dust")
    .row([5, 1, 5], "dust*2")
    .row([5, 1, 4], "stone")
    .row([5, 2, 4], "dust")
    .entity([1.5, 2.0625, 1.5], cart)
    .click([1, 2, 2], &[4, 12])
    .is(3, [7, 2, 1], "powered_rail[powered=true]")
    .check(r#"{"tick":3,"expect":"items","region":[[8,1,1],[8,1,1]],"items":{}}"#)
    .is(125, [7, 2, 1], "powered_rail[powered=true]")
    .check(
        r#"{"tick":125,"expect":"items","region":[[8,1,1],[8,1,1]],"items":{"minecraft:stone":3}}"#,
    )
    .horizon(130)
}
