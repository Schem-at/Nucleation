//! Exercise guards against branches that share similar visible layouts.
#![cfg(feature = "live-wire-plans")]
use mc_test::{build_sim, SettleMode};
use mc_tick::{Pos, Simulation, StopReason, Structure};
const VAULT: &str = include_str!("corpus/structures/door_4x4_vault_inworld.snbt");
const HIPSTER: &str = include_str!("corpus/structures/hipster_door.snbt");
const SWITCH: Pos = Pos::new(7, 5, 1);

fn door(hipster: bool) -> Simulation {
    let (text, origin, version) = if hipster {
        (HIPSTER, Pos::new(0, 0, 0), Some(2730))
    } else {
        (VAULT, Pos::new(36, -64, 0), None)
    };
    let mut sim = build_sim(
        &Structure::parse(text).unwrap(),
        origin,
        SettleMode::InWorld,
        &[],
        &[],
        version,
        "transition",
    );
    sim.set_rng_seed(0);
    sim.discard_recording();
    sim.run(10);
    sim
}

#[test]
fn timed_branches_and_intrastroke_interrupts() {
    let (mut a, mut b) = (door(false), door(false));
    let mut t = b.transitions();
    for cycle in 0..5 {
        for n in 0..70 {
            let click = if cycle == 4 {
                [0, 5, 20, 35, 37].contains(&n)
            } else {
                n == 0 || n == 30
            };
            if click {
                a.use_block(SWITCH);
            }
            a.step();
            assert_eq!(t.advance(click.then_some(SWITCH), 1), StopReason::Completed);
            assert!(
                a.checkpoint() == t.simulation().checkpoint(),
                "{cycle} tick {n}"
            );
        }
        if cycle == 3 {
            assert!(t.stats().hits > 20);
        }
    }
}

#[test]
fn hopper_inventory_and_rng_continue_after_reuse() {
    let (mut a, mut b) = (door(true), door(true));
    let p = Pos::new(12, 7, 13);
    let mut t = b.transitions();
    for i in 0..14 {
        let dt = if i == 12 { 4 } else { 160 };
        a.use_block(p);
        a.run(dt);
        t.advance(Some(p), dt);
        assert!(a.checkpoint() == t.simulation().checkpoint(), "click {i}");
    }
    assert!(t.stats().hits >= 6);
}

#[test]
fn edits_clear_history_and_tracing_and_entities_bypass() {
    let mut s = door(false);
    let mut t = s.transitions();
    for _ in 0..6 {
        t.advance(Some(SWITCH), 40);
    }
    assert!(t.stats().hits > 0);
    let misses = t.stats().misses;
    t.simulation_mut()
        .world_mut()
        .set(Pos::new(1, 1, 1), mc_tick::StateId::AIR);
    t.advance(Some(SWITCH), 40);
    assert_eq!(t.stats().misses, misses + 1);
    t.simulation_mut().record_updates(true);
    t.advance(Some(SWITCH), 40);
    assert!(!t.simulation().recorded_updates().is_empty());
    t.simulation_mut().record_updates(false);
    t.simulation_mut()
        .spawn_frozen_entity("minecraft:small_fireball".into(), [3.5, 1., 2.5])
        .unwrap();
    t.advance(Some(SWITCH), 40);
    assert_eq!(t.stats().bypasses, 2);
}

#[test]
fn place_block_and_dynamic_resume_after_transition_hit() {
    use mc_tick::sim::TransitionAction;
    let (mut a, mut b) = (door(false), door(false));
    let rb = a.registry_mut().intern("minecraft:redstone_block").unwrap();
    let _ = b.registry_mut().intern("minecraft:redstone_block").unwrap();
    let air = mc_tick::StateId::AIR;
    let trigger = Pos::new(SWITCH.x, SWITCH.y + 1, SWITCH.z);

    {
        let mut t = b.transitions();
        for cycle in 0..4 {
            a.place_block(trigger, rb);
            a.run(2);
            a.place_block(trigger, air);
            a.run(38);

            assert_eq!(
                t.advance_action(TransitionAction::PlaceBlock(trigger, rb), 2),
                StopReason::Completed
            );
            assert_eq!(
                t.advance_action(TransitionAction::PlaceBlock(trigger, air), 38),
                StopReason::Completed
            );
            assert!(
                a.checkpoint() == t.simulation().checkpoint(),
                "place_block cycle {cycle}"
            );
        }
        assert!(t.stats().hits >= 4);
    }

    // Resume normal dynamic simulation AFTER TransitionRunner hits (which
    // lazily invalidated power_chunks) and verify 100% bit-exact parity.
    a.use_block(SWITCH);
    b.use_block(SWITCH);
    a.run(45);
    b.run(45);
    assert!(a.checkpoint() == b.checkpoint());
}

#[test]
fn record_block_events_bypasses_transition_cache() {
    let mut s = door(false);
    s.set_record_block_events(true);
    let mut t = s.transitions();
    t.advance(Some(SWITCH), 30);
    assert_eq!(t.stats().bypasses, 1);
    assert_eq!(t.stats().hits, 0);
    assert!(t.simulation_mut().drain_recorded_block_events().len() > 0);
}

#[test]
fn transition_cache_adaptive_slices_and_stop_on_quiescent_exact() {
    use mc_tick::sim::{TransitionAction, TransitionCache};

    let (mut ref_sim, mut cached_sim) = (door(false), door(false));
    let mut cache = TransitionCache::new();

    // Cycle 1: slice with small 4-tick chunks (like Fabric's adaptive workerSliceTicks),
    // pausing 65 ticks between open and close so the 60-tick torch burnout window expires
    // (just like real gameplay or steady-state cycling).
    for _ in 0..2 {
        ref_sim.use_block(SWITCH);
        cached_sim.use_block(SWITCH);
        cache.note_state_changed();
        let mut ref_done = false;
        let mut cache_done = false;
        while !ref_done || !cache_done {
            if !ref_done {
                let r = ref_sim.run_until_quiescent(4);
                if r == StopReason::Quiescent {
                    ref_done = true;
                }
            }
            if !cache_done {
                let (r, _) = cache.advance_until(&mut cached_sim, TransitionAction::None, 4, true);
                if r == StopReason::Quiescent {
                    cache_done = true;
                }
            }
        }
        ref_sim.run(65);
        cached_sim.run(65);
        cache.note_state_changed();
        assert!(ref_sim.checkpoint() == cached_sim.checkpoint());
    }

    // Cycle 2: ask for a single huge 500-tick warp — multi-hop chaining MUST
    // replay all 4-tick edges in one shot and stop at the exact quiescent tick!
    let hits_before = cache.stats().hits;
    for cycle in 0..2 {
        ref_sim.use_block(SWITCH);
        cached_sim.use_block(SWITCH);
        cache.note_state_changed();
        let ref_reason = ref_sim.run_until_quiescent(500);
        let (cache_reason, hit) =
            cache.advance_until(&mut cached_sim, TransitionAction::None, 500, true);
        assert_eq!(ref_reason, StopReason::Quiescent);
        assert_eq!(cache_reason, StopReason::Quiescent);
        assert!(hit, "expected multi-hop TransitionCache hit on cycle {cycle}");
        assert!(
            ref_sim.checkpoint() == cached_sim.checkpoint(),
            "checkpoint mismatch on cycle {cycle}"
        );
        ref_sim.run(65);
        cached_sim.run(65);
        cache.note_state_changed();
    }
    assert!(cache.stats().hits >= hits_before + 2);
}
