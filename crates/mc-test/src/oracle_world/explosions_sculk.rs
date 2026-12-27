//! Explosions (TNT & TNT minecart), sculk vibration sensing, and
//! wall/scaffolding/torch oracle plots for Vanilla Minecraft 26.2 parity.
//!
//! Every explosion plot uses full obsidian blast enclosures + point-blank glass
//! markers (or water-absorbed blasts) so Vanilla's per-ray RNG rolls never cause
//! flaky block survival. Every sculk plot sits inside a full `white_wool`
//! sound-isolation box with `.as_authored()` so neighbouring plots never leak
//! vibrations.

use super::generate::Draft;

fn wire(power: u8) -> String {
    format!("redstone_wire[power={power}]")
}

/// Build a full `white_wool` sound-isolation enclosure (4 walls + roof) around
/// `[0..w, 1..h, 0..d]` so vibrations neither enter nor escape the plot.
fn wool_box(
    id: &str,
    category: &'static str,
    name: &str,
    size: [i32; 3],
    doc: &str,
) -> Draft {
    let [w, h, d] = size;
    let mut plot = Draft::new(id, category, name, size)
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
}

/// Fill the entire `y = 0` floor with obsidian so TNT blasts never randomly
/// crater the default `smooth_stone` plot floor.
fn obsidian_floor(mut plot: Draft, size: [i32; 3]) -> Draft {
    let [w, _, d] = size;
    for z in 0..d {
        plot = plot.row([0, 0, z], &format!("obsidian*{w}"));
    }
    plot
}

/// All 22 explosion, sculk, wall, scaffolding, and torch oracle plots.
pub fn all() -> Vec<Draft> {
    vec![
        // Category: "explosions" (1..=6)
        tnt_fuse_and_obsidian_shield(),
        tnt_water_absorbs_blast(),
        tnt_fall_into_pit(),
        tnt_ignites_sculk_freq15(),
        tnt_minecart_activator_rail(),
        tnt_water_flow_push(),
        // Category: "sculk" (7..=14)
        sculk_piston_extend_retract_freq(),
        sculk_door_trapdoor_gate_freq(),
        sculk_noteblock_freq6(),
        sculk_distance_delay_and_power(),
        sculk_cooldown_deaf_window(),
        sculk_waterlogged_sensor(),
        sculk_wool_piston_occlusion(),
        sculk_button_press_and_release(),
        // Categories: "observers", "misc", "torches" (15..=22)
        wall_pillar_instant_wire(),
        wall_side_connect_observer(),
        scaffolding_distance_signal(),
        torch_wall_vs_floor_power(),
        torch_and_gate(),
        torch_xor_gate(),
        torch_vertical_tower_up_down(),
        torch_rs_nor_latch_dual(),
        // Seeded RNG parity plots (bit-for-bit LegacyRandomSource / JavaRandom)
        rng_seeded_dropper_slots(),
        rng_seeded_dispenser_item_vel(),
    ]
}

// ---------------------------------------------------------------------------
// Category: "explosions" (1..=6)
// ---------------------------------------------------------------------------

/// Plot 1: Lever ignites TNT inside an enclosed obsidian bay; a point-blank
/// glass marker 1 block away is blasted to air at fuse end (80 gt), while the
/// obsidian shield and stone + lamp behind it remain intact.
fn tnt_fuse_and_obsidian_shield() -> Draft {
    let size = [9, 4, 5];
    let mut plot = obsidian_floor(
        Draft::new(
            "tnt_fuse_and_obsidian_shield",
            "explosions",
            "TNT fuse & obsidian shield",
            size,
        )
        .doc(
            "A wall lever strongly powers an obsidian shield wall to ignite TNT inside an \
             enclosed obsidian bay. After its 80-tick fuse expires, the point-blank glass marker \
             inside the bay is destroyed while the obsidian shield and the stone and lamp behind \
             it survive intact.",
        )
        .tags(&["tnt", "explosion", "obsidian"])
        .watch_fields(&["blocks", "signals"]),
        size,
    );

    // Full obsidian blast vault over x = 2..=6, y = 1..=3, z = 0..=4.
    for z in 0..5 {
        plot = plot.row([2, 3, z], "obsidian*5");
    }
    for y in 1..=2 {
        plot = plot
            .row([2, y, 0], "obsidian*5")
            .row([2, y, 4], "obsidian*5")
            .col([2, y, 0], "obsidian*5")
            .col([6, y, 0], "obsidian*5");
    }
    // Tight inner U-bay confining the primed TNT at [3, 1, 2] next to glass at [4, 1, 2].
    plot.row([3, 1, 1], "obsidian*3")
        .row([3, 1, 3], "obsidian*3")
        .row([3, 1, 2], "tnt glass obsidian")
        // External ignition lever on west face of [2, 1, 2] obsidian.
        .row([1, 1, 2], "wlever:west")
        // Protected markers outside east obsidian shield wall.
        .row([7, 1, 2], "stone")
        .row([7, 2, 2], "lamp")
        .click([1, 1, 2], &[4])
        .is(5, [3, 1, 2], "air")
        .is(80, [4, 1, 2], "glass")
        .is(90, [4, 1, 2], "air")
        .is(90, [5, 1, 2], "obsidian")
        .is(90, [7, 1, 2], "stone")
        .is(90, [7, 2, 2], "redstone_lamp[lit=false]")
        .horizon(100)
}

/// Plot 2: TNT drops into a water-filled trough and detonates underwater,
/// destroying zero adjacent glass/stone blocks while the TNT itself vanishes.
fn tnt_water_absorbs_blast() -> Draft {
    let size = [7, 4, 5];
    obsidian_floor(
        Draft::new(
            "tnt_water_absorbs_blast",
            "explosions",
            "Water absorbs TNT blast",
            size,
        )
        .doc(
            "Ignited TNT falls 1 block into a sealed water source trough. Water's 100.0 blast \
             resistance absorbs every explosion ray at detonation (80 gt), leaving every adjacent \
             glass and stone block completely untouched.",
        )
        .tags(&["tnt", "explosion", "fluids"])
        .watch_fields(&["blocks", "signals"]),
        size,
    )
    // Sealed 1x1 water trough at [3, 1, 2] framed by glass/stone/obsidian.
    .row([2, 1, 2], "obsidian water[level=0] glass")
    .row([3, 1, 1], "glass")
    .row([3, 1, 3], "stone")
    // Upper ring confining the TNT block at [3, 2, 2] directly above the water.
    .row([1, 2, 2], "wlever:west obsidian tnt glass")
    .row([3, 2, 1], "glass")
    .row([3, 2, 3], "stone")
    .click([1, 2, 2], &[4])
    .is(5, [3, 2, 2], "air")
    .is(95, [3, 1, 2], "water[level=0]")
    .is(95, [4, 1, 2], "glass")
    .is(95, [3, 1, 1], "glass")
    .is(95, [3, 1, 3], "stone")
    .is(95, [4, 2, 2], "glass")
    .horizon(100)
}

/// Plot 3: Ignited TNT falls down a vertical obsidian shaft and blasts the
/// bottom glass marker while the top glass marker stays completely intact.
fn tnt_fall_into_pit() -> Draft {
    let size = [7, 11, 5];
    let mut plot = obsidian_floor(
        Draft::new(
            "tnt_fall_into_pit",
            "explosions",
            "Primed TNT falls into pit",
            size,
        )
        .doc(
            "Lever ignites TNT at the top of a vertical 1x1 obsidian shaft. The primed TNT falls \
             onto the obsidian floor before its 80-tick fuse ends, destroying the glass marker \
             at the bottom while leaving the glass marker at the top intact.",
        )
        .tags(&["tnt", "explosion", "falling"])
        .watch_fields(&["blocks", "signals"]),
        size,
    );

    // 1x1 vertical obsidian shaft centred at (3, y, 2) from y = 1..=10.
    for y in 1..=10 {
        plot = plot
            .row([2, y, 2], "obsidian")
            .row([3, y, 1], "obsidian")
            .row([3, y, 3], "obsidian");
        if y >= 2 && y != 9 {
            plot = plot.row([4, y, 2], "obsidian");
        }
    }
    // Backstop behind the bottom glass marker at [4, 1, 2] so zero rays leak out.
    plot.row([4, 1, 1], "obsidian")
        .row([4, 1, 3], "obsidian")
        .row([5, 1, 2], "obsidian")
        .row([4, 1, 2], "glass")
        // Top ignition assembly at y = 9 (beyond max blast reach from y = 1).
        .row([1, 9, 2], "wlever:west")
        .row([3, 9, 2], "tnt glass")
        .click([1, 9, 2], &[4])
        .is(5, [3, 9, 2], "air")
        .is(95, [4, 1, 2], "air")
        .is(95, [4, 9, 2], "glass")
        .is(95, [3, 0, 2], "obsidian")
        .horizon(100)
}

/// Plot 4: Wool-boxed plot where underwater TNT detonates with zero block
/// destruction, and both a plain sculk sensor (+ comparator reading 15) and a
/// calibrated sculk sensor tuned to frequency 15 hear the explosion.
fn tnt_ignites_sculk_freq15() -> Draft {
    let size = [11, 6, 7];
    let plot = obsidian_floor(
        wool_box(
            "tnt_ignites_sculk_freq15",
            "explosions",
            "TNT explosion sculk freq 15",
            size,
            "Inside a wool-isolated chamber, lever ignition primes TNT (freq 10) over a sealed \
             water trough. The plain sensor hears ignition (10) and cools down before detonation, \
             while the calibrated sensor tuned to 15 ignores ignition; at fuse end both hear the \
             underwater explosion at frequency 15 with zero block destruction.",
        )
        .tags(&["tnt", "explosion", "comparator"])
        .watch_fields(&["blocks", "signals"]),
        size,
    );

    plot
        // Sealed water trough at [2, 1, 3] with TNT above at [2, 2, 3].
        .row([1, 1, 3], "obsidian water[level=0] obsidian")
        .row([2, 1, 2], "obsidian")
        .row([2, 1, 4], "obsidian")
        .row([1, 2, 3], "obsidian tnt glass")
        .row([2, 2, 2], "glass")
        .row([2, 2, 4], "glass")
        // Wall lever on north face of [1, 2, 3] obsidian.
        .row([1, 2, 2], "wlever:north")
        // Plain sculk sensor + comparator reading frequency on dust.
        .row([6, 1, 2], "sculk_sensor comp:east dust")
        // Calibrated sculk sensor tuned to frequency 15 via redstone_block at its back (east).
        .row([6, 1, 4], "calibrated_sculk_sensor[facing=west] rs")
        .row([6, 1, 5], "dust")
        .click([1, 2, 2], &[4])
        .is(5, [2, 2, 3], "air")
        // Ignition (freq 10): plain hears 10, calibrated (15) stays inactive.
        .is(12, [6, 1, 2], "sculk_sensor[sculk_sensor_phase=active]")
        .is(12, [8, 1, 2], &wire(10))
        .is(12, [6, 1, 4], "calibrated_sculk_sensor[sculk_sensor_phase=inactive]")
        // Mid-fuse: both inactive and ready for detonation.
        .is(60, [6, 1, 2], "sculk_sensor[sculk_sensor_phase=inactive]")
        .is(60, [6, 1, 4], "calibrated_sculk_sensor[sculk_sensor_phase=inactive]")
        // Explosion (freq 15): both active, comparator reads 15, glass intact.
        .is(92, [6, 1, 2], "sculk_sensor[sculk_sensor_phase=active]")
        .is(92, [8, 1, 2], &wire(15))
        .is(92, [6, 1, 4], "calibrated_sculk_sensor[sculk_sensor_phase=active]")
        .is(92, [3, 2, 3], "glass")
        .is(135, [6, 1, 2], "sculk_sensor[sculk_sensor_phase=inactive]")
        .horizon(140)
}

/// Plot 5: Dispenser spawns a `tnt_minecart` onto powered track, rolling over a
/// powered activator rail around a 90-degree obsidian-shielded corner onto an
/// unpowered braking rail inside an obsidian bay, detonating cleanly at rest.
fn tnt_minecart_activator_rail() -> Draft {
    let size = [7, 4, 5];
    let mut plot = obsidian_floor(
        Draft::new(
            "tnt_minecart_activator_rail",
            "explosions",
            "TNT minecart activator rail",
            size,
        )
        .doc(
            "A dispenser launches a TNT minecart along powered rails over a powered activator \
             rail (priming its 80-tick fuse), around an obsidian corner onto an unpowered \
             braking rail. Parked inside the obsidian bay, it explodes with power 4.0, blasting \
             the glass marker overhead while rail-shielding keeps every rail intact.",
        )
        .tags(&["tnt", "explosion", "rail", "minecart"])
        .watch_fields(&["blocks", "signals", "carts"]),
        size,
    );

    // Power the launch rail and activator rail from underneath (rail-shielded).
    plot = plot.row([2, 0, 1], "rs").row([4, 0, 1], "rs");

    // Track level y = 1 with full obsidian framing: single launch powered_rail
    // + plain rail into activator_rail so the cart enters the corner gently and
    // waits its full 80-tick activator-rail fuse on the braking rail.
    plot = plot
        .row([0, 1, 0], "obsidian*7")
        .row(
            [0, 1, 1],
            "lever dispenser:east powered_rail[shape=east_west,powered=true] \
             rail[shape=east_west] activator_rail[shape=east_west,powered=true] \
             rail[shape=south_west] obsidian",
        )
        .row([0, 1, 2], "obsidian*5 rail[shape=north_south] obsidian")
        .row([0, 1, 3], "obsidian*5 powered_rail[shape=north_south] obsidian")
        .row([0, 1, 4], "obsidian*7");

    // Ceiling & shielding at y = 2 (leaving [0, 2, 1] open above lever and [5, 2, 3] glass).
    for z in 0..5 {
        plot = plot.row([0, 2, z], "obsidian*7");
    }
    plot = plot
        .row([0, 2, 1], "air")
        .row([5, 2, 3], "glass");

    // Obsidian roof cap over the blast bay at y = 3.
    for z in 2..=4 {
        plot = plot.row([4, 3, z], "obsidian*3");
    }

    plot.items([1, 1, 1], &[(4, "tnt_minecart", 1)])
        .click([0, 1, 1], &[4])
        .is(50, [5, 2, 3], "glass")
        .is(120, [5, 2, 3], "air")
        .is(120, [5, 1, 3], "powered_rail[shape=north_south]")
        .is(120, [5, 1, 4], "obsidian")
        .is(120, [1, 1, 1], "dispenser")
        .horizon(130)
}

/// Plot 6: Flowing water channel pushes an ignited primed TNT downstream into a
/// dry obsidian drop pit where it blasts the downstream glass marker, leaving an
/// upstream glass marker intact.
fn tnt_water_flow_push() -> Draft {
    let size = [11, 5, 5];
    let mut plot = obsidian_floor(
        Draft::new(
            "tnt_water_flow_push",
            "explosions",
            "Water flow pushes primed TNT",
            size,
        )
        .doc(
            "Ignited TNT falls into a settled flowing-water channel and is carried east past \
             water[level=7] into a dry 1-block obsidian pit. It detonates flush against the \
             downstream wall, blasting the downstream glass marker while the upstream glass \
             marker and water channel survive.",
        )
        .tags(&["tnt", "explosion", "fluids"])
        .watch_fields(&["blocks", "signals"]),
        size,
    );

    // Channel floor at y = 1 (x = 0..=8 obsidian, x = 9 dry pit, x = 10 obsidian backstop).
    for z in 0..5 {
        plot = plot.row([0, 1, z], "obsidian*11");
    }
    // Carve the dry pit at [9, 1, 2] and place the downstream glass marker at [9, 1, 1].
    plot = plot
        .row([9, 1, 2], "air")
        .row([9, 1, 1], "glass");

    // Channel walls at y = 2 enclosing the water stream along z = 2 (x = 1..=8).
    plot = plot
        .row([0, 2, 1], "obsidian*11")
        .row([0, 2, 3], "obsidian*11")
        .row([0, 2, 2], "obsidian")
        .row([10, 2, 2], "obsidian")
        .row(
            [1, 2, 2],
            "water[level=0] water[level=1] water[level=2] water[level=3] \
             water[level=4] water[level=5] water[level=6] water[level=7]",
        );

    // Roof & side containment at y = 3 over the pit and TNT drop point.
    for z in 1..=3 {
        plot = plot.row([8, 3, z], "obsidian*3");
    }
    plot = plot
        .row([7, 3, 1], "obsidian")
        .row([7, 3, 3], "obsidian")
        .row([7, 4, 1], "obsidian")
        .row([7, 4, 3], "obsidian")
        // TNT suspended above water[level=6] at [7, 3, 2], ignited through [7, 3, 3] obsidian.
        .row([7, 3, 2], "tnt")
        .row([7, 3, 4], "wlever:south")
        // Upstream glass marker safely beyond blast reach from the downstream pit.
        .row([2, 3, 2], "glass");

    plot.click([7, 3, 4], &[4])
        .is(5, [7, 3, 2], "air")
        .is(95, [9, 1, 1], "air")
        .is(95, [2, 3, 2], "glass")
        .is(95, [8, 2, 2], "water[level=7]")
        .horizon(105)
}

// ---------------------------------------------------------------------------
// Category: "sculk" (7..=14)
// ---------------------------------------------------------------------------

/// Plot 7: Sticky piston extending (Vanilla 26.2 `BLOCK_ACTIVATE` = freq 10)
/// and retracting (`BLOCK_DEACTIVATE` = freq 9) discriminated by two calibrated
/// sculk sensors.
fn sculk_piston_extend_retract_freq() -> Draft {
    let mut plot = wool_box(
        "sculk_piston_extend_retract_freq",
        "sculk",
        "Sculk: piston extend vs retract",
        [11, 5, 7],
        "A sticky piston is powered and unpowered by placing and removing a redstone block \
         (silent). In Vanilla 26.2 and mc-tick, piston extend emits BLOCK_ACTIVATE (freq 10) and \
         piston retract emits BLOCK_DEACTIVATE (freq 9), triggering only the matching calibrated \
         sculk sensor.",
    )
    .tags(&["piston", "comparator"]);

    plot = plot
        .row([2, 1, 3], "sticky:east stone")
        // North calibrated sensor tuned to frequency 10 (cake[bites=2] placed at tick 2).
        .row([5, 1, 2], "calibrated_sculk_sensor[facing=west] comp:west")
        .row([5, 1, 1], "dust")
        .place(2, [7, 1, 2], "cake[bites=2]")
        // South calibrated sensor tuned to frequency 9 (dropper with 5*64 + 16 stone).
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
        // Tick 10: extend sticky piston (freq 10) -> north active, south inactive.
        .place(10, [1, 1, 3], "rs")
        // Tick 65: retract sticky piston (freq 9) -> north inactive, south active.
        .dig(65, [1, 1, 3])
        .is(
            17,
            [5, 1, 2],
            "calibrated_sculk_sensor[sculk_sensor_phase=active]",
        )
        .is(
            17,
            [5, 1, 4],
            "calibrated_sculk_sensor[sculk_sensor_phase=inactive]",
        )
        .is(
            72,
            [5, 1, 2],
            "calibrated_sculk_sensor[sculk_sensor_phase=inactive]",
        )
        .is(
            72,
            [5, 1, 4],
            "calibrated_sculk_sensor[sculk_sensor_phase=active]",
        )
        .horizon(110)
}

/// Plot 8: Oak door and oak trapdoor opening (freq 10) vs closing (freq 9),
/// read out via a comparator on a plain sculk sensor.
fn sculk_door_trapdoor_gate_freq() -> Draft {
    wool_box(
        "sculk_door_trapdoor_gate_freq",
        "sculk",
        "Sculk: door & trapdoor freq",
        [11, 5, 7],
        "Opening an oak door or oak trapdoor emits BLOCK_OPEN (frequency 10); closing either \
         emits BLOCK_CLOSE (frequency 9). A comparator on an equidistant sculk sensor reads \
         each frequency onto dust.",
    )
    .tags(&["door", "comparator"])
    .row([2, 1, 2], "oak_door[half=lower,facing=east]")
    .row([2, 2, 2], "oak_door[half=upper,facing=east]")
    .row([2, 1, 4], "oak_trapdoor[facing=east,half=bottom]")
    .row([5, 1, 3], "sculk_sensor comp:east dust")
    .click([2, 1, 2], &[4, 60])
    .click([2, 1, 4], &[116, 172])
    .is(12, [5, 1, 3], "sculk_sensor[sculk_sensor_phase=active]")
    .is(12, [7, 1, 3], &wire(10))
    .is(68, [5, 1, 3], "sculk_sensor[sculk_sensor_phase=active]")
    .is(68, [7, 1, 3], &wire(9))
    .is(124, [5, 1, 3], "sculk_sensor[sculk_sensor_phase=active]")
    .is(124, [7, 1, 3], &wire(10))
    .is(180, [5, 1, 3], "sculk_sensor[sculk_sensor_phase=active]")
    .is(180, [7, 1, 3], &wire(9))
    .horizon(225)
}

/// Plot 9: Clicking a note block plays it and emits `NOTE_BLOCK_PLAY`
/// (frequency 10 in Vanilla 1.20+ / 26.2 and `mc-tick/src/components.rs`),
/// heard by a calibrated sensor tuned to 10 and ignored by one tuned to 8.
fn sculk_noteblock_freq6() -> Draft {
    wool_box(
        "sculk_noteblock_freq6",
        "sculk",
        "Sculk: note block frequency",
        [11, 5, 7],
        "Right-clicking a note block advances its pitch and emits NOTE_BLOCK_PLAY (frequency 10 \
         since 1.20 / Vanilla 26.2). The calibrated sensor tuned to 10 activates while the \
         equidistant calibrated sensor tuned to 8 ignores it.",
    )
    .tags(&["note-block", "comparator"])
    .row([2, 1, 3], "note_block")
    // North calibrated sensor tuned to 10 (matches NOTE_BLOCK_PLAY in Vanilla 26.2).
    .row([5, 1, 2], "calibrated_sculk_sensor[facing=west] comp:west")
    .row([5, 1, 1], "dust")
    .place(2, [7, 1, 2], "cake[bites=2]")
    // South calibrated sensor tuned to 8 (ignores NOTE_BLOCK_PLAY).
    .row([5, 1, 4], "calibrated_sculk_sensor[facing=west] comp:west")
    .row([5, 1, 5], "dust")
    .place(2, [7, 1, 4], "composter[level=8]")
    .click([2, 1, 3], &[10, 50])
    .is(17, [2, 1, 3], "note_block[note=1]")
    .is(
        17,
        [5, 1, 2],
        "calibrated_sculk_sensor[sculk_sensor_phase=active]",
    )
    .is(
        17,
        [5, 1, 4],
        "calibrated_sculk_sensor[sculk_sensor_phase=inactive]",
    )
    .is(57, [2, 1, 3], "note_block[note=2]")
    .is(
        57,
        [5, 1, 2],
        "calibrated_sculk_sensor[sculk_sensor_phase=active]",
    )
    .is(
        57,
        [5, 1, 4],
        "calibrated_sculk_sensor[sculk_sensor_phase=inactive]",
    )
    .horizon(90)
}

/// Plot 10: One lever with two plain sculk sensors at distances 2 and 6:
/// closer activates earlier at power 12; farther activates 4 ticks later at power 4.
fn sculk_distance_delay_and_power() -> Draft {
    wool_box(
        "sculk_distance_delay_and_power",
        "sculk",
        "Sculk: distance delay & power",
        [11, 5, 7],
        "Vibrations travel 1 block per tick and power decays with distance. A lever click reaches \
         the distance-2 sensor 4 ticks before the distance-6 sensor and drives power 12 vs 4.",
    )
    .tags(&["power", "timing"])
    .row([2, 1, 3], "lever . sculk_sensor . . . sculk_sensor")
    .row([4, 1, 2], "dust")
    .row([8, 1, 2], "dust")
    .click([2, 1, 3], &[4])
    // Tick 8: near sensor (dist 2) already active at power 12; far sensor (dist 6) still waiting.
    .is(8, [4, 1, 3], "sculk_sensor[power=12,sculk_sensor_phase=active]")
    .is(8, [4, 1, 2], &wire(12))
    .is(8, [8, 1, 3], "sculk_sensor[sculk_sensor_phase=inactive]")
    // Tick 14: both active with distinct distance-attenuated powers.
    .is(14, [4, 1, 3], "sculk_sensor[power=12,sculk_sensor_phase=active]")
    .is(14, [8, 1, 3], "sculk_sensor[power=4,sculk_sensor_phase=active]")
    .is(14, [8, 1, 2], &wire(4))
    // Tick 37: near sensor entered cooldown (at 36) while far sensor stays active until 40.
    .is(37, [4, 1, 3], "sculk_sensor[power=0,sculk_sensor_phase=cooldown]")
    .is(37, [8, 1, 3], "sculk_sensor[power=4,sculk_sensor_phase=active]")
    .is(55, [4, 1, 3], "sculk_sensor[sculk_sensor_phase=inactive]")
    .is(55, [8, 1, 3], "sculk_sensor[sculk_sensor_phase=inactive]")
    .horizon(60)
}

/// Plot 11: Sensor ignores vibrations arriving during both its 30-tick active
/// phase and its 10-tick cooldown phase, then hears the next trigger once inactive.
fn sculk_cooldown_deaf_window() -> Draft {
    wool_box(
        "sculk_cooldown_deaf_window",
        "sculk",
        "Sculk: active & cooldown deaf",
        [11, 5, 7],
        "A lever flick at tick 4 activates the sensor at distance 3 (freq 10). Toggles during \
         active (tick 20) and cooldown (tick 40) are completely ignored; a toggle after cooldown \
         ends (tick 54, OFF = freq 9) is heard normally.",
    )
    .tags(&["timing", "comparator"])
    .row([2, 1, 3], "lever . . sculk_sensor comp:east dust")
    .click([2, 1, 3], &[4, 20, 40, 54])
    .is(10, [5, 1, 3], "sculk_sensor[power=10,sculk_sensor_phase=active]")
    .is(10, [7, 1, 3], &wire(10))
    // Tick 20 OFF click ignored: comparator still reports 10.
    .is(26, [7, 1, 3], &wire(10))
    // Cooldown phase ignores tick 40 ON click.
    .is(42, [5, 1, 3], "sculk_sensor[sculk_sensor_phase=cooldown]")
    .is(49, [5, 1, 3], "sculk_sensor[sculk_sensor_phase=inactive]")
    // Tick 54 OFF click (freq 9) heard once inactive.
    .is(61, [5, 1, 3], "sculk_sensor[power=10,sculk_sensor_phase=active]")
    .is(61, [7, 1, 3], &wire(9))
    .horizon(105)
}

/// Plot 12: A waterlogged sculk sensor enclosed by solid blocks still hears
/// vibrations normally, preserving `waterlogged=true` across phases while
/// lighting an adjacent lamp and driving a comparator through stone.
fn sculk_waterlogged_sensor() -> Draft {
    wool_box(
        "sculk_waterlogged_sensor",
        "sculk",
        "Waterlogged sculk sensor",
        [11, 5, 7],
        "A waterlogged sculk sensor silences its own audio in vanilla without impairing \
         vibration reception. Sealed on all four sides to contain water, it still outputs \
         power 8 at distance 4, lights an adjacent lamp, and reports frequency 10/9 through \
         stone to a comparator.",
    )
    .tags(&["waterlogged", "comparator"])
    .row([1, 1, 3], "lever")
    // Seal waterlogged sensor [5, 1, 3] horizontally with glass, lamp, and stone.
    .row([4, 1, 3], "glass sculk_sensor[waterlogged=true] stone comp:east dust")
    .row([5, 1, 2], "lamp")
    .row([5, 1, 4], "glass")
    .click([1, 1, 3], &[4, 70])
    .is(
        12,
        [5, 1, 3],
        "sculk_sensor[waterlogged=true,power=8,sculk_sensor_phase=active]",
    )
    .is(12, [5, 1, 2], "redstone_lamp[lit=true]")
    .is(12, [8, 1, 3], &wire(10))
    .is(
        40,
        [5, 1, 3],
        "sculk_sensor[waterlogged=true,power=0,sculk_sensor_phase=cooldown]",
    )
    .is(
        78,
        [5, 1, 3],
        "sculk_sensor[waterlogged=true,power=8,sculk_sensor_phase=active]",
    )
    .is(78, [8, 1, 3], &wire(9))
    .horizon(120)
}

/// Plot 13: Sticky piston dynamically pushes a `white_wool` block into the line
/// of sight between lever and sculk sensor (muting it), then retracts the wool
/// so the next lever click is heard again.
fn sculk_wool_piston_occlusion() -> Draft {
    wool_box(
        "sculk_wool_piston_occlusion",
        "sculk",
        "Dynamic wool piston occlusion",
        [11, 5, 7],
        "With the line of sight clear, the sculk sensor hears the lever. A sticky piston then \
         pushes white wool onto the straight line between them, muting the next click; retracting \
         the wool restores reception.",
    )
    .tags(&["piston", "wool"])
    .row([2, 1, 3], "lever . . . sculk_sensor dust")
    .col([4, 1, 4], "white_wool sticky:north")
    // Phase 1: unoccluded click heard at tick 4.
    .click([2, 1, 3], &[4, 106, 170])
    // Phase 2: push wool into [4, 1, 3] at tick 52 (sensor cools down from piston by tick 96).
    .place(52, [4, 2, 5], "rs")
    // Phase 4: retract wool back to [4, 1, 4] at tick 120 (sensor cools down by tick 164).
    .dig(120, [4, 2, 5])
    .is(12, [6, 1, 3], "sculk_sensor[sculk_sensor_phase=active]")
    .is(102, [4, 1, 3], "white_wool")
    .is(102, [6, 1, 3], "sculk_sensor[sculk_sensor_phase=inactive]")
    // Phase 3: occluded click at tick 106 completely muffled.
    .is(116, [6, 1, 3], "sculk_sensor[sculk_sensor_phase=inactive]")
    // Phase 5: wool retracted, click at tick 170 heard again.
    .is(178, [4, 1, 3], "air")
    .is(178, [6, 1, 3], "sculk_sensor[sculk_sensor_phase=active]")
    .horizon(190)
}

/// Plot 14: Stone button press (freq 10) and automatic release 20 ticks later
/// (freq 9) observed by both a plain sensor (which hears the press and cools
/// down before the second press) and a calibrated sensor tuned to 9 (which
/// catches each automatic release).
fn sculk_button_press_and_release() -> Draft {
    let mut plot = wool_box(
        "sculk_button_press_and_release",
        "sculk",
        "Sculk: button press & release",
        [11, 5, 7],
        "Pressing a stone button emits BLOCK_ACTIVATE (freq 10), and its automatic release \
         20 ticks later emits BLOCK_DEACTIVATE (freq 9). The plain sensor hears the press \
         (staying active through the release) and hears a second press after cooldown; a \
         calibrated sensor tuned to 9 ignores the press and catches both automatic releases.",
    )
    .tags(&["button", "comparator", "timing"]);

    plot = plot
        .row([2, 1, 3], "stone_button[face=floor] . . sculk_sensor comp:east dust")
        // Calibrated sensor tuned to frequency 9 catches the button's 20-tick auto-release.
        .row(
            [5, 1, 5],
            "calibrated_sculk_sensor[facing=west] comp:west dropper:up",
        )
        .items([7, 1, 5], &[]);

    for slot in 0..5 {
        plot = plot.insert(2, [7, 1, 5], slot, "stone", 64);
    }
    plot.insert(2, [7, 1, 5], 5, "stone", 16)
        .click([2, 1, 3], &[10, 60])
        // First press (tick 10): plain hears 10, calibrated (9) stays inactive.
        .is(16, [2, 1, 3], "stone_button[powered=true]")
        .is(16, [5, 1, 3], "sculk_sensor[power=10,sculk_sensor_phase=active]")
        .is(16, [7, 1, 3], &wire(10))
        .is(
            16,
            [5, 1, 5],
            "calibrated_sculk_sensor[sculk_sensor_phase=inactive]",
        )
        // First auto-release (tick 30): calibrated (9) catches freq 9.
        .is(36, [2, 1, 3], "stone_button[powered=false]")
        .is(
            36,
            [5, 1, 5],
            "calibrated_sculk_sensor[sculk_sensor_phase=active]",
        )
        // Both sensors inactive before second press.
        .is(55, [5, 1, 3], "sculk_sensor[sculk_sensor_phase=inactive]")
        .is(
            55,
            [5, 1, 5],
            "calibrated_sculk_sensor[sculk_sensor_phase=inactive]",
        )
        // Second cycle (press tick 60, release tick 80).
        .is(66, [5, 1, 3], "sculk_sensor[power=10,sculk_sensor_phase=active]")
        .is(
            86,
            [5, 1, 5],
            "calibrated_sculk_sensor[sculk_sensor_phase=active]",
        )
        .horizon(115)
}

// ---------------------------------------------------------------------------
// Categories: "observers", "misc", "torches" (15..=22)
// ---------------------------------------------------------------------------

/// Plot 15: Vertical 5-high cobblestone wall instant wire flanked by side wall
/// columns; pushing a stone block next to the top centre wall flips `up` down
/// all 5 walls on the exact same tick, firing an observer underneath.
fn wall_pillar_instant_wire() -> Draft {
    let mut plot = Draft::new(
        "wall_pillar_instant_wire",
        "observers",
        "Instant vertical wall wire",
        [5, 9, 5],
    )
    .doc(
        "A 5-block vertical cobblestone wall column flanked by side walls sits with up=false. \
         When a sticky piston pushes stone beside the top centre wall, its central post flips \
         up=true and cascades down all five walls in a single tick, firing the observer below.",
    )
    .tags(&["observer", "wall", "piston", "instant-wire"]);

    // Side flanking wall columns (x = 1 and x = 3) and centre pillar (x = 2), y = 3..=7.
    for y in 3..=6 {
        plot = plot
            .row(
                [1, y, 3],
                "cobblestone_wall[east=tall,north=none,south=none,west=none,up=true] \
                 cobblestone_wall[east=tall,north=none,south=none,west=tall,up=false] \
                 cobblestone_wall[east=none,north=none,south=none,west=tall,up=true]",
            );
    }
    plot.row(
        [1, 7, 3],
        "cobblestone_wall[east=low,north=none,south=none,west=none,up=true] \
         cobblestone_wall[east=low,north=none,south=none,west=low,up=false] \
         cobblestone_wall[east=none,north=none,south=none,west=low,up=true]",
    )
    // Top sticky piston pushing stone into [2, 7, 2] (north of top centre wall [2, 7, 3]).
    .row([1, 6, 0], "stone")
    .row([1, 7, 0], "lever sticky:south")
    .row([2, 7, 1], "stone")
    // Observer below the bottom centre wall (walls never connect downward).
    .row([2, 2, 3], "obs:down")
    .row([2, 1, 3], "dust")
    .row([2, 1, 4], "lamp")
    .click([1, 7, 0], &[4, 18])
    .is(3, [2, 7, 3], "cobblestone_wall[up=false]")
    .is(3, [2, 3, 3], "cobblestone_wall[up=false]")
    .is(10, [2, 7, 3], "cobblestone_wall[north=low,up=true]")
    .is(10, [2, 3, 3], "cobblestone_wall[east=tall,west=tall,up=true]")
    .is(10, [2, 1, 4], "redstone_lamp[lit=true]")
    .is(16, [2, 1, 4], "redstone_lamp[lit=false]")
    .is(22, [2, 7, 3], "cobblestone_wall[north=none,up=false]")
    .is(22, [2, 3, 3], "cobblestone_wall[east=tall,west=tall,up=false]")
    .is(22, [2, 1, 4], "redstone_lamp[lit=true]")
    .is(28, [2, 1, 4], "redstone_lamp[lit=false]")
    .horizon(32)
}

/// Plot 16: Sticky piston pushes and retracts a stone block beside a lone
/// cobblestone wall, toggling its `west` arm (`none` ↔ `low`) and firing an
/// observer watching from underneath.
fn wall_side_connect_observer() -> Draft {
    Draft::new(
        "wall_side_connect_observer",
        "observers",
        "Observer: wall side connect",
        [6, 5, 5],
    )
    .doc(
        "A sticky piston pushes stone beside a lone cobblestone wall and retracts it, toggling \
         the wall's west arm between none and low. An observer below detects both shape changes.",
    )
    .tags(&["observer", "wall", "piston"])
    .row([0, 2, 1], "stone")
    .row([0, 3, 1], "lever")
    .row([0, 3, 2], "sticky:east stone")
    .row(
        [3, 3, 2],
        "cobblestone_wall[east=none,north=none,south=none,west=none,up=true]",
    )
    .row([3, 2, 2], "obs:down")
    .row([3, 1, 2], "dust lamp")
    .click([0, 3, 1], &[4, 18])
    .is(3, [3, 3, 2], "cobblestone_wall[west=none,up=true]")
    .is(10, [3, 3, 2], "cobblestone_wall[west=low,up=true]")
    .is(10, [4, 1, 2], "redstone_lamp[lit=true]")
    .is(16, [4, 1, 2], "redstone_lamp[lit=false]")
    .is(22, [3, 3, 2], "cobblestone_wall[west=none,up=true]")
    .is(22, [4, 1, 2], "redstone_lamp[lit=true]")
    .is(28, [4, 1, 2], "redstone_lamp[lit=false]")
    .horizon(32)
}

/// Plot 17: Placing and removing a support block under a scaffolding arm
/// ripples `distance` updates horizontally across 4 scaffolding blocks at 1 gt
/// per block into an observer.
fn scaffolding_distance_signal() -> Draft {
    Draft::new(
        "scaffolding_distance_signal",
        "misc",
        "Scaffolding distance signal",
        [9, 4, 3],
    )
    .doc(
        "Placing and removing a stone support under the second block of a cantilevered \
         scaffolding arm ripples distance changes (1..4 <-> 0..3) horizontally at 1 tick per \
         block across four scaffolding blocks, firing an observer at the far end.",
    )
    .tags(&["scaffolding", "observer", "timing"])
    .row([1, 1, 1], "scaffolding[distance=0]")
    .row(
        [1, 2, 1],
        "scaffolding[distance=0] scaffolding[distance=1,bottom=true] \
         scaffolding[distance=2,bottom=true] scaffolding[distance=3,bottom=true] \
         scaffolding[distance=4,bottom=true] obs:east lamp",
    )
    .place(4, [2, 1, 1], "stone")
    .dig(18, [2, 1, 1])
    .is(3, [5, 2, 1], "scaffolding[distance=4,bottom=true]")
    .is(12, [2, 2, 1], "scaffolding[distance=0,bottom=false]")
    .is(12, [5, 2, 1], "scaffolding[distance=3,bottom=true]")
    .is(12, [7, 2, 1], "redstone_lamp[lit=true]")
    .is(26, [2, 2, 1], "scaffolding[distance=1,bottom=true]")
    .is(26, [5, 2, 1], "scaffolding[distance=4,bottom=true]")
    .is(26, [7, 2, 1], "redstone_lamp[lit=true]")
    .horizon(34)
}

/// Plot 18: Wall-mounted redstone torch strongly powers the block directly
/// above it and weakly powers adjacent dust without powering its own host block.
fn torch_wall_vs_floor_power() -> Draft {
    Draft::new(
        "torch_wall_vs_floor_power",
        "torches",
        "Wall torch power rules",
        [7, 5, 5],
    )
    .doc(
        "A wall-mounted redstone torch strongly powers the stone above it (lighting adjacent \
         dust) and powers dust beside it, but never powers the host block it is attached to. \
         Powering the host block via lever flips the lamp on top and extinguishes the torch.",
    )
    .tags(&["torch", "power"])
    // Host block at [2, 2, 2], lever on west face, wall torch on east face.
    .row([1, 2, 2], "wlever:west stone wtorch:east")
    // Lamp on north side of host block proves wall torch does not power its own host.
    .row([2, 2, 1], "lamp")
    // Stone directly above wall torch is strongly powered -> drives dust at [4, 3, 2].
    .row([3, 3, 2], "stone dust")
    .row([4, 2, 2], "stone")
    // Adjacent dust at torch level picks up direct weak power.
    .row([3, 1, 3], "stone")
    .row([3, 2, 3], "dust")
    .click([1, 2, 2], &[4, 14])
    .is(3, [2, 2, 1], "redstone_lamp[lit=false]")
    .is(3, [4, 3, 2], &wire(15))
    .is(3, [3, 2, 3], &wire(15))
    .wave([3, 2, 2], true, &[6, 16])
    .is(8, [2, 2, 1], "redstone_lamp[lit=true]")
    .is(8, [4, 3, 2], &wire(0))
    .is(8, [3, 2, 3], &wire(0))
    .is(20, [2, 2, 1], "redstone_lamp[lit=false]")
    .is(20, [4, 3, 2], &wire(15))
    .is(20, [3, 2, 3], &wire(15))
    .horizon(24)
}

/// Plot 19: Classic 3-torch 2-input AND gate with typed `@io.a`, `@io.b`,
/// `@io.out` (`bool`) ports tested through all 4 input states.
fn torch_and_gate() -> Draft {
    let mut plot = Draft::new(
        "torch_and_gate",
        "torches",
        "Torch AND gate",
        [6, 3, 5],
    )
    .doc(
        "Classic De Morgan 3-torch AND gate: two inverted input torches drive a shared dust \
         bus over the output torch's block, so the output lamp lights only when both inputs are 1.",
    )
    .tags(&["torch", "logic", "typed-io"])
    .port("a", true, "bool", &[[0, 1, 1]])
    .port("b", true, "bool", &[[0, 1, 3]])
    .port("out", false, "bool", &[[4, 1, 2]])
    .row([0, 1, 1], "lever dust stone")
    .row([0, 1, 3], "lever dust stone")
    .row([2, 1, 2], "stone redstone_wall_torch[facing=east,lit=false] lamp")
    .col([2, 2, 1], "torch dust torch")
    .horizon(68);

    plot = plot.check(r#"{"tick":3,"expect":"io","io":{"out":0}}"#);
    for (step, (a, b, out)) in [(1, 0, 0), (1, 1, 1), (0, 1, 0), (0, 0, 0)]
        .into_iter()
        .enumerate()
    {
        let tick = 4 + 16 * step as u64;
        plot = plot
            .act(&format!(r#"{{"tick":{tick},"set":{{"a":{a},"b":{b}}}}}"#))
            .check(&format!(
                r#"{{"tick":{},"expect":"io","io":{{"out":{out}}}}}"#,
                tick + 12
            ));
    }
    plot
}

/// Plot 20: Classic redstone XOR gate with typed `@io.a`, `@io.b`, `@io.out`
/// (`bool`) ports tested through all 4 input states.
fn torch_xor_gate() -> Draft {
    let mut plot = Draft::new(
        "torch_xor_gate",
        "torches",
        "Torch XOR gate",
        [10, 3, 7],
    )
    .doc(
        "Two-input redstone XOR gate built from torch inverters and an AND term: computes \
         (!A NOR (A AND B)) OR (!B NOR (A AND B)) and is verified across all four input states.",
    )
    .tags(&["torch", "logic", "typed-io"])
    .port("a", true, "bool", &[[0, 1, 1]])
    .port("b", true, "bool", &[[0, 1, 5]])
    .port("out", false, "bool", &[[9, 1, 3]])
    // Input A branch (z = 1): lever -> dust -> stone(!A torches) -> dust -> stone -> Term 1 torch.
    .row(
        [0, 1, 1],
        "lever dust stone wtorch:east dust stone redstone_wall_torch[facing=east,lit=false]",
    )
    .row([2, 2, 1], "torch")
    // Input B branch (z = 5): mirror of A branch -> Term 2 torch.
    .row(
        [0, 1, 5],
        "lever dust stone wtorch:east dust stone redstone_wall_torch[facing=east,lit=false]",
    )
    .row([2, 2, 5], "torch")
    // Centre AND term C = (A AND B) fed via isolating repeaters into [5, 1, 1] and [5, 1, 5].
    .col([2, 1, 2], "stone*3")
    .col([2, 2, 2], "dust*3")
    .row([3, 1, 3], "redstone_wall_torch[facing=east,lit=false] dust dust")
    .row([5, 1, 2], "rep:north")
    .row([5, 1, 4], "rep:south")
    // Output OR bus collecting Term 1 and Term 2 into the output lamp at [9, 1, 3].
    .col([7, 1, 1], "dust*5")
    .row([8, 1, 3], "dust lamp")
    .horizon(104);

    plot = plot.check(r#"{"tick":3,"expect":"io","io":{"out":0}}"#);
    for (step, (a, b, out)) in [(1, 0, 1), (1, 1, 0), (0, 1, 1), (0, 0, 0)]
        .into_iter()
        .enumerate()
    {
        let tick = 4 + 20 * step as u64;
        plot = plot
            .act(&format!(r#"{{"tick":{tick},"set":{{"a":{a},"b":{b}}}}}"#))
            .check(&format!(
                r#"{{"tick":{},"expect":"io","io":{{"out":{out}}}}}"#,
                tick + 16
            ));
    }
    plot
}

/// Plot 21: Vertical 5-stage ascending torch tower bridged into a 5-stage
/// descending wall-torch tower, verifying exact 2-gt-per-stage propagation.
fn torch_vertical_tower_up_down() -> Draft {
    let mut plot = Draft::new(
        "torch_vertical_tower_up_down",
        "torches",
        "Torch tower up & down",
        [7, 13, 3],
    )
    .doc(
        "A 5-stage ascending floor-torch tower feeds across the top into a 5-stage descending \
         wall-torch tower (each wall torch powers dust beneath it). Every stage flips exactly \
         2 game ticks after the previous stage on both rising and falling edges.",
    )
    .tags(&["torch", "timing"])
    // Ascending 5-stage tower at x = 1, z = 1.
    .row([0, 1, 1], "wlever:west")
    .up(
        [1, 1, 1],
        "stone torch stone torch[lit=false] stone torch stone torch[lit=false] stone torch stone",
    )
    // Top bridge over glass supports (non-conducting) into [4, 11, 1] stone.
    .row([2, 10, 1], "glass glass")
    .row([2, 11, 1], "dust dust stone redstone_wall_torch[facing=east,lit=false]")
    // Descending 5-stage alternating wall-torch tower across x = 4..=5, z = 1.
    .row([5, 10, 1], "dust")
    .row([4, 9, 1], "wtorch:west stone")
    .row([4, 8, 1], "dust")
    .row([4, 7, 1], "stone redstone_wall_torch[facing=east,lit=false]")
    .row([5, 6, 1], "dust")
    .row([4, 5, 1], "wtorch:west stone")
    .row([4, 4, 1], "dust")
    .row([4, 3, 1], "stone redstone_wall_torch[facing=east,lit=false]")
    .row([5, 2, 1], "lamp")
    .click([0, 1, 1], &[4, 34])
    .horizon(64);

    // Ascending stages 1..=5 at exact 2-gt intervals.
    for (stage, y) in [(1_u64, 2), (2, 4), (3, 6), (4, 8), (5, 10)] {
        plot = plot.wave([1, y, 1], stage % 2 == 1, &[4 + 2 * stage, 34 + 2 * stage]);
    }
    // Descending stages 6..=10 at exact 2-gt intervals.
    for (stage, pos) in [
        (6_u64, [5, 11, 1]),
        (7, [4, 9, 1]),
        (8, [5, 7, 1]),
        (9, [4, 5, 1]),
        (10, [5, 3, 1]),
    ] {
        plot = plot.wave(pos, stage % 2 == 1, &[4 + 2 * stage, 34 + 2 * stage]);
    }
    plot
}

/// Plot 22: Cross-coupled dual-torch RS-NOR latch with Set and Reset stone
/// buttons and dual Q / !Q output lamps, cycled Set -> Reset -> Set.
fn torch_rs_nor_latch_dual() -> Draft {
    Draft::new(
        "torch_rs_nor_latch_dual",
        "torches",
        "Dual-lamp RS-NOR latch",
        [7, 2, 5],
    )
    .doc(
        "Two cross-coupled wall torches form an RS-NOR latch with Set and Reset stone buttons \
         and complementary Q and !Q output lamps. Each button pulse holds its latched state \
         after the 20-tick button releases across a Set -> Reset -> Set cycle.",
    )
    .tags(&["torch", "memory", "button"])
    // North half (!Q branch): Set button -> stone -> !Q torch (lit) -> dust -> !Q lamp (lit).
    .row([1, 1, 1], "wbutton:west stone wtorch:east dust dust lamp[lit=true]")
    // Cross-coupling feedback legs.
    .row([2, 1, 2], "dust")
    .row([4, 1, 2], "dust")
    // South half (Q branch): Q lamp <- dust <- Q torch (unlit) <- stone <- Reset button.
    .row(
        [0, 1, 3],
        "lamp dust dust redstone_wall_torch[facing=west,lit=false] stone wbutton:east",
    )
    .click([1, 1, 1], &[4, 64])
    .click([5, 1, 3], &[34])
    .wave([3, 1, 1], true, &[6, 38, 66])
    .wave([3, 1, 3], false, &[8, 36, 68])
    .is(30, [0, 1, 3], "redstone_lamp[lit=true]")
    .is(30, [6, 1, 1], "redstone_lamp[lit=false]")
    .is(60, [0, 1, 3], "redstone_lamp[lit=false]")
    .is(60, [6, 1, 1], "redstone_lamp[lit=true]")
    .is(90, [0, 1, 3], "redstone_lamp[lit=true]")
    .is(90, [6, 1, 1], "redstone_lamp[lit=false]")
    .horizon(94)
}

/// Seeded RNG plot 1: multi-slot dropper selection matches Vanilla's
/// `LegacyRandomSource` reservoir sampling bit-for-bit given the same seed.
fn rng_seeded_dropper_slots() -> Draft {
    Draft::new(
        "rng_seeded_dropper_slots",
        "containers",
        "Seeded RNG: dropper slot order",
        [5, 3, 3],
    )
    .doc(
        "A dropper holding four distinct items fires four times with #seed=12345. \
         Vanilla's LegacyRandomSource reservoir sampling and mc-tick's JavaRandom \
         choose the exact same slot on every activation.",
    )
    .tags(&["rng", "seed", "dropper", "container"])
    .seed(12345)
    .row([1, 1, 1], "lever dropper:east barrel")
    .items(
        [2, 1, 1],
        &[
            (0, "iron_ingot", 1),
            (1, "gold_ingot", 1),
            (2, "diamond", 1),
            (3, "emerald", 1),
        ],
    )
    .click([1, 1, 1], &[2, 8, 14, 20, 26, 32, 38, 44])
    .check(
        r#"{"tick":50,"expect":"items","region":[[3,1,1],[3,1,1]],"items":{"minecraft:iron_ingot":1,"minecraft:gold_ingot":1,"minecraft:diamond":1,"minecraft:emerald":1}}"#,
    )
    .horizon(52)
}

/// Seeded RNG plot 2: dispenser multi-slot choice + item ejection velocity
/// (`DefaultDispenseItemBehavior.spawnItem`) matches Vanilla's `LegacyRandomSource`
/// draw-for-draw and tick-by-tick given `#seed=42`.
fn rng_seeded_dispenser_item_vel() -> Draft {
    Draft::new(
        "rng_seeded_dispenser_item_vel",
        "containers",
        "Seeded RNG: dispenser item launch",
        [10, 3, 5],
    )
    .doc(
        "A dispenser with two distinct stacks fires twice with #seed=42. Both the \
         chosen slot and the exact triangle-jittered launch velocity match real \
         Minecraft 26.2 bit-for-bit on every tick.",
    )
    .tags(&["rng", "seed", "dispenser", "items"])
    .seed(42)
    .row([0, 1, 2], "lever dispenser:east")
    .items([1, 1, 2], &[(0, "iron_ingot", 2), (1, "gold_ingot", 2)])
    .click([0, 1, 2], &[2, 8, 14, 20])
    .watch_fields(&["blocks", "inventories", "items"])
    .horizon(45)
}
