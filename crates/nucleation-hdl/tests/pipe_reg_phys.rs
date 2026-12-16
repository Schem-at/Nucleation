//! Physical `mc-tick` verification and crosstalk DRC for [`pipe_reg::PipelineReg`].
#![warn(missing_docs)]

pub use nucleation_hdl::{components, hardware, pla, HdlError};

#[path = "../src/hardware/pipe_reg.rs"]
mod pipe_reg;

use hardware::Tile;
use pipe_reg::PipelineReg;
use std::collections::BTreeMap;

fn is_dust(state: &str) -> bool {
    state.starts_with("minecraft:redstone_wire")
}

fn is_solid_opaque(state: &str) -> bool {
    let base = state.split('[').next().unwrap_or(state);
    matches!(
        base,
        "minecraft:orange_concrete"
            | "minecraft:light_gray_concrete"
            | "minecraft:gray_concrete"
            | "minecraft:yellow_concrete"
            | "minecraft:cyan_concrete"
            | "minecraft:stone"
    )
}

/// Exhaustive horizontal + diagonal (up/down) dust crosstalk and torch-bleed DRC check.
fn assert_zero_crosstalk(tile: &Tile, tag: &str) {
    let cells = &tile.build.cells;
    let labels = &tile.build.labels;
    let mut violations = Vec::new();
    let mut by_net: BTreeMap<&str, usize> = BTreeMap::new();

    for (&(x, y, z), state) in cells {
        if state.starts_with("minecraft:redstone_wall_torch") {
            if let Some(above) = cells.get(&(x, y + 1, z)) {
                if is_solid_opaque(above) {
                    violations.push(format!(
                        "torch upward bleed: solid {above} above wall torch at ({x},{y},{z})"
                    ));
                }
            }
        }
        if !is_dust(state) {
            continue;
        }
        let Some(net) = labels.get(&(x, y, z)) else {
            violations.push(format!("unlabeled dust at ({x},{y},{z})"));
            continue;
        };
        *by_net.entry(net.as_str()).or_insert(0) += 1;

        for (dx, dz) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
            // Horizontal adjacency (dy = 0).
            let h = (x + dx, y, z + dz);
            if let Some(ns) = cells.get(&h) {
                if is_dust(ns) {
                    let other = labels.get(&h).map(String::as_str).unwrap_or("<unlabeled>");
                    if other != net.as_str() {
                        violations.push(format!(
                            "horizontal dust crosstalk: ({x},{y},{z})[{net}] <-> ({},{},{})[{other}]",
                            h.0, h.1, h.2
                        ));
                    }
                }
            }

            // Diagonal upward adjacency (dy = +1): connects unless cut by solid opaque at (x, y+1, z).
            let u = (x + dx, y + 1, z + dz);
            if let Some(ns) = cells.get(&u) {
                if is_dust(ns) {
                    let cut = cells
                        .get(&(x, y + 1, z))
                        .is_some_and(|above| is_solid_opaque(above));
                    if !cut {
                        let other = labels.get(&u).map(String::as_str).unwrap_or("<unlabeled>");
                        if other != net.as_str() {
                            violations.push(format!(
                                "diagonal-up dust crosstalk: ({x},{y},{z})[{net}] <-> ({},{},{})[{other}]",
                                u.0, u.1, u.2
                            ));
                        }
                    }
                }
            }

            // Diagonal downward adjacency (dy = -1): connects unless cut by solid opaque at (x+dx, y, z+dz)
            // OR the upper dust rests on glass/transparent block (which does not conduct down).
            let dn = (x + dx, y - 1, z + dz);
            if let Some(ns) = cells.get(&dn) {
                if is_dust(ns) {
                    let cut = cells
                        .get(&(x + dx, y, z + dz))
                        .is_some_and(|above| is_solid_opaque(above));
                    let on_glass = cells
                        .get(&(x, y - 1, z))
                        .is_some_and(|below| below.starts_with("minecraft:glass"));
                    if !cut && !on_glass {
                        let other = labels.get(&dn).map(String::as_str).unwrap_or("<unlabeled>");
                        if other != net.as_str() {
                            violations.push(format!(
                                "diagonal-down dust crosstalk: ({x},{y},{z})[{net}] <-> ({},{},{})[{other}]",
                                dn.0, dn.1, dn.2
                            ));
                        }
                    }
                }
            }
        }
    }

    assert!(
        violations.is_empty(),
        "{tag}: {} DRC violation(s):\n{}",
        violations.len(),
        violations
            .iter()
            .take(20)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n")
    );
    println!(
        "  DRC PASS [{tag}]: 0 violations across {} nets",
        by_net.len()
    );
}

#[test]
fn pipe_reg_geometry_ports_and_crosstalk_drc() {
    assert!(PipelineReg::new(0).build().is_err());
    assert!(PipelineReg::new(65).build().is_err());
    assert_eq!(PipelineReg::default().width(), 32);

    for width in [1usize, 8, 32, 64] {
        for (stall, flush) in [(false, false), (true, false), (false, true), (true, true)] {
            let mut cfg = PipelineReg::new(width);
            if stall {
                cfg = cfg.with_stall();
            }
            if flush {
                cfg = cfg.with_flush();
            }
            assert_eq!(cfg.width(), width);
            assert_eq!(cfg.has_stall(), stall);
            assert_eq!(cfg.has_flush(), flush);

            let hw = cfg.build().expect("build PipelineReg hardware");
            let tile = hw.tile().expect("generate and check PipelineReg tile");

            let blocks = tile.build.cells.len();
            let ((x0, y0, z0), (x1, y1, z1)) = tile.build.bounds();
            let (dx, dy, dz) = (x1 - x0 + 1, y1 - y0 + 1, z1 - z0 + 1);

            assert!(
                dx <= 24,
                "width={width} stall={stall} flush={flush}: X depth {dx} > 24"
            );
            assert_eq!(tile.inputs["clk"].len(), 1);
            assert_eq!(tile.inputs["d"].len(), width);
            assert_eq!(tile.outputs["q"].len(), width);
            assert_eq!(tile.inputs.contains_key("stall"), stall);
            assert_eq!(tile.inputs.contains_key("flush"), flush);

            let d_x = tile.inputs["d"][0].0;
            let q_x = tile.outputs["q"][0].0;
            assert!(d_x < q_x, "d must enter WEST of q (d_x={d_x}, q_x={q_x})");
            for bit in 0..width {
                let want_y = 2 * bit as i32;
                assert_eq!(tile.inputs["d"][bit].0, d_x);
                assert_eq!(tile.inputs["d"][bit].1, want_y);
                assert_eq!(tile.outputs["q"][bit].0, q_x);
                assert_eq!(tile.outputs["q"][bit].1, want_y);
            }

            let tag = format!("w={width} stall={stall} flush={flush}");
            if (width == 8 || width == 32 || width == 64) && stall && flush {
                println!(
                    "PipelineReg({tag}): blocks={blocks}, bbox=({x0}..={x1}, {y0}..={y1}, {z0}..={z1}), dims={dx}x{dy}x{dz}"
                );
            }
            assert_zero_crosstalk(&tile, &tag);
        }
    }
}

#[cfg(feature = "mc-tick")]
mod phys {
    use super::*;
    use nucleation_hdl::verify::{simulate, Sim};

    fn drive(sim: &mut Sim, tile: &Tile, name: &str, value: u64) {
        for (bit, &(x, y, z)) in tile.inputs[name].iter().enumerate() {
            let want = ((value >> bit) & 1) != 0;
            if sim.powered(x, y, z).unwrap() != want {
                sim.use_block(x, y, z);
            }
        }
    }

    fn read_q(sim: &Sim, tile: &Tile) -> u64 {
        let mut got = 0u64;
        for (bit, &(x, y, z)) in tile.outputs["q"].iter().enumerate() {
            let ss = sim.power(x, y, z);
            assert!(
                matches!(ss, 0 | 15),
                "q[{bit}] had non-digital power {ss} at ({x},{y},{z})"
            );
            if ss > 0 {
                got |= 1u64 << bit;
            }
        }
        got
    }

    /// Pulse `clk` rising (`0 -> 1`), measure exact clock-to-Q latency to reach `expected`,
    /// verify full re-lock settle, then drop `clk` (`1 -> 0`) and ensure `q` holds.
    fn clock_and_measure(
        sim: &mut Sim,
        tile: &Tile,
        expected: u64,
        max_wait_gt: u64,
        label: &str,
    ) -> (u64, u64) {
        let (cx, cy, cz) = tile.inputs["clk"][0];
        assert!(
            !sim.powered(cx, cy, cz).unwrap(),
            "clk must start LOW before rising edge on {label}"
        );

        let before = sim.sim.tick_count();
        sim.use_block(cx, cy, cz); // clk 0 -> 1

        let mut clk_to_q = None;
        for step in 1..=max_wait_gt {
            sim.run_gt(1);
            if read_q(sim, tile) == expected && clk_to_q.is_none() {
                clk_to_q = Some(step);
            }
        }
        assert!(
            sim.settle(200),
            "PipelineReg failed to settle after rising edge on {label}"
        );
        let full_settle = sim.sim.tick_count() - before;
        let got = read_q(sim, tile);
        assert_eq!(
            got, expected,
            "MISMATCH after rising clk on {label}: got={got:#x}, want={expected:#x}"
        );

        // If expected didn't change (e.g. stall hold), clk_to_q is 0.
        let c2q = clk_to_q.unwrap_or(0);

        // Drop clk back to 0 and verify q holds through falling edge.
        sim.use_block(cx, cy, cz); // clk 1 -> 0
        assert!(
            sim.settle(200),
            "PipelineReg failed to settle after falling edge on {label}"
        );
        assert_eq!(
            read_q(sim, tile),
            expected,
            "q corrupted on falling edge of clk during {label}"
        );

        (c2q, full_settle)
    }

    #[test]
    fn pipe_reg_8bit_mc_tick() {
        let tile = PipelineReg::new(8)
            .with_stall()
            .with_flush()
            .build()
            .expect("build 8-bit PipelineReg")
            .tile()
            .expect("generate 8-bit tile");

        let ((x0, y0, z0), (x1, y1, z1)) = tile.build.bounds();
        let (dx, dy, dz) = (x1 - x0 + 1, y1 - y0 + 1, z1 - z0 + 1);
        println!(
            "8-bit PipelineReg(stall+flush): blocks={}, dims={dx}x{dy}x{dz}",
            tile.build.cells.len()
        );
        assert_zero_crosstalk(&tile, "8-bit mc-tick");

        let mut sim = simulate(&tile.build, 1000).expect("init 8-bit sim");
        sim.sim.discard_recording();
        assert_eq!(read_q(&sim, &tile), 0, "initial q must be 0");

        let mut worst_c2q = 0u64;
        // 1. Alternating & walking-1/0 patterns (0->1 and 1->0 on every bit).
        for (name, val) in [
            ("0xAA", 0xAAu64),
            ("0x55", 0x55),
            ("0xFF", 0xFF),
            ("0x00", 0x00),
            ("0x01", 0x01),
            ("0x80", 0x80),
            ("0xA5", 0xA5),
            ("0x5A", 0x5A),
        ] {
            drive(&mut sim, &tile, "stall", 0);
            drive(&mut sim, &tile, "flush", 0);
            drive(&mut sim, &tile, "d", val);
            assert!(sim.settle(100));
            let (c2q, settle) = clock_and_measure(&mut sim, &tile, val, 40, name);
            println!("  8b latch {name}: q={val:#04x}, clk_to_q={c2q} gt, full_settle={settle} gt");
            worst_c2q = worst_c2q.max(c2q);
        }

        // 2. Verify rising-edge capture (changes to d while clk=1 do NOT leak to q).
        drive(&mut sim, &tile, "d", 0xC3);
        assert!(sim.settle(100));
        let (cx, cy, cz) = tile.inputs["clk"][0];
        sim.use_block(cx, cy, cz); // clk 0 -> 1
        assert!(sim.settle(100));
        assert_eq!(read_q(&sim, &tile), 0xC3);
        // Flip d while clk remains HIGH.
        drive(&mut sim, &tile, "d", 0x3C);
        assert!(sim.settle(100));
        assert_eq!(
            read_q(&sim, &tile),
            0xC3,
            "data leaked through while clk stayed HIGH"
        );
        sim.use_block(cx, cy, cz); // clk 1 -> 0
        assert!(sim.settle(100));
        assert_eq!(read_q(&sim, &tile), 0xC3);

        // 3. Stall=1 holds q=0xC3 across rising clk even when d changes and flush=1.
        drive(&mut sim, &tile, "stall", 1);
        drive(&mut sim, &tile, "flush", 0);
        drive(&mut sim, &tile, "d", 0xFF);
        assert!(sim.settle(100));
        clock_and_measure(&mut sim, &tile, 0xC3, 40, "8b stall hold (d=0xFF)");

        drive(&mut sim, &tile, "flush", 1);
        drive(&mut sim, &tile, "d", 0x00);
        assert!(sim.settle(100));
        clock_and_measure(&mut sim, &tile, 0xC3, 40, "8b stall+flush hold");

        // 4. Synchronous flush=1 (with stall=0): q stays 0xC3 before clk rises, clears to 0 on clk.
        drive(&mut sim, &tile, "stall", 0);
        drive(&mut sim, &tile, "flush", 1);
        drive(&mut sim, &tile, "d", 0xFF);
        assert!(sim.settle(100));
        assert_eq!(
            read_q(&sim, &tile),
            0xC3,
            "flush must be synchronous (must not clear q before rising clk)"
        );
        let (c2q_fl, settle_fl) = clock_and_measure(&mut sim, &tile, 0x00, 40, "8b flush clear");
        println!("  8b flush clear: q=0x00, clk_to_q={c2q_fl} gt, full_settle={settle_fl} gt");
        worst_c2q = worst_c2q.max(c2q_fl);

        // 5. Recovery after flush=0.
        drive(&mut sim, &tile, "flush", 0);
        drive(&mut sim, &tile, "d", 0x69);
        assert!(sim.settle(100));
        let (c2q_rec, _) = clock_and_measure(&mut sim, &tile, 0x69, 40, "8b post-flush latch");
        worst_c2q = worst_c2q.max(c2q_rec);

        println!("PASS 8-bit PipelineReg: worst clk_to_q = {worst_c2q} gt");
        assert!(worst_c2q <= 24, "8-bit clk_to_q {worst_c2q} gt > 24 gt");
    }

    #[test]
    fn pipe_reg_32bit_mc_tick() {
        let tile = PipelineReg::new(32)
            .with_stall()
            .with_flush()
            .build()
            .expect("build 32-bit PipelineReg")
            .tile()
            .expect("generate 32-bit tile");

        let blocks = tile.build.cells.len();
        let ((x0, y0, z0), (x1, y1, z1)) = tile.build.bounds();
        let (dx, dy, dz) = (x1 - x0 + 1, y1 - y0 + 1, z1 - z0 + 1);
        println!(
            "32-bit PipelineReg(stall+flush): blocks={blocks}, bbox=({x0}..={x1}, {y0}..={y1}, {z0}..={z1}), dims={dx}x{dy}x{dz}"
        );
        assert!(dx <= 24, "X depth {dx} > 24");
        assert_zero_crosstalk(&tile, "32-bit mc-tick");

        let mut sim = simulate(&tile.build, 1000).expect("init 32-bit sim");
        sim.sim.discard_recording();
        assert_eq!(read_q(&sim, &tile), 0, "initial 32-bit q must be 0");

        let patterns: &[(&str, u32)] = &[
            ("all_1s", 0xFFFF_FFFF),
            ("all_0s", 0x0000_0000),
            ("alt_AA", 0xAAAA_AAAA),
            ("alt_55", 0x5555_5555),
            ("bit0_only", 0x0000_0001),
            ("bit31_only", 0x8000_0000),
            ("rand_DEADBEEF", 0xDEAD_BEEF),
            ("rand_12345678", 0x1234_5678),
            ("rand_CAFEBABE", 0xCAFE_BABE),
            ("rand_9E3779B9", 0x9E37_79B9),
            ("rand_7F0180FE", 0x7F01_80FE),
        ];

        let mut worst_c2q = 0u64;
        let mut worst_settle = 0u64;
        let mut worst_name = "";

        for &(name, pat) in patterns {
            drive(&mut sim, &tile, "stall", 0);
            drive(&mut sim, &tile, "flush", 0);
            drive(&mut sim, &tile, "d", u64::from(pat));
            assert!(sim.settle(200));
            let (c2q, settle) = clock_and_measure(&mut sim, &tile, u64::from(pat), 40, name);
            println!(
                "  32b {name:14}: q={pat:#010x}  clk_to_q={c2q:2} gt  full_settle={settle:2} gt"
            );
            if c2q > worst_c2q {
                worst_c2q = c2q;
                worst_name = name;
            }
            worst_settle = worst_settle.max(settle);
        }

        // Verify data changes while clk=1 do not pass through (true edge trigger).
        let held_val = 0x1357_9BDFu64;
        drive(&mut sim, &tile, "d", held_val);
        assert!(sim.settle(200));
        let (cx, cy, cz) = tile.inputs["clk"][0];
        sim.use_block(cx, cy, cz); // clk 0 -> 1
        assert!(sim.settle(200));
        assert_eq!(read_q(&sim, &tile), held_val);
        drive(&mut sim, &tile, "d", !held_val & 0xFFFF_FFFF);
        assert!(sim.settle(200));
        assert_eq!(
            read_q(&sim, &tile),
            held_val,
            "32-bit q changed while clk stayed HIGH"
        );
        sim.use_block(cx, cy, cz); // clk 1 -> 0
        assert!(sim.settle(200));
        assert_eq!(read_q(&sim, &tile), held_val);

        // Stall=1 holds 0x1357_9BDF across rising clk while d flips.
        drive(&mut sim, &tile, "stall", 1);
        drive(&mut sim, &tile, "flush", 0);
        drive(&mut sim, &tile, "d", 0xFFFF_FFFF);
        assert!(sim.settle(200));
        clock_and_measure(&mut sim, &tile, held_val, 40, "32b stall hold");

        // Flush=1 (with stall=0) synchronously clears all 32 bits to 0 on next rising clk.
        drive(&mut sim, &tile, "stall", 0);
        drive(&mut sim, &tile, "flush", 1);
        drive(&mut sim, &tile, "d", 0xFFFF_FFFF);
        assert!(sim.settle(200));
        assert_eq!(
            read_q(&sim, &tile),
            held_val,
            "32-bit flush cleared asynchronously before rising clk"
        );
        let (c2q_fl, settle_fl) = clock_and_measure(&mut sim, &tile, 0, 40, "32b flush clear");
        println!(
            "  32b flush_clear   : q=0x00000000  clk_to_q={c2q_fl:2} gt  full_settle={settle_fl:2} gt"
        );
        if c2q_fl > worst_c2q {
            worst_c2q = c2q_fl;
            worst_name = "flush_clear";
        }
        worst_settle = worst_settle.max(settle_fl);

        // Post-flush latch recovery.
        drive(&mut sim, &tile, "flush", 0);
        drive(&mut sim, &tile, "d", 0xA5A5_5A5A);
        assert!(sim.settle(200));
        let (c2q_rec, settle_rec) =
            clock_and_measure(&mut sim, &tile, 0xA5A5_5A5A, 40, "32b post-flush");
        println!(
            "  32b post_flush    : q=0xa5a55a5a  clk_to_q={c2q_rec:2} gt  full_settle={settle_rec:2} gt"
        );
        worst_c2q = worst_c2q.max(c2q_rec);
        worst_settle = worst_settle.max(settle_rec);

        println!(
            "PASS 32-bit PipelineReg: blocks={blocks}, dims={dx}x{dy}x{dz}, worst_clk_to_q={worst_c2q} gt ({worst_name}), worst_full_settle={worst_settle} gt"
        );
        assert!(
            worst_c2q <= 24,
            "32-bit worst clk_to_q {worst_c2q} gt ({worst_name}) > 24 gt"
        );
    }

    #[test]
    fn pipe_reg_plain_32bit_and_64bit_mc_tick() {
        // Verify plain (no stall/flush) 32-bit and full 64-bit register (11 tower segments).
        for width in [32usize, 64] {
            let tile = PipelineReg::new(width)
                .build()
                .expect("build plain PipelineReg")
                .tile()
                .expect("generate plain tile");
            let ((x0, y0, z0), (x1, y1, z1)) = tile.build.bounds();
            let (dx, dy, dz) = (x1 - x0 + 1, y1 - y0 + 1, z1 - z0 + 1);
            println!(
                "Plain {width}-bit PipelineReg: blocks={}, dims={dx}x{dy}x{dz}",
                tile.build.cells.len()
            );
            assert_zero_crosstalk(&tile, &format!("plain {width}-bit"));

            let mut sim = simulate(&tile.build, 1000).expect("init plain sim");
            sim.sim.discard_recording();

            let mask = if width == 64 {
                u64::MAX
            } else {
                (1u64 << width) - 1
            };
            for pat in [
                0xAAAA_AAAA_AAAA_AAAA & mask,
                0x5555_5555_5555_5555 & mask,
                u64::MAX & mask,
                0,
            ] {
                drive(&mut sim, &tile, "d", pat);
                assert!(sim.settle(200));
                let (c2q, settle) = clock_and_measure(
                    &mut sim,
                    &tile,
                    pat,
                    60,
                    &format!("plain {width}b {pat:#x}"),
                );
                if width == 32 {
                    assert!(c2q <= 24, "plain 32-bit clk_to_q {c2q} gt > 24 gt");
                }
                println!("  plain {width}b {pat:#018x}: clk_to_q={c2q} gt, full_settle={settle} gt");
            }
        }
    }
}
