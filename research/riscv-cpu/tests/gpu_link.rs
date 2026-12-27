//! The GPU link against a stand-in for the GPU that insists on the protocol of
//! `components/gpu/DESIGN.md`, every tick in both engines, and the GPU itself for the times the
//! link relies on.

use std::thread;

use riscv_cpu::gpu_link::{from_the_bottom, gpu, gpu_link, index::*, GpuLink, LinkTiming};
use riscv_cpu::machine::TileRun;
use riscv_cpu::{drc, parts, TileSim};

const PULSE: u32 = 8;

const CASES: [&[(u32, u32)]; 4] = [
    &[(FB_LINE_PACKED, 0x047F_7C04), (FB_COLOR, 0)],
    &[
        (TRIG_ANGLE, 160),
        (FB_Y0, 3),
        (FB_CMD, 4),
        (MUL_A, u32::MAX),
    ],
    &[(MUL_B, 0xFFFF_FE80), (FB_PLOT_PACKED, 0x0001_1122)],
    &[(FB_CMD, 1), (FB_X1, 9), (FB_Y1, 0x55), (FB_CMD, 2)],
];

/// Clock cycles for which the GPU is busy after the edge that takes the store.
fn cycles(index: u32, v: u32) -> u32 {
    let at = |b: u32| (v >> b & 0x7F) as i32;
    match index {
        FB_LINE_PACKED => 2 + (at(0) - at(16)).abs().max((at(8) - at(24)).abs()) as u32,
        FB_PLOT_PACKED | FB_CMD if v != 2 => 2,
        MUL_B => 41,
        _ => 0,
    }
}

/// The part of the GPU that the link talks to.
#[derive(Default)]
struct Gpu {
    clk: bool,
    clk_since: u32,
    pins: (u32, u64, u64),
    pins_since: u32,
    left: u32,
    /// When `busy` takes which value.
    busy: Option<(u32, u64)>,
    stores: Vec<(u32, u64)>,
}

impl Gpu {
    fn tick(&mut self, s: &mut TileSim, addr: u32) {
        let now = s.now();
        let pins = (addr, s.read("gpu_wdata"), s.read("gpu_we"));
        if pins != self.pins {
            (self.pins, self.pins_since) = (pins, now);
            assert!(!self.clk, "inputs change while clk is high");
        }
        let clk = s.read("gpu_clk") == 1;
        if clk != self.clk {
            let phase = now - self.clk_since;
            assert!(phase >= gpu::PHASE_GT, "phase of {phase} gt");
            (self.clk, self.clk_since) = (clk, now);
            if clk {
                assert!(now - self.pins_since >= gpu::PHASE_GT, "setup time");
                if pins.2 == 1 {
                    assert_eq!(self.left, 0, "a store while busy");
                    self.stores.push((addr, pins.1));
                    self.left = cycles(addr, from_the_bottom(addr, pins.1 as u32));
                } else {
                    assert!(self.left > 0, "clocked for nothing");
                    self.left -= 1;
                }
                let unit = if addr == MUL_B { 2 } else { 1 };
                self.busy = Some((now + gpu::BUSY_GT, if self.left > 0 { unit } else { 0 }));
            }
        }
        if let Some((_, busy)) = self.busy.filter(|b| b.0 == now) {
            s.set("busy", busy);
            self.busy = None;
        }
    }
}

fn run(link: &GpuLink, program: &[(u32, u32)]) {
    let mut s = TileSim::new(&link.tile).unwrap();
    let mut gpu = Gpu::default();
    let step = |s: &mut TileSim, gpu: &mut Gpu, n: u32, addr: u32| {
        for _ in 0..n {
            s.step().unwrap();
            gpu.tick(s, addr);
        }
    };
    step(&mut s, &mut gpu, 300, 0);
    for &(index, v) in program {
        s.set("fetch", 1);
        step(&mut s, &mut gpu, PULSE, index);
        s.set("fetch", 0);
        s.set("a", u64::from(index));
        s.set("wdata", u64::from(v));
        s.set("we", 1);
        s.set("re", 1);
        step(&mut s, &mut gpu, link.data_gt + gpu::PHASE_GT, index);
        assert_eq!(s.read("stall"), 0, "stall before the strobe");
        let back = 3 * u64::from([FB_Y0, FB_Y1].contains(&index));
        assert_eq!(s.read("flip_back"), back);
        assert_eq!(s.read("gpu_re"), 1);
        s.set("mem", 1);
        step(&mut s, &mut gpu, PULSE, index);
        s.set("mem", 0);
        step(&mut s, &mut gpu, link.stall_gt - PULSE, index);
        assert_eq!(s.read("stall"), 1, "stall {} gt after mem", link.stall_gt);
        let seen = gpu.stores.len();
        let started = s.now();
        while s.read("stall") == 1 {
            step(&mut s, &mut gpu, 1, index);
            assert!(s.now() - started < 80_000, "the engine hangs");
        }
        assert_eq!(gpu.left, 0, "the CPU goes on while the GPU is busy");
        let want = (index, u64::from(from_the_bottom(index, v)));
        assert_eq!(gpu.stores[seen.min(gpu.stores.len() - 1)..], [want]);
        let clocks = cycles(index, v) + 1;
        let gt = s.now() - started;
        println!("register {index}: {gt} gt for {clocks} clocks");
        assert!(gt < (clocks + 1) * (link.high_gt + link.low_gt));
        s.set("we", 0);
        s.set("re", 0);
        step(&mut s, &mut gpu, 300, index);
        assert_eq!((s.read("gpu_we"), s.read("flip_back")), (0, 0));
    }
}

#[test]
fn clocks_the_gpu_until_it_is_done() {
    // The stand-in answers within the link's own time, without the wires of the machine.
    let link = gpu_link(LinkTiming::SLOW).unwrap();
    drc(&link.tile).assert_clean();
    let (x, y, z) = link.tile.dims;
    assert!(x <= 44 && y <= 68 && z <= 38, "{x} × {y} × {z}");
    println!(
        "{:?} {} blocks, clock {} up, {} down, busy after {}, stall after {}",
        link.tile.dims,
        link.tile.blocks.len(),
        link.high_gt,
        link.low_gt,
        link.busy_gt,
        link.stall_gt
    );
    assert!(link.busy_gt >= gpu::BUSY_GT);
    thread::scope(|scope| {
        for c in CASES {
            let link = &link;
            scope.spawn(move || run(link, c));
        }
    });
}

#[test]
fn the_gpu_passes_the_design_rules() {
    drc(&parts::gpu()).assert_clean();
}

/// The times in [`gpu`], on the blocks of the GPU.
#[test]
fn the_gpu_answers_in_time() {
    let mut r = TileRun::load(&parts::gpu_with_levers()).unwrap();
    let last_change = |r: &mut TileRun, port: &str| {
        let (mut old, mut last) = (r.read(port), 0);
        for t in 1..=1_000 {
            r.tick(1);
            let new = r.read(port);
            if new != old {
                (old, last) = (new, t);
            }
        }
        last
    };
    let busy_now = |r: &TileRun| ["drawing", "multiplying"].map(|port| r.read(port));
    r.set("re", 1).unwrap();
    r.tick(2_000);
    let mut read = 0;
    let mut enable = 0;
    let registers = [
        FB_STATUS, FB_COLOR, MUL_B, TRIG_COS, MUL_LO, CYCLE_LO, TRIG_SIN, MUL_Q8, FB_Y1,
    ];
    let mut busy = 0;
    for (a, v) in [
        (TRIG_ANGLE, 150),
        (MUL_A, 0x1234_5678),
        (FB_LINE_PACKED, 0x0305_0000),
        (MUL_B, 0xF),
        (FB_PLOT_PACKED, 0x0001_210C),
        (FB_CMD, 1),
        (FB_CMD, 4),
        (FB_CMD, 2),
    ] {
        r.set("addr", a).unwrap();
        r.set("wdata", v).unwrap();
        r.set("we", 1).unwrap();
        r.tick(gpu::PHASE_GT.into());
        for _ in 0..12 {
            r.set("clk", 1).unwrap();
            let mut before = busy_now(&r);
            for t in 1..=1_000 {
                r.tick(1);
                if busy_now(&r) != before {
                    (before, busy) = (busy_now(&r), busy.max(t));
                }
            }
            r.set("clk", 0).unwrap();
            r.set("we", 0).unwrap();
            r.tick(gpu::PHASE_GT.into());
        }
        assert_eq!(busy_now(&r), [0, 0]);
        for a in registers {
            r.set("addr", a).unwrap();
            read = read.max(last_change(&mut r, "rdata"));
            r.set("re", 0).unwrap();
            enable = enable.max(last_change(&mut r, "rdata"));
            assert_eq!(r.read("rdata"), 0);
            r.set("re", 1).unwrap();
            enable = enable.max(last_change(&mut r, "rdata"));
        }
    }
    println!("busy {busy} gt after the clock, read {read}, enable {enable}");
    assert!(busy <= gpu::BUSY_GT && read <= gpu::READ_GT && enable <= gpu::ENABLE_GT);
}
