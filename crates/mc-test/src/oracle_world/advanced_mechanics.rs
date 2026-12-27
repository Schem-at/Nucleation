//! Advanced mechanics: seeded RNG draw order, comparator update detection,
//! instant wires, shulker boxes, honey and slime transport, the whole sculk
//! frequency table, hexadecimal comparator logic and waterlogging.
//!
//! These plots are appended to the end of each category's row, so none that
//! came before them moves. Anything whose vanilla outcome draws from the world
//! random carries `#seed`; the driver plays those alone, one after another. So do
//! the plots that follow a resting item, because a seeded plot also starts from a
//! known entity id, and that decides on which ticks the item looks about it.

use super::generate::Draft;

const CART_REST: &str = "OnGround:0b,Motion:[0.0d,0.0d,0.0d]";
const GRAVITY_STAND: &str =
    r#"{id:"minecraft:armor_stand",OnGround:1b,Motion:[0.0d,0.0d,0.0d],NoGravity:0b}"#;

fn wire(power: u8) -> String {
    format!("redstone_wire[power={power}]")
}

/// Every advanced plot, in catalog order.
pub fn all() -> Vec<Draft> {
    let mut plots = Vec::new();
    plots.extend(seeded());
    plots.extend(blasts());
    plots.extend(update_detectors());
    plots.extend(instant_wires());
    plots.extend(shulkers());
    plots.extend(transport());
    plots.extend(frequencies());
    plots.extend(vibrations());
    plots.extend(hex_logic());
    plots.extend(waterlogging());
    plots
}

/// `n` clicks on a lever every `gap` ticks, from tick `from`.
fn beats(from: u64, gap: u64, n: u64) -> Vec<u64> {
    (0..n).map(|i| from + i * gap).collect()
}

// ---------------------------------------------------------------------------
// (a) Seeded RNG
// ---------------------------------------------------------------------------

fn seeded() -> Vec<Draft> {
    const NINE: [(u8, &str, u8); 9] = [
        (0, "iron_ingot", 1),
        (1, "gold_ingot", 1),
        (2, "diamond", 1),
        (3, "emerald", 1),
        (4, "copper_ingot", 1),
        (5, "coal", 1),
        (6, "quartz", 1),
        (7, "lapis_lazuli", 1),
        (8, "redstone", 1),
    ];
    let mut cascade = Draft::new(
        "rng_dropper_cascade",
        "containers",
        "Seeded RNG: dropper cascade",
        [6, 3, 3],
    )
    .doc(
        "Three droppers in a line fire on the same tick, five times. Each draws its slot from the \
         one world random in the order its scheduled tick was booked, so one draw out of place \
         changes what reaches the barrel.",
    )
    .tags(&["rng", "seed", "dropper", "update-order"])
    .seed(2024)
    .row([1, 1, 1], "dropper:east*3 barrel")
    .items(
        [1, 1, 1],
        &[
            (0, "iron_ingot", 3),
            (4, "gold_ingot", 3),
            (8, "diamond", 3),
        ],
    )
    .items([2, 1, 1], &[(2, "emerald", 2), (3, "coal", 2)])
    .items([3, 1, 1], &[(1, "quartz", 1)])
    .items([4, 1, 1], &[])
    .horizon(56);
    for tick in beats(4, 10, 5) {
        for x in 1..=3 {
            cascade = cascade.pulse(tick, [x, 1, 2], 2);
        }
    }

    let mut lanes = Draft::new(
        "rng_dropper_lanes_reversed",
        "containers",
        "Seeded RNG: interleaved droppers",
        [5, 3, 7],
    )
    .doc(
        "Three separate droppers are powered on the same tick from the south lane to the north. \
         They share one random stream, so the draws interleave in that order, not by position.",
    )
    .tags(&["rng", "seed", "dropper", "update-order"])
    .seed(-77)
    .horizon(44);
    for z in [1, 3, 5] {
        lanes = lanes
            .row([1, 1, z], "dropper:east barrel")
            .items(
                [1, 1, z],
                &[
                    (0, "iron_ingot", 2),
                    (1, "gold_ingot", 2),
                    (2, "diamond", 2),
                ],
            )
            .items([2, 1, z], &[]);
    }
    for tick in beats(4, 10, 4) {
        for z in [5, 3, 1] {
            lanes = lanes.pulse(tick, [0, 1, z], 2);
        }
    }

    vec![
        Draft::new(
            "rng_dropper_nine_slots",
            "containers",
            "Seeded RNG: nine full slots",
            [5, 3, 3],
        )
        .doc(
            "A dropper with nine different items empties itself. Every shot draws once per slot \
             still occupied, from nine down to one: 45 draws that all have to agree.",
        )
        .tags(&["rng", "seed", "dropper"])
        .seed(7)
        .row([1, 1, 1], "lever dropper:east barrel")
        .items([2, 1, 1], &NINE)
        .items([3, 1, 1], &[])
        .click([1, 1, 1], &beats(2, 4, 18))
        .check(
            r#"{"tick":80,"expect":"items","region":[[2,1,1],[2,1,1]],"items":{}}"#,
        )
        .horizon(80),
        cascade,
        lanes,
        Draft::new(
            "rng_dispenser_down_shaft",
            "containers",
            "Seeded RNG: dropping down a shaft",
            [5, 7, 5],
        )
        .doc(
            "A dispenser facing down throws items to the floor. A vertical throw leaves from a \
             different height than a sideways one but takes the same draws.",
        )
        .tags(&["rng", "seed", "dispenser", "items"])
        .seed(31337)
        .row([1, 5, 2], "lever[face=wall,facing=west] dispenser:down")
        .items([2, 5, 2], &[(0, "iron_ingot", 2), (5, "gold_ingot", 2)])
        .click([1, 5, 2], &beats(4, 6, 6))
        .watch_fields(&["blocks", "inventories", "items"])
        .horizon(60),
        Draft::new(
            "rng_dropper_up_fountain",
            "containers",
            "Seeded RNG: throwing upward",
            [7, 6, 7],
        )
        .doc(
            "A dropper facing up throws three items. They rise a little, fall back past its rim \
             and settle where their seeded sideways nudge sent them.",
        )
        .tags(&["rng", "seed", "dropper", "items"])
        .seed(555)
        .row([2, 1, 3], "lever dropper:up")
        .items([3, 1, 3], &[(0, "iron_ingot", 1), (1, "gold_ingot", 1), (2, "diamond", 1)])
        .click([2, 1, 3], &beats(4, 6, 6))
        .watch_fields(&["blocks", "inventories", "items"])
        .horizon(70),
        Draft::new(
            "rng_dispenser_compass",
            "containers",
            "Seeded RNG: four directions",
            [11, 3, 9],
        )
        .doc(
            "Four dispensers face four ways inside a glass rim and fire in turn. The jitter is drawn \
             in x, y, z order whichever way the dispenser faces.",
        )
        .tags(&["rng", "seed", "dispenser", "items"])
        .seed(90210)
        .row([6, 1, 4], "dispenser:east")
        .row([4, 1, 4], "dispenser:west")
        .row([5, 1, 3], "dispenser:north")
        .row([5, 1, 5], "dispenser:south")
        .items([6, 1, 4], &[(0, "iron_ingot", 1)])
        .items([4, 1, 4], &[(0, "gold_ingot", 1)])
        .items([5, 1, 3], &[(0, "diamond", 1)])
        .items([5, 1, 5], &[(0, "emerald", 1)])
        .row([0, 1, 0], "glass*11")
        .row([0, 1, 8], "glass*11")
        .col([0, 1, 1], "glass*7")
        .col([10, 1, 1], "glass*7")
        .pulse(4, [6, 2, 4], 2)
        .pulse(12, [4, 2, 4], 2)
        .pulse(20, [5, 2, 3], 2)
        .pulse(28, [5, 2, 5], 2)
        .watch_fields(&["blocks", "inventories", "items"])
        .horizon(66),
        Draft::new(
            "rng_dispenser_wind_charges",
            "projectiles",
            "Seeded RNG: wind charge spread",
            [29, 5, 7],
        )
        .doc(
            "A dispenser holds wind charges in three slots and an ingot in a fourth. Each shot draws \
             its slot and then its spread, and the last leaves before the first bursts: the final \
             nudge a charge gets comes from its own random, so where it bursts is anyone's guess.",
        )
        .tags(&["rng", "seed", "dispenser", "wind-charge"])
        .seed(1701)
        .row([1, 1, 3], "stone stone")
        .row([1, 2, 3], "lever dispenser:east")
        .items(
            [2, 2, 3],
            &[(0, "wind_charge", 2), (3, "iron_ingot", 1), (4, "wind_charge", 2), (8, "wind_charge", 1)],
        )
        .col([28, 1, 0], "obsidian*7")
        .col([28, 2, 0], "obsidian*7")
        .col([28, 3, 0], "obsidian*7")
        .click([1, 2, 3], &beats(4, 2, 12))
        .watch_fields(&["blocks", "inventories", "items"])
        .horizon(75),
        Draft::new(
            "rng_wind_burst_draws",
            "projectiles",
            "Seeded RNG: what a burst costs",
            [9, 5, 9],
        )
        .doc(
            "Two wind charges burst among levers and flip the twenty within reach, the corners never. \
             Each burst rolls 1352 rays and then shuffles the blocks it hit; the dropper that fires \
             afterwards shows whether every one of those draws was taken.",
        )
        .tags(&["rng", "seed", "wind-charge", "lever", "dropper"])
        .seed(4242)
        .row([2, 1, 2], "lever*5")
        .row([2, 1, 3], "lever*5")
        .row([1, 1, 4], "lever*3 . lever*3")
        .row([2, 1, 5], "lever*5")
        .row([2, 1, 6], "lever*5")
        .wind_charge(4, [4.5, 3.5, 4.5], [0.0, -0.8, 0.0], None)
        .wind_charge(20, [4.5, 3.5, 4.5], [0.0, -0.8, 0.0], None)
        .row([1, 1, 8], "lever dropper:east barrel")
        .items([2, 1, 8], &NINE)
        .items([3, 1, 8], &[])
        .click([1, 1, 8], &beats(32, 4, 12))
        .watch_fields(&["blocks", "inventories", "projectiles"])
        .horizon(84),
        Draft::new(
            "rng_composter_odds",
            "containers",
            "Seeded RNG: composter odds",
            [5, 5, 4],
        )
        .doc(
            "A hopper feeds wheat seeds, each with a 30% chance to raise the composter. The first \
             always counts; every later one is a roll of the world random.",
        )
        .tags(&["rng", "seed", "composter", "hopper"])
        .seed(808)
        .up([1, 1, 1], "composter hopper:down barrel")
        .items([1, 2, 1], &[])
        .items([1, 3, 1], &[])
        .row([2, 1, 1], "comp:east dust*2")
        .insert(4, [1, 3, 1], 0, "wheat_seeds", 24)
        .horizon(215),
        Draft::new(
            "rng_door_sound_draw",
            "containers",
            "Seeded RNG: what a door costs",
            [8, 3, 5],
        )
        .doc(
            "Opening a door draws once from the world random for the pitch of its creak. The \
             dropper that fires afterwards therefore picks a different slot than it would alone.",
        )
        .tags(&["rng", "seed", "dropper", "door", "sound"])
        .seed(66)
        .row([1, 1, 1], "lever dropper:east barrel")
        .items([2, 1, 1], &NINE)
        .items([3, 1, 1], &[])
        .row([5, 1, 3], "oak_door[half=lower,facing=east]")
        .row([5, 2, 3], "oak_door[half=upper,facing=east]")
        .click([1, 1, 1], &beats(8, 4, 12))
        .click([5, 1, 3], &[4, 14, 22, 30])
        .horizon(60),
        Draft::new(
            "rng_piston_sound_draw",
            "containers",
            "Seeded RNG: what a piston costs",
            [8, 3, 5],
        )
        .doc(
            "Every stroke of a piston draws once from the world random for its sound. The \
             dropper that fires afterwards picks its slot from what is left of the stream.",
        )
        .tags(&["rng", "seed", "dropper", "piston", "sound"])
        .seed(67)
        .row([1, 1, 1], "lever dropper:east barrel")
        .items([2, 1, 1], &NINE)
        .items([3, 1, 1], &[])
        .row([4, 1, 3], "lever sticky:east stone")
        .click([1, 1, 1], &beats(8, 4, 12))
        .click([4, 1, 3], &[4, 14, 22, 30])
        .horizon(60),
        Draft::new(
            "rng_piston_break_draws",
            "containers",
            "Seeded RNG: what a drop costs",
            [9, 3, 7],
        )
        .doc(
            "A piston breaks a torch. Where the drop appears takes three draws from the world random; \
             how it is thrown comes from the item's own. The dropper that fires afterwards shows how \
             many were taken.",
        )
        .tags(&["rng", "seed", "dropper", "piston", "items"])
        .seed(12)
        .row([1, 1, 1], "lever piston:east torch")
        .row([1, 1, 5], "lever dropper:east barrel")
        .items([2, 1, 5], &NINE)
        .items([3, 1, 5], &[])
        .click([1, 1, 1], &[4])
        .click([1, 1, 5], &beats(12, 4, 12))
        .watch_fields(&["blocks", "inventories"])
        .horizon(60),
    ]
}

/// An obsidian room, 11 by 7 by 9, that lets no ray out.
fn blast_room(id: &str, name: &str, doc: &str, seed: i64, watch: &[&str]) -> Draft {
    let mut plot = Draft::new(id, "explosions", name, [11, 7, 9])
        .doc(doc)
        .tags(&["tnt", "explosion", "rng", "seed"])
        .seed(seed)
        .watch_fields(watch);
    for z in 0..9 {
        plot = plot
            .row([0, 0, z], "obsidian*11")
            .row([0, 6, z], "obsidian*11");
    }
    for y in 1..6 {
        plot = plot
            .row([0, y, 0], "obsidian*11")
            .row([0, y, 8], "obsidian*11")
            .col([0, y, 0], "obsidian*9")
            .col([10, y, 0], "obsidian*9");
    }
    plot
}

/// A TNT cart parked in the middle of the room, lit from under its rail at tick
/// 4. At rest its power is exactly 4 and it draws nothing before its rays.
fn with_tnt_cart(plot: Draft) -> Draft {
    plot.row([5, 1, 4], "activator_rail[shape=east_west]")
        .entity(
            [5.5, 1.0625, 4.5],
            &format!(r#"{{id:"minecraft:tnt_minecart",{CART_REST}}}"#),
        )
        .place(4, [5, 0, 4], "rs")
        .horizon(96)
}

fn blasts() -> Vec<Draft> {
    let mut glass = with_tnt_cart(blast_room(
        "rng_tnt_cart_rays_glass",
        "Seeded blast: glass walls",
        "A TNT cart explodes at rest in a glass-lined room. All 1352 rays roll their strength \
         from the seeded world random, and the ragged holes match block for block.",
        1,
        &["blocks", "signals"],
    ));
    let mut mixed = with_tnt_cart(blast_room(
        "rng_tnt_cart_rays_mixed",
        "Seeded blast: four materials",
        "The same blast against planks, cobblestone, dirt and stone. The harder the block, the \
         more it matters which ray rolled high.",
        2,
        &["blocks", "signals"],
    ));
    let mut layers = with_tnt_cart(blast_room(
        "rng_tnt_cart_rays_layers",
        "Seeded blast: layered walls",
        "Walls two thick, dirt over stone. A ray pays for the first layer before it reaches the \
         second, so the crater behind is a sharper test of the attenuation.",
        3,
        &["blocks", "signals"],
    ));
    for y in 1..=4 {
        glass = glass
            .col([2, y, 1], "glass*7")
            .col([8, y, 1], "glass*7")
            .row([3, y, 1], "glass*5")
            .row([3, y, 7], "glass*5");
        mixed = mixed
            .col([3, y, 2], "oak_planks*5")
            .col([7, y, 2], "cobblestone*5")
            .row([3, y, 1], "dirt*5")
            .row([3, y, 7], "stone*5");
        layers = layers
            .col([3, y, 1], "dirt*7")
            .col([2, y, 1], "stone*7")
            .col([7, y, 1], "dirt*7")
            .col([8, y, 1], "stone*7");
    }
    let mut hop = blast_room(
        "tnt_prime_hop_seeded",
        "Lit TNT hops",
        "Lit TNT jumps 0.2 up and 0.02 sideways, at an angle that is the first draw it makes. \
         With the seed known, its whole path to the fuse's end is too.",
        99,
        &["blocks", "bodies"],
    )
    .row([5, 1, 4], "tnt")
    .place(4, [5, 0, 4], "rs")
    .is(5, [5, 1, 4], "air")
    .is(90, [1, 1, 4], "obsidian")
    .horizon(90);
    let mut lit = blast_room(
        "rng_tnt_block_rays",
        "Seeded blast: lit TNT",
        "A TNT block lit between stone and cobblestone. Its hop spends a draw before the rays do, which \
         shifts every roll after it.",
        100,
        &["blocks", "signals"],
    )
    .row([5, 1, 4], "tnt")
    .place(4, [5, 0, 4], "rs")
    .is(5, [5, 1, 4], "air")
    .horizon(96);
    let mut chain = blast_room(
        "tnt_chain_random_fuse",
        "TNT sets off TNT",
        "TNT caught in a blast is lit, not destroyed, with a random fuse of 10 to 29 ticks. The \
         glass beside the second charge goes when that one explodes.",
        101,
        &["blocks", "signals"],
    )
    .row([2, 1, 4], "tnt")
    .row([6, 1, 4], "tnt")
    .row([9, 1, 4], "glass")
    .row([9, 2, 4], "glass")
    .place(4, [2, 0, 4], "rs")
    .is(5, [2, 1, 4], "air")
    .is(80, [6, 1, 4], "tnt")
    .is(120, [6, 1, 4], "air")
    .horizon(125);
    for y in 1..=2 {
        hop = hop.col([1, y, 1], "obsidian*7");
        lit = lit
            .col([3, y, 1], "cobblestone*7")
            .col([7, y, 1], "stone*7");
        chain = chain
            .row([1, y, 1], "obsidian*9")
            .row([1, y, 7], "obsidian*9");
    }
    vec![glass, mixed, layers, hop, lit, chain]
}

// ---------------------------------------------------------------------------
// (b) Comparator update detectors and instant wires
// ---------------------------------------------------------------------------

fn update_detectors() -> Vec<Draft> {
    // A cake read through a block, eaten away two cells from the comparator:
    // nothing tells the comparator, which goes on showing 14.
    let stale = |id: &str, name: &str, doc: &str| {
        Draft::new(id, "diodes", name, [8, 3, 6])
            .doc(doc)
            .tags(&["comparator", "cud", "update-order"])
            .row([1, 1, 1], "cake stone comp:east dust*2 lamp")
            .dig(4, [1, 1, 1])
            .is(3, [4, 1, 1], &wire(14))
            .is(11, [4, 1, 1], &wire(14))
    };
    vec![
        stale(
            "cud_chest_insert",
            "CUD: chest beside it",
            "A comparator reads a cake through a block. Removing the cake does not update it, so \
             it goes on showing 14 until a chest beside it changes: a comparator update detector.",
        )
        .row([3, 1, 2], "chest[facing=south,type=single]")
        .items([3, 1, 2], &[])
        .insert(12, [3, 1, 2], 0, "stone", 1)
        .is(20, [4, 1, 1], &wire(0))
        .horizon(24),
        stale(
            "cud_through_block",
            "CUD: chest behind a block",
            "Containers also announce themselves through one solid block, so a chest two cells \
             from a stale comparator is still enough to wake it. One in line with its front is not.",
        )
        .row([3, 1, 2], "stone")
        .row([3, 1, 3], "chest[facing=south,type=single]")
        .row([6, 1, 3], "chest[facing=south,type=single]")
        .items([3, 1, 3], &[])
        .items([6, 1, 3], &[])
        .insert(12, [6, 1, 3], 0, "stone", 1)
        .insert(20, [3, 1, 3], 0, "stone", 1)
        .is(18, [4, 1, 1], &wire(14))
        .is(26, [4, 1, 1], &wire(0))
        .horizon(30),
        stale(
            "cud_hopper_passes_item",
            "CUD: an item goes by",
            "One item running through a hopper beside a stale comparator wakes it, though the \
             hopper is not what the comparator reads.",
        )
        .row([3, 1, 2], "hopper:south")
        .row([3, 1, 3], "barrel")
        .row([3, 2, 2], "barrel")
        .items([3, 1, 2], &[])
        .items([3, 1, 3], &[])
        .items([3, 2, 2], &[])
        .insert(12, [3, 2, 2], 0, "stone", 1)
        .is(30, [4, 1, 1], &wire(0))
        .horizon(40),
        Draft::new("cud_piston_moves_composter", "diodes", "CUD: composter pushed off", [8, 3, 6])
            .doc(
                "A piston carries a full composter out from behind the block a comparator reads \
                 it through. The comparator misses the departure, wakes when a barrel beside it \
                 changes, and hears the composter come home.",
            )
            .tags(&["comparator", "cud", "piston"])
            .row([1, 1, 2], "composter[level=8] stone comp:east dust*2 lamp")
            .row([1, 1, 3], "sticky:north")
            .row([0, 1, 3], "lever")
            .row([3, 1, 3], "barrel")
            .items([3, 1, 3], &[])
            .click([0, 1, 3], &[4, 28])
            .insert(16, [3, 1, 3], 0, "stone", 1)
            .is(3, [4, 1, 2], &wire(8))
            .is(14, [4, 1, 2], &wire(8))
            .is(24, [4, 1, 2], &wire(0))
            .is(40, [4, 1, 2], &wire(8))
            .horizon(44),
        Draft::new("cud_subtract_side", "diodes", "CUD: stale subtraction", [8, 3, 6])
            .doc(
                "The same staleness in subtract mode with a live side input. The side changing \
                 re-reads everything, so the missed removal shows up as part of the next sum.",
            )
            .tags(&["comparator", "cud", "subtract"])
            .row([1, 1, 1], "composter[level=8] stone comp:east:sub dust*2 lamp")
            .col([3, 1, 2], "comp:north")
            .dig(4, [1, 1, 1])
            .place(14, [3, 1, 3], "composter[level=3]")
            .is(12, [4, 1, 1], &wire(8))
            .is(20, [4, 1, 1], &wire(0))
            .horizon(24),
        Draft::new("cud_observer_latch", "diodes", "CUD resets itself", [9, 3, 6])
            .doc(
                "The comparator's stale 14 holds a sticky piston out. The wake-up drops it, and \
                 the retracting piston carries a composter back into view, which re-arms the detector.",
            )
            .tags(&["comparator", "cud", "piston"])
            .row([1, 1, 2], "composter[level=8] stone comp:east dust rep:east sticky:east stone")
            .row([3, 1, 3], "barrel")
            .items([3, 1, 3], &[])
            .dig(8, [1, 1, 2])
            .insert(20, [3, 1, 3], 0, "stone", 1)
            .place(34, [1, 1, 2], "composter[level=8]")
            .is(18, [6, 1, 2], "sticky_piston[extended=true]")
            .is(32, [6, 1, 2], "sticky_piston[extended=false]")
            .is(46, [6, 1, 2], "sticky_piston[extended=true]")
            .horizon(48),
        Draft::new("comparator_click_mode", "diodes", "Clicking a comparator", [7, 2, 5])
            .doc(
                "A click switches a comparator between comparing and subtracting, and its output \
                 changes with it: 8 against 3 gives 8 or 5.",
            )
            .tags(&["comparator", "subtract"])
            .row([1, 1, 1], "composter[level=8] comp:east dust*2 lamp")
            .row([2, 1, 2], "comp:north")
            .row([2, 1, 3], "composter[level=3]")
            .click([2, 1, 1], &[4, 14])
            .is(3, [3, 1, 1], &wire(8))
            .is(12, [3, 1, 1], &wire(5))
            .is(22, [3, 1, 1], &wire(8))
            .horizon(26),
    ]
}

fn instant_wires() -> Vec<Draft> {
    let rail = "powered_rail[shape=east_west]";
    let mut column = Draft::new(
        "instant_bubble_column",
        "observers",
        "Bubble column as a wire",
        [6, 12, 5],
    )
    .doc(
        "Soul sand pushed under nine blocks of still water turns the whole column to bubbles at \
         once. An observer at the top sees it on the same tick as one at the bottom.",
    )
    .tags(&["observer", "fluids", "instant-wire", "piston"])
    .row([2, 1, 2], "sticky:east soul_sand")
    .row([1, 1, 2], "lever")
    .row([4, 1, 2], "stone");
    for y in 1..=10 {
        column = column.row([4, y, 1], "glass").row([4, y, 3], "glass").row(
            [5, y, 2],
            if y == 2 || y == 10 {
                "obs:east"
            } else {
                "glass"
            },
        );
        if y > 1 {
            column = column
                .row([3, y, 2], "glass")
                .row([4, y, 2], "water[level=0]");
        }
    }
    vec![
        Draft::new(
            "instant_repeater_falling_edge",
            "pistons",
            "Instant wire of five pistons",
            [13, 2, 5],
        )
        .doc(
            "Five sticky pistons each hold out a redstone block that powers the next. A block \
             that starts to move stops powering at once, so letting go of the lever pulls all \
             five back in one tick. Pushing them out again takes three ticks a stage.",
        )
        .tags(&["piston", "zero-tick", "instant-wire"])
        .row(
            [0, 1, 1],
            "lever[face=floor,powered=true] sticky_piston[facing=east,extended=true] \
             piston_head[facing=east,type=sticky] rs sticky_piston[facing=south,extended=true]",
        )
        .col([4, 1, 2], "piston_head[facing=south,type=sticky] rs")
        .row(
            [5, 1, 3],
            "sticky_piston[facing=east,extended=true] piston_head[facing=east,type=sticky] rs \
             sticky_piston[facing=north,extended=true]",
        )
        .row([8, 1, 2], "piston_head[facing=north,type=sticky]")
        .row(
            [8, 1, 1],
            "rs sticky_piston[facing=east,extended=true] piston_head[facing=east,type=sticky] \
             rs lamp[lit=true]",
        )
        .click([0, 1, 1], &[4, 24])
        .is(3, [9, 1, 1], "sticky_piston[extended=true]")
        .is(12, [1, 1, 1], "sticky_piston[extended=false]")
        .is(12, [9, 1, 1], "sticky_piston[extended=false]")
        .is(12, [12, 1, 1], "redstone_lamp[lit=false]")
        .is(48, [9, 1, 1], "sticky_piston[extended=true]")
        .horizon(52),
        Draft::new(
            "instant_dust_uncut",
            "pistons",
            "Dust joined on the instant",
            [8, 4, 6],
        )
        .doc(
            "A block over the lower dust cuts a step. A sticky piston pulling it away joins the \
             step the moment the block starts to move; pushing it back cuts only when it lands.",
        )
        .tags(&["piston", "dust", "instant-wire", "zero-tick"])
        .row([0, 1, 1], "lever dust stone")
        .row([2, 2, 1], "dust dust[power=0]")
        .row([3, 1, 1], "stone")
        .row([4, 2, 1], "lamp")
        .row([1, 2, 1], "stone")
        .col(
            [1, 2, 2],
            "piston_head[facing=north,type=sticky] sticky_piston[facing=north,extended=true]",
        )
        .row([0, 2, 3], "lever[face=floor,powered=true]")
        .row([0, 1, 3], "stone")
        .click([0, 1, 1], &[2])
        .click([0, 2, 3], &[10, 26])
        .is(9, [2, 2, 1], &wire(0))
        .is(13, [2, 2, 1], &wire(14))
        .is(40, [2, 2, 1], &wire(0))
        .horizon(44),
        Draft::new(
            "instant_rail_wire",
            "observers",
            "Powered rail as a wire",
            [13, 2, 4],
        )
        .doc(
            "Power runs down a line of powered rails within one tick, to the eighth rail past the \
             one that is fed and no further. Observers along it all fire together.",
        )
        .tags(&["observer", "rail", "instant-wire"])
        .row([0, 1, 1], &format!("lever {rail}*11"))
        .row(
            [1, 1, 2],
            "obs:south . . . obs:south . . . obs:south obs:south",
        )
        .row([1, 1, 3], "lamp . . . lamp . . . lamp")
        .click([0, 1, 1], &[4, 20])
        .is(5, [9, 1, 1], "powered_rail[powered=true]")
        .is(5, [10, 1, 1], "powered_rail[powered=false]")
        .is(8, [9, 1, 3], "redstone_lamp[lit=true]")
        .is(7, [10, 1, 2], "observer[powered=false]")
        .is(24, [9, 1, 1], "powered_rail[powered=false]")
        .horizon(34),
        column
            .click([1, 1, 2], &[4, 60])
            .is(29, [5, 2, 2], "observer[powered=true]")
            .is(29, [5, 10, 2], "observer[powered=true]")
            .is(3, [4, 10, 2], "water[level=0]")
            .horizon(100),
        Draft::new(
            "lever_on_piston",
            "pistons",
            "Levers mounted on pistons",
            [7, 3, 7],
        )
        .doc(
            "A lever needs a full face behind it. The side of a piston is not one once it \
                 extends, so a lever there comes off the moment it works. The back always is, \
                 and the lever on it stays through both strokes.",
        )
        .tags(&["piston", "lever", "support"])
        .row([2, 1, 2], "sticky:east stone")
        .row([2, 1, 1], "wlever:north")
        .row([1, 1, 5], "wlever:west sticky:east stone")
        .click([2, 1, 1], &[4])
        .click([1, 1, 5], &[4, 16])
        .is(30, [2, 1, 1], "air")
        .is(30, [1, 1, 5], "lever[powered=false]")
        .horizon(34),
    ]
}

// ---------------------------------------------------------------------------
// (c) Shulker boxes
// ---------------------------------------------------------------------------

/// A shulker box as an item in `slot`, holding `(slot, item, count)`.
fn boxed(slot: u8, colour: &str, inside: &[(u8, &str, u8)]) -> String {
    let inside: Vec<String> = inside
        .iter()
        .map(|(slot, id, n)| format!("{{slot:{slot},item:{{id:\"minecraft:{id}\",count:{n}}}}}"))
        .collect();
    format!(
        "{{Slot:{slot}b,id:\"minecraft:{colour}_shulker_box\",count:1,\
         components:{{\"minecraft:container\":[{}]}}}}",
        inside.join(",")
    )
}

fn held(stacks: &[String]) -> String {
    format!("{{Items:[{}]}}", stacks.join(","))
}

fn shulkers() -> Vec<Draft> {
    let two = [(0, "stone", 32), (13, "diamond", 5)];
    vec![
        Draft::new(
            "shulker_dispense_facing",
            "containers",
            "Shulker: which way it faces",
            [10, 6, 5],
        )
        .doc(
            "A dispensed shulker box opens upward if there is a block under it, and otherwise \
             away from the dispenser. Its contents arrive with it.",
        )
        .tags(&["shulker", "dispenser"])
        .as_authored()
        .row([1, 1, 2], "dispenser:east")
        .nbt([1, 1, 2], &held(&[boxed(0, "white", &two)]))
        .up([4, 1, 2], "stone stone dispenser:east")
        .nbt([4, 3, 2], &held(&[boxed(0, "red", &two)]))
        .up([8, 1, 2], "glass . . dispenser:down")
        .nbt([8, 4, 2], &held(&[boxed(0, "blue", &two)]))
        .pulse(4, [1, 2, 2], 2)
        .pulse(4, [4, 4, 2], 2)
        .pulse(4, [8, 5, 2], 2)
        .is(12, [2, 1, 2], "white_shulker_box[facing=up]")
        .is(12, [5, 3, 2], "red_shulker_box[facing=east]")
        .is(12, [8, 3, 2], "blue_shulker_box[facing=down]")
        .check(
            r#"{"tick":12,"expect":"items","region":[[2,1,2],[2,1,2]],"items":{"minecraft:stone":32,"minecraft:diamond":5}}"#,
        )
        .horizon(16),
        Draft::new(
            "shulker_dispense_blocked",
            "containers",
            "Shulker: no room to place",
            [6, 3, 4],
        )
        .doc(
            "With a block in front the shulker box stays in the dispenser; it is never thrown. \
             Once the way is clear the next pulse sets it down.",
        )
        .tags(&["shulker", "dispenser"])
        .as_authored()
        .row([1, 1, 1], "dispenser:east stone")
        .nbt([1, 1, 1], &held(&[boxed(0, "white", &two)]))
        .pulse(4, [1, 2, 1], 2)
        .dig(14, [2, 1, 1])
        .pulse(18, [1, 2, 1], 2)
        .watch_fields(&["blocks", "signals", "inventories", "items"])
        .is(12, [2, 1, 1], "stone")
        .is(26, [2, 1, 1], "white_shulker_box[facing=up]")
        .horizon(30),
        Draft::new(
            "shulker_piston_break",
            "containers",
            "Shulker: broken by a piston",
            [8, 3, 5],
        )
        .doc(
            "A piston breaks the shulker box it would push. The box drops as one item with its \
             contents still inside.",
        )
        .tags(&["shulker", "piston", "rng", "seed"])
        .seed(5150)
        .as_authored()
        .row([1, 1, 2], "dispenser:east")
        .nbt([1, 1, 2], &held(&[boxed(0, "white", &two)]))
        .row([2, 1, 1], "piston:south")
        .pulse(4, [0, 1, 2], 2)
        .pulse(16, [3, 1, 1], 6)
        .watch_fields(&["blocks", "inventories"])
        .is(12, [2, 1, 2], "white_shulker_box[facing=up]")
        .is(20, [2, 1, 2], "piston_head[facing=south]")
        .check(
            r#"{"tick":36,"expect":"entities","entities":[{"item":"minecraft:white_shulker_box","region":[[0,0,0],[7,2,4]],"count":1,"with_contents":[{"id":"minecraft:stone","count":32},{"id":"minecraft:diamond","count":5}]}]}"#,
        )
        .horizon(50),
        Draft::new(
            "shulker_pack_and_ship",
            "containers",
            "Shulker: filled, broken, collected",
            [8, 6, 6],
        )
        .doc(
            "A hopper fills a freshly placed box while a comparator watches it. A piston then \
             breaks the box, and the hopper line under the piston's way collects it, full.",
        )
        .tags(&["shulker", "piston", "hopper", "comparator", "rng", "seed"])
        .seed(5151)
        .as_authored()
        .row([1, 2, 2], "dispenser:east")
        .row([1, 1, 2], "stone")
        .nbt([1, 2, 2], &held(&[boxed(0, "white", &[])]))
        .row([2, 1, 2], "glass")
        .row([2, 3, 2], "hopper:down")
        .items([2, 3, 2], &[(0, "stone", 6)])
        .row([3, 1, 2], "stone*3")
        .row([3, 2, 2], "comp:east dust lamp")
        .row([2, 1, 1], "stone")
        .row([2, 2, 1], "piston:south")
        .col([2, 1, 3], "hopper:south hopper:south barrel")
        .items([2, 1, 3], &[])
        .items([2, 1, 4], &[])
        .items([2, 1, 5], &[])
        .row([1, 2, 3], "glass . glass")
        .row([1, 2, 4], "glass . glass")
        .row([2, 2, 5], "glass")
        .pulse(4, [0, 2, 2], 2)
        .pulse(76, [1, 2, 1], 6)
        .watch_fields(&["blocks", "signals", "inventories"])
        .is(70, [5, 2, 2], "redstone_lamp[lit=true]")
        .check(
            r#"{"tick":70,"expect":"items","region":[[2,2,2],[2,2,2]],"items":{"minecraft:stone":6}}"#,
        )
        .horizon(140),
        Draft::new(
            "shulker_refuses_shulker",
            "containers",
            "Shulker: no box in a box",
            [8, 5, 4],
        )
        .doc(
            "Neither a hopper nor a dropper can put a shulker box into a shulker box. Both go on \
             to deliver the ordinary items behind it.",
        )
        .tags(&["shulker", "hopper", "dropper"])
        .as_authored()
        .row([1, 1, 1], "dispenser:east")
        .nbt([1, 1, 1], &held(&[boxed(0, "white", &[])]))
        .row([2, 2, 1], "hopper:down")
        .nbt(
            [2, 2, 1],
            &held(&[
                boxed(0, "red", &two),
                "{Slot:1b,id:\"minecraft:stone\",count:3}".to_string(),
            ]),
        )
        .row([3, 1, 1], "dropper:west")
        .nbt([3, 1, 1], &held(&[boxed(0, "blue", &two)]))
        .pulse(4, [0, 1, 1], 2)
        .pulse(50, [4, 1, 1], 2)
        .insert(60, [3, 1, 1], 0, "diamond", 1)
        .pulse(64, [4, 1, 1], 2)
        .check(
            r#"{"tick":76,"expect":"items","region":[[2,1,1],[2,1,1]],"items":{"minecraft:stone":3,"minecraft:diamond":1}}"#,
        )
        .horizon(78),
        Draft::new(
            "shulker_sticky_piston_leaves_it",
            "containers",
            "Shulker: not pulled",
            [8, 3, 4],
        )
        .doc(
            "A sticky piston coming back leaves a shulker box where it is: a block it would break \
             by pushing is one it cannot pull.",
        )
        .tags(&["shulker", "piston", "observer"])
        .as_authored()
        .row([1, 1, 1], "lever sticky:east . . dispenser:west")
        .nbt([5, 1, 1], &held(&[boxed(0, "white", &two)]))
        .row([4, 1, 2], "obs:south")
        .row([4, 1, 3], "lamp")
        .click([1, 1, 1], &[4, 24])
        .pulse(12, [6, 1, 1], 2)
        .is(22, [4, 1, 1], "white_shulker_box[facing=up]")
        .is(32, [2, 1, 1], "sticky_piston[extended=false]")
        .is(32, [4, 1, 1], "white_shulker_box[facing=up]")
        .horizon(36),
        Draft::new(
            "shulker_two_colours_seeded",
            "containers",
            "Shulker: two boxes, one slot drawn",
            [8, 3, 5],
        )
        .doc(
            "Two boxes share a dispenser. The seed says which is placed first; a piston breaks it \
             and the next pulse has only the other one left to draw.",
        )
        .tags(&["shulker", "piston", "rng", "seed"])
        .seed(5153)
        .as_authored()
        .row([1, 1, 2], "dispenser:east")
        .nbt(
            [1, 1, 2],
            &held(&[boxed(2, "red", &two), boxed(6, "blue", &[(4, "coal", 9)])]),
        )
        .row([2, 1, 1], "piston:south")
        .pulse(4, [0, 1, 2], 2)
        .pulse(14, [3, 1, 1], 4)
        .pulse(30, [0, 1, 2], 2)
        .watch_fields(&["blocks", "inventories"])
        .horizon(50),
    ]
}

// ---------------------------------------------------------------------------
// (d) Honey, slime and flying machines
// ---------------------------------------------------------------------------

fn transport() -> Vec<Draft> {
    let lanes = |id: &str, clicks: &[u64], name: &str, doc: &str| {
        let mut plot = Draft::new(id, "entities", name, [12, 6, 9])
            .doc(doc)
            .tags(&["piston", "honey", "slime"])
            .horizon(50);
        // Off the floor, which honey and slime would take along.
        for (x, z, block) in [
            (1, 1, "honey_block"),
            (2, 4, "slime_block"),
            (3, 7, "stone"),
        ] {
            plot = plot
                .row([x, 1, z], "stone")
                .row([x, 2, z], &format!("lever sticky:east {block}"))
                .click([x, 2, z], clicks);
        }
        plot
    };
    let mut on_top = lanes(
        "honey_carries_items",
        &[14],
        "Riding honey, slime and stone",
        "An item lying on a honey block goes with it when a piston pushes the block. On slime or \
         stone it stays behind and drops onto the piston's arm.",
    )
    .seed(1)
    .watch_fields(&["blocks", "items"]);
    let mut in_front = lanes(
        "honey_pushes_items",
        &[14, 30],
        "Shoved by honey, slime and stone",
        "An item in the way of a pushed block is moved along. Slime throws it a full block a \
         tick; honey and stone only set it down in front.",
    )
    .seed(1)
    .watch_fields(&["blocks", "items"]);
    for (x, z) in [(3, 1), (4, 4), (5, 7)] {
        let (east, south) = (f64::from(x) + 0.5, f64::from(z) + 0.5);
        on_top = on_top.drop_item(2, [east, 3.0, south], "iron_ingot", 1);
        in_front = in_front.row([x + 1, 1, z], "obsidian*3").drop_item(
            2,
            [east + 1.0, 2.0, south],
            "iron_ingot",
            1,
        );
    }
    let stands = lanes(
        "honey_carries_stands",
        &[14, 30],
        "Armor stands on honey and slime",
        "Honey drags along whatever stands on it, armor stands included. The stands on slime and \
         stone stay in place and fall when the block has gone.",
    )
    .watch_fields(&["blocks", "bodies"])
    .entity([3.5, 2.9375, 1.5], GRAVITY_STAND)
    .entity([4.5, 3.0, 4.5], GRAVITY_STAND)
    .entity([5.5, 3.0, 7.5], GRAVITY_STAND);

    let mut lift = Draft::new(
        "slime_lift_items",
        "entities",
        "Lifted by slime, honey and stone",
        [10, 10, 4],
    )
    .doc(
        "The same three blocks pushed upward under an item. Slime launches it, honey keeps hold \
         of it, stone raises it one cell.",
    )
    .tags(&["piston", "honey", "slime"])
    .seed(1)
    .watch_fields(&["blocks", "items"])
    .horizon(60);
    for (x, block) in [(1, "slime_block"), (4, "honey_block"), (7, "stone")] {
        lift = lift
            .up([x, 1, 1], &format!("sticky:up {block}"))
            .row([x, 1, 2], "lever")
            .drop_item(2, [f64::from(x) + 0.5, 3.0, 1.5], "gold_ingot", 1)
            .click([x, 1, 2], &[16, 34]);
    }

    // The one-way machine of `flyer_slime`, stopped by `stop` at its east end.
    let flyer = |id: &str, name: &str, doc: &str, front: &str, output: &str, stop: &str| {
        let mut plot = Draft::new(id, "pistons", name, [13, 5, 5])
            .doc(doc)
            .tags(&["piston", "observer", "flying-machine"])
            .as_authored()
            .row([0, 2, 1], &format!("slime_block piston:east {front}"))
            .row([0, 2, 2], &format!("slime_block sticky:west {front}"))
            .row([0, 3, 1], "obs:down")
            .row([2, 3, 2], output)
            .pulse(4, [1, 1, 1], 3);
        for y in 1..4 {
            plot = plot.col([11, y, 0], &format!("{stop}*4"));
        }
        plot
    };
    let ship = |id: &str, stop: &str, name: &str, doc: &str| {
        flyer(id, name, doc, "slime_block", "obs:down", stop)
    };
    vec![
        on_top,
        in_front,
        stands,
        lift,
        ship(
            "flyer_docks_at_barrels",
            "barrel",
            "Flying machine docks at barrels",
            "Barrels have block entities, and no piston moves those. They stop a flying machine \
             as well as obsidian does.",
        )
        .is(88, [10, 2, 1], "slime_block")
        .horizon(90),
        ship(
            "flyer_dock_counts_arrival",
            "obsidian",
            "Dock counts arrivals",
            "An observer in the dock wall sees the machine arrive and toggles a copper bulb, \
             which stays lit when the machine has come to rest.",
        )
        .row([11, 2, 1], "obs:east copper_bulb")
        .is(3, [12, 2, 1], "copper_bulb[lit=false]")
        .is(90, [12, 2, 1], "copper_bulb[lit=true,powered=false]")
        .horizon(100),
        flyer(
            "flyer_honey_cargo",
            "Flying machine with cargo",
            "The honey-fronted machine carries an item lying on its front, starting and stopping \
             with it at every step.",
            "honey_block",
            "obs:west",
            "obsidian",
        )
        .drop_item(1, [2.5, 3.0, 1.5], "diamond", 1)
        .seed(1)
        .watch_fields(&["blocks", "items"])
        .horizon(90),
    ]
}

// ---------------------------------------------------------------------------
// (e) Sculk
// ---------------------------------------------------------------------------

/// A closed `white_wool` box around the plot, so it hears only itself.
fn wool_box(id: &str, name: &str, size: [i32; 3], doc: &str) -> Draft {
    let [w, h, d] = size;
    let mut plot = Draft::new(id, "sculk", name, size)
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

/// Stock the dropper at `at` so a comparator reads exactly `level` from it.
fn stock(mut plot: Draft, at: [i32; 3], level: u32) -> Draft {
    // The level is `floor(fullness * 14) + 1`, over nine slots of 64.
    let mut left = ((level - 1) * 576).div_ceil(14).max(1);
    let mut slot = 0;
    while left > 0 {
        let count = left.min(64);
        plot = plot.insert(2, at, slot, "stone", count as u8);
        left -= count;
        slot += 1;
    }
    plot
}

/// A source at the west end, three sensors at the east: one calibrated to
/// `freq` (north), one to `other` (south) and between them a plain one whose
/// comparator writes the frequency on dust.
fn ears(id: &str, name: &str, doc: &str, freq: u32, other: u32) -> Draft {
    let calibrated = "calibrated_sculk_sensor[facing=west] comp:west dropper:up";
    let plot = wool_box(id, name, [11, 5, 7], doc)
        .tags(&["comparator", "frequency"])
        .row([5, 1, 2], calibrated)
        .row([5, 1, 4], calibrated)
        .row([5, 1, 3], "sculk_sensor comp:east dust")
        .items([7, 1, 2], &[])
        .items([7, 1, 4], &[]);
    stock(stock(plot, [7, 1, 2], freq), [7, 1, 4], other)
}

/// At `tick` the event was heard as `freq` by the plain sensor and by the one
/// tuned to it, and not by the other.
fn heard(plot: Draft, tick: u64, freq: u8) -> Draft {
    plot.is(tick, [7, 1, 3], &wire(freq))
        .is(
            tick,
            [5, 1, 2],
            "calibrated_sculk_sensor[sculk_sensor_phase=active]",
        )
        .is(
            tick,
            [5, 1, 4],
            "calibrated_sculk_sensor[sculk_sensor_phase=inactive]",
        )
}

fn silent(plot: Draft, tick: u64) -> Draft {
    plot.is(tick, [5, 1, 3], "sculk_sensor[sculk_sensor_phase=inactive]")
        .is(
            tick,
            [5, 1, 2],
            "calibrated_sculk_sensor[sculk_sensor_phase=inactive]",
        )
        .is(
            tick,
            [5, 1, 4],
            "calibrated_sculk_sensor[sculk_sensor_phase=inactive]",
        )
}

fn frequencies() -> Vec<Draft> {
    let water_cell = |plot: Draft| {
        plot.row([2, 1, 2], "glass")
            .row([2, 1, 4], "glass")
            .row([3, 1, 3], "glass")
    };
    vec![
        heard(
            ears(
                "sculk_freq2_item_lands",
                "Sculk 2: an item lands",
                "A dropped item hitting the floor is heard at frequency 2, like any landing.",
                2,
                3,
            )
            .drop_item(10, [2.5, 3.0, 3.5], "iron_ingot", 1),
            26,
            2,
        )
        .horizon(70),
        silent(
            ears(
                "sculk_wool_item_lands_silent",
                "Sculk: wool lands unheard",
                "Dropped wool lands without a sound a sensor can hear.",
                2,
                3,
            )
            .drop_item(10, [2.5, 3.0, 3.5], "white_wool", 1),
            26,
        )
        .horizon(50),
        heard(
            ears(
                "sculk_freq3_arrow_then_2",
                "Sculk 3, then 2: an arrow",
                "An arrow is heard at 3 on its first tick in flight and at 2 when it buries itself. \
                 The plain sensor takes the first and is busy for the second; the one tuned to 2 \
                 waits for it.",
                2,
                1,
            )
            .row([2, 1, 3], "stone")
            .arrow(10, [2.5, 3.5, 3.5], [0.0, -0.6, 0.0], None),
            22,
            3,
        )
        .horizon(60),
        heard(
            ears(
                "sculk_freq10_fence_gate",
                "Sculk 10 and 9: fence gate",
                "A fence gate opening is frequency 10 and closing is 9.",
                10,
                9,
            )
            .row([2, 1, 3], "oak_fence_gate[facing=south]")
            .click([2, 1, 3], &[10, 60]),
            17,
            10,
        )
        .is(67, [7, 1, 3], &wire(9))
        .is(67, [5, 1, 4], "calibrated_sculk_sensor[sculk_sensor_phase=active]")
        .horizon(105),
        heard(
            ears(
                "sculk_freq10_plate",
                "Sculk 10: pressure plate",
                "A pressure plate going down is frequency 10. The armor stand on it never leaves, \
                 so there is no second event.",
                10,
                9,
            )
            .row([2, 1, 3], "stone_pressure_plate")
            .act(r#"{"tick":10,"stand":[2,1,3]}"#),
            17,
            10,
        )
        .horizon(60),
        heard(
            ears(
                "sculk_freq10_dispenser_empty",
                "Sculk 10: empty dispenser",
                "An empty dispenser that clicks is heard at frequency 10.",
                10,
                9,
            )
            .row([2, 1, 3], "dispenser:up")
            .items([2, 1, 3], &[])
            .pulse(10, [1, 1, 3], 2),
            22,
            10,
        )
        .horizon(60),
        ears(
            "sculk_freq12_piston_breaks",
            "Sculk 12: a block breaks",
            "A piston breaking a torch makes two events on one tick: its own stroke, 10, and the \
             torch, 12. The sensor keeps whichever happened closer to it.",
            12,
            13,
        )
        .row([2, 1, 3], "piston:east torch")
        .place(10, [1, 1, 3], "rs")
        .is(17, [5, 1, 4], "calibrated_sculk_sensor[sculk_sensor_phase=inactive]")
        .horizon(60),
        ears(
            "sculk_carpet_breaks_silent",
            "Sculk: carpet breaks unheard",
            "Carpet dampens its own vibrations, so when a piston breaks one only the piston \
             is heard.",
            12,
            13,
        )
        .row([2, 1, 3], "piston:east white_carpet")
        .place(10, [1, 1, 3], "rs")
        .is(17, [7, 1, 3], &wire(10))
        .is(17, [5, 1, 2], "calibrated_sculk_sensor[sculk_sensor_phase=inactive]")
        .horizon(60),
        water_cell(heard(
            ears(
                "sculk_freq13_water_placed",
                "Sculk 13: water placed",
                "A dispenser emptying a water bucket is heard at frequency 13, as placing a block is.",
                13,
                12,
            )
            .row([1, 1, 3], "dispenser:east")
            .items([1, 1, 3], &[(0, "water_bucket", 1)])
            .pulse(10, [1, 2, 3], 2),
            21,
            13,
        ))
        .horizon(60),
        water_cell(heard(
            ears(
                "sculk_freq12_water_taken",
                "Sculk 12: water taken",
                "A dispenser filling a bucket from a source is heard at frequency 12, as breaking \
                 a block is.",
                12,
                13,
            )
            .row([1, 1, 3], "dispenser:east water[level=0]")
            .items([1, 1, 3], &[(0, "bucket", 1)])
            .pulse(10, [1, 2, 3], 2),
            21,
            12,
        ))
        .horizon(60),
        heard(
            ears(
                "sculk_freq13_shulker_placed",
                "Sculk 13: shulker box placed",
                "A dispenser setting down a shulker box places a block, frequency 13.",
                13,
                12,
            )
            .row([1, 1, 3], "dispenser:east")
            .nbt([1, 1, 3], &held(&[boxed(0, "white", &[])]))
            .pulse(10, [1, 2, 3], 2),
            21,
            13,
        )
        .horizon(60),
        ears(
            "sculk_freq11_composter",
            "Sculk 11: composter fills",
            "A hopper raising a composter's level is a block change, frequency 11. A pumpkin pie \
             always raises it.",
            11,
            10,
        )
        .up([2, 1, 3], "composter hopper:down")
        .items([2, 2, 3], &[])
        .insert(10, [2, 2, 3], 0, "pumpkin_pie", 1)
        .is(20, [7, 1, 3], &wire(11))
        .horizon(60),
        heard(
            ears(
                "sculk_freq10_bulbless_note",
                "Sculk 10: powered note block",
                "A note block played by redstone is heard at frequency 10. Taking the power away \
                 plays nothing.",
                10,
                9,
            )
            .row([2, 1, 3], "note_block")
            .place(10, [1, 1, 3], "rs")
            .dig(60, [1, 1, 3]),
            17,
            10,
        )
        .is(68, [5, 1, 3], "sculk_sensor[sculk_sensor_phase=inactive]")
        .horizon(80),
        silent(
            ears(
                "sculk_silent_components",
                "Sculk: what makes no vibration",
                "Lamps, bulbs, repeaters and torches all change without a vibration, clicked or \
                 powered.",
                10,
                11,
            )
            .row([1, 1, 1], "rep:east lamp copper_bulb")
            .row([1, 1, 5], "stone wtorch:east")
            .click([1, 1, 1], &[8, 14])
            .place(20, [3, 2, 1], "rs")
            .place(20, [1, 1, 5], "rs")
            .dig(30, [3, 2, 1])
            .place(30, [1, 1, 5], "stone")
            .is(28, [3, 1, 1], "copper_bulb[lit=true]")
            .is(28, [2, 1, 5], "redstone_wall_torch[lit=false]")
            .place(20, [2, 2, 1], "rs")
            .dig(30, [2, 2, 1]),
            18,
        )
        .is(44, [5, 1, 3], "sculk_sensor[sculk_sensor_phase=inactive]")
        .horizon(50),
        ears(
            "sculk_freq2_falling_sand",
            "Sculk: sand lands",
            "Sand falling two cells is heard when it lands, at 2. Turning back into a block is not \
             a second vibration: nothing is heard at 13.",
            2,
            13,
        )
        .place(10, [2, 3, 3], "sand")
        .is(40, [2, 1, 3], "sand")
        .is(30, [7, 1, 3], &wire(2))
        .is(30, [5, 1, 4], "calibrated_sculk_sensor[sculk_sensor_phase=inactive]")
        .horizon(70),
        ears(
            "sculk_freq11_jukebox",
            "Sculk 11: a record goes in",
            "A hopper puts a record in a jukebox. Changing the block is heard at 11; the music \
             itself, for all its notes, is not.",
            11,
            10,
        )
        .up([2, 1, 3], "jukebox hopper:down")
        .items([2, 2, 3], &[])
        .insert(10, [2, 2, 3], 0, "music_disc_cat", 1)
        .is(20, [7, 1, 3], &wire(11))
        .is(100, [5, 1, 3], "sculk_sensor[sculk_sensor_phase=inactive]")
        .horizon(110),
    ]
}

fn vibrations() -> Vec<Draft> {
    let active = "sculk_sensor[sculk_sensor_phase=active]";
    let inactive = "sculk_sensor[sculk_sensor_phase=inactive]";
    let mut resonance = wool_box(
        "sculk_amethyst_relay",
        "Amethyst relays a vibration",
        [12, 5, 7],
        "Amethyst touching a sensor repeats what the sensor hears, at the same frequency. The \
         second sensor is behind wool from the lever and hears only the crystal.",
    )
    .tags(&["amethyst", "comparator"]);
    for y in 1..4 {
        resonance = resonance.col([6, y, 1], "white_wool*5");
    }
    vec![
        wool_box(
            "sculk_radius_limits",
            "How far sculk hears",
            [14, 5, 7],
            "A plain sensor hears 8 blocks away and not 9. A calibrated one hears 16, and its \
             signal fades half as fast.",
        )
        .tags(&["distance", "power"])
        .row([1, 1, 3], "lever")
        .row([9, 1, 3], "sculk_sensor sculk_sensor calibrated_sculk_sensor[facing=west]")
        .click([1, 1, 3], &[4])
        .is(16, [9, 1, 3], "sculk_sensor[sculk_sensor_phase=active,power=1]")
        .is(16, [10, 1, 3], inactive)
        .is(17, [11, 1, 3], "calibrated_sculk_sensor[sculk_sensor_phase=active,power=6]")
        .horizon(60),
        wool_box(
            "sculk_nearest_wins",
            "The nearest vibration wins",
            [11, 5, 7],
            "Two levers flip on one tick, the near one off and the far one on. The sensor takes \
             the near one, though the other has the higher frequency and went first.",
        )
        .tags(&["comparator", "update-order"])
        .row([1, 1, 3], "lever . lever[powered=true,face=floor] . sculk_sensor comp:east dust")
        .click([1, 1, 3], &[4])
        .click([3, 1, 3], &[4])
        .is(12, [7, 1, 3], &wire(9))
        .horizon(50),
        wool_box(
            "sculk_equal_distance_highest",
            "Same distance, highest wins",
            [11, 5, 7],
            "Two levers at the same distance flip on one tick, one off and one on. Now the higher \
             frequency decides, whichever was clicked first.",
        )
        .tags(&["comparator", "update-order"])
        .row([4, 1, 1], "lever[powered=true,face=floor]")
        .row([4, 1, 5], "lever")
        .row([4, 1, 3], "sculk_sensor comp:east dust")
        .click([4, 1, 1], &[4, 60])
        .click([4, 1, 5], &[4, 60])
        .is(12, [6, 1, 3], &wire(10))
        .is(68, [6, 1, 3], &wire(10))
        .horizon(100),
        resonance
            .row([2, 1, 1], "lever")
            .row([5, 1, 4], "sculk_sensor amethyst_block")
            .row([8, 1, 4], "sculk_sensor comp:east dust")
            .click([2, 1, 1], &[4, 70])
            .is(12, [5, 1, 4], active)
            .is(16, [8, 1, 4], active)
            .is(16, [10, 1, 4], &wire(10))
            .is(84, [10, 1, 4], &wire(9))
            .horizon(120),
        wool_box(
            "sculk_carpet_does_not_muffle",
            "Carpet does not muffle",
            [11, 5, 7],
            "Only full wool blocks stop a vibration. Carpet on the line between lever and sensor \
             lets it through.",
        )
        .tags(&["wool"])
        .row([1, 1, 3], "lever . white_carpet . sculk_sensor dust")
        .click([1, 1, 3], &[4])
        .is(10, [5, 1, 3], active)
        .horizon(50),
        wool_box(
            "sculk_diagonal_wool_gap",
            "Around the corner of wool",
            [11, 5, 7],
            "Wool beside the straight line does not count, however close. The north sensor's \
             line passes the wool's corner; the south one's goes through it.",
        )
        .tags(&["wool"])
        .row([1, 1, 3], "lever")
        .row([5, 1, 1], "sculk_sensor")
        .row([5, 1, 5], "sculk_sensor")
        .row([3, 1, 4], "white_wool")
        .row([3, 2, 4], "white_wool")
        .row([3, 1, 5], "white_wool")
        .row([3, 1, 1], "white_wool")
        .click([1, 1, 3], &[4])
        .is(10, [5, 1, 1], active)
        .is(10, [5, 1, 5], inactive)
        .horizon(50),
        wool_box(
            "sculk_strong_power_down",
            "Sculk powers the block below",
            [11, 6, 7],
            "An active sensor powers the block under it strongly, lighting dust on that block's \
             far side. A calibrated one gives nothing out of the side it listens for its tuning on.",
        )
        .tags(&["power"])
        .row([1, 1, 3], "lever")
        .row([4, 1, 3], "stone dust")
        .row([4, 2, 3], "sculk_sensor")
        .row([7, 1, 1], "dust calibrated_sculk_sensor[facing=west] dust")
        .click([1, 1, 3], &[4])
        .is(10, [4, 2, 3], active)
        .is(10, [5, 1, 3], &wire(10))
        .is(14, [7, 1, 1], &wire(9))
        .is(14, [9, 1, 1], &wire(0))
        .horizon(50),
        wool_box(
            "sculk_broken_while_active",
            "Sculk broken while active",
            [11, 5, 7],
            "Removing a sensor in the middle of its signal drops the dust beside and below it at \
             once. The one put back in its place starts deaf to nothing.",
        )
        .tags(&["power"])
        .row([1, 1, 3], "lever . . . sculk_sensor dust")
        .click([1, 1, 3], &[4, 40])
        .dig(16, [5, 1, 3])
        .place(30, [5, 1, 3], "sculk_sensor")
        .is(12, [6, 1, 3], &wire(8))
        .is(17, [6, 1, 3], &wire(0))
        .is(48, [6, 1, 3], &wire(8))
        .horizon(85),
        wool_box(
            "sculk_retuned_in_flight",
            "Retuned while it travels",
            [11, 5, 7],
            "The tuning is checked when the event happens, not when it arrives. Changed to \
             another frequency on the way, the calibrated sensor still fires, and is deaf to the next.",
        )
        .tags(&["comparator", "timing"])
        .row([1, 1, 3], "lever")
        .row([7, 1, 3], "calibrated_sculk_sensor[facing=west] comp:west")
        .place(2, [9, 1, 3], "cake[bites=2]")
        .click([1, 1, 3], &[10, 60])
        .place(12, [9, 1, 3], "composter[level=5]")
        .is(18, [7, 1, 3], "calibrated_sculk_sensor[sculk_sensor_phase=active]")
        .is(70, [7, 1, 3], "calibrated_sculk_sensor[sculk_sensor_phase=inactive]")
        .horizon(80),
    ]
}

// ---------------------------------------------------------------------------
// (f) Hexadecimal comparator logic
// ---------------------------------------------------------------------------

fn hex_logic() -> Vec<Draft> {
    /// The cake or composter a comparator reads as `level`.
    fn source(level: u8) -> String {
        match level {
            9..=14 => format!("cake[bites={}]", (14 - level) / 2),
            _ => format!("composter[level={level}]"),
        }
    }
    let mut table = Draft::new(
        "hex_compare_subtract_table",
        "diodes",
        "Hex: compare and subtract",
        [11, 2, 10],
    )
    .doc(
        "Six comparators, three comparing and three subtracting, run through pairs of signal \
         strengths: greater, equal, less and zero.",
    )
    .tags(&["comparator", "hex", "analog"])
    .horizon(66);
    for (column, mode) in [(1, "comp:east"), (6, "comp:east:sub")] {
        for (lane, pairs) in [
            [(8_u8, 3_u8), (3, 8), (5, 5), (1, 0)],
            [(14, 12), (12, 14), (7, 6), (0, 7)],
            [(2, 1), (1, 2), (10, 10), (14, 1)],
        ]
        .into_iter()
        .enumerate()
        {
            let z = 3 * lane as i32;
            table = table
                .row([column + 1, 1, z], &format!("{mode} dust"))
                .row([column + 1, 1, z + 1], "comp:north");
            for (step, (a, b)) in pairs.into_iter().enumerate() {
                let tick = 4 + 16 * step as u64;
                let out = match (mode, a >= b) {
                    ("comp:east", true) => a,
                    ("comp:east", false) => 0,
                    _ => a.saturating_sub(b),
                };
                table = table
                    .place(tick, [column, 1, z], &source(a))
                    .place(tick, [column + 1, 1, z + 2], &source(b))
                    .is(tick + 12, [column + 2, 1, z], &wire(out));
            }
        }
    }

    let mut inverter = Draft::new("hex_inverter", "diodes", "Hex: fifteen minus x", [6, 2, 5])
        .doc("A redstone block minus a signal is that signal's complement, for every level.")
        .tags(&["comparator", "hex", "analog"])
        .row([0, 1, 1], "rs comp:east:sub dust*2 lamp")
        .row([1, 1, 2], "comp:north")
        .horizon(92);
    for (step, level) in [0, 1, 2, 3, 4, 5, 6, 7, 8, 10, 14].into_iter().enumerate() {
        let tick = 4 + 8 * step as u64;
        inverter = inverter.place(tick, [1, 1, 3], &source(level)).is(
            tick + 7,
            [2, 1, 1],
            &wire(15 - level),
        );
    }

    let mut decoder = Draft::new(
        "hex_thermometer_decoder",
        "composites",
        "Hex: thermometer decoder",
        [13, 3, 3],
    )
    .doc(
        "A line of dust over lamps turns a signal strength into a bar of lit lamps, the first half \
         of any hexadecimal decoder. The bar runs one lamp past the dust: a lamp under live dust \
         powers the next.",
    )
    .tags(&["comparator", "hex", "decoder"])
    .row([1, 1, 1], "stone lamp*10")
    .row([1, 2, 1], "comp:east dust*10")
    .row([0, 1, 1], "stone")
    .horizon(60);
    for (step, level) in [3, 8, 1, 6, 0].into_iter().enumerate() {
        let tick = 4 + 11 * step as u64;
        decoder = decoder.place(tick, [0, 2, 1], &source(level));
        for lamp in 1..=10 {
            decoder = decoder.is(
                tick + 10,
                [1 + lamp, 1, 1],
                &format!(
                    "redstone_lamp[lit={}]",
                    lamp <= i32::from(level) + i32::from(level > 0)
                ),
            );
        }
    }

    let mut one_hot = Draft::new(
        "hex_one_hot_digit",
        "composites",
        "Hex: one digit recognised",
        [9, 3, 7],
    )
    .doc(
        "Two comparators against references 5 and 6, and a third to subtract one answer from the \
         other, pick out exactly one value: the lamp is lit for 5 and for nothing else.",
    )
    .tags(&["comparator", "hex", "decoder"])
    // At least 5: x compared with 5.
    .row([1, 1, 1], "comp:east dust rep:east stone")
    .row([1, 1, 2], "comp:north")
    .row([1, 1, 3], "composter[level=5]")
    // At least 6, inverted by the torch, and both through the last comparator.
    .row([1, 1, 4], "comp:east dust rep:east stone")
    .row([1, 1, 5], "comp:north")
    .row([1, 1, 6], "composter[level=6]")
    .row([5, 1, 1], "comp:east:sub lamp")
    .row([5, 1, 4], "dust")
    .col([5, 1, 2], "rep:north dust")
    .horizon(88);
    for (step, level) in [4, 5, 6, 8, 5, 0].into_iter().enumerate() {
        let tick = 4 + 14 * step as u64;
        one_hot = one_hot
            .place(tick, [0, 1, 1], &source(level))
            .place(tick, [0, 1, 4], &source(level))
            .is(
                tick + 13,
                [6, 1, 1],
                &format!("redstone_lamp[lit={}]", level == 5),
            );
    }

    let ring = |id: &str, name: &str, doc: &str| {
        Draft::new(id, "composites", name, [9, 2, 7])
            .doc(doc)
            .tags(&["comparator", "hex", "memory"])
            .row([1, 1, 1], "comp:east dust comp:east dust comp:east dust")
            .row([2, 1, 2], "comp:north . comp:south:sub")
            .row([2, 1, 3], "dust comp:west dust")
            .row([5, 1, 2], "rep:west")
            .row([6, 1, 2], "lever")
    };
    let mut peak = ring(
        "hex_peak_hold_ring",
        "Hex: peak hold",
        "Four comparators in a ring pass a strength round without loss, so the ring holds the \
         highest value it has been given. Fifteen into the side of the subtracting one clears it.",
    )
    .horizon(120);
    for (tick, level) in [(4, 3), (24, 8), (44, 5), (64, 0), (96, 6)] {
        peak = peak.place(tick, [0, 1, 1], &source(level));
    }
    peak = peak
        .click([6, 1, 2], &[76, 88])
        .is(22, [6, 1, 1], &wire(3))
        .is(42, [6, 1, 1], &wire(8))
        .is(74, [6, 1, 1], &wire(8))
        .is(94, [6, 1, 1], &wire(0))
        .is(116, [6, 1, 1], &wire(6));

    let mut decay = Draft::new(
        "hex_decay_ring",
        "composites",
        "Hex: countdown ring",
        [9, 2, 7],
    )
    .doc(
        "With one dust too many on each side the ring loses two strengths every lap: a countdown \
             from whatever it was loaded with, eight ticks a lap.",
    )
    .tags(&["comparator", "hex", "timing"])
    .row(
        [1, 1, 1],
        "comp:east dust comp:east dust dust comp:east dust",
    )
    .row([2, 1, 2], "comp:north . . comp:south")
    .row([2, 1, 3], "dust comp:west dust dust")
    .is(20, [2, 1, 1], &wire(8))
    .is(28, [2, 1, 1], &wire(6))
    .is(36, [2, 1, 1], &wire(4))
    .is(44, [2, 1, 1], &wire(2))
    .is(52, [2, 1, 1], &wire(0))
    .horizon(60);
    decay = decay
        .place(4, [0, 1, 1], &source(8))
        .place(20, [0, 1, 1], &source(0));

    let mut thresholds = Draft::new(
        "hex_fill_thresholds",
        "diodes",
        "Hex: how full is that?",
        [7, 2, 6],
    )
    .doc(
        "One item more tips a container to the next strength. A hopper reads 2 from 23 items, a \
         dropper 9 from 330, and a stack of 16 counts as much as a stack of 64.",
    )
    .tags(&["comparator", "hex", "containers"])
    .row(
        [1, 1, 1],
        "hopper[facing=down,enabled=true] comp:east dust*2",
    )
    .row([1, 1, 3], "dropper:up comp:east dust*2")
    .row(
        [1, 1, 5],
        "hopper[facing=down,enabled=true] comp:east dust*2",
    )
    .items([1, 1, 1], &[])
    .items([1, 1, 3], &[])
    .items([1, 1, 5], &[])
    .insert(4, [1, 1, 1], 0, "stone", 22)
    .insert(12, [1, 1, 1], 0, "stone", 23)
    .insert(20, [1, 1, 1], 4, "stone", 64)
    .insert(4, [1, 1, 5], 0, "ender_pearl", 5)
    .insert(12, [1, 1, 5], 0, "ender_pearl", 6)
    .insert(20, [1, 1, 5], 1, "wooden_shovel", 1)
    .is(10, [3, 1, 1], &wire(1))
    .is(18, [3, 1, 1], &wire(2))
    .is(10, [3, 1, 5], &wire(1))
    .is(18, [3, 1, 5], &wire(2))
    .horizon(40);
    for slot in 0..5 {
        thresholds = thresholds.insert(4, [1, 1, 3], slot, "stone", 64);
    }
    thresholds = thresholds
        .insert(12, [1, 1, 3], 5, "stone", 9)
        .insert(20, [1, 1, 3], 5, "stone", 10)
        .is(18, [3, 1, 3], &wire(8))
        .is(26, [3, 1, 3], &wire(9));

    let gate = Draft::new(
        "hex_bus_gates",
        "composites",
        "Hex: two sources, one bus",
        [9, 2, 8],
    )
    .doc(
        "Two values share a line of dust, each behind a comparator that a lever shuts with \
             fifteen in its side. With both open the bus carries the stronger, less the dust it crossed.",
    )
    .tags(&["comparator", "hex", "multiplexer"])
    .row([1, 1, 1], "composter[level=7] comp:east:sub dust*2")
    .row([1, 1, 5], "composter[level=4] comp:east:sub dust*2")
    .col([4, 1, 2], "dust*3")
    .row([5, 1, 3], "comp:east dust*2")
    // Each lever behind a repeater, clear of the bus.
    .col([2, 1, 2], "rep:north lever")
    .col([2, 1, 6], "rep:north lever")
    .click([2, 1, 3], &[4, 44])
    .click([2, 1, 7], &[24])
    .is(3, [6, 1, 3], &wire(4))
    .is(14, [6, 1, 3], &wire(1))
    .is(34, [6, 1, 3], &wire(0))
    .is(54, [6, 1, 3], &wire(4))
    .horizon(58);

    vec![
        table, inverter, decoder, one_hot, peak, decay, thresholds, gate,
    ]
}

// ---------------------------------------------------------------------------
// (g) Waterlogging and its neighbours
// ---------------------------------------------------------------------------

fn waterlogging() -> Vec<Draft> {
    let leaf = |distance: u8, wet: bool| {
        format!("oak_leaves[persistent=true,distance={distance},waterlogged={wet}]")
    };
    let mut leaves = Draft::new(
        "leaves_distance_wire",
        "misc",
        "Leaves carry a signal",
        [11, 2, 4],
    )
    .doc(
        "Leaves count their distance from a log, one tick a block. Taking the log away sends a \
         wave down the line that the observers see; putting it back sends another.",
    )
    .tags(&["leaves", "observer", "timing"])
    .row([1, 1, 1], "oak_log")
    .dig(4, [1, 1, 1])
    .place(24, [1, 1, 1], "oak_log")
    .row([2, 1, 2], "obs:south . . . . obs:south")
    .row([2, 1, 3], "lamp . . . . lamp")
    .horizon(44);
    for distance in 1..=7 {
        leaves = leaves.row([1 + i32::from(distance), 1, 1], &leaf(distance, false));
    }

    // A one-cell-wide trench between glass, open to the east.
    let trench = |id: &str, name: &str, doc: &str| {
        Draft::new(id, "fluids", name, [10, 4, 5])
            .doc(doc)
            .tags(&["waterlogged", "fluids"])
            .row([0, 1, 1], "glass*10")
            .row([0, 1, 3], "glass*10")
            .row([0, 1, 2], "glass")
            .row([9, 1, 2], "glass")
    };
    let mut strip = Draft::new(
        "waterlogged_piston_strips",
        "fluids",
        "Pistons shake the water off",
        [9, 3, 9],
    )
    .doc(
        "A waterlogged slab, chain and lightning rod pushed by a piston arrive dry, and leave no \
         water behind.",
    )
    .tags(&["waterlogged", "piston"])
    .as_authored()
    .horizon(40);
    for (z, block) in [
        (1, "smooth_stone_slab[type=bottom,waterlogged=true]"),
        (4, "oak_fence[waterlogged=true]"),
        (7, "lightning_rod[facing=up,waterlogged=true]"),
    ] {
        strip = strip
            .row([0, 1, z], &format!("lever sticky:east {block} . glass"))
            .row([1, 1, z - 1], "glass*4")
            .row([1, 1, z + 1], "glass*4")
            .click([0, 1, z], &[6, 24]);
    }

    vec![
        leaves
            .is(20, [2, 1, 1], "oak_leaves[distance=7]")
            .is(40, [2, 1, 1], "oak_leaves[distance=1]")
            .is(40, [7, 1, 1], "oak_leaves[distance=6]"),
        trench(
            "waterlogged_leaves_hold_water",
            "Waterlogged leaves keep their water",
            "Leaves fill their whole block, so the water inside waterlogged ones has no side to run \
             out of, not even when a neighbour changes.",
        )
        .place(4, [2, 1, 2], &leaf(7, true))
        .place(8, [2, 2, 2], "glass")
        .place(40, [2, 1, 2], &leaf(7, false))
        .is(30, [3, 1, 2], "air")
        .is(30, [8, 1, 2], "air")
        .horizon(60),
        trench(
            "waterlogged_chest_works",
            "A waterlogged chest still works",
            "Water runs from a waterlogged chest while a hopper empties it and a comparator \
             reads it.",
        )
        .row([2, 0, 2], "hopper:east barrel")
        .items([2, 0, 2], &[])
        .items([3, 0, 2], &[])
        .row([2, 1, 3], "comp:south")
        .row([2, 1, 4], "dust*2")
        .place(4, [2, 1, 2], "chest[facing=north,type=single,waterlogged=true]")
        .insert(8, [2, 1, 2], 0, "stone", 3)
        .is(20, [2, 1, 2], "chest[waterlogged=true]")
        .horizon(60),
        trench(
            "waterlogged_rail_washed_off",
            "A waterlogged rail leaves its water",
            "Take the floor from under a waterlogged rail and the rail breaks, but its water \
             stays and runs.",
        )
        .place(4, [4, 1, 2], "rail[shape=east_west,waterlogged=true]")
        .place(8, [4, 0, 2], "glass")
        .dig(60, [4, 0, 2])
        .is(48, [4, 1, 2], "rail[waterlogged=true]")
        .is(48, [5, 1, 2], "water[level=1]")
        .horizon(110),
        trench(
            "waterlogged_scaffolding_falls",
            "Waterlogged scaffolding falls",
            "Scaffolding with nothing to stand on falls, wet or dry. The waterlogged piece leaves \
             a source where it stood.",
        )
        .up([3, 1, 2], "scaffolding[distance=0,waterlogged=true] scaffolding[distance=0]")
        .as_authored()
        .dig(6, [3, 0, 2])
        .horizon(60),
        strip,
        Draft::new(
            "dispenser_waterlogs_slab",
            "fluids",
            "Dispenser waterlogs a slab",
            [7, 3, 5],
        )
        .doc(
            "A dispenser empties its water bucket into a slab, which takes the water and stays a \
             slab. The bucket comes back empty.",
        )
        .tags(&["waterlogged", "dispenser", "bucket"])
        .row([1, 1, 2], "dispenser:east smooth_stone_slab[type=bottom] glass")
        .row([2, 1, 1], "glass")
        .row([2, 1, 3], "glass")
        .items([1, 1, 2], &[(0, "water_bucket", 1)])
        .pulse(4, [1, 2, 2], 2)
        .is(12, [2, 1, 2], "smooth_stone_slab[waterlogged=true]")
        .horizon(30),
        Draft::new(
            "dispenser_drains_slab",
            "fluids",
            "Dispenser drains a slab",
            [7, 3, 5],
        )
        .doc(
            "An empty bucket fired at a waterlogged slab takes the water out of it and leaves the \
             slab dry.",
        )
        .tags(&["waterlogged", "dispenser", "bucket"])
        .as_authored()
        .row([1, 1, 2], "dispenser:east smooth_stone_slab[type=bottom,waterlogged=true] glass")
        .row([2, 1, 1], "glass")
        .row([2, 1, 3], "glass")
        .items([1, 1, 2], &[(0, "bucket", 1)])
        .pulse(4, [1, 2, 2], 2)
        .is(12, [2, 1, 2], "smooth_stone_slab[waterlogged=false]")
        .horizon(30),
        Draft::new("bell_powered_edges", "misc", "A bell hears power", [8, 3, 4])
            .doc(
                "A bell rings when power reaches it and remembers that it has. The observer sees \
                 both the power coming and going; the ringing itself is no state.",
            )
            .tags(&["bell", "observer"])
            .row([1, 1, 1], "lever dust bell[attachment=floor,facing=north] obs:east lamp")
            .click([1, 1, 1], &[4, 16])
            .is(6, [3, 1, 1], "bell[powered=true]")
            .is(18, [3, 1, 1], "bell[powered=false]")
            .horizon(30),
        Draft::new(
            "target_pushed_while_lit",
            "misc",
            "A lit target is moved",
            [9, 4, 5],
        )
        .doc(
            "An arrow lights a target, and a piston moves it before it goes out. The tick that \
             would have put it out stays behind, so arriving lit it is reset at once.",
        )
        .tags(&["target", "piston", "arrow"])
        .row([1, 1, 2], "lever sticky:east target")
        .row([4, 1, 1], "dust")
        .row([4, 1, 3], "lamp")
        .arrow(4, [3.5, 3.5, 2.5], [0.0, -0.9, 0.0], None)
        .click([1, 1, 2], &[10])
        .is(8, [3, 1, 2], "target")
        .is(30, [4, 1, 2], "target[power=0]")
        .horizon(50),
        Draft::new(
            "lightning_rod_inert_and_wet",
            "fluids",
            "A lightning rod in water",
            [9, 3, 5],
        )
        .doc(
            "Without lightning a rod gives no power, however it is powered. Waterlogged it is a \
             spring like any other block.",
        )
        .tags(&["waterlogged", "lightning-rod"])
        .row([0, 1, 1], "glass*9")
        .row([0, 1, 3], "glass*9")
        .row([0, 1, 2], "glass")
        .row([8, 1, 2], "glass")
        .place(4, [2, 1, 2], "lightning_rod[facing=up,waterlogged=true]")
        .place(8, [2, 1, 1], "stone")
        .place(40, [2, 2, 2], "rs")
        .is(38, [3, 1, 2], "water[level=1]")
        .is(60, [2, 1, 2], "lightning_rod[powered=false,waterlogged=true]")
        .horizon(64),
    ]
}
