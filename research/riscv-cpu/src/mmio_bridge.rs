//! The registers at `0x4000_0000`.
//!
//! ```text
//!  wdata ─ spread byte ─ clear ─┬─ X0 ── latch ── gate ─┬─ load aligner ─ rdata
//!                               ├─ Y0 ── latch ── gate ─┤
//!                               ├─ …                    ├─ gate ─ CYCLE_LO
//!                               └─ MUL_B latch ── gate ─┴─ gate ─ FRAME_COUNT
//! ```
//!
//! Coordinates and color are kept in the byte lanes they have in `FB_LINE_PACKED` and
//! `FB_PLOT_PACKED`, so a packed store latches them all at once. A store to a single register
//! first copies its low byte to all lanes, and a load brings the lane back down through a load
//! aligner. Coordinates have 7 bits and the angle 8, as in the GPU: anything above is lost.
//!
//! The tile sits behind the store path. `a` is `addr[6:2]`; `we` says that the instruction is a
//! store to this region and `mem` is the strobe that carries it out.

use std::ops::Range;

use crate::assembly::{after, flipped, Assembly, Flip};
use crate::contract::{add, scale, BuiltTile, EAST, NORTH, P3, SOUTH, WEST};
use crate::logic::{Literal, Sum};
use crate::lsu::{load_aligner, shift, stack, LOAD_LEAD};
use crate::parts;
use crate::wall::{Wall, Walls, TOWER_GT};
use crate::wiring::Wiring;

/// Level of bit 0 inside the tiles of this module and [`crate::gpu_link`].
pub(crate) const L: i32 = 16;
/// Column of the read bus in both tiles.
pub(crate) const READ_X: i32 = 46;
pub(crate) const PITCH: i32 = 10;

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

/// Name, lanes and the stores that write it.
pub(crate) const REGISTERS: [(&str, Range<i32>, &[u32]); 8] = [
    ("x0", 0..7, &[FB_X0, FB_PLOT_PACKED, FB_LINE_PACKED]),
    ("y0", 8..15, &[FB_Y0, FB_PLOT_PACKED, FB_LINE_PACKED]),
    ("x1", 16..23, &[FB_X1, FB_LINE_PACKED]),
    ("y1", 24..31, &[FB_Y1, FB_LINE_PACKED]),
    ("color", 16..17, &[FB_COLOR, FB_PLOT_PACKED]),
    ("angle", 0..8, &[TRIG_ANGLE]),
    ("mul_a", 0..32, &[MUL_A]),
    ("mul_b", 0..32, &[MUL_B]),
];

pub(crate) const A: [&str; 5] = ["a0", "a1", "a2", "a3", "a4"];

pub(crate) fn at(index: u32) -> Vec<Literal> {
    A.iter()
        .enumerate()
        .map(|(b, &a)| (a, index >> b & 1 == 1))
        .collect()
}

pub(crate) fn any(name: &'static str, products: Vec<Vec<Literal>>) -> Sum {
    let slices: Vec<&[Literal]> = products.iter().map(Vec::as_slice).collect();
    Sum::new(name, &slices)
}

pub(crate) fn any_of(name: &'static str, indices: &[u32]) -> Sum {
    any(name, indices.iter().map(|&i| at(i)).collect())
}

/// Latch enables. A reset cycle writes zeros everywhere.
pub(crate) fn write_logic() -> Vec<Sum> {
    const NAMES: [&str; 8] = [
        "we_x0", "we_y0", "we_x1", "we_y1", "we_color", "we_angle", "we_mul_a", "we_mul_b",
    ];
    NAMES
        .into_iter()
        .zip(&REGISTERS)
        .map(|(name, (_, _, stores))| {
            let store = |&i: &u32| [at(i), vec![("we", true), ("mem", true)]].concat();
            let mut products: Vec<Vec<Literal>> = stores.iter().map(store).collect();
            products.push(vec![("rst", true), ("wb", true)]);
            any(name, products)
        })
        .collect()
}

/// Everything else that happens on a store or in a reset cycle.
fn side_logic() -> Vec<Sum> {
    let spread = |name| any_of(name, &[FB_Y0, FB_X1, FB_Y1, FB_COLOR]);
    let copy = |name, input| Sum::new(name, &[&[(input, true)]]);
    let swap = [
        at(FB_CMD),
        vec![("we", true), ("mem", true), ("swap", true)],
    ]
    .concat();
    vec![
        spread("byte.pass"),
        spread("byte.kill"),
        spread("half.pass"),
        spread("half.kill"),
        any("frame.clk", vec![swap, vec![("rst", true), ("wb", true)]]),
        copy("frame.reset", "rst"),
        copy("cycle.clk", "wb"),
        copy("cycle.reset", "rst"),
        copy("clear", "rst"),
        copy("set_color", "rst"),
    ]
}

/// Read selects, and the access the load aligner makes to bring the lanes down.
fn read_logic() -> Vec<Sum> {
    vec![
        any_of("rd_x0", &[FB_X0]),
        any_of("rd_y0", &[FB_Y0]),
        any_of("rd_x1", &[FB_X1]),
        any_of("rd_y1", &[FB_Y1]),
        any_of("rd_color", &[FB_COLOR]),
        any_of("rd_angle", &[TRIG_ANGLE]),
        any_of("rd_mul_a", &[MUL_A]),
        any_of("rd_mul_b", &[MUL_B]),
        any_of("rd_status", &[FB_STATUS]),
        any_of("rd_front", &[FB_STATUS]),
        any_of("rd_cycle", &[CYCLE_LO]),
        any_of("rd_frame", &[FRAME_COUNT]),
        any_of("lane0", &[FB_Y0, FB_Y1]),
        any_of("lane1", &[FB_X1, FB_Y1, FB_COLOR, TRIG_COS]),
        any_of("half", &[TRIG_SIN, TRIG_COS, MUL_Q8]),
        any(
            "word",
            vec![
                vec![("a4", true)],
                at(FB_STATUS),
                at(TRIG_ANGLE),
                at(TRIG_SINCOS),
                vec![("a3", true), ("a2", true), ("a1", false)],
            ],
        ),
        any("unsigned", vec![vec![("a3", false)]]),
    ]
}

/// One copy of every shared input for each of the arrays above.
fn copies() -> (Vec<&'static str>, Vec<Sum>) {
    const COPIES: [(&str, &str); 21] = [
        ("a0.w", "a0"),
        ("a1.w", "a1"),
        ("a2.w", "a2"),
        ("a3.w", "a3"),
        ("a4.w", "a4"),
        ("we.w", "we"),
        ("mem.w", "mem"),
        ("rst.w", "rst"),
        ("wb.w", "wb"),
        ("a0.s", "a0"),
        ("a1.s", "a1"),
        ("a2.s", "a2"),
        ("a3.s", "a3"),
        ("a4.s", "a4"),
        ("we.s", "we"),
        ("mem.s", "mem"),
        ("rst.s", "rst"),
        ("wb.s", "wb"),
        ("a0.r", "a0"),
        ("a1.r", "a1"),
        ("a2.r", "a2"),
    ];
    let sums = COPIES
        .iter()
        .map(|&(name, input)| Sum::new(name, &[&[(input, true)]]))
        .chain([
            Sum::new("a3.r", &[&[("a3", true)]]),
            Sum::new("a4.r", &[&[("a4", true)]]),
        ])
        .collect();
    (
        vec!["a0", "a1", "a2", "a3", "a4", "we", "mem", "rst", "wb"],
        sums,
    )
}

/// What a register reads after stores to an otherwise reset bridge without a GPU.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Model {
    lanes: u32,
    color: u32,
    angle: u32,
    mul: [u32; 2],
    pub cycles: u32,
    pub frames: u32,
}

impl Default for Model {
    fn default() -> Self {
        Self {
            lanes: 0,
            color: 1,
            angle: 0,
            mul: [0; 2],
            cycles: 0,
            frames: 0,
        }
    }
}

impl Model {
    pub fn store(&mut self, index: u32, v: u32) {
        let mut lane = |k: u32, v: u32| {
            self.lanes = self.lanes & !(0xFF << (8 * k)) | (v & 0x7F) << (8 * k);
        };
        match index {
            FB_CMD => self.frames += v >> 1 & 1,
            FB_X0 | FB_Y0 | FB_X1 | FB_Y1 => lane(index - FB_X0, v),
            FB_COLOR => self.color = v & 1,
            FB_PLOT_PACKED => {
                lane(0, v);
                lane(1, v >> 8);
                self.color = v >> 16 & 1;
            }
            FB_LINE_PACKED => (0..4).for_each(|k| lane(k, v >> (8 * k))),
            TRIG_ANGLE => self.angle = v & 0xFF,
            MUL_A | MUL_B => self.mul[(index - MUL_A) as usize] = v,
            _ => {}
        }
    }

    pub fn load(&self, index: u32) -> u32 {
        match index {
            FB_STATUS => 0x0180_8000 | (self.frames & 1) << 1,
            FB_X0 | FB_Y0 | FB_X1 | FB_Y1 => self.lanes >> (8 * (index - FB_X0)) & 0x7F,
            FB_COLOR => self.color,
            TRIG_ANGLE => self.angle,
            MUL_A | MUL_B => self.mul[(index - MUL_A) as usize],
            CYCLE_LO => self.cycles,
            FRAME_COUNT => self.frames,
            _ => 0,
        }
    }
}

/// Build the register file of the bridge.
///
/// Inputs `wdata[32]`, `a[5]`, `we`, `swap` (`wdata[1]` once more), `mem`, `rst`, `wb`; output
/// `rdata[32]`, 0 for registers that do not exist.
///
/// With `results` there is one more input `raw[32]`, onto which [`crate::gpu_link`] puts what the
/// GPU has calculated.
pub fn mmio_bridge(results: bool) -> Result<BuiltTile, String> {
    let mut asm = Assembly::new("mmio_bridge");
    let mut walls = Walls::default();
    let start = (0, L, 0);
    let main = Wall::branch("wdata", 0..32, start, SOUTH);
    let main = shift(&mut walls, main, "byte", 0..8, 16, 8..16);
    let main = shift(&mut walls, main, "half", 0..16, 32, 16..32);
    let main = main.ahead(4).kill("clear", WEST);
    let first = main.pos().2 + 12;
    let row_z = |k: usize| first + PITCH * k as i32;
    let last = row_z(REGISTERS.len() - 1);
    walls.add(main.to(last).ahead(1));

    for (k, (name, lanes, _)) in REGISTERS.into_iter().enumerate() {
        let mut row = Wall::branch(name, lanes, (1, L, row_z(k)), EAST).ahead(6);
        if name == "color" {
            row = row.force("set_color", SOUTH, vec![16]);
        }
        let row = row
            .to(18)
            .latch(&format!("we_{name}"), SOUTH)
            .to(33)
            .pass(&format!("rd_{name}"), SOUTH)
            .to(READ_X - 1)
            .finish();
        walls.add(row);
    }

    let load = flipped(load_aligner()?, Flip::Z);
    let pin = load.inputs["data"][0];
    let load_at = (READ_X - pin.0, L - pin.1, first - 14 - pin.2);
    asm.place(&load, load_at, "load");
    let raw = (READ_X, L, last + 12);
    let read = if results {
        Wall::branch("read", 0..32, raw, NORTH)
    } else {
        Wall::new("read", 0..32, (READ_X, L, last), NORTH)
    };
    let read = read
        .to(first - 4)
        .force("rd_status", EAST, vec![15, 23, 24])
        .to(first - 13)
        .finish();
    walls.add(read);

    // The counters stand east, their bit 2 in lane 0.
    let counter = flipped(parts::counter(), Flip::X);
    let q = counter.outputs["pc"][2];
    let counter_x = READ_X + 26;
    for (name, z) in [("cycle", first + 5), ("frame", first + 45)] {
        let corner = (counter_x - q.0, L - q.1, z - q.2);
        asm.place(&counter, corner, name);
        let row = Wall::new(name, 0..30, (counter_x - 1, L, z), WEST)
            .to(counter_x - 8)
            .pass(&format!("rd_{name}"), NORTH)
            .to(READ_X + 1)
            .finish();
        walls.add(row);
    }
    let front = Wall::branch("front", 0..1, (counter_x - 4, L, first + 46), SOUTH)
        .ahead(8)
        .turn(WEST)
        .ramp(2)
        .pass("rd_front", SOUTH)
        .to(READ_X + 1)
        .finish();
    walls.add(front);
    let delays = walls.build(&mut asm)?;

    // Control.
    let mut w = Wiring::default();
    let (shared, sums) = copies();
    let write_in = [&A[..], &["we", "mem", "rst", "wb"]].concat();
    let side_in = [&A[..], &["we", "mem", "swap", "rst", "wb"]].concat();
    w.logic(&mut asm, "copy", &shared, &sums, (0, 0, first - 60));
    w.logic(&mut asm, "w", &write_in, &write_logic(), (0, 0, first + 6));
    w.logic(&mut asm, "s", &side_in, &side_logic(), (0, 0, first + 72));
    w.logic(&mut asm, "r", &A, &read_logic(), (54, 0, first + 14));
    for (port, pins) in &load.inputs {
        for (b, &p) in pins.iter().enumerate().filter(|_| port != "data") {
            w.sink(format!("load.{port}{b}"), add(p, load_at), NORTH);
        }
    }
    for (input, array) in [(&write_in, "w"), (&side_in, "s"), (&A.to_vec(), "r")] {
        for i in input.iter().filter(|&&i| i != "swap") {
            w.link(&format!("{i}.{array}"), &format!("{array}.{i}"));
        }
    }
    for (from, to) in [
        ("lane0", "a0"),
        ("lane1", "a1"),
        ("half", "size0"),
        ("word", "size1"),
        ("unsigned", "unsigned0"),
    ] {
        w.link(from, &format!("load.{to}"));
    }
    // The counters' pins are ports of the tile until they are wired.
    for name in ["cycle", "frame"] {
        for pin in ["clk", "reset"] {
            let port = format!("{name}.{pin}");
            let p = asm
                .tile
                .inputs
                .remove(&port)
                .ok_or("a counter without pins")?[0];
            w.sink(port.clone(), p, SOUTH);
            w.link(&port, &port);
        }
    }

    let port = |name: &str| w.pin(name);
    let one = |name: &str| vec![port(name)];
    let mut inputs: Vec<(&str, Vec<P3>)> = vec![
        ("wdata", stack(start, 0..32)),
        ("a", (0..5).map(|b| port(&format!("copy.a{b}"))).collect()),
        ("we", one("copy.we")),
        ("mem", one("copy.mem")),
        ("rst", one("copy.rst")),
        ("wb", one("copy.wb")),
        ("swap", one("s.swap")),
    ];
    let out: Vec<P3> = load.outputs["out"]
        .iter()
        .map(|&p| add(p, load_at))
        .collect();
    let mut keep: Vec<P3> = inputs[1..]
        .iter()
        .flat_map(|(_, pins)| {
            pins.iter()
                .flat_map(|&p| (1..5).map(move |n| add(p, scale(NORTH, n))))
        })
        .collect();
    keep.push(after(out[0], NORTH));
    if results {
        inputs.push(("raw", stack(raw, 0..32)));
    }
    let (lo, hi) = asm.tile.bounds();
    let region = (add(lo, (-8, 1, -8)), (hi.0 + 8, L + 40, hi.2 + 8));
    let logic = 2 * w.logic_gt;
    let wires = w.connect(&mut asm, &keep, region)?;
    asm.tile.inputs = inputs
        .into_iter()
        .map(|(n, p)| (n.to_string(), p))
        .collect();
    asm.tile.outputs = [("rdata".to_string(), out)].into();
    // From the address: the copy, the read logic, then the chosen register's lanes. The controls
    // of the aligner come from the same logic.
    let copies = A.map(|a| format!("{a}.r"));
    let copies = Wiring::slowest(&wires, &copies.each_ref().map(String::as_str));
    let outputs: Vec<&str> = read_logic().iter().map(|s| s.name).collect();
    let chosen = logic + copies + Wiring::slowest(&wires, &outputs);
    let latency = chosen + (TOWER_GT + delays["read"]).max(LOAD_LEAD) + load.latency_gt;
    Ok(asm.finish(latency)?.0)
}
