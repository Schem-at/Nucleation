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
    s.set_block(0, 0, 0, &stone);
    s.set_block(399_999, 0, 0, &stone);
    let result = nucleation::tick::from_schematic_with_volume_limit(
        &s,
        TickSettleMode::InWorld,
        Pos::new(0, 0, 0),
        &[],
        400_000,
    );
    assert!(matches!(result, Err(LoadError::Volume(detail)) if detail.contains("padded")));
}
