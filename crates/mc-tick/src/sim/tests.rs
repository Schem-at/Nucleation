use super::*;
use crate::behaviour::TickCtx;
use crate::phase::PHASE_ORDER;
use crate::state::StateId;

fn sim() -> Simulation {
    Simulation::new(Bounds::new(Pos::new(0, 0, 0), Pos::new(7, 7, 7)))
}

#[test]
fn neighbor_batches_resume_after_world_growth_and_nested_updates() {
    use crate::behaviour::BlockBehaviour;
    use std::sync::{Arc, Mutex};

    const CENTER: Pos = Pos::new(3, 3, 3);
    const NESTED: Pos = Pos::new(1, 1, 1);
    struct Probe(Arc<Mutex<Vec<Pos>>>);
    impl BlockBehaviour for Probe {
        fn name(&self) -> &'static str {
            "probe"
        }
        fn on_neighbor_changed(&self, ctx: &mut TickCtx<'_>, pos: Pos, _: Dir) {
            self.0.lock().unwrap().push(pos);
            if pos == CENTER.offset(Dir::West) {
                // No new work here. Continuing with the old strides
                // would miss the east neighbour after the resize.
                assert!(ctx.world.grow_to_include(Pos::new(-1, 0, 0)));
            } else if pos == CENTER.offset(Dir::East) {
                ctx.notify(NESTED, Dir::Down);
            } else if pos == NESTED {
                ctx.world.set(CENTER.offset(Dir::Down), StateId::AIR);
            }
        }
    }
    for trace in [false, true] {
        let mut s = sim();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let id = s.registry.intern("test:probe").unwrap();
        s.behaviours.register(id, Box::new(Probe(seen.clone())));
        for dir in crate::pos::ALL_DIRS {
            s.world.set(CENTER.offset(dir), id);
        }
        s.world.set(NESTED, id);
        s.record_updates(trace);
        s.ctx().update_neighbors_except(CENTER, Dir::North);
        s.propagate();
        assert_eq!(
            *seen.lock().unwrap(),
            [
                CENTER.offset(Dir::West),
                CENTER.offset(Dir::East),
                NESTED,
                CENTER.offset(Dir::Up),
                CENTER.offset(Dir::South),
            ]
        );
    }
}

mod moving_phase_tests {
    use super::*;
    use crate::behaviour::BlockBehaviour;
    use std::sync::{Arc, Mutex};

    fn deferred(pos: Pos, state: StateId, resolve_on: u64) -> PendingMove {
        PendingMove { pos, state, carried: state, carried_short: None, remains: None,
            started_on: 0, resolve_on, source_piston: false, sweep: None }
    }

    #[test]
    fn stable_extraction_matches_reference_with_frozen_and_out_of_order_moves() {
        let mut random = 0xcafe_f00du64;
        let mut next = || {
            random = random.wrapping_mul(6364136223846793005).wrapping_add(1);
            (random >> 32) as u32
        };
        for round in 0..64 {
            let mut s = sim();
            s.tick = u64::from(next() % 24);
            if round % 2 == 0 {
                s.set_ticking_bounds(Bounds::new(Pos::new(1, 1, 1), Pos::new(5, 5, 5)));
            }
            for _ in 0..128 {
                s.moves.push(deferred(Pos::new((next() % 8) as i32,
                    (next() % 8) as i32, (next() % 8) as i32),
                    StateId((next() % 32 + 1) as u16), u64::from(next() % 24)));
            }
            let ready = |m: &&PendingMove| m.resolve_on <= s.tick
                && s.ticking.as_ref().is_none_or(|bounds| bounds.contains(m.pos));
            let mut expected: Vec<_> = s.moves.iter().filter(ready).copied().collect();
            expected.sort_by_key(|m| m.resolve_on);
            let remaining: Vec<_> = s.moves.iter().filter(|m| !ready(m)).copied().collect();
            let mut due = s.take_due_moves();
            due.sort_by_key(|m| m.resolve_on);
            assert_eq!(due, expected);
            assert_eq!(s.moves, remaining);
            due.clear();
            s.moving_phase_scratch.due = due;
            assert!(s.take_due_moves().is_empty());
        }
    }

    #[test]
    fn landing_callbacks_keep_the_snapshot_order_and_restore_reuses_empty_scratch() {
        const FIRST: Pos = Pos::new(1, 1, 1);
        const SECOND: Pos = Pos::new(3, 1, 1);
        const THIRD: Pos = Pos::new(5, 1, 1);
        const ADDED: Pos = Pos::new(1, 1, 3);
        const FROZEN: Pos = Pos::new(7, 7, 7);
        const FUTURE: Pos = Pos::new(3, 1, 3);
        struct Landing { state: StateId, calls: Arc<Mutex<Vec<Pos>>> }
        impl BlockBehaviour for Landing {
            fn name(&self) -> &'static str { "landing-snapshot-test" }
            fn on_placed(&self, ctx: &mut TickCtx<'_>, pos: Pos) {
                self.calls.lock().unwrap().push(pos);
                if pos == FIRST {
                    assert_eq!(ctx.world.get(SECOND), StateId::AIR);
                    assert_eq!(ctx.world.get(THIRD), StateId::AIR);
                    assert_eq!(ctx.moves.iter().map(|m| m.pos).collect::<Vec<_>>(),
                        vec![FROZEN, FUTURE]);
                    // Neither clearing nor adding to the public queue may
                    // cancel or extend this phase's extracted snapshot.
                    ctx.moves.clear();
                    ctx.defer(ADDED, self.state, 0, None);
                    ctx.inventories.insert(FIRST, crate::inventory::Inventory::empty(5));
                    ctx.item_entities.spawn(("minecraft:stone".into(), 1),
                        [1.5, 2.0, 1.5], [0.0; 3], 0);
                } else if pos == SECOND || pos == THIRD {
                    assert_eq!(ctx.world.get(ADDED), StateId::AIR);
                    assert_eq!(ctx.moves.len(), 1);
                    assert_eq!(ctx.moves[0].pos, ADDED);
                    assert!(ctx.inventories.contains_key(&FIRST));
                    assert_eq!(ctx.item_entities.items.len(), 1);
                }
            }
        }
        let mut s = sim();
        let state = s.registry.intern("test:landing").unwrap();
        let calls = Arc::new(Mutex::new(Vec::new()));
        s.behaviours.register(state, Box::new(Landing { state, calls: calls.clone() }));
        s.set_ticking_bounds(Bounds::new(Pos::new(0, 0, 0), Pos::new(6, 6, 6)));
        s.tick = 2;
        s.moves = vec![deferred(SECOND, state, 2), deferred(FROZEN, state, 0),
            deferred(FIRST, state, 1), deferred(THIRD, state, 2), deferred(FUTURE, state, 8)];
        let checkpoint = s.checkpoint();
        for _ in 0..2 {
            s.restore(&checkpoint);
            s.record();
            s.record_updates(true);
            calls.lock().unwrap().clear();
            assert!(s.can_skip_piston_displacement());
            assert_eq!(s.run_phase(Phase::BlockEntities), None);
            assert_eq!(*calls.lock().unwrap(), vec![FIRST, SECOND, THIRD]);
            assert_eq!(s.recorded().iter().map(|c| c.pos).collect::<Vec<_>>(),
                vec![FIRST, SECOND, THIRD]);
            assert_eq!(s.world.get(FROZEN), StateId::AIR);
            assert_eq!(s.world.get(ADDED), StateId::AIR);
            assert!(!s.can_skip_piston_displacement(), "callback's item is observed live");
            assert!(s.moving_phase_scratch.due.is_empty());
            assert!(s.moving_phase_scratch.due.capacity() >= 3);
            assert_eq!(s.run_phase(Phase::BlockEntities), None);
            assert_eq!(*calls.lock().unwrap(), vec![FIRST, SECOND, THIRD, ADDED]);
            assert_eq!(s.world.get(ADDED), state);
            assert!(s.moves.is_empty());
        }
    }

    #[test]
    fn no_target_fast_path_clears_deltas_and_rechecks_new_carts_and_probes() {
        let mut s = sim();
        let mut movement = deferred(Pos::new(3, 1, 1), StateId(1), 2);
        movement.sweep = Some(crate::piston::Sweep { travel: Dir::East, extending: true });
        s.moves.push(movement);
        s.piston_deltas.insert(42, [0.5; 3]);
        assert!(s.can_skip_piston_displacement());
        s.displace_entities_by_pistons();
        assert!(s.piston_deltas.is_empty());
        assert_eq!(s.moves, vec![movement]);

        s.piston_probes.push((42, [0.0; 3], [1.0; 3]));
        assert!(!s.can_skip_piston_displacement());
        s.displace_entities_by_pistons();
        assert!(s.piston_probes.is_empty(), "orphaned probes still drain");
        let id = s.spawn_minecart("minecraft:minecart".into(), [3.25, 1.0, 1.5], [0.0; 3]);
        assert!(!s.can_skip_piston_displacement());
        let before = s.minecarts[0].pos;
        s.displace_entities_by_pistons();
        assert!(s.minecarts[0].pos[0] > before[0], "a newly added cart is shoved");
        assert!(s.piston_deltas.contains_key(&id));
    }
}

#[test]
fn typed_wire_dispatch_matches_dynamic_registration_and_custom_replacement() {
    use crate::behaviour::{BlockBehaviour, UpdateEntry, UpdateKind};
    use std::sync::{Arc, Mutex};
    fn run_wire(typed: bool) -> Simulation {
        let mut s = sim();
        let wire = s.registry.intern("minecraft:redstone_wire[east=none,north=none,power=15,south=none,west=none]").unwrap();
        s.registry.intern("minecraft:redstone_wire[east=none,north=none,power=0,south=none,west=none]").unwrap();
        let support = s.registry.intern("minecraft:stone").unwrap();
        let rules = Arc::new(crate::vanilla::register_all(&mut s.registry, &mut s.behaviours));
        if !typed {
            let wires: Vec<_> = (0..s.registry.len()).filter_map(|raw| {
                let id = StateId(raw as u16);
                let descriptor = crate::vanilla::Descriptor::parse(s.registry.descriptor(id)?);
                if descriptor.name != "minecraft:redstone_wire" { return None; }
                let power = descriptor.get("power").and_then(|v| v.parse().ok()).unwrap_or(0);
                Some((id, power))
            }).collect();
            for (id, power) in wires {
                s.behaviours.register(id, Box::new(crate::wire::Wire {
                    power_level: power, rules: rules.clone(),
                }));
            }
        }
        let pos = Pos::new(3, 1, 3);
        s.world.set(pos.offset(Dir::Down), support);
        s.world.set(pos, wire);
        s.record();
        s.record_updates(true);
        s.updates.push(UpdateEntry::new(vec![
            (pos, Dir::West, UpdateKind::Neighbor),
            (pos, Dir::East, UpdateKind::Shape),
        ]));
        s.propagate();
        s
    }
    let mut typed = run_wire(true);
    let dynamic = run_wire(false);
    assert!(!typed.recorded().is_empty(), "test must exercise a wire state transition");
    assert_eq!(typed.world, dynamic.world);
    assert_eq!(typed.recorded(), dynamic.recorded());
    assert_eq!(typed.recorded_updates(), dynamic.recorded_updates());
    assert_eq!(format!("{:?}", typed.checkpoint()), format!("{:?}", dynamic.checkpoint()));

    struct Replacement(Arc<Mutex<Vec<UpdateKind>>>);
    impl BlockBehaviour for Replacement {
        fn name(&self) -> &'static str { "custom-wire-replacement" }
        fn on_neighbor_changed(&self, ctx: &mut TickCtx<'_>, pos: Pos, _: Dir) {
            self.0.lock().unwrap().push(UpdateKind::Neighbor);
            ctx.set_quiet(pos, StateId::AIR);
        }
        fn on_shape_update(&self, _: &mut TickCtx<'_>, _: Pos, _: Dir) {
            self.0.lock().unwrap().push(UpdateKind::Shape);
        }
    }
    let pos = Pos::new(3, 1, 3);
    let state = typed.world.get(pos);
    let calls = Arc::new(Mutex::new(Vec::new()));
    typed.behaviours.register(state, Box::new(Replacement(calls.clone())));
    assert_eq!(typed.behaviours.get(state).unwrap().name(), "custom-wire-replacement");
    typed.record_updates(true);
    typed.updates.push(UpdateEntry::new(vec![
        (pos, Dir::West, UpdateKind::Shape),
        (pos, Dir::West, UpdateKind::Neighbor),
        (pos, Dir::East, UpdateKind::Shape),
    ]));
    typed.propagate();
    assert_eq!(&*calls.lock().unwrap(), &[UpdateKind::Shape, UpdateKind::Neighbor]);
    assert_eq!(typed.recorded_updates().iter().map(|r| r.state).collect::<Vec<_>>(),
               [state, state, StateId::AIR], "record current state before dispatch");
    let unknown = StateId(u16::MAX);
    typed.world.set(pos, unknown);
    typed.updates.push(UpdateEntry::new(vec![(pos, Dir::Up, UpdateKind::Neighbor)]));
    typed.propagate();
    assert!(typed.unknown_seen.contains(&unknown));
    assert_eq!(typed.recorded_updates().last().unwrap().state, unknown);
}

#[test]
fn discard_recording_preserves_state_updates_and_allows_restart() {
    let mut s = sim();
    let stone = s.registry_mut().intern("minecraft:stone").unwrap();
    s.record_timeline();
    s.record_updates(true);
    s.place_block(Pos::new(1,1,1), stone);
    s.run(2);
    let saved = format!("{:?}", s.checkpoint());
    let updates = s.recorded_updates().to_vec();
    assert!(!s.recorded().is_empty());
    s.discard_recording();
    assert_eq!(format!("{:?}", s.checkpoint()), saved);
    assert_eq!(s.recorded_updates(), updates);
    assert!(s.recorded_timeline().is_none());
    assert!(s.log.is_none() && s.inv_log.is_none() && s.ent_log.is_none());
    assert!(s.entity_snapshot.is_empty());
    s.place_block(Pos::new(2,1,1), stone);
    s.run(2);
    assert!(s.recorded().is_empty());
    assert!(s.recorded_updates().len() > updates.len());
    s.record();
    s.place_block(Pos::new(3,1,1), stone);
    s.run(2);
    assert!(!s.recorded().is_empty());
}

#[test]
fn a_fresh_simulation_is_quiescent_at_tick_zero() {
    let s = sim();
    assert_eq!(s.tick_count(), 0);
    assert!(s.is_quiescent());
}

#[test]
fn stepping_n_times_equals_running_n() {
    // Part of the control-surface contract from the plan.
    let mut stepped = sim();
    let mut ran = sim();
    for _ in 0..17 {
        stepped.step();
    }
    ran.run(17);
    assert_eq!(stepped.tick_count(), ran.tick_count());
    assert_eq!(stepped.world(), ran.world());
}

/// Switching the recorder off must not destroy what it recorded.
///
/// The propagation view records a cycle, then runs an unwatched settle
/// with the recorder off before reading the log — under the old
/// behaviour that read back empty, silently.
#[test]
fn stopping_the_update_recorder_keeps_the_log() {
    let mut s = sim();
    s.record_updates(true);
    let stone = s.registry_mut().intern("minecraft:stone").unwrap();
    s.place_block(Pos::new(1, 1, 1), stone);
    s.run(2);
    let recorded = s.recorded_updates().len();
    assert!(
        recorded > 0,
        "nothing was recorded, so the test proves nothing"
    );

    s.record_updates(false);
    assert_eq!(s.recorded_updates().len(), recorded, "the log was dropped");

    // ...and the recorder really is off: further placements add nothing.
    s.place_block(Pos::new(2, 1, 1), stone);
    s.run(2);
    assert_eq!(s.recorded_updates().len(), recorded);

    s.clear_updates();
    assert!(s.recorded_updates().is_empty());
}

#[test]
fn restarting_the_recorder_starts_a_fresh_log() {
    let mut s = sim();
    s.record_updates(true);
    let stone = s.registry_mut().intern("minecraft:stone").unwrap();
    s.place_block(Pos::new(1, 1, 1), stone);
    s.run(2);
    assert!(!s.recorded_updates().is_empty());

    s.record_updates(false);
    s.record_updates(true);
    assert!(
        s.recorded_updates().is_empty(),
        "a stale log survived a restart"
    );
}

#[test]
fn checkpoint_restore_reproduces_state_exactly() {
    let mut s = sim();
    let stone = s.registry_mut().intern("minecraft:stone").unwrap();
    s.world_mut().set(Pos::new(1, 1, 1), stone);
    s.schedule_tick(Pos::new(2, 2, 2), 5, TickPriority::Normal);

    let saved = s.checkpoint();
    let saved_tick = s.tick_count();

    s.run(3);
    s.world_mut().set(Pos::new(1, 1, 1), StateId::AIR);
    assert_ne!(s.tick_count(), saved_tick);

    s.restore(&saved);
    assert_eq!(s.tick_count(), saved_tick);
    assert_eq!(s.world().get(Pos::new(1, 1, 1)), stone);
    assert!(s.ticks.is_pending(Pos::new(2, 2, 2)));
}

#[test]
fn reset_returns_to_the_marked_baseline_not_an_empty_world() {
    let mut s = sim();
    let stone = s.registry_mut().intern("minecraft:stone").unwrap();
    s.world_mut().set(Pos::new(3, 3, 3), stone);
    s.mark_initial();

    s.world_mut().set(Pos::new(3, 3, 3), StateId::AIR);
    s.run(4);
    s.reset();

    assert_eq!(s.tick_count(), 0);
    assert_eq!(
        s.world().get(Pos::new(3, 3, 3)),
        stone,
        "reset is 'as loaded'"
    );
}

#[test]
fn reset_without_marking_returns_to_an_empty_region() {
    let mut s = sim();
    let stone = s.registry_mut().intern("minecraft:stone").unwrap();
    s.world_mut().set(Pos::new(3, 3, 3), stone);
    s.reset();
    assert_eq!(s.world().non_air_count(), 0);
}

#[test]
fn checkpoints_carry_inventories() {
    // Container contents are mutable simulation state — a checkpoint that
    // dropped them would restore a world whose comparators read differently.
    let mut s = sim();
    let pos = Pos::new(2, 2, 2);
    s.set_inventory(pos, crate::inventory::Inventory::empty(27));
    let saved = s.checkpoint();

    s.set_inventory(
        pos,
        crate::inventory::Inventory {
            slots: 27,
            stacks: vec![crate::inventory::ItemStack {
                slot: 0,
                id: "minecraft:redstone".to_string(),
                count: 64,
                contents: None,
            }],
            blocked_slots: 0,
        },
    );
    assert_eq!(s.inventory(pos).unwrap().analog_signal(), 1);

    s.restore(&saved);
    assert_eq!(
        s.inventory(pos).unwrap().analog_signal(),
        0,
        "restore must bring the container contents back"
    );
}

#[test]
fn restore_keeps_interned_ids_valid() {
    // Ids handed out before a checkpoint must still resolve after a restore,
    // or every StateId a caller holds becomes a dangling reference.
    let mut s = sim();
    let saved = s.checkpoint();
    let stone = s.registry_mut().intern("minecraft:stone").unwrap();
    s.restore(&saved);
    assert_eq!(s.registry().descriptor(stone), Some("minecraft:stone"));
}

#[test]
fn run_until_quiescent_stops_immediately_when_nothing_is_scheduled() {
    let mut s = sim();
    assert_eq!(s.run_until_quiescent(100), StopReason::Quiescent);
    assert_eq!(s.tick_count(), 0, "no ticks burned on an idle world");
}

#[test]
fn run_until_quiescent_drains_a_scheduled_tick() {
    let mut s = sim();
    s.schedule_tick(Pos::new(1, 1, 1), 3, TickPriority::Normal);
    assert!(!s.is_quiescent());
    let reason = s.run_until_quiescent(100);
    assert_eq!(reason, StopReason::Quiescent);
    assert!(s.tick_count() >= 3, "must reach the scheduled tick");
}

/// Turns itself into `becomes` when its scheduled tick fires.
struct Transmute {
    becomes: StateId,
}
impl crate::behaviour::BlockBehaviour for Transmute {
    fn on_scheduled_tick(&self, ctx: &mut TickCtx<'_>, pos: Pos) {
        ctx.set(pos, self.becomes);
    }
    fn name(&self) -> &'static str {
        "transmute"
    }
}

/// Queues a block event when ticked, and records the event by setting a block.
struct EventEcho {
    marker: StateId,
}
impl crate::behaviour::BlockBehaviour for EventEcho {
    fn on_scheduled_tick(&self, ctx: &mut TickCtx<'_>, pos: Pos) {
        ctx.queue_event(pos, 7, 3);
    }
    fn on_block_event(&self, ctx: &mut TickCtx<'_>, pos: Pos, id: u8, param: u8) -> bool {
        if id == 7 && param == 3 {
            ctx.set(pos.offset(crate::pos::Dir::Up), self.marker);
        }
        true
    }
    fn name(&self) -> &'static str {
        "event_echo"
    }
}

#[test]
fn a_scheduled_tick_dispatches_to_the_registered_behaviour() {
    let mut s = sim();
    let before = s.registry_mut().intern("test:before").unwrap();
    let after = s.registry_mut().intern("test:after").unwrap();
    s.behaviours_mut()
        .register(before, Box::new(Transmute { becomes: after }));
    // The block we turn *into* needs a behaviour too. Without this the run
    // reports `test:after` as unimplemented — which is the loud-failure
    // mechanism working: a block produced mid-simulation is just as capable
    // of being an unhandled component as one placed at load.
    s.behaviours_mut()
        .register(after, Box::new(crate::behaviour::Inert::new("after")));

    let pos = Pos::new(2, 2, 2);
    s.world_mut().set(pos, before);
    s.schedule_tick(pos, 2, TickPriority::Normal);

    s.run_until_quiescent(50);
    assert_eq!(s.world().get(pos), after, "behaviour must have run");
    assert_eq!(
        s.unknown_report(),
        None,
        "everything present was registered"
    );
}

#[test]
fn a_block_event_reaches_its_behaviour_in_the_same_tick() {
    // The scheduled tick queues an event; the event runs in phase 7 of that
    // same tick, so one tick is enough for both to have happened.
    let mut s = sim();
    let echo = s.registry_mut().intern("test:echo").unwrap();
    let marker = s.registry_mut().intern("test:marker").unwrap();
    s.behaviours_mut()
        .register(echo, Box::new(EventEcho { marker }));
    s.behaviours_mut()
        .register(marker, Box::new(crate::behaviour::Inert::new("marker")));

    let pos = Pos::new(3, 3, 3);
    s.world_mut().set(pos, echo);
    s.schedule_tick(pos, 0, TickPriority::Normal);

    s.step();
    assert_eq!(
        s.world().get(pos.offset(crate::pos::Dir::Up)),
        marker,
        "block event must dispatch in the same tick as the scheduled tick"
    );
}

#[test]
fn an_unregistered_block_is_reported_rather_than_simulated_as_nothing() {
    // The failure mode this project cannot tolerate: an unimplemented
    // component silently behaving as air and yielding a plausible, wrong
    // answer.
    let mut s = sim();
    let observer = s
        .registry_mut()
        .intern("minecraft:observer[facing=up]")
        .unwrap();
    let pos = Pos::new(1, 1, 1);
    s.world_mut().set(pos, observer);
    s.schedule_tick(pos, 1, TickPriority::Normal);

    s.run_until_quiescent(20);

    let report = s.unknown_report().expect("must report the gap");
    assert!(report.contains("minecraft:observer"), "{report}");
}

/// `boat_fence.litematic` saves a leashed boat at tether rest with a small
/// upward correction rather than zero Motion. That exact bounded state is
/// a stationary hard collider; removing the leash or adding real travel
/// must still refuse rather than broadening this into guessed boat physics.
#[test]
fn a_parked_leashed_boat_accepts_only_the_measured_rest_residue() {
    let mut s = sim();
    let fixture = crate::structure::SpawnedBody {
        egg_lay_time: None,
        kind: "minecraft:oak_boat".to_string(),
        pos: [
            1.488_202_109_234_411,
            0.045_043_285_781_332_54,
            2.812_601_257_115_602_5,
        ],
        motion: [
            -4.323_888_315_084_626_6e-16,
            0.011_681_267_954_871_115,
            -3.611_030_807_389_778_4e-85,
        ],
        leashed: true,
        passengers: Vec::new(),
        item_frame: None,
    };

    let id = s
        .spawn_authored_body(&fixture)
        .expect("the supplied tether-rest boat is supported");
    let boat = s
        .entity_bodies()
        .iter()
        .find(|body| body.id == id)
        .expect("spawned body");
    assert_eq!(boat.kind, "minecraft:oak_boat");
    assert_eq!(
        [
            (boat.min[0] + boat.max[0]) / 2.0,
            boat.min[1],
            (boat.min[2] + boat.max[2]) / 2.0
        ],
        fixture.pos,
        "the authored tether-rest pose is the frozen collision pose"
    );

    let mut free = fixture.clone();
    free.leashed = false;
    assert!(s
        .spawn_authored_body(&free)
        .expect_err("a free moving boat has no physics")
        .contains("has Motion"));

    let mut swinging = fixture;
    swinging.motion[0] = 0.001;
    assert!(s
        .spawn_authored_body(&swinging)
        .expect_err("horizontal boat travel is not a tether-rest residue")
        .contains("has Motion"));
}

/// The tether survives into the public entity view.
///
/// A leashed boat and a boat parked on the ground are the same box, so a
/// viewer that only reads the box draws the second when it should draw the
/// first. The flag was previously consumed by `supported_parked_boat` and
/// dropped, which made the distinction unobservable from outside.
#[test]
fn a_spawned_boat_reports_whether_it_is_leashed() {
    let mut s = sim();
    let tethered = crate::structure::SpawnedBody {
        egg_lay_time: None,
        // Pale oak because it is the one boat with a measured seat, and
        // this test needs a vehicle that can actually carry a passenger.
        kind: "minecraft:pale_oak_boat".to_string(),
        pos: [1.5, 0.0, 2.5],
        motion: [0.0; 3],
        leashed: true,
        passengers: Vec::new(),
        item_frame: None,
    };
    let mut grounded = tethered.clone();
    grounded.pos = [4.5, 0.0, 2.5];
    grounded.leashed = false;

    let tethered_id = s
        .spawn_authored_body(&tethered)
        .expect("a still boat is supported");
    let grounded_id = s
        .spawn_authored_body(&grounded)
        .expect("a still boat is supported");

    let leashed_of = |s: &Simulation, id: u32| {
        s.entity_bodies()
            .iter()
            .find(|body| body.id == id)
            .expect("spawned body")
            .leashed
    };
    assert!(
        leashed_of(&s, tethered_id),
        "the leash tag was dropped on the way out"
    );
    assert!(
        !leashed_of(&s, grounded_id),
        "an unleashed boat must not claim a tether"
    );

    // A rider is held by its seat; the flag must not leak from the vehicle.
    let passenger = crate::structure::SpawnedEntity::Body(crate::structure::SpawnedBody {
        egg_lay_time: None,
        kind: "minecraft:silverfish".to_string(),
        pos: tethered.pos,
        motion: [0.0; 3],
        leashed: false,
        passengers: Vec::new(),
        item_frame: None,
    });
    let rider = s
        .spawn_authored_rider(tethered_id, &passenger)
        .expect("a boat seats a passenger");
    assert!(
        !leashed_of(&s, rider),
        "a passenger is not itself on a leash"
    );
    assert!(
        leashed_of(&s, tethered_id),
        "seating a rider dropped the vehicle's tether"
    );
}

/// The decorated elevator's vehicle/rider pair is admitted only in the
/// measured settled envelope, and the silverfish is seated from the boat
/// rather than from Litematica's stale source-world passenger position.
#[test]
fn the_elevator_boat_seats_its_silverfish_and_rejects_real_travel() {
    let mut s = sim();
    let rider = crate::structure::SpawnedEntity::Body(crate::structure::SpawnedBody {
        egg_lay_time: None,
        kind: "minecraft:silverfish".to_string(),
        pos: [-103.3125, 4.25, 128.748_073_537_581_1],
        motion: [
            -0.004_550_000_029_429_79,
            -0.078_400_001_525_878_9,
            4.362_258_015_156_135e-7,
        ],
        leashed: false,
        passengers: Vec::new(),
        item_frame: None,
    });
    let fixture = crate::structure::SpawnedBody {
        egg_lay_time: None,
        kind: "minecraft:pale_oak_boat".to_string(),
        pos: [5.6875, 61.0625, 16.748_073_537_581_092],
        motion: [-5e-324, 0.0, -5.059_650_645_427_016e-6],
        leashed: true,
        passengers: vec![rider.clone()],
        item_frame: None,
    };

    let boat = s
        .spawn_authored_body(&fixture)
        .expect("the tether-rest boat is supported");
    let silverfish = s
        .spawn_authored_rider(boat, &rider)
        .expect("the vanilla-measured pale-oak boat seat is supported");
    let body = s
        .entity_bodies()
        .iter()
        .find(|body| body.id == silverfish)
        .expect("silverfish body");
    assert_eq!(
        [
            (body.min[0] + body.max[0]) / 2.0,
            body.min[1],
            (body.min[2] + body.max[2]) / 2.0
        ],
        [fixture.pos[0], fixture.pos[1] + 0.1875, fixture.pos[2]]
    );

    let mut root = fixture.clone();
    root.leashed = false;
    root.motion = [0.0, 0.0, -2e-323];
    s.spawn_authored_body(&root)
        .expect("an elevator chain root contains floating-point dust only");

    let mut riderless = fixture.clone();
    riderless.passengers.clear();
    assert!(s
        .spawn_authored_body(&riderless)
        .expect_err("the passenger relationship identifies the elevator fixture")
        .contains("has Motion"));

    let mut drifting = fixture;
    drifting.motion[2] = 1.0 / 2048.0;
    assert!(s
        .spawn_authored_body(&drifting)
        .expect_err("a boat outside the captured tether-rest envelope must refuse")
        .contains("has Motion"));
}

fn adult_rider(name: &str) -> crate::structure::SpawnedEntity {
    crate::structure::SpawnedEntity::Body(crate::structure::SpawnedBody {
        egg_lay_time: None,
        kind: format!("minecraft:{name}"),
        pos: [100.0; 3], // often stale when exported from a different origin
        motion: [0.0, -0.078_400_001_525_878_9, 0.0],
        leashed: false,
        passengers: Vec::new(),
        item_frame: None,
    })
}

#[test]
fn passenger_probe_sizes_and_seats_change_at_the_correct_save_version() {
    // Measurement rows in tools/gametest/PASSENGER-PROBE.md. Width and
    // height are registry floats, offsets are the measured doubles.
    for (kind, width, height, legacy, modern) in [
        ("pig", 0.9_f32, 0.9_f32, 0.14, 0.1875),
        ("chicken", 0.4, 0.7, 0.14, 0.1875),
        ("zombified_piglin", 0.6, 1.95, -0.45, -0.512_499_988_079_071),
        ("pillager", 0.6, 1.95, -0.45, -0.412_500_023_841_857_9),
        ("skeleton", 0.6, 1.99, -0.6, -0.512_499_988_079_071),
        ("wither_skeleton", 0.7, 2.4, -0.6, -0.6875),
        ("shulker", 1.0, 1.0, 0.1875, 0.1875),
        ("allay", 0.35, 0.6, 0.4, 0.227_499_999_105_930_33),
        ("witch", 0.6, 1.95, -0.45, 0.1875),
        ("strider", 0.9, 1.7, 0.14, 0.1875),
        ("goat", 0.9, 1.3, 0.14, 0.1875),
        ("enderman", 0.6, 2.9, 0.0, 0.1875),
        ("cow", 0.9, 1.4, 0.14, 0.1875),
        ("llama", 0.9, 1.87, 0.14, 0.1875),
        ("wolf", 0.6, 0.85, 0.14, 0.1875),
        ("parrot", 0.5, 0.9, 0.14, 0.1875),
        ("glow_squid", 0.8, 0.8, 0.0, 0.1875),
    ] {
        let rider = adult_rider(kind);
        for (version, y) in [
            (3337, legacy),
            (3465, legacy),
            (3578, modern),
            (3700, modern),
            (4903, modern),
        ] {
            let mut s = sim();
            s.set_data_version(version);
            let vehicle = s.spawn_minecart("minecraft:minecart".into(), [0.0; 3], [0.0; 3]);
            s.spawn_authored_rider(vehicle, &rider).unwrap();
            assert_eq!(s.riders()[0].2, [0.0, y, 0.0], "{kind} in {version}");
            let half = f64::from(width) / 2.0;
            let mut obstacles = Vec::new();
            let mut moving = s.moving_cart_obstacles();
            let own = Simulation::cart_obstacle_bodies(&mut moving, vehicle, &mut obstacles);
            assert_eq!(own.unwrap().body, 0);
            assert!(obstacles.is_empty());
            assert!(
                Simulation::cart_obstacle_bodies(&mut moving, u32::MAX, &mut obstacles)
                    .is_none()
            );
            assert_eq!(
                obstacles,
                vec![([-half, y, -half], [half, y + f64::from(height), half])]
            );
            assert_eq!(
                crate::entity::hard_collides(rider.kind()),
                kind == "shulker"
            );
            assert!(s.spawn_authored_rider(vehicle, &rider).is_err());
        }
    }
    let mut s = sim();
    assert!(s
        .spawn_frozen_entity("minecraft:pig".into(), [0.0; 3])
        .is_err());
    let vehicle = s.spawn_minecart("minecraft:minecart".into(), [0.0; 3], [0.0; 3]);
    s.set_data_version(3500);
    let why = s
        .spawn_authored_rider(vehicle, &adult_rider("pig"))
        .unwrap_err();
    assert!(why.contains("3500"), "{why}");
    s.set_data_version(3700);
    assert!(s
        .spawn_authored_rider(vehicle, &adult_rider("creaking"))
        .is_err());
    s.set_data_version(4435);
    s.spawn_authored_rider(vehicle, &adult_rider("creaking"))
        .unwrap();
    assert_eq!(s.riders()[0].2[1], 0.1875);
    assert_eq!(
        crate::entity::entity_dimensions("minecraft:creaking"),
        Some((f64::from(0.9_f32), f64::from(2.7_f32)))
    );
}

#[test]
fn a_piston_shoves_the_rider_and_vehicle_independently_until_reseating() {
    for (cart_y, sweep_y, cart_dx, rider_dx) in [
        // Only the top of the pig reaches the swept cell.
        (1.0, 2, 0.0, 0.459_999_988_079_071_05),
        // Only the bottom of the cart reaches it.
        (1.9, 1, 0.500_000_009_536_743_2, 0.0),
    ] {
        let mut s = sim();
        let cart = s.spawn_minecart("minecraft:minecart".into(), [3.5, cart_y, 3.5], [0.0; 3]);
        s.spawn_authored_rider(cart, &adult_rider("pig")).unwrap();
        let state = s.registry.intern("minecraft:stone").unwrap();
        s.moves.push(PendingMove {
            pos: Pos::new(3, sweep_y, 3),
            state,
            carried: state,
            carried_short: None,
            remains: None,
            started_on: 0,
            resolve_on: 2,
            source_piston: false,
            sweep: Some(crate::piston::Sweep {
                travel: Dir::East,
                extending: true,
            }),
        });
        s.displace_entities_by_pistons();
        s.refresh_bodies();
        assert_eq!(s.minecarts[0].pos[0], 3.5 + cart_dx);
        assert_eq!(s.riders()[0].2, [3.5 + rider_dx, cart_y + 0.1875, 3.5]);
        let saved = s.checkpoint();
        s.run_phase(Phase::Entities);
        let [x, y, z] = s.minecarts[0].pos;
        assert_eq!(s.riders()[0].2, [x, y + 0.1875, z]);
        s.restore(&saved);
        assert_eq!(s.riders()[0].2[0], 3.5 + rider_dx);
    }
}

#[test]
fn recording_keeps_subthreshold_motion_and_reuses_a_vacated_cart_slot() {
    let mut s = sim();
    let first = s.spawn_minecart("minecraft:minecart".into(), [1.5, 1.0, 1.5], [0.0; 3]);
    let second = s.spawn_minecart("minecraft:chest_minecart".into(), [4.5, 1.0, 1.5], [0.0; 3]);
    s.record();
    s.minecarts[1].pos[0] += 0.6e-9;
    s.emit_entity_events();
    assert!(s.recorded_entities().is_empty());
    s.minecarts[1].pos[0] += 0.6e-9;
    s.minecarts[0].removed = true;
    s.emit_entity_events();
    s.refresh_bodies();
    let [body] = s.entity_bodies() else {
        panic!("expected one cart")
    };
    assert_eq!(body.kind, "minecraft:chest_minecart");
    assert_eq!(body.id, second);
    assert_eq!(
        (body.min, body.max),
        crate::minecart::cart_aabb(s.minecarts[0].pos)
    );
    s.emit_entity_events();
    assert!(matches!(
        s.recorded_entities(),
        [(_, EntityEvent::Moved { id, .. }), (_, EntityEvent::Removed { id: old })]
            if *id == second && *old == first
    ));
    s.minecarts[0].removed = true;
    s.emit_entity_events();
    s.refresh_bodies();
    assert!(s.entity_bodies().is_empty());
    assert_eq!(s.recorded_entities().len(), 3);
    assert!(s.entity_snapshot.is_empty());
}

#[test]
fn each_live_cart_lands_on_the_preceding_carts_updated_box() {
    for version in [3700, 4903] {
        let mut s = sim();
        s.set_data_version(version);
        let state = s.registry.intern("minecraft:stone").unwrap();
        let (solid, friction, heights, webs) = crate::vanilla::physics_tables(&s.registry);
        s.set_physics_tables(solid, friction, heights, webs);
        s.moves.push(PendingMove {
            pos: Pos::new(3, 1, 3),
            state,
            carried: state,
            carried_short: None,
            remains: None,
            started_on: 0,
            resolve_on: 1,
            source_piston: false,
            sweep: Some(crate::piston::Sweep {
                travel: Dir::East,
                extending: true,
            }),
        });
        // Three falling carts. At each of the first two levels a removed
        // cart would leave a stale obstacle just above the new landing.
        for level in [0, 0, 1, 1, 2] {
            let y = 2.01 + 0.71 * f64::from(level);
            s.spawn_minecart("minecraft:minecart".into(), [3.5, y, 3.5], [0.0; 3]);
        }
        s.minecarts[0].removed = true;
        s.minecarts[2].removed = true;
        s.run_phase(Phase::Entities);
        let mut top = 2.0;
        for cart in s.minecarts.iter().filter(|cart| !cart.removed) {
            assert_eq!(cart.pos[1], top, "cart {} on {version}", cart.id);
            top += crate::minecart::CART_HEIGHT;
        }
    }
}

#[test]
fn another_cart_sees_the_displaced_rider_only_before_the_vehicle_tick() {
    for passenger_first in [false, true] {
        let mut s = sim();
        let falling = |s: &mut Simulation| {
            s.spawn_minecart(
                "minecraft:furnace_minecart".into(),
                [4.65, 2.1, 3.5],
                [0.0; 3],
            );
        };
        if !passenger_first {
            falling(&mut s);
        }
        let vehicle = s.spawn_minecart("minecraft:minecart".into(), [3.5, 1.0, 3.5], [0.0; 3]);
        s.spawn_authored_rider(vehicle, &adult_rider("pig"))
            .unwrap();
        if passenger_first {
            falling(&mut s);
        }
        // A previous piston sweep shifted just the rider into the path
        // of the falling cart. The cart misses the undisturbed seat.
        if let crate::entity::BodyPhysics::Rider { piston_pos, .. } = &mut s.bodies[0].physics {
            *piston_pos = Some([3.96, 1.1875, 3.5]);
        }
        s.refresh_bodies();
        s.run_phase(Phase::Entities);
        let cart_y = s.minecarts[usize::from(passenger_first)].pos[1];
        let expected = if passenger_first {
            2.1 - 0.04
        } else {
            1.1875 + f64::from(0.9_f32)
        };
        assert_eq!(cart_y, expected);
    }
}

/// A rider's box follows its seat between piston sweeps.
///
/// Move the cart by hand and the box has already followed.
/// The frozen blaze beside it is the control — it is
/// the *same entity type* with the same box, seated at the same place, and
/// it must **not** move when the cart does. Without it this test would pass
/// on an engine that simply never moves anything.
#[test]
fn a_rider_follows_its_vehicle_and_a_frozen_body_does_not() {
    let mut s = sim();
    let cart = s.spawn_minecart("minecraft:minecart".into(), [4.0, 2.0625, 8.0], [0.0; 3]);
    let rider = s
        .spawn_authored_rider(
            cart,
            &crate::structure::SpawnedEntity::Body(crate::structure::SpawnedBody {
                egg_lay_time: None,
                kind: "minecraft:blaze".to_string(),
                // Deliberately nonsense, and deliberately ignored: a rider is
                // seated from its vehicle, not from the file.
                pos: [999.0, 999.0, 999.0],
                motion: [0.0, -0.0784, 0.0],
                leashed: false,
                passengers: Vec::new(),
                item_frame: None,
            }),
        )
        .expect("a blaze on a plain minecart is measured");
    let frozen = s
        .spawn_frozen_entity("minecraft:blaze".into(), [4.0, 2.25, 8.0])
        .expect("a free-standing blaze is a hitbox");

    let seat_of = |s: &Simulation, id: u32| {
        s.entity_bodies()
            .iter()
            .find(|b| b.id == id)
            .expect("in the box view")
            .min
    };
    // Half the *float* width the registry holds, which is not 0.3.
    let half = (0.6_f32 as f64) / 2.0;
    assert_eq!(seat_of(&s, rider), [4.0 - half, 2.25, 8.0 - half]);
    assert_eq!(seat_of(&s, frozen), [4.0 - half, 2.25, 8.0 - half]);

    s.minecarts[0].pos = [4.5, 3.0625, 8.25];
    s.refresh_bodies();
    assert_eq!(
        seat_of(&s, rider),
        [4.5 - half, 3.25, 8.25 - half],
        "an undisplaced rider follows the vehicle"
    );
    assert_eq!(
        seat_of(&s, frozen),
        [4.0 - half, 2.25, 8.0 - half],
        "the control: a body that is not riding must stay where it was, or the \
         assertion above is measuring a refresh that moves everything"
    );

    // And a rider whose vehicle leaves the world leaves with it.
    s.minecarts[0].removed = true;
    s.refresh_bodies();
    assert!(s.entity_bodies().iter().all(|b| b.id != rider));
    assert!(s.entity_bodies().iter().any(|b| b.id == frozen));
}

/// An unmeasured seat refuses instead of being approximated.
#[test]
fn a_rider_with_no_measured_seat_refuses_by_name() {
    let mut s = sim();
    let cart = s.spawn_minecart(
        "minecraft:furnace_minecart".into(),
        [4.0, 2.0, 8.0],
        [0.0; 3],
    );
    let why = s
        .spawn_authored_rider(
            cart,
            &crate::structure::SpawnedEntity::Body(crate::structure::SpawnedBody {
                egg_lay_time: None,
                kind: "minecraft:blaze".to_string(),
                pos: [4.0, 2.2, 8.0],
                motion: [0.0; 3],
                leashed: false,
                passengers: Vec::new(),
                item_frame: None,
            }),
        )
        .expect_err("no furnace-cart seat has been measured");
    assert!(why.contains("minecraft:furnace_minecart"), "{why}");
    assert!(
        why.contains("0.1875"),
        "the refusal cites what was measured: {why}"
    );
}

#[test]
fn every_phase_is_walked_each_tick() {
    // Guards the invariant that the tick is the full declared sequence. If a
    // phase is ever dropped from run_phase's match, this and the exhaustive
    // match together are what catch it.
    assert_eq!(PHASE_ORDER.len(), 10);
    let mut s = sim();
    assert_eq!(s.step(), StopReason::Completed);
    assert_eq!(s.tick_count(), 1);
}
