//! Closed inventory loops with a container minecart and block-entity clocks.

use mc_tick::structure::SpawnedMinecart;
use mc_tick::{Bounds, Inventory, ItemStack, Pos, Simulation, StateId, StopReason, Structure};

fn chamber() -> Simulation {
    let mut sim = Simulation::new(Bounds::new(Pos::new(-4, -4, -4), Pos::new(7, 7, 7)));
    sim.set_data_version(3578);
    sim.registry_mut()
        .intern("minecraft:redstone_block")
        .unwrap();
    sim
}

fn place(sim: &mut Simulation, pos: Pos, block: &str) {
    let state = sim.registry_mut().intern(block).unwrap();
    sim.world_mut().set(pos, state);
}

fn power(sim: &mut Simulation, pos: Pos, on: bool) {
    let source = sim.registry().get("minecraft:redstone_block").unwrap();
    sim.world_mut()
        .set(pos, if on { source } else { StateId::AIR });
    sim.notify_neighbors(pos);
}

fn prepare(sim: &mut Simulation, tickers: &[Pos]) {
    mc_tick::intern_companions(sim.registry_mut());
    let mut table = std::mem::take(sim.behaviours_mut());
    mc_tick::register_all(sim.registry_mut(), &mut table);
    *sim.behaviours_mut() = table;
    let (solid, friction, heights, webs) = mc_tick::vanilla::physics_tables(sim.registry());
    sim.set_physics_tables(solid, friction, heights, webs);
    let (rails, conductors) = mc_tick::vanilla::rail_tables(sim.registry());
    sim.set_rail_tables(rails, conductors);
    for &pos in tickers {
        sim.add_block_entity_ticker(pos);
    }
}

fn stack(slot: u8, id: &str, count: u8) -> ItemStack {
    ItemStack {
        slot,
        id: id.into(),
        count,
        contents: None,
    }
}

fn cart(sim: &mut Simulation, kind: &str, pos: [f64; 3], items: Vec<ItemStack>) {
    sim.spawn_authored_minecart(
        &SpawnedMinecart {
            no_gravity: false,
            kind: kind.into(),
            pos,
            items,
            motion: [0.0; 3],
            yaw: 0.0,
            passengers: Vec::new(),
            on_ground: true,
        },
        None,
    );
}

fn count(inv: Option<&Inventory>) -> u32 {
    inv.into_iter()
        .flat_map(|i| &i.stacks)
        .map(|s| u32::from(s.count))
        .sum()
}

fn in_cart(sim: &Simulation) -> u32 {
    count(sim.minecarts()[0].inventory.as_ref())
}

const FEED: Pos = Pos::new(2, 0, 0);
const LIFT: Pos = Pos::new(1, 0, 0);
const RETURN: Pos = Pos::new(1, 1, 0);
const READ: Pos = Pos::new(0, 1, 0);

fn round_trip(items: Vec<ItemStack>) -> Simulation {
    let mut sim = chamber();
    place(&mut sim, FEED, "minecraft:hopper[enabled=true,facing=west]");
    place(
        &mut sim,
        LIFT,
        "minecraft:dropper[facing=up,triggered=false]",
    );
    place(
        &mut sim,
        RETURN,
        "minecraft:hopper[enabled=true,facing=east]",
    );
    place(
        &mut sim,
        READ,
        "minecraft:comparator[facing=east,mode=compare,powered=false]",
    );
    place(&mut sim, Pos::new(0, 0, 0), "minecraft:stone");
    place(
        &mut sim,
        Pos::new(2, 1, 0),
        "minecraft:repeater[delay=2,facing=east,locked=false,powered=false]",
    );
    prepare(&mut sim, &[FEED, RETURN]);
    cart(
        &mut sim,
        "minecraft:chest_minecart",
        [2.5, 1.125, 0.5],
        items,
    );
    sim
}

fn lock_return(sim: &mut Simulation, locked: bool) {
    power(sim, Pos::new(1, 1, 1), locked);
    // A neighbour update at the dropper makes it check the power above.
    sim.notify_neighbors(RETURN);
}

fn cycle_state(sim: &Simulation) -> [u32; 5] {
    [
        in_cart(sim),
        count(sim.inventory(FEED)),
        count(sim.inventory(LIFT)),
        count(sim.inventory(RETURN)),
        u32::from(*sim.comparator_outputs().get(&READ).unwrap_or(&0)),
    ]
}

#[test]
fn cart_hopper_dropper_and_return_hopper_preserve_items_and_comparator_edges() {
    let mut sim = round_trip(vec![stack(0, "minecraft:blue_wool", 3)]);
    // Boundary inputs are applied after the last completed tick. A pulse
    // before t=7 schedules the dropper for t=10. On the return trip its
    // insertion leaves seven ticks of cooldown in the empty upper hopper.
    for t in 0..=55 {
        match t {
            7 | 35 | 43 => lock_return(&mut sim, true),
            30 | 36 | 44 => lock_return(&mut sim, false),
            25 => power(&mut sim, Pos::new(2, -1, 0), true),
            _ => (),
        }
        assert_eq!(sim.step(), StopReason::Completed);
        let state = cycle_state(&sim);
        assert_eq!(state[..4].iter().sum::<u32>(), 3, "items lost at {t}");
        let expected = match t {
            0..=7 => [2, 1, 0, 0, 0],
            8..=9 => [1, 1, 1, 0, 0],
            10..=11 => [1, 1, 0, 1, 0],
            12..=15 => [1, 1, 0, 1, 1],
            16..=23 => [0, 1, 1, 1, 1],
            24..=29 => [0, 0, 2, 1, 1],
            30..=31 => [1, 0, 2, 0, 1],
            32..=37 => [1, 0, 2, 0, 0],
            38..=39 => [1, 0, 1, 1, 0],
            40..=44 => [1, 0, 1, 1, 1],
            45 => [2, 0, 1, 0, 1],
            46..=52 => [2, 0, 0, 1, 1],
            53..=54 => [3, 0, 0, 0, 1],
            _ => [3, 0, 0, 0, 0],
        };
        assert_eq!(state, expected, "tick {t}");
    }
}

fn jukebox_nbt(extra: &str) -> Result<Structure, mc_tick::StructureError> {
    Structure::parse(&format!(
        r#"{{
        size:[1,1,1],palette:[{{Name:"minecraft:jukebox",Properties:{{has_record:"true"}}}}],
        blocks:[{{pos:[0,0,0],state:0,nbt:{{RecordItem:{{id:"minecraft:music_disc_pigstep",Count:1b}},{extra}}}}}]
    }}"#
    ))
}

#[test]
fn refuse_playback_in_progress_in_both_save_formats() {
    for nbt in ["IsPlaying:1b", "ticks_since_song_started:0L"] {
        let err = jukebox_nbt(nbt).unwrap_err();
        assert!(err.to_string().contains("already playing"), "{err}");
    }
}

#[test]
fn hopper_cart_extracts_disc_then_dropper_starts_song_and_comparator_outlasts_it() {
    let mut sim = chamber();
    let feeder = Pos::new(0, 0, 0);
    let jukebox = Pos::new(1, 1, 0);
    let reader = Pos::new(2, 1, 0);
    let lamp = Pos::new(1, 2, 0);
    let switch = Pos::new(1, -1, 0);
    place(
        &mut sim,
        feeder,
        "minecraft:hopper[enabled=true,facing=east]",
    );
    place(
        &mut sim,
        LIFT,
        "minecraft:dropper[facing=up,triggered=false]",
    );
    place(&mut sim, switch, "minecraft:stone");
    place(&mut sim, jukebox, "minecraft:jukebox[has_record=true]");
    place(
        &mut sim,
        reader,
        "minecraft:comparator[facing=west,mode=compare,powered=false]",
    );
    place(&mut sim, Pos::new(2, 0, 0), "minecraft:stone");
    place(&mut sim, lamp, "minecraft:redstone_lamp[lit=false]");
    prepare(&mut sim, &[feeder, jukebox]);

    let mut record = Inventory::empty(1);
    record.stacks = jukebox_nbt("IsPlaying:0b").unwrap().inventories.remove(0).1;
    let disc = record.stacks[0].clone();
    sim.set_inventory(jukebox, record);
    let mut supply = Inventory::empty(5);
    supply.stacks.push(disc.clone());
    sim.set_inventory(feeder, supply.clone());
    for slot in 1..5 {
        supply.stacks.push(stack(slot, "minecraft:green_wool", 1));
    }
    cart(
        &mut sim,
        "minecraft:hopper_minecart",
        [1.48, 0.4, 0.5],
        supply.stacks,
    );
    sim.step();
    assert_eq!(in_cart(&sim), 4);
    assert_eq!(count(sim.inventory(feeder)), 1);
    assert_eq!(count(sim.inventory(LIFT)), 1);
    sim.step();
    assert_eq!(in_cart(&sim), 5);
    assert_eq!(count(sim.inventory(jukebox)), 0);
    assert_eq!(
        sim.registry().descriptor(sim.world().get(jukebox)),
        Some("minecraft:jukebox[has_record=false]")
    );

    power(&mut sim, switch, true);
    sim.run(3);
    assert_eq!(count(sim.inventory(jukebox)), 0);
    sim.step();
    assert_eq!(sim.inventory(jukebox).unwrap().stacks, [disc]);
    assert_eq!(
        sim.registry().descriptor(sim.world().get(lamp)),
        Some("minecraft:redstone_lamp[lit=true]")
    );
    assert_eq!(sim.comparator_outputs().get(&jukebox), Some(&15));
    // Pigstep contributes 149 seconds plus the 20-tick stop delay.
    sim.run(2999);
    let save = sim.checkpoint();
    for _ in 0..2 {
        assert!(!sim.is_quiescent());
        assert_eq!(sim.comparator_outputs().get(&jukebox), Some(&15));
        sim.step();
        assert_eq!(sim.comparator_outputs().get(&jukebox), None);
        assert_eq!(sim.comparator_outputs().get(&reader), Some(&13));
        assert_eq!(count(sim.inventory(jukebox)), 1);
        sim.run(4);
        assert_eq!(
            sim.registry().descriptor(sim.world().get(lamp)),
            Some("minecraft:redstone_lamp[lit=false]")
        );
        sim.restore(&save);
    }
}

#[test]
fn loaded_jukebox_requires_an_identifiable_record() {
    for nbt in [
        "{}",
        r#"{RecordItem:{id:"minecraft:music_disc_unknown"}}"#,
        r#"{RecordItem:{id:"minecraft:music_disc_cat",components:{"minecraft:jukebox_playable":"test:changed"}}}"#,
    ] {
        let text = format!(
            r#"{{
            size:[1,1,1],palette:[{{Name:"minecraft:jukebox",Properties:{{has_record:"true"}}}}],
            blocks:[{{pos:[0,0,0],state:0,nbt:{nbt}}}]
        }}"#
        );
        let error = Structure::parse(&text).unwrap_err();
        assert!(error.to_string().contains("jukebox"), "{error}");
    }
}

#[test]
fn jukebox_refuses_wool_and_locks_the_lower_hopper_until_playback_finishes() {
    let mut sim = chamber();
    let side = Pos::new(0, 1, 0);
    let player = Pos::new(1, 1, 0);
    let below = Pos::new(1, 0, 0);
    place(&mut sim, side, "minecraft:hopper[enabled=true,facing=east]");
    place(&mut sim, player, "minecraft:jukebox[has_record=false]");
    place(
        &mut sim,
        below,
        "minecraft:hopper[enabled=true,facing=down]",
    );
    let mut supply = Inventory::empty(5);
    supply.stacks.push(stack(0, "minecraft:white_wool", 1));
    supply.stacks.push(stack(1, "minecraft:music_disc_11", 1));
    sim.set_inventory(side, supply);
    prepare(&mut sim, &[side, player, below]);

    sim.run(72 * 20);
    assert_eq!(
        sim.inventory(side).unwrap().stacks[0].id,
        "minecraft:white_wool"
    );
    assert_eq!(count(sim.inventory(below)), 0);
    assert_eq!(sim.comparator_outputs().get(&player), Some(&15));
    sim.step();
    assert_eq!(count(sim.inventory(player)), 0);
    assert_eq!(
        sim.inventory(below).unwrap().stacks[0].id,
        "minecraft:music_disc_11"
    );
    assert_eq!(sim.comparator_outputs().get(&player), None);
}
