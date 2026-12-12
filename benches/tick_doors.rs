//! Rust-only door throughput. Run with `cargo bench --locked --bench tick_doors`.
//! Set DOOR_CORPUS to a directory containing Regular/ to include external worlds.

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

/// Timings use the exact input schedule of the seeded Java comparisons.
/// Restore the pre-opening checkpoint to omit 2,953 idle ticks per sample.
fn egg_doors(samples: usize) {
    let root = std::env::var_os("DOOR_CORPUS")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("../door-corpus"));
    for (version, file, snapshot) in [
        ("1.20.1", "209 5x5 [1.19.4 - 1.20.1]", false),
        ("1.20.2", "209 5x5 [1.20.2+]", false),
        ("24w33a", "209 5x5 [24w33a].zip", true),
    ] {
        let path = root.join("Regular").join(file);
        let bytes = match std::fs::read(&path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            result => result.expect("read 209"),
        };
        let [x, y, z, u, v, w] = if snapshot {
            [2, -3, 67, 6, 9, 87]
        } else {
            [-10, -3, 18, 10, 9, 22]
        };
        let schematic = world::from_world_zip_bounded(&bytes, x, y, z, u, v, w).expect("crop 209");
        // Import trims empty margins. Translate world coordinates by the
        // recovered minimum, which can differ from the requested crop.
        let (ox, oy, oz) = schematic.simulation_origin().expect("world origin");
        let mut sim = build(
            &to_gametest_snbt(&schematic),
            Pos::new(ox, oy, oz),
            schematic.metadata.source_data_version,
        );
        sim.discard_recording();
        sim.set_rng_seed(8);
        assert_eq!(sim.run(40), StopReason::Completed);
        let local = |x, y, z| Pos::new(x - ox, y - oy, z - oz);
        let input = if snapshot {
            local(5, 7, 83)
        } else {
            local(6, 7, 19)
        };
        let panel = |col, y| {
            if snapshot {
                local(4, y, 77 + col)
            } else {
                local(col, y, 20)
            }
        };
        let aperture = Bounds::new(panel(-2, 1), panel(2, 5));
        let before_close = sim.checkpoint();
        sim.use_block(input);
        let mut closed = None;
        for tick in 1..=3000 {
            assert_eq!(sim.step(), StopReason::Completed);
            if (-2..=2).all(|a| {
                (1..=5).all(|b| {
                    sim.registry().descriptor(sim.world().get(panel(a, b)))
                        == Some("minecraft:quartz_block")
                })
            }) {
                closed.get_or_insert(tick);
            } else {
                closed = None;
            }
        }
        assert_eq!(closed, Some(47), "{version} closing");
        let before_open = sim.checkpoint();
        sim.use_block(input);
        let mut clear = None;
        for tick in 1..=4000 {
            assert_eq!(sim.step(), StopReason::Completed);
            if sim.has_block_collision(aperture) {
                clear = None;
            } else {
                clear.get_or_insert(tick);
            }
        }
        assert_eq!(clear, Some(3745), "{version} opening");
        let (mut close, mut open) = (Vec::new(), Vec::new());
        for i in 0..samples + WARMUPS {
            sim.restore(&before_close);
            let closing = stroke(&mut sim, input, 47).0;
            sim.restore(&before_open);
            let opening = stroke(&mut sim, input, 3745).0;
            if i >= WARMUPS {
                close.push(closing);
                open.push(opening);
            }
        }
        report(&format!("209 {version} close"), 47, &mut close);
        report(&format!("209 {version} open"), 3745, &mut open);
    }
}

/// Long aperture traces have separate correctness tests (glass_replay
/// and door_608). Time only verified strokes. A sample of the largest
/// opening can take seconds, so enable these with DOOR_LONG_SAMPLES.
fn long_doors(samples: usize) {
    let root = std::env::var_os("DOOR_CORPUS")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("../door-corpus"));
    for (name, file, [x, y, z, u, v, w], [ix, iy, iz], lo, hi, close, open) in [
        (
            "312b",
            "Glass/312b_5x5_glass_V1.1_1.21.6.zip",
            [70, 12, -178, 82, 35, -176],
            [70, 13, -176],
            [73, 26, -177],
            [77, 30, -177],
            154,
            Some(82442),
        ),
        (
            "364b",
            "Glass/364b_6x6_glass_V1_1.21.6.zip",
            [93, 11, -177, 106, 36, -176],
            [103, 11, -176],
            [96, 26, -177],
            [101, 31, -177],
            177,
            None,
        ),
        (
            "432",
            "Center glass/432_8x8_center_glass_V1_1.21.6.zip",
            [118, 11, -155, 133, 37, -154],
            [124, 11, -154],
            [121, 26, -155],
            [128, 33, -155],
            197,
            Some(151240),
        ),
        (
            "493",
            "Center glass/493_9x9_center_glass_V1_1.21.6.zip",
            [144, 10, -155, 160, 38, -154],
            [151, 10, -154],
            [147, 26, -155],
            [155, 34, -155],
            221,
            Some(208164),
        ),
        (
            "608",
            "Regular/608 10x10 v2 [1.21+]",
            [-230, 99, -101, -228, 130, -83],
            [-230, 129, -98],
            [-229, 116, -98],
            [-229, 125, -89],
            593,
            Some(296444),
        ),
    ] {
        let bytes = match std::fs::read(root.join(file)) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            result => result.expect("read long door"),
        };
        let schematic =
            world::from_world_zip_bounded(&bytes, x, y, z, u, v, w).expect("crop long door");
        let (a, b, c) = schematic.simulation_origin().expect("world origin");
        let mut sim = build(
            &to_gametest_snbt(&schematic),
            Pos::new(a, b, c),
            schematic.metadata.source_data_version,
        );
        sim.discard_recording();
        sim.set_rng_seed(0);
        assert_eq!(sim.run(40), StopReason::Completed);
        let local = |[x, y, z]: [i32; 3]| Pos::new(x - a, y - b, z - c);
        let input = local([ix, iy, iz]);
        let passage = Bounds::new(local(lo), local(hi));
        assert!(!sim.has_block_collision(passage));
        let start = sim.checkpoint();
        let mut times = Vec::new();
        for _ in 0..samples {
            sim.restore(&start);
            times.push(stroke(&mut sim, input, close).0);
            assert!(sim.has_block_collision(passage));
        }
        report(&format!("{name} close"), close, &mut times);
        if let Some(open) = open {
            assert_eq!(sim.run(5000 - close), StopReason::Completed);
            let closed = sim.checkpoint();
            times.clear();
            for _ in 0..samples {
                sim.restore(&closed);
                times.push(stroke(&mut sim, input, open).0);
                assert!(!sim.has_block_collision(passage), "{name} did not open");
            }
            report(&format!("{name} open"), open, &mut times);
        }
    }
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
    egg_doors(samples);
    if let Ok(value) = std::env::var("DOOR_LONG_SAMPLES") {
        let count = value.parse::<usize>().expect("DOOR_LONG_SAMPLES");
        assert!(
            count > 0 && count % 2 == 1,
            "expected an odd positive sample count"
        );
        println!("Long strokes | {count} samples after the 40-tick simulation warmup");
        long_doors(count);
    }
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
