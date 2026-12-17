//! Physical `mc-tick` verification, zero-crosstalk DRC, and tick-latency benchmark
//! for [`CarryCancelAdder`] vs ripple/paired-stair [`Alu`].
#![warn(missing_docs)]

use nucleation_hdl::{routing::check_crosstalk, CarryCancelAdder};

#[test]
fn cca_geometry_ports_drc_and_logic() {
    for width in [1usize, 6, 7, 8, 12, 16, 24, 32] {
        let hw = CarryCancelAdder::new(width)
            .build()
            .expect("build CarryCancelAdder");
        let tile = hw.tile().expect("generate CarryCancelAdder tile");

        assert_eq!(tile.inputs["a"].len(), width);
        assert_eq!(tile.inputs["b"].len(), width);
        assert_eq!(tile.inputs["cin"].len(), 1);
        assert_eq!(tile.outputs["y"].len(), width);
        assert_eq!(tile.outputs["cout"].len(), 1);

        // Verify exact 2-block vertical pitch (`y = 2 * bit`).
        for bit in 0..width {
            let want_y = 2 * bit as i32;
            assert_eq!(tile.inputs["a"][bit].1, want_y, "a[{bit}] y");
            assert_eq!(tile.inputs["b"][bit].1, want_y, "b[{bit}] y");
            assert_eq!(tile.outputs["y"][bit].1, want_y, "y[{bit}] y");
        }

        // Exhaustive 3D crosstalk DRC check: must have 0 violations.
        let issues = check_crosstalk(&tile);
        for issue in issues.iter().take(15) {
            eprintln!("  CCA({width}) DRC VIOLATION: {}", issue.message);
        }
        assert!(
            issues.is_empty(),
            "CarryCancelAdder({width}) failed crosstalk DRC with {} violations",
            issues.len()
        );

        // Structural logical HDL simulation check.
        let mut sim = hw.simulator().expect("CCA logical simulator");
        let mask = if width == 64 {
            u64::MAX
        } else {
            (1u64 << width) - 1
        };
        for &(a, b, cin) in &[
            (0u64, 0u64, 0u64),
            (0, 0, 1),
            (mask, 0, 1),
            (mask, 1, 0),
            (mask, mask, 1),
            (0x5555_5555 & mask, 0xAAAA_AAAA & mask, 0),
            (0x5555_5555 & mask, 0xAAAA_AAAA & mask, 1),
        ] {
            sim.drive("a", a).unwrap();
            sim.drive("b", b).unwrap();
            sim.drive("cin", cin).unwrap();
            let sum = a.wrapping_add(b).wrapping_add(cin);
            let want_y = sum & mask;
            let want_c = (sum >> width) & 1;
            assert_eq!(sim.read("y").unwrap(), want_y);
            assert_eq!(sim.read("cout").unwrap(), want_c);
        }
    }

    // Verify ALU mode DRC & ports across 8, 16, 32, and 33 bits (RV32I SLTU).
    for width in [8usize, 16, 32, 33] {
        let hw = CarryCancelAdder::alu(width)
            .build()
            .expect("build CarryCancelAdder::alu");
        let tile = hw.tile().expect("generate CarryCancelAdder::alu tile");
        assert_eq!(tile.inputs["a"].len(), width);
        assert_eq!(tile.inputs["b"].len(), width);
        assert_eq!(tile.inputs["sub"].len(), 1);
        assert_eq!(tile.inputs["logic"].len(), 1);
        assert_eq!(tile.inputs["copy"].len(), 1);
        assert_eq!(tile.outputs["y"].len(), width);

        let issues = check_crosstalk(&tile);
        for issue in issues.iter().take(15) {
            eprintln!("  CCA-ALU({width}) DRC VIOLATION: {}", issue.message);
        }
        assert!(
            issues.is_empty(),
            "CarryCancelAdder::alu({width}) failed crosstalk DRC with {} violations",
            issues.len()
        );
    }
}

#[cfg(feature = "mc-tick")]
mod physical {
    use nucleation_hdl::{
        verify::{simulate, Sim},
        Alu, CarryCancelAdder, Tile,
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

    /// Measure exact game ticks from toggling inputs to network quiescence AND exact output match.
    fn measure_settle_gt(sim: &mut Sim, cap_gt: u64) -> u64 {
        let mut t = 0u64;
        while !sim.sim.is_quiescent() {
            assert!(t < cap_gt, "circuit failed to settle within {cap_gt} gt");
            sim.run_gt(1);
            t += 1;
        }
        t
    }

    fn check_cca_case(
        sim: &mut Sim,
        tile: &Tile,
        width: usize,
        a: u64,
        b: u64,
        cin: u64,
    ) -> u64 {
        let mask = (1u64 << width) - 1;
        let a = a & mask;
        let b = b & mask;
        let cin = cin & 1;
        drive_bus(sim, tile, "a", a);
        drive_bus(sim, tile, "b", b);
        drive_bus(sim, tile, "cin", cin);
        let gt = measure_settle_gt(sim, 300);

        let full = (a as u128) + (b as u128) + (cin as u128);
        let want_y = (full as u64) & mask;
        let want_cout = ((full >> width) & 1) as u64;

        let got_y = read_bus_strict(sim, tile, "y");
        let got_cout = read_bus_strict(sim, tile, "cout");
        assert_eq!(
            (got_y, got_cout),
            (want_y, want_cout),
            "CCA({width}) mismatch for a={a:#x} b={b:#x} cin={cin}: got (y={got_y:#x}, cout={got_cout}), want (y={want_y:#x}, cout={want_cout})"
        );
        gt
    }

    fn check_alu_case(
        sim: &mut Sim,
        tile: &Tile,
        width: usize,
        ctl: u64,
        a: u64,
        b: u64,
    ) -> u64 {
        let mask = (1u64 << width) - 1;
        let a = a & mask;
        let b = b & mask;
        drive_bus(sim, tile, "copy", (ctl >> 2) & 1);
        drive_bus(sim, tile, "logic", (ctl >> 1) & 1);
        drive_bus(sim, tile, "sub", ctl & 1);
        drive_bus(sim, tile, "a", a);
        drive_bus(sim, tile, "b", b);
        let gt = measure_settle_gt(sim, 400);

        let x = if ctl & 4 != 0 { 0 } else { a };
        let z = if ctl & 1 != 0 { mask ^ b } else { b };
        let want = if ctl & 2 != 0 {
            x ^ z
        } else {
            x.wrapping_add(z).wrapping_add(ctl & 1) & mask
        };
        let got = read_bus_strict(sim, tile, "y");
        assert_eq!(
            got, want,
            "ALU({width}) mismatch for ctl={ctl} a={a:#x} b={b:#x}: got {got:#x}, want {want:#x}"
        );
        gt
    }

    #[test]
    fn cca_8_16_32_physical_correctness_and_edge_cases() {
        let mut rng: u64 = 0x9E37_79B9_7F4A_7C15;
        let mut next_u64 = || -> u64 {
            rng ^= rng << 13;
            rng ^= rng >> 7;
            rng ^= rng << 17;
            rng
        };

        for width in [8usize, 16, 32] {
            let mask = (1u64 << width) - 1;
            let tile = CarryCancelAdder::new(width).build().unwrap().tile().unwrap();
            let mut sim = simulate(&tile.build, 1000).unwrap();
            sim.sim.discard_recording();

            // Exhaustive edge cases + full carry propagation + carry-cancel kill tests + subtraction via cin=1 & !b.
            let mut cases: Vec<(u64, u64, u64)> = vec![
                (0, 0, 0),
                (0, 0, 1),
                (mask, 0, 0),
                (mask, 0, 1),                      // full chain via cin
                (mask, 1, 0),                      // 0xFFFFFFFF + 1
                (1, mask, 0),                      // 1 + 0xFFFFFFFF
                (mask, mask, 0),                   // all generates
                (mask, mask, 1),                   // all generates + cin
                (0x5555_5555 & mask, 0xAAAA_AAAA & mask, 0), // alternating propagate, no carry
                (0x5555_5555 & mask, 0xAAAA_AAAA & mask, 1), // alternating full chain via cin
                (0xAAAA_AAAA & mask, 0x5555_5555 & mask, 1),
                // Subtraction via two's complement: a - b = a + (!b) + 1
                (0x1234_5678 & mask, (!0x0234_5678u64) & mask, 1),
                (5, (!3u64) & mask, 1),
                (3, (!5u64) & mask, 1),
                (0, (!1u64) & mask, 1),
                (0, (!0u64) & mask, 1),
            ];

            // Single-bit kill cancellation sweep across every bit position (proves every bit kills carry cleanly).
            for k in 0..width {
                let kill_at_k = mask & !(1u64 << k);
                cases.push((kill_at_k, 0, 1));
                cases.push((kill_at_k, 1, 0));
                // Generate at bit k, propagate all higher bits.
                let gen_at_k = 1u64 << k;
                let prop_above = mask & !((1u64 << k) - 1);
                cases.push((prop_above, gen_at_k, 0));
            }

            // Pseudo-random regression vectors.
            let rand_count = if width == 32 { 64 } else { 48 };
            for _ in 0..rand_count {
                cases.push((next_u64() & mask, next_u64() & mask, next_u64() & 1));
            }

            let mut max_gt = 0u64;
            for &(a, b, cin) in &cases {
                let gt = check_cca_case(&mut sim, &tile, width, a, b, cin);
                max_gt = max_gt.max(gt);
            }
            println!(
                "CarryCancelAdder({width:2}): {} vectors PASSED | blocks={} | max_settle={max_gt} gt",
                cases.len(),
                tile.build.cells.len()
            );
        }
    }

    #[test]
    fn cca_alu_33_physical_correctness() {
        let tile = CarryCancelAdder::alu(33).build().unwrap().tile().unwrap();
        let mut sim = simulate(&tile.build, 1000).unwrap();
        sim.sim.discard_recording();

        let vectors: &[(u64, u64, u64)] = &[
            (0, 0, 0),
            (0, 0xFFFF_FFFF, 1),
            (0, 0x5555_5555, 0xAAAA_AAAA),
            (0, 0x1234_5678, 0x8765_4321),
            (1, 5, 3),
            (1, 3, 5),
            (1, 0, 0),
            (1, 0, 0xFFFF_FFFF),
            (1, 0x8000_0000, 0x7FFF_FFFF),
            (2, 0xDEAD_BEEF, 0xCAFE_BABE),
            (3, 0xDEAD_BEEF, 0xCAFE_BABE),
            (6, 0xDEAD_BEEF, 0xCAFE_BABE),
            (7, 0xDEAD_BEEF, 0xCAFE_BABE),
        ];
        let mut max_gt = 0u64;
        for &(ctl, a, b) in vectors {
            let gt = check_alu_case(&mut sim, &tile, 33, ctl, a, b);
            max_gt = max_gt.max(gt);
            if ctl == 1 {
                let got = read_bus_strict(&sim, &tile, "y");
                assert_eq!((got >> 32) & 1, u64::from(a < b), "SLTU bit 32");
            }
        }
        println!(
            "CarryCancelAdder::alu(33): {} vectors PASSED | blocks={} | max_settle={max_gt} gt",
            vectors.len(),
            tile.build.cells.len()
        );
    }

    #[test]
    fn benchmark_cca_vs_alu_settle_time() {
        println!("\n=== CarryCancelAdder vs Existing Alu Physical Settle-Time Comparison ===");
        for width in [8usize, 16, 32] {
            let mask = (1u64 << width) - 1;
            let alt_a = 0x5555_5555u64 & mask;
            let alt_b = 0xAAAA_AAAAu64 & mask;

            // 1. Measure CarryCancelAdder(width) worst-case carry propagation (both a+b and cin full-chain).
            let cca_tile = CarryCancelAdder::new(width).build().unwrap().tile().unwrap();
            let mut cca_sim = simulate(&cca_tile.build, 1000).unwrap();
            cca_sim.sim.discard_recording();
            let mut cca_worst = 0u64;
            for &(a, b, cin) in &[
                (mask, 0, 0),
                (mask, 1, 0), // 0 -> full carry wave across all bits!
                (mask, 0, 0), // full carry wave collapse!
                (alt_a, alt_b, 0),
                (alt_a, alt_b, 1), // cin full carry wave!
                (alt_a, alt_b, 0),
            ] {
                cca_worst = cca_worst.max(check_cca_case(&mut cca_sim, &cca_tile, width, a, b, cin));
            }
            // Dedicated cin -> cout full-chain carry-cancel propagation latency (0x55..5 + 0xAA..A, cin 0 -> 1).
            check_cca_case(&mut cca_sim, &cca_tile, width, alt_a, alt_b, 0);
            let cca_cin_chain_gt = check_cca_case(&mut cca_sim, &cca_tile, width, alt_a, alt_b, 1);

            // 2. Measure CarryCancelAdder::alu(width) worst-case ADD & SUB.
            let cca_alu_tile = CarryCancelAdder::alu(width).build().unwrap().tile().unwrap();
            let mut cca_alu_sim = simulate(&cca_alu_tile.build, 1000).unwrap();
            cca_alu_sim.sim.discard_recording();
            let mut cca_alu_add_worst = 0u64;
            for &(ctl, a, b) in &[
                (0, mask, 0),
                (0, mask, 1),
                (0, mask, 0),
                (0, alt_a, alt_b),
                (0, alt_a, alt_b.wrapping_add(1) & mask),
            ] {
                cca_alu_add_worst =
                    cca_alu_add_worst.max(check_alu_case(&mut cca_alu_sim, &cca_alu_tile, width, ctl, a, b));
            }
            let mut cca_alu_sub_worst = 0u64;
            for &(ctl, a, b) in &[
                (1, 0, 0),
                (1, 0, 1),
                (1, 0, 0),
                (0, 0, 0),
                (1, 0, 0),
            ] {
                cca_alu_sub_worst =
                    cca_alu_sub_worst.max(check_alu_case(&mut cca_alu_sim, &cca_alu_tile, width, ctl, a, b));
            }

            // 3. Measure existing Alu(width) worst-case ADD & SUB.
            let alu_tile = Alu::new().word_width(width).build().unwrap().tile().unwrap();
            let mut alu_sim = simulate(&alu_tile.build, 1000).unwrap();
            alu_sim.sim.discard_recording();
            let mut alu_add_worst = 0u64;
            for &(ctl, a, b) in &[
                (0, mask, 0),
                (0, mask, 1),
                (0, mask, 0),
                (0, alt_a, alt_b),
                (0, alt_a, alt_b.wrapping_add(1) & mask),
            ] {
                alu_add_worst =
                    alu_add_worst.max(check_alu_case(&mut alu_sim, &alu_tile, width, ctl, a, b));
            }
            let mut alu_sub_worst = 0u64;
            for &(ctl, a, b) in &[
                (1, 0, 0),
                (1, 0, 1),
                (1, 0, 0),
                (0, 0, 0),
                (1, 0, 0),
            ] {
                alu_sub_worst =
                    alu_sub_worst.max(check_alu_case(&mut alu_sim, &alu_tile, width, ctl, a, b));
            }

            let speedup_add = (alu_add_worst as f64) / (cca_worst as f64);
            let speedup_cin = (alu_sub_worst.max(alu_add_worst) as f64) / (cca_cin_chain_gt as f64);
            let speedup_alu = (alu_sub_worst.max(alu_add_worst) as f64)
                / (cca_alu_sub_worst.max(cca_alu_add_worst) as f64);
            println!(
                "width={width:2}: CCA(worst={cca_worst:2} gt, cin-chain={cca_cin_chain_gt:2} gt, {} blk) | CCA-ALU(add={cca_alu_add_worst:2} gt, sub={cca_alu_sub_worst:2} gt, {} blk) | Alu(add={alu_add_worst:2} gt, sub={alu_sub_worst:2} gt, {} blk) | speedup CCA={speedup_add:.2}x (cin={speedup_cin:.2}x), CCA-ALU={speedup_alu:.2}x",
                cca_tile.build.cells.len(),
                cca_alu_tile.build.cells.len(),
                alu_tile.build.cells.len(),
            );

            assert!(
                cca_worst < alu_add_worst,
                "expected CCA({width}) ({cca_worst} gt) to be faster than Alu({width}) ({alu_add_worst} gt)"
            );
        }
    }
}
