//! Corpus is optional and remains outside the source tree.
#![cfg(feature = "mc-tick")]

use nucleation::formats::world;
use nucleation::tick::{from_schematic, Bounds, Pos, TickSettleMode};

#[test]
fn captured_glass_strokes() {
    let root = std::env::var_os("DOOR_CORPUS")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| "../door-corpus".into());
    let long = std::env::var_os("NUCLEATION_LONG_DOOR_TESTS").is_some();
    for (file, [a, b, c], [x, y, z], input, lo, hi, framed, blocked, close, opening) in [
        (
            "Center glass/322_6x6_center_glass_V1_1.21.6.zip",
            [70, 13, -155],
            [83, 35, -154],
            [76, 13, -154],
            [73, 26, -155],
            [78, 31, -155],
            true,
            39,
            151,
            None,
        ),
        (
            "Center glass/375_7x7_center_glass_V1_1.21.6.zip",
            [93, 12, -155],
            [107, 36, -154],
            [99, 12, -154],
            [96, 26, -155],
            [102, 32, -155],
            true,
            41,
            173,
            None,
        ),
        (
            "Center glass/432_8x8_center_glass_V1_1.21.6.zip",
            [118, 11, -155],
            [133, 37, -154],
            [124, 11, -154],
            [121, 26, -155],
            [128, 33, -155],
            true,
            43,
            197,
            Some((151240u64, 951, 0xa02507e113dc3074u64)),
        ),
        (
            "Center glass/493_9x9_center_glass_V1_1.21.6.zip",
            [144, 10, -155],
            [160, 38, -154],
            [151, 10, -154],
            [147, 26, -155],
            [155, 34, -155],
            true,
            43,
            221,
            Some((208164u64, 1201, 0xf1b40a39b5070473u64)),
        ),
        (
            "Glass/312b_5x5_glass_V1.1_1.21.6.zip",
            [70, 12, -178],
            [82, 35, -176],
            [70, 13, -176],
            [73, 26, -177],
            [77, 30, -177],
            false,
            42,
            154,
            Some((82442u64, 258, 0x116464e8bd0bab51u64)),
        ),
        (
            "Glass/364b_6x6_glass_V1_1.21.6.zip",
            [93, 11, -177],
            [106, 36, -176],
            [103, 11, -176],
            [96, 26, -177],
            [101, 31, -177],
            false,
            45,
            177,
            None,
        ),
    ] {
        let data = match std::fs::read(root.join(file)) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            r => r.unwrap(),
        };
        let s = world::from_world_zip_bounded(&data, a, b, c, x, y, z).unwrap();
        let local = |[x, y, z]: [i32; 3]| Pos::new(x - a, y - b, z - c);
        let load = from_schematic(&s, TickSettleMode::InWorld, Pos::new(a, b, c), &[]);
        if file.contains("/322_") {
            let why = load
                .err()
                .expect("a NoGravity creaking must refuse at load");
            assert!(why.to_string().contains("creaking on NoGravity minecart"));
            continue;
        }
        let mut sim = load.unwrap();
        if file.contains("/375_") {
            sim.step();
            assert!(sim
                .refusal()
                .unwrap()
                .contains("already overlaps another cart"));
            continue;
        }
        sim.discard_recording();
        sim.run(40);
        let area = Bounds::new(local(lo), local(hi));
        let mut cells = Vec::new();
        for x in lo[0]..=hi[0] {
            for y in lo[1]..=hi[1] {
                let border = x == lo[0] || x == hi[0] || y == lo[1] || y == hi[1];
                let name = if framed && border {
                    "minecraft:quartz_block"
                } else {
                    "minecraft:white_stained_glass"
                };
                cells.push((local([x, y, lo[2]]), sim.registry().get(name).unwrap()));
            }
        }
        let expected = opening.filter(|_| long);
        let refusal = long && file.contains("/364b_");
        let last = if refusal {
            30648
        } else {
            expected.map_or(close + 100, |(open, _, _)| 5000 + open + 1999)
        };
        let mut last_frame = None;
        let mut count = 0;
        let mut checksum = 0u64;
        for t in 0..=last {
            if t == 1 || t == 5001 {
                sim.use_block(local(input));
            }
            if t > 0 {
                sim.step();
            }
            if refusal && t == last {
                assert!(sim.refusal().unwrap().contains("falling concrete powder"));
                break;
            }
            assert!(
                sim.refusal().is_none(),
                "{file} tick {t}: {:?}",
                sim.refusal()
            );
            let panel = cells
                .iter()
                .filter(|(p, state)| sim.world().get(*p) == *state)
                .count();
            let clear = !sim.has_block_collision(area);
            if t <= 5000 {
                assert_eq!(panel == cells.len(), t >= close, "{file} tick {t}");
            }
            let opened = expected.is_some_and(|(open, _, _)| t >= 5000 + open);
            assert_eq!(clear, t < blocked || opened, "{file} tick {t}");
            if last_frame != Some((panel, clear)) {
                // Fold every changed (tick, panel count, passable) tuple
                // from the server capture, excluding its final duplicate.
                for value in [t, panel as u64, u64::from(clear)] {
                    checksum = checksum.wrapping_mul(16_777_619) ^ value;
                }
                count += 1;
                last_frame = Some((panel, clear));
            }
        }
        if let Some((_, events, hash)) = expected {
            assert_eq!((count, checksum), (events, hash), "{file}");
        }
    }
}
