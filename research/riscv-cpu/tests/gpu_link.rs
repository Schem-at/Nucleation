//! The GPU link against a stand-in for the GPU that insists on the protocol of
//! `components/gpu/DESIGN.md`. Both engines run every tick.

use std::thread;

use riscv_cpu::gpu_link::{gpu_link, LinkTiming};
use riscv_cpu::mmio_bridge::index::*;
use riscv_cpu::{drc, BuiltTile, TileSim};

const PULSE: u32 = 8;
/// `re` to valid data, and back to zero.
const GPU_READ_GT: u32 = 1_270;
/// A strobe leaves the sequencer this long before the next instruction could start, and `stall`
/// has to be there by then. Generous wires on both sides are left to the machine's own check.
const STALL_GT: u32 = 200;

/// The engine is the same for every phase length. With short ones all commands can be tried in
/// reasonable time.
const SHORT: LinkTiming = LinkTiming {
    phase: 800,
    settle: 400,
    read: 1_400,
};

const CASES: [&[(u32, u32)]; 4] = [
    &[(FB_LINE_PACKED, 0x7F01_7C04), (FB_PLOT_PACKED, 0x0001_1122)],
    &[(TRIG_ANGLE, 160), (FB_X0, 3), (FB_COLOR, 0), (FB_CMD, 4)],
    &[(MUL_A, 0x0200), (MUL_B, 0xFFFF_FE80)],
    &[
        (FB_CMD, 1),
        (FB_CMD, 2),
        (FB_Y1, 5),
        (FB_X1, 9),
        (FB_CMD, 8),
        (TRIG_ANGLE, 7),
    ],
];

/// What the GPU has seen, and how long everything has been still.
#[derive(Default)]
struct Gpu {
    clk: bool,
    clk_since: u32,
    pins: (u64, u64, u64),
    pins_since: u32,
    re_since: u32,
    re: bool,
    left: u32,
    a: i16,
    b: i16,
    angle: u32,
    commands: Vec<(u64, u64)>,
    phase: u32,
}

fn trig(angle: u32) -> u32 {
    let turn = f64::from(angle) / 256.0 * std::f64::consts::TAU;
    let q8 = |v: f64| (256.0 * v).round() as i32 as u16;
    u32::from(q8(turn.cos())) << 16 | u32::from(q8(turn.sin()))
}

impl Gpu {
    fn tick(&mut self, s: &mut TileSim) {
        let now = s.now();
        let pins = (s.read("gpu_addr"), s.read("gpu_wdata"), s.read("gpu_we"));
        let clk = s.read("gpu_clk") == 1;
        let changed = pins != self.pins;
        if clk != self.clk {
            assert!(
                now - self.clk_since >= self.phase,
                "phase of {} gt",
                now - self.clk_since
            );
            if clk {
                assert!(
                    !changed && now - self.pins_since >= self.phase,
                    "setup time"
                );
                self.edge(pins);
                s.set("busy", u64::from(self.left > 0));
            }
            (self.clk, self.clk_since) = (clk, now);
        }
        if changed {
            let released = pins.2 < self.pins.2;
            assert!(!clk || released, "inputs change while clk is high");
            (self.pins, self.pins_since) = (pins, now);
        }
        let re = s.read("gpu_re") == 1;
        if re != self.re {
            assert!(!self.clk, "read while clk is high");
            assert!(
                now - self.re_since >= GPU_READ_GT,
                "read of {} gt",
                now - self.re_since
            );
            (self.re, self.re_since) = (re, now);
        }
        if now == self.re_since + GPU_READ_GT {
            let product = (i32::from(self.a) * i32::from(self.b)) >> 8;
            let value = match (self.re, pins.0) {
                (false, _) => 0,
                (true, 3) => product as u32 & 0xFFFF,
                (true, 4) => trig(self.angle),
                (true, a) => panic!("read of {a}"),
            };
            s.set("gpu_rdata", u64::from(value));
        }
    }

    fn edge(&mut self, (addr, data, we): (u64, u64, u64)) {
        if we == 0 {
            assert!(self.left > 0, "clocked for nothing");
            self.left -= 1;
            return;
        }
        assert_eq!(self.left, 0, "command while busy");
        self.commands.push((addr, data));
        self.left = match addr {
            0 | 2 => 1,
            1 => {
                let at = |b: u32| (data >> b & 0x7F) as i32;
                1 + (at(0) - at(14)).abs().max((at(7) - at(21)).abs()) as u32
            }
            3 => {
                (self.a, self.b) = (data as i16, (data >> 16) as i16);
                24
            }
            4 => {
                self.angle = data as u32 & 0xFF;
                0
            }
            _ => panic!("address {addr}"),
        };
    }
}

/// The registers as the firmware sees them.
struct Registers {
    lane: [u64; 4],
    color: u64,
    mul: [u64; 2],
}

impl Registers {
    fn store(&mut self, index: u32, v: u32) -> Option<(u64, u64)> {
        let v = u64::from(v);
        match index {
            FB_X0..=FB_Y1 => self.lane[(index - FB_X0) as usize] = v & 0x7F,
            FB_COLOR => self.color = v & 1,
            FB_PLOT_PACKED => {
                (self.lane[0], self.lane[1]) = (v & 0x7F, v >> 8 & 0x7F);
                self.color = v >> 16 & 1;
            }
            FB_LINE_PACKED => self.lane = [0, 8, 16, 24].map(|b| v >> b & 0x7F),
            MUL_A | MUL_B => self.mul[(index - MUL_A) as usize] = v & 0xFFFF,
            _ => {}
        }
        let [x0, y0, x1, y1] = self.lane;
        let draw = x0 | y0 << 7 | x1 << 14 | y1 << 21 | self.color << 28;
        match index {
            FB_PLOT_PACKED => Some((0, draw)),
            FB_LINE_PACKED => Some((1, draw)),
            FB_CMD if v & 1 == 1 => Some((2, draw)),
            FB_CMD if v & 4 == 4 => Some((0, draw)),
            FB_CMD if v & 8 == 8 => Some((1, draw)),
            TRIG_ANGLE => Some((4, v & 0xFF)),
            MUL_A | MUL_B => Some((3, self.mul[0] | self.mul[1] << 16)),
            _ => None,
        }
    }
}

fn run(tile: &BuiltTile, phase: u32, program: &[(u32, u32)]) -> (u32, u32) {
    let mut s = TileSim::new(tile).unwrap();
    let mut gpu = Gpu {
        phase,
        ..Gpu::default()
    };
    let mut regs = Registers {
        lane: [0; 4],
        color: 1,
        mul: [0; 2],
    };
    let step = |s: &mut TileSim, gpu: &mut Gpu, n: u32| {
        for _ in 0..n {
            s.step().unwrap();
            gpu.tick(s);
        }
    };
    // Reset, then let the pins be quiet for longer than any setup time.
    s.set("rst", 1);
    step(&mut s, &mut gpu, 300);
    s.set("wb", 1);
    step(&mut s, &mut gpu, PULSE);
    s.set("wb", 0);
    step(&mut s, &mut gpu, 300);
    s.set("rst", 0);
    step(&mut s, &mut gpu, 2 * phase);
    let (mut slowest, mut longest) = (0, 0);
    for &(index, v) in program {
        s.set("a", u64::from(index));
        s.set("wdata", u64::from(v));
        s.set("d", u64::from(v & 1 | v >> 1 & 6));
        s.set("we", 1);
        step(&mut s, &mut gpu, 600);
        assert_eq!(s.read("stall"), 0, "stall before the strobe");
        s.set("mem", 1);
        step(&mut s, &mut gpu, PULSE);
        s.set("mem", 0);
        let started = s.now() - PULSE;
        let want = regs.store(index, v);
        let seen = gpu.commands.len();
        while s.read("stall") == 0 && s.now() - started < STALL_GT {
            step(&mut s, &mut gpu, 1);
        }
        assert_eq!(s.read("stall") == 1, want.is_some(), "stall of {index}");
        s.set("we", 0);
        if want.is_some() {
            slowest = slowest.max(s.now() - started);
        }
        while s.read("stall") == 1 {
            step(&mut s, &mut gpu, 1);
            assert!(s.now() - started < 200 * phase, "the engine hangs");
        }
        longest = longest.max(s.now() - started);
        assert_eq!(gpu.left, 0, "the CPU goes on while the GPU is busy");
        assert_eq!(gpu.commands[seen..], want.into_iter().collect::<Vec<_>>());
        step(&mut s, &mut gpu, 300);
        for read in [TRIG_SIN, TRIG_COS, TRIG_SINCOS, MUL_Q8, FB_X0] {
            s.set("a", u64::from(read));
            step(&mut s, &mut gpu, 200);
            let angles = gpu.commands.iter().any(|c| c.0 == 4);
            let products = gpu.commands.iter().any(|c| c.0 == 3);
            let want = match read {
                MUL_Q8 if products => (i32::from(gpu.a) * i32::from(gpu.b)) >> 8 & 0xFFFF,
                TRIG_SIN | TRIG_COS | TRIG_SINCOS if angles => trig(gpu.angle) as i32,
                _ => 0,
            };
            assert_eq!(s.read("raw") as u32, want as u32, "register {read}");
        }
    }
    (slowest, longest)
}

#[test]
fn clocks_the_gpu_until_it_is_done() {
    let tile = gpu_link(SHORT).unwrap();
    drc(&tile).assert_clean();
    thread::scope(|scope| {
        let runs = CASES.map(|c| {
            let tile = &tile;
            scope.spawn(move || run(tile, SHORT.phase, c))
        });
        for r in runs {
            let (slowest, longest) = r.join().unwrap();
            println!("stall after {slowest} gt, longest command {longest} gt");
        }
    });
}

#[test]
fn keeps_the_real_phases() {
    let tile = gpu_link(LinkTiming::GPU).unwrap();
    drc(&tile).assert_clean();
    println!("{:?} {} blocks", tile.dims, tile.blocks.len());
    run(&tile, LinkTiming::GPU.phase, &[(TRIG_ANGLE, 160)]);
}
