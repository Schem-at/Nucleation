//! Exercise the public API as a downstream Rust consumer, without Diplomat.
#![cfg(feature = "mc-tick")]

use nucleation::tick::{from_schematic, LoadError, Pos, Simulation, StopReason, TickSettleMode};
use nucleation::{BlockState, Entity, UniversalSchematic};

#[test]
fn native_loader_preserves_local_coordinates_and_world_physics() {
    let load: fn(
        &UniversalSchematic,
        TickSettleMode,
        Pos,
        &[&str],
    ) -> Result<Simulation, LoadError> = from_schematic;
    let mut schematic = UniversalSchematic::new("cart".into());
    schematic.metadata.source_data_version = Some(3700);
    schematic.set_block(-7, 3, 5, &BlockState::new("minecraft:stone"));
    schematic.set_block(-6, 6, 5, &BlockState::new("minecraft:stone"));
    schematic.add_entity(Entity::new("minecraft:minecart".into(), (-6.5, 5.0, 5.5)));
    let mut sim = load(
        &schematic,
        TickSettleMode::InWorld,
        Pos::new(29, 12, -86),
        &["minecraft:gold_block"],
    )
    .unwrap();
    assert!(sim.registry().get("minecraft:gold_block").is_some());
    assert_eq!(sim.tick_count(), 0);
    assert_eq!(sim.minecarts().len(), 1);
    assert_eq!(sim.minecarts()[0].pos, [0.5, 2.0, 0.5]);
    assert_eq!(sim.step(), StopReason::Completed);
    // A 1.20.4 cart falls in absolute doubles, then returns to local coordinates.
    let world_fall = (14.0_f64 - 0.04) - 12.0;
    assert_ne!(world_fall, 2.0 - 0.04);
    assert_eq!(sim.minecarts()[0].pos[1], world_fall);
}

#[test]
fn saved_wire_and_fresh_placement_are_distinct() {
    let mut schematic = UniversalSchematic::new("wire".into());
    schematic.set_block(0, 0, 0, &BlockState::new("minecraft:stone"));
    schematic.set_block(1, 1, 0, &BlockState::new("minecraft:redstone_block"));
    schematic
        .set_block_from_string(
            0,
            1,
            0,
            "minecraft:redstone_wire[east=none,north=none,power=0,south=none,west=none]",
        )
        .unwrap();
    for (mode, power) in [
        (TickSettleMode::InWorld, 0),
        (TickSettleMode::Quiet, 15),
        (TickSettleMode::Placement, 15),
    ] {
        let sim = from_schematic(&schematic, mode, Pos::new(0, 0, 0), &[]).unwrap();
        let wire = sim
            .registry()
            .descriptor(sim.world().get(Pos::new(0, 1, 0)))
            .unwrap();
        assert!(wire.contains(&format!("power={power},")), "{mode:?} {wire}");
    }
}

#[test]
fn unsupported_entities_are_named_and_oversize_builds_fail_before_conversion() {
    let mut schematic = UniversalSchematic::new("refuse".into());
    schematic.set_block(0, 0, 0, &BlockState::new("minecraft:stone"));
    schematic.add_entity(Entity::new("minecraft:creeper".into(), (0.5, 1.0, 0.5)));
    let load =
        |s: &UniversalSchematic| from_schematic(s, TickSettleMode::InWorld, Pos::new(0, 0, 0), &[]);
    assert!(
        matches!(load(&schematic), Err(LoadError::Simulation(detail)) if detail.contains("minecraft:creeper"))
    );
    schematic.set_block(200, 200, 200, &BlockState::new("minecraft:stone"));
    assert!(matches!(load(&schematic), Err(LoadError::Volume(_))));
}

#[test]
fn aperture_watch_requires_an_observed_transition_and_consecutive_ticks() {
    use nucleation::tick::{measure_aperture, ApertureWatch, Bounds};
    let mut schematic = UniversalSchematic::new("watch".into());
    schematic.set_block(0, 0, 0, &BlockState::new("minecraft:stone"));
    let p = Pos::new(0, 0, 0);
    let mut sim = from_schematic(&schematic, TickSettleMode::InWorld, p, &[]).unwrap();
    let bounds = Bounds::new(p, p);
    assert!(measure_aperture(&mut sim, bounds, 1, 2).is_err());
    assert_eq!(sim.tick_count(), 0);
    let mut watch = ApertureWatch::new(&sim, bounds, 2).unwrap();
    sim.place_block(p, sim.registry().get("minecraft:air").unwrap());
    sim.step();
    watch.observe(&sim).unwrap();
    assert!(watch.observe(&sim).is_err());
    assert_eq!(watch.reading().stable_clear_tick, None);
    sim.step();
    watch.observe(&sim).unwrap();
    assert_eq!(watch.reading().stable_clear_tick, Some(1));
    assert_eq!(
        measure_aperture(&mut sim, bounds, 6, 2)
            .unwrap()
            .first_clear_tick,
        None
    );
    assert!(watch.observe(&sim).is_err());
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn native_volume_budget_is_explicit_and_does_not_change_the_default() {
    use nucleation::tick::from_schematic_with_volume_limit;
    let origin = Pos::new(0, 0, 0);
    let mut s = UniversalSchematic::new("budget".into());
    let stone = BlockState::new("minecraft:stone");
    s.set_block(0, 0, 0, &stone);
    s.set_block(1, 1, 1, &stone);
    let load = |s: &UniversalSchematic, n| {
        from_schematic_with_volume_limit(s, TickSettleMode::InWorld, origin, &[], n)
    };
    assert!(matches!(load(&s, 7), Err(LoadError::Volume(_))));
    assert!(load(&s, 8).is_ok());
    s.set_block(200, 200, 200, &stone);
    assert!(matches!(
        from_schematic(&s, TickSettleMode::InWorld, origin, &[]),
        Err(LoadError::Volume(_))
    ));
    assert!(load(&s, 201 * 201 * 201).is_ok());
    assert!(matches!(
        from_schematic(&s, TickSettleMode::InWorld, origin, &[]),
        Err(LoadError::Volume(_))
    ));
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn native_budget_checks_the_padded_world_before_allocating_it() {
    let mut s = UniversalSchematic::new("thin".into());
    let stone = BlockState::new("minecraft:stone");
    // Unpadded 1x1 strip fits inside `max_cells`, while the 4-block margin on
    // each side multiplies volume by 9*9 = 81 and exceeds DEFAULT_GROWTH_LIMIT.
    let thin_len = ((mc_tick::world::DEFAULT_GROWTH_LIMIT / 81) + 100) as usize;
    s.set_block(0, 0, 0, &stone);
    s.set_block((thin_len - 1) as i32, 0, 0, &stone);
    let result = nucleation::tick::from_schematic_with_volume_limit(
        &s,
        TickSettleMode::InWorld,
        Pos::new(0, 0, 0),
        &[],
        thin_len,
    );
    assert!(matches!(result, Err(LoadError::Volume(detail)) if detail.contains("padded")));
}

#[test]
fn arrow_owner_uuid_survives_schem_to_sim_and_redirects_breeze_wind_charge() {
    use nucleation::formats::schematic::{from_schematic as parse_schem, to_schematic};
    use nucleation::NbtValue;
    use std::collections::HashMap;

    // Minimal self-contained Breeze + Arrow + Target Wall eye-tracker:
    // - Breeze in bamboo_chest_raft at (10.5, 5.1875, 10.5) -> breeze at (10.5, 5.6875, 10.5),
    //   firing Y = 5.6875 + 1.77f/2 + 0.3f = 6.8725.
    // - Iron golem 10 blocks west at (0.5, 5.0, 10.5).
    // - Arrow owned by player UUID [11, 22, 33, 44] resting on an iron trapdoor at (10, 6, 11)
    //   right beside the firing point at (10.5, 6.9999, 10.72) (within 0.3 margin).
    // - 5x5 target wall 10 blocks north at z = 0, x = 8..=12, y = 5..=9.
    let mut schem = UniversalSchematic::new("eye_tracker_unit".into());
    schem.metadata.source_data_version = Some(5023);
    let stone = BlockState::new("minecraft:stone");
    let target = BlockState::from_block_string("minecraft:target[power=0]").unwrap();
    schem.set_block(0, 4, 10, &stone);
    schem.set_block(10, 4, 10, &stone);
    for y in 5..=9 {
        for x in 8..=12 {
            schem.set_block(x, y, 0, &target);
        }
    }
    let trapdoor = BlockState::from_block_string(
        "minecraft:iron_trapdoor[facing=north,half=top,open=false,powered=false,waterlogged=false]",
    )
    .unwrap();
    schem.set_block(10, 6, 11, &trapdoor);

    let mut golem = Entity::new("minecraft:iron_golem".into(), (0.5, 5.0, 10.5));
    golem.nbt.insert(
        "Motion".into(),
        NbtValue::List(vec![
            NbtValue::Double(0.0),
            NbtValue::Double(-0.08 * f64::from(0.98_f32)),
            NbtValue::Double(0.0),
        ]),
    );
    schem.add_entity(golem);

    // Bamboo chest raft carrying Breeze (exact Chamber 3 relative offset:
    // raft/breeze at z=10.8125, trapdoor at (10, 6, 11), arrow at z=11.075 -> dz = +0.2625)
    let mut raft = Entity::new("minecraft:bamboo_chest_raft".into(), (10.5, 5.1875, 10.8125));
    let mut breeze = HashMap::new();
    breeze.insert("id".into(), NbtValue::String("minecraft:breeze".into()));
    breeze.insert(
        "Pos".into(),
        NbtValue::List(vec![
            NbtValue::Double(10.5),
            NbtValue::Double(5.6875),
            NbtValue::Double(10.8125),
        ]),
    );
    raft.nbt.insert(
        "Passengers".into(),
        NbtValue::List(vec![NbtValue::Compound(breeze)]),
    );
    schem.add_entity(raft);

    let owner_uuid = [11, 22, 33, 44];
    let mut arrow = Entity::new("minecraft:arrow".into(), (10.5, 6.9999, 11.075));
    arrow
        .nbt
        .insert("Owner".into(), NbtValue::IntArray(owner_uuid.to_vec()));
    arrow.nbt.insert("inGround".into(), NbtValue::Byte(1));
    arrow.nbt.insert("life".into(), NbtValue::Short(20));
    let mut in_bs = HashMap::new();
    in_bs.insert(
        "id".into(),
        NbtValue::String("minecraft:iron_trapdoor".into()),
    );
    let mut in_props = HashMap::new();
    in_props.insert("facing".into(), NbtValue::String("north".into()));
    in_props.insert("half".into(), NbtValue::String("top".into()));
    in_props.insert("open".into(), NbtValue::String("false".into()));
    in_props.insert("powered".into(), NbtValue::String("false".into()));
    in_props.insert("waterlogged".into(), NbtValue::String("false".into()));
    in_bs.insert("properties".into(), NbtValue::Compound(in_props));
    arrow
        .nbt
        .insert("inBlockState".into(), NbtValue::Compound(in_bs));
    schem.add_entity(arrow);

    // Round-trip through Sponge v3 `.schem` binary!
    let bytes = to_schematic(&schem).expect("encode .schem");
    let roundtripped = parse_schem(&bytes).expect("decode .schem");

    let mut hit_cells = Vec::new();
    for (yaw, pitch) in [
        (180.0_f32, 0.0_f32),   // straight north -> center (x=10)
        (170.0_f32, 0.0_f32),   // slightly west  -> x < 10
        (-170.0_f32, 0.0_f32),  // slightly east  -> x > 10
        (180.0_f32, -10.0_f32), // tilted up      -> y > center
    ] {
        let mut sim = from_schematic(
            &roundtripped,
            TickSettleMode::InWorld,
            Pos::new(0, 0, 0),
            &["minecraft:iron_trapdoor[facing=north,half=top,open=true,powered=true,waterlogged=false]"],
        )
        .expect("load into sim");
        assert_eq!(sim.arrows().len(), 1);
        assert_eq!(sim.arrows()[0].owner, Some(owner_uuid));
        sim.set_player_look(owner_uuid, yaw, pitch);

        // Breeze finishes charging on tick 15; open trapdoor right before so
        // the falling arrow intercepts the freshly fired breeze_wind_charge.
        sim.run(13);
        let open_td = sim
            .registry()
            .get("minecraft:iron_trapdoor[facing=north,half=top,open=true,powered=true,waterlogged=false]")
            .unwrap();
        // bb.min = (0, 4, 0) -> trapdoor (10, 6, 11) is local (10, 2, 11)
        sim.place_block(Pos::new(10, 2, 11), open_td);
        sim.run(30);

        let mut hit = None;
        for change in sim.recorded() {
            let desc = sim.registry().descriptor(change.to).unwrap_or("");
            if desc.starts_with("minecraft:target[power=") && desc != "minecraft:target[power=0]" {
                hit = Some((change.pos, desc.to_string()));
                break;
            }
        }
        let (pos, desc) = hit.unwrap_or_else(|| {
            panic!(
                "expected target hit for yaw={yaw}, pitch={pitch}; arrows={:?}, wcs={:?}",
                sim.arrows(),
                sim.wind_charges()
            )
        });
        hit_cells.push((yaw, pitch, pos, desc));
    }
    assert_eq!(hit_cells[0].2.x, 10, "straight north hits center x: {hit_cells:?}");
    assert!(
        hit_cells[1].2.x < hit_cells[0].2.x,
        "west yaw hits west of center: {hit_cells:?}"
    );
    assert!(
        hit_cells[2].2.x > hit_cells[0].2.x,
        "east yaw hits east of center: {hit_cells:?}"
    );
    assert!(
        hit_cells[3].2.y > hit_cells[0].2.y,
        "upward pitch hits higher y: {hit_cells:?}"
    );
}
