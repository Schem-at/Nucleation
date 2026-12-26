//! The harder plots: behaviour that hangs on update order, on sub-tick timing,
//! or on blocks few simulators bother with.
//!
//! [`catalog::all`](super::catalog::all) puts these after its own, so within a
//! category they stand to the east of the basics and move nothing.

use super::generate::Draft;

/// Every edge-case plot.
pub(super) fn all() -> Vec<Draft> {
    let mut plots = Vec::new();
    plots.extend(ties());
    plots.extend(readers());
    plots.extend(timing());
    plots.extend(short_pulses());
    plots.extend(quasi_connectivity());
    plots.extend(moving_blocks());
    plots.extend(containers());
    plots.extend(physics());
    plots.extend(rails());
    plots.extend(sculk());
    plots
}

fn wire(power: u8) -> String {
    format!("redstone_wire[power={power}]")
}

/// Two or more components acting in the same tick on the same cell.
fn ties() -> Vec<Draft> {
    let mut plots = Vec::new();
    for (id, name, lift, winner) in [
        ("dust_locational_ns_a", "Locational N-S, low", 0, [1, 3, 0]),
        ("dust_locational_ns_b", "Locational N-S, high", 2, [1, 5, 2]),
    ] {
        plots.push(
            Draft::new(id, "dust", name, [3, 7, 4])
                .doc(
                    "The locational dust plots turned a quarter: the same two pistons on a \
                     north-south line. Which wins again depends on height alone.",
                )
                .tags(&["power", "update-order", "locational"])
                .up([1, 1, 1], &"stone ".repeat(lift as usize + 1))
                .row([0, 1 + lift, 1], "wlever:west")
                .col([1, 2 + lift, 0], "stone dust stone")
                .col([1, 3 + lift, 0], "piston:south . piston:north")
                .click([0, 1 + lift, 1], &[2, 12])
                .is(8, winner, "piston[extended=true]")
                .horizon(20),
        );
    }
    for (id, name, lift, winner) in [
        ("dust_four_way_a", "Four-way tie, low", 0, [0, 3, 1]),
        ("dust_four_way_b", "Four-way tie, high", 2, [1, 5, 2]),
    ] {
        plots.push(
            Draft::new(id, "dust", name, [3, 7, 3])
                .doc(
                    "One dust, four powered blocks, four pistons after one cell. Only the first \
                     to hear about it can have it; the others stay powered and unextended.",
                )
                .tags(&["power", "update-order", "locational"])
                .up([1, 1, 1], &"stone ".repeat(lift as usize + 1))
                .row([1, 1 + lift, 0], "wlever:north")
                .row([0, 2 + lift, 1], "stone dust stone")
                .col([1, 2 + lift, 0], "stone . stone")
                .row([0, 3 + lift, 1], "piston:east . piston:west")
                .col([1, 3 + lift, 0], "piston:south . piston:north")
                .click([1, 1 + lift, 0], &[2, 12, 20])
                .is(8, winner, "piston[extended=true]")
                .horizon(28),
        );
    }
    plots.push(
        Draft::new("repeater_tie", "diodes", "Repeater tie", [5, 2, 5])
            .doc(
                "Two equal repeaters are due in the same tick at the same priority, and each \
                 fires a piston at the same cell. Whichever was scheduled first runs first.",
            )
            .tags(&["repeater", "update-order", "timing"])
            .row([0, 1, 2], "lever")
            .col([1, 1, 1], "dust*3")
            .row([2, 1, 1], "rep:east:2 piston:south")
            .row([2, 1, 3], "rep:east:2 piston:north")
            .click([0, 1, 2], &[2, 16, 30])
            .is(12, [3, 1, 1], "piston[extended=true]")
            .is(40, [3, 1, 1], "piston[extended=true]")
            .horizon(44),
    );
    plots.push(
        Draft::new("torch_tie", "torches", "Torch tie", [6, 2, 5])
            .doc("The same race started by two torches relighting in one tick.")
            .tags(&["torch", "update-order", "timing"])
            .row([0, 1, 2], "lever")
            .col([1, 1, 1], "dust*3")
            .row([2, 1, 1], "dust stone wtorch:east piston:south")
            .row([2, 1, 3], "dust stone wtorch:east piston:north")
            .click([0, 1, 2], &[4, 16, 28])
            .is(24, [5, 1, 1], "piston[extended=true]")
            .horizon(40),
    );
    plots.push(
        Draft::new("hopper_tie", "containers", "Hopper tie", [5, 2, 3])
            .doc(
                "Two hoppers push different items into one barrel in the same tick. The barrel's \
                 slots record who ticked first.",
            )
            .tags(&["hopper", "update-order"])
            .row([1, 1, 1], "hopper:east barrel hopper:west")
            .items([1, 1, 1], &[])
            .items([2, 1, 1], &[])
            .items([3, 1, 1], &[])
            .insert(4, [1, 1, 1], 0, "stone", 2)
            .insert(4, [3, 1, 1], 0, "dirt", 2)
            .check(r#"{"tick":29,"expect":"items","region":[[2,1,1],[2,1,1]],"items":{"minecraft:stone":2,"minecraft:dirt":2}}"#)
            .horizon(30),
    );
    plots
}

/// Comparators against every kind of source.
fn readers() -> Vec<Draft> {
    // Two rows of lanes, each a source, a comparator going south, and dust.
    let ladder = |id: &str, name: &str, doc: &str, sources: &[(&str, u8)]| {
        let mut plot = Draft::new(id, "diodes", name, [7, 2, 7])
            .doc(doc)
            .tags(&["comparator", "analog"])
            .horizon(20);
        for (i, (source, power)) in sources.iter().enumerate() {
            let (x, z) = (2 * (i as i32 % 4), 4 * (i as i32 / 4));
            plot = plot
                .col([x, 1, z + 1], "comp:south dust")
                .place(4, [x, 1, z], source)
                .is(8, [x, 1, z + 2], &wire(*power))
                .dig(12, [x, 1, z])
                .is(18, [x, 1, z + 2], &wire(0));
        }
        plot
    };
    let pages = |n: usize, open: usize| {
        let pages = vec![r#"{raw:"."}"#; n].join(",");
        format!(
            r#"{{Page:{open},Book:{{id:"minecraft:writable_book",count:1,components:{{"minecraft:writable_book_content":{{pages:[{pages}]}}}}}}}}"#
        )
    };
    let mut lecterns = Draft::new("lectern_pages", "diodes", "Lectern pages", [7, 2, 3])
        .doc(
            "First, middle and last of fifteen pages read 1, 8 and 15. A one-page book always \
             reads 15. The stones placed between the comparators only make them look.",
        )
        .tags(&["comparator", "containers"])
        .horizon(12);
    for (i, (n, open, power)) in [(15, 0, 1), (15, 7, 8), (15, 14, 15), (1, 0, 15)]
        .into_iter()
        .enumerate()
    {
        let x = 2 * i as i32;
        lecterns = lecterns
            .col([x, 1, 0], "lectern[has_book=true] comp:south dust")
            .nbt([x, 1, 0], &pages(n, open))
            .is(10, [x, 1, 2], &wire(power));
        if i > 0 {
            lecterns = lecterns.place(4, [x - 1, 1, 1], "stone");
        }
    }
    vec![
        ladder(
            "composter_ladder",
            "Composter levels",
            "A composter reads its level, 1 to 8.",
            &[
                ("composter[level=1]", 1),
                ("composter[level=2]", 2),
                ("composter[level=3]", 3),
                ("composter[level=4]", 4),
                ("composter[level=5]", 5),
                ("composter[level=6]", 6),
                ("composter[level=7]", 7),
                ("composter[level=8]", 8),
            ],
        ),
        ladder(
            "cauldron_water",
            "Water cauldron levels",
            "An empty cauldron reads 0 and a water cauldron its level.",
            &[
                ("cauldron", 0),
                ("water_cauldron[level=1]", 1),
                ("water_cauldron[level=2]", 2),
                ("water_cauldron[level=3]", 3),
            ],
        ),
        ladder(
            "cauldron_other",
            "Lava and snow cauldrons",
            "A lava cauldron is always full, which is 3. Powder snow counts like water.",
            &[
                ("lava_cauldron", 3),
                ("powder_snow_cauldron[level=1]", 1),
                ("powder_snow_cauldron[level=2]", 2),
                ("powder_snow_cauldron[level=3]", 3),
            ],
        ),
        lecterns,
        Draft::new("bookshelf_last_slot", "diodes", "Chiseled bookshelf", [4, 2, 4])
            .doc("A chiseled bookshelf reads the slot last touched, 1 to 6, whether a book went in or came out.")
            .tags(&["comparator", "containers"])
            .col([1, 1, 0], "chiseled_bookshelf comp:south dust")
            .insert(4, [1, 1, 0], 0, "book", 1)
            .insert(10, [1, 1, 0], 3, "book", 1)
            .insert(16, [1, 1, 0], 5, "book", 1)
            .insert(22, [1, 1, 0], 0, "book", 0)
            .is(8, [1, 1, 2], &wire(1))
            .is(14, [1, 1, 2], &wire(4))
            .is(20, [1, 1, 2], &wire(6))
            .is(26, [1, 1, 2], &wire(1))
            .horizon(28),
        Draft::new("jukebox_discs", "diodes", "Jukebox discs", [8, 3, 4])
            .doc("Hoppers put a disc in each jukebox. Comparators read which disc; a playing jukebox also powers the dust beside it to 15.")
            .tags(&["comparator", "containers", "jukebox"])
            .col([1, 1, 0], "jukebox comp:south dust")
            .row([2, 1, 0], "dust lamp")
            .col([6, 1, 0], "jukebox comp:south dust")
            .up([1, 2, 0], "hopper:down")
            .up([6, 2, 0], "hopper:down")
            .items([1, 2, 0], &[])
            .items([6, 2, 0], &[])
            .insert(4, [1, 2, 0], 0, "music_disc_cat", 1)
            .insert(12, [6, 2, 0], 0, "music_disc_pigstep", 1)
            .is(3, [2, 1, 0], &wire(0))
            .is(10, [1, 1, 2], &wire(2))
            .is(10, [2, 1, 0], &wire(15))
            .is(10, [6, 1, 2], &wire(0))
            .is(20, [6, 1, 2], &wire(13))
            .horizon(40),
        Draft::new("crafter_disabled_slots", "diodes", "Crafter: disabled slots", [4, 2, 4])
            .doc("A comparator counts a crafter's disabled slots as filled.")
            .tags(&["comparator", "crafter"])
            .col([1, 1, 0], "crafter comp:south dust")
            .nbt([1, 1, 0], "{disabled_slots:[I;0,1,2]}")
            .items([1, 1, 0], &[])
            .insert(4, [1, 1, 0], 4, "stone", 1)
            .insert(12, [1, 1, 0], 5, "stone", 1)
            .is(10, [1, 1, 2], &wire(4))
            .is(18, [1, 1, 2], &wire(5))
            .horizon(20),
    ]
}

/// Loops and counters, where one tick out compounds.
fn timing() -> Vec<Draft> {
    vec![
        Draft::new("comparator_clock", "diodes", "Subtraction clock", [4, 2, 4])
            .doc(
                "A subtracting comparator fed its own output, two dust weaker. It never settles: \
                 15 and 2 alternate every 2 ticks.",
            )
            .tags(&["comparator", "clock", "analog"])
            .row([0, 1, 1], "lever comp:east:sub dust")
            .row([1, 1, 2], "dust dust")
            .click([0, 1, 1], &[4, 33])
            .is(6, [2, 1, 1], &wire(15))
            .is(8, [2, 1, 1], &wire(2))
            .is(10, [2, 1, 1], &wire(15))
            .is(30, [2, 1, 1], &wire(15))
            .is(32, [2, 1, 1], &wire(2))
            .is(43, [2, 1, 1], &wire(0))
            .horizon(44),
        Draft::new(
            "torch_short_circuit",
            "torches",
            "Torch short circuit",
            [5, 2, 5],
        )
        .doc(
            "A torch that switches itself off through a repeater. It burns out, waits, and \
                 starts over.",
        )
        .tags(&["torch", "clock", "timing"])
        .row(
            [0, 1, 1],
            "redstone_wall_torch[facing=west,lit=false] stone rep:west dust",
        )
        .row([1, 1, 0], "lever[face=wall,facing=north,powered=true]")
        .col([0, 1, 2], "dust dust")
        .row([1, 1, 3], "dust*3")
        .row([3, 1, 2], "dust")
        .click([1, 1, 0], &[4])
        .horizon(260),
        Draft::new("bulb_counter", "misc", "Copper bulb counter", [10, 2, 3])
            .doc(
                "Four bulbs, each toggled by the comparator reading the one before: a binary \
                 counter. Sixteen presses bring it back to zero.",
            )
            .tags(&["copper-bulb", "comparator", "memory"])
            .row(
                [0, 1, 1],
                "lever waxed_copper_bulb comp:east waxed_copper_bulb comp:east \
                 waxed_copper_bulb comp:east waxed_copper_bulb comp:east dust",
            )
            .act(r#"{"tick":4,"use":[0,1,1],"every":10,"times":32}"#)
            .is(14, [1, 1, 1], "waxed_copper_bulb[lit=true]")
            .is(34, [1, 1, 1], "waxed_copper_bulb[lit=false]")
            .is(322, [1, 1, 1], "waxed_copper_bulb[lit=false]")
            .is(322, [7, 1, 1], "waxed_copper_bulb[lit=false]")
            .horizon(330),
        Draft::new(
            "bulb_short_pulses",
            "misc",
            "Bulb: 1-tick pulses",
            [5, 2, 3],
        )
        .doc("A bulb needs no minimum pulse: 1-tick pulses 2 ticks apart each toggle it.")
        .tags(&["copper-bulb", "pulse"])
        .row([1, 1, 1], "waxed_copper_bulb comp:east dust")
        .pulse(4, [0, 1, 1], 1)
        .pulse(6, [0, 1, 1], 1)
        .pulse(8, [0, 1, 1], 1)
        .pulse(16, [0, 1, 1], 1)
        .is(5, [1, 1, 1], "waxed_copper_bulb[lit=true]")
        .is(7, [1, 1, 1], "waxed_copper_bulb[lit=false]")
        .is(9, [1, 1, 1], "waxed_copper_bulb[lit=true]")
        .is(17, [1, 1, 1], "waxed_copper_bulb[lit=false]")
        .horizon(24),
        Draft::new(
            "observer_fence",
            "observers",
            "Observer: shape change",
            [6, 2, 3],
        )
        .doc(
            "A fence growing an arm towards a new neighbour changes state, so an observer sees it.",
        )
        .tags(&["observer", "placement"])
        .row([1, 1, 1], "oak_fence obs:east dust")
        .place(4, [1, 1, 0], "stone")
        .dig(14, [1, 1, 0])
        .wave([2, 1, 1], false, &[6, 8, 16, 18])
        .horizon(24),
        Draft::new(
            "observer_water",
            "observers",
            "Observer: water level",
            [9, 3, 4],
        )
        .doc("Water reaching the watched cell, and draining from it, are both changes.")
        .tags(&["observer", "fluids"])
        .row([0, 1, 1], "stone water[level=0] stone . . stone")
        .row([0, 1, 0], "stone*6")
        .row([0, 1, 2], "stone*4 obs:south stone")
        .row([4, 1, 3], "dust")
        .dig(4, [2, 1, 1])
        .dig(50, [1, 1, 1])
        .horizon(100),
    ]
}

/// Pulses shorter than a piston's stroke.
fn short_pulses() -> Vec<Draft> {
    let mut zero = Draft::new("piston_zero_tick", "pistons", "Zero-tick power", [5, 2, 5])
        .doc(
            "Power that comes and goes inside one tick does not move a piston: it looks again \
             before acting. Nor does power that goes and comes back let an extended one go.",
        )
        .tags(&["piston", "pulse", "zero-tick"])
        .row([1, 1, 1], "sticky:east stone")
        .row([1, 1, 3], "sticky:east stone")
        .horizon(24);
    zero = zero
        .place(4, [0, 1, 1], "rs")
        .dig(4, [0, 1, 1])
        .place(4, [0, 1, 3], "rs")
        .dig(14, [0, 1, 3])
        .place(14, [0, 1, 3], "rs")
        .wave([1, 1, 1], false, &[])
        .is(20, [1, 1, 3], "sticky_piston[extended=true]");

    let mut spit = Draft::new("piston_spit_cycle", "pistons", "Block spitting", [6, 2, 5])
        .doc(
            "Give a sticky piston 2-tick pulses and it alternates: one drops its block a cell \
             away, the next fetches it. With 4-tick pulses it always brings it back.",
        )
        .tags(&["piston", "pulse", "timing"])
        .row([1, 1, 1], "sticky:east stone")
        .row([1, 1, 3], "sticky:east stone")
        .horizon(52);
    for tick in [4, 16, 28, 40] {
        spit = spit.pulse(tick, [0, 1, 1], 2).pulse(tick, [0, 1, 3], 4).is(
            tick + 10,
            [2, 1, 3],
            "stone",
        );
    }
    for (tick, x) in [(14, 3), (26, 2), (38, 3), (50, 2)] {
        spit = spit.is(tick, [x, 1, 1], "stone");
    }

    vec![
        zero,
        spit,
        Draft::new("piston_spit_slime", "pistons", "Spitting slime", [7, 4, 5])
            .doc("A short pulse drops a slime block together with everything stuck to it.")
            .tags(&["piston", "slime", "pulse"])
            .row([1, 2, 2], "sticky:east slime_block")
            .row([2, 3, 2], "stone")
            .row([2, 2, 1], "oak_planks")
            .pulse(4, [0, 2, 2], 2)
            .pulse(20, [0, 2, 2], 2)
            .is(14, [3, 2, 2], "slime_block")
            .is(14, [3, 3, 2], "stone")
            .horizon(34),
        Draft::new("piston_observer_pulse", "pistons", "Observer-driven spit", [8, 2, 3])
            .doc("An observer's own 2-tick pulse is short enough to spit: every flick of the lever toggles the block. The save already holds one spit, from the observer being placed.")
            .tags(&["piston", "observer", "pulse"])
            .row([0, 1, 1], "lever obs:east sticky:east stone")
            .click([0, 1, 1], &[4, 20, 36])
            .is(3, [4, 1, 1], "stone")
            .is(18, [3, 1, 1], "stone")
            .is(34, [4, 1, 1], "stone")
            .is(50, [3, 1, 1], "stone")
            .horizon(52),
    ]
}

/// Power that arrives without an update to announce it.
fn quasi_connectivity() -> Vec<Draft> {
    let mut chain = Draft::new("piston_bud_chain", "pistons", "BUD chain", [6, 4, 3])
        .doc(
            "Four pistons are powered through the air above them and none has noticed. One block \
             placed beside the first sets off all four in the same tick, each extension \
             updating the next.",
        )
        .tags(&["piston", "quasi-connectivity", "update-order"])
        .row([1, 1, 1], "piston:up*4")
        .place(12, [0, 1, 1], "stone")
        .horizon(24);
    for x in 1..=4 {
        chain = chain
            .place(4, [x, 3, 1], "rs")
            .is(12, [x, 1, 1], "piston[extended=false]")
            .is(20, [x, 1, 1], "piston[extended=true]");
    }
    vec![
        chain,
        Draft::new("piston_bud_release", "pistons", "BUD: stuck out", [6, 4, 3])
            .doc(
                "Quasi-power also holds a piston out unnoticed. Taking the power away leaves it \
                 extended until a neighbour changes, here dust going live two cells below the power.",
            )
            .tags(&["piston", "quasi-connectivity"])
            .row([2, 1, 1], "sticky:east stone")
            .row([0, 1, 1], "lever dust")
            .place(4, [2, 3, 1], "rs")
            .click([0, 1, 1], &[10, 16])
            .dig(24, [2, 3, 1])
            .click([0, 1, 1], &[32, 36])
            .is(10, [2, 1, 1], "sticky_piston[extended=false]")
            .is(30, [2, 1, 1], "sticky_piston[extended=true]")
            .is(46, [2, 1, 1], "sticky_piston[extended=false]")
            .horizon(48),
        Draft::new("dropper_qc", "containers", "Dropper quasi-power", [5, 4, 5])
            .doc(
                "Droppers and dispensers inherited the piston's quirk. The hopper beside them did \
                 not: power above it does nothing.",
            )
            .tags(&["dropper", "dispenser", "quasi-connectivity"])
            .row([1, 1, 1], "dropper:east barrel")
            .row([1, 1, 3], "hopper:east barrel")
            .items([1, 1, 1], &[(0, "stone", 4)])
            .items([2, 1, 1], &[])
            .items([1, 1, 3], &[])
            .items([2, 1, 3], &[])
            .place(4, [1, 3, 1], "rs")
            .place(4, [1, 3, 3], "rs")
            .place(12, [0, 1, 1], "stone")
            .place(12, [0, 1, 3], "stone")
            .check(r#"{"tick":12,"expect":"items","region":[[2,1,1],[2,1,1]],"items":{}}"#)
            .check(r#"{"tick":24,"expect":"items","region":[[2,1,1],[2,1,1]],"items":{"minecraft:stone":1}}"#)
            .is(24, [1, 1, 1], "dropper[triggered=true]")
            .is(24, [1, 1, 3], "hopper[enabled=true]")
            .horizon(30),
    ]
}

/// Pistons moving things that matter while they move.
fn moving_blocks() -> Vec<Draft> {
    // The halves push and pull each other along; an observer on each half fires
    // the other's piston. The wall at the end stops it.
    let flyer = |id: &str, name: &str, doc: &str, width: i32, front: &str, output: &str| {
        let mut plot = Draft::new(id, "pistons", name, [width, 4, 4])
            .doc(doc)
            .tags(&["piston", "slime", "observer", "flying-machine"])
            .as_authored()
            .row([0, 2, 1], &format!("slime_block piston:east {front}"))
            .row([0, 2, 2], &format!("slime_block sticky:west {front}"))
            .row([0, 3, 1], "obs:down")
            .row([2, 3, 2], output)
            .pulse(4, [1, 1, 1], 3);
        for y in 1..4 {
            plot = plot.col([width - 1, y, 0], "obsidian*4");
        }
        plot
    };
    vec![
        Draft::new("piston_double_extender", "pistons", "Double extender", [8, 2, 3])
            .doc(
                "One sticky piston carries another. Out, the block travels two cells; back, the \
                 front piston needs an extra pulse to fetch it.",
            )
            .tags(&["piston", "timing"])
            .row([1, 1, 1], "sticky:east sticky:east stone")
            .place(4, [0, 1, 1], "rs")
            .place(10, [3, 1, 0], "rs")
            .dig(20, [3, 1, 0])
            .dig(28, [0, 1, 1])
            .pulse(36, [2, 1, 0], 4)
            .is(18, [5, 1, 1], "stone")
            .is(27, [4, 1, 1], "stone")
            .is(35, [2, 1, 1], "sticky_piston[extended=false]")
            .is(46, [3, 1, 1], "stone")
            .horizon(48),
        flyer(
            "flyer_slime",
            "Slime flying machine",
            "Two slime halves with an observer on each leapfrog east until the obsidian stops them.",
            13,
            "slime_block",
            "obs:down",
        )
        .is(88, [11, 2, 1], "slime_block").horizon(90),
        flyer(
            "flyer_honey",
            "Honey flying machine",
            "The same machine with a honey front half. Honey does not conduct, so its observer has to reach the piston through quasi-connectivity.",
            13,
            "honey_block",
            "obs:west",
        )
        .is(88, [11, 2, 1], "honey_block").horizon(90),
        flyer(
            "flyer_long",
            "Flying across chunks",
            "The slime machine with room to cross a chunk border at full speed.",
            29,
            "slime_block",
            "obs:down",
        )
        .is(258, [27, 2, 1], "slime_block").horizon(260),
        Draft::new("slime_overload", "pistons", "Too heavy to pull", [9, 4, 5])
            .doc(
                "Twelve blocks ride out on slime. A thirteenth is added while they are out, so \
                 the piston comes back alone.",
            )
            .tags(&["piston", "slime"])
            .row([0, 2, 2], "lever[face=wall,facing=west] sticky:east slime_block*4")
            .row([1, 1, 2], "stone")
            .row([2, 3, 2], "stone*4")
            .row([2, 2, 1], "stone*4")
            .click([0, 2, 2], &[4, 24])
            .place(16, [4, 2, 3], "stone")
            .is(12, [6, 3, 2], "stone")
            .is(36, [1, 2, 2], "sticky_piston[extended=false]")
            .is(36, [3, 2, 2], "slime_block")
            .is(36, [2, 2, 2], "air")
            .horizon(38),
        Draft::new("slime_carries_power", "pistons", "Slime-borne redstone", [6, 4, 4])
            .doc("A redstone block stuck to slime powers the dust it is parked beside, one cell on after each push.")
            .tags(&["piston", "slime", "power"])
            .row([0, 2, 2], "lever[face=wall,facing=west] sticky:east slime_block")
            .row([1, 1, 2], "stone")
            .row([2, 2, 1], "rs")
            .row([2, 1, 0], "stone stone")
            .row([2, 2, 0], "dust dust")
            .click([0, 2, 2], &[4, 20])
            .is(3, [2, 2, 0], &wire(15))
            .is(3, [3, 2, 0], &wire(14))
            .is(14, [2, 2, 0], &wire(14))
            .is(14, [3, 2, 0], &wire(15))
            .is(32, [2, 2, 0], &wire(15))
            .horizon(34),
        Draft::new("piston_unblocked", "pistons", "Unblocking a piston", [7, 2, 5])
            .doc(
                "Both pistons are powered against obsidian. Clearing it frees the one it touched; \
                 the other has a stone in between, hears nothing, and stays in.",
            )
            .tags(&["piston", "update-order"])
            .row([0, 1, 2], "lever")
            .col([0, 1, 1], "dust")
            .col([0, 1, 3], "dust")
            .row([1, 1, 1], "dust piston:east obsidian")
            .row([1, 1, 3], "dust piston:east stone obsidian")
            .click([0, 1, 2], &[4])
            .dig(12, [3, 1, 1])
            .dig(12, [4, 1, 3])
            .is(20, [2, 1, 1], "piston[extended=true]")
            .is(20, [2, 1, 3], "piston[extended=false]")
            .horizon(24),
        Draft::new("piston_broken_in_half", "pistons", "Broken pistons", [6, 2, 5])
            .doc("Head and base are one block in two cells: break either and the other goes too.")
            .tags(&["piston"])
            .row([0, 1, 2], "lever")
            .col([0, 1, 1], "dust")
            .col([0, 1, 3], "dust")
            .row([1, 1, 1], "dust piston:east")
            .row([1, 1, 3], "dust piston:east")
            .click([0, 1, 2], &[4])
            .dig(14, [3, 1, 1])
            .dig(14, [2, 1, 3])
            .is(13, [3, 1, 1], "piston_head")
            .is(13, [3, 1, 3], "piston_head")
            .is(18, [2, 1, 1], "air")
            .is(18, [3, 1, 3], "air")
            .horizon(22),
        Draft::new("piston_moves_floor", "pistons", "Dust loses its floor", [6, 4, 3])
            .doc("Pushing the block out from under dust pops the dust and cuts the line it was part of.")
            .tags(&["piston", "power"])
            .row([0, 1, 1], "lever piston:east stone . stone")
            .row([2, 1, 0], "stone")
            .row([2, 1, 2], "stone")
            .row([2, 2, 1], "dust")
            .row([2, 2, 0], "lever")
            .row([2, 2, 2], "lamp")
            .click([2, 2, 0], &[2])
            .click([0, 1, 1], &[8])
            .is(4, [2, 2, 1], &wire(15))
            .is(4, [2, 2, 2], "redstone_lamp[lit=true]")
            .is(16, [2, 2, 1], "air")
            .is(16, [2, 2, 2], "redstone_lamp[lit=false]")
            .is(16, [3, 1, 1], "stone")
            .horizon(20),
        Draft::new("piston_into_water", "pistons", "Piston into water", [7, 3, 3])
            .doc("A head displaces the water source in front of it, and leaves air when it goes.")
            .tags(&["piston", "fluids"])
            .row([0, 1, 1], "lever piston:east water[level=0] stone")
            .row([2, 1, 0], "stone")
            .row([2, 1, 2], "stone")
            .click([0, 1, 1], &[4, 14])
            .is(10, [2, 1, 1], "piston_head")
            .is(22, [2, 1, 1], "air")
            .horizon(30),
        Draft::new("sand_on_piston", "pistons", "Sand on a piston", [5, 6, 3])
            .doc(
                "Two columns ride up on sticky pistons, sand on one and concrete powder on the \
                 other. When the pistons pull their stone back, what was on it falls after.",
            )
            .tags(&["piston", "falling"])
            .row([1, 1, 1], "sticky:up lever sticky:up")
            .up([1, 2, 1], "stone sand")
            .up([3, 2, 1], "stone white_concrete_powder")
            .click([2, 1, 1], &[4, 16])
            .is(12, [1, 4, 1], "sand")
            .is(12, [3, 4, 1], "white_concrete_powder")
            .is(38, [1, 3, 1], "sand")
            .is(38, [3, 3, 1], "white_concrete_powder")
            .horizon(40),
    ]
}

fn containers() -> Vec<Draft> {
    vec![
        Draft::new("hopper_timer", "containers", "Hopper timer", [6, 4, 3])
            .doc("A comparator holds a lamp on for as long as a hopper takes to empty, 8 ticks an item.")
            .tags(&["hopper", "comparator", "timing"])
            .up([1, 1, 1], "barrel hopper:down")
            .row([2, 1, 1], "stone stone")
            .row([2, 2, 1], "comp:east lamp")
            .items([1, 1, 1], &[])
            .items([1, 2, 1], &[])
            .insert(4, [1, 2, 1], 0, "stone", 5)
            .is(10, [3, 2, 1], "redstone_lamp[lit=true]")
            .is(58, [3, 2, 1], "redstone_lamp[lit=false]")
            .horizon(60),
        Draft::new("furnace_feed", "containers", "Furnace feeding", [5, 4, 3])
            .doc(
                "A hopper on top loads the input slot, one at the side the fuel slot. With both, \
                 the furnace lights.",
            )
            .tags(&["hopper", "furnace"])
            .up([2, 1, 1], "furnace[facing=south] hopper:down")
            .row([1, 1, 1], "hopper:east")
            .items([2, 1, 1], &[])
            .items([2, 2, 1], &[])
            .items([1, 1, 1], &[])
            .insert(4, [2, 2, 1], 0, "sand", 1)
            .insert(4, [1, 1, 1], 0, "coal", 1)
            .is(3, [2, 1, 1], "furnace[lit=false]")
            .is(20, [2, 1, 1], "furnace[lit=true]")
            .horizon(30),
    ]
}

/// Water, gravity and supports.
fn physics() -> Vec<Draft> {
    let falls = |id: &str, name: &str, doc: &str| {
        Draft::new(id, "misc", name, [9, 7, 3])
            .doc(doc)
            .tags(&["falling", "entities"])
    };
    vec![
        Draft::new("water_flush", "misc", "Water flushes redstone", [11, 3, 3])
            .doc("Flowing water takes dust, a repeater, a torch, a comparator and a lever off the floor in turn.")
            .tags(&["fluids", "power"])
            .row([0, 1, 0], "stone*10")
            .row([0, 1, 2], "stone*10")
            .row([0, 1, 1], "stone water[level=0] stone dust rep:east torch comp:east lever . stone")
            .dig(6, [2, 1, 1])
            .is(5, [5, 1, 1], "redstone_torch")
            .is(68, [3, 1, 1], "water")
            .is(68, [4, 1, 1], "water")
            .is(68, [5, 1, 1], "water")
            .is(68, [6, 1, 1], "water")
            .is(68, [7, 1, 1], "water")
            .horizon(70),
        Draft::new("water_drain", "misc", "Water drains", [9, 3, 3])
            .doc("Take the source away and the stream does not vanish: it weakens step by step along its whole length, then dries up.")
            .tags(&["fluids"])
            .row([0, 1, 0], "stone*8")
            .row([0, 1, 2], "stone*8")
            .row([0, 1, 1], "stone water[level=0] stone . . . . stone")
            .dig(4, [2, 1, 1])
            .dig(40, [1, 1, 1])
            .is(38, [6, 1, 1], "water[level=5]")
            .is(118, [2, 1, 1], "air")
            .is(118, [6, 1, 1], "air")
            .horizon(120),
        Draft::new("powder_solidifies", "misc", "Powder into water", [4, 6, 3])
            .doc("Concrete powder that falls into water sets.")
            .tags(&["falling", "fluids"])
            .row([0, 1, 1], "stone water[level=0] stone")
            .row([0, 1, 0], "stone*3")
            .row([0, 1, 2], "stone*3")
            .up([1, 3, 1], "stone white_concrete_powder")
            .dig(4, [1, 3, 1])
            .is(28, [1, 1, 1], "white_concrete")
            .horizon(32),
        Draft::new("powder_touched", "misc", "Water to powder", [6, 2, 3])
            .doc("Concrete powder sets as soon as flowing water reaches its side.")
            .tags(&["falling", "fluids"])
            .row([0, 1, 1], "stone water[level=0] stone white_concrete_powder stone")
            .row([0, 1, 0], "stone*5")
            .row([0, 1, 2], "stone*5")
            .dig(4, [2, 1, 1])
            .is(3, [3, 1, 1], "white_concrete_powder")
            .is(20, [3, 1, 1], "white_concrete")
            .horizon(30),
        falls(
            "sand_landings",
            "Sand landing badly",
            "A falling block lands on a full block but breaks on a torch, a bottom slab or a rail.",
        )
        .row([1, 1, 1], "stone torch smooth_stone_slab[type=bottom] rail[shape=north_south]")
        .row([1, 4, 1], "stone*4")
        .row([1, 5, 1], "sand*4")
        .dig(4, [1, 4, 1])
        .dig(4, [2, 4, 1])
        .dig(4, [3, 4, 1])
        .dig(4, [4, 4, 1])
        .is(38, [1, 2, 1], "sand")
        .is(38, [2, 1, 1], "redstone_torch")
        .is(38, [2, 2, 1], "air")
        .horizon(40),
        falls(
            "sand_column",
            "Falling column",
            "Four stacked sand fall one after another, each let go by the one below it.",
        )
        .up([1, 1, 1], ". stone sand*4")
        .dig(4, [1, 2, 1])
        .is(38, [1, 1, 1], "sand")
        .is(38, [1, 4, 1], "sand")
        .is(38, [1, 5, 1], "air")
        .horizon(40),
        Draft::new("scaffolding_reach", "misc", "Scaffolding reach", [10, 4, 3])
            .doc("Scaffolding holds six blocks out from its support. The seventh falls.")
            .tags(&["falling"])
            .row([0, 1, 1], "scaffolding[distance=0]")
            .row(
                [0, 2, 1],
                "scaffolding[distance=0] scaffolding[distance=1,bottom=true] \
                 scaffolding[distance=2,bottom=true] scaffolding[distance=3,bottom=true] \
                 scaffolding[distance=4,bottom=true] scaffolding[distance=5,bottom=true]",
            )
            .place(4, [6, 2, 1], "scaffolding[distance=6,bottom=true]")
            .place(12, [7, 2, 1], "scaffolding[distance=7,bottom=true]")
            .is(11, [6, 2, 1], "scaffolding[distance=6]")
            .is(28, [6, 2, 1], "scaffolding[distance=6]")
            .is(28, [7, 2, 1], "air")
            .horizon(40),
        Draft::new("tripwire_item", "misc", "Tripwire", [9, 3, 3])
            .doc("An item in the string trips both hooks. Cutting the string lets them go.")
            .tags(&["tripwire", "entities"])
            .as_authored()
            .row(
                [0, 1, 1],
                "stone tripwire_hook[facing=east,attached=true] \
                 tripwire[attached=true,east=true,west=true]*3 \
                 tripwire_hook[facing=west,attached=true] stone lamp",
            )
            .act(r#"{"tick":4,"drop":{"at":[3.5,1.0,1.5],"id":"stone","count":1}}"#)
            .dig(40, [3, 1, 1])
            .is(3, [5, 1, 1], "tripwire_hook[attached=true,powered=false]")
            .is(12, [5, 1, 1], "tripwire_hook[attached=true,powered=true]")
            .is(12, [7, 1, 1], "redstone_lamp[lit=true]")
            .is(70, [5, 1, 1], "tripwire_hook[attached=false,powered=false]")
            .horizon(72),
    ]
}

fn rails() -> Vec<Draft> {
    const REST: &str = "OnGround:0b,Motion:[0.0d,0.0d,0.0d]";
    let cart = |kind: &str, more: &str| format!(r#"{{id:"minecraft:{kind}",{REST}{more}}}"#);
    let plot = |id: &str, name: &str, size: [i32; 3], doc: &str| {
        Draft::new(id, "rails", name, size)
            .doc(doc)
            .tags(&["rail", "minecart"])
    };
    let items =
        r#",Items:[{Slot:0b,id:"minecraft:stone",count:3},{Slot:4b,id:"minecraft:dirt",count:2}]"#;
    // A cart waiting on an unpowered rail against a wall: power throws it east.
    let launch = |draft: Draft, y: i32, kind: &str, more: &str, track: &str| {
        draft
            .row(
                [0, y, 1],
                &format!("stone powered_rail[shape=east_west] {track}"),
            )
            .row([1, y, 2], "lever")
            .entity([1.5, f64::from(y) + 0.0625, 1.5], &cart(kind, more))
            .click([1, y, 2], &[4])
    };
    vec![
        launch(
            plot(
                "cart_detector",
                "Launch and detect",
                [13, 3, 4],
                "A powered rail throws a cart off a wall. The detector rail it crosses pulses, and \
                 the wall at the end stops it.",
            ),
            1,
            "minecart",
            "",
            "rail[shape=east_west]*4 detector_rail[shape=east_west] rail[shape=east_west]*4 stone",
        )
        .row([6, 1, 2], "lamp")
        .is(4, [6, 1, 1], "detector_rail[powered=false]")
        .horizon(110),
        launch(
            plot(
                "cart_brake",
                "Unpowered rail brakes",
                [13, 3, 4],
                "An unpowered golden rail stops a cart almost dead. Powered later, with no wall \
                 to push off, it does not start it again.",
            ),
            1,
            "minecart",
            "",
            "rail[shape=east_west]*2 powered_rail[shape=east_west]*3 rail[shape=east_west]*4 stone",
        )
        .row([5, 1, 2], "lever")
        .click([5, 1, 2], &[70])
        .horizon(110),
        launch(
            plot(
                "cart_climb",
                "Climbing cart",
                [13, 5, 4],
                "Powered rails carry a cart up two steps and it coasts along the top.",
            ),
            1,
            "minecart",
            "",
            "powered_rail[shape=east_west] powered_rail[shape=ascending_east] stone*9",
        )
        .row([4, 2, 1], "powered_rail[shape=ascending_east] stone*8")
        .row([5, 3, 1], "rail[shape=east_west]*7")
        .row([12, 3, 1], "stone")
        .row([4, 1, 2], "stone")
        .row([4, 2, 2], "lever")
        .click([4, 2, 2], &[4])
        .horizon(110),
        launch(
            plot(
                "cart_collision",
                "Cart hits cart",
                [13, 3, 4],
                "A launched cart runs into one at rest and hands over its speed.",
            ),
            1,
            "minecart",
            "",
            "rail[shape=east_west]*10 stone",
        )
        .entity([6.5, 1.0625, 1.5], &cart("chest_minecart", ""))
        .horizon(110),
        launch(
            plot(
                "chest_cart_comparator",
                "Reading a chest cart",
                [8, 3, 6],
                "A comparator reads a cart's cargo through the detector rail under it.",
            ),
            1,
            "chest_minecart",
            items,
            "rail[shape=east_west]*2 detector_rail[shape=east_west] stone",
        )
        .col([4, 1, 2], "comp:south dust")
        .horizon(80),
        launch(
            plot(
                "chest_cart_unload",
                "Hopper unloads a cart",
                [8, 4, 4],
                "A hopper under the rails takes from a chest cart parked over it, one item every \
                 8 ticks.",
            ),
            2,
            "chest_minecart",
            items,
            "rail[shape=east_west]*2 stone",
        )
        .row([0, 1, 1], "stone*3 hopper:east barrel")
        .row([1, 1, 2], "stone")
        .items([3, 1, 1], &[])
        .items([4, 1, 1], &[])
        .check(r#"{"tick":159,"expect":"items","region":[[4,1,1],[4,1,1]],"items":{"minecraft:stone":3,"minecraft:dirt":2}}"#)
        .horizon(160),
        plot(
            "hopper_cart_lock",
            "Activator locks a hopper cart",
            [5, 4, 4],
            "A live activator rail disables the hopper cart on it. Unpowered, the cart empties \
             the barrel above.",
        )
        .as_authored()
        .row([1, 1, 1], "stone activator_rail[shape=east_west,powered=true] stone")
        .row([2, 1, 2], "lever[powered=true]")
        .row([2, 2, 1], "barrel")
        .items([2, 2, 1], &[(0, "stone", 40)])
        .entity([2.5, 1.0625, 1.5], &cart("hopper_minecart", ",Enabled:0b"))
        .click([2, 1, 2], &[6, 40])
        .horizon(70),
        plot(
            "hopper_fills_cart",
            "Hopper loads a cart",
            [5, 4, 4],
            "A hopper drops its items into a chest cart below as if it were a chest.",
        )
        .row([1, 1, 1], "stone rail[shape=east_west] stone")
        .row([1, 2, 1], "rs hopper:down")
        .items([2, 2, 1], &[(0, "stone", 4)])
        .entity([2.5, 1.0625, 1.5], &cart("chest_minecart", ""))
        .dig(4, [1, 2, 1])
        .is(3, [2, 2, 1], "hopper[enabled=false]")
        .check(r#"{"tick":48,"expect":"items","region":[[2,2,1],[2,2,1]],"items":{}}"#)
        .horizon(50),
        plot(
            "cart_dispensed",
            "Dispensed cart",
            [6, 3, 3],
            "A dispenser sets a cart down on the rail ahead of it, and the detector rail feels it.",
        )
        .row([0, 1, 1], "lever dispenser:east detector_rail[shape=east_west] stone")
        .items([1, 1, 1], &[(4, "minecart", 1)])
        .click([0, 1, 1], &[4])
        .is(7, [2, 1, 1], "detector_rail[powered=false]")
        .is(12, [2, 1, 1], "detector_rail[powered=true]")
        .horizon(50),
        plot(
            "cart_pushed",
            "Piston pushes a cart",
            [9, 3, 3],
            "A piston head shoves a cart along its rail.",
        )
        .row([0, 1, 1], "lever piston:east rail[shape=east_west]*4 stone")
        .entity([2.5, 1.0625, 1.5], &cart("minecart", ""))
        .click([0, 1, 1], &[4])
        .horizon(60),
        plot(
            "rail_switch",
            "Rail junction",
            [5, 2, 4],
            "Power flips which way a three-way junction curves.",
        )
        .col([2, 1, 0], "lever")
        .row([1, 1, 1], "rail[shape=east_west] rail[shape=south_east] rail[shape=east_west]")
        .col([2, 1, 2], "rail[shape=north_south]*2")
        .click([2, 1, 0], &[4, 14])
        .is(3, [2, 1, 1], "rail[shape=south_east]")
        .is(8, [2, 1, 1], "rail[shape=south_west]")
        .is(18, [2, 1, 1], "rail[shape=south_east]")
        .horizon(22),
        plot(
            "rail_unsupported",
            "Rail loses its bed",
            [6, 3, 3],
            "A rail pops when the block under it goes; a powered line breaks there.",
        )
        .row([1, 1, 1], "stone*4")
        .row([0, 1, 1], "stone")
        .row([0, 2, 1], "lever powered_rail[shape=east_west]*4")
        .click([0, 2, 1], &[4])
        .dig(12, [2, 1, 1])
        .is(8, [4, 2, 1], "powered_rail[powered=true]")
        .is(18, [2, 2, 1], "air")
        .is(18, [4, 2, 1], "powered_rail[powered=false]")
        .horizon(22),
    ]
}

/// Vibrations carry up to sixteen blocks, so each of these sits in a wool box:
/// its neighbours must not set it off, nor it theirs.
fn sculk() -> Vec<Draft> {
    let boxed = |id: &str, name: &str, doc: &str| {
        let [w, h, d] = [11, 5, 7];
        let mut plot = Draft::new(id, "sculk", name, [w, h, d])
            .doc(doc)
            .tags(&["sculk", "vibration"])
            .as_authored();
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
        plot
    };
    vec![
        boxed(
            "sculk_lever",
            "Sculk hears a lever",
            "A sensor lights one tick later for every block the vibration travels, stays on for 30, \
             cools for 10, and powers by nearness. A comparator reads which event it was.",
        )
        .row([1, 1, 3], "lever . . . sculk_sensor comp:east dust*3")
        .row([5, 1, 4], "dust")
        .click([1, 1, 3], &[4, 70])
        .is(10, [5, 1, 3], "sculk_sensor[power=8,sculk_sensor_phase=active]")
        .is(10, [7, 1, 3], &wire(10))
        .is(38, [5, 1, 3], "sculk_sensor[power=0,sculk_sensor_phase=cooldown]")
        .is(48, [5, 1, 3], "sculk_sensor[sculk_sensor_phase=inactive]")
        .horizon(120),
        boxed(
            "sculk_calibrated",
            "Calibrated sculk",
            "With nothing at its back a calibrated sensor hears everything. Fed 8 it is deaf to a \
             lever, whose click is frequency 10; fed 10 it hears it again.",
        )
        .row([1, 1, 2], "lever")
        .row([5, 1, 3], "calibrated_sculk_sensor[facing=east] dust*2")
        .row([4, 1, 3], "comp:east")
        .click([1, 1, 2], &[4, 60, 110])
        .place(50, [3, 1, 3], "composter[level=8]")
        .place(100, [3, 1, 3], "cake[bites=2]")
        .is(10, [5, 1, 3], "calibrated_sculk_sensor[sculk_sensor_phase=active]")
        .is(66, [5, 1, 3], "calibrated_sculk_sensor[sculk_sensor_phase=inactive]")
        .is(116, [5, 1, 3], "calibrated_sculk_sensor[sculk_sensor_phase=active]")
        .horizon(150),
        boxed(
            "sculk_wool",
            "Wool stops vibrations",
            "Wool on the straight line between them keeps a lever from a sensor. Take it away and \
             the next click gets through.",
        )
        .row([1, 1, 3], "lever . white_wool . sculk_sensor dust")
        .row([3, 2, 3], "white_wool")
        .row([3, 1, 2], "white_wool")
        .row([3, 1, 4], "white_wool")
        .click([1, 1, 3], &[4, 60])
        .dig(50, [3, 1, 3])
        .is(20, [5, 1, 3], "sculk_sensor[sculk_sensor_phase=inactive]")
        .is(66, [5, 1, 3], "sculk_sensor[sculk_sensor_phase=active]")
        .horizon(110),
    ]
}
