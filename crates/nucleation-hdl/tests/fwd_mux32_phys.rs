//! Physical `mc-tick` verification and crosstalk DRC for `FwdMux32` and `RegEq5`.
#![warn(missing_docs)]

pub use nucleation_hdl::{components, hardware, pla, routing, HdlError};

#[path = "../src/hardware/fwd_mux32.rs"]
mod fwd_mux32;

use fwd_mux32::{FwdMux, FwdMux32, RegEq5};
use nucleation_hdl::routing::check_crosstalk;

#[test]
fn fwd_mux32_geometry_ports_drc_and_logic() {
    // Also verify parametric widths compile and pass crosstalk DRC.
    for w in [1usize, 8, 16, 32, 64] {
        let tile = FwdMux::new(w)
            .build()
            .expect("build parametric FwdMux")
            .tile()
            .expect("generate parametric FwdMux tile");
        let issues = check_crosstalk(&tile);
        assert!(
            issues.is_empty(),
            "FwdMux({w}) had {} crosstalk DRC violations: {:?}",
            issues.len(),
            issues.iter().take(10).map(|i| &i.message).collect::<Vec<_>>()
        );
    }

    let hw = FwdMux32::new().build().expect("build FwdMux32");
    let tile = hw.tile().expect("generate FwdMux32 tile");

    let blocks = tile.build.cells.len();
    let ((x0, y0, z0), (x1, y1, z1)) = tile.build.bounds();
    let (dx, dy, dz) = (x1 - x0 + 1, y1 - y0 + 1, z1 - z0 + 1);
    let vol = i64::from(dx) * i64::from(dy) * i64::from(dz);
    println!(
        "FwdMux32 geometry: blocks={blocks}, bounds=({x0}..={x1}, {y0}..={y1}, {z0}..={z1}), dims={dx}x{dy}x{dz}, vol={vol}"
    );

    // 1. Exact port widths and 2-block Y pitch on all 32-bit buses.
    assert_eq!(tile.inputs["reg_val"].len(), 32);
    assert_eq!(tile.inputs["ex_fwd"].len(), 32);
    assert_eq!(tile.inputs["mem_fwd"].len(), 32);
    assert_eq!(tile.inputs["sel_ex"].len(), 1);
    assert_eq!(tile.inputs["sel_mem"].len(), 1);
    assert_eq!(tile.outputs["y"].len(), 32);
    assert_eq!(tile.inputs["sel_ex"][0].1, 0, "sel_ex[0] must be at y = 0");
    assert_eq!(
        tile.inputs["sel_mem"][0].1, 0,
        "sel_mem[0] must be at y = 0"
    );
    for bit in 0..32 {
        let want_y = 2 * bit as i32;
        assert_eq!(tile.inputs["reg_val"][bit].1, want_y, "reg_val[{bit}] y");
        assert_eq!(tile.inputs["ex_fwd"][bit].1, want_y, "ex_fwd[{bit}] y");
        assert_eq!(tile.inputs["mem_fwd"][bit].1, want_y, "mem_fwd[{bit}] y");
        assert_eq!(tile.outputs["y"][bit].1, want_y, "y[{bit}] y");
    }

    // 2. Exhaustive 3D crosstalk DRC check.
    let issues = check_crosstalk(&tile);
    println!("FwdMux32 DRC: {} violations", issues.len());
    for issue in issues.iter().take(15) {
        eprintln!("  DRC VIOLATION: {}", issue.message);
    }
    assert!(
        issues.is_empty(),
        "FwdMux32 failed crosstalk DRC with {} violations",
        issues.len()
    );

    // 3. Structural logical Component simulation check.
    let mut sim = hw.simulator().expect("FwdMux32 logical simulator");
    let patterns = [
        (0x0000_0000u32, 0xFFFF_FFFFu32, 0xAAAA_5555u32),
        (0x1234_5678, 0x9ABC_DEF0, 0xCAFE_BABE),
        (0x5555_5555, 0xAAAA_AAAA, 0x0F0F_F0F0),
        (0x8000_0001, 0x7FFF_FFFE, 0xDEAD_BEEF),
    ];
    for (reg, ex, mem) in patterns {
        for (sel_ex, sel_mem) in [(0u64, 0u64), (0, 1), (1, 0), (1, 1)] {
            sim.drive("reg_val", u64::from(reg)).unwrap();
            sim.drive("ex_fwd", u64::from(ex)).unwrap();
            sim.drive("mem_fwd", u64::from(mem)).unwrap();
            sim.drive("sel_ex", sel_ex).unwrap();
            sim.drive("sel_mem", sel_mem).unwrap();
            let want = if sel_ex != 0 {
                ex
            } else if sel_mem != 0 {
                mem
            } else {
                reg
            };
            assert_eq!(
                sim.read("y").unwrap(),
                u64::from(want),
                "logical FwdMux32 sel_ex={sel_ex} sel_mem={sel_mem}"
            );
        }
    }
}

#[test]
fn reg_eq5_geometry_ports_drc_and_logic() {
    let hw = RegEq5::new().build().expect("build RegEq5");
    let tile = hw.tile().expect("generate RegEq5 tile");

    let blocks = tile.build.cells.len();
    let ((x0, y0, z0), (x1, y1, z1)) = tile.build.bounds();
    let (dx, dy, dz) = (x1 - x0 + 1, y1 - y0 + 1, z1 - z0 + 1);
    let vol = i64::from(dx) * i64::from(dy) * i64::from(dz);
    println!(
        "RegEq5 geometry: blocks={blocks}, bounds=({x0}..={x1}, {y0}..={y1}, {z0}..={z1}), dims={dx}x{dy}x{dz}, vol={vol}"
    );

    // 1. Exact port widths and horizontal 4-block Z pitch at y = 0.
    assert_eq!(tile.inputs["rs"].len(), 5);
    assert_eq!(tile.inputs["rd"].len(), 5);
    assert_eq!(tile.inputs["we"].len(), 1);
    assert_eq!(tile.outputs["hit"].len(), 1);
    assert_eq!(tile.inputs["we"][0].1, 0);
    assert_eq!(tile.outputs["hit"][0].1, 0);
    for bit in 0..5 {
        assert_eq!(tile.inputs["rs"][bit].1, 0, "rs[{bit}] y");
        assert_eq!(tile.inputs["rd"][bit].1, 0, "rd[{bit}] y");
        assert_eq!(tile.inputs["rs"][bit].2, 4 * bit as i32, "rs[{bit}] z");
        assert_eq!(
            tile.inputs["rd"][bit].2,
            4 * bit as i32 + 2,
            "rd[{bit}] z"
        );
    }

    // 2. Exhaustive 3D crosstalk DRC check.
    let issues = check_crosstalk(&tile);
    println!("RegEq5 DRC: {} violations", issues.len());
    for issue in issues.iter().take(15) {
        eprintln!("  DRC VIOLATION: {}", issue.message);
    }
    assert!(
        issues.is_empty(),
        "RegEq5 failed crosstalk DRC with {} violations",
        issues.len()
    );

    // 3. Exhaustive logical Component verification (all 2 * 32 * 32 = 2048 states).
    let mut sim = hw.simulator().expect("RegEq5 logical simulator");
    for we in 0..=1u64 {
        sim.drive("we", we).unwrap();
        for rd in 0..32u64 {
            sim.drive("rd", rd).unwrap();
            for rs in 0..32u64 {
                sim.drive("rs", rs).unwrap();
                let want = u64::from(we != 0 && rd != 0 && rs == rd);
                assert_eq!(
                    sim.read("hit").unwrap(),
                    want,
                    "logical RegEq5 we={we} rd={rd} rs={rs}"
                );
            }
        }
    }
}

#[cfg(feature = "mc-tick")]
#[test]
fn fwd_mux32_physical_mc_tick() {
    use nucleation_hdl::verify::{simulate, Sim};
    use std::time::Instant;

    let t0 = Instant::now();
    let tile = FwdMux32::new()
        .build()
        .expect("build FwdMux32")
        .tile()
        .expect("generate FwdMux32 tile");
    let gen_ms = t0.elapsed().as_secs_f64() * 1000.0;

    let blocks = tile.build.cells.len();
    let ((x0, y0, z0), (x1, y1, z1)) = tile.build.bounds();
    let (dx, dy, dz) = (x1 - x0 + 1, y1 - y0 + 1, z1 - z0 + 1);
    println!(
        "FwdMux32 built in {gen_ms:.1} ms: blocks={blocks}, dims={dx}x{dy}x{dz}"
    );

    let mut sim = simulate(&tile.build, 200).expect("initial simulate FwdMux32");
    sim.sim.discard_recording();

    let drive = |sim: &mut Sim, name: &str, value: u64| {
        for (bit, &(x, y, z)) in tile.inputs[name].iter().enumerate() {
            if sim.powered(x, y, z).unwrap() != ((value >> bit) & 1 != 0) {
                sim.use_block(x, y, z);
            }
        }
    };

    let read_y = |sim: &Sim| -> u32 {
        let mut got = 0u32;
        for (bit, &(x, y, z)) in tile.outputs["y"].iter().enumerate() {
            let ss = sim.power(x, y, z);
            assert!(
                matches!(ss, 0 | 15),
                "FwdMux32 y[{bit}] had non-digital power {ss}"
            );
            got |= u32::from(ss > 0) << bit;
        }
        got
    };

    // Deterministic xorshift32 for reproducible random patterns.
    let mut rng = 0x5EED_CAFEu32;
    let mut next_u32 = || {
        rng ^= rng << 13;
        rng ^= rng >> 17;
        rng ^= rng << 5;
        rng
    };

    // Vectors: (label, sel_ex, sel_mem, reg_val, ex_fwd, mem_fwd)
    let mut vectors: Vec<(String, u64, u64, u32, u32, u32)> = vec![
        ("all-0 / all-1 / alt sel=00 (reg)".into(), 0, 0, 0x0000_0000, 0xFFFF_FFFF, 0xAAAA_5555),
        ("all-0 / all-1 / alt sel=01 (mem)".into(), 0, 1, 0x0000_0000, 0xFFFF_FFFF, 0xAAAA_5555),
        ("all-0 / all-1 / alt sel=10 (ex)".into(), 1, 0, 0x0000_0000, 0xFFFF_FFFF, 0xAAAA_5555),
        ("all-0 / all-1 / alt sel=11 (ex priority)".into(), 1, 1, 0x0000_0000, 0xFFFF_FFFF, 0xAAAA_5555),
        ("all-1 / all-0 / alt sel=00 (reg)".into(), 0, 0, 0xFFFF_FFFF, 0x0000_0000, 0x5555_AAAA),
        ("all-1 / all-0 / alt sel=01 (mem)".into(), 0, 1, 0xFFFF_FFFF, 0x0000_0000, 0x5555_AAAA),
        ("all-1 / all-0 / alt sel=10 (ex)".into(), 1, 0, 0xFFFF_FFFF, 0x0000_0000, 0x5555_AAAA),
        ("all-1 / all-0 / alt sel=11 (ex priority)".into(), 1, 1, 0xFFFF_FFFF, 0x0000_0000, 0x5555_AAAA),
        // Mid-run switching across distinct 32-bit payloads and transitions (11->01, 01->10, 10->00, 00->11)
        ("mid-run 11->01".into(), 0, 1, 0x1111_2222, 0x3333_4444, 0x5555_6666),
        ("mid-run 01->10".into(), 1, 0, 0x1111_2222, 0x3333_4444, 0x5555_6666),
        ("mid-run 10->00".into(), 0, 0, 0x1111_2222, 0x3333_4444, 0x5555_6666),
        ("mid-run 00->11 (ex priority)".into(), 1, 1, 0x1111_2222, 0x3333_4444, 0x5555_6666),
        // Data-only switches while select stays held (tests bit-0..31 independence)
        ("data-only change under sel=11".into(), 1, 1, 0xAAAA_AAAA, 0x8000_0001, 0x5555_5555),
        ("data-only change under sel=01".into(), 0, 1, 0xFFFF_0000, 0x0000_FFFF, 0x0F0F_F0F0),
        ("data-only change under sel=00".into(), 0, 0, 0xDEADBEEF, 0xCAFEBABE, 0x0123_4567),
        // Bit-31 top-of-riser stress tests (0 -> 1 and 1 -> 0 at y = 62)
        ("MSB=1 on ex only, sel=10".into(), 1, 0, 0x0000_0000, 0x8000_0000, 0x0000_0000),
        ("MSB=1 on mem only, sel=01".into(), 0, 1, 0x0000_0000, 0x0000_0000, 0x8000_0000),
        ("MSB=1 on reg only, sel=00".into(), 0, 0, 0x8000_0000, 0x0000_0000, 0x0000_0000),
    ];

    for k in 0..4 {
        let reg = next_u32();
        let ex = next_u32();
        let mem = next_u32();
        for (sel_ex, sel_mem) in [(0u64, 0u64), (0, 1), (1, 0), (1, 1)] {
            vectors.push((
                format!("rand#{k} sel={sel_ex}{sel_mem}"),
                sel_ex,
                sel_mem,
                reg,
                ex,
                mem,
            ));
        }
    }

    // Walking-1 bit-independence sweep across all 32 bits on all 3 lanes.
    for b in 0..32u32 {
        let mask = 1u32 << b;
        let sel_ex = u64::from(b % 3 == 0);
        let sel_mem = u64::from(b % 3 == 1);
        vectors.push((
            format!("walk1 bit={b} sel={sel_ex}{sel_mem}"),
            sel_ex,
            sel_mem,
            if b % 3 == 2 { mask } else { !mask },
            if b % 3 == 0 { mask } else { !mask },
            if b % 3 == 1 { mask } else { !mask },
        ));
    }

    let mut worst_gt = 0u64;
    let mut worst_label = String::new();
    for (label, sel_ex, sel_mem, reg, ex, mem) in &vectors {
        drive(&mut sim, "sel_ex", *sel_ex);
        drive(&mut sim, "sel_mem", *sel_mem);
        drive(&mut sim, "reg_val", u64::from(*reg));
        drive(&mut sim, "ex_fwd", u64::from(*ex));
        drive(&mut sim, "mem_fwd", u64::from(*mem));

        let before = sim.sim.tick_count();
        assert!(
            sim.settle(200),
            "FwdMux32 failed to settle within 200 gt on {label}"
        );
        let elapsed = sim.sim.tick_count() - before;
        let got = read_y(&sim);
        let want = if *sel_ex != 0 {
            *ex
        } else if *sel_mem != 0 {
            *mem
        } else {
            *reg
        };
        assert_eq!(
            got, want,
            "FwdMux32 MISMATCH on {label}: sel=({sel_ex},{sel_mem}) reg={reg:#010x} ex={ex:#010x} mem={mem:#010x} got={got:#010x} want={want:#010x}"
        );
        if elapsed > worst_gt {
            worst_gt = elapsed;
            worst_label = label.clone();
        }
    }

    println!(
        "PASS FwdMux32: {} vectors verified in mc-tick! blocks={blocks}, dims={dx}x{dy}x{dz}, worst_settle={worst_gt} gt ({worst_label})",
        vectors.len()
    );
    assert!(
        worst_gt <= 24,
        "FwdMux32 worst settling time {worst_gt} gt ({worst_label}) exceeded 24 gt budget"
    );
}

#[cfg(feature = "mc-tick")]
#[test]
fn reg_eq5_physical_mc_tick() {
    use nucleation_hdl::verify::{simulate, Sim};
    use std::time::Instant;

    let t0 = Instant::now();
    let tile = RegEq5::new()
        .build()
        .expect("build RegEq5")
        .tile()
        .expect("generate RegEq5 tile");
    let gen_ms = t0.elapsed().as_secs_f64() * 1000.0;

    let blocks = tile.build.cells.len();
    let ((x0, y0, z0), (x1, y1, z1)) = tile.build.bounds();
    let (dx, dy, dz) = (x1 - x0 + 1, y1 - y0 + 1, z1 - z0 + 1);
    println!(
        "RegEq5 built in {gen_ms:.1} ms: blocks={blocks}, dims={dx}x{dy}x{dz}"
    );

    let mut sim = simulate(&tile.build, 200).expect("initial simulate RegEq5");
    sim.sim.discard_recording();

    let drive = |sim: &mut Sim, name: &str, value: u64| {
        for (bit, &(x, y, z)) in tile.inputs[name].iter().enumerate() {
            if sim.powered(x, y, z).unwrap() != ((value >> bit) & 1 != 0) {
                sim.use_block(x, y, z);
            }
        }
    };

    let read_hit = |sim: &Sim| -> u64 {
        let (x, y, z) = tile.outputs["hit"][0];
        let ss = sim.power(x, y, z);
        assert!(
            matches!(ss, 0 | 15),
            "RegEq5 hit had non-digital power {ss}"
        );
        u64::from(ss > 0)
    };

    // Build comprehensive vector suite:
    // 1. rd = 0 cases (always 0 even when rs = 0 and we = 1)
    // 2. we = 0 cases (always 0 even when rs == rd != 0)
    // 3. All 31 non-zero exact matches (rd = 1..=31, rs = rd, we = 1 -> hit = 1)
    // 4. All 31 * 5 = 155 single-bit mismatches (rs = rd ^ (1 << b), we = 1 -> hit = 0)
    let mut vectors: Vec<(String, u64, u64, u64)> = vec![
        ("rd=0 rs=0 we=1 (x0 never forwards)".into(), 1, 0, 0),
        ("rd=0 rs=0 we=0".into(), 0, 0, 0),
        ("rd=0 rs=1 we=1".into(), 1, 0, 1),
        ("rd=0 rs=31 we=1".into(), 1, 0, 31),
        ("we=0 rd=1 rs=1".into(), 0, 1, 1),
        ("we=0 rd=15 rs=15".into(), 0, 15, 15),
        ("we=0 rd=31 rs=31".into(), 0, 31, 31),
    ];

    for rd in 1..=31u64 {
        vectors.push((format!("match rd=rs={rd} we=1"), 1, rd, rd));
        for b in 0..5u64 {
            let rs = rd ^ (1 << b);
            vectors.push((format!("mismatch rd={rd} rs={rs} (bit {b}) we=1"), 1, rd, rs));
        }
    }
    // Re-check we=0 gating mid-run directly after a match.
    vectors.push(("mid-run match rd=rs=21 we=1".into(), 1, 21, 21));
    vectors.push(("mid-run disable we=0 rd=rs=21".into(), 0, 21, 21));
    vectors.push(("mid-run re-enable we=1 rd=rs=21".into(), 1, 21, 21));
    vectors.push(("mid-run x0 rd=rs=0 we=1".into(), 1, 0, 0));

    let mut worst_gt = 0u64;
    let mut worst_label = String::new();
    for (label, we, rd, rs) in &vectors {
        drive(&mut sim, "we", *we);
        drive(&mut sim, "rd", *rd);
        drive(&mut sim, "rs", *rs);

        let before = sim.sim.tick_count();
        assert!(
            sim.settle(200),
            "RegEq5 failed to settle within 200 gt on {label}"
        );
        let elapsed = sim.sim.tick_count() - before;
        let got = read_hit(&sim);
        let want = u64::from(*we != 0 && *rd != 0 && *rs == *rd);
        assert_eq!(
            got, want,
            "RegEq5 MISMATCH on {label}: we={we} rd={rd} rs={rs} got={got} want={want}"
        );
        if elapsed > worst_gt {
            worst_gt = elapsed;
            worst_label = label.clone();
        }
    }

    println!(
        "PASS RegEq5: {} vectors verified in mc-tick! blocks={blocks}, dims={dx}x{dy}x{dz}, worst_settle={worst_gt} gt ({worst_label})",
        vectors.len()
    );
    assert!(
        worst_gt <= 20,
        "RegEq5 worst settling time {worst_gt} gt ({worst_label}) exceeded 20 gt budget"
    );
}
