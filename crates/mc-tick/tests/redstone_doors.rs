//! Synthetic regressions for signal order and conduction seen in the
//! playerless 1.20.1, 1.20.2 and 1.20.4 captures from run_door_capture.py.
//! The change log counts from zero. The captures count completed ticks.
use mc_tick::{intern_companions, register_all, Bounds, Pos, Simulation};

fn circuit(blocks: &[(Pos, &str)]) -> Simulation {
    let mut sim = Simulation::new(Bounds::new(Pos::new(-3, -3, -3), Pos::new(6, 6, 6)));
    for &(pos, descriptor) in blocks {
        let id = sim.registry_mut().intern(descriptor).unwrap();
        sim.world_mut().set(pos, id);
    }
    intern_companions(sim.registry_mut());
    let mut table = std::mem::take(sim.behaviours_mut());
    register_all(sim.registry_mut(), &mut table);
    *sim.behaviours_mut() = table;
    sim.record();
    sim
}

const LEVER: &str = "minecraft:lever[face=floor,facing=east,powered=false]";
const WATCH_UP: &str = "minecraft:observer[facing=up,powered=false]";

#[test]
fn repeater_notifies_its_output_before_its_own_watcher() {
    // Two observers schedule in one game tick. On 1.20.4 the observer
    // watching the lamp has the smaller ScheduledTick.subTickOrder.
    let lever = Pos::new(0, 3, 0);
    let under_repeater = Pos::new(1, 2, 0);
    let under_lamp = Pos::new(2, 1, 0);
    let mut sim = circuit(&[
        (lever, LEVER),
        (
            Pos::new(1, 3, 0),
            "minecraft:repeater[delay=1,facing=west,locked=false,powered=false]",
        ),
        (Pos::new(2, 3, 0), "minecraft:stone"),
        (Pos::new(2, 2, 0), "minecraft:redstone_lamp[lit=false]"),
        (under_repeater, WATCH_UP),
        (under_lamp, WATCH_UP),
    ]);
    sim.use_block(lever);
    sim.run(4);
    let watchers: Vec<_> = sim
        .recorded()
        .iter()
        .filter(|c| c.pos == under_repeater || c.pos == under_lamp)
        .map(|c| (c.tick + 1, c.pos))
        .collect();
    assert_eq!(watchers, [(4, under_lamp), (4, under_repeater)]);
}

#[test]
fn soul_sand_conducts_a_weighted_plate_to_a_quasi_connected_piston() {
    let piston = Pos::new(0, 0, 0);
    for (support, extends) in [("minecraft:soul_sand", true), ("minecraft:glass", false)] {
        let mut sim = circuit(&[
            (
                piston,
                "minecraft:sticky_piston[extended=false,facing=east]",
            ),
            (Pos::new(0, 2, 0), support),
            (
                Pos::new(0, 3, 0),
                "minecraft:light_weighted_pressure_plate[power=1]",
            ),
        ]);
        sim.notify_neighbors(Pos::new(0, 1, 0));
        sim.step();
        let state = sim.registry().descriptor(sim.world().get(piston)).unwrap();
        assert_eq!(state.contains("extended=true"), extends, "{support}");
    }
    assert!(!mc_tick::vanilla::is_collision_full_cube(
        "minecraft:soul_sand"
    ));
}

#[test]
fn dropper_trigger_and_release_each_pulse_an_observer() {
    let lever = Pos::new(0, 1, 0);
    let observer = Pos::new(1, 0, 0);
    let mut sim = circuit(&[
        (lever, LEVER),
        (
            Pos::new(1, 1, 0),
            "minecraft:dropper[facing=up,triggered=false]",
        ),
        (observer, WATCH_UP),
    ]);
    for _ in 0..2 {
        sim.use_block(lever);
        sim.run(6);
    }
    let edges: Vec<_> = sim
        .recorded()
        .iter()
        .filter(|c| c.pos == observer)
        .map(|c| c.tick + 1)
        .collect();
    assert_eq!(edges, [2, 4, 8, 10]);
}

#[test]
fn mangrove_roots_conduct_detector_rail_power_to_a_piston() {
    let piston = Pos::new(0, 0, 0);
    let roots = Pos::new(0, 1, 0);
    let mut sim = circuit(&[
        (piston, "minecraft:piston[extended=false,facing=east]"),
        (roots, "minecraft:mangrove_roots[waterlogged=false]"),
        (
            Pos::new(0, 2, 0),
            "minecraft:detector_rail[powered=true,shape=east_west,waterlogged=false]",
        ),
    ]);
    sim.notify_neighbors(roots);
    sim.step();
    let state = sim.registry().descriptor(sim.world().get(piston)).unwrap();
    assert!(state.contains("extended=true"), "{state}");
}

#[test]
fn egg_projectiles_are_refused_before_settle_even_with_an_adjacent_target() {
    use mc_test::{try_build_sim, SettleMode};
    let build = |container: &str, facing: &str, item: &str| {
        let snbt = format!(
            r#"{{
                size:[2,1,1],
                palette:[
                    {{Name:"minecraft:{container}",Properties:{{facing:"{facing}",triggered:"false"}}}},
                    {{Name:"minecraft:target",Properties:{{power:"0"}}}}
                ],
                blocks:[
                    {{state:0,pos:[0,0,0],nbt:{{Items:[{{id:"{item}",Slot:2b,count:16}}]}}}},
                    {{state:1,pos:[1,0,0]}}
                ],
                entities:[]
            }}"#
        );
        let structure = mc_tick::Structure::parse(&snbt).unwrap();
        try_build_sim(
            &structure,
            Pos::default(),
            SettleMode::InWorld,
            &[],
            &[],
            None,
            "projectile",
        )
        .map(|_| ())
    };
    for egg in ["minecraft:egg", "minecraft:blue_egg", "minecraft:brown_egg"] {
        let message = build("dispenser", "east", egg).unwrap_err();
        for term in [egg, "slot 2", "adjacent target", "hatching"] {
            assert!(message.contains(term), "{message}");
        }
        let message = build("dispenser", "west", egg).unwrap_err();
        assert!(!message.contains("adjacent target"), "{message}");
        build("dropper", "east", egg).unwrap();
    }
    build("dispenser", "east", "minecraft:stone").unwrap();
}
