//! The load/store unit against its definition, in both engines.

use riscv_cpu::lsu::{load_aligner, loaded, store_aligner, stored, LOAD_LEAD};
use riscv_cpu::{drc, TileSim};

const WORDS: [u32; 7] = [
    0x80FF_7F01,
    0x0000_0000,
    0xFFFF_FFFF,
    0x1234_5678,
    0x7F80_01FE,
    0xA5C3_9678,
    0x0100_8000,
];
/// Size and low address bits of every aligned access.
const ACCESSES: [(u32, u32); 7] = [(0, 0), (0, 1), (0, 2), (0, 3), (1, 0), (1, 2), (2, 0)];

#[test]
fn stores_reach_every_lane() {
    let tile = store_aligner().unwrap();
    drc(&tile).assert_clean();
    let mut s = TileSim::new(&tile).unwrap();
    let mut worst = 0;
    for (size, a) in ACCESSES {
        s.set("size", u64::from(size));
        s.set("a", u64::from(a));
        for w in WORDS {
            s.set("data", u64::from(w));
            worst = worst.max(s.settle(1000).unwrap());
            let (data, mask) = stored(w, a, size);
            assert_eq!(s.read("out"), u64::from(data), "{w:08x} size {size} at {a}");
            assert_eq!(s.read("mask"), u64::from(mask), "size {size} at {a}");
        }
    }
    println!(
        "{:?} {} blocks, {worst} of {} gt",
        tile.dims,
        tile.blocks.len(),
        tile.latency_gt
    );
    assert!(worst <= tile.latency_gt);
}

#[test]
fn loads_shift_and_extend() {
    let tile = load_aligner().unwrap();
    drc(&tile).assert_clean();
    let mut s = TileSim::new(&tile).unwrap();
    let mut worst = 0;
    for (size, a) in ACCESSES {
        for unsigned in [false, true] {
            for w in WORDS {
                s.set("size", u64::from(size));
                s.set("a", u64::from(a));
                s.set("unsigned", u64::from(unsigned));
                s.set("data", u64::from(w));
                worst = worst.max(s.settle(1000).unwrap());
                let want = loaded(w, a, size, unsigned);
                let got = s.read("out");
                assert_eq!(
                    got,
                    u64::from(want),
                    "{w:08x} size {size} at {a} unsigned {unsigned}: {got:08x} not {want:08x}"
                );
            }
        }
    }
    println!(
        "{:?} {} blocks, {worst} of {} gt",
        tile.dims,
        tile.blocks.len(),
        tile.latency_gt
    );
    assert!(worst <= tile.latency_gt + LOAD_LEAD);
}
