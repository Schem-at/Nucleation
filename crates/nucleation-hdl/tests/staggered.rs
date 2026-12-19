//! Exercise physical pins, including transient faults and closed-word isolation.
#![cfg(feature = "mc-tick")]

use nucleation_hdl::{
    hardware::staggered::{spiral_decoder, staggered_bank},
    verify::{simulate, Sim},
    Tile,
};

fn drive(s: &mut Sim, t: &Tile, n: &str, v: u32) {
    for (i, &(x, y, z)) in t.inputs[n].iter().enumerate() {
        if s.powered(x, y, z) != Some(v & (1 << i) != 0) {
            s.use_block(x, y, z);
        }
    }
}
fn read(s: &Sim, t: &Tile, n: &str) -> u32 {
    t.outputs[n]
        .iter()
        .enumerate()
        .map(|(j, &(x, y, z))| u32::from(s.powered(x, y, z).unwrap_or_else(|| s.on(x, y, z))) << j)
        .sum()
}
#[test]
fn all_address_transitions() {
    let t = spiral_decoder();
    assert_eq!(t.outputs["reject"].len(), 31);
    assert!(!t.build.cells.values().any(|b| b.contains("glass")));
    let mut s = simulate(&t.build, 100).unwrap();
    s.sim.discard_recording();
    let mut worst = 0;
    let mut overlaps = 0;
    for from in 0..32 {
        for to in 0..32 {
            drive(&mut s, &t, "address", from);
            s.run_gt(20);
            let mask = 0x7fff_ffff;
            let mut prev = read(&s, &t, "reject") ^ mask;
            assert_eq!(prev, (1u32 << from) >> 1);
            drive(&mut s, &t, "address", to);
            let mut overlap = false;
            for tick in 1..=20 {
                s.run_gt(1);
                let pick = read(&s, &t, "reject") ^ mask;
                if pick != prev {
                    worst = worst.max(tick);
                }
                let allowed = ((1u32 << from) >> 1) | ((1u32 << to) >> 1);
                assert_eq!(
                    pick & !allowed,
                    0,
                    "third address on {from} -> {to} at tick {tick}"
                );
                overlap |= pick.count_ones() > 1;
                prev = pick;
            }
            assert_eq!(prev, (1u32 << to) >> 1, "{from} -> {to}");
            overlaps += usize::from(overlap);
        }
    }
    // Upper bounds from the isolated reference decoder. A shorter
    // settling time or fewer overlaps are both improvements.
    assert!(overlaps <= 390);
    assert!(worst <= 12);
}

#[test]
fn holds_all_unselected_words_and_synchronizes_both_edges() {
    assert!(staggered_bank(0).is_err() && staggered_bank(9).is_err());
    for bits in 1..=8 {
        let t = staggered_bank(bits).unwrap();
        let mut s = simulate(&t.build, 100).unwrap();
        s.sim.discard_recording();
        let mask = (1 << bits) - 1;
        let mut expected = [0; 6];
        let count = if bits == 8 { 256 } else { 4 };
        for n in 0..count {
            for addr in [1, 6, 2, 5, 0, 4, 3, 7] {
                let data = ((n * 101 + addr * 59) ^ 0xaa) & mask;
                drive(&mut s, &t, "address", addr);
                drive(&mut s, &t, "data", data);
                s.run_gt(12);
                assert_eq!(read(&s, &t, "select"), 0);
                drive(&mut s, &t, "write", 1);
                let selected = ((1 << addr) >> 1) & 63;
                for tick in 1..=24 {
                    s.run_gt(1);
                    if tick == 12 {
                        drive(&mut s, &t, "write", 0);
                    }
                    if tick == 12 && selected != 0 {
                        expected[(addr - 1) as usize] = data;
                    }
                    let gate = if (4..16).contains(&tick) { selected } else { 0 };
                    assert_eq!(
                        read(&s, &t, "select"),
                        gate,
                        "bits={bits} addr={addr} data={data} t={tick}"
                    );
                    if n < 4 || tick == 24 {
                        for (i, &want) in expected.iter().enumerate() {
                            let name = format!("q{}", i + 1);
                            assert_eq!(
                                read(&s, &t, &name),
                                want,
                                "width={bits} addr={addr} data={data} t={tick} {name}"
                            );
                            if n < 4 {
                                for &(x, y, z) in &t.outputs[&name] {
                                    let open = addr == i as u32 + 1 && (10..22).contains(&tick);
                                    assert_eq!(
                                        s.block(x, y, z).contains("locked=false"),
                                        open,
                                        "width={bits} addr={addr} t={tick} {name} y={y}"
                                    );
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}
