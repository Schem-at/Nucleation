//! Optional external corpus replay. No world files are stored in this repository.
#![cfg(feature = "mc-tick")]

use mc_tick::StopReason;
use nucleation::formats::world::from_world_zip_bounded;
use nucleation::tick::{from_schematic, Bounds, Pos, TickSettleMode};

#[test]
fn java_1_21_quartz_door_aperture() {
    let root = std::env::var_os("DOOR_CORPUS")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| "../door-corpus".into());
    let archive = root.join("Regular/608 10x10 v2 [1.21+]");
    let data = match std::fs::read(&archive) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            eprintln!("Skipping 608. Missing {}", archive.display());
            return;
        }
        r => r.unwrap(),
    };
    let schematic = from_world_zip_bounded(&data, -230, 99, -101, -228, 130, -83).unwrap();
    let origin = Pos::new(-230, 99, -101);
    let mut sim = from_schematic(&schematic, TickSettleMode::InWorld, origin, &[]).unwrap();
    sim.discard_recording();
    sim.set_rng_seed(0);
    assert_eq!(sim.run(40), StopReason::Completed);
    let local = |x, y, z| Pos::new(x - origin.x, y - origin.y, z - origin.z);
    let aperture = Bounds::new(local(-229, 116, -98), local(-229, 125, -89));
    let quartz = sim.registry().get("minecraft:quartz_block").unwrap();
    let cells: Vec<_> = (116..=125)
        .flat_map(|y| (-98..=-89).map(move |z| local(-229, y, z)))
        .collect();

    // Match the sparse Java frames.jsonl from run_door_capture.py --case
    // 608 --opening-budget 350000. Each changed tuple contributes once,
    // excluding the duplicate sample after 2,000 consecutive clear ticks.
    let long = std::env::var_os("NUCLEATION_LONG_DOOR_TESTS").is_some();
    let (last, expected) = if long {
        (303_443, (1468, 0x089b_9c99_06b5_fe6a))
    } else {
        (700, (59, 0x59e6_b148_b6aa_c8f6))
    };
    let (mut transitions, mut hash) = (0, 0u64);
    let mut previous = None;
    for tick in 0u64..=last {
        if matches!(tick, 1 | 5001) {
            sim.use_block(local(-230, 129, -98));
        }
        if tick > 0 {
            assert_eq!(
                sim.step(),
                StopReason::Completed,
                "tick {tick} {:?}",
                sim.refusal()
            );
        }
        let filled = cells
            .iter()
            .filter(|&&p| sim.world().get(p) == quartz)
            .count();
        let clear = !sim.has_block_collision(aperture);
        if tick <= 5000 {
            assert_eq!(filled == 100, tick >= 593, "panel at tick {tick}");
        }
        assert_eq!(
            clear,
            tick == 0 || tick >= 5000 + 296_444,
            "clearance at tick {tick}"
        );
        if previous != Some((filled, clear)) {
            for value in [tick, filled as u64, u64::from(clear)] {
                hash = hash.wrapping_mul(16_777_619) ^ value;
            }
            previous = Some((filled, clear));
            transitions += 1;
        }
    }
    assert_eq!((transitions, hash), expected);
}
