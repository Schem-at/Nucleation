//! Standalone CPU-21-Sieve parity and timing harness for the Nucleation rlib.
//! See README for the feature flags. The schematic stays local.
use nucleation::{
    formats::schematic::from_schematic,
    tick::{self, Pos, Simulation, TickSettleMode},
};
use std::time::Instant;
const START: Pos = Pos::new(140, 15, 141);
const RUN: Pos = Pos::new(158, 9, 123);
const PREPARE: u64 = 440;
const WINDOW: u64 = 1427;

fn load(bytes: &[u8], cached: bool) -> Simulation {
    let schematic = from_schematic(bytes).unwrap();
    let mut sim = tick::from_schematic_with_volume_limit(
        &schematic,
        TickSettleMode::InWorld,
        Pos::new(979, -13, 3184),
        &[],
        4_000_000,
    )
    .unwrap();
    sim.world_mut().set_live_wire_plans(cached);
    sim.discard_recording();
    sim
}

fn state(sim: &Simulation, p: Pos) -> &str {
    sim.registry().descriptor(sim.world().get(p)).unwrap()
}

fn clock(sim: &Simulation) -> bool {
    let v = state(sim, Pos::new(145, 24, 123));
    v.split_once("power=")
        .unwrap()
        .1
        .split([',', ']'])
        .next()
        .unwrap()
        .parse::<u8>()
        .unwrap()
        > 0
}

fn verify(sim: &Simulation) {
    let bus = |x, y, z, flag: &str| {
        (0..8).fold(0u8, |v, i| {
            v | (u8::from(state(sim, Pos::new(x, y + 2 * i, z)).contains(flag)) << i)
        })
    };
    assert_eq!(
        [
            !bus(159, 40, 101, "powered=true"),
            !bus(159, 39, 99, "powered=true")
        ],
        [0xb7, 0x65]
    );
    assert_eq!(
        [bus(158, 39, 101, "lit=true"), bus(158, 38, 99, "lit=true")],
        [0x48, 0x9a]
    );
}

fn compare(bytes: &[u8]) {
    let (mut a, mut b) = (load(bytes, false), load(bytes, true));
    let (mut writes, mut updates) = (0, 0);
    for s in [&mut a, &mut b] {
        s.record();
        s.record_updates(true)
    }
    for n in 0..PREPARE + WINDOW {
        for s in [&mut a, &mut b] {
            s.clear_recorded();
            s.clear_updates();
            if n == 0 {
                s.use_block(START)
            }
            if n == PREPARE {
                s.use_block(RUN)
            }
            s.step();
        }
        writes += a.recorded().len();
        updates += a.recorded_updates().len();
        assert_eq!(a.tick_count(), b.tick_count());
        assert!(a.world() == b.world(), "world differed after step {n}");
        assert!(
            a.recorded() == b.recorded(),
            "write order differed after step {n}"
        );
        assert!(
            a.recorded_updates() == b.recorded_updates(),
            "neighbor order differed after step {n}"
        );
        assert_eq!(
            a.comparator_outputs(),
            b.comparator_outputs(),
            "comparator at {n}"
        );
        assert_eq!(a.recorded_inventory(), b.recorded_inventory());
        assert_eq!(a.recorded_entities(), b.recorded_entities());
        assert_eq!(a.entity_bodies(), b.entity_bodies());
        assert_eq!(a.minecarts(), b.minecarts());
        assert_eq!(a.item_entities(), b.item_entities());
    }
    verify(&a);
    verify(&b);
    let stats = b.world().live_wire_plan_stats();
    assert!(stats.builds > 0);
    eprintln!("CPU-21 {stats:?}");
    eprintln!(
        "PASS {} ticks, {writes} ordered block writes, {updates} delivered updates",
        PREPARE + WINDOW
    );
}

fn bench(bytes: &[u8], cached: bool, round: usize) {
    let mut sim = load(bytes, cached);
    let t = Instant::now();
    sim.use_block(START);
    sim.run(PREPARE);
    let prep = t.elapsed();
    let t = Instant::now();
    sim.use_block(RUN);
    let (mut prev, mut edges) = (false, 0);
    for n in 1..=WINDOW {
        sim.step();
        let high = clock(&sim);
        if high && !prev {
            if edges == 0 {
                assert_eq!(n, 28)
            }
            edges += 1;
        }
        prev = high;
    }
    let dt = t.elapsed();
    assert_eq!(edges, 20);
    verify(&sim);
    let stats = sim.world().live_wire_plan_stats();
    println!(
        "{round},{cached},{:.3},{:.3},{:.2},{},{},{}",
        prep.as_secs_f64() * 1000.,
        dt.as_secs_f64() * 1000.,
        WINDOW as f64 / (2. * dt.as_secs_f64()),
        stats.builds,
        stats.invalidations,
        stats.table_bytes
    );
}

fn main() {
    let bytes =
        std::fs::read(std::env::args().nth(1).expect("provide CPU-21-Sieve.schem")).unwrap();
    if std::env::args().nth(2).as_deref() == Some("check") {
        return compare(&bytes);
    }
    println!(
        "round,plans,prepare_ms,run_ms,redstone_ticks_per_sec,builds,invalidations,table_bytes"
    );
    for round in 1..=6 {
        let first = round % 2 == 0;
        for enabled in [first, !first] {
            bench(&bytes, enabled, round)
        }
    }
}
