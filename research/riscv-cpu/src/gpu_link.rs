//! Runs the GPU on behalf of the CPU.
//!
//! The GPU of `components/gpu` holds all graphics and math registers itself. Address and data reach
//! it as the CPU computes them and stay as they are until the next instruction. What is missing is
//! its clock. A store raises `stall` at the `MEM` strobe and then goes around this loop until the
//! GPU is done:
//!
//! ```text
//!  store ─► clock up ─► 250 gt ─► clock down, we down ─► 250 gt ─► busy? ─ yes ─► clock up
//!                                                                    └──── no ──► stall down
//! ```
//!
//! The clock comes from a latch that the ends of two delay lines set and reset, so it has no
//! glitches and exact phases. The CPU never sees the GPU busy, neither drawing nor multiplying.
//!
//! **Row 0 is the top one** for the firmware and the bottom one on the wall. So the link inverts
//! the row numbers in what is stored to `FB_Y0`, `FB_Y1`, `FB_PLOT_PACKED` and `FB_LINE_PACKED`,
//! and `flip_back` asks for the same when the first two are read.

use crate::assembly::Assembly;
use crate::contract::{add, diode_flow, scale, BuiltTile, EAST, NORTH, P3, SOUTH};
use crate::logic::{delay_line, sr_latch, Literal, Sum};
use crate::lsu::{invert_if, stack};
use crate::wall::{Wall, Walls, INVERTED_GT};
use crate::wiring::Wiring;

/// Level of bit 0 of the data.
pub const L: i32 = 16;
/// From an input of a set/reset latch to its output.
const SET_GT: u32 = 14;
/// From the pin of a delay line to its first tap.
const LINE_GT: u32 = 10;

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
    pub const PHASE_GT: u32 = 248;
    /// From the rising clock to a new value of `busy`, at the pin [`crate::parts::gpu`] gives it.
    pub const BUSY_GT: u32 = 400;
    /// From a new address, and from a new `re`, to valid data.
    pub const READ_GT: u32 = 450;
    pub const ENABLE_GT: u32 = 376;
}

/// Length of the delay lines behind the two phases.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LinkTiming {
    pub high: u32,
    pub low: u32,
}

impl LinkTiming {
    /// For the wires of the machine; `build_cpu` checks it.
    pub const MACHINE: Self = Self {
        high: 212,
        low: 248,
    };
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
    /// From `we` to `gpu_we`, from `a` and `re` to `flip_back` and to the GPU, and from data and address to `gpu_wdata`.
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

/// Which lanes hold a row number, by address, and copies for the GPU.
fn decoder() -> (Vec<&'static str>, Vec<Sum>) {
    let single = [FB_Y0, FB_Y1];
    let packed = [FB_PLOT_PACKED, FB_LINE_PACKED];
    let copy = |name, input| Sum::new(name, &[&[(input, YES)]]);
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
        copy("gpu_a0", "a0"),
        copy("gpu_a1", "a1"),
        copy("gpu_a2", "a2"),
        copy("gpu_a3", "a3"),
        copy("gpu_a4", "a4"),
        copy("gpu_re", "re"),
    ];
    ([&A[..], &["re"]].concat(), sums)
}

/// The state machine. `low` and `high` are the ends of the phases; `done` says that the GPU has
/// seen the store, and is cleared by the next `FETCH`.
fn engine() -> (Vec<&'static str>, Vec<Sum>) {
    let copy = |name, input| Sum::new(name, &[&[(input, YES)]]);
    let go = [("we", YES), ("mem", YES)];
    let up = |name| {
        let more = |busy| [("low", YES), (busy, YES)];
        Sum::new(name, &[&go, &more("drawing"), &more("multiplying")])
    };
    let idle = [("low", YES), ("drawing", NO), ("multiplying", NO)];
    (
        vec![
            "we",
            "mem",
            "fetch",
            "low",
            "high",
            "drawing",
            "multiplying",
            "done",
        ],
        vec![
            up("high_l.in"),
            up("clk_l.set"),
            copy("low_l.in", "high"),
            copy("clk_l.reset", "high"),
            copy("done_l.set", "high"),
            copy("done_l.reset", "fetch"),
            Sum::new("run_l.set", &[&go]),
            Sum::new("run_l.reset", &[&idle]),
            Sum::new("gpu_we", &[&[("we", YES), ("done", NO)]]),
        ],
    )
}

/// Build the link.
///
/// Inputs from the CPU: `wdata[32]`, `a[5]` (the address bits 6 to 2), `we` (a store to the
/// registers), `re` (an address there), the strobes `mem` and `fetch`; from the GPU `busy[2]`. Outputs to the GPU
/// `gpu_wdata[32]`, `gpu_addr[5]`, `gpu_we`, `gpu_re`, `gpu_clk`; to the CPU `stall` and `flip_back[2]`.
pub fn gpu_link(timing: LinkTiming) -> Result<GpuLink, String> {
    let mut asm = Assembly::new("gpu_link");
    let mut walls = Walls::default();
    let start = (0, L, 0);
    let data = Wall::branch("wdata", 0..32, start, SOUTH);
    let data = invert_if(&mut walls, data, "row", EAST, 0..7);
    let data = invert_if(&mut walls, data, "first", EAST, 8..15);
    let data = invert_if(&mut walls, data, "second", EAST, 24..31).finish();
    let data_pins = stack(data.pos(), 0..32);
    let south = data.pos().2;
    walls.add(data);
    let delays = walls.build(&mut asm)?;

    let mut w = Wiring::default();
    let (flips_in, flips_out) = decoder();
    w.logic(&mut asm, "flips", &flips_in, &flips_out, (16, 0, 12));
    let (inputs, sums) = engine();
    let engine_z = south - 8;
    w.logic(&mut asm, "engine", &inputs, &sums, (16, 0, engine_z));
    for (k, name) in ["run_l", "clk_l", "done_l"].into_iter().enumerate() {
        let corner = (76, 0, engine_z - 14 + 14 * k as i32);
        w.tile(&mut asm, name, &sr_latch(false), corner);
    }
    let quarter = |gt: u32| {
        let part = gt / 8 * 2;
        vec![part, part, part, gt - 3 * part]
    };
    for (k, (name, gt)) in [("high_l", timing.high), ("low_l", timing.low)]
        .into_iter()
        .enumerate()
    {
        let line = delay_line(name, &quarter(gt), NORTH)?;
        w.tile(
            &mut asm,
            name,
            &line,
            (18 + 26 * k as i32, 0, engine_z - 14),
        );
    }
    for (from, to) in [
        ("high_l.taps4", "engine.high"),
        ("low_l.taps4", "engine.low"),
        ("done_l.q2", "engine.done"),
    ] {
        w.link(from, to);
    }
    for sum in sums.iter().filter(|s| s.name.contains("_l.")) {
        w.link(sum.name, sum.name);
    }

    let one = |name: &str| vec![w.pin(&format!("engine.{name}"))];
    let inputs: Vec<(&str, Vec<P3>)> = vec![
        ("a", A.map(|a| w.pin(&format!("flips.{a}"))).to_vec()),
        ("re", vec![w.pin("flips.re")]),
        ("we", one("we")),
        ("mem", one("mem")),
        ("fetch", one("fetch")),
        (
            "busy",
            ["drawing", "multiplying"]
                .map(|b| w.pin(&format!("engine.{b}")))
                .to_vec(),
        ),
        ("wdata", stack(start, 0..32)),
    ];
    let outputs: Vec<(&str, Vec<P3>)> = vec![
        (
            "gpu_addr",
            ["gpu_a0", "gpu_a1", "gpu_a2", "gpu_a3", "gpu_a4"]
                .map(|a| w.output(a))
                .to_vec(),
        ),
        ("gpu_re", vec![w.output("gpu_re")]),
        ("gpu_we", vec![w.output("gpu_we")]),
        ("gpu_clk", vec![w.output("clk_l.q")]),
        ("stall", vec![w.output("run_l.q")]),
        (
            "flip_back",
            ["flip_back0", "flip_back1"].map(|f| w.output(f)).to_vec(),
        ),
        ("gpu_wdata", data_pins),
    ];
    // Room for whoever connects the pins.
    let mut keep = Vec::new();
    for (_, pins) in &inputs[..6] {
        let before = |&p: &P3| (1..6).map(move |n| add(p, scale(NORTH, n)));
        keep.extend(pins.iter().flat_map(before));
    }
    for (_, pins) in &outputs {
        for &p in pins {
            let flow = diode_flow(&asm.tile.blocks[&p]).ok_or("an output without a repeater")?;
            keep.extend((1..6).map(|n| add(p, scale(flow, n))));
            // A repeater under the support would be in the way of a wire here.
            keep.extend((1..6).map(|n| add(add(p, scale(flow, n)), (0, -2, 0))));
        }
    }
    let (lo, hi) = asm.tile.bounds();
    let region = (add(lo, (-8, 1, -8)), (hi.0 + 8, L + 40, hi.2 + 8));
    let logic = |name: &str, inputs: &[&'static str], sums: &[Sum]| {
        crate::logic::pla(name, inputs, sums).latency_gt
    };
    let (engine_in, engine_out) = engine();
    let (engine_gt, flips_gt) = (
        logic("engine", &engine_in, &engine_out),
        logic("flips", &flips_in, &flips_out),
    );
    let wires = w.connect(&mut asm, &keep, region)?;
    let wire = |name: &str| {
        let found = wires.iter().find(|(n, _)| n.starts_with(name));
        found.map(|w| *w.1).ok_or(format!("no wire {name}"))
    };
    // From the end of one phase to that of the next, and from there to the clock's latch.
    let high_end = wire("high_l.in to")? + LINE_GT + timing.high + wire("high_l.taps4")?;
    let low_end = wire("low_l.in to")? + LINE_GT + timing.low + wire("low_l.taps4")?;
    let (set, reset) = (wire("clk_l.set to")?, wire("clk_l.reset to")?);
    let towers = wires
        .iter()
        .filter(|(n, _)| n.contains(".pass") || n.contains(".kill"));
    let towers = towers.map(|w| *w.1).max().unwrap_or(0);
    let named =
        |ports: Vec<(&str, Vec<P3>)>| ports.into_iter().map(|(n, p)| (n.to_string(), p)).collect();
    asm.tile.inputs = named(inputs);
    asm.tile.outputs = named(outputs);
    let data_gt = delays["wdata"] + delays["row"] + delays["first"] + delays["second"];
    let data_gt = data_gt + flips_gt + towers + INVERTED_GT;
    Ok(GpuLink {
        high_gt: high_end + engine_gt + reset - set,
        low_gt: low_end + engine_gt + set - reset,
        busy_gt: high_end + engine_gt + low_end - set - SET_GT,
        stall_gt: engine_gt + wire("run_l.set to")? + SET_GT,
        clock_gt: engine_gt + set + SET_GT,
        enable_gt: engine_gt,
        flip_gt: flips_gt,
        data_gt,
        tile: asm.finish(data_gt)?.0,
    })
}
