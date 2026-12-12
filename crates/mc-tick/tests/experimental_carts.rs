//! Small, asset-free regressions for the supported 24w33a experiment subset.
use mc_tick::{Bounds, Pos, Simulation, Structure};

fn parse(blocks: &str, version: i32) -> Result<Structure, mc_tick::structure::StructureError> {
    // The feature list is intentionally before DataVersion.
    Structure::parse(&format!(
        r#"{{enabled_features:["minecraft:minecart_improvements","minecraft:redstone_experiments"],
        size:[4,2,2],palette:[{{Name:"minecraft:redstone_wire"}},{{Name:"minecraft:detector_rail"}}],
        blocks:[{blocks}],DataVersion:{version}}}"#
    ))
}

#[test]
fn experiment_gate_checks_version_rails_and_dust_steps() {
    let one = "{pos:[1,0,0],state:0}";
    let isolated = format!("{one},{{pos:[3,0,0],state:0}}");
    assert!(parse(&isolated, 4058).unwrap().experimental_minecarts);
    let error = parse(&isolated, 4059).unwrap_err().to_string();
    assert!(error.contains("minecart_improvements") && error.contains("redstone_experiments"));
    assert!(parse("{pos:[1,0,0],state:1}", 4058)
        .unwrap_err()
        .to_string()
        .contains("rails"));
    for pos in ["0,0,0", "2,0,0", "1,0,1", "2,1,0"] {
        let pair = format!("{one},{{pos:[{pos}],state:0}}");
        assert!(parse(&pair, 4058)
            .unwrap_err()
            .to_string()
            .contains("connected dust"));
    }
}

fn rig(experimental: bool) -> Simulation {
    let mut sim = Simulation::new(Bounds::new(Pos::new(-4, -4, -4), Pos::new(4, 4, 4)));
    sim.set_data_version(4058);
    sim.set_experimental_minecarts(experimental);
    let stone = sim.registry_mut().intern("minecraft:stone").unwrap();
    sim.world_mut().set(Pos::new(0, 0, 0), stone);
    let (solid, friction, heights, webs) = mc_tick::vanilla::physics_tables(sim.registry());
    sim.set_physics_tables(solid, friction, heights, webs);
    sim
}

#[test]
fn only_the_opt_in_profile_requires_actual_contact_before_pushing() {
    let velocities = |experimental, gap| {
        let mut sim = rig(experimental);
        for x in [0.5, 0.5 + gap] {
            sim.spawn_minecart("minecraft:minecart".into(), [x, 1.0, 0.5], [0.0; 3]);
        }
        sim.step();
        sim.minecarts()[0].vel[0]
    };
    assert!(velocities(false, 1.1) < 0.0);
    assert_eq!(velocities(true, 1.1), 0.0);
    assert!(velocities(true, f64::from(0.98_f32)) < 0.0);
}

#[test]
fn nan_vertical_travel_does_not_collide_with_a_distant_cart() {
    let mut sim = rig(true);
    sim.spawn_minecart(
        "minecraft:minecart".into(),
        [0.5, 2.0, 0.5],
        [0.0, f64::NAN, 0.1],
    );
    sim.spawn_minecart("minecraft:minecart".into(), [0.5, -1.0, 1.5], [0.0; 3]);
    sim.step();
    let cart = &sim.minecarts()[0];
    assert_eq!(cart.pos, [0.5, 2.0, 0.5]);
    assert!(cart.vel[1].is_nan());
    assert_eq!(cart.vel[2], 0.1 * 0.95);
}

#[test]
fn isolated_dust_notifies_its_connections_and_support_but_not_above() {
    use mc_tick::UpdateKind;
    let mut sim = rig(true);
    sim.set_experimental_redstone(true);
    let power = sim
        .registry_mut()
        .intern("minecraft:redstone_block")
        .unwrap();
    let wire = sim
        .registry_mut()
        .intern("minecraft:redstone_wire[east=side,north=none,power=0,south=none,west=side]")
        .unwrap();
    let source = Pos::new(-1, 1, 0);
    sim.world_mut().set(source, power);
    sim.world_mut().set(Pos::new(0, 1, 0), wire);
    mc_tick::intern_companions(sim.registry_mut());
    let mut table = std::mem::take(sim.behaviours_mut());
    mc_tick::register_all(sim.registry_mut(), &mut table);
    *sim.behaviours_mut() = table;
    sim.record_updates(true);
    sim.notify_neighbors(source);
    let notified = |p| {
        sim.recorded_updates()
            .iter()
            .any(|event| event.kind == UpdateKind::Neighbor && event.pos == p)
    };
    assert!(notified(Pos::new(1, 1, 0)), "connected east");
    assert!(notified(Pos::new(0, 0, 0)), "support");
    assert!(notified(Pos::new(0, 0, 1)), "through support");
    assert!(!notified(Pos::new(0, 1, 1)), "disconnected south");
    assert!(!notified(Pos::new(0, 2, 0)), "above wire");
    sim.world_mut().set(Pos::new(1, 1, 0), wire);
    sim.notify_neighbors(source);
    assert!(sim.refusal().unwrap().contains("isolated wires"));
}
