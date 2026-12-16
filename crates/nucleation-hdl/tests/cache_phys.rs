//! Physical DRC and `mc-tick` verification for the 32-bit Direct-Mapped L1 Data Cache tile.

use nucleation_hdl::{pla::DUST, CachePhys, Tile};
use std::collections::BTreeSet;

fn check_dust_crosstalk(tile: &Tile) -> Vec<String> {
    let cells = &tile.build.cells;
    let labels = &tile.build.labels;
    let is_opaque = |b: Option<&String>| -> bool {
        match b.map(String::as_str) {
            None => false,
            Some(s) => {
                !s.starts_with("minecraft:glass")
                    && !s.starts_with("minecraft:redstone_wire")
                    && !s.starts_with("minecraft:repeater")
                    && !s.starts_with("minecraft:comparator")
                    && !s.starts_with("minecraft:redstone_torch")
                    && !s.starts_with("minecraft:redstone_wall_torch")
                    && !s.starts_with("minecraft:lever")
                    && !s.contains("slab")
            }
        }
    };

    let mut issues: BTreeSet<String> = BTreeSet::new();
    for (&(x, y, z), lbl_a) in labels {
        if cells.get(&(x, y, z)).map(String::as_str) != Some(DUST) {
            continue;
        }
        // Horizontal dust-to-dust crosstalk (adjacent at same Y with different label or unlabeled tile dust).
        for (dx, dz) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
            let q = (x + dx, y, z + dz);
            if cells.get(&q).map(String::as_str) == Some(DUST) {
                let lbl_b = labels.get(&q).map(String::as_str).unwrap_or("<tile>");
                if lbl_a != lbl_b {
                    issues.insert(format!(
                        "[HORIZ] {lbl_a} @ ({x},{y},{z}) <-> {lbl_b} @ ({},{},{})",
                        q.0, q.1, q.2
                    ));
                }
            }
        }
        // Diagonal upward dust-to-dust crosstalk (from (x,y,z) up to (x+dx,y+1,z+dz)) when (x,y+1,z) is not opaque.
        if !is_opaque(cells.get(&(x, y + 1, z))) {
            for (dx, dz) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
                let q = (x + dx, y + 1, z + dz);
                if cells.get(&q).map(String::as_str) == Some(DUST) {
                    let lbl_b = labels.get(&q).map(String::as_str).unwrap_or("<tile>");
                    if lbl_a != lbl_b {
                        issues.insert(format!(
                            "[DIAG_UP] {lbl_a} @ ({x},{y},{z}) -> {lbl_b} @ ({},{},{})",
                            q.0, q.1, q.2
                        ));
                    }
                }
            }
        }
        // Diagonal downward dust-to-dust crosstalk (from (x,y,z) down to (x+dx,y-1,z+dz)) when (x+dx,y,z+dz) is not opaque.
        for (dx, dz) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
            let q = (x + dx, y - 1, z + dz);
            if cells.get(&q).map(String::as_str) == Some(DUST)
                && !is_opaque(cells.get(&(x + dx, y, z + dz)))
            {
                let lbl_b = labels.get(&q).map(String::as_str).unwrap_or("<tile>");
                if lbl_a != lbl_b {
                    issues.insert(format!(
                        "[DIAG_DN] {lbl_a} @ ({x},{y},{z}) -> {lbl_b} @ ({},{},{})",
                        q.0, q.1, q.2
                    ));
                }
            }
        }
    }
    issues.into_iter().collect()
}

#[test]
fn cache_tile_geometry_and_crosstalk_drc() {
    let tile = CachePhys::new().tile().expect("cache tile build failed");
    let (lo, hi) = tile.build.bounds();
    let dx = hi.0 - lo.0 + 1;
    let dy = hi.1 - lo.1 + 1;
    let dz = hi.2 - lo.2 + 1;
    println!(
        "CachePhys (16x32b, 4b tag + 4b idx): {} blocks | bounds {lo:?}..{hi:?} ({dx}x{dy}x{dz})",
        tile.build.cells.len()
    );

    // Check required port widths and 2-block-Y-pitch bus alignment.
    assert_eq!(tile.inputs["clk"].len(), 1);
    assert_eq!(tile.inputs["addr"].len(), 8);
    assert_eq!(tile.inputs["wdata"].len(), 32);
    assert_eq!(tile.inputs["we"].len(), 1);
    assert_eq!(tile.inputs["invalidate"].len(), 1);
    assert_eq!(tile.outputs["rdata"].len(), 32);
    assert_eq!(tile.outputs["hit"].len(), 1);
    for (bit, &(_, y, _)) in tile.outputs["rdata"].iter().enumerate() {
        assert_eq!(y, 2 * bit as i32, "rdata[{bit}] must sit at y = 2*bit");
    }
    for (bit, &(_, y, _)) in tile.inputs["wdata"].iter().enumerate() {
        assert_eq!(y, 2 * bit as i32, "wdata[{bit}] must sit at y = 2*bit");
    }

    let issues = check_dust_crosstalk(&tile);
    for issue in &issues {
        println!("  DRC: {issue}");
    }
    assert!(
        issues.is_empty(),
        "found {} dust crosstalk DRC issues",
        issues.len()
    );

    // Verify parameterization/scalability (e.g. 4 lines, 7-bit addr = 5-bit tag + 2-bit idx, 8-bit words)
    // passes both Tile::check() and full dust crosstalk DRC.
    let small = CachePhys::new()
        .lines(4)
        .address_width(7)
        .word_width(8)
        .tile()
        .expect("scaled 4x8b cache tile build failed");
    assert_eq!(small.inputs["addr"].len(), 7);
    assert_eq!(small.outputs["rdata"].len(), 8);
    let small_issues = check_dust_crosstalk(&small);
    assert!(
        small_issues.is_empty(),
        "scaled cache DRC issues: {small_issues:?}"
    );
}

#[cfg(feature = "mc-tick")]
mod sim_tests {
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

    fn read_bus(sim: &Sim, tile: &Tile, name: &str) -> u64 {
        let mut out = 0u64;
        for (bit, &(x, y, z)) in tile.outputs[name].iter().enumerate() {
            let ss = sim.power(x, y, z);
            if name == "hit" {
                assert!(
                    matches!(ss, 0 | 15),
                    "non-rail power on {name}[{bit}] at ({x},{y},{z}): ss={ss}"
                );
            } else {
                assert!(
                    ss == 0 || ss >= 5,
                    "weak signal on {name}[{bit}] at ({x},{y},{z}): ss={ss}"
                );
            }
            out |= u64::from(ss > 0) << bit;
        }
        out
    }

    fn make_addr(tag: u64, index: u64) -> u64 {
        debug_assert!(tag < 16 && index < 16);
        (tag << 4) | index
    }

    fn clock_write(
        sim: &mut Sim,
        tile: &Tile,
        addr: u64,
        wdata: u64,
        we: u64,
        invalidate: u64,
    ) {
        drive(sim, tile, "addr", addr);
        drive(sim, tile, "wdata", wdata);
        drive(sim, tile, "we", we);
        drive(sim, tile, "invalidate", invalidate);
        assert!(sim.settle(200), "pre-clock settle failed");

        // Rising edge of clk
        drive(sim, tile, "clk", 1);
        assert!(sim.settle(200), "clk high settle failed");

        // Falling edge of clk
        drive(sim, tile, "clk", 0);
        drive(sim, tile, "we", 0);
        drive(sim, tile, "invalidate", 0);
        assert!(sim.settle(200), "clk low settle failed");
    }

    #[test]
    fn cache_32bit_direct_mapped_mc_tick() {
        let tile = CachePhys::new().tile().expect("cache tile build failed");
        let (lo, hi) = tile.build.bounds();
        let dx = hi.0 - lo.0 + 1;
        let dy = hi.1 - lo.1 + 1;
        let dz = hi.2 - lo.2 + 1;

        let mut sim = simulate(&tile.build, 400).expect("mc-tick initial settle failed");
        sim.sim.discard_recording();

        // 1) Cold miss check across lines 0, 5, 15 (all valid bits start at 0).
        for &(tag, idx) in &[(0, 0), (0xA, 0), (0, 5), (0xF, 5), (0, 15), (0x5, 15)] {
            drive(&mut sim, &tile, "addr", make_addr(tag, idx));
            assert!(sim.settle(200));
            assert_eq!(
                read_bus(&sim, &tile, "hit"),
                0,
                "cold miss failed for tag={tag:#x} idx={idx}"
            );
        }

        // 2) Fill lines 0, 5, 15 with distinct tags and 32-bit patterns.
        let fills = [
            (0x3u64, 0u64, 0xDEAD_BEEFu64),
            (0xAu64, 5u64, 0x1234_5678u64),
            (0xCu64, 15u64, 0x8000_0001u64),
        ];
        for &(tag, idx, word) in &fills {
            clock_write(&mut sim, &tile, make_addr(tag, idx), word, 1, 0);
        }

        // 3) Read hit verification + measure exact read-hit latency in game ticks (gt).
        let mut worst_hit_gt = 0u64;
        let mut worst_rdata_gt = 0u64;
        // Start from a miss address (line 1) so switching to each filled line exercises both
        // index decode, data read, tag read, and tag comparator transitions.
        drive(&mut sim, &tile, "addr", make_addr(0x0, 1));
        assert!(sim.settle(200));
        assert_eq!(read_bus(&sim, &tile, "hit"), 0);

        for &(tag, idx, want_word) in &fills {
            let t0 = sim.sim.tick_count();
            drive(&mut sim, &tile, "addr", make_addr(tag, idx));

            let mut hit_ready_gt = None;
            let mut rdata_ready_gt = None;
            let mut last_change_hit = 0u64;
            let mut last_change_rdata = 0u64;
            let mut prev_hit = read_bus(&sim, &tile, "hit");
            let mut prev_rdata = read_bus(&sim, &tile, "rdata");

            for step in 1..=160u64 {
                sim.sim.step();
                let h = read_bus(&sim, &tile, "hit");
                let r = read_bus(&sim, &tile, "rdata");
                if h != prev_hit {
                    prev_hit = h;
                    last_change_hit = step;
                }
                if r != prev_rdata {
                    prev_rdata = r;
                    last_change_rdata = step;
                }
                if h == 1 {
                    hit_ready_gt = Some(last_change_hit);
                }
                if r == want_word {
                    rdata_ready_gt = Some(last_change_rdata);
                }
            }
            assert!(sim.settle(200));
            let _ = t0;
            assert_eq!(
                read_bus(&sim, &tile, "hit"),
                1,
                "expected hit on tag={tag:#x} idx={idx}"
            );
            assert_eq!(
                read_bus(&sim, &tile, "rdata"),
                want_word,
                "rdata mismatch on tag={tag:#x} idx={idx}"
            );
            let h_gt = hit_ready_gt.expect("hit never asserted");
            let r_gt = rdata_ready_gt.expect("rdata never reached expected word");
            println!(
                "  read hit line={idx:2} tag={tag:#x} rdata={want_word:#010x}: hit={h_gt} gt, rdata={r_gt} gt"
            );
            worst_hit_gt = worst_hit_gt.max(h_gt);
            worst_rdata_gt = worst_rdata_gt.max(r_gt);
        }

        // 4) Conflict miss: flip every single tag bit on lines 0, 5, 15 -> must miss (hit=0).
        for &(tag, idx, _) in &fills {
            for flip_bit in 0..4 {
                let bad_tag = tag ^ (1 << flip_bit);
                drive(&mut sim, &tile, "addr", make_addr(bad_tag, idx));
                assert!(sim.settle(200));
                assert_eq!(
                    read_bus(&sim, &tile, "hit"),
                    0,
                    "conflict miss failed on idx={idx} stored_tag={tag:#x} req_tag={bad_tag:#x}"
                );
            }
        }

        // 5) Overwrite / refill line 5 with a new tag and new 32-bit word.
        let new_tag5 = 0x5u64;
        let new_word5 = 0xCAFE_BABEu64;
        clock_write(&mut sim, &tile, make_addr(new_tag5, 5), new_word5, 1, 0);

        // Old tag on line 5 must now miss:
        drive(&mut sim, &tile, "addr", make_addr(0xA, 5));
        assert!(sim.settle(200));
        assert_eq!(read_bus(&sim, &tile, "hit"), 0, "evicted tag on line 5 must miss");

        // New tag on line 5 must hit with new data:
        drive(&mut sim, &tile, "addr", make_addr(new_tag5, 5));
        assert!(sim.settle(200));
        assert_eq!(read_bus(&sim, &tile, "hit"), 1, "refilled line 5 must hit");
        assert_eq!(read_bus(&sim, &tile, "rdata"), new_word5);

        // Lines 0 and 15 must remain undisturbed:
        for &(tag, idx, want_word) in &[(0x3u64, 0u64, 0xDEAD_BEEFu64), (0xCu64, 15u64, 0x8000_0001u64)] {
            drive(&mut sim, &tile, "addr", make_addr(tag, idx));
            assert!(sim.settle(200));
            assert_eq!(read_bus(&sim, &tile, "hit"), 1);
            assert_eq!(read_bus(&sim, &tile, "rdata"), want_word);
        }

        // 6) Invalidate line 0 -> must miss, while lines 5 & 15 still hit; refill line 0 -> hits again.
        clock_write(&mut sim, &tile, make_addr(0x3, 0), 0x0, 0, 1);
        drive(&mut sim, &tile, "addr", make_addr(0x3, 0));
        assert!(sim.settle(200));
        assert_eq!(read_bus(&sim, &tile, "hit"), 0, "invalidated line 0 must miss");

        drive(&mut sim, &tile, "addr", make_addr(new_tag5, 5));
        assert!(sim.settle(200));
        assert_eq!(read_bus(&sim, &tile, "hit"), 1, "line 5 must survive line 0 invalidate");
        assert_eq!(read_bus(&sim, &tile, "rdata"), new_word5);

        clock_write(&mut sim, &tile, make_addr(0x7, 0), 0x55AA_F00Du64, 1, 0);
        drive(&mut sim, &tile, "addr", make_addr(0x7, 0));
        assert!(sim.settle(200));
        assert_eq!(read_bus(&sim, &tile, "hit"), 1, "re-filled line 0 must hit");
        assert_eq!(read_bus(&sim, &tile, "rdata"), 0x55AA_F00Du64);

        let read_hit_gt = worst_hit_gt.max(worst_rdata_gt);
        println!(
            "SUMMARY: blocks={} | bounds={lo:?}..{hi:?} ({dx}x{dy}x{dz}) | read_hit_latency={} gt (hit={} gt, rdata={} gt)",
            tile.build.cells.len(),
            read_hit_gt,
            worst_hit_gt,
            worst_rdata_gt
        );
    }
}
