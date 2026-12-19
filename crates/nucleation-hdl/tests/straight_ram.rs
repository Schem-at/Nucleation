//! Check the selector contacts, capture windows and actual returned data.
#![cfg(feature = "mc-tick")]
use nucleation_hdl::{
    hardware::straight_ram::straight_ram,
    verify::{simulate, Sim},
    Tile,
};

fn drive(tile: &Tile, sim: &mut Sim, port: &str, value: u64) {
    for (i, &(x, y, z)) in tile.inputs[port].iter().enumerate() {
        if sim.powered(x, y, z).unwrap() != (value & (1 << i) != 0) {
            sim.use_block(x, y, z);
        }
    }
}
fn output(tile: &Tile, sim: &Sim) -> u64 {
    tile.outputs["q0"]
        .iter()
        .enumerate()
        .map(|(i, &(x, y, z))| (sim.on(x, y, z) as u64) << i)
        .sum()
}

#[test]
fn only_address_literals_use_torches() {
    assert!(straight_ram(9, 1).is_err() && straight_ram(4, 65).is_err());
    let tile = straight_ram(5, 32).unwrap();
    let cells = &tile.build.cells;
    assert!(!cells
        .values()
        .any(|s| s.starts_with("minecraft:redstone_torch[")));
    // Each address bit has 16 high literals per plane. Write additionally
    // checks enable and the edge pulse. No torches appear in the data stack.
    let torches: Vec<_> = cells
        .iter()
        .filter(|(_, s)| s.starts_with("minecraft:redstone_wall_torch["))
        .collect();
    assert_eq!(torches.len(), 32 * (5 + 2));
    assert!(torches.iter().all(|(p, _)| p.1 < 0));
    // All 33 Z planes in the core are occupied on every bit slice.
    // Data at 0,16,32 and returns at 8,24 bound the four mirrored rows.
    let (lo, hi) = tile.build.bounds();
    assert_eq!((hi.0 - lo.0 + 1, hi.2 - lo.2 + 1), (40, 40));
    for z in 0..=32 {
        assert!(cells.contains_key(&(4, 0, z)), "empty plane at z={z}");
    }
    for (input, sign) in [(0, 1), (16, -1), (16, 1), (32, -1)] {
        for col in 0..8 {
            let x = 4 * (1 + col);
            for (dx, z) in [(-2, input + sign * 2), (2, input + sign * 6)] {
                for y in (0..64).step_by(2) {
                    assert!(cells[&(x + dx, y, z)].starts_with("minecraft:redstone_wire"));
                    assert!(cells[&(x + dx / 2, y, z)].starts_with("minecraft:repeater"));
                }
                assert!(!cells.contains_key(&(x + dx, 63, z)));
            }
        }
    }
}

#[test]
fn independent_read_and_write_and_held_clock() {
    let t = straight_ram(5, 32).unwrap();
    let s = &mut simulate(&t.build, 200).unwrap();
    s.sim.discard_recording();
    for (a, data) in [(0, 0x80000001), (31, 0xffffffff), (16, 0xaaaaaaaa), (31, 0)] {
        drive(&t, s, "read_addr0", 0);
        drive(&t, s, "write_addr", a);
        drive(&t, s, "data", data);
        drive(&t, s, "enable", 1);
        s.run_gt(60);
        drive(&t, s, "clk", 1);
        let mut opens = [0; 32];
        for tick in 1..=60 {
            s.run_gt(1);
            for (i, count) in opens.iter_mut().enumerate() {
                let x = 4 * (1 + a as i32 % 8);
                let z = [2, 14, 18, 30][a as usize / 8];
                if s.block(x, 2 * i as i32, z).contains("locked=false") {
                    *count += 1;
                    assert!(tick < 48);
                }
            }
        }
        assert_eq!(opens, [6; 32]);
        assert_eq!(output(&t, s), 0x80000001);
        drive(&t, s, "data", data ^ 0xffffffff);
        drive(&t, s, "read_addr0", a);
        s.run_gt(60);
        assert_eq!(output(&t, s), data);
        drive(&t, s, "clk", 0);
        drive(&t, s, "enable", 0);
        s.run_gt(40);
        drive(&t, s, "clk", 1);
        s.run_gt(60);
        assert_eq!(output(&t, s), data);
        drive(&t, s, "clk", 0);
        s.run_gt(20);
    }
}

#[test]
fn high_address_refreshes_keep_near_and_far_words_separate() {
    for bits in 6..=8 {
        let t = straight_ram(bits, 1).unwrap();
        let s = &mut simulate(&t.build, 200).unwrap();
        s.sim.discard_recording();
        drive(&t, s, "write_addr", (1 << bits) - 1);
        drive(&t, s, "data", 1);
        drive(&t, s, "enable", 1);
        s.run_gt(80);
        drive(&t, s, "clk", 1);
        s.run_gt(80);
        assert_eq!(output(&t, s), 0);
        drive(&t, s, "read_addr0", (1 << bits) - 1);
        s.run_gt(80);
        assert_eq!(output(&t, s), 1);
    }
}

#[test]
fn adjacent_words_share_rails_without_backfeeding() {
    let t = straight_ram(5, 8).unwrap();
    let s = &mut simulate(&t.build, 180).unwrap();
    s.sim.discard_recording();
    drive(&t, s, "enable", 1);
    for (a, data) in [(0, 0x11), (8, 0x22), (16, 0x44), (24, 0x88), (8, 0)] {
        drive(&t, s, "write_addr", a);
        drive(&t, s, "data", data);
        s.run_gt(50);
        drive(&t, s, "clk", 1);
        s.run_gt(50);
        drive(&t, s, "clk", 0);
        s.run_gt(20);
    }
    for (a, want) in [(24, 0x88), (16, 0x44), (8, 0), (0, 0x11)] {
        drive(&t, s, "read_addr0", a);
        s.run_gt(55);
        assert_eq!(output(&t, s), want);
    }
}
