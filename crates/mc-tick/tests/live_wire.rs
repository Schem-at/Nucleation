//! Differential checks for local dust plans and the real update scheduler.
#![cfg(feature = "live-wire-plans")]
use mc_tick::wire::WireWorld;
use mc_tick::{
    embed::SimulationBuilder, BehaviourTable, Bounds, Pos, PowerSource, Simulation, StateId,
    StateRegistry, World, ALL_DIRS,
};
use std::sync::Arc;

const WIRE: &str = "minecraft:redstone_wire[east=side,north=none,power=0,south=none,west=side]";
const LEVER: &str = "minecraft:lever[face=floor,facing=east,powered=false]";
const STONE: &str = "minecraft:stone";
const POWER: &str = "minecraft:redstone_block";
const CMP: &str = "minecraft:comparator[facing=west,mode=subtract,powered=true]";

fn p(x: i32, y: i32, z: i32) -> Pos {
    Pos::new(x, y, z)
}
fn bounds() -> Bounds {
    Bounds::new(p(-6, -5, -6), p(12, 6, 6))
}

#[test]
fn clones_and_replaced_rule_tables_cannot_reuse_stale_masks() {
    // The same raw ID represents different blocks under two registries.
    let make = |name: &str| {
        let mut r = StateRegistry::default();
        let dust = r.intern(WIRE).unwrap();
        let side = r.intern(name).unwrap();
        mc_tick::intern_companions(&mut r);
        let rules = Arc::new(mc_tick::register_all(
            &mut r,
            &mut BehaviourTable::default(),
        ));
        (dust, side, rules)
    };
    let (dust, side, inert) = make(STONE);
    let (wire, power, active) = make(POWER);
    assert_eq!((dust, side), (wire, power));
    let mut w = World::new(bounds());
    let pos = p(0, 0, 0);
    w.set(pos, dust);
    w.set(p(1, 0, 0), side);
    let outputs = mc_tick::behaviour::ComparatorOutputs::default();
    assert_eq!(inert.live_target(&mut w, &outputs, pos), Some(0));
    assert_eq!(w.live_wire_plan_stats().builds, 1);
    let copy = w.clone();
    assert_eq!(copy.live_wire_plan_stats().table_bytes, 0);
    assert_eq!(active.live_target(&mut w, &outputs, pos), Some(15));
    assert_eq!(inert.live_target(&mut w, &outputs, pos), Some(0));
    assert!(copy == w);
}

#[test]
fn live_readers_survive_structural_edits_and_silent_analog_writes() {
    let mut registry = StateRegistry::default();
    let mut palette = vec![StateId::AIR];
    for name in [
        STONE,
        "minecraft:glass",
        POWER,
        WIRE,
        CMP,
        LEVER,
        "minecraft:lever[face=floor,facing=east,powered=true]",
        "minecraft:redstone_wire[east=side,north=none,power=11,south=none,west=side]",
        "minecraft:redstone_wire[east=side,north=none,power=4,south=none,west=side]",
        "minecraft:light_weighted_pressure_plate[power=2]",
        "minecraft:light_weighted_pressure_plate[power=9]",
        "minecraft:repeater[delay=1,facing=west,locked=false,powered=true]",
        "minecraft:repeater[delay=1,facing=east,locked=false,powered=true]",
        "minecraft:redstone_torch[lit=true]",
    ] {
        palette.push(registry.intern(name).unwrap());
    }
    mc_tick::intern_companions(&mut registry);
    let rules = Arc::new(mc_tick::register_all(
        &mut registry,
        &mut BehaviourTable::default(),
    ));
    let mut world = World::new(bounds());
    let origin = p(0, 0, 0);
    world.set(origin, registry.get(WIRE).unwrap());
    let rear = p(-1, 0, 0);
    world.set(rear, registry.get(CMP).unwrap());
    let mut outputs = mc_tick::behaviour::ComparatorOutputs::default();
    for level in [15, 4, 9, 0] {
        outputs.insert(rear, level);
        assert_eq!(rules.live_target(&mut world, &outputs, origin), Some(level));
    }
    world.set(p(8, 1, 2), registry.get(STONE).unwrap());
    assert_eq!(world.live_wire_plan_stats().builds, 1);
    assert_eq!(world.live_wire_plan_stats().invalidations, 0);
    world.set(rear, registry.get(STONE).unwrap());
    assert_eq!(world.live_wire_plan_stats().invalidations, 1);
    world.set(p(-2, 0, 0), registry.get(CMP).unwrap());
    for level in [6, 2, 14] {
        outputs.insert(p(-2, 0, 0), level);
        assert_eq!(rules.live_target(&mut world, &outputs, origin), Some(level));
    }
    let mut seed = 764283u64;
    let mut random = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed as usize
    };
    let mut nearby = Vec::new();
    for d in ALL_DIRS {
        nearby.push(origin.offset(d));
        for e in ALL_DIRS {
            let q = origin.offset(d).offset(e);
            if q != origin {
                nearby.push(q)
            }
        }
    }
    for i in 0..20000 {
        let q = nearby[random() % nearby.len()];
        world.set(q, palette[random() % palette.len()]);
        outputs.insert(q, (random() & 15) as u8);
        // Ordinary signal_strength includes dust. Zero only dust strengths
        // on a copy to reconstruct the no-wire query independently.
        let mut w = world.clone();
        for &n in &nearby {
            if rules.wire_power(&w, n).is_some() {
                w.set(n, registry.get(WIRE).unwrap());
            }
        }
        let mut reference = 0;
        for dir in ALL_DIRS {
            reference = reference.max(rules.signal_strength(
                &w,
                &outputs,
                origin.offset(dir),
                dir.opposite(),
            ));
        }
        let expected = reference.max(rules.incoming_signal(&world, origin));
        assert_eq!(
            rules.live_target(&mut world, &outputs, origin),
            Some(expected),
            "mutation {i}"
        );
    }
    assert!(rules
        .live_target(&mut world, &outputs, bounds().min)
        .is_none());
    // A growth changes the strides. The original cells remain at world coordinates.
    let old = rules.live_target(&mut world, &outputs, origin);
    assert!(world.grow_to_include(p(-10, -8, -10)));
    assert_eq!(rules.live_target(&mut world, &outputs, origin), old);
    world.set_live_wire_plans(false);
    assert_eq!(rules.live_target(&mut world, &outputs, origin), None);
    world.set_live_wire_plans(true);
    assert_eq!(rules.live_target(&mut world, &outputs, origin), old);
}

fn piston(enabled: bool) -> Simulation {
    let mut b = SimulationBuilder::new(bounds());
    for x in -1..=6 {
        b.set_block(p(x, 0, 0), STONE)
    }
    b.set_block(p(-1, 1, 0), LEVER);
    b.set_block(
        p(0, 1, 0),
        "minecraft:sticky_piston[extended=false,facing=east]",
    );
    b.set_block(p(1, 1, 0), POWER);
    for x in 3..=5 {
        b.set_block(p(x, 1, 0), WIRE)
    }
    b.set_block(p(6, 1, 0), "minecraft:redstone_lamp[lit=false]");
    let mut s = b.build().unwrap();
    s.world_mut().set_live_wire_plans(enabled);
    s.record_updates(true);
    s.settle();
    s.run(12);
    s
}

#[test]
fn sticky_piston_moves_a_source_past_cached_dust() {
    let (mut a, mut b) = (piston(false), piston(true));
    for high in [true, false, true, false] {
        let previous = b.world().live_wire_plan_stats();
        for sim in [&mut a, &mut b] {
            sim.use_block(p(-1, 1, 0))
        }
        for _ in 0..12 {
            a.step();
            b.step();
            assert_eq!(a.world(), b.world());
            assert_eq!(a.recorded(), b.recorded());
            assert_eq!(a.recorded_updates(), b.recorded_updates());
        }
        let state = b.world().get(p(6, 1, 0));
        let stats = b.world().live_wire_plan_stats();
        assert!(stats.builds > previous.builds);
        assert!(stats.invalidations > previous.invalidations);
        assert_eq!(
            b.registry().descriptor(state).unwrap().contains("lit=true"),
            high
        );
    }
}

#[test]
fn entities_change_weighted_plate_strength_while_dust_is_cached() {
    let make = || {
        let mut builder = SimulationBuilder::new(bounds());
        for x in 0..=2 {
            builder.set_block(p(x, 0, 0), STONE);
        }
        builder.set_block(
            p(0, 1, 0),
            "minecraft:light_weighted_pressure_plate[power=0]",
        );
        builder.set_block(p(1, 1, 0), WIRE);
        builder.set_block(p(2, 1, 0), WIRE);
        builder.build().unwrap()
    };
    let (mut a, mut b) = (make(), make());
    a.world_mut().set_live_wire_plans(false);
    for sim in [&mut a, &mut b] {
        sim.record_updates(true);
        sim.settle();
        sim.run(12);
    }
    for count in 1..=3 {
        for sim in [&mut a, &mut b] {
            sim.spawn_frozen_entity("minecraft:small_fireball".into(), [0.5, 1.0, 0.5])
                .unwrap();
        }
        for _ in 0..24 {
            a.step();
            b.step();
            assert_eq!(a.world(), b.world());
            assert_eq!(a.recorded(), b.recorded());
            assert_eq!(a.recorded_updates(), b.recorded_updates());
        }
        let state = b.world().get(p(1, 1, 0));
        let desc = b.registry().descriptor(state).unwrap();
        assert!(desc.contains(&format!("power={count},")), "{desc}");
    }
    assert!(b.world().live_wire_plan_stats().builds > 0);
}

/// Steady workload with structural edits, scheduled ticks, and live entities.
/// Run explicitly in release mode so ordinary tests do not time the machine.
#[test]
#[ignore = "manual throughput benchmark"]
fn piston_bank_throughput() {
    const LANES: i32 = 32;
    const STEPS: usize = 128;
    println!("round,plans,game_ticks,ms,builds,invalidations,table_bytes");
    for round in 1..=6 {
        for enabled in [round % 2 == 0, round % 2 != 0] {
            let mut b = SimulationBuilder::new(Bounds::new(p(-5, -3, -4), p(19, 5, LANES * 3 + 2)));
            for lane in 0..LANES {
                let z = 3 * lane;
                for x in -1..=15 {
                    b.set_block(p(x, 0, z), STONE);
                }
                b.set_block(p(-1, 1, z), LEVER);
                b.set_block(
                    p(0, 1, z),
                    "minecraft:sticky_piston[extended=false,facing=east]",
                );
                b.set_block(p(1, 1, z), POWER);
                for x in 3..=14 {
                    b.set_block(p(x, 1, z), WIRE);
                }
                b.set_block(
                    p(15, 1, z),
                    "minecraft:light_weighted_pressure_plate[power=0]",
                );
            }
            let mut s = b.build().unwrap();
            s.world_mut().set_live_wire_plans(enabled);
            s.discard_recording();
            for lane in 0..LANES {
                s.spawn_frozen_entity(
                    "minecraft:small_fireball".into(),
                    [15.5, 1.0, (3 * lane) as f64 + 0.5],
                )
                .unwrap();
            }
            s.settle();
            s.run(24);
            let mut elapsed = std::time::Duration::ZERO;
            for i in 0..STEPS {
                let t = std::time::Instant::now();
                for lane in 0..LANES {
                    s.use_block(p(-1, 1, 3 * lane));
                }
                s.run(12);
                elapsed += t.elapsed();
                let expected = if i % 2 == 0 { "power=4," } else { "power=1," };
                for lane in 0..LANES {
                    let state = s.world().get(p(14, 1, 3 * lane));
                    let desc = s.registry().descriptor(state).unwrap();
                    assert!(desc.contains(expected), "{desc}");
                }
            }
            let stats = s.world().live_wire_plan_stats();
            assert_eq!(stats.invalidations > 0, enabled);
            println!(
                "{round},{enabled},{},{:.3},{},{},{}",
                STEPS * 12,
                elapsed.as_secs_f64() * 1000.0,
                stats.builds,
                stats.invalidations,
                stats.table_bytes
            );
        }
    }
}
