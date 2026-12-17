use super::*;

#[test]
fn dimensions_and_contacts() {
    for (w, h) in [(0, 1), (1, 0), (65, 1), (1, 65), (usize::MAX, usize::MAX)] {
        let spec = ShiftDisplay::new(w, h);
        assert!(spec.pixel(0, 0).is_none());
        assert!(spec.build().is_err());
    }
    let spec = ShiftDisplay::new(9, 7);
    let tile = spec.build().unwrap().tile().unwrap();
    assert_eq!(tile.inputs["data"][0], (-1, 12, 0));
    assert_eq!(spec.pixel(8, 6).unwrap()[3], (17, 0, 8));
    assert_eq!(spec.pixel(9, 6), None);
    assert_eq!(spec.pixel(8, 7), None);
}

#[cfg(feature = "mc-tick")]
fn columns(w: usize, h: usize, words: impl IntoIterator<Item = u64>) {
    let spec = ShiftDisplay::new(w, h);
    let hw = spec.build().unwrap();
    let tile = hw.tile().unwrap();
    let mut sim = crate::verify::simulate(&tile.build, 500).unwrap();
    sim.sim.discard_recording();
    let mut model = hw.simulator().unwrap();
    let mut state = vec![0; w];
    let (cx, cy, cz) = tile.inputs["clk"][0];
    let mask = u64::MAX >> (64 - h);
    for value in std::iter::once(None).chain(words.into_iter().map(Some)) {
        if let Some(word) = value {
            let word = word & mask;
            model.drive("data", word).unwrap();
            model.tick();
            state.rotate_right(1);
            state[0] = word;
            for (i, &(x, y, z)) in tile.inputs["data"].iter().enumerate() {
                if sim.powered(x, y, z).unwrap() != (word >> i & 1 != 0) {
                    sim.use_block(x, y, z)
                }
            }
            sim.run_gt(2);
            sim.use_block(cx, cy, cz);
            sim.run_gt(40);
            sim.use_block(cx, cy, cz);
            // Challenge the hold interval. Change every input 60 ticks
            // after the rising edge and sample the panel at tick 72.
            sim.run_gt(20);
            for &(x, y, z) in &tile.inputs["data"] {
                sim.use_block(x, y, z);
            }
            sim.run_gt(12);
        }
        for (col, &expected) in state.iter().enumerate() {
            let bus = format!("dark{col}");
            assert_eq!(model.read(&bus).unwrap(), !expected & mask);
            for (row, &(x, y, z)) in tile.outputs[&bus].iter().enumerate() {
                let lit = expected >> row & 1 != 0;
                assert_eq!(sim.on(x, y, z), !lit, "tap {col},{row}");
                for (x, y, z) in spec.pixel(col, row).unwrap() {
                    assert_eq!(
                        sim.block(x, y, z),
                        if lit {
                            "minecraft:redstone_lamp[lit=true]"
                        } else {
                            "minecraft:redstone_lamp[lit=false]"
                        },
                        "pixel {col},{row}"
                    );
                }
            }
        }
        if value.is_some() {
            sim.run_gt(6);
        }
    }
}

#[cfg(feature = "mc-tick")]
#[test]
fn independent_pixels_and_overwrites() {
    for (w, h) in [(1, 1), (2, 3), (8, 7), (17, 14), (3, 64), (64, 2)] {
        columns(
            w,
            h,
            [0, u64::MAX, 0, 1, 2, 0x55, 0xaa, u64::MAX, u64::MAX, 0]
                .into_iter()
                .chain((0..w).map(|j| 1u64 << (j % h))),
        );
    }
}
#[cfg(feature = "mc-tick")]
#[test]
#[ignore = "check all 16384 lamps at every edge of two frames in release mode"]
fn full_frames() {
    let mut seed = 131u64;
    let bits: Vec<_> = (0..64)
        .map(|_| {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            seed
        })
        .collect();
    columns(64, 64, bits.iter().copied().chain(bits.iter().map(|v| !v)));
}
