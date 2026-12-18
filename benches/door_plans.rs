//! cargo bench --locked -p nucleation --bench door_plans --features live-wire-plans
//! Time both strokes, including input dispatch. Keep the original delays
//! between clicks but exclude trailing idle ticks and verification from timings.
use mc_test::{build_sim, SettleMode};
use mc_tick::{Pos, Simulation, StopReason, Structure};
use nucleation::formats::{gametest::to_gametest_snbt, world};
use std::time::Instant;

struct Door {
    name: &'static str,
    origin: Pos,
    input: Pos,
    clicks: [u64; 3],
    version: Option<i32>,
    // One ray through the doorway per panel cell, accounting for depth.
    panel: (Pos, i32, i32, bool),
}
impl Door {
    fn verify_panel(&self, sim: &Simulation, closed: bool) {
        let (p, width, depth, along_z) = self.panel;
        for col in 0..width {
            for row in 0..width {
                let at = |offset| {
                    let (dx, dz) = if along_z {
                        (offset, col)
                    } else {
                        (col, offset)
                    };
                    Pos::new(p.x + dx, p.y + row, p.z + dz)
                };
                let ray = mc_tick::Bounds::new(at(0), at(depth - 1));
                assert_eq!(
                    sim.has_block_collision(ray),
                    closed,
                    "{} at {col},{row}",
                    self.name
                );
            }
        }
    }
    fn load(&self) -> Simulation {
        let text = if self.name == "55_3x3" {
            let bytes = std::fs::read("tests/samples/55_3x3.zip").unwrap();
            let schematic = world::from_world_zip(&bytes).unwrap();
            to_gametest_snbt(&schematic)
        } else {
            std::fs::read_to_string(format!(
                "crates/mc-tick/tests/corpus/structures/{}.snbt",
                self.name
            ))
            .unwrap()
        };
        let mut sim = build_sim(
            &Structure::parse(&text).unwrap(),
            self.origin,
            SettleMode::InWorld,
            &["minecraft:redstone_block".into()],
            &[],
            self.version,
            self.name,
        );
        sim.set_rng_seed(0);
        sim
    }
    fn check(&self, a: &mut Simulation, b: &mut Simulation) -> [u64; 2] {
        let [start, second, end] = self.clicks;
        let initial = a.world().raw_states().to_vec();
        self.verify_panel(a, false);
        if self.name == "55_3x3" {
            assert_eq!(a.entity_bodies().len(), 24);
        }
        let mut lengths = [0, 0];
        for s in [&mut *a, &mut *b] {
            s.record();
            s.record_updates(true);
        }
        let (mut writes, mut updates) = (0, 0);
        for tick in 0..end {
            for s in [&mut *a, &mut *b] {
                s.clear_recorded();
                s.clear_updates();
                if tick == start || tick == second {
                    s.use_block(self.input)
                }
                assert_eq!(s.step(), StopReason::Completed);
            }
            assert!(a.world() == b.world(), "world at {tick}");
            assert!(a.recorded() == b.recorded(), "block writes at {tick}");
            assert!(
                a.recorded_updates() == b.recorded_updates(),
                "updates at {tick}"
            );
            assert_eq!(a.moving_blocks(), b.moving_blocks());
            assert_eq!(a.comparator_outputs(), b.comparator_outputs());
            assert_eq!(a.recorded_inventory(), b.recorded_inventory());
            assert_eq!(a.recorded_entities(), b.recorded_entities());
            assert_eq!(a.entity_bodies(), b.entity_bodies());
            // Door 55 deliberately stores NaN velocities. Compare the IEEE
            // bits before comparing all remaining cart fields normally.
            assert_eq!(a.minecarts().len(), b.minecarts().len());
            for (left, right) in a.minecarts().iter().zip(b.minecarts()) {
                let (mut l, mut r) = (left.clone(), right.clone());
                assert_eq!(l.vel.map(f64::to_bits), r.vel.map(f64::to_bits));
                l.vel = [0.; 3];
                r.vel = [0.; 3];
                assert_eq!(l, r);
            }
            assert_eq!(a.item_entities(), b.item_entities());
            writes += a.recorded().len();
            updates += a.recorded_updates().len();
            if tick >= start && !a.recorded().is_empty() {
                let k = usize::from(tick >= second);
                lengths[k] = tick + 1 - self.clicks[k];
            }
            if tick + 1 == second {
                assert!(a.world().raw_states() != initial);
                self.verify_panel(a, true);
            }
        }
        assert!(lengths.iter().all(|t| *t > 0));
        assert!(
            a.world().raw_states() == initial,
            "{} did not reset",
            self.name
        );
        assert!(a.moving_blocks().is_empty());
        self.verify_panel(a, false);
        eprintln!(
            "{} {lengths:?} ticks, {writes} writes, {updates} updates, {} bodies, {:?}",
            self.name,
            a.entity_bodies().len(),
            b.world().live_wire_plan_stats()
        );
        lengths
    }
    fn continuous(&self, granular: bool, rounds: usize) {
        let mut reference = self.load();
        let mut fast = self.load();
        for sim in [&mut reference, &mut fast] {
            sim.discard_recording();
            assert_eq!(sim.run(self.clicks[0]), StopReason::Completed);
        }
        let mut runner = fast.transitions();
        let mode = if granular { "tick" } else { "stroke" };
        let mut elapsed = [0u128; 2];
        for round in 0..rounds {
            let before = runner.stats();
            elapsed.fill(0);
            for k in 0..2 {
                let span =
                    self.clicks[k + 1] - self.clicks[k] + if k == 1 { self.clicks[0] } else { 0 };
                let dt = if granular { 1 } else { span };
                for n in 0..span / dt {
                    let input = (n == 0).then_some(self.input);
                    for i in [round % 2, 1 - round % 2] {
                        let t = Instant::now();
                        let result = if i == 0 {
                            if let Some(p) = input {
                                reference.use_block(p)
                            }
                            reference.run(dt)
                        } else {
                            runner.advance(input, dt)
                        };
                        elapsed[i] += t.elapsed().as_nanos();
                        assert_eq!(result, StopReason::Completed);
                    }
                    let actual = runner.simulation();
                    if self.name == "55_3x3" {
                        assert!(reference.world() == actual.world());
                        assert_eq!(reference.entity_bodies(), actual.entity_bodies());
                        assert_eq!(reference.moving_blocks(), actual.moving_blocks());
                    } else {
                        assert!(
                            reference.checkpoint() == actual.checkpoint(),
                            "{} {mode} cycle {round} stroke {k} step {n}",
                            self.name
                        );
                    }
                }
                self.verify_panel(runner.simulation(), k == 0);
            }
            let s = runner.stats();
            println!(
                "{},{mode},{round},{},{},{},{},{},{},{}",
                self.name,
                self.clicks[2],
                elapsed[0],
                elapsed[1],
                s.hits - before.hits,
                s.misses - before.misses,
                s.bypasses - before.bypasses,
                s.reused_ticks - before.reused_ticks
            );
        }
        eprintln!("{} {mode}: {:?}", self.name, runner.stats());
    }
    fn run(&self) {
        let mut a = self.load();
        let mut b = self.load();
        a.world_mut().set_live_wire_plans(false);
        b.world_mut().set_live_wire_plans(true);
        let init = [a.checkpoint(), b.checkpoint()];
        let initial = a.world().raw_states().to_vec();
        let lengths = self.check(&mut a, &mut b);
        for s in [&mut a, &mut b] {
            s.record_updates(false);
            s.discard_recording();
        }
        for round in 0..111 {
            for i in [round % 2, 1 - round % 2] {
                let s = if i == 0 { &mut a } else { &mut b };
                s.restore(&init[i]);
                assert_eq!(s.world().live_wire_plan_stats().enabled, i == 1);
                assert_eq!(s.run(self.clicks[0]), StopReason::Completed);
                let mut ns = [0; 2];
                for k in 0..2 {
                    let now = Instant::now();
                    s.use_block(self.input);
                    assert_eq!(s.run(lengths[k]), StopReason::Completed);
                    ns[k] = now.elapsed().as_nanos();
                    self.verify_panel(s, k == 0);
                    assert_eq!(
                        s.run(self.clicks[k + 1] - self.clicks[k] - lengths[k]),
                        StopReason::Completed
                    );
                }
                assert!(s.world().raw_states() == initial);
                if round >= 10 {
                    println!(
                        "{},{},{},{},{},{},{}",
                        self.name,
                        round - 9,
                        i,
                        lengths[0],
                        lengths[1],
                        ns[0],
                        ns[1]
                    );
                }
            }
        }
    }
}
fn main() {
    let p = Pos::new;
    let rounds = std::env::var("DOOR_CONTINUOUS")
        .ok()
        .map(|s| s.parse::<usize>().unwrap());
    if rounds.is_some() {
        println!("door,mode,round,ticks,reference_ns,runner_ns,hits,misses,bypasses,reused_ticks");
    } else {
        println!("door,round,plans,stroke1_gt,stroke2_gt,stroke1_ns,stroke2_ns");
    }
    for d in [
        Door {
            name: "door_4x4_vault_inworld",
            origin: p(36, -64, 0),
            input: p(7, 5, 1),
            clicks: [10, 40, 70],
            version: None,
            panel: (p(6, 5, 2), 4, 3, false),
        },
        Door {
            name: "door_6x6_inworld",
            origin: p(15, -64, 0),
            input: p(10, 4, 1),
            clicks: [10, 60, 95],
            version: None,
            panel: (p(8, 4, 2), 6, 3, false),
        },
        Door {
            name: "hipster_door",
            origin: p(0, 0, 0),
            input: p(12, 7, 13),
            clicks: [10, 170, 320],
            version: Some(2730),
            panel: (p(5, 8, 7), 3, 1, true),
        },
        Door {
            name: "55_3x3",
            origin: p(-4, 0, -1),
            input: p(9, 2, 19),
            clicks: [5, 60, 400],
            version: Some(4082),
            panel: (p(3, 0, 20), 3, 1, false),
        },
    ] {
        if let Some(n) = rounds {
            d.continuous(false, n);
            d.continuous(true, n.min(14));
        } else {
            d.run()
        }
    }
}
