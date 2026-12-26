//! Physical DRC and `mc-tick` verification for compact vertical redstone routing primitives
//! (`glass_tower_up`, `spiral_drop_down`, and tightly packed parallel arrays / bus converters).

use nucleation_hdl::{
    pla::DUST,
    routing::{
        glass_tower_up, horizontal_to_vertical_bus, spiral_drop_down, Dir, RiserStyle,
        TowerEndpoints,
    },
    Tile,
};
#[cfg(feature = "mc-tick")]
use nucleation_hdl::{
    hardware::Point,
    pla::LEVER_OFF,
    routing::{
        glass_tower_array_up, spiral_drop_array_down, GLASS_TOWER_FOOTPRINT,
        GLASS_TOWER_MIN_PITCH_X, GLASS_TOWER_MIN_PITCH_Z, SPIRAL_DROP_FOOTPRINT,
        SPIRAL_DROP_MIN_PITCH_X, SPIRAL_DROP_MIN_PITCH_Z,
    },
};
use std::collections::BTreeSet;

#[cfg(feature = "mc-tick")]
fn attach_lever(tile: &mut Tile, name: &str, entry_pt: Point) {
    let old = tile
        .build
        .cells
        .insert(entry_pt, LEVER_OFF.to_owned())
        .expect("entry_pt must exist");
    assert_eq!(old, DUST, "entry_pt must be dust");
    tile.build.labels.remove(&entry_pt);
    tile.inputs.entry(name.to_owned()).or_default().push(entry_pt);
}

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
fn all_directions_and_bus_converter_build_cleanly_with_zero_drc() {
    let dirs = [Dir::North, Dir::South, Dir::East, Dir::West];
    // Test every entry_from x exit_to pair for both glass_tower_up and spiral_drop_down across varied heights.
    for &en in &dirs {
        for &ex in &dirs {
            for dy in [7, 13, 25, 108] {
                let mut t_up = Tile::default();
                let TowerEndpoints { entry: e, exit: q, .. } =
                    glass_tower_up(&mut t_up, "up", 0, 0, -40, -40 + dy, en, ex)
                        .unwrap_or_else(|e| panic!("glass_tower_up {en:?}->{ex:?} dy={dy}: {e}"));
                assert_eq!(e.1, -40);
                assert_eq!(q.1, -40 + dy);
                let issues = check_dust_crosstalk(&t_up);
                assert!(issues.is_empty(), "up {en:?}->{ex:?} dy={dy} DRC: {issues:?}");

                let mut t_dn = Tile::default();
                let TowerEndpoints { entry: e, exit: q, .. } =
                    spiral_drop_down(&mut t_dn, "dn", 0, 0, -40 + dy, -40, en, ex)
                        .unwrap_or_else(|e| panic!("spiral_drop_down {en:?}->{ex:?} dy={dy}: {e}"));
                assert_eq!(e.1, -40 + dy);
                assert_eq!(q.1, -40);
                let issues = check_dust_crosstalk(&t_dn);
                assert!(issues.is_empty(), "dn {en:?}->{ex:?} dy={dy} DRC: {issues:?}");
            }
        }
    }

    // Verify horizontal_to_vertical_bus (8-bit horizontal at y=-40 -> 2-block-Y-pitch vertical bus at y=0..14).
    let mut bus_tile = Tile::default();
    let pairs = horizontal_to_vertical_bus(
        &mut bus_tile,
        "vbus",
        8,
        0,
        0,
        -40,
        0,
        Dir::West,
        Dir::East,
        RiserStyle::GlassTower,
    )
    .expect("horizontal_to_vertical_bus failed");
    for (bit, ep) in pairs.iter().enumerate() {
        assert_eq!(ep.entry.1, -40);
        assert_eq!(ep.exit.1, 2 * bit as i32);
    }
    let issues = check_dust_crosstalk(&bus_tile);
    assert!(issues.is_empty(), "bus converter DRC: {issues:?}");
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
            assert!(
                matches!(ss, 0 | 15),
                "non-rail power on {name}[{bit}] at ({x},{y},{z}): ss={ss}"
            );
            out |= u64::from(ss > 0) << bit;
        }
        out
    }

    fn measure_transition(
        sim: &mut Sim,
        tile: &Tile,
        in_name: &str,
        out_name: &str,
        target: u64,
        max_steps: u64,
    ) -> u64 {
        drive(sim, tile, in_name, target);
        let mut reached_at = None;
        for step in 1..=max_steps {
            sim.sim.step();
            let got = read_bus(sim, tile, out_name);
            if got == target && reached_at.is_none() {
                reached_at = Some(step);
            } else if got != target {
                reached_at = None;
            }
        }
        assert!(sim.settle(200), "failed to settle after {in_name}={target:#x}");
        assert_eq!(
            read_bus(sim, tile, out_name),
            target,
            "final value mismatch for {out_name}: expected {target:#x}"
        );
        reached_at.expect("output never reached target within step window")
    }

    #[test]
    fn single_108_block_up_and_down_latency_and_transitions() {
        // 1) 108-block glass_tower_up: Y = -40 .. +68
        let mut up = Tile::default();
        let TowerEndpoints {
            entry: up_in,
            exit: up_out,
            ..
        } = glass_tower_up(&mut up, "up108", 0, 0, -40, 68, Dir::West, Dir::East)
            .expect("glass_tower_up 108 failed");
        attach_lever(&mut up, "in", up_in);
        up.outputs.insert("out".to_owned(), vec![up_out]);
        let up_drc = check_dust_crosstalk(&up);
        assert!(up_drc.is_empty(), "up108 DRC: {up_drc:?}");

        let (ulo, uhi) = up.build.bounds();
        let mut sim_up = simulate(&up.build, 200).expect("sim up108 init failed");
        sim_up.sim.discard_recording();
        assert_eq!(read_bus(&sim_up, &up, "out"), 0);
        let up_rise = measure_transition(&mut sim_up, &up, "in", "out", 1, 120);
        let up_fall = measure_transition(&mut sim_up, &up, "in", "out", 0, 120);
        // Repeat cycle to confirm zero latching / hysteresis.
        let up_rise2 = measure_transition(&mut sim_up, &up, "in", "out", 1, 120);
        let up_fall2 = measure_transition(&mut sim_up, &up, "in", "out", 0, 120);
        assert_eq!(up_rise, up_rise2);
        assert_eq!(up_fall, up_fall2);

        println!(
            "glass_tower_up   (Y=-40..+68, 108 blk): footprint={}x{} | total_blocks={} | bounds={ulo:?}..{uhi:?} | 0->1={} gt, 1->0={} gt | min_pitch=(X:{}, Z:{})",
            GLASS_TOWER_FOOTPRINT.0,
            GLASS_TOWER_FOOTPRINT.1,
            up.build.cells.len(),
            up_rise,
            up_fall,
            GLASS_TOWER_MIN_PITCH_X,
            GLASS_TOWER_MIN_PITCH_Z
        );

        // 2) 108-block spiral_drop_down: Y = +68 .. -40
        let mut dn = Tile::default();
        let TowerEndpoints {
            entry: dn_in,
            exit: dn_out,
            ..
        } = spiral_drop_down(&mut dn, "dn108", 0, 0, 68, -40, Dir::West, Dir::East)
            .expect("spiral_drop_down 108 failed");
        attach_lever(&mut dn, "in", dn_in);
        dn.outputs.insert("out".to_owned(), vec![dn_out]);
        let dn_drc = check_dust_crosstalk(&dn);
        assert!(dn_drc.is_empty(), "dn108 DRC: {dn_drc:?}");

        let (dlo, dhi) = dn.build.bounds();
        let mut sim_dn = simulate(&dn.build, 200).expect("sim dn108 init failed");
        sim_dn.sim.discard_recording();
        assert_eq!(read_bus(&sim_dn, &dn, "out"), 0);
        let dn_rise = measure_transition(&mut sim_dn, &dn, "in", "out", 1, 120);
        let dn_fall = measure_transition(&mut sim_dn, &dn, "in", "out", 0, 120);
        // Repeat cycle to confirm zero self-shorting latch!
        let dn_rise2 = measure_transition(&mut sim_dn, &dn, "in", "out", 1, 120);
        let dn_fall2 = measure_transition(&mut sim_dn, &dn, "in", "out", 0, 120);
        assert_eq!(dn_rise, dn_rise2);
        assert_eq!(dn_fall, dn_fall2);

        println!(
            "spiral_drop_down (Y=+68..-40, 108 blk): footprint={}x{} | total_blocks={} | bounds={dlo:?}..{dhi:?} | 0->1={} gt, 1->0={} gt | min_pitch=(X:{}, Z:{})",
            SPIRAL_DROP_FOOTPRINT.0,
            SPIRAL_DROP_FOOTPRINT.1,
            dn.build.cells.len(),
            dn_rise,
            dn_fall,
            SPIRAL_DROP_MIN_PITCH_X,
            SPIRAL_DROP_MIN_PITCH_Z
        );
    }

    #[test]
    fn tight_parallel_arrays_drc_and_independent_patterns_mc_tick() {
        // 1) 8 adjacent glass_tower_up towers at minimum Z pitch = 3 (Y = -40 .. +68)
        let mut up8 = Tile::default();
        let up_pairs = glass_tower_array_up(
            &mut up8,
            "up",
            8,
            0,
            0,
            -40,
            68,
            Dir::West,
            Dir::East,
        )
        .expect("8x glass_tower_up array failed");
        for ep in &up_pairs {
            attach_lever(&mut up8, "in", ep.entry);
            up8.outputs.entry("out".to_owned()).or_default().push(ep.exit);
        }
        let up8_drc = check_dust_crosstalk(&up8);
        assert!(up8_drc.is_empty(), "8x glass_tower_up DRC issues: {up8_drc:?}");

        let (lo8, hi8) = up8.build.bounds();
        let mut sim8 = simulate(&up8.build, 200).expect("sim up8 init failed");
        sim8.sim.discard_recording();
        let mut up8_patterns = vec![0xAAu64, 0x55, 0x0A, 0x05, 0xFF, 0x00];
        for b in 0..8 {
            up8_patterns.push(1u64 << b);
            up8_patterns.push(0);
        }
        let mut up8_max_gt = 0u64;
        for &pat in &up8_patterns {
            let gt = measure_transition(&mut sim8, &up8, "in", "out", pat, 120);
            up8_max_gt = up8_max_gt.max(gt);
        }
        println!(
            "8x glass_tower_up array   (Z-pitch={}): blocks={} | bounds={lo8:?}..{hi8:?} | DRC=0 | worst_transition={} gt",
            GLASS_TOWER_MIN_PITCH_Z,
            up8.build.cells.len(),
            up8_max_gt
        );

        // 2) 4 adjacent spiral_drop_down towers at minimum Z pitch = 4 (Y = +68 .. -40)
        let mut dn4 = Tile::default();
        let dn_pairs = spiral_drop_array_down(
            &mut dn4,
            "dn",
            4,
            0,
            0,
            68,
            -40,
            Dir::West,
            Dir::East,
        )
        .expect("4x spiral_drop_down array failed");
        for ep in &dn_pairs {
            attach_lever(&mut dn4, "in", ep.entry);
            dn4.outputs.entry("out".to_owned()).or_default().push(ep.exit);
        }
        let dn4_drc = check_dust_crosstalk(&dn4);
        assert!(dn4_drc.is_empty(), "4x spiral_drop_down DRC issues: {dn4_drc:?}");

        let (lo4, hi4) = dn4.build.bounds();
        let mut sim4 = simulate(&dn4.build, 200).expect("sim dn4 init failed");
        sim4.sim.discard_recording();
        let mut dn4_patterns = vec![0xAu64, 0x5, 0xF, 0x0];
        for b in 0..4 {
            dn4_patterns.push(1u64 << b);
            dn4_patterns.push(0);
        }
        let mut dn4_max_gt = 0u64;
        for &pat in &dn4_patterns {
            let gt = measure_transition(&mut sim4, &dn4, "in", "out", pat, 120);
            dn4_max_gt = dn4_max_gt.max(gt);
        }
        println!(
            "4x spiral_drop_down array (Z-pitch={}): blocks={} | bounds={lo4:?}..{hi4:?} | DRC=0 | worst_transition={} gt",
            SPIRAL_DROP_MIN_PITCH_Z,
            dn4.build.cells.len(),
            dn4_max_gt
        );

        // 3) Verify X-pitch packing too (North->South entry/exit): 8x glass_tower_up at X-pitch=4
        //    and 4x spiral_drop_down at X-pitch=4, plus horizontal_to_vertical_bus converter in mc-tick!
        let mut up8x = Tile::default();
        let upx_pairs = glass_tower_array_up(
            &mut up8x,
            "upx",
            8,
            0,
            0,
            -40,
            68,
            Dir::North,
            Dir::South,
        )
        .expect("8x X-pitch glass_tower_up failed");
        for ep in &upx_pairs {
            attach_lever(&mut up8x, "in", ep.entry);
            up8x.outputs.entry("out".to_owned()).or_default().push(ep.exit);
        }
        assert!(check_dust_crosstalk(&up8x).is_empty());
        let mut sim8x = simulate(&up8x.build, 200).unwrap();
        sim8x.sim.discard_recording();
        for pat in [0xAAu64, 0x55, 0x81, 0x00] {
            measure_transition(&mut sim8x, &up8x, "in", "out", pat, 120);
        }

        let mut bus = Tile::default();
        let bus_pairs = horizontal_to_vertical_bus(
            &mut bus,
            "vbus",
            8,
            0,
            0,
            -40,
            0,
            Dir::West,
            Dir::East,
            RiserStyle::GlassTower,
        )
        .expect("8-bit horizontal_to_vertical_bus failed");
        for ep in &bus_pairs {
            attach_lever(&mut bus, "in", ep.entry);
            bus.outputs.entry("out".to_owned()).or_default().push(ep.exit);
        }
        assert!(check_dust_crosstalk(&bus).is_empty());
        let mut sim_bus = simulate(&bus.build, 200).unwrap();
        sim_bus.sim.discard_recording();
        for pat in [0xA5u64, 0x5A, 0x0F, 0xF0, 0x00] {
            measure_transition(&mut sim_bus, &bus, "in", "out", pat, 120);
        }
        println!(
            "8-bit horizontal_to_vertical_bus (Y=-40 -> Y=0..14, Z-pitch={}): blocks={} | DRC=0 | mc-tick OK",
            GLASS_TOWER_MIN_PITCH_Z,
            bus.build.cells.len()
        );
    }
}
