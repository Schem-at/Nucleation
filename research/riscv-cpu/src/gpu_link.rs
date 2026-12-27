//! Runs the GPU on behalf of the CPU.
//!
//! A store to a command register, to `TRIG_ANGLE` or to one of the factors starts the engine. At
//! the `MEM` strobe it latches the command, raises `stall` and then clocks the GPU:
//!
//! ```text
//!  store ─► 6,800 gt low ─► clock up, 6,000 gt ─► clock down, 6,800 gt ─► busy? ─ yes ─► up again
//!            data settle       we falls with the clock                     │ no
//!                                                                          ▼
//!                      stall falls ◄─ read enable off ◄─ latch result ◄─ math?
//! ```
//!
//! The clock comes from a latch that two taps of a delay line set and reset, so it has no
//! glitches and every phase is as long as the GPU wants. The CPU never sees the GPU busy: it
//! stands still until the command is complete.
//!
//! The tile holds its own copy of the registers, written by the same stores as those of
//! [`crate::mmio_bridge`], and sorts their lanes into the command words of the GPU.
//!
//! Of several bits set in one store to `FB_CMD` only the first is drawn: clear, plot, line. A swap
//! can go with any of them.

use crate::assembly::Assembly;
use crate::bus::latch;
use crate::contract::{add, diode_flow, scale, BuiltTile, EAST, NORTH, P3, SOUTH, WEST};
use crate::logic::{delay_line, sr_latch, Literal, Sum};
use crate::lsu::{shift, stack};
use crate::mmio_bridge::{any, any_of, at, index::*, write_logic, A, L, PITCH, READ_X, REGISTERS};
use crate::wall::{Wall, Walls, TOWER_GT};
use crate::wiring::Wiring;

/// From `mem` to `stall`, measured by the tests.
pub const STALL_GT: u32 = 110;
/// From the address to `raw`.
pub const READ_BACK_GT: u32 = 160;
/// Greatest delay of one logic array and the wire behind it.
pub const DECODE_GT: u32 = 80;

/// How long the link waits for the GPU. `phase + settle` and `phase` are multiples of 8 gt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LinkTiming {
    /// Setup and half-cycle time of the GPU.
    pub phase: u32,
    /// From the store to settled inputs of the GPU, on top of its setup time.
    pub settle: u32,
    /// `re` to valid `gpu_rdata`, and back to 0.
    pub read: u32,
}

impl LinkTiming {
    /// For the GPU of `components/gpu` and the wires of [`crate::graphics`], which checks it.
    pub const GPU: Self = Self {
        phase: 6_000,
        settle: 800,
        read: 2_400,
    };
}

const YES: bool = true;
const NO: bool = false;
/// Column of the bus to the GPU.
const COMMAND_X: i32 = 134;

/// Lane 0 of each register in the command word is this many lanes higher.
const LIFT: [(&str, i32); 8] = [
    ("x0", 0),
    ("y0", -1),
    ("x1", -2),
    ("y1", -3),
    ("color", 12),
    ("angle", 0),
    ("mul_a", 0),
    ("mul_b", 16),
];

/// `g0`–`g2` are the address of the command in the GPU: 0 plot, 1 line, 2 clear, 3 multiply,
/// 4 angle. `go` starts the engine.
fn command_logic() -> Vec<Sum> {
    let cmd = |bits: &[Literal]| [at(FB_CMD), bits.to_vec()].concat();
    let clear = cmd(&[("d0", YES)]);
    let line = cmd(&[("d0", NO), ("d2", NO), ("d3", YES)]);
    let start = |p: Vec<Literal>| [p, vec![("we", YES), ("mem", YES)]].concat();
    vec![
        any("g0.d", vec![at(FB_LINE_PACKED), line, at(MUL_A), at(MUL_B)]),
        any("g1.d", vec![clear.clone(), at(MUL_A), at(MUL_B)]),
        any("g2.d", vec![at(TRIG_ANGLE)]),
        any(
            "go",
            [
                at(FB_PLOT_PACKED),
                at(FB_LINE_PACKED),
                at(TRIG_ANGLE),
                at(MUL_A),
                at(MUL_B),
                clear,
                cmd(&[("d2", YES)]),
                cmd(&[("d3", YES)]),
            ]
            .map(start)
            .to_vec(),
        ),
    ]
}

/// From the latched command: which registers make up the word, and the address pins.
fn select_logic() -> Vec<Sum> {
    let draw = |name| {
        Sum::new(
            name,
            &[&[("g2", NO), ("g0", NO)], &[("g2", NO), ("g1", NO)]],
        )
    };
    let multiply = |name| Sum::new(name, &[&[("g2", NO), ("g0", YES), ("g1", YES)]]);
    let copy = |name, input| Sum::new(name, &[&[(input, YES)]]);
    vec![
        draw("send_x0"),
        draw("send_y0"),
        draw("send_x1"),
        draw("send_y1"),
        draw("send_color"),
        copy("send_angle", "g2"),
        multiply("send_mul_a"),
        multiply("send_mul_b"),
        Sum::new("math", &[&[("g2", YES)], &[("g0", YES), ("g1", YES)]]),
        copy("trig", "g2"),
        copy("addr0", "g0"),
        copy("addr1", "g1"),
        copy("addr2", "g2"),
    ]
}

/// The state machine. `low` and `high` are the ends of the clock phases, `r1`–`r3` the steps of a
/// read, `first` is high until the command has seen its rising edge.
pub fn engine() -> (Vec<&'static str>, Vec<Sum>) {
    let copy = |name, input| Sum::new(name, &[&[(input, YES)]]);
    let up = |name| {
        Sum::new(
            name,
            &[
                &[("low", YES), ("first", YES)],
                &[("low", YES), ("busy", YES)],
            ],
        )
    };
    let idle = [("low", YES), ("first", NO), ("busy", NO)];
    let then = |math: bool| [&idle[..], &[("math", math)]].concat();
    (
        vec![
            "low", "high", "first", "busy", "math", "trig", "go", "r1", "r2", "r3",
        ],
        vec![
            up("high_l.in"),
            up("clk_l.set"),
            any("low_l.in", vec![vec![("go", YES)], vec![("high", YES)]]),
            copy("clk_l.reset", "high"),
            copy("we_l.reset", "high"),
            copy("we_l.set", "go"),
            copy("run_l.set", "go"),
            copy("op_l.en", "go"),
            any("read_l.in", vec![then(YES)]),
            any("re_l.set", vec![then(YES)]),
            Sum::new("take_trig", &[&[("r1", YES), ("trig", YES)]]),
            Sum::new("take_product", &[&[("r1", YES), ("trig", NO)]]),
            copy("re_l.reset", "r2"),
            any("run_l.reset", vec![then(NO), vec![("r3", YES)]]),
        ],
    )
}

fn store_logic() -> Vec<Sum> {
    let spread = |name| any_of(name, &[FB_Y0, FB_X1, FB_Y1, FB_COLOR]);
    vec![
        spread("byte.pass"),
        spread("byte.kill"),
        spread("half.pass"),
        spread("half.kill"),
        Sum::new("clear", &[&[("rst", YES)]]),
        Sum::new("set_color", &[&[("rst", YES)]]),
        any_of("rd_trig", &[TRIG_SIN, TRIG_COS, TRIG_SINCOS]),
        any_of("rd_product", &[MUL_Q8]),
    ]
}

fn copies(arrays: &[(&str, &[&'static str])]) -> Vec<(String, &'static str)> {
    arrays
        .iter()
        .flat_map(|(array, inputs)| inputs.iter().map(move |&i| (format!("{i}.{array}"), i)))
        .collect()
}

/// Build the link.
///
/// Inputs from the CPU as for the bridge, with `d[3]` = `wdata` bits 0, 2, 3 in place of `swap`;
/// from the GPU `busy` and `gpu_rdata[32]`. Outputs to the GPU `gpu_addr[3]`, `gpu_wdata[32]`,
/// `gpu_we`, `gpu_re`, `gpu_clk`; to the CPU `stall` and `raw[32]` for the bridge.
pub fn gpu_link(timing: LinkTiming) -> Result<BuiltTile, String> {
    let mut asm = Assembly::new("gpu_link");
    let mut walls = Walls::default();
    let start = (0, L, 0);
    let main = Wall::branch("wdata", 0..32, start, SOUTH);
    let main = shift(&mut walls, main, "byte", 0..8, 16, 8..16);
    let main = shift(&mut walls, main, "half", 0..16, 32, 16..32);
    let main = main.ahead(4).kill("clear", WEST);
    let first = main.pos().2 + 12;
    let last = first + PITCH * (REGISTERS.len() as i32 - 1);
    walls.add(main.to(last).ahead(1));
    for (k, ((name, lanes, _), (same, lift))) in REGISTERS.into_iter().zip(LIFT).enumerate() {
        assert_eq!(name, same);
        // The GPU multiplies 16-bit numbers.
        let lanes = lanes.start..lanes.end.min(if name.starts_with("mul") { 16 } else { 32 });
        let z = first + PITCH * k as i32;
        let mut row = Wall::branch(name, lanes, (1, L, z), EAST).ahead(6);
        if name == "color" {
            row = row.force("set_color", SOUTH, vec![16]);
        }
        let row = row
            .to(18)
            .latch(&format!("we_{name}"), SOUTH)
            .to(33)
            .pass(&format!("send_{name}"), SOUTH)
            .ramp(2 * lift)
            .to(COMMAND_X - 1)
            .finish();
        walls.add(row);
    }
    let command = Wall::new("command", 0..32, (COMMAND_X, L, last), NORTH)
        .to(first - 8)
        .finish();
    let command_pins = stack(command.pos(), 0..32);
    walls.add(command);

    // What comes back: one bus, two latches, one column that leads to the bridge.
    let (row1, row2) = (-30, -44);
    let back = (READ_X + 70, L, row1);
    let results = Wall::branch("gpu_rdata", 0..32, back, WEST)
        .to(back.0 - 12)
        .open(1)
        .to(READ_X + 40)
        .latch("take_trig", NORTH)
        .to(READ_X + 20)
        .pass("rd_trig", NORTH)
        .to(READ_X + 1)
        .finish();
    walls.add(results);
    let product = Wall::branch("product", 0..32, (back.0 - 13, L, row1 - 1), NORTH)
        .to(row2)
        .turn(WEST)
        .to(READ_X + 40)
        .latch("take_product", NORTH)
        .to(READ_X + 20)
        .pass("rd_product", NORTH)
        .to(READ_X + 1)
        .finish();
    walls.add(product);
    let raw = Wall::new("raw", 0..32, (READ_X, L, row1), NORTH)
        .to(row2 - 8)
        .finish();
    let raw_pins = stack(raw.pos(), 0..32);
    walls.add(raw);
    let delays = walls.build(&mut asm)?;

    // Control.
    let mut w = Wiring::default();
    let write_in = [&A[..], &["we", "mem", "rst", "wb"]].concat();
    let command_in = [&A[..], &["we", "mem", "d0", "d2", "d3"]].concat();
    let store_in = [&A[..], &["rst"]].concat();
    let shared = copies(&[("w", &write_in), ("go", &command_in[..7]), ("s", &store_in)]);
    let names: Vec<&'static str> = shared.iter().map(|c| &*c.0.clone().leak()).collect();
    let sums: Vec<Sum> = names
        .iter()
        .zip(&shared)
        .map(|(&n, &(_, i))| Sum::new(n, &[&[(i, YES)]]))
        .collect();
    let (engine_in, engine_out) = engine();
    w.logic(
        &mut asm,
        "s",
        &store_in,
        &store_logic(),
        (52, 0, first - 70),
    );
    w.logic(&mut asm, "copy", &write_in, &sums, (0, 0, first - 62));
    w.logic(&mut asm, "w", &write_in, &write_logic(), (0, 0, first + 6));
    w.logic(
        &mut asm,
        "go",
        &command_in,
        &command_logic(),
        (0, 0, first + 72),
    );
    let engine_at = (0, 0, first + 124);
    w.logic(&mut asm, "engine", &engine_in, &engine_out, engine_at);
    w.logic(
        &mut asm,
        "sel",
        &["g0", "g1", "g2"],
        &select_logic(),
        (66, 0, first + 124),
    );
    for (k, name) in ["run_l", "we_l", "clk_l", "re_l"].into_iter().enumerate() {
        let corner = (104 + 16 * k as i32, 0, first + 150);
        w.tile(&mut asm, name, &sr_latch(false), corner);
    }
    let (op, _) = latch(3);
    w.tile(&mut asm, "op_l", &op, (58, 1, first + 90));
    let quarter = |gt: u32| vec![gt / 4; 4];
    for (name, x, segments) in [
        ("low_l", 58, quarter(timing.phase + timing.settle)),
        ("high_l", 84, quarter(timing.phase)),
        ("read_l", 110, vec![timing.read, 40, timing.read]),
    ] {
        w.tile(
            &mut asm,
            name,
            &delay_line(name, &segments, NORTH)?,
            (x, 0, first + 76),
        );
    }
    for (name, input) in &shared {
        let array = name.split('.').nth(1).unwrap_or_default();
        w.link(name, &format!("{array}.{input}"));
    }
    for (from, to) in [
        ("low_l.taps4", "engine.low"),
        ("high_l.taps4", "engine.high"),
        ("read_l.taps1", "engine.r1"),
        ("read_l.taps2", "engine.r2"),
        ("read_l.taps3", "engine.r3"),
        ("we_l.q2", "engine.first"),
        ("math", "engine.math"),
        ("trig", "engine.trig"),
        ("go", "engine.go"),
        ("g0.d", "op_l.in0"),
        ("g1.d", "op_l.in1"),
        ("g2.d", "op_l.in2"),
        ("op_l.out0", "sel.g0"),
        ("op_l.out1", "sel.g1"),
        ("op_l.out2", "sel.g2"),
    ] {
        w.link(from, to);
    }
    for sum in engine_out.iter().filter(|s| s.name.contains("_l.")) {
        w.link(sum.name, sum.name);
    }

    let copy = |name: &str| vec![w.pin(&format!("copy.{name}"))];
    let inputs: Vec<(&str, Vec<P3>)> = vec![
        ("wdata", stack(start, 0..32)),
        ("a", A.iter().flat_map(|a| copy(a)).collect()),
        ("we", copy("we")),
        ("mem", copy("mem")),
        ("rst", copy("rst")),
        ("wb", copy("wb")),
        (
            "d",
            ["d0", "d2", "d3"]
                .map(|d| w.pin(&format!("go.{d}")))
                .to_vec(),
        ),
        ("busy", vec![w.pin("engine.busy")]),
        ("gpu_rdata", stack(back, 0..32)),
    ];
    let outputs: Vec<(&str, Vec<P3>)> = vec![
        (
            "gpu_addr",
            ["addr0", "addr1", "addr2"].map(|a| w.output(a)).to_vec(),
        ),
        ("gpu_wdata", command_pins),
        ("gpu_we", vec![w.output("we_l.q")]),
        ("gpu_re", vec![w.output("re_l.q")]),
        ("gpu_clk", vec![w.output("clk_l.q")]),
        ("stall", vec![w.output("run_l.q")]),
        ("raw", raw_pins),
    ];
    // Room for whoever connects the pins.
    let mut keep = Vec::new();
    for (name, pins) in &inputs[1..8] {
        for &p in pins {
            debug_assert!(asm.tile.blocks.contains_key(&p), "{name}");
            keep.extend((1..6).map(|n| add(p, scale(NORTH, n))));
        }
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
    let logic = w.logic_gt;
    let wires = w.connect(&mut asm, &keep, region)?;
    let slowest = |names: &[&str]| Wiring::slowest(&wires, names);
    let copies = A.map(|a| format!("{a}.s"));
    let copies = slowest(&copies.each_ref().map(String::as_str));
    let rows = delays["gpu_rdata"].max(delays["product"]) + delays["raw"];
    let read = 2 * logic + copies + slowest(&["rd_trig", "rd_product"]) + TOWER_GT + rows;
    if read > READ_BACK_GT {
        return Err(format!("the link needs {read} gt to show a result"));
    }
    let wires = wires.values().max().copied().unwrap_or(0);
    let named =
        |ports: Vec<(&str, Vec<P3>)>| ports.into_iter().map(|(n, p)| (n.to_string(), p)).collect();
    asm.tile.inputs = named(inputs);
    asm.tile.outputs = named(outputs);
    Ok(asm.finish(3 * (logic + wires) + delays["wdata"])?.0)
}
