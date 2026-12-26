//! Local 1.20 regression rigs. Geometry and velocity rules are from the
//! server traces produced by tools/gametest/run_door_capture.py.
use mc_tick::{Bounds, Pos, Simulation, Structure};

fn rig(pos: Pos, state: &str) -> Simulation {
    let mut sim = Simulation::new(Bounds::new(Pos::new(-4, -4, -4), Pos::new(4, 4, 4)));
    sim.set_data_version(3700);
    let id = sim.registry_mut().intern(state).unwrap();
    sim.world_mut().set(pos, id);
    mc_tick::intern_companions(sim.registry_mut());
    let mut table = std::mem::take(sim.behaviours_mut());
    mc_tick::register_all(sim.registry_mut(), &mut table);
    *sim.behaviours_mut() = table;
    let (solid, friction, heights, webs) = mc_tick::vanilla::physics_tables(sim.registry());
    sim.set_physics_tables(solid, friction, heights, webs);
    sim
}

#[test]
fn a_cart_inside_soul_sand_stops_on_the_next_voxel_plane() {
    let mut sim = rig(Pos::new(0, 0, 0), "minecraft:soul_sand");
    sim.spawn_minecart("minecraft:minecart".into(), [0.5, 0.76, 0.5], [0.0; 3]);
    sim.run(5);
    assert_eq!(sim.minecarts()[0].pos, [0.5, 0.75, 0.5]);
}

#[test]
fn a_nonfinite_furnace_cart_still_ticks_the_finite_velocity_components() {
    let mut sim = rig(Pos::new(0, -2, 0), "minecraft:stone");
    let pos = [0.5, 1.5, 0.5];
    sim.spawn_minecart(
        "minecraft:furnace_minecart".into(),
        pos,
        [f64::NAN, 0.0, 0.3],
    );
    sim.step();
    let cart = &sim.minecarts()[0];
    assert_eq!(cart.pos, pos);
    assert!(cart.vel[0].is_nan());
    assert_eq!(cart.vel[1], -0.04 * 0.95);
    assert_eq!(cart.vel[2], 0.2 * 0.95);
}

#[test]
fn neighbouring_collision_shapes_can_reach_an_air_cell() {
    let at = Pos::new(0, 0, 0);
    let bounds = Bounds::new(at, at);
    let above = Pos::new(0, 1, 0);
    let head = rig(
        above,
        "minecraft:piston_head[facing=up,short=false,type=normal]",
    );
    assert!(head.has_block_collision(bounds));
    let cube = rig(above, "minecraft:stone");
    assert!(!cube.has_block_collision(bounds));
    let fence = rig(
        Pos::new(0, -1, 0),
        "minecraft:cherry_fence[east=false,north=false,south=false,waterlogged=false,west=false]",
    );
    assert!(fence.has_block_collision(bounds));
}

#[test]
fn a_stand_falls_after_its_support_is_removed_and_restores_with_it() {
    let floor = Pos::new(0, 0, 0);
    let mut sim = rig(floor, "minecraft:stone");
    let gravity = -0.08 * f64::from(0.98_f32);
    let stand = mc_tick::structure::SpawnedBody {
        egg_lay_time: None,
        kind: "minecraft:armor_stand".into(),
        pos: [0.5, 1.0, 0.5],
        motion: [0.0, gravity, 0.0],
        leashed: false,
        passengers: Vec::new(),
        item_frame: None,
    };
    sim.spawn_authored_body(&stand).unwrap();
    sim.step();
    let checkpoint = sim.checkpoint();
    sim.world_mut().set(floor, mc_tick::StateId::AIR);
    sim.step();
    assert_eq!(sim.entity_bodies()[0].min[1], 1.0 + gravity);
    sim.restore(&checkpoint);
    sim.step();
    assert_eq!(sim.entity_bodies()[0].min[1], 1.0);
}

#[test]
fn incompatible_entity_states_and_experimental_physics_are_explicit() {
    for (kind, fields, why) in [
        ("armor_stand", "Small:1b", "small"),
        ("armor_stand", "Marker:1b", "marker"),
        (
            "armor_stand",
            "Motion:[0.0d,-0.0784000015258789d,0.0d],OnGround:1b,Health:4.0f",
            "full health",
        ),
    ] {
        let text = format!(
            r#"{{size:[1,1,1],palette:[],blocks:[],entities:[{{pos:[0,0,0],nbt:{{id:"minecraft:{kind}",{fields}}}}}]}}"#
        );
        let error = Structure::parse(&text).unwrap_err();
        assert!(error.to_string().contains(why), "{error}");
    }
    let text = r#"{enabled_features:["minecraft:minecart_improvements","minecraft:redstone_experiments"],size:[1,1,1],palette:[],blocks:[]}"#;
    let error = Structure::parse(text).unwrap_err().to_string();
    assert!(error.contains("minecart_improvements") && error.contains("redstone_experiments"));
}

#[test]
fn no_gravity_skips_the_impulse_but_preserves_motion_and_checkpoints() {
    use mc_tick::structure::SpawnedEntity;
    for (y_velocity, no_gravity) in [(0.0, true), (0.125, true), (0.0, false)] {
        let snbt = format!(
            r#"{{size:[1,4,1],palette:[],blocks:[],entities:[{{pos:[0.5,2.0,0.5],nbt:{{id:"minecraft:minecart",NoGravity:{}b,Motion:[0.0d,{y_velocity}d,0.0d]}}}}]}}"#,
            u8::from(no_gravity)
        );
        let structure = Structure::parse(&snbt).unwrap();
        let SpawnedEntity::Minecart(cart) = &structure.entities[0] else {
            panic!("expected minecart")
        };
        let mut sim = Simulation::new(structure.bounds(4));
        sim.set_data_version(4433);
        sim.spawn_authored_minecart(cart, None);
        let start = sim.checkpoint();
        let expected = 2.0 + y_velocity - if no_gravity { 0.0 } else { 0.04 };
        for _ in 0..2 {
            assert_eq!(sim.step(), mc_tick::StopReason::Completed);
            let moved = &sim.minecarts()[0];
            assert_eq!(moved.pos[1], expected);
            if y_velocity > 0.0 {
                assert!(moved.vel[1] > 0.0 && moved.vel[1] < y_velocity);
            }
            sim.restore(&start);
        }
    }
}
