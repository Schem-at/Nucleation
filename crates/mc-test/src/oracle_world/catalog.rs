//! The plots themselves.
//!
//! Every plot tests one behaviour, starts at rest, and is driven the way a
//! player could drive it. Coordinates are plot-relative with the floor at y 0.
//!
//! Timing convention: an action at tick T happens just before tick T runs, so
//! anything instant shows from T+1, and something scheduled n ticks ahead shows
//! from T+n.

use super::generate::Draft;
use super::spec::add;

/// Every plot, in the order they stand in the world.
pub fn all() -> Vec<Draft> {
    let mut plots = Vec::new();
    plots.extend(dust());
    plots.extend(diodes());
    plots.extend(torches());
    plots.extend(observers());
    plots.extend(pistons());
    plots.extend(containers());
    plots.extend(misc());
    plots.extend(composites());
    plots.extend(super::edge_cases::all());
    plots.extend(super::minecarts::all());
    plots.extend(super::projectiles::all());
    plots.extend(super::entities::all());
    plots.extend(super::fluids::all());
    plots.extend(super::machines::all());
    plots.extend(super::redstone_deep::all());
    plots.extend(super::physics_deep::all());
    plots.extend(super::explosions_sculk::all());
    plots.extend(super::circuits_deep::all());
    plots.extend(super::advanced_mechanics::all());
    plots.extend(super::slimestone::all());
    plots.extend(super::cruiser::all());
    plots.extend(super::elevator::all());
    plots
}

fn dust() -> Vec<Draft> {
    let mut plots = vec![Draft::new("dust_decay", "dust", "Dust decays 15 to 0", [13, 2, 5])
        .doc("Dust loses one strength per block. The 15th block carries 1 and the 16th carries nothing.")
        .tags(&["power"])
        .row([0, 1, 1], "lever dust*11")
        .row([11, 1, 2], "dust")
        .row([7, 1, 3], "dust*5")
        .click([0, 1, 1], &[2, 10])
        .is(3, [1, 1, 1], "redstone_wire[power=15]")
        .is(3, [11, 1, 1], "redstone_wire[power=5]")
        .is(3, [11, 1, 2], "redstone_wire[power=4]")
        .is(3, [9, 1, 3], "redstone_wire[power=1]")
        .is(3, [8, 1, 3], "redstone_wire[power=0]")
        .is(11, [1, 1, 1], "redstone_wire[power=0]")
        .is(11, [9, 1, 3], "redstone_wire[power=0]")
        .horizon(16)];

    for (id, block, name) in [
        ("dust_diode_glass", "glass", "Dust diode: glass"),
        ("dust_diode_glowstone", "glowstone", "Dust diode: glowstone"),
        (
            "dust_diode_top_slab",
            "smooth_stone_slab[type=top]",
            "Dust diode: top slab",
        ),
    ] {
        plots.push(
            Draft::new(id, "dust", name, [6, 4, 6])
                .doc(
                    "Dust climbs onto a block that does not conduct, but power cannot come back \
                     down. North lane goes up and lights its lamp; south lane goes down and does not.",
                )
                .tags(&["power", "transparent"])
                .row([0, 1, 1], &format!("lever dust {block}*2 stone"))
                .row([2, 2, 1], "dust*2 lamp")
                .row([0, 1, 4], &format!("lamp dust {block}*2 stone"))
                .row([2, 2, 4], "dust*2 lever")
                .click([0, 1, 1], &[2, 10])
                .click([4, 2, 4], &[2, 10])
                .wave([4, 2, 1], false, &[3, 14])
                .wave([0, 1, 4], false, &[])
                .is(3, [2, 2, 4], "redstone_wire[power=14]")
                .is(3, [1, 1, 4], "redstone_wire[power=0]")
                .horizon(18),
        );
    }

    plots.push(
        Draft::new("dust_step_cut", "dust", "Step cut by a block", [6, 4, 3])
            .doc("Dust runs up and over a solid step until a conductor above the lower wire cuts it.")
            .tags(&["power"])
            .row([0, 1, 1], "lever dust stone dust lamp")
            .row([2, 2, 1], "dust")
            .click([0, 1, 1], &[2])
            .place(8, [1, 2, 1], "stone")
            .dig(16, [1, 2, 1])
            .place(22, [1, 2, 1], "glass")
            .wave([4, 1, 1], false, &[3, 12, 17])
            .horizon(28),
    );
    plots.push(
        Draft::new("dust_dot_cross", "dust", "Dot and cross", [5, 2, 3])
            .doc("A lone dust powers its sides as a cross and none of them as a dot. A click toggles it.")
            .tags(&["power", "manual"])
            .row([2, 0, 1], "rs")
            .row([1, 1, 1], "lamp dust lamp")
            .click([2, 1, 1], &[2, 12])
            .wave([1, 1, 1], true, &[6, 13])
            .wave([3, 1, 1], true, &[6, 13])
            .horizon(18),
    );
    plots.push(
        Draft::new("dust_redirect", "dust", "Redirected dust", [5, 2, 4])
            .doc(
                "Dust points straight on from its only neighbour. Adding dust at its side bends it, \
                 and the lamp it no longer points at goes out.",
            )
            .tags(&["power"])
            .row([0, 1, 2], "lever dust dust lamp")
            .click([0, 1, 2], &[2])
            .place(6, [2, 1, 1], "dust")
            .dig(16, [2, 1, 1])
            .wave([3, 1, 2], false, &[3, 10, 17])
            .horizon(22),
    );
    plots.push(
        Draft::new("dust_weak_power", "dust", "Weak power", [6, 3, 3])
            .doc(
                "Dust weakly powers the block it points at: enough for a lamp on top or a repeater \
                 behind, not for dust.",
            )
            .tags(&["power"])
            .row([0, 1, 1], "lever dust stone dust")
            .row([2, 2, 1], "lamp")
            .row([2, 1, 2], "rep:south")
            .click([0, 1, 1], &[2, 10])
            .wave([2, 2, 1], false, &[3, 14])
            .wave([2, 1, 2], false, &[4, 12])
            .is(5, [3, 1, 1], "redstone_wire[power=0]")
            .horizon(18),
    );
    plots.push(
        Draft::new("dust_strong_power", "dust", "Strong power", [6, 2, 3])
            .doc("A repeater strongly powers a block, and dust on the far side does pick that up.")
            .tags(&["power"])
            .row([0, 1, 1], "lever rep:east stone dust lamp")
            .click([0, 1, 1], &[2, 10])
            .is(3, [3, 1, 1], "redstone_wire[power=0]")
            .is(4, [3, 1, 1], "redstone_wire[power=15]")
            .wave([4, 1, 1], false, &[4, 16])
            .horizon(20),
    );

    // Dust tells its neighbours' neighbours in `HashSet<BlockPos>` order, which
    // is x + z - y modulo the table size. Two blocks up, that sum wraps between
    // the west and east neighbours, and the east one hears first.
    for (id, name, lift, winner) in [
        ("dust_locational_a", "Locational dust, low", 0, [0, 3, 1]),
        ("dust_locational_b", "Locational dust, high", 2, [2, 3, 1]),
    ] {
        plots.push(
            Draft::new(id, "dust", name, [4, 7, 3])
                .doc(
                    "One dust powers a block on each side, each with a piston on top wanting the \
                     cell between. Who hears first depends on absolute position: these two plots \
                     are the same build two blocks apart, and opposite pistons win.",
                )
                .tags(&["power", "update-order", "locational"])
                .up([1, 1, 1], &"stone ".repeat(lift + 1))
                .row([1, 1 + lift as i32, 0], "wlever:north")
                .row([0, 2 + lift as i32, 1], "stone dust stone")
                .row([0, 3 + lift as i32, 1], "piston:east . piston:west")
                .click([1, 1 + lift as i32, 0], &[2, 12])
                .is(8, add(winner, [0, lift as i32, 0]), "piston[extended=true]")
                .horizon(20),
        );
    }
    let race = |id: &str, name: &str| {
        Draft::new(id, "dust", name, [5, 2, 5])
            .doc(
                "Two pistons race into one cell from a symmetric dust network. The order in which \
                 the network's wires settle picks the winner.",
            )
            .tags(&["power", "update-order"])
            .horizon(20)
    };
    plots.push(
        race("dust_race_ew", "Dust race E-W")
            .row([2, 1, 0], "lever")
            .row([1, 1, 1], "dust*3")
            .row([1, 1, 2], "dust . dust")
            .row([1, 1, 3], "piston:east . piston:west")
            .click([2, 1, 0], &[2, 12]),
    );
    plots.push(
        race("dust_race_ns", "Dust race N-S")
            .row([0, 1, 2], "lever")
            .col([1, 1, 1], "dust*3")
            .col([2, 1, 1], "dust . dust")
            .col([3, 1, 1], "piston:south . piston:north")
            .click([0, 1, 2], &[2, 12]),
    );
    plots
}

fn diodes() -> Vec<Draft> {
    let mut plots = Vec::new();
    let mut delays = Draft::new(
        "repeater_delays",
        "diodes",
        "Repeater delays 1-4",
        [5, 2, 9],
    )
    .doc("A repeater set to n passes both edges 2n game ticks late.")
    .tags(&["repeater", "timing"])
    .row([0, 1, 1], "lever")
    .col([1, 1, 1], "dust*7")
    .click([0, 1, 1], &[2, 20])
    .horizon(34);
    let mut pulses = Draft::new(
        "repeater_pulse_extend",
        "diodes",
        "Repeaters stretch pulses",
        [5, 2, 9],
    )
    .doc("A repeater never drops a pulse shorter than its delay: it stretches it to that delay.")
    .tags(&["repeater", "timing", "pulse"])
    .horizon(24);
    for delay in 1..=4 {
        let z = 2 * delay as i32 - 1;
        let late = 2 * delay;
        delays = delays
            .row([2, 1, z], &format!("rep:east:{delay} lamp"))
            .wave([2, 1, z], false, &[2 + late, 20 + late])
            .wave([3, 1, z], false, &[2 + late, 24 + late]);
        pulses = pulses
            .row([1, 1, z], &format!("rep:east:{delay} lamp"))
            .pulse(2, [0, 1, z], 1)
            .wave([1, 1, z], false, &[2 + late, 2 + 2 * late]);
    }
    plots.extend([delays, pulses]);

    plots.push(
        Draft::new("repeater_lock", "diodes", "Repeater locking", [5, 2, 5])
            .doc(
                "A powered diode pointing into a repeater's side freezes it. It ignores its input \
                 until released, then catches up.",
            )
            .tags(&["repeater", "locking"])
            .row([0, 1, 1], "lever dust rep:east lamp")
            .col([2, 1, 2], "rep:north lever")
            .click([0, 1, 1], &[2, 16])
            .click([2, 1, 3], &[10, 24])
            .wave([2, 1, 1], false, &[4, 28])
            .is(11, [2, 1, 1], "repeater[locked=false,powered=true]")
            .is(12, [2, 1, 1], "repeater[locked=true,powered=true]")
            .is(26, [2, 1, 1], "repeater[locked=false,powered=true]")
            .horizon(36),
    );
    plots.push(
        Draft::new(
            "repeater_priority",
            "diodes",
            "Diode tick priority",
            [7, 2, 5],
        )
        .doc(
            "Two equal delays, one repeater feeding another diode. That one ticks at a higher \
                 priority, so its piston takes the shared cell.",
        )
        .tags(&["repeater", "update-order"])
        .row([0, 1, 2], "lever")
        .col([1, 1, 1], "dust*3")
        .row([2, 1, 1], "rep:east rep:east dust piston:south")
        .row([2, 1, 3], "rep:east dust rep:east piston:north")
        .click([0, 1, 2], &[2, 20])
        .is(12, [5, 1, 1], "piston[extended=true]")
        .is(12, [5, 1, 3], "piston[extended=false]")
        .horizon(32),
    );

    for (id, option, name, doc, power) in [
        (
            "comparator_compare",
            "comp:east",
            "Comparator: compare",
            "Passes the rear signal unless a side is stronger. The dropper reads 7, then 13, \
             against a side of 13.",
            [0, 13, 13],
        ),
        (
            "comparator_subtract",
            "comp:east:sub",
            "Comparator: subtract",
            "Outputs rear minus side. The dropper reads 7, then 13, against a side of 13; then \
             the side goes away.",
            [0, 0, 13],
        ),
    ] {
        let wire = |power| format!("redstone_wire[power={power}]");
        plots.push(
            Draft::new(id, "diodes", name, [5, 2, 7])
                .doc(doc)
                .tags(&["comparator", "analog"])
                .row([0, 1, 1], &format!("dropper:west {option} dust*2"))
                .items(
                    [0, 1, 1],
                    &[
                        (0, "stone", 64),
                        (1, "stone", 64),
                        (2, "stone", 64),
                        (3, "stone", 64),
                    ],
                )
                .col([1, 1, 2], "dust*3 lever")
                .click([1, 1, 5], &[2, 24])
                .act(r#"{"tick":12,"insert":{"at":[0,1,1],"slot":4,"id":"stone","count":64}}"#)
                .act(r#"{"tick":12,"insert":{"at":[0,1,1],"slot":5,"id":"stone","count":64}}"#)
                .act(r#"{"tick":12,"insert":{"at":[0,1,1],"slot":6,"id":"stone","count":64}}"#)
                .act(r#"{"tick":12,"insert":{"at":[0,1,1],"slot":7,"id":"stone","count":64}}"#)
                .is(2, [2, 1, 1], &wire(7))
                .is(8, [2, 1, 1], &wire(power[0]))
                .is(20, [2, 1, 1], &wire(power[1]))
                .is(30, [2, 1, 1], &wire(power[2]))
                .horizon(34),
        );
    }

    let mut widths = Draft::new(
        "comparator_pulses",
        "diodes",
        "Comparator vs pulses",
        [4, 2, 7],
    )
    .doc(
        "A comparator looks again when its 2 tick delay is up: a pulse that is over by then \
             vanishes, where a repeater would have stretched it.",
    )
    .tags(&["comparator", "timing", "pulse"])
    .horizon(20);
    for (lane, ticks) in [1, 2, 4].into_iter().enumerate() {
        let z = 1 + 2 * lane as i32;
        widths = widths
            .row([1, 1, z], "comp:east lamp")
            .pulse(2, [0, 1, z], ticks);
    }
    plots.push(
        widths
            .wave([1, 1, 1], false, &[])
            .wave([1, 1, 5], false, &[4, 8]),
    );

    // Each source sits north of a comparator that outputs south into dust.
    let readers = |mut draft: Draft, sources: &[&str]| {
        for (i, source) in sources.iter().enumerate() {
            draft = draft.col([2 * i as i32, 1, 0], &format!("{source} comp:south dust"));
        }
        draft
    };
    let wire = |power: u8| format!("redstone_wire[power={power}]");
    // Sources arrive at tick 4, so no comparator starts out stale.
    let sources = [
        ("water_cauldron[level=1]", 1),
        ("composter[level=5]", 5),
        ("cake[bites=3]", 8),
        ("respawn_anchor[charges=2]", 7),
        ("beehive[honey_level=3]", 3),
        ("end_portal_frame[eye=true]", 15),
        ("waxed_copper_bulb[lit=true]", 15),
    ];
    let mut blocks = readers(
        Draft::new("comparator_reads_blocks", "diodes", "Reading block levels", [13, 2, 4]),
        &["."; 7],
    )
    .doc("Blocks that report a level straight from their state: cauldron, composter, cake, anchor, hive, frame, bulb.")
    .tags(&["comparator", "analog"])
    .horizon(20);
    for (i, (source, power)) in sources.into_iter().enumerate() {
        let x = 2 * i as i32;
        blocks = blocks
            .place(4, [x, 1, 0], source)
            .is(8, [x, 1, 2], &wire(power));
    }
    for (i, source, power) in [
        (0, "water_cauldron[level=3]", 3),
        (1, "composter[level=8]", 8),
        (2, "cake", 14),
    ] {
        blocks = blocks
            .place(12, [2 * i, 1, 0], source)
            .is(18, [2 * i, 1, 2], &wire(power));
    }
    plots.push(blocks);

    let mut boxes = readers(
        Draft::new(
            "comparator_reads_containers",
            "diodes",
            "Reading containers",
            [11, 2, 4],
        ),
        &[
            "chest",
            "barrel",
            "hopper:down",
            "dropper:up",
            "crafter",
            "furnace",
        ],
    )
    .doc(
        "Containers report 1 for a single item and up to 15 when full, scaled by slot count. A \
         crafter instead counts its filled slots.",
    )
    .tags(&["comparator", "containers"])
    .horizon(20);
    for (i, (one, full)) in [(1, 1), (1, 1), (1, 3), (1, 2), (1, 2), (1, 5)]
        .into_iter()
        .enumerate()
    {
        let x = 2 * i as i32;
        boxes = boxes
            .items([x, 1, 0], &[])
            .insert(2, [x, 1, 0], 0, "stone", 1)
            .insert(10, [x, 1, 0], 1, "stone", 64)
            .is(8, [x, 1, 2], &wire(one))
            .is(18, [x, 1, 2], &wire(full));
    }
    plots.push(boxes);

    plots.push(
        Draft::new("comparator_reads_lectern", "diodes", "Reading a lectern", [4, 2, 4])
            .doc(
                "A lectern reports how far through its book it is open: page 3 of 5 reads 8. The \
                 stone placed beside the comparator only makes it look.",
            )
            .tags(&["comparator", "containers"])
            .col([1, 1, 0], "lectern[has_book=true] comp:south dust")
            .nbt(
                [1, 1, 0],
                r#"{Page:2,Book:{id:"minecraft:writable_book",count:1,components:{"minecraft:writable_book_content":{pages:[{raw:"1"},{raw:"2"},{raw:"3"},{raw:"4"},{raw:"5"}]}}}}"#,
            )
            .place(4, [0, 1, 1], "stone")
            .is(8, [1, 1, 2], &wire(8))
            .horizon(12),
    );
    plots.push(
        Draft::new("comparator_reads_frame", "diodes", "Reading an item frame", [4, 2, 5])
            .doc(
                "Through a solid block a comparator reads the item frame behind it: its rotation \
                 plus one. The stone placed beside the comparator only makes it look.",
            )
            .tags(&["comparator", "entities"])
            .col([1, 1, 1], "stone comp:south dust[north=side,south=side]")
            .as_authored()
            .entity(
                [1.5, 1.5, 0.968_75],
                r#"{id:"minecraft:item_frame",Facing:2b,Item:{id:"minecraft:stone",count:1},ItemRotation:4b,ItemDropChance:1.0f,Fixed:1b,Invisible:0b,Rotation:[180.0f,0.0f],Motion:[0.0d,0.0d,0.0d]}"#,
            )
            .place(4, [0, 1, 2], "stone")
            .is(8, [1, 1, 3], &wire(5))
            .horizon(12),
    );
    plots.push(
        Draft::new(
            "comparator_through_block",
            "diodes",
            "Reading through a block",
            [6, 2, 3],
        )
        .doc(
            "A comparator reads a container through one solid block, unless that block carries \
                 a full 15 of its own.",
        )
        .tags(&["comparator", "containers"])
        .row([0, 1, 1], "barrel stone comp:east dust*2")
        .items([0, 1, 1], &[(0, "stone", 64), (1, "stone", 64)])
        .place(6, [1, 1, 0], "torch")
        .insert(12, [0, 1, 1], 2, "stone", 64)
        .is(4, [3, 1, 1], &wire(2))
        .horizon(20),
    );
    plots.push(
        Draft::new("comparator_fader", "diodes", "Comparator pulse fader", [6, 2, 6])
            .doc("A loop of dust around a comparator bleeds seven strength a lap, holding a pulse on for a while.")
            .tags(&["comparator", "analog", "loop"])
            .row([0, 1, 1], "lever dust comp:east dust lamp")
            .col([3, 1, 2], "dust*2")
            .row([1, 1, 3], "dust*2")
            .row([1, 1, 2], "dust")
            .click([0, 1, 1], &[2, 12])
            .is(6, [3, 1, 1], &wire(15))
            .is(13, [1, 1, 1], &wire(9))
            .is(30, [3, 1, 1], &wire(0))
            .horizon(36),
    );
    plots
}

fn torches() -> Vec<Draft> {
    let mut tower = Draft::new("torch_tower", "torches", "Torch tower", [3, 9, 3])
        .doc("Each torch inverts the one below 2 ticks later, so a change climbs at 2 ticks a stage.")
        .tags(&["torch", "timing"])
        .row([0, 1, 1], "wlever:west")
        .up([1, 1, 1], "stone torch stone torch[lit=false] stone torch lamp[lit=true]")
        .click([0, 1, 1], &[2, 20])
        .horizon(36);
    for (stage, y) in [(1, 2), (2, 4), (3, 6)] {
        tower = tower.wave([1, y, 1], stage % 2 == 1, &[2 + 2 * stage, 20 + 2 * stage]);
    }
    vec![
        Draft::new("torch_inverter", "torches", "Torch inverter", [6, 2, 3])
            .doc("A torch goes out 2 ticks after its block is powered and relights 2 ticks after it is not.")
            .tags(&["torch", "timing"])
            .row([0, 1, 1], "lever dust stone wtorch:east lamp[lit=true]")
            .click([0, 1, 1], &[2, 14])
            .wave([3, 1, 1], true, &[4, 16])
            .wave([4, 1, 1], true, &[8, 16])
            .horizon(22),
        tower,
        Draft::new("torch_burnout", "torches", "Torch burnout", [5, 2, 3])
            .doc(
                "Eight switch-offs inside 60 ticks burn a torch out: it stays dark while \
                 unpowered, and tries again 160 ticks later.",
            )
            .tags(&["torch", "timing"])
            .row([0, 1, 1], "wlever:west stone wtorch:east dust")
            .act(r#"{"tick":2,"use":[0,1,1],"every":3,"times":20}"#)
            .is(1, [2, 1, 1], "redstone_wall_torch[lit=true]")
            .is(80, [2, 1, 1], "redstone_wall_torch[lit=false]")
            .is(259, [2, 1, 1], "redstone_wall_torch[lit=true]")
            .horizon(260),
        Draft::new("torch_strong_up", "torches", "Torch powers upward", [5, 4, 3])
            .doc("A torch strongly powers the block above it, so dust beside that block lights; dust below does not climb.")
            .tags(&["torch", "power"])
            .row([0, 1, 1], "wlever:west stone")
            .up([1, 2, 1], "torch stone")
            .row([2, 1, 1], "stone")
            .row([2, 2, 1], "stone")
            .row([2, 3, 1], "dust")
            .click([0, 1, 1], &[2, 12])
            .is(2, [2, 3, 1], "redstone_wire[power=15]")
            .is(4, [2, 3, 1], "redstone_wire[power=0]")
            .is(14, [2, 3, 1], "redstone_wire[power=15]")
            .horizon(18),
    ]
}

fn observers() -> Vec<Draft> {
    vec![
        Draft::new("observer_edges", "observers", "Observer: both edges", [6, 2, 3])
            .doc("An observer pulses for 2 ticks, 2 ticks after either edge of what it watches.")
            .tags(&["observer", "pulse"])
            .row([0, 1, 1], "lever lamp obs:east dust")
            .click([0, 1, 1], &[4, 14])
            .wave([2, 1, 1], false, &[6, 8, 20, 22])
            .horizon(26),
        Draft::new("observer_dust", "observers", "Observer: dust strength", [6, 2, 5])
            .doc("Any change of strength counts, not just on and off: a second, nearer lever raises 13 to 15.")
            .tags(&["observer", "power"])
            .row([0, 1, 1], "lever dust*3 obs:east dust")
            .row([3, 1, 2], "lever")
            .click([0, 1, 1], &[4])
            .click([3, 1, 2], &[14, 24])
            .is(5, [3, 1, 1], "redstone_wire[power=13]")
            .is(15, [3, 1, 1], "redstone_wire[power=15]")
            .wave([4, 1, 1], false, &[6, 8, 16, 18, 26, 28])
            .horizon(32),
        Draft::new("observer_placed", "observers", "Observer: placement", [6, 2, 3])
            .doc("Whether placing an observer fires it, and whether removing what it watches does.")
            .tags(&["observer", "placement"])
            .row([1, 1, 1], "stone . lamp")
            .place(4, [2, 1, 1], "obs:east")
            .dig(14, [1, 1, 1])
            .wave([3, 1, 1], false, &[16, 22])
            .horizon(28),
        Draft::new("observer_clock", "observers", "Observer clock", [5, 2, 3])
            .doc("Two observers watching each other run forever. The second is placed and removed to gate the loop.")
            .tags(&["observer", "clock"])
            .row([1, 1, 1], "obs[facing=east]")
            .row([0, 1, 1], "dust")
            .place(4, [2, 1, 1], "obs[facing=west]")
            .dig(40, [2, 1, 1])
            .horizon(50),
        Draft::new("observer_diode", "observers", "Observer: diode state", [5, 3, 3])
            .doc(
                "Repeaters change state with flag 2, which tells clients and shapes but not \
                 neighbours. An observer still sees it.",
            )
            .tags(&["observer", "repeater"])
            .row([0, 1, 1], "lever rep:east:2")
            .up([1, 2, 1], "obs:up")
            .click([0, 1, 1], &[4, 18])
            .wave([1, 2, 1], false, &[10, 12, 24, 26])
            .horizon(30),
        Draft::new("observer_moved", "observers", "Observer: moved", [6, 4, 3])
            .doc("An observer carried by a piston pulses when it lands, in both directions.")
            .tags(&["observer", "piston"])
            .row([0, 1, 1], "lever sticky:east obs:up")
            .row([2, 2, 1], "lamp lamp")
            .click([0, 1, 1], &[4, 24])
            .horizon(44),
        Draft::new("observer_chain", "observers", "Observer chain", [8, 2, 3])
            .doc("Observers in a row hand a pulse on at 2 ticks each.")
            .tags(&["observer", "timing"])
            .row([0, 1, 1], "lever lamp obs:east*4")
            .click([0, 1, 1], &[4])
            .wave([2, 1, 1], false, &[6, 8])
            .wave([5, 1, 1], false, &[12, 14])
            .horizon(28),
    ]
}

fn pistons() -> Vec<Draft> {
    let mut spit = Draft::new(
        "piston_spit",
        "pistons",
        "Sticky piston: short pulses",
        [6, 2, 9],
    )
    .doc(
        "Retracting before the push has finished leaves the block behind. Lanes get pulses of \
             1, 2, 3 and 4 ticks.",
    )
    .tags(&["piston", "pulse", "timing"])
    .horizon(24);
    for ticks in 1..=4_u64 {
        let z = 2 * ticks as i32 - 1;
        spit = spit
            .row([1, 1, z], "sticky:east stone")
            .pulse(4, [0, 1, z], ticks);
    }
    spit = spit.is(22, [3, 1, 1], "stone").is(22, [2, 1, 7], "stone");

    let mut immovable = Draft::new("piston_immovable", "pistons", "Immovable blocks", [7, 2, 9])
        .doc("Nothing moves obsidian, a block entity, an extended piston or bedrock.")
        .tags(&["piston"])
        .row([0, 1, 0], "lever")
        .col([0, 1, 1], "dust*7")
        .click([0, 1, 0], &[4, 16])
        .horizon(26);
    for (lane, block) in [
        "obsidian",
        "barrel",
        "piston[facing=up,extended=true]",
        "bedrock",
    ]
    .iter()
    .enumerate()
    {
        let z = 1 + 2 * lane as i32;
        immovable = immovable.row([1, 1, z], &format!("dust piston:east {block}"));
        immovable = immovable
            .is(10, [1, 1, z], "redstone_wire[east=side,west=side]")
            .wave([2, 1, z], false, &[]);
    }

    let mut breaks = Draft::new("piston_breaks", "pistons", "Blocks that pop off", [7, 2, 9])
        .doc("Dust, torches, cobwebs and flower pots break instead of moving, so the piston always extends.")
        .tags(&["piston"])
        .row([0, 1, 0], "lever")
        .col([0, 1, 1], "dust*7")
        .click([0, 1, 0], &[4])
        .horizon(16);
    for (lane, block) in ["dust", "torch", "cobweb", "flower_pot"].iter().enumerate() {
        let z = 1 + 2 * lane as i32;
        breaks = breaks
            .row([1, 1, z], &format!("dust piston:east {block}"))
            .is(12, [2, 1, z], "piston[extended=true]")
            .is(12, [3, 1, z], "piston_head");
    }

    vec![
        Draft::new("piston_timing", "pistons", "Extend and retract", [7, 2, 5])
            .doc("A piston starts the tick it is powered and lands 2 ticks later. Only the sticky one brings its block back.")
            .tags(&["piston", "timing"])
            .col([0, 1, 1], "dust*3")
            .row([0, 1, 0], "lever")
            .row([1, 1, 1], "dust piston:east stone")
            .row([1, 1, 3], "dust sticky:east stone")
            .click([0, 1, 0], &[4, 16])
            .wave([2, 1, 1], false, &[5])
            .wave([2, 1, 3], false, &[5])
            .is(16, [2, 1, 3], "sticky_piston[extended=true]")
            .is(22, [2, 1, 3], "sticky_piston[extended=false]")
            .is(10, [4, 1, 1], "stone")
            .is(10, [4, 1, 3], "stone")
            .is(22, [4, 1, 1], "stone")
            .is(22, [3, 1, 3], "stone")
            .horizon(24),
        spit,
        Draft::new("piston_bud", "pistons", "Quasi-connectivity", [5, 4, 3])
            .doc(
                "A piston also counts power at the cell above it, but nothing tells it to look: it \
                 moves only when some other block updates it.",
            )
            .tags(&["piston", "quasi-connectivity", "update-order"])
            .row([1, 1, 1], "piston:east")
            .place(4, [1, 3, 1], "rs")
            .place(10, [0, 1, 1], "stone")
            .dig(18, [1, 3, 1])
            .dig(26, [0, 1, 1])
            .wave([1, 1, 1], false, &[11])
            .is(26, [1, 1, 1], "piston[extended=true]")
            .is(30, [1, 1, 1], "piston[extended=false]")
            .horizon(32),
        Draft::new("piston_push_limit", "pistons", "Push limit 12", [9, 16, 3])
            .doc("Twelve blocks move, thirteen do not.")
            .tags(&["piston"])
            .row([2, 1, 1], "piston:up dust lever dust piston:up")
            .up([2, 2, 1], "stone*12")
            .up([6, 2, 1], "stone*13")
            .click([4, 1, 1], &[4, 16])
            .wave([2, 1, 1], false, &[5])
            .is(22, [2, 1, 1], "piston[extended=false]")
            .wave([6, 1, 1], false, &[])
            .is(10, [2, 14, 1], "stone")
            .horizon(24),
        Draft::new("piston_slime", "pistons", "Slime drags neighbours", [7, 5, 5])
            .doc("A slime block takes the blocks touching it along, out and back; glazed terracotta stays put.")
            .tags(&["piston", "slime"])
            .up([1, 1, 2], "stone")
            .row([0, 2, 2], "lever[face=wall,facing=west] sticky:east slime_block")
            .row([1, 1, 2], "stone")
            .row([2, 3, 2], "stone")
            .row([2, 2, 1], "oak_planks")
            .row([2, 2, 3], "red_glazed_terracotta")
            .click([0, 2, 2], &[4, 16])
            .is(10, [3, 2, 2], "slime_block")
            .is(10, [3, 3, 2], "stone")
            .is(10, [3, 2, 1], "oak_planks")
            .is(10, [2, 2, 3], "red_glazed_terracotta")
            .is(24, [2, 3, 2], "stone")
            .horizon(26),
        Draft::new("piston_slime_honey", "pistons", "Slime ignores honey", [7, 4, 5])
            .doc("Slime and honey each drag ordinary blocks but slide past one another.")
            .tags(&["piston", "slime", "honey"])
            .row([0, 2, 2], "lever[face=wall,facing=west] sticky:east slime_block")
            .row([2, 2, 1], "honey_block")
            .row([2, 2, 3], "stone")
            .click([0, 2, 2], &[4, 16])
            .is(10, [3, 2, 2], "slime_block")
            .is(10, [2, 2, 1], "honey_block")
            .is(10, [3, 2, 3], "stone")
            .is(24, [2, 2, 3], "stone")
            .horizon(26),
        immovable,
        breaks,
        Draft::new("piston_carries_power", "pistons", "Moving redstone block", [7, 2, 3])
            .doc("A redstone block powers nothing while it moves and everything around it once it lands.")
            .tags(&["piston", "power"])
            .row([0, 1, 1], "lever sticky:east rs . dust lamp")
            .click([0, 1, 1], &[4, 16])
            .wave([5, 1, 1], false, &[7, 21])
            .horizon(28),
    ]
}

fn containers() -> Vec<Draft> {
    let chain = |id: &str, name: &str, row: &str, first: i32, last: i32| {
        Draft::new(id, "containers", name, [6, 2, 3])
            .doc(
                "Hoppers move one item every 8 ticks. Whether the second passes an item on in the \
                 tick it arrives depends on which hopper ticks first.",
            )
            .tags(&["hopper", "update-order"])
            .row([1, 1, 1], row)
            .items([last, 1, 1], &[])
            .insert(4, [first, 1, 1], 0, "stone", 4)
            .check(&format!(
                r#"{{"tick":79,"expect":"items","region":[[{last},1,1],[{last},1,1]],"items":{{"minecraft:stone":4}}}}"#
            ))
            .horizon(80)
    };
    let mut etho = Draft::new(
        "etho_hopper_clock",
        "containers",
        "Etho hopper clock",
        [9, 2, 4],
    )
    .doc(
        "Two hoppers pass a few items back and forth; when one runs dry the pistons swing the \
             redstone block over and the flow reverses.",
    )
    .tags(&["hopper", "clock", "piston", "comparator"])
    .row(
        [1, 1, 1],
        "stone comp:west hopper:east hopper:west comp:east stone",
    )
    .row([1, 1, 2], "dust sticky:east . rs sticky:west dust")
    .insert(4, [3, 1, 1], 0, "stone", 3)
    .horizon(160);
    etho = etho.items([3, 1, 1], &[]).items([4, 1, 1], &[]);
    vec![
        chain("hopper_chain_east", "Hopper chain, east", "hopper:east hopper:east barrel", 1, 3),
        chain("hopper_chain_west", "Hopper chain, west", "barrel hopper:west hopper:west", 3, 1),
        Draft::new("hopper_lock", "containers", "Hopper locking", [5, 4, 3])
            .doc("Any redstone signal disables a hopper. It resumes where it left off.")
            .tags(&["hopper", "locking"])
            .up([2, 1, 1], "barrel hopper:down barrel")
            .row([3, 2, 1], "rs")
            .items([2, 3, 1], &[(0, "stone", 8)])
            .items([2, 1, 1], &[])
            .dig(4, [3, 2, 1])
            .place(30, [3, 2, 1], "rs")
            .dig(50, [3, 2, 1])
            .is(3, [2, 2, 1], "hopper[enabled=false]")
            .is(5, [2, 2, 1], "hopper[enabled=true]")
            .is(31, [2, 2, 1], "hopper[enabled=false]")
            .horizon(80),
        Draft::new("hopper_pickup", "containers", "Hopper picks up items", [4, 3, 3])
            .doc("A hopper takes a whole dropped stack from the space above it at once.")
            .tags(&["hopper", "entities"])
            .up([1, 1, 1], "hopper:down")
            .items([1, 1, 1], &[])
            .act(r#"{"tick":4,"drop":{"at":[1.5,2.0,1.5],"id":"stone","count":5}}"#)
            .check(r#"{"tick":19,"expect":"items","region":[[1,1,1],[1,1,1]],"items":{"minecraft:stone":5}}"#)
            .horizon(20),
        Draft::new("dropper_barrel", "containers", "Dropper into barrel", [5, 2, 3])
            .doc("A dropper moves one item 4 ticks after each rising edge, and ignores edges while it waits.")
            .tags(&["dropper", "timing"])
            .row([0, 1, 1], "lever dropper:east barrel")
            .items([1, 1, 1], &[(0, "stone", 8)])
            .items([2, 1, 1], &[])
            .click([0, 1, 1], &[4, 12, 20, 22, 24, 26])
            .check(r#"{"tick":7,"expect":"items","region":[[2,1,1],[2,1,1]],"items":{}}"#)
            .check(r#"{"tick":8,"expect":"items","region":[[2,1,1],[2,1,1]],"items":{"minecraft:stone":1}}"#)
            .horizon(36),
        Draft::new("dispenser_water", "containers", "Dispenser: water bucket", [5, 3, 5])
            .doc("A dispenser pours its bucket out and, on the next pulse, scoops the source back up.")
            .tags(&["dispenser", "fluids"])
            .row([1, 1, 1], "stone*3")
            .col([3, 1, 2], "stone*2")
            .row([1, 1, 3], "stone*2")
            .row([0, 1, 2], "lever dispenser:east")
            .items([1, 1, 2], &[(4, "water_bucket", 1)])
            .click([0, 1, 2], &[4, 10, 20])
            .is(8, [2, 1, 2], "water[level=0]")
            .is(24, [2, 1, 2], "air")
            .horizon(30),
        Draft::new("crafter_compact", "containers", "Crafter: nine to one", [6, 2, 3])
            .doc("A crafter runs one recipe 4 ticks after a rising edge and pushes the result into the container ahead.")
            .tags(&["crafter", "timing"])
            .row([0, 1, 1], "lever crafter[orientation=east_up] barrel")
            .items([1, 1, 1], &std::array::from_fn::<_, 9, _>(|slot| (slot as u8, "redstone", 2)))
            .items([2, 1, 1], &[])
            .click([0, 1, 1], &[4, 20, 30, 40, 50])
            .check(r#"{"tick":14,"expect":"items","region":[[2,1,1],[2,1,1]],"items":{"minecraft:redstone_block":1}}"#)
            .check(r#"{"tick":58,"expect":"items","region":[[2,1,1],[2,1,1]],"items":{"minecraft:redstone_block":2}}"#)
            .horizon(60),
        Draft::new("crafter_planks", "containers", "Crafter: logs to planks", [6, 2, 3])
            .doc("The same crafter with an everyday recipe: one log in, four planks out, twice.")
            .tags(&["crafter"])
            .row([0, 1, 1], "lever crafter[orientation=east_up] barrel")
            .items([1, 1, 1], &[(0, "oak_log", 2)])
            .items([2, 1, 1], &[])
            .click([0, 1, 1], &[4, 12, 20])
            .check(r#"{"tick":10,"expect":"items","region":[[2,1,1],[2,1,1]],"items":{"minecraft:oak_planks":4}}"#)
            .check(r#"{"tick":28,"expect":"items","region":[[2,1,1],[2,1,1]],"items":{"minecraft:oak_planks":8}}"#)
            .horizon(30),
        etho,
    ]
}

fn misc() -> Vec<Draft> {
    let powder = |id: &str, block: &str, name: &str| {
        Draft::new(id, "misc", name, [4, 7, 3])
            .doc("Loses its support, waits 2 ticks, falls as an entity and becomes a block again where it lands.")
            .tags(&["falling", "entities"])
            .up([1, 1, 1], &format!(". . . stone {block}"))
            .dig(4, [1, 4, 1])
            .is(3, [1, 5, 1], block)
            .is(30, [1, 5, 1], "air")
            .is(30, [1, 1, 1], block)
            .horizon(32)
    };
    let channel = |id: &str, fluid: &str, name: &str, doc: &str, horizon: u64| {
        Draft::new(id, "misc", name, [11, 3, 3])
            .doc(doc)
            .tags(&["fluids"])
            .row([0, 1, 0], "stone*11")
            .row([0, 1, 2], "stone*11")
            .row([0, 1, 1], &format!("stone {fluid} stone"))
            .row([10, 1, 1], "stone")
            .dig(4, [2, 1, 1])
            .horizon(horizon)
    };
    vec![
        Draft::new("lamp_off_delay", "misc", "Lamp off delay", [4, 2, 3])
            .doc("A lamp lights at once and goes out 4 ticks after losing power; repowering inside that window keeps it lit.")
            .tags(&["lamp", "timing"])
            .row([0, 1, 1], "lever lamp")
            .click([0, 1, 1], &[4, 10, 12, 20])
            .wave([1, 1, 1], false, &[5, 24])
            .horizon(28),
        Draft::new("buttons", "misc", "Stone and wood buttons", [5, 2, 5])
            .doc("A stone button stays in for 20 ticks and a wooden one for 30.")
            .tags(&["button", "timing"])
            .row([1, 1, 1], "stone_button[face=floor] dust lamp")
            .row([1, 1, 3], "oak_button[face=floor] dust lamp")
            .click([1, 1, 1], &[4])
            .click([1, 1, 3], &[4])
            .wave([1, 1, 1], false, &[5, 24])
            .wave([1, 1, 3], false, &[5, 34])
            .horizon(42),
        Draft::new("plates_step", "misc", "Plates: stepped on", [7, 3, 5])
            .doc("A body on a stone or wooden plate presses it at once and holds it down.")
            .tags(&["pressure-plate", "entities"])
            .row([1, 1, 1], "stone_pressure_plate dust lamp")
            .row([1, 1, 3], "oak_pressure_plate dust lamp")
            .act(r#"{"tick":4,"stand":[1,1,1]}"#)
            .act(r#"{"tick":4,"stand":[1,1,3]}"#)
            .is(10, [1, 1, 1], "stone_pressure_plate[powered=true]")
            .is(10, [1, 1, 3], "oak_pressure_plate[powered=true]")
            .horizon(50),
        Draft::new("plates_items", "misc", "Plates: items", [7, 3, 7])
            .doc("Items hold down wooden and weighted plates and not stone ones. A light plate counts stacks, not items.")
            .tags(&["pressure-plate", "entities"])
            .row([1, 1, 1], "stone_pressure_plate dust")
            .row([1, 1, 3], "oak_pressure_plate dust")
            .row([1, 1, 5], "light_weighted_pressure_plate dust")
            .act(r#"{"tick":4,"drop":{"at":[1.5,1.0,1.5],"id":"stone","count":3}}"#)
            .act(r#"{"tick":4,"drop":{"at":[1.5,1.0,3.5],"id":"stone","count":3}}"#)
            .act(r#"{"tick":4,"drop":{"at":[1.5,1.0,5.5],"id":"stone","count":3}}"#)
            .is(10, [1, 1, 1], "stone_pressure_plate[powered=false]")
            .is(10, [1, 1, 3], "oak_pressure_plate[powered=true]")
            .is(10, [1, 1, 5], "light_weighted_pressure_plate[power=1]")
            .horizon(40),
        Draft::new("target_block", "misc", "Target redirects dust", [5, 2, 4])
            .doc("Dust turns to face a target block beside it, and so powers it, where it would run past plain stone.")
            .tags(&["power", "target"])
            .row([0, 1, 1], "lever dust*3")
            .row([2, 1, 2], "target")
            .row([2, 1, 3], "lamp")
            .click([0, 1, 1], &[4, 12])
            .place(18, [2, 1, 2], "stone")
            .click([0, 1, 1], &[24])
            .wave([2, 1, 3], false, &[5, 16])
            .is(30, [2, 1, 3], "redstone_lamp[lit=false]")
            .horizon(32),
        Draft::new("note_block", "misc", "Note block", [5, 3, 3])
            .doc("A click raises the pitch one step; redstone sets powered and leaves the pitch alone.")
            .tags(&["note-block", "manual"])
            .row([0, 1, 1], "lever note_block obs:east dust")
            .click([1, 1, 1], &[4, 10])
            .click([0, 1, 1], &[16, 24])
            .is(5, [1, 1, 1], "note_block[note=1]")
            .is(11, [1, 1, 1], "note_block[note=2]")
            .is(17, [1, 1, 1], "note_block[note=2,powered=true]")
            .horizon(30),
        Draft::new("openables", "misc", "Doors, trapdoors, gates", [9, 3, 5])
            .doc("Doors, trapdoors and gates open the tick they are powered, and both halves of a door move together.")
            .tags(&["door"])
            .row([0, 1, 3], "lever dust*7")
            .row([1, 1, 2], "dust . dust . dust . dust")
            .row([1, 1, 1], "iron_door[half=lower]")
            .row([1, 2, 1], "iron_door[half=upper]")
            .row([3, 1, 1], "iron_trapdoor")
            .row([5, 1, 1], "oak_fence_gate[facing=south]")
            .row([7, 1, 1], "oak_trapdoor[half=top]")
            .click([0, 1, 3], &[4, 12])
            .click([5, 1, 1], &[20])
            .is(4, [1, 1, 1], "iron_door[open=false]")
            .is(5, [1, 1, 1], "iron_door[open=true]")
            .is(5, [1, 2, 1], "iron_door[open=true]")
            .is(5, [3, 1, 1], "iron_trapdoor[open=true]")
            .is(5, [5, 1, 1], "oak_fence_gate[open=true]")
            .is(5, [7, 1, 1], "oak_trapdoor[open=true]")
            .is(13, [1, 1, 1], "iron_door[open=false]")
            .is(13, [5, 1, 1], "oak_fence_gate[open=false]")
            .is(21, [5, 1, 1], "oak_fence_gate[open=true,powered=false]")
            .horizon(26),
        Draft::new("copper_bulb", "misc", "Copper bulb flip-flop", [6, 2, 3])
            .doc("A bulb toggles on each rising edge and a comparator reads it as 15 or nothing.")
            .tags(&["copper-bulb", "comparator"])
            .row([0, 1, 1], "lever waxed_copper_bulb comp:east dust")
            .click([0, 1, 1], &[4, 8, 14, 18])
            .wave([1, 1, 1], false, &[5, 15])
            .wave([2, 1, 1], false, &[6, 16])
            .horizon(24),
        Draft::new("powered_rails", "misc", "Powered rail reach", [13, 2, 3])
            .doc("Power runs 8 rails beyond the one it is applied to.")
            .tags(&["rail"])
            .row([0, 1, 1], "lever powered_rail[shape=east_west]*11")
            .click([0, 1, 1], &[4, 12])
            .is(5, [1, 1, 1], "powered_rail[powered=true]")
            .is(5, [9, 1, 1], "powered_rail[powered=true]")
            .is(5, [10, 1, 1], "powered_rail[powered=false]")
            .is(13, [9, 1, 1], "powered_rail[powered=false]")
            .horizon(18),
        Draft::new("scaffolding_collapse", "misc", "Scaffolding collapse", [6, 4, 3])
            .doc("Scaffolding tracks its distance to support. Knock the post out and the arm comes down a step at a time.")
            .tags(&["falling"])
            .up([1, 1, 1], "scaffolding[distance=0] scaffolding[distance=0]")
            .row([2, 2, 1], "scaffolding[distance=1,bottom=true] scaffolding[distance=2,bottom=true]")
            .dig(4, [1, 1, 1])
            .option("#watch=[\"blocks\"]")
            .horizon(40),
        powder("sand_fall", "sand", "Falling sand"),
        powder("gravel_fall", "gravel", "Falling gravel"),
        powder("powder_fall", "white_concrete_powder", "Falling powder"),
        Draft::new("sand_pushed", "misc", "Sand pushed off a ledge", [7, 4, 3])
            .doc("A piston pushes sand over an edge. It has to land as a block before it can notice there is nothing under it.")
            .tags(&["falling", "piston"])
            .row([1, 1, 1], "stone stone")
            .row([0, 2, 1], "lever[face=wall,facing=west] piston:east sand")
            .click([0, 2, 1], &[4])
            .is(30, [3, 1, 1], "sand")
            .horizon(32),
        channel(
            "water_flow",
            "water[level=0]",
            "Water flow",
            "Water spreads one block every 5 ticks, seven blocks from its source.",
            60,
        )
        .is(4, [3, 1, 1], "air")
        .is(58, [8, 1, 1], "water[level=7]")
        .is(58, [9, 1, 1], "air"),
        channel(
            "lava_flow",
            "lava[level=0]",
            "Lava flow",
            "Overworld lava spreads every 30 ticks and loses two levels a block, so it reaches three.",
            140,
        )
        .as_authored()
        .is(138, [4, 1, 1], "lava[level=6]")
        .is(138, [5, 1, 1], "air"),
        Draft::new("water_breaks_dust", "misc", "Water washes dust away", [8, 3, 3])
            .doc("Flowing water pops the dust in its path, and the lamp beyond loses its signal.")
            .tags(&["fluids", "power"])
            .row([0, 1, 0], "stone*4 lamp stone*3")
            .row([0, 1, 2], "stone*4 lever stone*3")
            .row([0, 1, 1], "stone water[level=0] stone . dust stone")
            .click([4, 1, 2], &[2])
            .dig(8, [2, 1, 1])
            .is(3, [4, 1, 0], "redstone_lamp[lit=true]")
            .is(50, [4, 1, 1], "water")
            .is(50, [4, 1, 0], "redstone_lamp[lit=false]")
            .horizon(52),
    ]
}

fn composites() -> Vec<Draft> {
    // The repo's own full-adder cell (`full_adder.txt`), twice over: carry
    // ripples from the right-hand cell into the left.
    let floor = [
        ".....c....",
        ".....c....",
        "..ccccc...",
        ".ccccccc..",
        "cc..cccccc",
        ".c..c.....",
        ".ccccc....",
        ".cccccc...",
        "...cccc...",
        "...c..c...",
    ];
    let logic = [
        ".....O....",
        ".....^....",
        "..dC<dC...",
        ".CL<d^^d..",
        "Cd..dddd<d",
        ".C..^.....",
        ".^d<dC....",
        ".C<d^^d...",
        "...dddd...",
        "...I..I...",
    ];
    let mut adder = Draft::new("adder_2bit", "composites", "2-bit adder", [20, 2, 10])
        .doc("Two full adders built from subtracting comparators. Typed ports drive a and b and read their 3-bit sum.")
        .tags(&["comparator", "analog", "typed-io"])
        .chest_x(17)
        .port("a", true, "unsigned:2", &[[3, 1, 9], [13, 1, 9]])
        .port("b", true, "unsigned:2", &[[6, 1, 9], [16, 1, 9]])
        .port("sum", false, "unsigned:3", &[[5, 1, 0], [15, 1, 0], [0, 1, 4]])
        .horizon(300);
    for cell in 0..2 {
        for (z, (below, above)) in floor.iter().zip(logic).enumerate() {
            for (x, (base, part)) in below.chars().zip(above.chars()).enumerate() {
                let at = [10 * cell + x as i32, 1, z as i32];
                let word = match part {
                    'd' => "dust",
                    'C' if (x, z) == (0, 4) && cell == 0 => "lamp",
                    'C' if (x, z) == (0, 4) => "dust",
                    'C' => "gray_concrete",
                    'O' => "lamp",
                    'I' => "lever",
                    '<' => "rep:west",
                    '^' if matches!((x, z), (5, 1) | (4, 5)) => "rep:north",
                    '^' => "comp:north:sub",
                    'L' => "comp:west:sub",
                    _ => ".",
                };
                adder = adder.row(at, word);
                if base == 'c' {
                    adder = adder.row([at[0], 0, at[2]], "gray_concrete");
                }
            }
        }
    }
    for (step, (a, b)) in [(1, 1), (3, 1), (2, 3), (3, 3), (0, 2), (0, 0)]
        .into_iter()
        .enumerate()
    {
        let tick = 4 + 48 * step;
        adder = adder
            .act(&format!(r#"{{"tick":{tick},"set":{{"a":{a},"b":{b}}}}}"#))
            .check(&format!(
                r#"{{"tick":{},"expect":"io","io":{{"sum":{}}}}}"#,
                tick + 46,
                a + b
            ));
    }

    vec![
        Draft::new("piston_flip_flop", "composites", "Piston T flip-flop", [7, 2, 3])
            .doc(
                "An observer turns each lever flick into a short pulse, and the sticky piston \
                 alternately drops and collects the redstone block.",
            )
            .tags(&["piston", "observer", "memory"])
            .row([0, 1, 1], "lever obs:east sticky:east rs . lamp")
            .click([0, 1, 1], &[4, 24, 44, 64])
            .horizon(84),
        Draft::new("rs_nor_latch", "composites", "RS NOR latch", [5, 2, 5])
            .doc("Two torches hold each other off. A flick of either lever sets which one, and it stays set.")
            .tags(&["torch", "memory"])
            .row([0, 1, 1], "wlever:west stone wtorch:east dust")
            .row([3, 1, 2], "dust")
            .row([1, 1, 2], "dust")
            .row([1, 1, 3], "dust redstone_wall_torch[facing=west,lit=false] stone wlever:east")
            .click([0, 1, 1], &[4, 10])
            .click([4, 1, 3], &[24, 30])
            .wave([2, 1, 1], true, &[6, 28])
            .wave([2, 1, 3], false, &[8, 26])
            .horizon(44),
        Draft::new("rising_edge", "composites", "Rising-edge monostable", [6, 2, 5])
            .doc("A subtracting comparator sees the signal directly and, 4 ticks later, against itself: one pulse per rising edge.")
            .tags(&["comparator", "repeater", "pulse"])
            .row([0, 1, 1], "lever dust*2 comp:east:sub lamp")
            .col([1, 1, 2], "dust*2")
            .row([2, 1, 3], "rep:east:2 dust")
            .row([3, 1, 2], "dust")
            .click([0, 1, 1], &[4, 24])
            .wave([3, 1, 1], false, &[6, 10])
            .horizon(40),
        adder,
        Draft::new("piston_door_2x2", "composites", "2x2 piston door", [10, 4, 5])
            .doc("Four sticky pistons close a doorway two wide and two high, both sides from one lever.")
            .tags(&["piston"])
            .row([0, 1, 1], "stone sticky:east oak_planks . . oak_planks sticky:west stone")
            .row([0, 2, 1], "dust sticky:east oak_planks . . oak_planks sticky:west dust")
            .row([0, 1, 2], "rep:north . . . . . . rep:north")
            .row([0, 1, 3], "dust*8")
            .row([3, 1, 4], "lever")
            .click([3, 1, 4], &[4, 20])
            .is(4, [3, 1, 1], "air")
            .is(12, [3, 1, 1], "oak_planks")
            .is(12, [4, 1, 1], "oak_planks")
            .is(12, [3, 2, 1], "oak_planks")
            .is(12, [4, 2, 1], "oak_planks")
            .is(30, [3, 1, 1], "air")
            .is(30, [4, 2, 1], "air")
            .horizon(34),
    ]
}
