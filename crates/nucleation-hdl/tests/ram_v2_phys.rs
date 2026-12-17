//! Physical DRC and `mc-tick` verification for compact v2 4-lane byte-addressed RV32I Data RAM.

#[allow(dead_code)]
#[path = "../examples/riscv/vert.rs"]
mod vert;
#[path = "../examples/riscv/ram_v2.rs"]
mod ram_v2;

use nucleation_hdl::{pla::DUST, Tile};
use ram_v2::{build_ram_v2, storage_bit, LANE_PITCH};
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
        // Horizontal dust-to-dust crosstalk.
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
        // Diagonal upward dust-to-dust crosstalk when (x, y+1, z) is not opaque.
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
        // Diagonal downward dust-to-dust crosstalk when (x+dx, y, z+dz) is not opaque.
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
fn ram_v2_geometry_contract_and_crosstalk_drc() {
    let tile = build_ram_v2().expect("ram_v2 build failed");
    let (lo, hi) = tile.build.bounds();
    let dx = hi.0 - lo.0 + 1;
    let dy = hi.1 - lo.1 + 1;
    let dz = hi.2 - lo.2 + 1;
    println!(
        "ram_v2: {} blocks | bounds {lo:?}..{hi:?} ({dx}x{dy}x{dz}) | LANE_PITCH={LANE_PITCH}",
        tile.build.cells.len()
    );

    // Goal: X width < 300 blocks (down from 452 in ram.rs).
    assert!(dx < 300, "expected X width < 300, got {dx} ({lo:?}..{hi:?})");

    // Verify exact port interface and 2-block-Y-pitch alignment.
    assert_eq!(tile.inputs["clk"].len(), 1);
    assert_eq!(tile.inputs["addr"].len(), 8);
    assert_eq!(tile.inputs["wdata"].len(), 32);
    assert_eq!(tile.inputs["mem_we"].len(), 1);
    assert_eq!(tile.inputs["wb_load"].len(), 1);
    assert_eq!(tile.inputs["size"].len(), 2);
    assert_eq!(tile.inputs["unsigned"].len(), 1);
    assert_eq!(tile.outputs["rdata"].len(), 32);
    for bit in 0..32 {
        assert_eq!(tile.inputs["wdata"][bit].1, 2 * bit as i32);
        assert_eq!(tile.outputs["rdata"][bit].1, 2 * bit as i32);
    }

    // Verify storage_bit() contract still matches actual bank storage repeaters.
    for addr in [0usize, 1, 2, 3, 4, 0xF0, 0xFF] {
        for bit in [0usize, 7] {
            let p = storage_bit(addr, bit);
            let cell = tile
                .build
                .cells
                .get(&p)
                .unwrap_or_else(|| panic!("missing storage_bit({addr:#x}, {bit}) at {p:?}"));
            assert!(
                cell.starts_with("minecraft:repeater["),
                "unexpected storage_bit({addr:#x}, {bit}) block at {p:?}: {cell}"
            );
        }
    }

    let issues = check_dust_crosstalk(&tile);
    for issue in issues.iter().take(40) {
        println!("  DRC: {issue}");
    }
    assert!(
        issues.is_empty(),
        "found {} dust crosstalk DRC issues",
        issues.len()
    );
}

#[cfg(feature = "mc-tick")]
mod sim_tests {
    use super::*;
    use nucleation_hdl::verify::{simulate, Sim};

    fn drive(sim: &mut Sim, tile: &Tile, name: &str, value: u64) {
        for (bit, &(x, y, z)) in tile.inputs[name].iter().enumerate() {
            if sim.powered(x, y, z).unwrap() != ((value >> bit) & 1 != 0) {
                sim.use_block(x, y, z);
            }
        }
    }

    fn read_bus(sim: &Sim, tile: &Tile, name: &str) -> u32 {
        let mut v = 0u32;
        for (i, &(x, y, z)) in tile.outputs[name].iter().enumerate() {
            let ss = sim.power(x, y, z);
            assert!(matches!(ss, 0 | 14 | 15), "{name}[{i}] ss={ss}");
            v |= u32::from(ss > 0) << i;
        }
        v
    }

    fn pulse_clk(sim: &mut Sim, tile: &Tile) {
        let (cx, cy, cz) = tile.inputs["clk"][0];
        sim.use_block(cx, cy, cz);
        sim.run_gt(60);
        sim.use_block(cx, cy, cz);
        assert!(sim.settle(300), "clk low settle failed");
    }

    fn measure_load_gt(
        sim: &mut Sim,
        tile: &Tile,
        addr: u64,
        size: u64,
        unsigned: u64,
        want: u32,
        max_steps: u64,
    ) -> u64 {
        drive(sim, tile, "addr", addr);
        drive(sim, tile, "size", size);
        drive(sim, tile, "unsigned", unsigned);
        drive(sim, tile, "wb_load", 1);

        let mut last_change = 0u64;
        let mut prev = read_bus(sim, tile, "rdata");
        for step in 1..=max_steps {
            sim.sim.step();
            let cur = read_bus(sim, tile, "rdata");
            if cur != prev {
                prev = cur;
                last_change = step;
            }
        }
        assert!(sim.settle(300), "load settle failed");
        assert_eq!(
            read_bus(sim, tile, "rdata"),
            want,
            "load mismatch at addr={addr:#x} size={size} uns={unsigned}"
        );
        last_change
    }

    #[test]
    fn ram_v2_full_rv32i_mc_tick() {
        let tile = build_ram_v2().expect("ram_v2 build failed");
        let (lo, hi) = tile.build.bounds();
        let dx = hi.0 - lo.0 + 1;
        let dy = hi.1 - lo.1 + 1;
        let dz = hi.2 - lo.2 + 1;

        let mut sim = simulate(&tile.build, 1000).expect("mc-tick init failed");
        sim.sim.discard_recording();

        // 1. SW 0x1234_5678 to address 0x00
        drive(&mut sim, &tile, "addr", 0x00);
        drive(&mut sim, &tile, "wdata", 0x1234_5678);
        drive(&mut sim, &tile, "size", 2);
        drive(&mut sim, &tile, "mem_we", 1);
        drive(&mut sim, &tile, "wb_load", 1);
        drive(&mut sim, &tile, "unsigned", 0);
        assert!(sim.settle(300));
        pulse_clk(&mut sim, &tile);
        drive(&mut sim, &tile, "mem_we", 0);
        assert!(sim.settle(300));
        assert_eq!(read_bus(&sim, &tile, "rdata"), 0x1234_5678, "LW @0");

        // Verify disabled wb_load -> 0
        drive(&mut sim, &tile, "wb_load", 0);
        assert!(sim.settle(300));
        assert_eq!(read_bus(&sim, &tile, "rdata"), 0, "wb_load=0");
        drive(&mut sim, &tile, "wb_load", 1);
        assert!(sim.settle(300));

        // 2. SB 0x80 to address 0x01 (leaving bytes 0, 2, 3 intact!)
        drive(&mut sim, &tile, "addr", 0x01);
        drive(&mut sim, &tile, "wdata", 0x0000_0080);
        drive(&mut sim, &tile, "size", 0);
        drive(&mut sim, &tile, "mem_we", 1);
        assert!(sim.settle(300));
        pulse_clk(&mut sim, &tile);
        drive(&mut sim, &tile, "mem_we", 0);
        assert!(sim.settle(300));
        assert_eq!(read_bus(&sim, &tile, "rdata"), 0xFFFF_FF80, "LB @1");
        drive(&mut sim, &tile, "unsigned", 1);
        assert!(sim.settle(300));
        assert_eq!(read_bus(&sim, &tile, "rdata"), 0x0000_0080, "LBU @1");

        // 3. SH 0x8001 to address 0x02
        drive(&mut sim, &tile, "addr", 0x02);
        drive(&mut sim, &tile, "wdata", 0x0000_8001);
        drive(&mut sim, &tile, "size", 1);
        drive(&mut sim, &tile, "mem_we", 1);
        drive(&mut sim, &tile, "unsigned", 0);
        assert!(sim.settle(300));
        pulse_clk(&mut sim, &tile);
        drive(&mut sim, &tile, "mem_we", 0);
        assert!(sim.settle(300));
        assert_eq!(read_bus(&sim, &tile, "rdata"), 0xFFFF_8001, "LH @2");
        drive(&mut sim, &tile, "unsigned", 1);
        assert!(sim.settle(300));
        assert_eq!(read_bus(&sim, &tile, "rdata"), 0x0000_8001, "LHU @2");

        // 4. Verify combined LW at 0x00 == 0x8001_8078!
        drive(&mut sim, &tile, "addr", 0x00);
        drive(&mut sim, &tile, "size", 2);
        drive(&mut sim, &tile, "unsigned", 0);
        assert!(sim.settle(300));
        assert_eq!(read_bus(&sim, &tile, "rdata"), 0x8001_8078, "combined LW @0");

        // 5. High word address 0xF0 (word 60) + 0xFC (word 63, worst-case far word!)
        drive(&mut sim, &tile, "addr", 0xF0);
        drive(&mut sim, &tile, "wdata", 0xCAFE_BABE);
        drive(&mut sim, &tile, "size", 2);
        drive(&mut sim, &tile, "mem_we", 1);
        assert!(sim.settle(300));
        pulse_clk(&mut sim, &tile);
        drive(&mut sim, &tile, "mem_we", 0);
        assert!(sim.settle(300));
        assert_eq!(read_bus(&sim, &tile, "rdata"), 0xCAFE_BABE, "LW @0xF0");

        drive(&mut sim, &tile, "addr", 0xFC);
        drive(&mut sim, &tile, "wdata", 0x91A2_B3C4);
        drive(&mut sim, &tile, "size", 2);
        drive(&mut sim, &tile, "mem_we", 1);
        assert!(sim.settle(300));
        pulse_clk(&mut sim, &tile);
        drive(&mut sim, &tile, "mem_we", 0);
        assert!(sim.settle(300));
        assert_eq!(read_bus(&sim, &tile, "rdata"), 0x91A2_B3C4, "LW @0xFC");

        // Verify all 4 byte offsets (SB/LB/LBU) and both halfword offsets (SH/LH/LHU) on 0xFC:
        assert_eq!(measure_load_gt(&mut sim, &tile, 0xFC, 0, 0, 0xFFFF_FFC4, 240) > 0, true);
        assert_eq!(measure_load_gt(&mut sim, &tile, 0xFD, 0, 1, 0x0000_00B3, 240) > 0, true);
        assert_eq!(measure_load_gt(&mut sim, &tile, 0xFE, 0, 0, 0xFFFF_FFA2, 240) > 0, true);
        assert_eq!(measure_load_gt(&mut sim, &tile, 0xFF, 0, 1, 0x0000_0091, 240) > 0, true);

        // 6. Measure worst-case LW and LH settling latencies (switching from 0x00 -> 0xFC and 0x04(0) -> 0x00/0xFE):
        drive(&mut sim, &tile, "addr", 0x04); // empty word = 0x0000_0000
        drive(&mut sim, &tile, "size", 2);
        drive(&mut sim, &tile, "unsigned", 0);
        assert!(sim.settle(300));
        assert_eq!(read_bus(&sim, &tile, "rdata"), 0);

        let lw_0_gt = measure_load_gt(&mut sim, &tile, 0x00, 2, 0, 0x8001_8078, 240);
        drive(&mut sim, &tile, "addr", 0x04);
        assert!(sim.settle(300));
        let lw_fc_gt = measure_load_gt(&mut sim, &tile, 0xFC, 2, 0, 0x91A2_B3C4, 240);
        let lw_worst = lw_0_gt.max(lw_fc_gt);

        drive(&mut sim, &tile, "addr", 0x04);
        drive(&mut sim, &tile, "size", 2);
        assert!(sim.settle(300));
        let lh_02_gt = measure_load_gt(&mut sim, &tile, 0x02, 1, 0, 0xFFFF_8001, 240);
        drive(&mut sim, &tile, "addr", 0x04);
        drive(&mut sim, &tile, "size", 2);
        assert!(sim.settle(300));
        let lh_fe_gt = measure_load_gt(&mut sim, &tile, 0xFE, 1, 0, 0xFFFF_91A2, 240);
        let lh_worst = lh_02_gt.max(lh_fe_gt);

        println!(
            "SUMMARY ram_v2: blocks={} | bounds={lo:?}..{hi:?} ({dx}x{dy}x{dz}) | LW worst={} gt (@0x00={} gt, @0xFC={} gt) | LH worst={} gt (@0x02={} gt, @0xFE={} gt)",
            tile.build.cells.len(),
            lw_worst,
            lw_0_gt,
            lw_fc_gt,
            lh_worst,
            lh_02_gt,
            lh_fe_gt
        );
    }
}
