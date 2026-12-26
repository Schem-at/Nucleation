//! Physical crosstalk DRC and `mc-tick` verification for `routing::patterns`:
//! 1. `BusPitch` (`Packed2` and `ByteSliced { byte_gap: 5 }`)
//! 2. `even_odd_bus_cross` (32-bit perpendicular Y-stacked bus crossing)
//! 3. `top_bottom_control_fanout` (dual-end bottom+top control injection via 2x1 `glow_riser_up`)
//! 4. `target_tap_array` (N-bit parallel `minecraft:target[power=0]` taps at 2-block pitch)

#![warn(missing_docs)]

#[cfg(feature = "mc-tick")]
use nucleation_hdl::routing;
use nucleation_hdl::routing::patterns::{
    even_odd_bus_cross, target_tap_array, top_bottom_control_fanout, BusPitch, DualEndDrive,
    TargetTapKind,
};
use nucleation_hdl::{
    hardware::Point,
    pla::DUST,
    routing::{BoardRouter, Dir, GLASS},
};

fn assert_zero_crosstalk(router: &BoardRouter, tag: &str) {
    let issues = router.check_crosstalk();
    if !issues.is_empty() {
        for iss in issues.iter().take(20) {
            eprintln!("  [{tag}] DRC {:?}: {}", iss.kind, iss.message);
        }
        panic!(
            "{tag}: expected 0 crosstalk DRC issues, found {}",
            issues.len()
        );
    }
}

/// Attach a floor lever feeding `contact` along `feed_dir` (lever sits at `contact - feed_dir`).
fn attach_lever(router: &mut BoardRouter, name: &str, contact: Point, feed_dir: Dir) {
    let (dx, dz) = feed_dir.delta();
    let lever = (contact.0 - dx, contact.1, contact.2 - dz);
    router
        .input(name, lever)
        .unwrap_or_else(|e| panic!("attach_lever {name} at {lever:?}: {e}"));
}

#[test]
fn bus_pitch_deterministic_mapping() {
    // 1. Packed2: 0..31 -> 0, 2, ..., 62
    for bit in 0..32 {
        assert_eq!(BusPitch::Packed2.y_of_bit(bit), 2 * bit as i32);
    }
    assert_eq!(BusPitch::Packed2.byte_stride(), 16);
    assert_eq!(BusPitch::Packed2.span_y(32), 63);
    assert_eq!(BusPitch::Packed2.inter_byte_gap_range(0), None);

    // 2. ByteSliced { byte_gap: 5 }: 4x8-bit slabs at stride 19 (bycl.schem convention)
    let bs = BusPitch::BYCL_BYTE_SLICED;
    assert_eq!(bs, BusPitch::ByteSliced { byte_gap: 5 });
    assert_eq!(bs.byte_stride(), 19);
    assert_eq!(bs.span_y(32), 72);
    assert_eq!(bs.y_of_bit(0), 0);
    assert_eq!(bs.y_of_bit(7), 14);
    assert_eq!(bs.y_of_bit(8), 19);
    assert_eq!(bs.y_of_bit(15), 33);
    assert_eq!(bs.y_of_bit(16), 38);
    assert_eq!(bs.y_of_bit(23), 52);
    assert_eq!(bs.y_of_bit(24), 57);
    assert_eq!(bs.y_of_bit(31), 71);
    assert_eq!(bs.inter_byte_gap_range(0), Some((15, 18)));
    assert_eq!(bs.inter_byte_gap_range(1), Some((34, 37)));
    assert_eq!(bs.inter_byte_gap_range(2), Some((53, 56)));

    // Verify shifted bycl world-Y exact match (+146 -> 146..217)
    let ys = bs.ys(146, 32);
    assert_eq!(ys[0], 146);
    assert_eq!(ys[7], 160);
    assert_eq!(ys[8], 165);
    assert_eq!(ys[15], 179);
    assert_eq!(ys[16], 184);
    assert_eq!(ys[23], 198);
    assert_eq!(ys[24], 203);
    assert_eq!(ys[31], 217);
}

#[test]
fn even_odd_bus_cross_32bit_drc() {
    for (label, pitch) in [
        ("Packed2", BusPitch::Packed2),
        ("ByteSliced(5)", BusPitch::BYCL_BYTE_SLICED),
    ] {
        let mut r = BoardRouter::new();
        let ep = even_odd_bus_cross(&mut r, "ortho", "cross", 20, 0, 20, 32, pitch)
            .expect("build 32-bit even_odd_bus_cross");
        assert!(!r.tile.build.cells.values().any(|b| b.contains("glass")));
        assert_eq!(ep.ortho_in.len(), 32);
        assert_eq!(ep.ortho_out.len(), 32);
        assert_eq!(ep.cross_in.len(), 32);
        assert_eq!(ep.cross_out.len(), 32);
        for bit in 0..32 {
            assert_eq!(ep.ortho_in[bit].1, pitch.y_of_bit(bit));
            assert_eq!(ep.ortho_out[bit].1, pitch.y_of_bit(bit));
            assert_eq!(ep.cross_in[bit].1, pitch.y_of_bit(bit));
            assert_eq!(ep.cross_out[bit].1, pitch.y_of_bit(bit));
            attach_lever(&mut r, "ortho", ep.ortho_in[bit], Dir::South);
            attach_lever(&mut r, "cross", ep.cross_in[bit], Dir::East);
            r.output("ortho_out", ep.ortho_out[bit]);
            r.output("cross_out", ep.cross_out[bit]);
        }
        assert_zero_crosstalk(&r, &format!("even_odd_bus_cross[{label}]"));
        println!(
            "even_odd_bus_cross[{label}]: blocks={}, bounds={:?}, 0 DRC violations",
            r.tile.build.cells.len(),
            r.tile.build.bounds()
        );
    }
}

#[test]
fn top_bottom_control_fanout_32bit_drc() {
    for (label, pitch, drive) in [
        (
            "Packed2_Express",
            BusPitch::Packed2,
            DualEndDrive::SingleBottomWithExpressRiser,
        ),
        (
            "ByteSliced5_Express",
            BusPitch::BYCL_BYTE_SLICED,
            DualEndDrive::SingleBottomWithExpressRiser,
        ),
        (
            "Packed2_Independent",
            BusPitch::Packed2,
            DualEndDrive::IndependentBottomAndTop,
        ),
    ] {
        let mut r = BoardRouter::new();
        let ep = top_bottom_control_fanout(&mut r, "ctrl", 30, 0, 20, 32, pitch, drive)
            .expect("build 32-bit top_bottom_control_fanout");
        assert_eq!(ep.outputs.len(), 32);
        assert!(
            ep.skew_gt <= 4,
            "{label}: theoretical skew {} gt exceeded 4 gt",
            ep.skew_gt
        );
        for bit in 0..32 {
            assert_eq!(ep.outputs[bit].1, pitch.y_of_bit(bit));
            assert_eq!(ep.outputs[bit].0, 30);
            assert_eq!(ep.outputs[bit].2, 24);
        }
        assert_zero_crosstalk(&r, &format!("top_bottom_control_fanout[{label}]"));
        println!(
            "top_bottom_control_fanout[{label}]: blocks={}, delay={}..{} gt (skew={} gt), 0 DRC violations",
            r.tile.build.cells.len(),
            ep.min_delay_gt,
            ep.max_delay_gt,
            ep.skew_gt
        );
    }
}

#[test]
fn target_tap_array_drc() {
    // 1. StackedSideBranch (both repeater and wall-torch inverter) on ByteSliced(5)
    let mut r1 = BoardRouter::new();
    let pitch = BusPitch::BYCL_BYTE_SLICED;
    for bit in 0..16 {
        let y = pitch.y_of_bit(bit);
        let net = format!("trunk_{bit}");
        for x in 10..=16 {
            r1.put((x, y - 1, 10), GLASS).unwrap();
            r1.put((x, y, 10), DUST).unwrap();
            r1.tile.build.labels.insert((x, y, 10), net.clone());
        }
        attach_lever(&mut r1, "in", (10, y, 10), Dir::East);
    }
    let tap_pos = target_tap_array(
        &mut r1,
        "tap_rep",
        12,
        0,
        10,
        16,
        TargetTapKind::StackedSideBranch {
            pitch,
            branch_dir: Dir::South,
            invert: false,
        },
    )
    .expect("stacked repeater target_tap_array");
    let tap_inv = target_tap_array(
        &mut r1,
        "tap_inv",
        14,
        0,
        10,
        16,
        TargetTapKind::StackedSideBranch {
            pitch,
            branch_dir: Dir::North,
            invert: true,
        },
    )
    .expect("stacked inverter target_tap_array");
    assert_eq!(tap_pos.outputs.len(), 16);
    assert_eq!(tap_inv.outputs.len(), 16);
    assert_zero_crosstalk(&r1, "target_tap_array[StackedSideBranch]");

    // 2. HorizontalToVertical (16-bit at 2-block Z-pitch -> 2x1 glow_riser_up)
    let mut r2 = BoardRouter::new();
    let h2v = target_tap_array(
        &mut r2,
        "h2v",
        10,
        0,
        10,
        16,
        TargetTapKind::HorizontalToVertical {
            approach_dir: Dir::East,
            y_hi: 20,
            exit_dir: Dir::East,
        },
    )
    .expect("HorizontalToVertical target_tap_array");
    assert_eq!(h2v.outputs.len(), 16);
    assert_eq!(h2v.risers.len(), 16);
    assert_zero_crosstalk(&r2, "target_tap_array[HorizontalToVertical]");

    // 3. HorizontalUnderTap (16-bit continuing horizontal lanes at 2-block Z-pitch)
    let mut r3 = BoardRouter::new();
    for bit in 0..16 {
        let z = 10 + 2 * bit;
        let net = format!("hbus_{bit}");
        for x in 10..=16 {
            r3.put((x, -1, z), GLASS).unwrap();
            r3.put((x, 0, z), DUST).unwrap();
            r3.tile.build.labels.insert((x, 0, z), net.clone());
        }
        attach_lever(&mut r3, "in", (10, 0, z), Dir::East);
    }
    let under = target_tap_array(
        &mut r3,
        "under",
        13,
        0,
        10,
        16,
        TargetTapKind::HorizontalUnderTap {
            extract_dir: Dir::East,
        },
    )
    .expect("HorizontalUnderTap target_tap_array");
    assert_eq!(under.outputs.len(), 16);
    assert_zero_crosstalk(&r3, "target_tap_array[HorizontalUnderTap]");
}

#[cfg(feature = "mc-tick")]
mod mc_tick_tests {
    use super::*;
    use nucleation_hdl::verify::{simulate, Sim};

    fn drive_bus(sim: &mut Sim, pins: &[Point], val: u64) {
        for (bit, &(x, y, z)) in pins.iter().enumerate() {
            let want = ((val >> bit) & 1) != 0;
            if sim.powered(x, y, z).unwrap() != want {
                sim.use_block(x, y, z);
            }
        }
    }

    fn read_bus_digital(sim: &Sim, pins: &[Point], name: &str) -> u64 {
        let mut out = 0u64;
        for (bit, &(x, y, z)) in pins.iter().enumerate() {
            let ss = sim.power(x, y, z);
            assert!(
                ss == 0 || ss >= 5,
                "{name}[{bit}] weak signal ss={ss} at ({x},{y},{z})"
            );
            out |= u64::from(ss > 0) << bit;
        }
        out
    }

    #[test]
    fn even_odd_bus_cross_32bit_mc_tick() {
        for (label, pitch) in [
            ("Packed2", BusPitch::Packed2),
            ("ByteSliced(5)", BusPitch::BYCL_BYTE_SLICED),
        ] {
            let mut r = BoardRouter::new();
            let ep = even_odd_bus_cross(&mut r, "ortho", "cross", 20, 0, 20, 32, pitch)
                .expect("build 32-bit crossing");
            for bit in 0..32 {
                attach_lever(&mut r, "ortho", ep.ortho_in[bit], Dir::South);
                attach_lever(&mut r, "cross", ep.cross_in[bit], Dir::East);
            }
            assert_zero_crosstalk(&r, &format!("mc_tick_cross[{label}]"));

            let tile = r.into_tile();
            let mut sim = simulate(&tile.build, 100).expect("initial settle");
            sim.sim.discard_recording();

            let ortho_levers = &tile.inputs["ortho"];
            let cross_levers = &tile.inputs["cross"];

            let vectors: &[(u32, u32)] = &[
                (0x0000_0000, 0x0000_0000),
                (0xFFFF_FFFF, 0x0000_0000),
                (0x0000_0000, 0xFFFF_FFFF),
                (0xAAAA_AAAA, 0x5555_5555),
                (0x5555_5555, 0xAAAA_AAAA),
                (0x1234_5678, 0x9ABC_DEF0),
                (0x00FF_00FF, 0xFF00_FF00),
                (0x8000_0001, 0x7FFF_FFFE),
                (0xFFFF_FFFF, 0xFFFF_FFFF),
            ];

            let mut worst_gt = 0u64;
            for &(o_val, c_val) in vectors {
                drive_bus(&mut sim, ortho_levers, u64::from(o_val));
                drive_bus(&mut sim, cross_levers, u64::from(c_val));
                let before = sim.sim.tick_count();
                assert!(
                    sim.settle(120),
                    "crossing failed to settle on ({o_val:#x}, {c_val:#x})"
                );
                let elapsed = sim.sim.tick_count() - before;
                worst_gt = worst_gt.max(elapsed);

                let got_o = read_bus_digital(&sim, &ep.ortho_out, "ortho_out") as u32;
                let got_c = read_bus_digital(&sim, &ep.cross_out, "cross_out") as u32;
                assert_eq!(
                    got_o, o_val,
                    "{label}: ortho mismatch (want {o_val:#010x}, got {got_o:#010x})"
                );
                assert_eq!(
                    got_c, c_val,
                    "{label}: cross mismatch (want {c_val:#010x}, got {got_c:#010x})"
                );
            }
            println!(
                "PASS mc-tick even_odd_bus_cross[{label}]: 9/9 32-bit vectors, blocks={}, worst_settle={} gt",
                tile.build.cells.len(),
                worst_gt
            );
        }
    }

    #[test]
    fn top_bottom_control_fanout_32bit_mc_tick() {
        for (label, pitch, drive) in [
            (
                "Packed2_Express",
                BusPitch::Packed2,
                DualEndDrive::SingleBottomWithExpressRiser,
            ),
            (
                "ByteSliced5_Express",
                BusPitch::BYCL_BYTE_SLICED,
                DualEndDrive::SingleBottomWithExpressRiser,
            ),
            (
                "Packed2_Independent",
                BusPitch::Packed2,
                DualEndDrive::IndependentBottomAndTop,
            ),
        ] {
            let mut r = BoardRouter::new();
            let ep = top_bottom_control_fanout(&mut r, "ctrl", 30, 0, 20, 32, pitch, drive)
                .expect("build dual-end fanout");
            let support = (28, pitch.y_of_bit(8) - 1, 20);
            assert_eq!(
                r.tile.build.cells[&support],
                if pitch == BusPitch::Packed2 {
                    GLASS
                } else {
                    routing::FLOOR
                },
                "only a packed bridge needs transparent headroom"
            );
            let ceiling = pitch.y_of_bit(31) - 1;
            assert_eq!(r.tile.build.cells[&(31, ceiling, 20)], GLASS);
            assert_eq!(r.tile.build.cells[&(31, ceiling, 19)], routing::FLOOR);
            match drive {
                DualEndDrive::SingleBottomWithExpressRiser => {
                    attach_lever(&mut r, "ctrl", ep.unified_entry.unwrap(), Dir::East);
                }
                DualEndDrive::IndependentBottomAndTop => {
                    attach_lever(&mut r, "ctrl", ep.bottom_entry, Dir::East);
                    attach_lever(&mut r, "ctrl", ep.top_entry, Dir::East);
                }
            }
            assert_zero_crosstalk(&r, &format!("mc_tick_fanout[{label}]"));

            let tile = r.into_tile();
            let mut sim = simulate(&tile.build, 150).expect("initial settle");
            sim.sim.discard_recording();
            let ctrl_levers = &tile.inputs["ctrl"];

            // All 32 outputs start cleanly at 0.
            assert_eq!(read_bus_digital(&sim, &ep.outputs, "out_init"), 0);

            // Rising edge 0 -> 1: step tick-by-tick and record exact arrival tick for each bit 0..31!
            let all_on = (1u64 << ctrl_levers.len()) - 1;
            drive_bus(&mut sim, ctrl_levers, all_on);
            let mut rise_tick = vec![None; 32];
            for step in 1..=80u64 {
                sim.sim.step();
                for bit in 0..32 {
                    if rise_tick[bit].is_none() {
                        let (x, y, z) = ep.outputs[bit];
                        if sim.power(x, y, z) == 15 {
                            rise_tick[bit] = Some(step);
                        }
                    }
                }
                if rise_tick.iter().all(Option::is_some) {
                    break;
                }
            }
            assert!(sim.settle(80));
            assert_eq!(read_bus_digital(&sim, &ep.outputs, "out_hi"), 0xFFFF_FFFF);

            let rise_gt: Vec<u64> = rise_tick
                .into_iter()
                .enumerate()
                .map(|(b, t)| t.unwrap_or_else(|| panic!("{label}: bit {b} never rose to 15")))
                .collect();
            let min_rise = *rise_gt.iter().min().unwrap();
            let max_rise = *rise_gt.iter().max().unwrap();
            let rise_skew = max_rise - min_rise;

            // Falling edge 1 -> 0: verify all 32 outputs return cleanly to 0 and check falling skew!
            drive_bus(&mut sim, ctrl_levers, 0);
            let mut fall_tick = vec![None; 32];
            for step in 1..=80u64 {
                sim.sim.step();
                for bit in 0..32 {
                    if fall_tick[bit].is_none() {
                        let (x, y, z) = ep.outputs[bit];
                        if sim.power(x, y, z) == 0 {
                            fall_tick[bit] = Some(step);
                        }
                    }
                }
                if fall_tick.iter().all(Option::is_some) {
                    break;
                }
            }
            assert!(sim.settle(80));
            assert_eq!(read_bus_digital(&sim, &ep.outputs, "out_lo"), 0);

            let fall_gt: Vec<u64> = fall_tick
                .into_iter()
                .enumerate()
                .map(|(b, t)| t.unwrap_or_else(|| panic!("{label}: bit {b} never fell to 0")))
                .collect();
            let min_fall = *fall_gt.iter().min().unwrap();
            let max_fall = *fall_gt.iter().max().unwrap();
            let fall_skew = max_fall - min_fall;

            println!(
                "PASS mc-tick top_bottom_control_fanout[{label}]: blocks={}, rise={min_rise}..{max_rise} gt (skew={rise_skew} gt), fall={min_fall}..{max_fall} gt (skew={fall_skew} gt) | b0={} b15={} b16={} b31={} gt",
                tile.build.cells.len(),
                rise_gt[0],
                rise_gt[15],
                rise_gt[16],
                rise_gt[31]
            );
            assert!(
                rise_skew <= 4,
                "{label}: rising vertical skew {rise_skew} gt exceeded 4 gt (per-bit: {rise_gt:?})"
            );
            assert!(
                fall_skew <= 4,
                "{label}: falling vertical skew {fall_skew} gt exceeded 4 gt (per-bit: {fall_gt:?})"
            );
        }
    }

    #[test]
    fn target_tap_array_all_modes_mc_tick() {
        let patterns_16: &[u16] = &[0x0000, 0xFFFF, 0xAAAA, 0x5555, 0xCAFE, 0x1357, 0x8001];

        // 1. StackedSideBranch (both non-inverting repeater tap AND wall-torch inverter tap off a continuing ByteSliced(5) bus)
        {
            let mut r = BoardRouter::new();
            let pitch = BusPitch::BYCL_BYTE_SLICED;
            let mut trunk_end = Vec::new();
            for bit in 0..16 {
                let y = pitch.y_of_bit(bit);
                let net = format!("trunk_{bit}");
                for x in 10..=16 {
                    r.put((x, y - 1, 10), GLASS).unwrap();
                    r.put((x, y, 10), DUST).unwrap();
                    r.tile.build.labels.insert((x, y, 10), net.clone());
                }
                attach_lever(&mut r, "in", (10, y, 10), Dir::East);
                trunk_end.push((16, y, 10));
            }
            let tap_rep = target_tap_array(
                &mut r,
                "rep",
                12,
                0,
                10,
                16,
                TargetTapKind::StackedSideBranch {
                    pitch,
                    branch_dir: Dir::South,
                    invert: false,
                },
            )
            .unwrap();
            let tap_inv = target_tap_array(
                &mut r,
                "inv",
                14,
                0,
                10,
                16,
                TargetTapKind::StackedSideBranch {
                    pitch,
                    branch_dir: Dir::North,
                    invert: true,
                },
            )
            .unwrap();
            assert_zero_crosstalk(&r, "mc_tick_target_tap[StackedSideBranch]");

            let tile = r.into_tile();
            let mut sim = simulate(&tile.build, 100).unwrap();
            sim.sim.discard_recording();
            let levers = &tile.inputs["in"];

            for &v in patterns_16 {
                drive_bus(&mut sim, levers, u64::from(v));
                assert!(sim.settle(80));
                assert_eq!(read_bus_digital(&sim, &trunk_end, "trunk_end") as u16, v);
                assert_eq!(
                    read_bus_digital(&sim, &tap_rep.outputs, "tap_rep") as u16,
                    v
                );
                assert_eq!(
                    read_bus_digital(&sim, &tap_inv.outputs, "tap_inv") as u16,
                    !v
                );
            }
            println!(
                "PASS mc-tick target_tap_array[StackedSideBranch]: 16-bit ByteSliced(5) trunk + rep + inv taps verified (blocks={})",
                tile.build.cells.len()
            );
        }

        // 2. HorizontalToVertical (16-bit parallel horizontal 2-block Z-pitch -> target -> 2x1 glow_riser_up to Y=20)
        {
            let mut r = BoardRouter::new();
            let h2v = target_tap_array(
                &mut r,
                "h2v",
                10,
                0,
                10,
                16,
                TargetTapKind::HorizontalToVertical {
                    approach_dir: Dir::East,
                    y_hi: 20,
                    exit_dir: Dir::East,
                },
            )
            .unwrap();
            for bit in 0..16 {
                attach_lever(&mut r, "in", h2v.tap_contacts[bit], Dir::East);
            }
            assert_zero_crosstalk(&r, "mc_tick_target_tap[HorizontalToVertical]");

            let tile = r.into_tile();
            let mut sim = simulate(&tile.build, 120).unwrap();
            sim.sim.discard_recording();
            let levers = &tile.inputs["in"];

            for &v in patterns_16 {
                drive_bus(&mut sim, levers, u64::from(v));
                assert!(sim.settle(100));
                assert_eq!(read_bus_digital(&sim, &h2v.outputs, "h2v_out") as u16, v);
            }
            println!(
                "PASS mc-tick target_tap_array[HorizontalToVertical]: 16-bit 2-pitch -> Y=20 risers verified (blocks={}, delay={} gt)",
                tile.build.cells.len(),
                h2v.delay_gt
            );
        }

        // 3. HorizontalUnderTap (16-bit continuing horizontal 2-block Z-pitch -> target underneath -> lower Y=-1 branch)
        {
            let mut r = BoardRouter::new();
            let mut upper_end = Vec::new();
            for bit in 0..16 {
                let z = 10 + 2 * bit;
                let net = format!("hbus_{bit}");
                for x in 10..=16 {
                    r.put((x, -1, z), GLASS).unwrap();
                    r.put((x, 0, z), DUST).unwrap();
                    r.tile.build.labels.insert((x, 0, z), net.clone());
                }
                attach_lever(&mut r, "in", (10, 0, z), Dir::East);
                upper_end.push((16, 0, z));
            }
            let under = target_tap_array(
                &mut r,
                "under",
                13,
                0,
                10,
                16,
                TargetTapKind::HorizontalUnderTap {
                    extract_dir: Dir::East,
                },
            )
            .unwrap();
            assert_zero_crosstalk(&r, "mc_tick_target_tap[HorizontalUnderTap]");

            let tile = r.into_tile();
            let mut sim = simulate(&tile.build, 100).unwrap();
            sim.sim.discard_recording();
            let levers = &tile.inputs["in"];

            for &v in patterns_16 {
                drive_bus(&mut sim, levers, u64::from(v));
                assert!(sim.settle(80));
                assert_eq!(read_bus_digital(&sim, &upper_end, "upper_end") as u16, v);
                assert_eq!(
                    read_bus_digital(&sim, &under.outputs, "under_out") as u16,
                    v
                );
            }
            println!(
                "PASS mc-tick target_tap_array[HorizontalUnderTap]: 16-bit 2-pitch continuing upper + under-target branch verified (blocks={})",
                tile.build.cells.len()
            );
        }
    }
}
