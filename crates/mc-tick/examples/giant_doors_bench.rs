//! Load, open + close, fingerprint, and phase-profile the Giant Piston Doors
//! (`door4`, `door7`, `door8`) in `mc-tick`.
//!
//! Usage:
//!   cargo run --release -p mc-tick --features live-wire-plans --example giant_doors_bench -- [door4|door7|door8|all]
use mc_tick::{Pos, Simulation, Structure};
use std::time::Instant;

struct DoorSpec {
    name: &'static str,
    path: &'static str,
    // Either lever click (`use_block`) or top-piston 2-tick redstone_block pulse (`place_block`).
    is_lever: bool,
    trigger: Pos,
    max_ticks: u64,
}

const DOORS: &[DoorSpec] = &[
    DoorSpec {
        name: "door4",
        path: "worlds/giant_doors/door4.snbt",
        is_lever: true,
        // world (211, 65, -159) - origin (161, 52, -181) = (50, 13, 22)
        trigger: Pos::new(50, 13, 22),
        max_ticks: 2000,
    },
    DoorSpec {
        name: "door7",
        path: "worlds/giant_doors/door7.snbt",
        is_lever: false,
        // world (283, 90, -84) - origin (192, 52, -106) = (91, 38, 22)
        trigger: Pos::new(91, 38, 22),
        max_ticks: 2000,
    },
    DoorSpec {
        name: "door8",
        path: "worlds/giant_doors/door8.snbt",
        is_lever: false,
        // world (428, 90, -84) - origin (400, 52, -138) = (28, 38, 54)
        trigger: Pos::new(28, 38, 54),
        max_ticks: 2000,
    },
];

fn state_fingerprint(sim: &Simulation, size: (i32, i32, i32)) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    let world = sim.world();
    let reg = sim.registry();
    for y in 0..size.1 {
        for z in 0..size.2 {
            for x in 0..size.0 {
                let s = world.get(Pos::new(x, y, z));
                if s.0 != 0 {
                    // Hash descriptor string so palette ordering doesn't affect parity hash.
                    let d = reg.descriptor(s).unwrap_or("");
                    h ^= (x as u64).wrapping_mul(0x9e3779b97f4a7c15)
                        ^ (y as u64).wrapping_mul(0xbf58476d1ce4e5b9)
                        ^ (z as u64).wrapping_mul(0x94d049bb133111eb);
                    for &b in d.as_bytes() {
                        h ^= b as u64;
                        h = h.wrapping_mul(0x100000001b3);
                    }
                }
            }
        }
    }
    h
}

fn run_door(spec: &DoorSpec, profile: bool, repeats: usize) {
    let text = std::fs::read_to_string(spec.path).expect("read snbt");
    let structure = Structure::parse(&text).expect("parse snbt");
    let bounds = structure.bounds(4);

    let mut sim = Simulation::new(bounds);
    if let Some(dv) = structure.data_version {
        sim.set_data_version(dv);
    }
    sim.set_rng_seed(0x4749_414E_5444_4F4F);
    {
        let (reg, world) = sim.registry_and_world_mut();
        structure.place(world, reg, Pos::new(0, 0, 0));
    }
    let rb_sid = sim.registry_mut().intern("minecraft:redstone_block").unwrap();
    let air_sid = sim.registry_mut().intern("minecraft:air").unwrap();
    mc_tick::intern_companions(sim.registry_mut());
    {
        let mut table = std::mem::take(sim.behaviours_mut());
        mc_tick::register_all(sim.registry_mut(), &mut table);
        *sim.behaviours_mut() = table;
    }
    {
        let (solidity, frictions, heights, webs) = mc_tick::vanilla::physics_tables(sim.registry());
        sim.set_physics_tables(solidity, frictions, heights, webs);
        let (water_kinds, bubble_kinds) = mc_tick::vanilla::fluid_tables(sim.registry());
        sim.set_fluid_tables(water_kinds, bubble_kinds);
        sim.set_lava_table(mc_tick::vanilla::lava_table(sim.registry()));
        let (rails, conductors) = mc_tick::vanilla::rail_tables(sim.registry());
        sim.set_rail_tables(rails, conductors);
    }
    for &(pos, sig) in &structure.comparator_outputs {
        sim.set_comparator_output(pos, sig);
    }
    for (pos, stacks) in &structure.inventories {
        let mut inv = mc_tick::inventory::Inventory::empty(27);
        for (i, st) in stacks.iter().enumerate() {
            if i < inv.stacks.len() {
                inv.stacks[i] = st.clone();
            }
        }
        sim.set_inventory(*pos, inv);
    }
    for &pos in &structure.block_entities {
        sim.mark_block_entity(pos);
    }
    let ticker_positions: Vec<Pos> = structure
        .blocks
        .iter()
        .filter_map(|&(pos, _)| {
            let sid = sim.world().get(pos);
            sim.behaviours()
                .get(sid)
                .is_some_and(|b| b.ticks_as_block_entity())
                .then_some(pos)
        })
        .collect();
    for pos in ticker_positions {
        sim.add_block_entity_ticker(pos);
    }
    sim.order_loaded_tickers(&structure, Pos::new(0, 0, 0));
    sim.mark_initial();

    let mut best_ms = f64::MAX;
    let mut last_phase_ns = [0u64; 10];
    let mut last_ticks = (0u64, 0u64);
    let mut last_writes = 0u64;
    let mut fp_open = 0u64;
    let mut fp_close = 0u64;

    for iter in 0..repeats {
        if iter > 0 {
            sim.reset();
        }
        let mut phase_ns = [0u64; 10];
        let gen0 = sim.world().state_gen();
        let t0 = Instant::now();

        let mut run_cycle = |sim: &mut Simulation| -> u64 {
            let mut ticks = 0u64;
            if spec.is_lever {
                sim.use_block(spec.trigger);
            } else {
                sim.place_block(spec.trigger, rb_sid);
                for _ in 0..2 {
                    if profile {
                        sim.step_profiled(&mut phase_ns);
                    } else {
                        sim.step();
                    }
                    ticks += 1;
                }
                sim.place_block(spec.trigger, air_sid);
            }
            for _ in 0..spec.max_ticks {
                if profile {
                    sim.step_profiled(&mut phase_ns);
                } else {
                    sim.step();
                }
                ticks += 1;
                if sim.is_quiescent() {
                    break;
                }
            }
            ticks
        };

        let t1 = run_cycle(&mut sim);
        if iter == 0 {
            fp_open = state_fingerprint(&sim, structure.size);
        }
        let t2 = run_cycle(&mut sim);
        if iter == 0 {
            fp_close = state_fingerprint(&sim, structure.size);
        }
        let ms = t0.elapsed().as_secs_f64() * 1000.0;
        if ms < best_ms {
            best_ms = ms;
        }
        last_ticks = (t1, t2);
        last_writes = sim.world().state_gen() - gen0;
        last_phase_ns = phase_ns;
    }

    let total_t = last_ticks.0 + last_ticks.1;
    let tps = (total_t as f64) / (best_ms / 1000.0);
    println!(
        "\n=== {} ({:?}, {} blocks) ===\n  Cycle1={}t, Cycle2={}t (total={}t) | Best: {:.2} ms | {:.0} TPS ({:.0}x vanilla) | writes={}\n  Hash open={:#018x} | close={:#018x}",
        spec.name,
        structure.size,
        structure.blocks.len(),
        last_ticks.0,
        last_ticks.1,
        total_t,
        best_ms,
        tps,
        tps / 20.0,
        last_writes,
        fp_open,
        fp_close
    );
    if profile {
        let tot: f64 = last_phase_ns.iter().map(|&n| n as f64).sum();
        for (i, p) in mc_tick::PHASE_ORDER.iter().enumerate() {
            if last_phase_ns[i] > 1_000 {
                println!(
                    "    {:20?}: {:8.2} ms ({:5.1}%)",
                    p,
                    last_phase_ns[i] as f64 / 1e6,
                    last_phase_ns[i] as f64 * 100.0 / tot.max(1.0)
                );
            }
        }
    }

    #[cfg(feature = "live-wire-plans")]
    if std::env::var_os("DOOR_TRANSITIONS").is_some() {
        use mc_tick::sim::TransitionAction;
        // 1) Cycle-level TransitionRunner benchmark (bit-exact warm replay!)
        sim.reset();
        // Advance 1 quiescent tick so sim.tick > 0 (TransitionRunner eligibility).
        sim.step();
        let mut runner = sim.transitions();
        let run_cycle_tr = |runner: &mut mc_tick::sim::TransitionRunner<'_>,
                            ticks: u64| {
            if spec.is_lever {
                runner.advance_action(TransitionAction::UseBlock(spec.trigger), ticks);
            } else {
                runner.advance_action(TransitionAction::PlaceBlock(spec.trigger, rb_sid), 2);
                runner.advance_action(
                    TransitionAction::PlaceBlock(spec.trigger, air_sid),
                    ticks - 2,
                );
            }
        };
        // Warmup 1 full cycle (2 misses / 4 misses)
        run_cycle_tr(&mut runner, last_ticks.0);
        let tr_open = state_fingerprint(runner.simulation(), structure.size);
        run_cycle_tr(&mut runner, last_ticks.1);
        let tr_close = state_fingerprint(runner.simulation(), structure.size);
        assert_eq!(tr_open, fp_open, "{} transition open hash mismatch!", spec.name);
        assert_eq!(tr_close, fp_close, "{} transition close hash mismatch!", spec.name);

        let warm_cycles = 50u64;
        let t0 = Instant::now();
        for _ in 0..warm_cycles {
            run_cycle_tr(&mut runner, last_ticks.0);
            run_cycle_tr(&mut runner, last_ticks.1);
        }
        let elapsed_s = t0.elapsed().as_secs_f64();
        let tr_open2 = state_fingerprint(runner.simulation(), structure.size);
        // After warm_cycles full open+close, we're at close state:
        assert_eq!(tr_open2, fp_close, "{} post-warm hash mismatch!", spec.name);
        let warm_tps = (warm_cycles * total_t) as f64 / elapsed_s;
        let st = runner.stats();
        println!(
            "  TransitionGraph (cycle): {:>11.0} TPS ({:.0}x vanilla) | {:.3} ms/cycle | hits={} misses={} (100% hash match)",
            warm_tps,
            warm_tps / 20.0,
            (elapsed_s * 1000.0) / warm_cycles as f64,
            st.hits,
            st.misses,
        );

        // 2) Per-tick (1-tick granularity!) TransitionRunner benchmark
        drop(runner);
        sim.reset();
        sim.step();
        let mut runner1 = sim.transitions();
        let run_cycle_1t = |runner: &mut mc_tick::sim::TransitionRunner<'_>, ticks: u64| {
            if spec.is_lever {
                runner.advance_action(TransitionAction::UseBlock(spec.trigger), 1);
                for _ in 1..ticks {
                    runner.advance_action(TransitionAction::None, 1);
                }
            } else {
                runner.advance_action(TransitionAction::PlaceBlock(spec.trigger, rb_sid), 1);
                runner.advance_action(TransitionAction::None, 1);
                runner.advance_action(TransitionAction::PlaceBlock(spec.trigger, air_sid), 1);
                for _ in 3..ticks {
                    runner.advance_action(TransitionAction::None, 1);
                }
            }
        };
        // Warmup 1 full open+close at 1-tick resolution
        run_cycle_1t(&mut runner1, last_ticks.0);
        assert_eq!(
            state_fingerprint(runner1.simulation(), structure.size),
            fp_open,
            "{} 1t open hash mismatch!",
            spec.name
        );
        run_cycle_1t(&mut runner1, last_ticks.1);
        assert_eq!(
            state_fingerprint(runner1.simulation(), structure.size),
            fp_close,
            "{} 1t close hash mismatch!",
            spec.name
        );
        let warm1 = 5u64;
        let t1 = Instant::now();
        for _ in 0..warm1 {
            run_cycle_1t(&mut runner1, last_ticks.0);
            run_cycle_1t(&mut runner1, last_ticks.1);
        }
        let elapsed1 = t1.elapsed().as_secs_f64();
        assert_eq!(
            state_fingerprint(runner1.simulation(), structure.size),
            fp_close,
            "{} 1t post-warm hash mismatch!",
            spec.name
        );
        let tps1 = (warm1 * total_t) as f64 / elapsed1;
        let st1 = runner1.stats();
        println!(
            "  TransitionGraph (1-tick): {:>10.0} TPS ({:.0}x vanilla) | {:.2} ms/cycle | hits={} misses={} (100% hash match)",
            tps1,
            tps1 / 20.0,
            (elapsed1 * 1000.0) / warm1 as f64,
            st1.hits,
            st1.misses,
        );
    }
}

fn main() {
    let filter = std::env::args().nth(1).unwrap_or_else(|| "all".to_string());
    let profile = std::env::var_os("DOOR_PROFILE").is_some();
    let repeats: usize = std::env::var("DOOR_REPEAT")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(2);
    for spec in DOORS {
        if filter == "all" || filter == spec.name {
            run_door(spec, profile, repeats);
        }
    }
}
