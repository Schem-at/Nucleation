//! Small circuits reproducing the egg mechanisms in the seeded 209 captures.
use mc_tick::structure::{SpawnedBody, SpawnedEntity, SpawnedItem};
use mc_tick::{Bounds, Inventory, ItemStack, Pos, Simulation, StateId, StopReason, TickPriority};

const DISPENSER: Pos = Pos::new(0, 0, 0);
const TARGET: Pos = Pos::new(-1, 0, 0);

fn world(version: i32, blocks: &[(Pos, &str)]) -> Simulation {
    let mut sim = Simulation::new(Bounds::new(Pos::new(-4, -4, -4), Pos::new(4, 4, 4)));
    sim.set_data_version(version);
    for &(pos, descriptor) in blocks {
        let id = sim.registry_mut().intern(descriptor).unwrap();
        sim.world_mut().set(pos, id);
    }
    mc_tick::intern_companions(sim.registry_mut());
    let mut table = std::mem::take(sim.behaviours_mut());
    mc_tick::register_all(sim.registry_mut(), &mut table);
    *sim.behaviours_mut() = table;
    let (solid, friction, height, web) = mc_tick::vanilla::physics_tables(sim.registry());
    sim.set_physics_tables(solid, friction, height, web);
    sim
}

fn launcher(version: i32, seed: i64) -> Simulation {
    let mut sim = world(
        version,
        &[
            (DISPENSER, "minecraft:dispenser[facing=west,triggered=true]"),
            (TARGET, "minecraft:target[power=0]"),
            (Pos::new(-1, -1, 0), "minecraft:stone"),
        ],
    );
    let mut inventory = Inventory::empty(9);
    inventory.stacks.push(ItemStack {
        slot: 3,
        id: "minecraft:egg".into(),
        count: 16,
        contents: None,
    });
    mc_tick::vanilla::validate_dispenser_contents_for_version(
        sim.world(),
        sim.registry(),
        DISPENSER,
        &inventory.stacks,
        Some(version),
    )
    .unwrap();
    sim.set_inventory(DISPENSER, inventory);
    sim.set_rng_seed(seed);
    sim.schedule_tick(DISPENSER, 0, TickPriority::Normal);
    sim
}

fn signal(sim: &Simulation) -> &str {
    sim.registry().descriptor(sim.world().get(TARGET)).unwrap()
}

#[test]
fn a_second_impact_consumes_an_egg_without_extending_the_pulse() {
    let mut sim = launcher(3578, 0);
    assert_eq!(sim.step(), StopReason::Completed);
    sim.schedule_tick(DISPENSER, 3, TickPriority::Normal);
    assert_eq!(signal(&sim), "minecraft:target[power=15]");
    assert!(sim.item_entities().is_empty());
    assert_eq!(sim.inventory(DISPENSER).unwrap().stacks[0].count, 15);
    sim.run(7);
    assert_eq!(signal(&sim), "minecraft:target[power=15]");
    assert_eq!(sim.inventory(DISPENSER).unwrap().stacks[0].count, 14);
    sim.step();
    assert_eq!(signal(&sim), "minecraft:target[power=0]");
}

#[test]
fn confined_legacy_chicks_fall_and_die_in_the_target() {
    for (v, seed, count) in [(3465, 14, 1), (3578, 3, 4), (3700, 0, 0)] {
        let mut sim = launcher(v, seed);
        let start = sim.checkpoint();
        assert_eq!(sim.step(), StopReason::Completed);
        assert_eq!(sim.entity_bodies().len(), count);
        for b in sim.entity_bodies() {
            assert_eq!(b.kind, "minecraft:chicken");
            assert_eq!(b.min[1], 0.5);
            assert_eq!(b.max[1] - b.min[1], f64::from(0.35_f32));
            assert_eq!(b.max[0] - b.min[0], f64::from(0.2_f32));
        }
        sim.run(2);
        for b in sim.entity_bodies() {
            assert_eq!(b.min[1], 0.45295999908447265);
        }
        sim.run(47);
        assert_eq!(sim.entity_bodies().len(), count);
        for b in sim.entity_bodies() {
            assert_eq!(b.min[1], 0.0);
        }
        sim.step();
        assert!(sim.entity_bodies().is_empty());
        let end = sim.checkpoint();
        sim.restore(&start);
        assert_eq!(sim.run(51), StopReason::Completed);
        assert_eq!(sim.checkpoint(), end);
    }
}

#[test]
fn snapshot_uses_higher_origin_and_rejects_hatching_in_a_solid_cube() {
    // Both draws succeed at the 1:8 roll. Only the sign of vertical
    // trajectory jitter changes which side of the analog boundary is hit.
    for (seed, expected) in [(14, 12), (20, 13)] {
        let mut sim = launcher(4058, seed);
        sim.step();
        assert_eq!(signal(&sim), format!("minecraft:target[power={expected}]"));
        assert!(sim.entity_bodies().is_empty());
    }
}

#[test]
fn changing_the_target_after_load_refuses_without_ejecting_an_item() {
    let mut sim = launcher(3578, 14);
    sim.mark_initial();
    sim.world_mut().set(TARGET, StateId::AIR);
    assert_eq!(sim.step(), StopReason::Unsupported);
    assert!(sim.refusal().unwrap().contains("unsupported minecraft:egg"));
    assert!(sim.item_entities().is_empty());
    assert_eq!(sim.inventory(DISPENSER).unwrap().stacks[0].count, 16);
    let stopped = sim.checkpoint();
    assert_eq!(sim.run(1), StopReason::Unsupported);
    assert_eq!(sim.run_until_quiescent(0), StopReason::Unsupported);
    assert_eq!(sim.checkpoint(), stopped);
    sim.reset();
    assert!(sim.refusal().is_none());
    assert_eq!(sim.step(), StopReason::Completed);
    sim.restore(&stopped);
    assert_eq!(sim.run(0), StopReason::Unsupported);
}

#[test]
fn laying_timer_and_item_jitter_replay_with_the_checkpoints_rng() {
    for (v, seat) in [(3465, 0.14), (3578, 0.1875)] {
        let mut sim = world(v, &[(Pos::new(0, -1, 0), "minecraft:stone")]);
        let cart = sim.spawn_minecart("minecraft:minecart".into(), [0.5, 0.0, 0.5], [0.0; 3]);
        let rider = SpawnedEntity::Body(SpawnedBody {
            kind: "minecraft:chicken".into(),
            egg_lay_time: Some(2),
            pos: [0.0; 3],
            motion: [0.0; 3],
            leashed: false,
            passengers: vec![],
            item_frame: None,
        });
        sim.spawn_authored_rider(cart, &rider).unwrap();
        sim.step();
        assert!(sim.item_entities().is_empty());
        let start = sim.checkpoint();
        sim.step();
        let item = &sim.item_entities()[0];
        assert_eq!(item.item, ("minecraft:egg".to_owned(), 1));
        assert_eq!(item.pos, [0.5, seat, 0.5]);
        assert_eq!(item.vel, [0.04619355747533141, 0.2, -0.051_892_716_865_702_83]);
        assert_eq!(item.pickup_delay, 10);
        sim.step();
        assert_eq!(sim.item_entities()[0].vel[1], 0.1568);
        let end = sim.checkpoint();
        sim.restore(&start);
        sim.run(2);
        assert_eq!(sim.checkpoint(), end);
    }
}

#[test]
fn hopper_cart_collects_nearby_eggs_before_motion_despite_pickup_delay() {
    let mut sim = world(3465, &[(Pos::new(0, -1, 0), "minecraft:stone")]);
    sim.spawn_minecart(
        "minecraft:hopper_minecart".into(),
        [0.5, 0.0, 0.5],
        [0.0; 3],
    );
    sim.spawn_item(("minecraft:egg".into(), 1), [1.3, 0.1, 0.5], [0.0; 3], 10);
    sim.step();
    assert!(sim.item_entities().is_empty());
    assert_eq!(
        sim.minecarts()[0].inventory.as_ref().unwrap().stacks[0].count,
        1
    );
}

#[test]
fn saved_grounded_egg_resumes_its_rest_cycle_and_lifetime() {
    let mut sim = world(4058, &[(Pos::new(0, -1, 0), "minecraft:stone")]);
    sim.spawn_authored_item(&SpawnedItem {
        item: ("minecraft:egg".into(), 1),
        pos: [0.5, 0.0, 0.5],
        motion: [0.0, -0.08, 0.0],
        age: 5997,
        on_ground: true,
        pickup_delay: 0,
    });
    sim.step();
    assert_eq!(sim.item_entities()[0].vel[1], -0.12);
    sim.step();
    assert_eq!(sim.item_entities()[0].vel[1], 0.0);
    sim.step();
    assert!(sim.item_entities().is_empty());
}

#[test]
fn a_hatchling_escaping_while_alive_needs_free_chicken_ai() {
    let mut sim = launcher(3578, 14);
    sim.step();
    sim.world_mut().set(TARGET, StateId::AIR);
    assert_eq!(sim.step(), StopReason::Unsupported);
    assert!(sim.refusal().unwrap().contains("hatched chicken"));
}

#[test]
fn an_open_trapdoor_ejects_a_grounded_item_and_gravity_resumes_in_the_void() {
    let mut sim=world(4058,&[
        (Pos::new(0,-1,0),"minecraft:cyan_stained_glass"),
        (Pos::new(0,0,1),"minecraft:observer[facing=south,powered=false]"),
        (Pos::new(0,0,0),"minecraft:iron_trapdoor[facing=north,half=top,open=true,powered=true,waterlogged=false]"),
    ]);
    sim.spawn_authored_item(&SpawnedItem {
        item: ("minecraft:egg".into(), 1),
        pos: [0.606530507432673, 0.0, 0.875],
        motion: [0.0, -0.04, 0.0],
        age: 1815,
        on_ground: true,
        pickup_delay: 0,
    });
    sim.set_rng_seed(0);
    let before = sim.checkpoint();
    sim.step();
    let item = &sim.item_entities()[0];
    // 24w33a Entity.moveTowardsClosestSpace uses a separate random source.
    assert_eq!(item.vel, [0.14476182664775905, 0.0294, 0.0]);
    assert_eq!(item.pos[1], -0.06);
    let after = sim.checkpoint();
    sim.restore(&before);
    sim.step();
    assert_eq!(sim.checkpoint(), after);
    sim.run(200);
    assert!(sim.item_entities().is_empty());
}

#[test]
fn a_single_resting_hen_requires_a_covered_dry_cauldron() {
    let stand = Pos::new(0, 0, 0);
    let lid = Pos::new(0, 1, 0);
    let mut sim = world(
        3953,
        &[(stand, "minecraft:cauldron"), (lid, "minecraft:stone")],
    );
    let hen = SpawnedBody {
        kind: "minecraft:chicken".into(),
        egg_lay_time: Some(1),
        leashed: false,
        pos: [0.5, 0.25, 0.5],
        motion: [0.0, -0.0784000015258789, 0.0],
        passengers: vec![],
        item_frame: None,
    };
    sim.spawn_authored_body(&hen).unwrap();
    // Up to 24 co-occupants fit inside a covered basin; the 25th refuses.
    let mut crammed = world(
        3953,
        &[(stand, "minecraft:cauldron"), (lid, "minecraft:stone")],
    );
    for _ in 0..24 {
        crammed.spawn_authored_body(&hen).unwrap();
    }
    assert!(crammed.spawn_authored_body(&hen).is_err());
    assert_eq!(sim.run(60), StopReason::Completed);
    let item = &sim.item_entities()[0];
    assert_eq!(item.item, ("minecraft:egg".into(), 1));
    assert_eq!(item.pos[1], 0.25);
    assert!(item.pos[0] <= 0.75 && item.pos[2] >= 0.25);
    sim.world_mut().set(lid, StateId::AIR);
    assert_eq!(sim.step(), StopReason::Unsupported);
    assert!(sim.refusal().unwrap().contains("movement AI"));
}

#[test]
fn eggs_in_unsupported_version_or_mixed_variant_stock_refuse() {
    let sim = launcher(3578, 0);
    let mut stacks = sim.inventory(DISPENSER).unwrap().stacks.clone();
    let check = |stock: &[ItemStack], version| {
        mc_tick::vanilla::validate_dispenser_contents_for_version(
            sim.world(),
            sim.registry(),
            DISPENSER,
            stock,
            Some(version),
        )
    };
    assert!(check(&stacks, 3120).is_err());
    assert!(check(&stacks, 3953).is_ok());
    stacks.push(ItemStack {
        slot: 4,
        id: "minecraft:brown_egg".into(),
        count: 1,
        contents: None,
    });
    assert!(check(&stacks, 3578).unwrap_err().contains("brown_egg"));
}

#[test]
fn dropper_and_offset_hopper_cart_transfer_through_the_same_chest_cart() {
    let dropper = Pos::new(2, 2, 0);
    let mut sim = world(
        3953,
        &[
            (dropper, "minecraft:dropper[facing=down,triggered=true]"),
            (Pos::new(2, 0, 0), "minecraft:stone"),
            (Pos::new(0, -1, 0), "minecraft:stone"),
        ],
    );
    let mut inventory = Inventory::empty(9);
    inventory.stacks.push(ItemStack {
        slot: 0,
        id: "minecraft:egg".into(),
        count: 2,
        contents: None,
    });
    sim.set_inventory(dropper, inventory);
    // The chest cart reaches into the dropper's facing cell on one side.
    // The opposite side falls within the offset hopper cart's pickup volume
    // but misses a search centred on the hopper cart's block.
    sim.spawn_minecart("minecraft:chest_minecart".into(), [1.9, 1.0, 0.5], [0.0; 3]);
    sim.spawn_minecart(
        "minecraft:hopper_minecart".into(),
        [0.99, 0.0, 0.5],
        [0.0; 3],
    );
    sim.schedule_tick(dropper, 0, TickPriority::Normal);
    assert_eq!(sim.step(), StopReason::Completed);
    assert_eq!(sim.inventory(dropper).unwrap().stacks[0].count, 1);
    assert!(sim.item_entities().is_empty());
    assert!(sim.minecarts()[0]
        .inventory
        .as_ref()
        .unwrap()
        .stacks
        .is_empty());
    assert_eq!(
        sim.minecarts()[1].inventory.as_ref().unwrap().stacks[0].count,
        1
    );
}

#[test]
fn falling_powder_changes_a_snare_and_pulses_the_observer_above() {
    let powder = Pos::new(0, 0, 0);
    let note = Pos::new(0, 1, 0);
    let watcher = Pos::new(0, 2, 0);
    let mut sim = world(
        3953,
        &[
            (Pos::new(0, -2, 0), "minecraft:stone"),
            (powder, "minecraft:magenta_concrete_powder"),
            (
                note,
                "minecraft:note_block[instrument=snare,note=0,powered=false]",
            ),
            (watcher, "minecraft:observer[facing=down,powered=false]"),
        ],
    );
    sim.schedule_tick(powder, 0, TickPriority::Normal);
    assert_eq!(sim.step(), StopReason::Completed);
    assert_eq!(sim.world().get(powder), StateId::AIR);
    assert_eq!(
        sim.registry().descriptor(sim.world().get(note)),
        Some("minecraft:note_block[instrument=harp,note=0,powered=false]")
    );
    assert_eq!(sim.run(2), StopReason::Completed);
    assert_eq!(
        sim.registry().descriptor(sim.world().get(watcher)),
        Some("minecraft:observer[facing=down,powered=true]")
    );
}

#[test]
fn hopper_transfer_does_not_reset_an_adjacent_triggered_dropper() {
    let hopper = Pos::new(0, 0, 0);
    let dropper = Pos::new(0, 0, 1);
    let state = "minecraft:dropper[facing=up,triggered=true]";
    let mut sim = world(
        3953,
        &[
            (hopper, "minecraft:hopper[enabled=true,facing=south]"),
            (dropper, state),
        ],
    );
    let mut inventory = Inventory::empty(5);
    inventory.stacks.push(ItemStack {
        slot: 0,
        id: "minecraft:egg".into(),
        count: 1,
        contents: None,
    });
    sim.set_inventory(hopper, inventory);
    sim.add_block_entity_ticker(hopper);
    assert_eq!(sim.step(), StopReason::Completed);
    assert!(sim.inventory(hopper).unwrap().stacks.is_empty());
    assert_eq!(sim.inventory(dropper).unwrap().stacks[0].count, 1);
    assert_eq!(
        sim.registry().descriptor(sim.world().get(dropper)),
        Some(state)
    );
}

#[test]
fn an_allay_passenger_can_push_a_later_cart_without_moving_its_own() {
    let mut sim = world(3953, &[(Pos::new(0, -1, 0), "minecraft:stone")]);
    let vehicle = sim.spawn_minecart("minecraft:minecart".into(), [0.5, 0.0, 0.5], [0.0; 3]);
    sim.spawn_authored_rider(
        vehicle,
        &SpawnedEntity::Body(SpawnedBody {
            kind: "minecraft:allay".into(),
            egg_lay_time: None,
            leashed: false,
            pos: [0.0; 3],
            motion: [0.0; 3],
            passengers: vec![],
            item_frame: None,
        }),
    )
    .unwrap();
    sim.spawn_minecart(
        "minecraft:furnace_minecart".into(),
        [0.5, f64::from(0.7_f32), 0.15],
        [0.0; 3],
    );
    assert_eq!(sim.step(), StopReason::Completed);
    assert_eq!(sim.minecarts()[0].pos[2], 0.5);
    assert_eq!(sim.minecarts()[1].pos[2], 0.15 - f64::from(0.05_f32));
}

#[test]
fn powered_skull_changes_are_visible_to_observers() {
    let skull = Pos::new(0, 0, 0);
    let watcher = Pos::new(0, -1, 0);
    let mut sim = world(
        3953,
        &[
            (
                skull,
                "minecraft:wither_skeleton_skull[powered=false,rotation=12]",
            ),
            (watcher, "minecraft:observer[facing=up,powered=false]"),
            (Pos::new(3, 3, 3), "minecraft:redstone_block"),
        ],
    );
    let power = sim.registry().get("minecraft:redstone_block").unwrap();
    sim.place_block(Pos::new(0, 0, 1), power);
    assert_eq!(
        sim.registry().descriptor(sim.world().get(skull)),
        Some("minecraft:wither_skeleton_skull[powered=true,rotation=12]")
    );
    assert_eq!(sim.run(2), StopReason::Completed);
    assert_eq!(
        sim.registry().descriptor(sim.world().get(watcher)),
        Some("minecraft:observer[facing=up,powered=true]")
    );
}

#[test]
fn a_piston_stops_at_a_beacon_or_hanging_sign() {
    for (block, pushed) in [
        ("minecraft:stone", true),
        ("minecraft:beacon", false),
        (
            "minecraft:cherry_hanging_sign[attached=false,rotation=4,waterlogged=false]",
            false,
        ),
    ] {
        let pos = Pos::new(0, 0, 1);
        let mut sim = world(
            3953,
            &[
                (
                    Pos::new(0, 0, 0),
                    "minecraft:piston[extended=false,facing=south]",
                ),
                (pos, block),
                (Pos::new(3, 3, 3), "minecraft:redstone_block"),
            ],
        );
        let power = sim.registry().get("minecraft:redstone_block").unwrap();
        sim.place_block(Pos::new(1, 0, 0), power);
        assert_eq!(sim.run(4), StopReason::Completed);
        assert_eq!(
            sim.registry().descriptor(sim.world().get(pos)) != Some(block),
            pushed,
            "{block}"
        );
    }
}
