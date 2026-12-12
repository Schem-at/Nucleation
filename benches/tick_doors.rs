//! Rust-only door throughput. Run with `cargo bench --locked --bench tick_doors`.
//! Set DOOR_CORPUS to a directory containing Regular/ to include the external 99.

use mc_test::{build_sim, SettleMode};
use mc_tick::{Bounds, Pos, Simulation, StopReason, Structure};
use nucleation::formats::{gametest::to_gametest_snbt, world};
use std::path::PathBuf;
use std::time::{Duration, Instant};

fn build(snbt: &str, origin: Pos, version: Option<i32>) -> Simulation {
    build_sim(
        &Structure::parse(snbt).expect("parse door"),
        origin,
        SettleMode::InWorld,
        &["minecraft:redstone_block".into()],
        &[],
        version,
        "tick_doors",
    )
}

const WARMUPS: usize = 15;
const LEVER: Pos = Pos::new(1, 8, 0);

fn report(name: &str, ticks: u64, times: &mut [Duration]) {
    times.sort_unstable();
    let last = times.len() - 1;
    let median = times[last / 2].as_secs_f64();
    let micros = |i: usize| times[i].as_secs_f64() * 1e6;
    println!(
        "{name:<21} {ticks:>5} {:>10.2} {:>10.2} {:>10.2} {:>9.0} {:>10.0}",
        micros(last / 2),
        micros(last / 20),
        micros(last * 19 / 20),
        median * 1e9 / ticks as f64,
        ticks as f64 / median
    );
}

// Keep synchronous input work visible, especially for the redstone-heavy 6×6.
fn stroke(sim: &mut Simulation, input: Pos, ticks: u64) -> (Duration, Duration) {
    let start = Instant::now();
    sim.use_block(input);
    let pressed = Instant::now();
    let result = sim.run(ticks);
    let end = Instant::now();
    assert_eq!(result, StopReason::Completed);
    (end - pressed, end - start)
}

fn fixture(mut sim: Simulation, name: &str, input: Pos, horizon: u64, samples: usize) {
    let start = sim.checkpoint();
    sim.use_block(input);
    assert_eq!(sim.run(horizon), StopReason::Completed);
    // Block changes use the zero-based tick index. End on the last change
    // within the observation window, with no trailing idle ticks.
    assert!(sim.recorded().iter().any(|c| sim
        .registry()
        .descriptor(c.to)
        .is_some_and(|s| s.starts_with("minecraft:moving_piston["))));
    let ticks = sim.recorded().last().unwrap().tick + 1;
    let expected = sim.world().raw_states().to_vec();
    sim.discard_recording();
    let mut runs = Vec::with_capacity(samples);
    let mut strokes = Vec::with_capacity(samples);
    for i in 0..WARMUPS + samples {
        sim.restore(&start);
        let (run, total) = stroke(&mut sim, input, ticks);
        assert_eq!(sim.world().raw_states(), expected);
        if i >= WARMUPS {
            runs.push(run);
            strokes.push(total);
        }
    }
    report(name, ticks, &mut runs);
    report(&format!("{name} + input"), ticks, &mut strokes);
}

fn verify_99(sim: &mut Simulation) {
    let aperture = Bounds::new(Pos::new(3, 2, 1), Pos::new(6, 5, 1));
    let initial = sim.world().raw_states().to_vec();
    assert_eq!(sim.entity_bodies().len(), 14);
    for _ in 0..2 {
        for t in 1..=400 {
            if t == 1 || t == 201 {
                sim.use_block(LEVER);
            }
            assert_eq!(sim.step(), StopReason::Completed);
            let closed = (3..=6).all(|x| {
                (2..=5).all(|y| {
                    let id = sim.world().get(Pos::new(x, y, 1));
                    sim.registry().descriptor(id) == Some("minecraft:quartz_block")
                })
            });
            assert_eq!(closed, (46..204).contains(&t), "closed t{t}");
            assert_eq!(
                sim.has_block_collision(aperture),
                (2..301).contains(&t),
                "collision t{t}"
            );
        }
        assert_eq!(sim.world().raw_states(), initial);
        assert!(sim.moving_blocks().is_empty());
    }
}

fn record_door(samples: usize) {
    let root = std::env::var_os("DOOR_CORPUS")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("../door-corpus"));
    let path = root.join("Regular/99 4x4 v5 [1.19+]_");
    let bytes = match std::fs::read(&path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            eprintln!("Skipping 99, missing {}", path.display());
            return;
        }
        result => result.expect("read 99"),
    };
    let schem = world::from_world_zip_bounded(&bytes, 29, 12, -86, 39, 20, -85).expect("crop 99");
    let mut sim = build(
        &to_gametest_snbt(&schem),
        Pos::new(29, 12, -86),
        schem.metadata.source_data_version,
    );
    sim.discard_recording();
    assert_eq!(sim.run(40), StopReason::Completed);
    let start = sim.checkpoint();
    verify_99(&mut sim);

    let mut close = Vec::with_capacity(samples);
    let mut open = Vec::with_capacity(samples);
    let mut active = Vec::with_capacity(samples);
    let mut with_inputs = Vec::with_capacity(samples);
    let mut replay = Vec::with_capacity(samples);
    for i in 0..WARMUPS + samples {
        sim.restore(&start);
        let (c, full_c) = stroke(&mut sim, LEVER, 46);
        assert_eq!(sim.run(154), StopReason::Completed);
        let (o, full_o) = stroke(&mut sim, LEVER, 101);

        sim.restore(&start);
        let begin = Instant::now();
        for _ in 0..4 {
            sim.use_block(LEVER);
            assert_eq!(sim.run(200), StopReason::Completed);
        }
        let elapsed = begin.elapsed();
        assert_eq!(sim.tick_count(), 840);
        if i >= WARMUPS {
            close.push(c);
            open.push(o);
            active.push(c + o);
            with_inputs.push(full_c + full_o);
            replay.push(elapsed);
        }
    }
    report("99 close", 46, &mut close);
    report("99 open", 101, &mut open);
    report("99 active", 147, &mut active);
    report("99 active + inputs", 147, &mut with_inputs);
    report("99 replay + inputs", 800, &mut replay);
}

fn main() {
    let samples = std::env::var("DOOR_SAMPLES").map_or(301, |n| n.parse().expect("DOOR_SAMPLES"));
    assert!(
        samples > 0 && samples % 2 == 1,
        "use a positive odd sample count"
    );
    println!("mc-tick | recording off | {samples} samples after {WARMUPS} warmups");
    println!("workload              ticks  median us     p05 us     p95 us   ns/tick        TPS");
    record_door(samples);
    let zip = std::fs::read(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/samples/55_3x3.zip"
    ))
    .unwrap();
    let schem = world::from_world_zip(&zip).expect("load 55");
    let small = build(
        &to_gametest_snbt(&schem),
        Pos::new(-4, 0, -1),
        schem.metadata.source_data_version,
    );
    fixture(small, "55 3x3", Pos::new(9, 2, 19), 200, samples);
    let large = build(
        include_str!("../crates/mc-tick/tests/corpus/structures/door_6x6_inworld.snbt"),
        Pos::new(15, -64, 0),
        None,
    );
    fixture(large, "6x6", Pos::new(10, 4, 1), 40, samples);
}
