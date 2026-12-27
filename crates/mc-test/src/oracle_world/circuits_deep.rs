//! Deep composite redstone circuits, typed-port machines, and Vanilla 26.2
//! block/projectile/rail/fluid oracle plots.
//!
//! Every plot starts completely at rest, fits in a single-chunk cell
//! (`width <= 13`, `depth <= 10`, `height <= 32`), uses distinct `x` columns
//! for multiple authored entities (since `generate::place_entity` keys entity
//! UUIDs on `cell[0]`), and records the relevant capture channels.

use super::generate::Draft;

const CART_REST: &str = "OnGround:0b,Motion:[0.0d,0.0d,0.0d]";
const WATCH_FLUID: &[&str] = &["blocks", "signals", "inventories"];

fn wire(power: u8) -> String {
    format!("redstone_wire[power={power}]")
}

fn cart(kind: &str, more: &str) -> String {
    format!(r#"{{id:"minecraft:{kind}",{CART_REST}{more}}}"#)
}

fn stone_stacks(slots: u8) -> String {
    let entries: Vec<String> = (0..slots)
        .map(|slot| format!(r#"{{Slot:{slot}b,id:"minecraft:stone",count:64}}"#))
        .collect();
    format!(",Items:[{}]", entries.join(","))
}

/// All 22 deep circuit, redstone, and physics oracle plots.
pub fn all() -> Vec<Draft> {
    vec![
        // Category: "composites" (1..=8)
        comp_3bit_copper_bulb_counter(),
        comp_4bit_repeater_shift_reg(),
        comp_dropper_item_elevator(),
        comp_etho_clock_4_item(),
        comp_analog_subtractor(),
        comp_1tick_monostable(),
        comp_minecart_call_station(),
        comp_priority_encoder_4bit(),
        // Categories: "diodes", "containers", "observers", "pistons",
        //             "projectiles", "rails", "fluids" (9..=22)
        rs_copper_bulb_comparator_lit(),
        rs_chiseled_bookshelf_hopper_slots(),
        rs_jukebox_hopper_insert_extract(),
        rs_crafter_disabled_slot_order(),
        rs_lectern_comparator_page_levels(),
        rs_observer_rail_shape_flip(),
        rs_piston_qc_diagonal_bud(),
        rs_repeater_1_2_3_4_race(),
        phys_arrow_target_center_vs_corner(),
        phys_wind_charge_oak_vs_iron_doors(),
        phys_cart_chest_vs_empty_slope(),
        phys_cart_tnt_vs_hopper_detector(),
        phys_lava_water_all_three(),
        phys_waterlogged_slab_containment(),
    ]
}

// ============================================================================
// Category "composites" (8 plots)
// ============================================================================

/// Plot 1: 3-stage copper bulb binary UP-counter with typed `@io.count`
/// (`unsigned:3`) port, pulsed 8 times to count `0 -> 1 -> ... -> 7 -> 0`.
fn comp_3bit_copper_bulb_counter() -> Draft {
    // Inverting each inter-stage carry through a wall torch turns the chain
    // into a true binary up-counter: each falling edge of bit N's lit state
    // creates a rising edge into bit N+1.
    // Chest at x = 1 ([1, 1, 12]) orders @io.count cells strictly by distance:
    //   bit 0: [1, 1, 1] (d^2 = 121)
    //   bit 1: [5, 1, 1] (d^2 = 137)
    //   bit 2: [9, 1, 1] (d^2 = 185)
    let mut plot = Draft::new(
        "comp_3bit_copper_bulb_counter",
        "composites",
        "3-bit copper bulb up-counter",
        [11, 2, 3],
    )
    .doc(
        "Three waxed copper bulbs chained through comparator-and-torch carry inverters form a \
         3-bit binary up-counter with a typed @io.count (unsigned:3) port, counting 0 through 7 \
         and wrapping cleanly back to 0 across eight clock pulses.",
    )
    .tags(&["copper-bulb", "comparator", "torch", "memory", "typed-io"])
    .as_authored()
    .watch_fields(&["blocks", "signals"])
    .chest_x(1)
    .port("count", false, "unsigned:3", &[[1, 1, 1], [5, 1, 1], [9, 1, 1]])
    .row(
        [0, 1, 1],
        "lever waxed_copper_bulb comp:east stone wtorch:east \
         waxed_copper_bulb[lit=false,powered=true] comp:east stone wtorch:east \
         waxed_copper_bulb[lit=false,powered=true]",
    )
    // 8 full rising/falling pulses (ON at 4, 24, ..., 144; OFF at 14, 34, ..., 154).
    .act(r#"{"tick":4,"use":[0,1,1],"every":10,"times":16}"#)
    .check(r#"{"tick":3,"expect":"io","io":{"count":0}}"#)
    .horizon(168);

    for (step, expected) in [1u8, 2, 3, 4, 5, 6, 7, 0].into_iter().enumerate() {
        let check_tick = 22 + 20 * step as u64;
        plot = plot.check(&format!(
            r#"{{"tick":{check_tick},"expect":"io","io":{{"count":{expected}}}}}"#
        ));
    }
    plot
}

/// Plot 2: 4-bit repeater-locked shift register driven by a data lever and a
/// zero-race 6-gt clock unlock pulse shifting bits across four output lamps.
fn comp_4bit_repeater_shift_reg() -> Draft {
    // Data repeaters have 4-gt delay (`rep:east:2`); each clock click triggers
    // `obs:north -> rep:north:3 -> wtorch:north`, unlocking all four lock
    // repeaters (`rep:north:1`) for an exact 6-gt window so every stage shifts
    // once at +4 gt and re-locks at +6 gt before any cascaded +8 gt change.
    Draft::new(
        "comp_4bit_repeater_shift_reg",
        "composites",
        "4-bit repeater shift register",
        [11, 2, 9],
    )
    .doc(
        "Four 2-tick data repeaters alternated with readout lamps are held locked by a shared \
         clock rail. Each clock lever flick emits a 6-tick unlock window (observer stretched by \
         a 3-tick repeater and inverted by a torch), shifting the data bit cleanly one stage \
         east with zero shoot-through.",
    )
    .tags(&["repeater", "locking", "observer", "memory", "timing"])
    .watch_fields(&["blocks", "signals"])
    // Data chain + 4 readout lamps (Q0..Q3 at x = 3, 5, 7, 9).
    .row(
        [0, 1, 1],
        "lever dust rep:east:2 lamp rep:east:2 lamp rep:east:2 lamp rep:east:2 lamp",
    )
    // Four side-lock repeaters pointing north into the data repeaters.
    .row(
        [2, 1, 2],
        "rep:north:1 . rep:north:1 . rep:north:1 . rep:north:1",
    )
    // Shared lock rail held HIGH at rest by the inverter torch at [1, 1, 3].
    .row([1, 1, 3], "wtorch:north dust*7")
    // Clock pulse generator: lever -> observer -> 3-tick stretcher -> torch support block.
    .col([1, 1, 4], "stone rep:north:3 obs:north lever")
    // Data sequence: 1 (tick 4), 0 (tick 34), 1 (tick 64), keep 1, 0 (tick 124).
    .click([0, 1, 1], &[4, 34, 64, 124])
    // Five clock edges (observer pulses on every lever flip).
    .click([1, 1, 7], &[8, 38, 68, 98, 128])
    // Initial rest: 0000.
    .is(3, [3, 1, 1], "redstone_lamp[lit=false]")
    .is(3, [5, 1, 1], "redstone_lamp[lit=false]")
    .is(3, [7, 1, 1], "redstone_lamp[lit=false]")
    .is(3, [9, 1, 1], "redstone_lamp[lit=false]")
    // After shift 1 (in=1): 1000.
    .is(32, [3, 1, 1], "redstone_lamp[lit=true]")
    .is(32, [5, 1, 1], "redstone_lamp[lit=false]")
    .is(32, [7, 1, 1], "redstone_lamp[lit=false]")
    .is(32, [9, 1, 1], "redstone_lamp[lit=false]")
    // After shift 2 (in=0): 0100.
    .is(62, [3, 1, 1], "redstone_lamp[lit=false]")
    .is(62, [5, 1, 1], "redstone_lamp[lit=true]")
    .is(62, [7, 1, 1], "redstone_lamp[lit=false]")
    .is(62, [9, 1, 1], "redstone_lamp[lit=false]")
    // After shift 3 (in=1): 1010.
    .is(92, [3, 1, 1], "redstone_lamp[lit=true]")
    .is(92, [5, 1, 1], "redstone_lamp[lit=false]")
    .is(92, [7, 1, 1], "redstone_lamp[lit=true]")
    .is(92, [9, 1, 1], "redstone_lamp[lit=false]")
    // After shift 4 (in=1): 1101.
    .is(122, [3, 1, 1], "redstone_lamp[lit=true]")
    .is(122, [5, 1, 1], "redstone_lamp[lit=true]")
    .is(122, [7, 1, 1], "redstone_lamp[lit=false]")
    .is(122, [9, 1, 1], "redstone_lamp[lit=true]")
    // After shift 5 (in=0): 0110.
    .is(152, [3, 1, 1], "redstone_lamp[lit=false]")
    .is(152, [5, 1, 1], "redstone_lamp[lit=true]")
    .is(152, [7, 1, 1], "redstone_lamp[lit=true]")
    .is(152, [9, 1, 1], "redstone_lamp[lit=false]")
    .horizon(156)
}

/// Plot 3: 4-block vertical dropper item elevator driven by a bottom
/// comparator clock and an upward observer wave lifting 3 diamonds to a top
/// barrel.
fn comp_dropper_item_elevator() -> Draft {
    Draft::new(
        "comp_dropper_item_elevator",
        "composites",
        "4-block dropper item elevator",
        [9, 7, 5],
    )
    .doc(
        "Four stacked upward droppers lift items into a top barrel. A subtracting comparator \
         clock detects items in the bottom dropper and sends rising and falling waves up a \
         vertical observer column, firing each dropper 2 ticks after the one below it until all \
         three diamonds arrive in the barrel and the tower returns to rest.",
    )
    .tags(&["dropper", "observer", "comparator", "containers", "timing"])
    .watch_fields(&["blocks", "signals", "inventories"])
    // 4-dropper tower + top barrel at [4, 1..=5, 2].
    .up([4, 1, 2], "dropper:up*4 barrel")
    .items([4, 1, 2], &[])
    .items([4, 2, 2], &[])
    .items([4, 3, 2], &[])
    .items([4, 4, 2], &[])
    .items([4, 5, 2], &[])
    // Horizontal observers pulsing each dropper cleanly in bottom-to-top order.
    .up([3, 1, 2], "obs:east*4")
    // Vertical wave column: note block at bottom + 3 upward observers.
    .up([2, 1, 2], "note_block obs:up*3")
    // Input repeater driving the wave column.
    .row([0, 1, 2], "dust rep:east:1")
    // Subtracting comparator clock reading the bottom dropper [4, 1, 2].
    .row([5, 1, 2], "comp:east:sub rep:east:2 dust")
    .row([5, 1, 3], "dust*3")
    // Isolated return bus along z = 0 routing clock pulses to [0, 1, 2].
    .row([0, 1, 0], "dust*8")
    .row([0, 1, 1], "dust")
    .row([7, 1, 1], "dust")
    .insert(4, [4, 1, 2], 0, "diamond", 3)
    .check(r#"{"tick":3,"expect":"items","region":[[4,5,2],[4,5,2]],"items":{}}"#)
    .check(
        r#"{"tick":100,"expect":"items","region":[[4,5,2],[4,5,2]],"items":{"minecraft:diamond":3}}"#,
    )
    .check(r#"{"tick":100,"expect":"items","region":[[4,1,2],[4,4,2]],"items":{}}"#)
    .horizon(105)
}

/// Plot 4: Compact 4-item Etho hopper clock toggling an output lamp across two
/// complete half-cycles once items are inserted.
fn comp_etho_clock_4_item() -> Draft {
    Draft::new(
        "comp_etho_clock_4_item",
        "composites",
        "4-item Etho hopper clock",
        [8, 2, 4],
    )
    .doc(
        "Classic Etho hopper clock with two facing hoppers, comparators, sticky pistons, and a \
         redstone block. Inserting four stones into the unlocked hopper starts the oscillator, \
         toggling the output lamp ON and OFF across two full half-cycles.",
    )
    .tags(&["hopper", "piston", "comparator", "clock", "timing"])
    .watch_fields(&["blocks", "signals", "inventories"])
    .row([4, 1, 0], "lamp")
    .row([1, 1, 1], "dust sticky:east rs . sticky:west dust")
    .row(
        [1, 1, 2],
        "stone comp:west hopper:east hopper:west comp:east stone",
    )
    .items([3, 1, 2], &[])
    .items([4, 1, 2], &[])
    // Insert 4 items into the unlocked east hopper at tick 4 to start the clock.
    .insert(4, [4, 1, 2], 0, "stone", 4)
    .is(3, [3, 1, 1], "redstone_block")
    .is(3, [4, 1, 0], "redstone_lamp[lit=false]")
    // Half-cycle 1: redstone block shifts east, lighting the output lamp.
    .is(46, [4, 1, 1], "redstone_block")
    .is(46, [4, 1, 0], "redstone_lamp[lit=true]")
    // Half-cycle 2: redstone block shifts back west, extinguishing the lamp.
    .is(70, [3, 1, 1], "redstone_block")
    .is(70, [4, 1, 0], "redstone_lamp[lit=false]")
    // Half-cycle 3: redstone block flips east again.
    .is(96, [4, 1, 1], "redstone_block")
    .is(96, [4, 1, 0], "redstone_lamp[lit=true]")
    // Half-cycle 4: redstone block returns west again.
    .is(120, [3, 1, 1], "redstone_block")
    .is(120, [4, 1, 0], "redstone_lamp[lit=false]")
    .check(
        r#"{"tick":120,"expect":"items","region":[[3,1,2],[4,1,2]],"items":{"minecraft:stone":4}}"#,
    )
    .horizon(130)
}

/// Plot 5: Analog comparator subtractor verifying `max(0, A - B)` across four
/// container fill combinations (`12 - 0 = 12`, `12 - 5 = 7`, `12 - 9 = 3`,
/// `max(0, 12 - 14) = 0`).
fn comp_analog_subtractor() -> Draft {
    let mut plot = Draft::new(
        "comp_analog_subtractor",
        "composites",
        "Analog barrel subtractor",
        [6, 2, 5],
    )
    .doc(
        "A subtracting comparator computes max(0, A - B) directly from two barrels. Filling \
         barrel A to strength 12 and stepping barrel B through 0, 5, 9, and 14 produces exact \
         output strengths 12, 7, 3, and 0 (clamped at zero).",
    )
    .tags(&["comparator", "analog", "containers"])
    .watch_fields(&["blocks", "signals", "inventories"])
    .row([1, 1, 1], "barrel comp:east:sub dust lamp")
    .col([2, 1, 2], "comp:north barrel")
    .items([1, 1, 1], &[])
    .items([2, 1, 3], &[])
    .is(3, [3, 1, 1], &wire(0))
    .is(3, [4, 1, 1], "redstone_lamp[lit=false]")
    .is(12, [3, 1, 1], &wire(12))
    .is(12, [4, 1, 1], "redstone_lamp[lit=true]")
    .is(22, [3, 1, 1], &wire(7))
    .is(22, [4, 1, 1], "redstone_lamp[lit=true]")
    .is(32, [3, 1, 1], &wire(3))
    .is(32, [4, 1, 1], "redstone_lamp[lit=true]")
    .is(44, [3, 1, 1], &wire(0))
    .is(44, [4, 1, 1], "redstone_lamp[lit=false]")
    .horizon(48);

    // Barrel A: 22 full stacks -> floor(22 * 14 / 27) + 1 = 12.
    for slot in 0..22 {
        plot = plot.insert(4, [1, 1, 1], slot, "stone", 64);
    }
    // Barrel B: 8 stacks -> 5, +8 stacks (16) -> 9, +10 stacks (26) -> 14.
    for slot in 0..8 {
        plot = plot.insert(14, [2, 1, 3], slot, "stone", 64);
    }
    for slot in 8..16 {
        plot = plot.insert(24, [2, 1, 3], slot, "stone", 64);
    }
    for slot in 16..26 {
        plot = plot.insert(34, [2, 1, 3], slot, "stone", 64);
    }
    plot
}

/// Plot 6: Upward sticky-piston 1-tick rising-edge monostable turning long
/// lever holds into crisp 2-gt pulses toggling a copper bulb without
/// retriggering on release.
fn comp_1tick_monostable() -> Draft {
    Draft::new(
        "comp_1tick_monostable",
        "composites",
        "1-tick piston monostable",
        [8, 4, 3],
    )
    .doc(
        "A rising-edge sticky-piston monostable lifts a conducting stone block out from between \
         two repeaters on the same tick it powers, shortening a 20-tick lever hold into an \
         exact 2-tick pulse that toggles a copper bulb once without retriggering on release.",
    )
    .tags(&["piston", "repeater", "copper-bulb", "pulse"])
    .watch_fields(&["blocks", "signals"])
    // Support row on y = 1 with upward sticky piston at [3, 1, 1].
    .row([1, 1, 1], "stone stone sticky:up stone*4")
    // Signal line on y = 2: lever -> rep -> lifted stone -> rep -> bulb -> comp -> lamp.
    .row(
        [1, 2, 1],
        "lever rep:east:1 stone rep:east:1 waxed_copper_bulb comp:east lamp",
    )
    // Two long 20-tick holds: [4..24] and [44..64].
    .click([1, 2, 1], &[4, 24, 44, 64])
    .is(3, [5, 2, 1], "waxed_copper_bulb[lit=false,powered=false]")
    .is(3, [7, 2, 1], "redstone_lamp[lit=false]")
    // While lever is still held ON, output repeater is already OFF and bulb is lit.
    .is(18, [3, 3, 1], "stone")
    .is(18, [4, 2, 1], "repeater[powered=false]")
    .is(18, [5, 2, 1], "waxed_copper_bulb[lit=true,powered=false]")
    .is(18, [7, 2, 1], "redstone_lamp[lit=true]")
    // After lever release at tick 24, stone returns without retriggering the bulb.
    .is(38, [3, 2, 1], "stone")
    .is(38, [5, 2, 1], "waxed_copper_bulb[lit=true,powered=false]")
    .is(38, [7, 2, 1], "redstone_lamp[lit=true]")
    // Second long hold toggles the bulb back OFF cleanly.
    .is(58, [5, 2, 1], "waxed_copper_bulb[lit=false,powered=false]")
    .is(58, [7, 2, 1], "redstone_lamp[lit=false]")
    // Second release leaves the bulb OFF and stone back at rest.
    .is(78, [3, 2, 1], "stone")
    .is(78, [5, 2, 1], "waxed_copper_bulb[lit=false,powered=false]")
    .horizon(80)
}

/// Plot 7: Complete mini minecart call-and-return station: stone button
/// launches the cart, detector rail latches a copper bulb, east bounce rails
/// rebound it off a stop wall, and the cart brakes back to rest on the
/// unpowered station rail.
fn comp_minecart_call_station() -> Draft {
    Draft::new(
        "comp_minecart_call_station",
        "composites",
        "Minecart call & return station",
        [10, 3, 6],
    )
    .doc(
        "Pressing the call button powers the station's launch rails for 20 ticks, sending the \
         cart east across a detector rail that latches a waxed copper bulb, rebounding it off \
         the east stop wall via powered bounce rails, and braking it back to rest once the \
         station rails unpower.",
    )
    .tags(&["rail", "minecart", "copper-bulb", "button"])
    .watch_fields(&["blocks", "signals", "carts"])
    // Permanent power beneath the east rebound rails at x = 6..=7.
    .row([6, 0, 1], "rs")
    // Main track: west wall -> station brake/launch -> flat -> detector -> rebound -> east wall.
    .row(
        [0, 1, 1],
        "stone powered_rail[shape=east_west]*2 rail[shape=east_west]*2 \
         detector_rail[shape=east_west] powered_rail[shape=east_west]*2 stone",
    )
    // Station call button.
    .row([1, 1, 2], "stone_button[face=floor]")
    // Detector-latched copper bulb + comparator + status lamp.
    .col([5, 1, 2], "waxed_copper_bulb comp:south lamp")
    .entity([1.5, 1.0625, 1.5], &cart("minecart", ""))
    .click([1, 1, 2], &[4])
    .is(3, [1, 1, 1], "powered_rail[powered=false]")
    .is(3, [5, 1, 2], "waxed_copper_bulb[lit=false]")
    .is(3, [5, 1, 4], "redstone_lamp[lit=false]")
    .is(10, [1, 1, 1], "powered_rail[powered=true]")
    .is(75, [1, 1, 1], "powered_rail[powered=false]")
    .is(75, [5, 1, 1], "detector_rail[powered=false]")
    .is(75, [5, 1, 2], "waxed_copper_bulb[lit=true,powered=false]")
    .is(75, [5, 1, 4], "redstone_lamp[lit=true]")
    .horizon(80)
}

/// Plot 8: Planar 4-input priority encoder (`Q1 = I3 | I2`,
/// `Q0 = I3 | (I1 & !I2)`) with typed `@io.in` (`unsigned:4`) and `@io.out`
/// (`unsigned:2`) ports tested across `0001`, `0011`, `0101`, `1001`, `0110`,
/// and `0000`.
fn comp_priority_encoder_4bit() -> Draft {
    // Chest at x = 1 ([1, 1, 12]) orders both ports strictly LSB-first by x:
    //   @io.in:  I0=[1,1,7], I1=[3,1,7], I2=[5,1,7], I3=[7,1,7]
    //   @io.out: Q0=[3,1,2], Q1=[5,1,2]
    let mut plot = Draft::new(
        "comp_priority_encoder_4bit",
        "composites",
        "4-bit priority encoder",
        [9, 2, 9],
    )
    .doc(
        "A planar 4-to-2 priority encoder using a subtracting comparator for (I1 AND NOT I2) \
         and isolated diode OR merges for I3. Typed ports @io.in (unsigned:4) and @io.out \
         (unsigned:2) verify priority resolution across 0001, 0011, 0101, 1001, 0110, and 0000.",
    )
    .tags(&["comparator", "repeater", "lamp", "typed-io"])
    .watch_fields(&["blocks", "signals"])
    .chest_x(1)
    .port(
        "in",
        true,
        "unsigned:4",
        &[[1, 1, 7], [3, 1, 7], [5, 1, 7], [7, 1, 7]],
    )
    .port("out", false, "unsigned:2", &[[3, 1, 2], [5, 1, 2]])
    // Input levers I0..I3 on z = 7 and isolating input repeaters on z = 6.
    .row([1, 1, 7], "lever . lever . lever . lever")
    .row([1, 1, 6], "rep:north:1 . rep:north:1 . rep:north:1 . rep:north:1")
    // Logic layer: I0 indicator lamp, I1 & !I2 subtractor (side from I2), I2 & I3 buses.
    .row([1, 1, 5], "lamp . comp:north:sub rep:west:1 dust . dust")
    .row([3, 1, 4], "rep:north:1 . rep:north:1 . dust")
    // South-side OR drivers for Q0 and Q1, plus I3 bus continuing north.
    .row([3, 1, 3], "rep:north:1 . rep:north:1 . dust")
    // Output lamps Q0 ([3,1,2]) and Q1 ([5,1,2]).
    .row([3, 1, 2], "lamp . lamp . dust")
    // North-side OR drivers carrying I3 into both Q0 and Q1.
    .row([3, 1, 1], "rep:south:1 . rep:south:1 . dust")
    .row([3, 1, 0], "dust*5")
    .horizon(148);

    for (step, (input, expected)) in [
        (0b0001_u8, 0_u8),
        (0b0011, 1),
        (0b0101, 2),
        (0b1001, 3),
        (0b0110, 2),
        (0b0000, 0),
    ]
    .into_iter()
    .enumerate()
    {
        let tick = 4 + 24 * step as u64;
        plot = plot
            .act(&format!(r#"{{"tick":{tick},"set":{{"in":{input}}}}}"#))
            .check(&format!(
                r#"{{"tick":{},"expect":"io","io":{{"out":{expected}}}}}"#,
                tick + 20
            ));
    }
    plot.is(24, [1, 1, 5], "redstone_lamp[lit=true]")
        .is(144, [1, 1, 5], "redstone_lamp[lit=false]")
}

// ============================================================================
// Categories "diodes", "containers", "observers", "pistons",
//            "projectiles", "rails", "fluids" (14 plots)
// ============================================================================

/// Plot 9: Comparator reads a copper bulb's `lit` state (15 vs 0) completely
/// independent of its `powered` state across all four `(lit, powered)` states.
fn rs_copper_bulb_comparator_lit() -> Draft {
    Draft::new(
        "rs_copper_bulb_comparator_lit",
        "diodes",
        "Copper bulb comparator vs powered",
        [6, 2, 4],
    )
    .doc(
        "A comparator reading a waxed copper bulb outputs 15 whenever lit=true and 0 whenever \
         lit=false, regardless of whether powered is true or false across four lever toggles.",
    )
    .tags(&["copper-bulb", "comparator", "memory"])
    .watch_fields(&["blocks", "signals"])
    .row([0, 1, 1], "lever waxed_copper_bulb comp:east dust lamp")
    .click([0, 1, 1], &[4, 14, 24, 34])
    .is(3, [1, 1, 1], "waxed_copper_bulb[lit=false,powered=false]")
    .is(3, [3, 1, 1], &wire(0))
    .is(10, [1, 1, 1], "waxed_copper_bulb[lit=true,powered=true]")
    .is(10, [3, 1, 1], &wire(15))
    .is(10, [4, 1, 1], "redstone_lamp[lit=true]")
    .is(20, [1, 1, 1], "waxed_copper_bulb[lit=true,powered=false]")
    .is(20, [3, 1, 1], &wire(15))
    .is(20, [4, 1, 1], "redstone_lamp[lit=true]")
    .is(30, [1, 1, 1], "waxed_copper_bulb[lit=false,powered=true]")
    .is(30, [3, 1, 1], &wire(0))
    .is(30, [4, 1, 1], "redstone_lamp[lit=false]")
    .is(42, [1, 1, 1], "waxed_copper_bulb[lit=false,powered=false]")
    .is(42, [3, 1, 1], &wire(0))
    .horizon(46)
}

/// Plot 10: Top hopper feeds 3 books sequentially into a `chiseled_bookshelf`
/// while a comparator tracks `last_interacted_slot` strength (`1 -> 2 -> 3`).
fn rs_chiseled_bookshelf_hopper_slots() -> Draft {
    Draft::new(
        "rs_chiseled_bookshelf_hopper_slots",
        "containers",
        "Hopper fills chiseled bookshelf",
        [5, 4, 5],
    )
    .doc(
        "A top hopper feeds three books one by one into a chiseled bookshelf. Each insertion \
         fills the next empty slot (0, 1, 2) and updates the comparator readout for \
         last_interacted_slot from 0 to 1, 2, and 3.",
    )
    .tags(&["hopper", "comparator", "containers", "analog"])
    .watch_fields(&["blocks", "signals", "inventories"])
    .col([2, 1, 1], "chiseled_bookshelf[facing=north] comp:south dust")
    .up([2, 2, 1], "hopper:down")
    .items([2, 2, 1], &[])
    .insert(4, [2, 2, 1], 0, "book", 1)
    .insert(20, [2, 2, 1], 0, "book", 1)
    .insert(36, [2, 2, 1], 0, "book", 1)
    .is(3, [2, 1, 3], &wire(0))
    .is(
        16,
        [2, 1, 1],
        "chiseled_bookshelf[slot_0_occupied=true,slot_1_occupied=false]",
    )
    .is(16, [2, 1, 3], &wire(1))
    .is(
        32,
        [2, 1, 1],
        "chiseled_bookshelf[slot_0_occupied=true,slot_1_occupied=true,slot_2_occupied=false]",
    )
    .is(32, [2, 1, 3], &wire(2))
    .is(
        50,
        [2, 1, 1],
        "chiseled_bookshelf[slot_0_occupied=true,slot_1_occupied=true,slot_2_occupied=true,slot_3_occupied=false]",
    )
    .is(50, [2, 1, 3], &wire(3))
    .horizon(54)
}

/// Plot 11: Jukebox hopper insertion (playing disc outputs comparator 2 and
/// locks the hopper underneath) paired with lever-unlocked bottom-hopper
/// extraction of a silent disc back to 0.
fn rs_jukebox_hopper_insert_extract() -> Draft {
    Draft::new(
        "rs_jukebox_hopper_insert_extract",
        "containers",
        "Jukebox hopper insert & extract",
        [8, 5, 5],
    )
    .doc(
        "West lane feeds music_disc_cat from a top hopper into an empty jukebox: comparator \
         strength jumps to 2 while the playing jukebox's redstone output locks the hopper \
         beneath it. East lane unlocks a bottom hopper below a silent loaded jukebox, \
         extracting music_disc_cat into the barrel and dropping the comparator from 2 to 0.",
    )
    .tags(&["jukebox", "hopper", "comparator", "containers"])
    .watch_fields(&["blocks", "signals", "inventories"])
    .as_authored()
    // West lane (x = 1): top hopper insert into empty jukebox.
    .up([1, 1, 1], "barrel hopper:down jukebox hopper:down")
    .items([1, 1, 1], &[])
    .items([1, 2, 1], &[])
    .items([1, 4, 1], &[])
    .col([1, 1, 2], "stone*2")
    .col([1, 2, 2], "stone*2")
    .col(
        [1, 3, 2],
        "comp:south redstone_wire[east=none,north=side,power=0,south=side,west=none]",
    )
    // East lane (x = 5): silent loaded jukebox above a lever-locked bottom hopper.
    .up(
        [5, 1, 1],
        "barrel hopper[facing=down,enabled=false] jukebox[has_record=true]",
    )
    .nbt(
        [5, 3, 1],
        r#"{RecordItem:{id:"minecraft:music_disc_cat",count:1}}"#,
    )
    .items([5, 1, 1], &[])
    .items([5, 2, 1], &[])
    .row([6, 1, 1], "stone")
    .row([6, 2, 1], "lever[face=floor,powered=true]")
    .col([5, 1, 2], "stone*2")
    .col([5, 2, 2], "stone*2")
    .col(
        [5, 3, 2],
        "comparator[facing=north,mode=compare,powered=true] \
         redstone_wire[east=none,north=side,power=2,south=side,west=none]",
    )
    .nbt([5, 3, 2], "{OutputSignal:2}")
    // Tick 4: insert music_disc_cat into west top hopper.
    .insert(4, [1, 4, 1], 0, "music_disc_cat", 1)
    // Tick 20: flip east lock lever OFF to extract music_disc_cat into east barrel.
    .click([6, 2, 1], &[20])
    .is(3, [1, 3, 1], "jukebox[has_record=false]")
    .is(3, [1, 3, 3], &wire(0))
    .is(3, [5, 3, 1], "jukebox[has_record=true]")
    .is(3, [5, 3, 3], &wire(2))
    .is(16, [1, 3, 1], "jukebox[has_record=true]")
    .is(16, [1, 3, 3], &wire(2))
    .is(16, [1, 2, 1], "hopper[enabled=false]")
    .is(38, [5, 3, 1], "jukebox[has_record=false]")
    .is(38, [5, 3, 3], &wire(0))
    .check(
        r#"{"tick":38,"expect":"items","region":[[5,1,1],[5,1,1]],"items":{"minecraft:music_disc_cat":1}}"#,
    )
    .horizon(44)
}

/// Plot 12: Hopper feeds 7 items into a `crafter` with `disabled_slots: [1, 3, 5]`,
/// verifying exact enabled-slot fill order (`0, 2, 4, 6, 7, 8, 0`) and
/// comparator strength `occupied + disabled` (`3 -> 4 -> 5 -> 6 -> 7 -> 8 -> 9 -> 9`).
fn rs_crafter_disabled_slot_order() -> Draft {
    let mut plot = Draft::new(
        "rs_crafter_disabled_slot_order",
        "containers",
        "Crafter disabled-slot fill order",
        [5, 4, 5],
    )
    .doc(
        "A top hopper feeds seven stones into a crafter whose slots 1, 3, and 5 are disabled. \
         Items skip the disabled slots to fill 0, 2, 4, 6, 7, 8 in order before stacking onto \
         slot 0, stepping comparator strength (occupied + disabled) from 3 through 9.",
    )
    .tags(&["crafter", "hopper", "comparator", "containers", "analog"])
    .watch_fields(&["blocks", "signals", "inventories"])
    .col([2, 1, 1], "crafter[orientation=north_up] comp:south dust")
    .nbt([2, 1, 1], "{disabled_slots:[I;1,3,5]}")
    .up([2, 2, 1], "hopper:down")
    .items([2, 1, 1], &[])
    .items([2, 2, 1], &[])
    .is(3, [2, 1, 3], &wire(3))
    .horizon(92);

    let expected_strength = [4u8, 5, 6, 7, 8, 9, 9];
    for (step, power) in expected_strength.into_iter().enumerate() {
        let insert_tick = 4 + 12 * step as u64;
        let check_tick = insert_tick + 10;
        plot = plot
            .insert(insert_tick, [2, 2, 1], 0, "stone", 1)
            .is(check_tick, [2, 1, 3], &wire(power));
    }
    plot.check(
        r#"{"tick":88,"expect":"items","region":[[2,1,1],[2,1,1]],"items":{"minecraft:stone":7}}"#,
    )
}

/// Plot 13: Three lecterns holding a 15-page book open to pages 0, 7, and 14
/// produce exact comparator strengths 1, 8, and 15, verified against a
/// toggled side compare-mode threshold of 15.
fn rs_lectern_comparator_page_levels() -> Draft {
    let pages_nbt = |open: usize| {
        let pages = vec![r#"{raw:"."}"#; 15].join(",");
        format!(
            r#"{{Page:{open},Book:{{id:"minecraft:writable_book",count:1,components:{{"minecraft:writable_book_content":{{pages:[{pages}]}}}}}}}}"#
        )
    };
    let mut plot = Draft::new(
        "rs_lectern_comparator_page_levels",
        "diodes",
        "Lectern pages 0 / 7 / 14",
        [12, 2, 5],
    )
    .doc(
        "Three lecterns holding 15-page books opened to pages 0, 7, and 14 emit exact \
         comparator strengths 1, 8, and 15. Toggling strength-15 side inputs into their \
         compare-mode comparators zeroes pages 0 and 7 while keeping page 14 at 15.",
    )
    .tags(&["lectern", "comparator", "analog", "containers"])
    .watch_fields(&["blocks", "signals"])
    .horizon(28);

    for (x, page, power, gated) in [(1_i32, 0_usize, 1_u8, 0_u8), (5, 7, 8, 0), (9, 14, 15, 15)] {
        plot = plot
            .col([x, 1, 1], "lectern[has_book=true] comp:south dust")
            .nbt([x, 1, 1], &pages_nbt(page))
            .row([x + 1, 1, 2], "rep:west:1 lever")
            .click([x + 2, 1, 2], &[4, 16])
            .is(3, [x, 1, 3], &wire(power))
            .is(12, [x, 1, 3], &wire(gated))
            .is(24, [x, 1, 3], &wire(power));
    }
    plot
}

/// Plot 14: Observer watching a T-junction rail from above fires an exact 2-gt
/// pulse whenever a lever flips the rail between `south_east` and `south_west`.
fn rs_observer_rail_shape_flip() -> Draft {
    Draft::new(
        "rs_observer_rail_shape_flip",
        "observers",
        "Observer watches T-junction rail",
        [7, 4, 5],
    )
    .doc(
        "An upward observer directly above a T-junction rail watches its curved shape flip \
         between south_east and south_west on lever toggles, emitting an exact 2-tick pulse \
         on each transition.",
    )
    .tags(&["observer", "rail", "pulse", "timing"])
    .watch_fields(&["blocks", "signals"])
    .row([3, 1, 1], "lever")
    .row(
        [2, 1, 2],
        "rail[shape=east_west] rail[shape=south_east] rail[shape=east_west]",
    )
    .row([3, 1, 3], "rail[shape=north_south]")
    .up([3, 2, 2], "obs:up lamp")
    .click([3, 1, 1], &[4, 18])
    .is(3, [3, 1, 2], "rail[shape=south_east]")
    .is(12, [3, 1, 2], "rail[shape=south_west]")
    .is(26, [3, 1, 2], "rail[shape=south_east]")
    .wave([3, 2, 2], false, &[6, 8, 20, 22])
    .horizon(30)
}

/// Plot 15: Sticky piston quasi-powered from two blocks above stays retracted
/// until an adjacent note block sends a neighbor update, extends, remains
/// stuck out after power removal, and retracts on the second update.
fn rs_piston_qc_diagonal_bud() -> Draft {
    Draft::new(
        "rs_piston_qc_diagonal_bud",
        "pistons",
        "2-above QC BUD sticky piston",
        [6, 5, 5],
    )
    .doc(
        "A floor lever strongly powers a stone block two cells above a sticky piston, \
         quasi-powering it without sending a neighbor update. Clicking an adjacent note block \
         triggers extension, and after turning the lever off a second note-block update lets \
         the piston retract its gold block.",
    )
    .tags(&["piston", "quasi-connectivity", "note-block"])
    .watch_fields(&["blocks", "signals"])
    .row([1, 1, 2], "note_block sticky:east gold_block")
    .up([2, 3, 2], "stone lever")
    // Apply 2-above QC power at tick 4, remove it at tick 22.
    .click([2, 4, 2], &[4, 22])
    // Send NC updates via adjacent note block at ticks 12 and 30.
    .click([1, 1, 2], &[12, 30])
    .is(10, [2, 1, 2], "sticky_piston[extended=false]")
    .is(10, [3, 1, 2], "gold_block")
    .is(18, [2, 1, 2], "sticky_piston[extended=true]")
    .is(18, [4, 1, 2], "gold_block")
    .is(28, [2, 1, 2], "sticky_piston[extended=true]")
    .is(28, [4, 1, 2], "gold_block")
    .is(38, [2, 1, 2], "sticky_piston[extended=false]")
    .is(38, [3, 1, 2], "gold_block")
    .horizon(40)
}

/// Plot 16: Four parallel repeaters set to delays 1, 2, 3, and 4 driven by one
/// centered lever, checking exact rising and falling ticks on all four
/// repeaters and lamps across two cycles.
fn rs_repeater_1_2_3_4_race() -> Draft {
    let mut plot = Draft::new(
        "rs_repeater_1_2_3_4_race",
        "diodes",
        "Repeater 1-2-3-4 tick race",
        [6, 2, 9],
    )
    .doc(
        "One centered lever drives four parallel repeaters set to delays 1, 2, 3, and 4 into \
         redstone lamps across two pulses, pinning every exact rising and falling edge \
         including the lamp's 4-tick turn-off delay.",
    )
    .tags(&["repeater", "lamp", "timing"])
    .watch_fields(&["blocks", "signals"])
    .row([0, 1, 4], "lever")
    .col([1, 1, 1], "dust*7")
    .click([0, 1, 4], &[4, 22, 40, 56])
    .horizon(72);

    for delay in 1..=4_u64 {
        let z = 2 * delay as i32 - 1;
        let late = 2 * delay;
        plot = plot
            .row([2, 1, z], &format!("rep:east:{delay} lamp"))
            .wave(
                [2, 1, z],
                false,
                &[4 + late, 22 + late, 40 + late, 56 + late],
            )
            .wave(
                [3, 1, z],
                false,
                &[4 + late, 26 + late, 40 + late, 60 + late],
            );
    }
    plot
}

/// Plot 17: Two deterministic arrows hit target blocks dead-center (power 15)
/// vs near-corner (power 3), driving compare-mode comparators thresholded at
/// strength 8 by a shared composter so only the bullseye lights its lamp.
fn phys_arrow_target_center_vs_corner() -> Draft {
    Draft::new(
        "phys_arrow_target_center_vs_corner",
        "projectiles",
        "Arrow target: center vs corner",
        [10, 4, 7],
    )
    .doc(
        "Two arrows strike identical target blocks dead-center (power 15) and near the bottom \
         corner (power 3). Both targets feed compare-mode comparators thresholded at strength 8 \
         by a shared level-8 composter: only the center bullseye clears the threshold to light \
         its lamp.",
    )
    .tags(&["arrow", "target", "comparator", "analog"])
    .watch_fields(&["blocks", "signals", "projectiles"])
    // Center-hit lane (z = 1) and corner-hit lane (z = 5).
    .row([5, 1, 1], "target dust comp:east lamp")
    .row([5, 1, 5], "target dust comp:east lamp")
    // Shared strength-8 threshold feeding both comparators' inner sides.
    .col([7, 1, 2], "comp:north composter[level=8] comp:south")
    .arrow(2, [3.5, 1.5, 1.5], [2.0, 0.0, 0.0], None)
    .arrow(2, [3.5, 1.10, 5.10], [2.0, 0.0, 0.0], None)
    .is(8, [5, 1, 1], "target[power=15]")
    .is(8, [6, 1, 1], &wire(15))
    .is(8, [8, 1, 1], "redstone_lamp[lit=true]")
    .is(8, [5, 1, 5], "target[power=3]")
    .is(8, [6, 1, 5], &wire(3))
    .is(8, [8, 1, 5], "redstone_lamp[lit=false]")
    .is(30, [5, 1, 1], "target[power=0]")
    .is(30, [8, 1, 1], "redstone_lamp[lit=false]")
    .is(30, [5, 1, 5], "target[power=0]")
    .is(30, [8, 1, 5], "redstone_lamp[lit=false]")
    .horizon(34)
}

/// Plot 18: Two sequential wind charges strike a central waxed copper bulb
/// surrounded symmetrically by oak and iron doors and trapdoors, toggling the
/// wooden openables and bulb both ways while leaving iron closed.
fn phys_wind_charge_oak_vs_iron_doors() -> Draft {
    Draft::new(
        "phys_wind_charge_oak_vs_iron_doors",
        "projectiles",
        "Wind charge: oak & bulb vs iron",
        [9, 6, 7],
    )
    .doc(
        "Two breeze wind charges burst beside an oak door, oak trapdoor, oak fence gate, waxed \
         copper bulb, iron door, and iron trapdoor. Both bursts toggle the wooden openables \
         while leaving the iron openables and copper bulb untouched.",
    )
    .tags(&["wind-charge", "door", "trapdoor", "fence-gate", "copper-bulb"])
    .watch_fields(&["blocks", "signals", "projectiles"])
    .row([3, 1, 3], "stone*3")
    .row([4, 1, 2], "stone")
    .row([4, 1, 4], "stone")
    .row([3, 2, 2], "waxed_copper_bulb")
    .row([5, 2, 2], "oak_fence_gate[facing=south]")
    .row([3, 2, 3], "oak_door[facing=east,half=lower]")
    .row([3, 3, 3], "oak_door[facing=east,half=upper]")
    .row([5, 2, 3], "iron_door[facing=west,half=lower]")
    .row([5, 3, 3], "iron_door[facing=west,half=upper]")
    .row([4, 2, 2], "oak_trapdoor[facing=south,half=bottom]")
    .row([4, 2, 4], "iron_trapdoor[facing=north,half=bottom]")
    .wind_charge(2, [4.5, 5.2, 3.5], [0.0, -1.0, 0.0], Some("breeze_wind_charge"))
    .wind_charge(18, [4.5, 5.2, 3.5], [0.0, -1.0, 0.0], Some("breeze_wind_charge"))
    .is(12, [3, 2, 2], "waxed_copper_bulb[lit=false]")
    .is(12, [5, 2, 2], "oak_fence_gate[open=true]")
    .is(12, [3, 2, 3], "oak_door[open=true]")
    .is(12, [3, 3, 3], "oak_door[open=true]")
    .is(12, [4, 2, 2], "oak_trapdoor[open=true]")
    .is(12, [5, 2, 3], "iron_door[open=false]")
    .is(12, [4, 2, 4], "iron_trapdoor[open=false]")
    .is(28, [3, 2, 2], "waxed_copper_bulb[lit=false]")
    .is(28, [5, 2, 2], "oak_fence_gate[open=false]")
    .is(28, [3, 2, 3], "oak_door[open=false]")
    .is(28, [3, 3, 3], "oak_door[open=false]")
    .is(28, [4, 2, 2], "oak_trapdoor[open=false]")
    .is(28, [5, 2, 3], "iron_door[open=false]")
    .is(28, [4, 2, 4], "iron_trapdoor[open=false]")
    .horizon(34)
}

/// Plot 19: Empty minecart (0.96 rail drag) vs half-full chest minecart
/// (0.987 container drag) launched identically up matching 4-block unpowered
/// slopes from distinct `x` columns.
fn phys_cart_chest_vs_empty_slope() -> Draft {
    let half_full = stone_stacks(14);
    Draft::new(
        "phys_cart_chest_vs_empty_slope",
        "rails",
        "Chest vs empty cart slope drag",
        [13, 7, 6],
    )
    .doc(
        "An empty minecart (0.96 rail drag) and a half-full chest minecart (0.987 container \
         drag) receive identical two-rail launches onto matching four-block unpowered slopes, \
         contrasting Vanilla's AbstractMinecartContainer slowdown against empty-cart drag.",
    )
    .tags(&["rail", "minecart", "slope", "drag"])
    .watch_fields(&["blocks", "signals", "inventories", "carts"])
    // North lane (z = 1, empty cart starting at x = 1.5).
    .row(
        [0, 1, 1],
        "stone powered_rail[shape=east_west]*2 rail[shape=east_west] \
         rail[shape=ascending_east] stone*6",
    )
    .row([5, 2, 1], "rail[shape=ascending_east] stone*5")
    .row([6, 3, 1], "rail[shape=ascending_east] stone*4")
    .row([7, 4, 1], "rail[shape=ascending_east] stone*3")
    .row(
        [8, 5, 1],
        "detector_rail[shape=east_west] rail[shape=east_west] stone",
    )
    .row([1, 1, 2], "lever")
    .row([8, 5, 2], "lamp")
    // South lane (z = 4, half-full chest cart starting at x = 2.5 — distinct cell[0]).
    .row(
        [1, 1, 4],
        "stone powered_rail[shape=east_west]*2 rail[shape=east_west] \
         rail[shape=ascending_east] stone*6",
    )
    .row([6, 2, 4], "rail[shape=ascending_east] stone*5")
    .row([7, 3, 4], "rail[shape=ascending_east] stone*4")
    .row([8, 4, 4], "rail[shape=ascending_east] stone*3")
    .row(
        [9, 5, 4],
        "detector_rail[shape=east_west] rail[shape=east_west] stone",
    )
    .row([2, 1, 3], "lever")
    .row([9, 5, 3], "lamp")
    .entity([1.5, 1.0625, 1.5], &cart("minecart", ""))
    .entity([2.5, 1.0625, 4.5], &cart("chest_minecart", &half_full))
    .click([1, 1, 2], &[4, 16])
    .click([2, 1, 3], &[4, 16])
    .is(3, [1, 1, 1], "powered_rail[powered=false]")
    .is(3, [2, 1, 4], "powered_rail[powered=false]")
    .is(10, [1, 1, 1], "powered_rail[powered=true]")
    .is(10, [2, 1, 4], "powered_rail[powered=true]")
    .horizon(100)
}

/// Plot 20: Loaded hopper minecart vs TNT minecart rolling onto detector rails
/// with both direct dust and comparator readouts — both power direct dust to
/// 15 while only the hopper cart drives its comparator (strength 9 vs 0).
fn phys_cart_tnt_vs_hopper_detector() -> Draft {
    let three_stacks = stone_stacks(3);
    Draft::new(
        "phys_cart_tnt_vs_hopper_detector",
        "rails",
        "TNT vs hopper cart detector",
        [11, 3, 6],
    )
    .doc(
        "A loaded hopper minecart (3 full stacks -> strength 9) and a TNT minecart roll onto \
         parallel detector rails. Both carts power adjacent redstone dust to 15 via the \
         detector rail, but only the hopper minecart produces a comparator signal (9 vs 0).",
    )
    .tags(&["rail", "minecart", "hopper", "comparator", "analog"])
    .watch_fields(&["blocks", "signals", "inventories", "carts"])
    // West lane (x = 2): loaded hopper minecart.
    .col(
        [2, 1, 0],
        "stone powered_rail[shape=north_south] rail[shape=north_south] \
         detector_rail[shape=north_south] stone",
    )
    .row([1, 1, 1], "lever")
    .row([1, 1, 3], "dust")
    .row([3, 1, 3], "comp:east dust")
    .entity(
        [2.5, 1.0625, 1.5],
        &cart("hopper_minecart", &three_stacks),
    )
    // East lane (x = 7): TNT minecart (no activator rail, stays unprimed).
    .col(
        [7, 1, 0],
        "stone powered_rail[shape=north_south] rail[shape=north_south] \
         detector_rail[shape=north_south] stone",
    )
    .row([6, 1, 1], "lever")
    .row([6, 1, 3], "dust")
    .row([8, 1, 3], "comp:east dust")
    .entity([7.5, 1.0625, 1.5], &cart("tnt_minecart", ""))
    .click([1, 1, 1], &[4])
    .click([6, 1, 1], &[4])
    .is(3, [1, 1, 3], &wire(0))
    .is(3, [4, 1, 3], &wire(0))
    .is(3, [6, 1, 3], &wire(0))
    .is(3, [9, 1, 3], &wire(0))
    .is(55, [2, 1, 3], "detector_rail[powered=true]")
    .is(55, [1, 1, 3], &wire(15))
    .is(55, [4, 1, 3], &wire(9))
    .is(55, [7, 1, 3], "detector_rail[powered=true]")
    .is(55, [6, 1, 3], &wire(15))
    .is(55, [9, 1, 3], &wire(0))
    .horizon(60)
}

/// Plot 21: Three obsidian-separated fluid lanes simultaneously producing
/// cobblestone (flowing lava + water), obsidian (flowing water onto lava
/// source), and smooth stone (falling lava onto water).
fn phys_lava_water_all_three() -> Draft {
    let mut plot = Draft::new(
        "phys_lava_water_all_three",
        "fluids",
        "Lava + water: cobble, obsidian, stone",
        [7, 5, 7],
    )
    .doc(
        "Three obsidian-separated chambers trigger simultaneously: lane 1 forms cobblestone \
         where flowing lava meets dropped water, lane 2 turns a lava source into obsidian as \
         faster water reaches it, and lane 3 drops lava onto water to form smooth stone.",
    )
    .tags(&["fluids", "lava", "water"])
    .as_authored()
    .watch_fields(WATCH_FLUID);

    // Solid obsidian foundation on y = 1 across lanes 1 and 2 (z = 0..=4), with
    // a 1-block water drop step at [2, 1, 1] for the cobblestone lane.
    for z in 0..=4 {
        plot = plot.row([0, 1, z], "obsidian*7");
    }
    plot = plot
        .row([2, 1, 1], "air")
        // Obsidian dividers on y = 2 separating lane 1 (z = 1) and lane 2 (z = 3).
        .row([0, 2, 0], "obsidian*7")
        .row([0, 2, 2], "obsidian*7")
        .row([0, 2, 4], "obsidian*7")
        // Lane 1 (z = 1): cobblestone (water drops into [2, 1, 1], flowing lava meets it at [3, 2, 1]).
        .row(
            [0, 2, 1],
            "obsidian water[level=0] stone . stone lava[level=0] obsidian",
        )
        // Lane 2 (z = 3): obsidian (flat channel lets water reach lava source at [5, 2, 3]).
        .row(
            [0, 2, 3],
            "obsidian water[level=0] stone . stone lava[level=0] obsidian",
        );

    // Lane 3 (x = 3, z = 5): enclosed vertical shaft where lava drops onto water -> stone.
    for y in 1..=3 {
        plot = plot
            .row([2, y, 4], "obsidian*3")
            .row([2, y, 6], "obsidian*3")
            .row([2, y, 5], "obsidian . obsidian");
    }

    plot.row([3, 1, 5], "water[level=0]")
        .row([3, 2, 5], "stone")
        .row([3, 3, 5], "lava[level=0]")
        // Open all three chambers simultaneously at tick 4.
        .dig(4, [2, 2, 1])
        .dig(4, [4, 2, 1])
        .dig(4, [2, 2, 3])
        .dig(4, [4, 2, 3])
        .dig(4, [3, 2, 5])
        .is(3, [5, 2, 1], "lava[level=0]")
        .is(3, [5, 2, 3], "lava[level=0]")
        .is(3, [3, 1, 5], "water[level=0]")
        .is(3, [3, 3, 5], "lava[level=0]")
        .is(85, [3, 2, 1], "cobblestone")
        .is(85, [5, 2, 3], "obsidian")
        .is(85, [3, 1, 5], "stone")
        .horizon(90)
}

/// Plot 22: Bottom vs top waterlogged half-slabs above powered dust/lamp
/// corridors and beside upper dust channels, contrasting downward containment
/// vs sideways redstone washout.
fn phys_waterlogged_slab_containment() -> Draft {
    Draft::new(
        "phys_waterlogged_slab_containment",
        "fluids",
        "Waterlogged bottom vs top slab",
        [10, 4, 7],
    )
    .doc(
        "A bottom waterlogged slab blocks downward water flow so the redstone wire and lamp \
         beneath it stay dry while spilling east to wash out upper dust. An identical top \
         waterlogged slab pours both downward (washing out the wire underneath and turning off \
         its lamp) and sideways into the open upper channel.",
    )
    .tags(&["fluids", "water", "waterlogged", "power"])
    .watch_fields(WATCH_FLUID)
    // Lower layer (y = 1): two enclosed powered dust -> lamp corridors on z = 1 and z = 5.
    .row([0, 1, 0], "stone*10")
    .row([0, 1, 1], "stone lever dust dust lamp stone*5")
    .row([0, 1, 2], "stone*10")
    .row([0, 1, 3], "stone*10")
    .row([0, 1, 4], "stone*10")
    .row([0, 1, 5], "stone lever dust dust lamp stone*5")
    .row([0, 1, 6], "stone*10")
    // Upper layer (y = 2): containment walls + dry slabs + removable gates + upper dust.
    .row([0, 2, 0], "stone*10")
    .row([0, 2, 2], "stone*10")
    .row([0, 2, 4], "stone*10")
    .row([0, 2, 6], "stone*10")
    .row(
        [0, 2, 1],
        "stone*3 smooth_stone_slab[type=bottom,waterlogged=false] stone dust . . . stone",
    )
    .row(
        [0, 2, 5],
        "stone*3 smooth_stone_slab[type=top,waterlogged=false] stone dust . . . stone",
    )
    // Power both lower dust lines at tick 2, waterlog both slabs at tick 4, open gates at tick 5.
    .click([1, 1, 1], &[2])
    .click([1, 1, 5], &[2])
    .place(
        4,
        [3, 2, 1],
        "smooth_stone_slab[type=bottom,waterlogged=true]",
    )
    .place(4, [3, 2, 5], "smooth_stone_slab[type=top,waterlogged=true]")
    .dig(5, [4, 2, 1])
    .dig(5, [4, 2, 5])
    .is(3, [4, 1, 1], "redstone_lamp[lit=true]")
    .is(3, [4, 1, 5], "redstone_lamp[lit=true]")
    .is(3, [5, 2, 1], "redstone_wire")
    .is(3, [5, 2, 5], "redstone_wire")
    // Bottom slab: lower circuit dry & lit, upper side dust washed away.
    .is(36, [3, 1, 1], "redstone_wire")
    .is(36, [4, 1, 1], "redstone_lamp[lit=true]")
    .is(36, [5, 2, 1], "water")
    // Top slab: lower circuit washed out & lamp off, and water also spills sideways.
    .is(36, [3, 1, 5], "water")
    .is(36, [4, 1, 5], "redstone_lamp[lit=false]")
    .is(36, [5, 2, 5], "water")
    .horizon(44)
}
