//! Electrical and spatial tests for the mirrored decoder.
#![cfg(feature = "mc-tick")]
use nucleation_hdl::{
    hardware::straight::{mirrored_decoder, mirrored_rom},
    verify::simulate,
};
#[test]
fn every_word_is_selectable_across_refresh_boundaries() {
    assert!(mirrored_decoder(3).is_err() && mirrored_decoder(9).is_err());
    for bits in 4..=8 {
        let tile = mirrored_decoder(bits).unwrap();
        let outputs = &tile.outputs["reject"];
        assert_eq!(outputs.len(), 1 << bits);
        let mut sim = simulate(&tile.build, 120).unwrap();
        sim.sim.discard_recording();
        let mut prev = 0;
        let mut worst = 0;
        for k in 0..outputs.len() {
            let address = (k * 197 + 165) % outputs.len();
            for (i, &(x, y, z)) in tile.inputs["address"].iter().enumerate() {
                if (prev ^ address) & (1 << i) != 0 {
                    sim.use_block(x, y, z);
                }
            }
            let mut final_start = 0;
            for tick in 1..=24 {
                sim.run_gt(1);
                let ok = outputs.iter().enumerate().all(|(n, &(x, y, z))| {
                    let v = sim.power(x, y, z);
                    v >= 0 && ((v == 0) == (n == address))
                });
                if !ok {
                    final_start = 0;
                } else if final_start == 0 {
                    final_start = tick;
                }
            }
            if final_start == 0 {
                let picks: Vec<_> = outputs
                    .iter()
                    .enumerate()
                    .filter_map(|(i, &(x, y, z))| (!sim.on(x, y, z)).then_some(i))
                    .collect();
                panic!("{bits} bit address {address} selected {picks:?}");
            }
            worst = worst.max(final_start);
            prev = address;
        }
        println!(
            "{bits} bit {:?} {} blocks, worst {worst} gt",
            tile.build.bounds(),
            tile.build.cells.len()
        );
        assert!(worst <= 20);
    }
}

#[test]
fn rom_reads_the_physical_return_bus() {
    assert!(mirrored_rom(4, 8, &[256]).is_err());
    assert!(mirrored_rom(4, 32, &[0; 17]).is_err());
    assert!(mirrored_rom(8, 65, &[]).is_err());
    for (bits, width) in [(4, 1), (4, 7), (4, 16), (5, 32), (4, 64), (8, 8)] {
        let n = 1usize << bits;
        let mask = u64::MAX >> (64 - width);
        let mut words: Vec<_> = (0..n - 1)
            .map(|i| ((i as u64).wrapping_mul(0x9e3779b97f4a7c15)) & mask)
            .collect();
        words[1] = mask;
        words[2] = 1 << (width - 1);
        let tile = mirrored_rom(bits, width, &words).unwrap();
        assert_eq!(tile.outputs["q"].len(), width);
        assert_eq!(tile.inputs.len(), 1);
        let mut sim = simulate(&tile.build, 120).unwrap();
        sim.sim.discard_recording();
        let mut prev = 0;
        for address in (0..n).filter(|&a| bits < 8 || a % 16 == 0 || a % 16 == 15 || a <= 2) {
            for (i, &(x, y, z)) in tile.inputs["address"].iter().enumerate() {
                if (prev ^ address) & (1 << i) != 0 {
                    sim.use_block(x, y, z);
                }
            }
            sim.run_gt(72);
            let q = tile.outputs["q"]
                .iter()
                .enumerate()
                .fold(0u64, |v, (i, &(x, y, z))| {
                    v | ((sim.on(x, y, z) as u64) << i)
                });
            let want = words.get(address).copied().unwrap_or_default();
            assert_eq!(
                q, want,
                "{bits} x {width} addr {address} q {q:x} want {want:x}"
            );
            prev = address;
        }
    }
}

/// Full-depth timing study. Run the release test with --ignored --nocapture.
#[test]
#[ignore = "large physical memories, use release mode"]
fn full_depth_wide_words() {
    for width in [16, 32] {
        let mask = (1u64 << width) - 1;
        let words: Vec<_> = (0..256)
            .map(|a| (a * 0x9e3779b9u64 ^ 0xa55aa55a) & mask)
            .collect();
        let tile = mirrored_rom(8, width, &words).unwrap();
        let mut sim = simulate(&tile.build, 160).unwrap();
        sim.sim.discard_recording();
        let mut prev = 0;
        let mut worst = 0;
        let mut largest_spread = 0;
        for step in 0..256 {
            let addr = (step * 197 + 165) % 256;
            for (i, &(x, y, z)) in tile.inputs["address"].iter().enumerate() {
                if (prev ^ addr) & (1 << i) != 0 {
                    sim.use_block(x, y, z);
                }
            }
            let mut q = words[prev];
            let mut edges = vec![0; width];
            for tick in 1..=72 {
                sim.run_gt(1);
                for (i, &(x, y, z)) in tile.outputs["q"].iter().enumerate() {
                    if sim.on(x, y, z) != (q & (1 << i) != 0) {
                        edges[i] = tick;
                        q ^= 1 << i;
                    }
                }
            }
            assert_eq!(q, words[addr], "width {width} address {addr}");
            let last = *edges.iter().max().unwrap();
            let first = edges
                .iter()
                .copied()
                .filter(|&t| t > 0)
                .min()
                .unwrap_or(last);
            worst = worst.max(last);
            largest_spread = largest_spread.max(last - first);
            prev = addr;
        }
        println!("256 x {width}, {} blocks {:?}, last edge {worst} gt, maximum spread of final edges {largest_spread} gt",tile.build.cells.len(),tile.build.bounds());
    }
}
