//! Runs the GPU on behalf of the CPU.
//!
//! The GPU of `components/gpu` holds all graphics and math registers itself. Address and data reach
//! it as the CPU computes them and stay as they are until the next instruction. What is missing is
//! its clock. A store raises `stall` at the `MEM` strobe and then goes around this loop until the
//! GPU is done:
//!
//! ```text
//!  store ─► clock up ─► 260 gt ─► clock down, we down ─► 260 gt ─► busy? ─ yes ─► clock up
//!                                                                    └──── no ──► stall down
//! ```
//!
//! The clock comes from a latch that the ends of two delay lines set and reset, so it has no
//! glitches and exact phases. The CPU never sees the GPU busy, neither drawing nor multiplying.
//!
//! **Row 0 is the top one** for the firmware and the bottom one on the wall. So the link inverts
//! the row numbers in what is stored to `FB_Y0`, `FB_Y1`, `FB_PLOT_PACKED` and `FB_LINE_PACKED`,
//! and `flip_back` asks for the same when the first two are read.

use std::ops::Range;

use crate::assembly::Assembly;
use crate::contract::{add, diode_flow, scale, BuiltTile, EAST, P3, SOUTH, WEST};
use crate::logic::{delay_coil, fork, pla, sr_latch, Literal, Sum};
use crate::lsu::stack;
use crate::wall::{Wall, Walls, INVERTED_GT};
use crate::wiring::Wiring;

/// Level of bit 0 of the data.
pub const L: i32 = 2;
/// From an input of a set/reset latch to its output.
const SET_GT: u32 = 14;
/// From the pin of a delay line to its first tap.
const LINE_GT: u32 = 10;
/// Cells kept clear in front of the pins.
const EXIT: i32 = 2;

/// Word index of each register, `(address & 0x7F) >> 2`.
pub mod index {
    pub const FB_CMD: u32 = 0;
    pub const FB_STATUS: u32 = 1;
    pub const FB_X0: u32 = 2;
    pub const FB_Y0: u32 = 3;
    pub const FB_X1: u32 = 4;
    pub const FB_Y1: u32 = 5;
    pub const FB_COLOR: u32 = 6;
    pub const FB_PLOT_PACKED: u32 = 7;
    pub const TRIG_ANGLE: u32 = 8;
    pub const TRIG_SIN: u32 = 9;
    pub const TRIG_COS: u32 = 10;
    pub const TRIG_SINCOS: u32 = 11;
    pub const MUL_A: u32 = 12;
    pub const MUL_B: u32 = 13;
    pub const MUL_LO: u32 = 14;
    pub const MUL_Q8: u32 = 15;
    pub const CYCLE_LO: u32 = 16;
    pub const FRAME_COUNT: u32 = 17;
    pub const FB_LINE_PACKED: u32 = 18;
}
use index::*;

/// Written to `FB_CMD`, shows the next frame.
pub const CMD_SWAP: u32 = 2;

/// What arrives at the GPU when the CPU stores `value`: rows counted from the bottom.
pub fn from_the_bottom(index: u32, value: u32) -> u32 {
    value
        ^ match index {
            FB_Y0 | FB_Y1 => 0x7F,
            FB_PLOT_PACKED => 0x7F00,
            FB_LINE_PACKED => 0x7F00_7F00,
            _ => 0,
        }
}

/// What the GPU asks for, from its `DESIGN.md` and measured in `tests/gpu_link.rs`.
pub mod gpu {
    /// Least length of either phase of the clock, and setup of the inputs before it rises.
    pub const PHASE_GT: u32 = 200;
    /// From the rising clock to a new value of `busy`, at the pin [`crate::parts::gpu`] gives it.
    /// A plot takes longest; lines and multiplications answer after 388.
    pub const BUSY_GT: u32 = 420;
    /// From a new address, and from a new `re`, to valid data.
    pub const READ_GT: u32 = 396;
    pub const ENABLE_GT: u32 = 376;
}

/// Length of the delay lines behind the two phases.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LinkTiming {
    pub high: u32,
    pub low: u32,
}

impl LinkTiming {
    /// Leaves the wires of any machine room.
    pub const SLOW: Self = Self {
        high: 212,
        low: 300,
    };

    /// The shortest one if `margin` is what remains of the wait for `busy` and `spare` should.
    ///
    /// Only the sum of both phases counts for that. The low one gets no more than what a single row of
    /// repeaters holds, if the high one can take the rest.
    pub fn tightest(self, margin: i32, spare: i32) -> Self {
        // With these the phases are 200 gt and a little more, since latches and arrays add to them.
        const LEAST: u32 = gpu::PHASE_GT - 36;
        let all = (self.high + self.low) as i32 - margin + spare;
        let all = (all + all.rem_euclid(2)).max(2 * LEAST as i32) as u32;
        let low = (all - LEAST).min(224);
        Self {
            high: all - low,
            low,
        }
    }
}

pub struct GpuLink {
    pub tile: BuiltTile,
    /// Exact lengths of the clock's phases.
    pub high_gt: u32,
    pub low_gt: u32,
    /// From the rising `gpu_clk` to the moment at which `busy` is looked at.
    pub busy_gt: u32,
    /// From `mem` to `stall` and to `gpu_clk`.
    pub stall_gt: u32,
    pub clock_gt: u32,
    /// From `we` to `gpu_we`, from `a` and `re` to `flip_back` and to the GPU, and from data and
    /// address to `gpu_wdata`.
    pub enable_gt: u32,
    pub flip_gt: u32,
    pub data_gt: u32,
}

const YES: bool = true;
const NO: bool = false;
const A: [&str; 5] = ["a0", "a1", "a2", "a3", "a4"];

fn any_of(name: &'static str, indices: &[u32]) -> Sum {
    let at = |i: &u32| -> Vec<Literal> {
        let bits = A.iter().enumerate();
        bits.map(|(b, &a)| (a, i >> b & 1 == 1)).collect()
    };
    let products: Vec<Vec<Literal>> = indices.iter().map(at).collect();
    let slices: Vec<&[Literal]> = products.iter().map(Vec::as_slice).collect();
    Sum::new(name, &slices)
}

/// Which lanes hold a row number, by address, and a copy of `re` for the GPU.
fn decoder() -> (Vec<&'static str>, Vec<Sum>) {
    let single = [FB_Y0, FB_Y1];
    let packed = [FB_PLOT_PACKED, FB_LINE_PACKED];
    let back = |name| {
        let mut sum = any_of(name, &single);
        sum.products.iter_mut().for_each(|p| p.push(("re", YES)));
        sum
    };
    let sums = vec![
        any_of("row.pass", &single),
        any_of("row.kill", &single),
        any_of("first.pass", &packed),
        any_of("first.kill", &packed),
        any_of("second.pass", &packed[1..]),
        any_of("second.kill", &packed[1..]),
        back("flip_back0"),
        back("flip_back1"),
        Sum::new("gpu_re", &[&[("re", YES)]]),
    ];
    ([&A[..], &["re"]].concat(), sums)
}

/// What starts a phase of the high clock. `low` is the end of the other phase.
fn starter() -> (Vec<&'static str>, Vec<Sum>) {
    let go = [("we", YES), ("mem", YES)];
    let up = |name| {
        let more = |busy| [("low", YES), (busy, YES)];
        Sum::new(name, &[&go, &more("drawing"), &more("multiplying")])
    };
    let idle = [("low", YES), ("drawing", NO), ("multiplying", NO)];
    (
        vec!["we", "mem", "low", "drawing", "multiplying"],
        vec![
            up("high_l.in"),
            up("clk_l.set"),
            Sum::new("run_l.set", &[&go]),
            Sum::new("run_l.reset", &[&idle]),
        ],
    )
}

/// What ends it, with `high`. `done` says that the GPU has seen the store, and is cleared by the
/// next `FETCH`.
fn ender() -> (Vec<&'static str>, Vec<Sum>) {
    let copy = |name, input| Sum::new(name, &[&[(input, YES)]]);
    (
        vec!["high", "fetch", "we", "done"],
        vec![
            copy("low_l.in", "high"),
            copy("clk_l.reset", "high"),
            copy("done_l.set", "high"),
            copy("done_l.reset", "fetch"),
            Sum::new("gpu_we", &[&[("we", YES), ("done", NO)]]),
        ],
    )
}

/// The lanes with row numbers, and what inverts them.
const ROWS: [(&str, Range<i32>); 3] = [("row", 0..7), ("first", 8..15), ("second", 24..31)];

/// Invert each of [`ROWS`] while its `pass` and `kill` are high. The copies walk around the same
/// piece of the wall, one above the other.
fn invert_rows(walls: &mut Walls, main: Wall) -> Wall {
    let main = main.ahead(2).open(1);
    let mut end = 0;
    for (name, bits) in ROWS {
        let copy = Wall::branch(name, bits.clone(), add(main.pos(), EAST), EAST)
            .ahead(2)
            .turn(SOUTH)
            .ahead(4)
            .invert()
            .gates(EAST, true, &[(format!("{name}.pass"), bits)])
            .ahead(2)
            .turn(WEST)
            .ahead(2)
            .finish();
        end = copy.pos().2;
        walls.add(copy);
    }
    let kill = ROWS.map(|(name, bits)| (format!("{name}.kill"), bits));
    main.ahead(4).gates(WEST, false, &kill).to(end).ahead(2)
}

/// Build the link: the data wall in the west, and beside it, on five floors, the logic.
///
/// Inputs from the CPU: `wdata[32]`, `a[5]` (the address bits 6 to 2), `we` (a store to the
/// registers), `re` (an address there), the strobes `mem` and `fetch`; from the GPU `busy[2]`.
/// Outputs to the GPU `gpu_wdata[32]`, `gpu_we`, `gpu_re`, `gpu_clk`; to the CPU `stall` and
/// `flip_back[2]`. The GPU takes its address from where the link does.
pub fn gpu_link(timing: LinkTiming) -> Result<GpuLink, String> {
    let mut asm = Assembly::new("gpu_link");
    let mut walls = Walls::default();
    let start = (0, L, 0);
    let data = Wall::branch("wdata", 0..32, start, SOUTH);
    let data = invert_rows(&mut walls, data).finish();
    let (data_pins, bus_end) = (stack(data.pos(), 0..32), data.pos().2);
    walls.add(data);
    let delays = walls.build(&mut asm)?;

    let mut w = Wiring::default();
    let (starts, start_sums) = starter();
    let (ends, end_sums) = ender();
    let (flips_in, flips_out) = decoder();
    w.logic(&mut asm, "ender", &ends, &end_sums, (12, 0, 0));
    w.logic(&mut asm, "starter", &starts, &start_sums, (10, 8, 0));
    w.logic(&mut asm, "flips", &flips_in, &flips_out, (8, 34, 0));
    for (name, corner) in [
        ("run_l", (14, 17, 4)),
        ("clk_l", (28, 17, 4)),
        ("done_l", (16, 1, 18)),
    ] {
        w.tile(&mut asm, name, &sr_latch(false), corner);
    }
    w.tile(&mut asm, "we", &fork(), (26, 0, 20));
    for (name, gt, z) in [("high_l", timing.high, 0), ("low_l", timing.low, 12)] {
        let line = delay_coil(name, &[gt])?;
        w.tile(&mut asm, name, &line, (7, 31, z));
    }
    for (from, to) in [
        ("we.out0", "starter.we"),
        ("we.out1", "ender.we"),
        ("high_l.taps1", "ender.high"),
        ("low_l.taps1", "starter.low"),
        ("done_l.q2", "ender.done"),
    ] {
        w.link(from, to);
    }
    for sum in start_sums.iter().chain(&end_sums) {
        if sum.name.contains("_l.") {
            w.link(sum.name, sum.name);
        }
    }

    let pins = |names: &[&str]| -> Vec<P3> { names.iter().map(|n| w.pin(n)).collect() };
    let outs = |names: &[&str]| -> Vec<P3> { names.iter().map(|n| w.output(n)).collect() };
    let inputs: Vec<(&str, Vec<P3>)> = vec![
        ("a", A.map(|a| w.pin(&format!("flips.{a}"))).to_vec()),
        ("re", pins(&["flips.re"])),
        ("we", pins(&["we.in"])),
        ("mem", pins(&["starter.mem"])),
        ("fetch", pins(&["ender.fetch"])),
        ("busy", pins(&["starter.drawing", "starter.multiplying"])),
        ("wdata", stack(start, 0..32)),
    ];
    let outputs: Vec<(&str, Vec<P3>)> = vec![
        ("gpu_re", outs(&["gpu_re"])),
        ("gpu_we", outs(&["gpu_we"])),
        ("gpu_clk", outs(&["clk_l.q"])),
        ("stall", outs(&["run_l.q"])),
        ("flip_back", outs(&["flip_back0", "flip_back1"])),
        ("gpu_wdata", data_pins),
    ];
    // Room for whoever connects the pins.
    let mut keep = Vec::new();
    for (_, pins) in &inputs {
        for &p in pins {
            // The dust pins of the arrays are entered southwards.
            let flow = asm.tile.blocks.get(&p).and_then(|b| diode_flow(b));
            let flow = flow.unwrap_or(SOUTH);
            keep.extend((1..=EXIT).map(|n| add(p, scale(flow, -n))));
        }
    }
    for (_, pins) in &outputs {
        for &p in pins {
            let flow = diode_flow(&asm.tile.blocks[&p]).ok_or("an output without a repeater")?;
            keep.extend((1..=EXIT).map(|n| add(p, scale(flow, n))));
        }
    }
    let (lo, hi) = asm.tile.bounds();
    // The bus comes and goes as a wall. Nothing may cross in front of it.
    let south = hi.2.max(31);
    for p in stack(start, 0..32) {
        keep.extend((-6..0).map(|z| (p.0, p.1, z)));
        keep.extend((bus_end + 1..=south).map(|z| (p.0, p.1, z)));
    }
    let region = ((lo.0, lo.1 + 1, -6), (lo.0 + 43, lo.1 + 67, south));
    let gt = |inputs: &[&'static str], sums: &[Sum]| pla("", inputs, sums).latency_gt;
    let (start_gt, end_gt) = (gt(&starts, &start_sums), gt(&ends, &end_sums));
    let flips_gt = gt(&flips_in, &flips_out);
    let wires = w.connect(&mut asm, &keep, region)?;
    let wire = |name: &str| {
        let found = wires.iter().find(|(n, _)| n.starts_with(name));
        found.map(|w| *w.1).ok_or(format!("no wire {name}"))
    };
    // From the end of one phase to that of the next, and from there to the clock's latch.
    let high_end = wire("high_l.in to")? + LINE_GT + timing.high + wire("high_l.taps1")?;
    let low_end = wire("low_l.in to")? + LINE_GT + timing.low + wire("low_l.taps1")?;
    let (set, reset) = (wire("clk_l.set to")?, wire("clk_l.reset to")?);
    let towers = wires
        .iter()
        .filter(|(n, _)| n.contains(".pass") || n.contains(".kill"));
    let towers = towers.map(|w| *w.1).max().unwrap_or(0);
    let named =
        |ports: Vec<(&str, Vec<P3>)>| ports.into_iter().map(|(n, p)| (n.to_string(), p)).collect();
    asm.tile.inputs = named(inputs);
    asm.tile.outputs = named(outputs);
    let around = ROWS.map(|(name, _)| delays[name]).into_iter().max();
    let data_gt = delays["wdata"] + around.unwrap_or(0) + flips_gt + towers + INVERTED_GT;
    let enable = fork().latency_gt + (wire("we.out0")? + start_gt).max(wire("we.out1")? + end_gt);
    Ok(GpuLink {
        high_gt: high_end + end_gt + reset - set,
        low_gt: low_end + start_gt + set - reset,
        busy_gt: high_end + end_gt + low_end - set - SET_GT,
        stall_gt: start_gt + wire("run_l.set to")? + SET_GT,
        clock_gt: start_gt + set + SET_GT,
        enable_gt: enable,
        flip_gt: flips_gt,
        data_gt,
        tile: asm.finish(data_gt)?.0,
    })
}
