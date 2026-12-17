use super::*;
use crate::verify::{simulate, Sim};

struct Harness {
    t: Tile,
    s: Sim,
}
impl Harness {
    fn new(w: usize, d: usize, r: usize, rom: Option<&[Vec<bool>]>) -> Self {
        Self::from_tile(generate(w, d, r, rom, Packing::Standard).unwrap())
    }
    fn from_tile(t: Tile) -> Self {
        let mut s = simulate(&t.build, 1000).unwrap();
        s.sim.discard_recording();
        Self { t, s }
    }
    fn set(&mut self, port: &str, value: usize) {
        if let Some(p) = self.t.inputs.get(port) {
            for (i, &(x, y, z)) in p.iter().enumerate() {
                if self.s.powered(x, y, z).unwrap() != (value >> i & 1 == 1) {
                    self.s.use_block(x, y, z);
                }
            }
        } else {
            assert_eq!(value, 0);
        }
    }
    fn out(&self, port: &str) -> usize {
        self.t.outputs[port]
            .iter()
            .enumerate()
            .map(|(i, &(x, y, z))| (self.s.on(x, y, z) as usize) << i)
            .sum()
    }
    fn settle(&mut self) {
        assert!(self.s.settle(1000));
    }
    fn write(&mut self, addr: usize, word: usize) {
        self.set("data", word);
        self.set("write_addr", addr);
        self.set("enable", 1);
        self.settle();
        self.set("clk", 1);
        self.settle();
        self.set("clk", 0);
        self.settle();
    }
}
#[test]
fn bounds() {
    for (w, d, r) in [(65, 4, 1), (8, 257, 1), (4, 2, 3), (1, 0, 1)] {
        assert!(matches!(
            generate(w, d, r, None, Packing::Standard),
            Err(HdlError::Unsupported(_))
        ));
    }
}

#[test]
fn register_without_address() {
    let mut h = Harness::new(8, 1, 1, None);
    assert_eq!(h.t.inputs.len(), 3);
    for b in [255, 0, 85, 170] {
        h.write(0, b);
        assert_eq!(h.out("q0"), b);
    }
}

#[test]
fn dual_rom_and_missing_address() {
    let words = [0x11, 0x3e, 0xe7, 0];
    let bits: Vec<Vec<_>> = words[..3]
        .iter()
        .map(|v| (0..8).map(|i| v >> i & 1 != 0).collect())
        .collect();
    let mut h = Harness::new(8, 3, 2, Some(&bits));
    for a in 0..4 {
        h.set("read_addr0", a);
        h.set("read_addr1", 3 - a);
        h.settle();
        assert_eq!((h.out("q0"), h.out("q1")), (words[a], words[3 - a]));
    }
}

#[test]
fn two_word_bank_reads_only_the_selected_bit() {
    let mut h = Harness::new(1, 2, 2, None);
    h.write(0, 1);
    for a in 0..2 {
        h.set("read_addr0", a);
        h.set("read_addr1", 1 - a);
        h.settle();
        assert_eq!((h.out("q0"), h.out("q1")), (1 - a, a));
    }
}

#[test]
fn bank_independent_reads_and_strobe_closure() {
    for w in [8, 16] {
        let mut h = Harness::new(w, 4, 2, None);
        for name in ["data", "q0", "q1"] {
            let points = h.t.inputs.get(name).unwrap_or_else(|| &h.t.outputs[name]);
            assert!(points.windows(2).all(|p| p[1].1 - p[0].1 == 2));
        }
        let words = [0x1122, 0xf03b, 0x4142, 0xeeff].map(|b| b & ((1 << w) - 1));
        for (a, &word) in words.iter().enumerate() {
            h.set("read_addr0", a);
            h.set("data", word);
            h.set("write_addr", a);
            h.set("enable", 1);
            h.s.run_gt(8); // setup
            h.set("clk", 1);
            h.s.run_gt(if w == 8 { 22 } else { 26 });
            // Change both data and destination with the clock still high.
            h.set("write_addr", 3 - a);
            h.set("data", 0);
            h.settle();
            assert_eq!(h.out("q0"), word);
            h.set("clk", 0);
            h.settle();
        }
        h.set("enable", 0);
        h.settle();
        h.set("clk", 1);
        h.settle();
        h.set("clk", 0);
        h.settle();
        for a in 0..4 {
            for b in 0..4 {
                h.set("read_addr0", a);
                h.set("read_addr1", b);
                h.settle();
                assert_eq!((h.out("q0"), h.out("q1")), (words[a], words[b]));
            }
        }
    }
}

#[test]
fn large_word_and_unused_write_address() {
    let mut h = Harness::new(32, 3, 1, None);
    let words = [0x7fff_ffff, 0xf002_0001, 0xc5c5_a5a5, 0];
    for (addr, value) in words.into_iter().enumerate() {
        h.write(addr, if addr == 3 { usize::MAX } else { value });
    }
    for (addr, value) in words.into_iter().enumerate() {
        h.set("read_addr0", addr);
        h.settle();
        assert_eq!(h.out("q0"), value);
    }
}

#[test]
#[ignore = "full 256-word physical RAM, run with --release"]
fn all_addresses() {
    let mut h = Harness::new(8, 256, 1, None);
    let byte = |a: usize| (113 * (a + 1)) & 255;
    for a in 0..256 {
        h.write(a, byte(a));
    }
    h.set("data", 0);
    for a in (0..256).rev() {
        h.set("read_addr0", a);
        h.settle();
        assert_eq!(h.out("q0"), byte(a), "address {a}");
    }
}

#[test]
fn wide_parallel_taps_keep_the_lock_signal_out_of_the_lamp() {
    // Every sixth step above bit 7 has a repeater detour beside
    // the readout. Check the actual load in both states at each height.
    let mut t = generate(32, 3, 0, None, Packing::Standard).unwrap();
    for &(x, y, z) in t.outputs.values().flatten() {
        assert!(t
            .build
            .cells
            .insert((x, y, z + 1), "minecraft:redstone_lamp[lit=false]".into())
            .is_none());
    }
    let mut h = Harness {
        s: simulate(&t.build, 1000).unwrap(),
        t,
    };
    let mut rows = [0; 3];
    for addr in [0, 1, 2, 1, 0, 2] {
        rows[addr] ^= 0xffff_ffff;
        h.write(addr, rows[addr]);
        for (j, &expected) in rows.iter().enumerate() {
            let q = format!("q{j}");
            assert_eq!(h.out(&q), expected);
            for (i, &(x, y, z)) in h.t.outputs[&q].iter().enumerate() {
                let lit = expected >> i & 1 != 0;
                assert_eq!(
                    h.s.block(x, y, z + 1),
                    format!("minecraft:redstone_lamp[lit={lit}]"),
                    "word {j} bit {i}"
                );
            }
        }
    }
}

// Probe the actual latches on both sides of the input bus. Reading one
// parity while rewriting the other also checks the select underpass.
#[test]
fn interleaved_words_keep_independent_read_and_write_addresses() {
    let mut h = Harness::from_tile(generate(8, 32, 1, None, Packing::Interleaved).unwrap());
    let mut words = [0; 32];
    for (a, value) in [
        (0, 0xff),
        (1, 0x55),
        (31, 0x81),
        (30, 0xa5),
        (12, 1),
        (13, 2),
        (14, 4),
        (0, 0),
        (1, 0xaa),
        (31, 0),
    ] {
        let opposite = a ^ 1;
        h.set("read_addr0", opposite);
        h.write(a, value);
        words[a] = value;
        assert_eq!(h.out("q0"), words[opposite]);
        h.set("read_addr0", a);
        h.settle();
        assert_eq!(h.out("q0"), value);
        for (word, &expected) in words.iter().enumerate() {
            let z = if word.is_multiple_of(2) { 2 } else { -2 };
            for bit in 0..8 {
                assert_eq!(
                    h.s.powered(2 * word as i32, 2 * bit, z),
                    Some(expected >> bit & 1 != 0),
                    "word {word} bit {bit}"
                );
            }
        }
    }
}

// Exercise both physical copies at the minimum setup and hold margins.
// Checking only the read buses after a later write could hide a bad copy.
#[test]
fn packed_register_files_capture_once_and_keep_both_copies_in_sync() {
    for (packing, width, depth) in [
        (Packing::Compact, 1, 1),
        (Packing::Compact, 3, 7),
        (Packing::Compact, 8, 16),
        (Packing::Folded, 1, 1),
        (Packing::Folded, 3, 5), // Last word reached without restoration.
        (Packing::Folded, 4, 6), // First word needs one data repeater.
        (Packing::Folded, 8, 16),
    ] {
        let mut h = Harness::from_tile(generate(width, depth, 2, None, packing).unwrap());
        let count = depth.next_power_of_two();
        let span = if packing == Packing::Folded {
            (depth - 1) as u64
        } else {
            0
        };
        let setup = 4 + 2 * u64::from(count.ilog2()).div_ceil(2);
        let mask = (1usize << width) - 1;
        let mut words = vec![0; count];
        for step in 0..3 * count {
            let a = step % count;
            let b = count - 1 - a;
            let enabled = step < 2 * count;
            let pattern = if step / count == 1 { 0xaa } else { 0x55 };
            let data = ((a * 113) ^ pattern) & mask;
            h.set("data", data);
            h.s.run_gt(2 * (span / 5));
            h.set("write_addr", a);
            h.set("enable", enabled as usize);
            h.set("read_addr0", a);
            h.set("read_addr1", b);
            h.s.run_gt(setup);
            h.set("clk", 1);
            h.s.run_gt(22);
            if enabled && a < depth {
                words[a] = data;
            }
            // Move the writer to the opposite read address while still high.
            h.set("write_addr", b);
            h.set("enable", (!enabled) as usize);
            h.s.run_gt(2 * span.div_ceil(4));
            h.set("data", data ^ mask);
            h.settle();
            assert_eq!((h.out("q0"), h.out("q1")), (words[a], words[b]));
            for (word, &expected) in words.iter().take(depth).enumerate() {
                for bit in 0..width {
                    for z in [2, -2] {
                        assert_eq!(
                            h.s.powered(3 * word as i32, 2 * bit as i32, z),
                            Some(expected >> bit & 1 != 0),
                            "step {step}, word {word}, bit {bit}, Z={z}"
                        );
                    }
                }
            }
            h.set("clk", 0);
            h.s.run_gt(12);
        }
        // Every read-address pair, including simultaneous reads of one word.
        for (a, &lhs) in words.iter().enumerate() {
            for (b, &rhs) in words.iter().enumerate() {
                h.set("read_addr0", a);
                h.set("read_addr1", b);
                h.settle();
                assert_eq!((h.out("q0"), h.out("q1")), (lhs, rhs));
            }
        }
    }
}

#[test]
fn folded_file_accepts_a_westbound_driver_on_each_data_contact() {
    let mut tile = generate(8, 16, 2, None, Packing::Folded).unwrap();
    for pin in tile.inputs.get_mut("data").unwrap() {
        // A westbound repeater takes its input from the east.
        tile.build.cells.insert(*pin, repeater("east"));
        pin.0 += 1;
        assert!(tile.build.cells.insert(*pin, LEVER_OFF.into()).is_none());
        assert!(tile
            .build
            .cells
            .insert((pin.0, pin.1 - 1, pin.2), GLASS.into())
            .is_none());
    }
    let mut h = Harness::from_tile(tile);
    h.set("enable", 1);
    // The farthest data and clock contacts are at opposite ends.
    for (addr, travel, capture, read) in [(0, 8, 18, 28), (15, 2, 26, 30)] {
        let x = 3 * addr as i32;
        for port in ["write_addr", "read_addr0", "read_addr1"] {
            h.set(port, addr);
        }
        h.set("data", 0xff);
        h.s.run_gt(travel);
        for bit in 0..8 {
            assert!(h.s.on(x, 2 * bit, 0));
        }
        h.s.run_gt(16 - travel);
        h.set("clk", 1);
        h.s.run_gt(capture);
        for bit in 0..8 {
            for z in [-2, 2] {
                assert_eq!(h.s.powered(x, 2 * bit, z), Some(true));
            }
        }
        h.s.run_gt(read - capture);
        assert_eq!((h.out("q0"), h.out("q1")), (0xff, 0xff));
        h.s.run_gt(30 - read);
        h.set("data", 0);
        h.settle();
        assert_eq!((h.out("q0"), h.out("q1")), (0xff, 0xff));
        h.set("clk", 0);
        h.s.run_gt(12);
    }
}

#[test]
fn east_data_32x32_register_file_physical() {
    let tile = generate(32, 32, 2, None, Packing::EastData).unwrap();
    assert_eq!(tile.inputs["data"][0], (218, 0, 0));
    assert_eq!(tile.inputs["data"][31], (218, 62, 0));
    assert_eq!(tile.outputs["q0"][0], (218, 0, 6));
    assert_eq!(tile.outputs["q1"][0], (218, 0, -6));
    let mut h = Harness::from_tile(tile);
    let cases = [
        (0usize, 0xAAAA_5555usize),
        (1, 0x5555_AAAA),
        (15, 0xCAFE_BABE),
        (30, 0x1234_5678),
        (31, 0xDEAD_BEEF),
    ];
    for &(addr, val) in &cases {
        h.write(addr, val);
    }
    // Verify all 5 written words plus an untouched word (2) read back cleanly on both ports:
    for (idx, &(a0, v0)) in cases.iter().enumerate() {
        let (a1, v1) = cases[cases.len() - 1 - idx];
        h.set("read_addr0", a0);
        h.set("read_addr1", a1);
        h.settle();
        assert_eq!(h.out("q0"), v0, "q0[{a0}]");
        assert_eq!(h.out("q1"), v1, "q1[{a1}]");
    }
    h.set("read_addr0", 2);
    h.settle();
    assert_eq!(h.out("q0"), 0, "untouched word 2");
}
