//! The load/store unit against its definition, in both engines.

use std::thread;

use riscv_cpu::lsu::{load_aligner, loaded, store_aligner, stored, LOAD_LEAD};
use riscv_cpu::{drc, BuiltTile, TileSim};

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

/// Run every access on a tile of its own, all at the same time. Returns the slowest answer.
fn at_once(tile: &BuiltTile, check: impl Fn(&mut TileSim, u32, u32) -> u32 + Sync) -> u32 {
    drc(tile).assert_clean();
    let check = &check;
    let worst = thread::scope(|scope| {
        let runs = ACCESSES.map(|(size, a)| {
            scope.spawn(move || {
                let mut s = TileSim::new(tile).unwrap();
                check(&mut s, size, a)
            })
        });
        runs.into_iter().map(|r| r.join().unwrap()).max()
    });
    let worst = worst.unwrap();
    println!(
        "{:?} {} blocks, {worst} of {} gt",
        tile.dims,
        tile.blocks.len(),
        tile.latency_gt
    );
    worst
}

#[test]
fn stores_reach_every_lane() {
    let tile = store_aligner().unwrap();
    let worst = at_once(&tile, |s, size, a| {
        let mut worst = 0;
        // From every other access to this one, and then from word to word.
        for (other, b) in ACCESSES {
            for (size, a, w) in [(other, b, WORDS[0]), (size, a, WORDS[4])] {
                worst = worst.max(store(s, size, a, w));
            }
        }
        WORDS
            .map(|w| store(s, size, a, w))
            .into_iter()
            .fold(worst, u32::max)
    });
    assert!(worst <= tile.latency_gt);
}

fn store(s: &mut TileSim, size: u32, a: u32, w: u32) -> u32 {
    s.set("size", u64::from(size));
    s.set("a", u64::from(a));
    s.set("data", u64::from(w));
    let gt = s.settle(1000).unwrap();
    let (data, mask) = stored(w, a, size);
    assert_eq!(s.read("out"), u64::from(data), "{w:08x} size {size} at {a}");
    assert_eq!(s.read("mask"), u64::from(mask), "size {size} at {a}");
    gt
}

#[test]
fn loads_shift_and_extend() {
    let tile = load_aligner().unwrap();
    let worst = at_once(&tile, |s, size, a| {
        let mut worst = 0;
        for (other, b) in ACCESSES {
            for (size, a, w) in [(other, b, WORDS[0]), (size, a, WORDS[4])] {
                worst = worst.max(load(s, size, a, false, w));
            }
        }
        for unsigned in [false, true] {
            for w in WORDS {
                worst = worst.max(load(s, size, a, unsigned, w));
            }
        }
        worst
    });
    assert!(worst <= tile.latency_gt + LOAD_LEAD);
}

fn load(s: &mut TileSim, size: u32, a: u32, unsigned: bool, w: u32) -> u32 {
    s.set("size", u64::from(size));
    s.set("a", u64::from(a));
    s.set("unsigned", u64::from(unsigned));
    s.set("data", u64::from(w));
    let gt = s.settle(1000).unwrap();
    let want = loaded(w, a, size, unsigned);
    let got = s.read("out");
    assert_eq!(
        got,
        u64::from(want),
        "{w:08x} size {size} at {a} unsigned {unsigned}: {got:08x} not {want:08x}"
    );
    gt
}
