//! Physical `mc-tick` verification, exhaustive crosstalk DRC, and latency benchmark for
//! [`inline_imm::InlineImmGen32`].
#![warn(missing_docs)]

pub use nucleation_hdl::{components, hardware, pla, routing, HdlError};

#[path = "../src/hardware/inline_imm.rs"]
mod inline_imm;

use inline_imm::InlineImmGen32;
use nucleation_hdl::routing::check_crosstalk;

/// Format selector enum matching the 5 RV32I immediate formats plus `None` (all selects 0).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Fmt {
    None,
    I,
    S,
    B,
    U,
    J,
}

impl Fmt {
    fn sels(self) -> [u64; 5] {
        // [sel_i, sel_s, sel_b, sel_u, sel_j]
        match self {
            Fmt::None => [0, 0, 0, 0, 0],
            Fmt::I => [1, 0, 0, 0, 0],
            Fmt::S => [0, 1, 0, 0, 0],
            Fmt::B => [0, 0, 1, 0, 0],
            Fmt::U => [0, 0, 0, 1, 0],
            Fmt::J => [0, 0, 0, 0, 1],
        }
    }

    fn name(self) -> &'static str {
        match self {
            Fmt::None => "NONE",
            Fmt::I => "I",
            Fmt::S => "S",
            Fmt::B => "B",
            Fmt::U => "U",
            Fmt::J => "J",
        }
    }
}

/// Golden RV32I immediate decoder per the RISC-V Unprivileged ISA specification.
fn rv32i_imm(inst: u32, fmt: Fmt) -> u32 {
    let sign = (inst as i32) >> 31; // 0 or -1 (0xFFFF_FFFF)
    match fmt {
        Fmt::None => 0,
        Fmt::I => ((inst as i32) >> 20) as u32,
        Fmt::S => {
            let lo = (inst >> 7) & 0x1F;
            let hi = (inst >> 25) & 0x7F;
            let raw = (hi << 5) | lo;
            if (inst >> 31) != 0 {
                raw | 0xFFFF_F000
            } else {
                raw
            }
        }
        Fmt::B => {
            let b11 = (inst >> 7) & 1;
            let b4_1 = (inst >> 8) & 0xF;
            let b10_5 = (inst >> 25) & 0x3F;
            let b12 = (inst >> 31) & 1;
            let raw = (b12 << 12) | (b11 << 11) | (b10_5 << 5) | (b4_1 << 1);
            if b12 != 0 {
                raw | 0xFFFF_E000
            } else {
                raw
            }
        }
        Fmt::U => inst & 0xFFFF_F000,
        Fmt::J => {
            let b19_12 = (inst >> 12) & 0xFF;
            let b11 = (inst >> 20) & 1;
            let b10_1 = (inst >> 21) & 0x3FF;
            let b20 = (inst >> 31) & 1;
            let raw = (b20 << 20) | (b19_12 << 12) | (b11 << 11) | (b10_1 << 1);
            if b20 != 0 {
                raw | (sign as u32 & 0xFFE0_0000)
            } else {
                raw
            }
        }
    }
}

#[test]
fn inline_imm_geometry_drc_and_logical() {
    let hw = InlineImmGen32::new()
        .build()
        .expect("build InlineImmGen32 hardware");
    let tile = hw.tile().expect("generate InlineImmGen32 tile");

    // Verify `tile()` convenience path also succeeds with identical block count.
    let direct = InlineImmGen32::new()
        .tile()
        .expect("direct InlineImmGen32 tile");
    assert_eq!(tile.build.cells.len(), direct.build.cells.len());

    let blocks = tile.build.cells.len();
    let ((x0, y0, z0), (x1, y1, z1)) = tile.build.bounds();
    let (dx, dy, dz) = (x1 - x0 + 1, y1 - y0 + 1, z1 - z0 + 1);
    let vol = i64::from(dx) * i64::from(dy) * i64::from(dz);
    println!(
        "InlineImmGen32 geometry: blocks={blocks}, bounds=({x0}..={x1}, {y0}..={y1}, {z0}..={z1}), dims={dx}x{dy}x{dz}, vol={vol}"
    );

    // 1. Verify exact port counts and 2-block vertical pitch.
    assert_eq!(tile.inputs["inst"].len(), 32);
    assert_eq!(tile.outputs["imm"].len(), 32);
    for sel in ["sel_i", "sel_s", "sel_b", "sel_u", "sel_j"] {
        assert_eq!(tile.inputs[sel].len(), 1, "{sel} must be 1 bit");
        assert_eq!(tile.inputs[sel][0].0, 0, "{sel} x must be 0");
        assert_eq!(tile.inputs[sel][0].1, -2, "{sel} y must be -2");
    }
    let z_in = tile.inputs["inst"][0].2;
    let x_out = tile.outputs["imm"][0].0;
    let z_out = tile.outputs["imm"][0].2;
    for bit in 0..32 {
        let want_y = 2 * bit as i32;
        assert_eq!(tile.inputs["inst"][bit], (0, want_y, z_in));
        assert_eq!(tile.outputs["imm"][bit], (x_out, want_y, z_out));
    }

    // 2. Exhaustive 3D physical crosstalk DRC via `nucleation_hdl::routing::check_crosstalk`.
    let issues = check_crosstalk(&tile);
    println!("InlineImmGen32 crosstalk DRC: {} violations", issues.len());
    if !issues.is_empty() {
        for issue in issues.iter().take(25) {
            eprintln!("  DRC VIOLATION ({:?}): {}", issue.kind, issue.message);
        }
        panic!(
            "InlineImmGen32 failed check_crosstalk with {} violations",
            issues.len()
        );
    }

    // 3. Exhaustive logical `Component` verification across all formats & walking-1 bits.
    let mut sim = hw.simulator().expect("logical simulator");
    let all_fmts = [Fmt::None, Fmt::I, Fmt::S, Fmt::B, Fmt::U, Fmt::J];
    let mut test_insts = vec![
        0x0000_0000u32,
        0xFFFF_FFFF,
        0x8000_0000,
        0x7FFF_FFFF,
        0xAAAA_AAAA,
        0x5555_5555,
        0x1234_5678,
        0x9ABC_DEF1,
    ];
    for bit in 0..32 {
        test_insts.push(1u32 << bit);
    }
    for &fmt in &all_fmts {
        let [si, ss, sb, su, sj] = fmt.sels();
        sim.drive("sel_i", si).unwrap();
        sim.drive("sel_s", ss).unwrap();
        sim.drive("sel_b", sb).unwrap();
        sim.drive("sel_u", su).unwrap();
        sim.drive("sel_j", sj).unwrap();
        for &inst in &test_insts {
            sim.drive("inst", u64::from(inst)).unwrap();
            let got = sim.read("imm").unwrap() as u32;
            let want = rv32i_imm(inst, fmt);
            assert_eq!(
                got,
                want,
                "logical mismatch fmt={} inst={inst:#010x}: got={got:#010x} want={want:#010x}",
                fmt.name()
            );
        }
    }
}

#[cfg(feature = "mc-tick")]
#[test]
fn inline_imm_physical_mc_tick() {
    use nucleation_hdl::verify::{simulate, Sim};
    use std::time::Instant;

    let t0 = Instant::now();
    let tile = InlineImmGen32::new()
        .build()
        .expect("build InlineImmGen32")
        .tile()
        .expect("generate InlineImmGen32 tile");
    let gen_ms = t0.elapsed().as_secs_f64() * 1000.0;

    let blocks = tile.build.cells.len();
    let ((x0, y0, z0), (x1, y1, z1)) = tile.build.bounds();
    let (dx, dy, dz) = (x1 - x0 + 1, y1 - y0 + 1, z1 - z0 + 1);
    let vol = i64::from(dx) * i64::from(dy) * i64::from(dz);
    println!(
        "InlineImmGen32 built in {gen_ms:.1} ms: blocks={blocks}, bbox=({x0}..={x1}, {y0}..={y1}, {z0}..={z1}), dims={dx}x{dy}x{dz}, vol={vol}"
    );

    let issues = check_crosstalk(&tile);
    assert!(
        issues.is_empty(),
        "crosstalk DRC must have 0 violations, got {}",
        issues.len()
    );

    let t_sim = Instant::now();
    let mut sim = simulate(&tile.build, 400).expect("initial mc-tick simulate");
    sim.sim.discard_recording();
    println!(
        "mc-tick world initialized in {:.2}s",
        t_sim.elapsed().as_secs_f64()
    );

    let drive = |sim: &mut Sim, name: &str, value: u64| {
        for (bit, &(x, y, z)) in tile.inputs[name].iter().enumerate() {
            if sim.powered(x, y, z).unwrap() != ((value >> bit) & 1 != 0) {
                sim.use_block(x, y, z);
            }
        }
    };

    let read_imm = |sim: &Sim| -> u32 {
        let mut got = 0u32;
        for (bit, &(x, y, z)) in tile.outputs["imm"].iter().enumerate() {
            let ss = sim.power(x, y, z);
            assert!(
                matches!(ss, 0 | 15),
                "output imm[{bit}] at ({x},{y},{z}) had non-digital power {ss}"
            );
            got |= u32::from(ss > 0) << bit;
        }
        got
    };

    // Build comprehensive physical test vector suite:
    // 1. All 5 formats + NONE on corner / positive / negative / real RV32I instructions.
    let mut vectors: Vec<(String, Fmt, u32)> = vec![
        ("NONE all-ones (gated 0)".into(), Fmt::None, 0xFFFF_FFFF),
        // Real RV32I I-type instructions
        ("I: ADDI x1,x0,+1 (0x00100093)".into(), Fmt::I, 0x0010_0093),
        ("I: ADDI x1,x0,-1 (0xFFF00093)".into(), Fmt::I, 0xFFF0_0093),
        ("I: ADDI x2,x1,+2047 (0x7FF08113)".into(), Fmt::I, 0x7FF0_8113),
        ("I: ADDI x2,x1,-2048 (0x80008113)".into(), Fmt::I, 0x8000_8113),
        ("I: LW x5,-16(sp) (0xFF012283)".into(), Fmt::I, 0xFF01_2283),
        ("I: alt 0xAAAA_AAAA".into(), Fmt::I, 0xAAAA_AAAA),
        ("I: alt 0x5555_5555".into(), Fmt::I, 0x5555_5555),
        // Real RV32I S-type instructions
        ("S: SW x1,+4(x2) (0x00112223)".into(), Fmt::S, 0x0011_2223),
        ("S: SW x1,-4(x2) (0xFE112E23)".into(), Fmt::S, 0xFE11_2E23),
        ("S: SW x3,+2047(x0) (0x7E302FA3)".into(), Fmt::S, 0x7E30_2FA3),
        ("S: SW x3,-2048(x0) (0x80302023)".into(), Fmt::S, 0x8030_2023),
        ("S: alt 0xAAAA_AAAA".into(), Fmt::S, 0xAAAA_AAAA),
        ("S: alt 0x5555_5555".into(), Fmt::S, 0x5555_5555),
        // Real RV32I B-type instructions
        ("B: BEQ x1,x2,+8 (0x00208463)".into(), Fmt::B, 0x0020_8463),
        ("B: BNE x1,x2,-4 (0xFE209EE3)".into(), Fmt::B, 0xFE20_9EE3),
        ("B: BLT +4094 (0x7E004FE3)".into(), Fmt::B, 0x7E00_4FE3),
        ("B: BGE -4096 (0x80005063)".into(), Fmt::B, 0x8000_5063),
        ("B: bit11=inst[7] only (0x00000080)".into(), Fmt::B, 0x0000_0080),
        ("B: alt 0xAAAA_AAAA".into(), Fmt::B, 0xAAAA_AAAA),
        ("B: alt 0x5555_5555".into(), Fmt::B, 0x5555_5555),
        // Real RV32I U-type instructions
        ("U: LUI x1,0x12345 (0x123450B7)".into(), Fmt::U, 0x1234_50B7),
        ("U: AUIPC x2,0x80000 (0x80000117)".into(), Fmt::U, 0x8000_0117),
        ("U: LUI all-ones (0xFFFFF037)".into(), Fmt::U, 0xFFFF_F037),
        ("U: alt 0xAAAA_AAAA".into(), Fmt::U, 0xAAAA_AAAA),
        ("U: alt 0x5555_5555".into(), Fmt::U, 0x5555_5555),
        // Real RV32I J-type instructions
        ("J: JAL x1,+16 (0x010000EF)".into(), Fmt::J, 0x0100_00EF),
        ("J: JAL x0,-4 (0xFFDFF06F)".into(), Fmt::J, 0xFFDF_F06F),
        ("J: JAL max pos (0x7FFFF06F)".into(), Fmt::J, 0x7FFF_F06F),
        ("J: JAL min neg (0x8000006F)".into(), Fmt::J, 0x8000_006F),
        ("J: bit11=inst[20] only (0x00100000)".into(), Fmt::J, 0x0010_0000),
        ("J: alt 0xAAAA_AAAA".into(), Fmt::J, 0xAAAA_AAAA),
        ("J: alt 0x5555_5555".into(), Fmt::J, 0x5555_5555),
        // Return to NONE mid-run to verify clean turn-off
        ("NONE mid-run (gated 0)".into(), Fmt::None, 0xDEAD_BEEF),
    ];

    // 2. Single-bit walking-1 sweep across ALL 32 instruction bits (`bit = 0..32`).
    //    Choose the primary format(s) sensitive to each bit so every single wire in the
    //    tile is individually stimulated!
    for bit in 0..32 {
        let word = 1u32 << bit;
        let fmt = match bit {
            0..=6 => Fmt::I,   // opcode bits must never leak into imm
            7..=11 => Fmt::S,  // tests inst[7..=11] -> imm[0..=4] (-14 Y drop)
            12..=19 => Fmt::J, // tests inst[12..=19] -> imm[12..=19] (direct)
            20..=30 => Fmt::I, // tests inst[20..=30] -> imm[0..=10] (-40 Y drop)
            31 => Fmt::B,      // tests inst[31] sign extension across imm[31:12]
            _ => unreachable!(),
        };
        vectors.push((format!("walk1 bit={bit:2} ({})", fmt.name()), fmt, word));
    }
    // Also walk inst[20..=30] under U-type to verify direct upper passthrough for every upper bit,
    // and inst[7..=11] under B-type to verify inst[7]->imm[11] and inst[8..=11]->imm[1..=4].
    for bit in 20..=31 {
        vectors.push((format!("walk1 bit={bit:2} (U)"), Fmt::U, 1u32 << bit));
    }
    for bit in [7usize, 8, 11, 20, 31] {
        let fmt = if bit == 20 { Fmt::J } else { Fmt::B };
        vectors.push((
            format!("walk1 special bit={bit:2} ({})", fmt.name()),
            fmt,
            1u32 << bit,
        ));
    }

    let mut worst_gt = 0u64;
    let mut worst_label = String::new();
    for (label, fmt, inst) in &vectors {
        let [si, ss, sb, su, sj] = fmt.sels();
        drive(&mut sim, "sel_i", si);
        drive(&mut sim, "sel_s", ss);
        drive(&mut sim, "sel_b", sb);
        drive(&mut sim, "sel_u", su);
        drive(&mut sim, "sel_j", sj);
        drive(&mut sim, "inst", u64::from(*inst));

        let before = sim.sim.tick_count();
        assert!(
            sim.settle(200),
            "InlineImmGen32 failed to settle within 200 gt on {label} (inst={inst:#010x})"
        );
        let elapsed = sim.sim.tick_count() - before;
        let got = read_imm(&sim);
        let want = rv32i_imm(*inst, *fmt);
        println!(
            "  {label:38} fmt={:4} inst={inst:#010x} => got={got:#010x} want={want:#010x} ({elapsed:2} gt)",
            fmt.name()
        );
        assert_eq!(
            got,
            want,
            "MISMATCH on {label} (fmt={}, inst={inst:#010x}): got={got:#010x} want={want:#010x}",
            fmt.name()
        );
        if elapsed > worst_gt {
            worst_gt = elapsed;
            worst_label = label.clone();
        }
    }

    println!(
        "PASS: {} vectors verified in mc-tick! blocks={blocks}, dims={dx}x{dy}x{dz}, vol={vol}, worst_settle={worst_gt} gt ({worst_label})",
        vectors.len()
    );
    assert!(
        worst_gt <= 40,
        "worst settling time {worst_gt} gt ({worst_label}) exceeded 40 gt budget"
    );
}
