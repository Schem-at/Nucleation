//! The registers of the MMIO bridge against their definition, in both engines.

use std::thread;

use riscv_cpu::mmio_bridge::{index::*, mmio_bridge, Model};
use riscv_cpu::{drc, TileSim};

/// The strobes of the sequencer are this long.
const PULSE: u32 = 8;

struct Bench {
    s: TileSim,
    model: Model,
    worst: u32,
}

impl Bench {
    fn settle(&mut self) {
        self.worst = self.worst.max(self.s.settle(3_000).unwrap());
    }

    fn pulse(&mut self, strobe: &str) {
        self.s.set(strobe, 1);
        self.s.run(PULSE).unwrap();
        self.s.set(strobe, 0);
        self.s.settle(3_000).unwrap();
    }

    /// One instruction: `mem` carries out a store, `wb` retires it.
    fn store(&mut self, index: u32, v: u32) {
        self.s.set("a", u64::from(index));
        self.s.set("wdata", u64::from(v));
        self.s.set("swap", u64::from(v >> 1 & 1));
        self.s.set("we", 1);
        self.settle();
        self.pulse("mem");
        self.s.set("we", 0);
        self.pulse("wb");
        self.model.store(index, v);
        self.model.cycles += 1;
    }

    fn check(&mut self, index: u32) {
        self.s.set("a", u64::from(index));
        self.settle();
        let (got, want) = (self.s.read("rdata"), self.model.load(index));
        assert_eq!(
            got,
            u64::from(want),
            "register {index}: {got:08x} not {want:08x}"
        );
    }

    fn check_all(&mut self) {
        (0..=FB_LINE_PACKED).for_each(|i| self.check(i));
    }

    fn reset(&mut self) {
        self.s.set("rst", 1);
        self.s.settle(3_000).unwrap();
        self.pulse("wb");
        self.s.set("rst", 0);
        self.settle();
        self.model = Model::default();
    }
}

/// Independent programs, so that they can run side by side.
const PROGRAMS: [&[(u32, u32)]; 5] = [
    &[(FB_X0, 0x55), (FB_Y0, 0x2A), (FB_X1, 0x7F), (FB_Y1, 0x01)],
    &[(FB_COLOR, 0), (FB_CMD, 2), (TRIG_ANGLE, 0x1A5), (FB_CMD, 6)],
    &[
        (MUL_A, 0xDEAD_BEEF),
        (MUL_B, 0x1234_5678),
        (FB_CMD, 0xFFFF_FFFD),
    ],
    &[
        (FB_PLOT_PACKED, 0x0001_7F03),
        (FB_LINE_PACKED, 0x7F55_2A7F),
        (FB_PLOT_PACKED, 0xFFFE_0070),
    ],
    &[
        (FB_STATUS, 0xFFFF_FFFF),
        (CYCLE_LO, 0xFFFF_FFFF),
        (FB_COLOR, 0xFFFF_FFFE),
        (FB_X1, 0x7F),
    ],
];

#[test]
fn registers_keep_what_stores_say() {
    let tile = mmio_bridge(false).unwrap();
    drc(&tile).assert_clean();
    let worst = thread::scope(|scope| {
        let run = |program: &'static [(u32, u32)]| {
            let mut b = Bench {
                s: TileSim::new(&tile).unwrap(),
                model: Model::default(),
                worst: 0,
            };
            b.reset();
            b.check_all();
            for &(index, v) in program {
                b.store(index, v);
                b.check_all();
            }
            b.reset();
            b.check_all();
            b.worst
        };
        let runs = PROGRAMS.map(|p| scope.spawn(move || run(p)));
        runs.into_iter().map(|r| r.join().unwrap()).max()
    });
    let worst = worst.expect("no programs");
    println!(
        "{:?} {} blocks, {worst} of {} gt",
        tile.dims,
        tile.blocks.len(),
        tile.latency_gt
    );
    assert!(worst <= tile.latency_gt);
}
