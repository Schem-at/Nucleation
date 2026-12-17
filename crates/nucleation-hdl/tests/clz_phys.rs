//! Physical `mc-tick` verification, zero-crosstalk DRC, and settle-time characterization
//! for [`Clz32`] (32-bit Count Leading Zeros with optional `en[1]` writeback gating).
#![warn(missing_docs)]

use nucleation_hdl::{routing::check_crosstalk, Clz32};

fn expected_clz(a: u32, en: bool) -> u64 {
    if !en {
        0
    } else {
        u64::from(a.leading_zeros())
    }
}

#[test]
fn clz32_geometry_ports_drc_and_logic() {
    for gated in [false, true] {
        let hw = if gated {
            Clz32::new().with_enable().build().expect("build Clz32 gated")
        } else {
            Clz32::new().build().expect("build Clz32")
        };
        let tile = hw.tile().expect("generate Clz32 tile");

        assert_eq!(tile.inputs["a"].len(), 32);
        assert_eq!(tile.outputs["clz"].len(), 6);
        if gated {
            assert_eq!(tile.inputs["en"].len(), 1);
        } else {
            assert!(!tile.inputs.contains_key("en"));
        }

        // Verify exact 2-block vertical pitch (`y = 2 * bit`).
        for bit in 0..32 {
            assert_eq!(tile.inputs["a"][bit].1, 2 * bit as i32, "a[{bit}] y");
        }
        for bit in 0..6 {
            assert_eq!(tile.outputs["clz"][bit].1, 2 * bit as i32, "clz[{bit}] y");
        }

        // Verify minimum-glass discipline & 0 crosstalk DRC violations.
        let issues = check_crosstalk(&tile);
        for iss in issues.iter().take(20) {
            eprintln!("  Clz32(gated={gated}) DRC VIOLATION: {}", iss.message);
        }
        assert!(
            issues.is_empty(),
            "Clz32(gated={gated}) failed crosstalk DRC with {} violations",
            issues.len()
        );

        let glass_count = tile
            .build
            .cells
            .values()
            .filter(|s| s.starts_with("minecraft:glass"))
            .count();
        let total_blocks = tile.build.cells.len();
        let ((x0, y0, z0), (x1, y1, z1)) = tile.build.bounds();
        println!(
            "Clz32(gated={gated}): blocks={total_blocks}, glass={glass_count} ({:.2}%), dims={}x{}x{}, 0 DRC violations",
            (glass_count as f64) * 100.0 / (total_blocks as f64),
            x1 - x0 + 1,
            y1 - y0 + 1,
            z1 - z0 + 1
        );

        // Structural HDL logical simulator verification.
        let mut sim = hw.simulator().expect("Clz32 logical simulator");
        let mut vectors: Vec<u32> = vec![0, 1, 0x8000_0000, 0xFFFF_FFFF, 0x0000_FFFF, 0x0001_0000];
        for k in 0..32 {
            vectors.push(1u32 << k);
            vectors.push((1u32 << k) | ((1u32 << k).wrapping_sub(1)));
        }
        for a in vectors {
            sim.drive("a", u64::from(a)).unwrap();
            if gated {
                for en in [false, true] {
                    sim.drive("en", u64::from(en)).unwrap();
                    assert_eq!(
                        sim.read("clz").unwrap(),
                        expected_clz(a, en),
                        "logical mismatch gated a={a:#010x} en={en}"
                    );
                }
            } else {
                assert_eq!(
                    sim.read("clz").unwrap(),
                    expected_clz(a, true),
                    "logical mismatch a={a:#010x}"
                );
            }
        }
    }
}

#[cfg(feature = "mc-tick")]
mod physical {
    use super::expected_clz;
    use nucleation_hdl::{
        verify::{simulate, Sim},
        Clz32, Tile,
    };

    fn drive_bus(sim: &mut Sim, tile: &Tile, name: &str, value: u64) {
        for (bit, &(x, y, z)) in tile.inputs[name].iter().enumerate() {
            let want = ((value >> bit) & 1) != 0;
            if sim.powered(x, y, z).unwrap() != want {
                sim.use_block(x, y, z);
            }
        }
    }

    fn read_bus_strict(sim: &Sim, tile: &Tile, name: &str) -> u64 {
        let mut got = 0u64;
        for (i, &(x, y, z)) in tile.outputs[name].iter().enumerate() {
            let ss = sim.power(x, y, z);
            assert!(
                matches!(ss, 0 | 14 | 15),
                "port {name}[{i}] at ({x},{y},{z}) had non-digital ss={ss}"
            );
            got |= u64::from(ss > 0) << i;
        }
        got
    }

    fn measure_settle_gt(sim: &mut Sim, cap_gt: u64) -> u64 {
        let mut t = 0u64;
        while !sim.sim.is_quiescent() {
            assert!(t < cap_gt, "Clz32 failed to settle within {cap_gt} gt");
            sim.run_gt(1);
            t += 1;
        }
        t
    }

    #[test]
    fn clz32_ungated_physical_exhaustive_powers_and_random() {
        let tile = Clz32::new().build().unwrap().tile().unwrap();
        let mut sim = simulate(&tile.build, 1000).unwrap();
        sim.sim.discard_recording();

        let mut cases: Vec<u32> = vec![0];
        // Every single-bit power of 2 (`1 << k` for k = 0..32 -> 31 - k).
        for k in 0..32 {
            cases.push(1u32 << k);
        }
        // Dense masks with all trailing bits set (`(1 << k) | ((1 << k) - 1)`) verifying MSB priority.
        for k in 0..32 {
            let lead = 1u32 << k;
            cases.push(lead | (lead - 1));
        }
        // Alternating and pseudo-random patterns with arbitrary trailing bits.
        cases.extend_from_slice(&[
            0,
            0xFFFF_FFFF,
            0x8000_0001,
            0x4000_0001,
            0x0000_0001,
            0x0000_0000,
            0x0001_FFFF,
            0x0000_8001,
            0x0000_0081,
            0x0F0F_F0F0,
            0x0000_0F01,
            0x0000_0010,
            0x0000_0008,
            0x0000_0004,
            0x0000_0002,
            0x0000_0001,
            0x0000_0000,
        ]);
        let mut rng: u64 = 0xD1B5_4A32_D192_ED03;
        for _ in 0..48 {
            rng ^= rng << 13;
            rng ^= rng >> 7;
            rng ^= rng << 17;
            // Bias shifts across all 0..32 bit widths so every nibble is hit densely.
            let shift = (rng % 32) as u32;
            let val = ((rng >> 16) as u32) >> shift;
            cases.push(val);
        }

        let mut max_gt = 0u64;
        for &a in &cases {
            drive_bus(&mut sim, &tile, "a", u64::from(a));
            let gt = measure_settle_gt(&mut sim, 200);
            max_gt = max_gt.max(gt);
            let got = read_bus_strict(&sim, &tile, "clz");
            let want = expected_clz(a, true);
            assert_eq!(
                got, want,
                "Clz32 mismatch for a={a:#010x}: got {got}, want {want}"
            );
        }

        let ((x0, y0, z0), (x1, y1, z1)) = tile.build.bounds();
        println!(
            "Clz32(ungated): {} vectors PASSED | blocks={} | dims={}x{}x{} | worst_settle={max_gt} gt",
            cases.len(),
            tile.build.cells.len(),
            x1 - x0 + 1,
            y1 - y0 + 1,
            z1 - z0 + 1,
        );
        assert!(
            max_gt <= 36,
            "Clz32(ungated) worst-case settle {max_gt} gt exceeded 36 gt target"
        );
    }

    #[test]
    fn clz32_gated_physical_enable_and_priority() {
        let tile = Clz32::new().with_enable().build().unwrap().tile().unwrap();
        let mut sim = simulate(&tile.build, 1000).unwrap();
        sim.sim.discard_recording();

        let mut max_gt = 0u64;
        // Verify en=0 forces clz=0 even when a=0 (which would otherwise output 32!) or any non-zero pattern.
        let sample: &[u32] = &[
            0,
            1,
            1 << 7,
            1 << 15,
            1 << 23,
            1 << 31,
            0x0000_00FF,
            0x00FF_FFFF,
            0x7FFF_FFFF,
            0xFFFF_FFFF,
            0x0012_3456,
        ];
        for &a in sample {
            for en in [false, true, false] {
                drive_bus(&mut sim, &tile, "a", u64::from(a));
                drive_bus(&mut sim, &tile, "en", u64::from(en));
                let gt = measure_settle_gt(&mut sim, 200);
                max_gt = max_gt.max(gt);
                let got = read_bus_strict(&sim, &tile, "clz");
                let want = expected_clz(a, en);
                assert_eq!(
                    got, want,
                    "Clz32(gated) mismatch for a={a:#010x} en={en}: got {got}, want {want}"
                );
            }
        }
        // Full 32-bit power-of-2 sweep with en=1.
        drive_bus(&mut sim, &tile, "en", 1);
        for k in 0..32u32 {
            let a = 1u32 << k;
            drive_bus(&mut sim, &tile, "a", u64::from(a));
            let gt = measure_settle_gt(&mut sim, 200);
            max_gt = max_gt.max(gt);
            let got = read_bus_strict(&sim, &tile, "clz");
            assert_eq!(
                got,
                u64::from(31u32 - k),
                "Clz32(gated) power-of-2 mismatch for k={k} a={a:#010x}"
            );
        }

        let ((x0, y0, z0), (x1, y1, z1)) = tile.build.bounds();
        println!(
            "Clz32(gated): PASSED | blocks={} | dims={}x{}x{} | worst_settle={max_gt} gt",
            tile.build.cells.len(),
            x1 - x0 + 1,
            y1 - y0 + 1,
            z1 - z0 + 1,
        );
        assert!(
            max_gt <= 38,
            "Clz32(gated) worst-case settle {max_gt} gt exceeded 38 gt target"
        );
    }
}
