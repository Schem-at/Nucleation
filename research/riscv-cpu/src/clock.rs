//! The sequencer: one token walks down a delay line and fires `FETCH`, `EXEC`, `MEM`, `WB`.
//!
//! There is always exactly one token, either in the line or parked in the `PARK` latch. It
//! leaves by setting the `GO` latch, which stays set until `PARK` is clear and cannot be set
//! again before the token is back. Levers therefore cannot create a second token, cut a strobe
//! short or stop an instruction half-way:
//!
//! - `run` low, `stall` high or `HALT` set: the token parks when the instruction is complete.
//! - `reset` is remembered until a cycle can take it. That cycle runs with `rst` high; it
//!   suppresses `EXEC` and `MEM` and keeps `WB`, which clocks zeros into PC and registers.
//! - `halt_req` at `EXEC` sets `HALT`. It suppresses `MEM` and `WB` of the same instruction, so
//!   the PC stays on the `EBREAK`. Only a reset cycle clears it.

use crate::bus;
use crate::contract::{add, neg, scale, BuiltTile, EAST, NORTH, P3, SOUTH, STONE, WEST};
use crate::logic::{delay_line, pla, sr_latch, Literal, Sum};
use crate::route::{connect, Net};

/// Distances between strobes in game ticks. All must be even.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ClockConfig {
    /// From the start of the cycle to `FETCH`: PC to instruction latch.
    pub fetch: u32,
    /// `FETCH` to `EXEC`: decode, register read, ALU, branch decision.
    pub exec: u32,
    /// `EXEC` to `MEM`: memory read and writeback multiplexer. `HALT` also needs this long to
    /// suppress `MEM`.
    pub mem: u32,
    /// `MEM` to `WB`.
    pub wb: u32,
    /// `WB` to the earliest start of the next cycle: hold time of the registers.
    pub tail: u32,
    /// Strobe width.
    pub pulse: u32,
}

impl ClockConfig {
    /// The computer without GPU, with memories of up to 2,048 words, see [`crate::plan::budgets`].
    pub const CORE: Self = Self {
        fetch: 270,
        exec: 500,
        mem: 620,
        wb: 130,
        tail: 70,
        pulse: 8,
    };
    /// The same with GPU, whose registers take longer to read than the memories, and whose link has
    /// to stop the sequencer in time.
    pub const WITH_GPU: Self = Self {
        fetch: 240,
        mem: 980,
        tail: 100,
        ..Self::CORE
    };
    /// The shortest cycle the sequencer itself supports.
    pub const FASTEST: Self = Self {
        fetch: 100,
        exec: 40,
        mem: 80,
        wb: 40,
        tail: 40,
        pulse: 8,
    };

    pub fn validate(&self) -> Result<(), String> {
        let least = Self::FASTEST;
        let all = [
            ("fetch", self.fetch, least.fetch),
            ("exec", self.exec, least.exec),
            ("mem", self.mem, least.mem),
            ("wb", self.wb, least.wb),
            ("tail", self.tail, least.tail),
            ("pulse", self.pulse, least.pulse),
        ];
        for (name, gt, min) in all {
            if gt < min || gt % 2 == 1 {
                return Err(format!("{name} = {gt} gt, need an even number from {min}"));
            }
        }
        if self.pulse > 24 {
            return Err(format!(
                "pulse = {} gt is longer than the launch pulse",
                self.pulse
            ));
        }
        Ok(())
    }

    /// Sum of the slots. The full period adds [`RELAUNCH_GT`].
    pub const fn slots(&self) -> u32 {
        self.fetch + self.exec + self.mem + self.wb + self.tail
    }

    /// Game ticks per instruction.
    pub const fn period(&self) -> u32 {
        self.slots() + RELAUNCH_GT
    }
}

/// From the end of the last slot through `PARK` and the launch to the next cycle's first slot.
pub const RELAUNCH_GT: u32 = 138;

/// How long before the end of the last slot `stall` must be high to hold the next instruction back.
pub const STALL_SETUP_GT: u32 = 20;

pub const STROBES: [&str; 4] = ["fetch", "exec", "mem", "wb"];
pub const LEVELS: [&str; 4] = ["rst", "halted", "parked", "data"];

const INPUTS: [&str; 13] = [
    "run", "stall", "halt_req", "req", "parked", "halt", "rst_on", "n0", "n1", "t1", "t2", "t3",
    "t4",
];

/// The control equations. `t1`–`t4` are the line taps, `n0`/`n1` the launch and its echo one
/// pulse width later.
pub fn equations() -> Vec<Sum> {
    const YES: bool = true;
    const NO: bool = false;
    let one = |name, product: &[Literal]| Sum::new(name, &[product]);
    vec![
        one("fetch", &[("t1", YES)]),
        one("exec", &[("rst_on", NO), ("t2", YES)]),
        one("mem", &[("halt", NO), ("rst_on", NO), ("t3", YES)]),
        one("wb", &[("halt", NO), ("t4", YES)]),
        one("rst", &[("rst_on", YES)]),
        one("halted", &[("halt", YES)]),
        one("parked", &[("parked", YES)]),
        Sum::new(
            "launch",
            &[
                &[("run", YES), ("stall", NO), ("parked", YES), ("halt", NO)],
                &[("req", YES), ("parked", YES)],
            ],
        ),
        one("token", &[("n0", YES), ("n1", NO)]),
        one("park_clr", &[("n0", YES)]),
        one(
            "halt_set",
            &[("halt_req", YES), ("rst_on", NO), ("t2", YES)],
        ),
        one("halt_clr", &[("rst_on", YES), ("t1", YES)]),
        one("req_clr", &[("rst_on", YES), ("t1", YES)]),
        one("data_set", &[("t1", YES)]),
        one("data_clr", &[("t4", YES)]),
    ]
}

/// Cells kept clear in front of every output.
const EXIT: i32 = 8;

/// Build the sequencer.
///
/// Inputs: `run`, `stall`, `halt_req`, `reset`. Outputs: the [`STROBES`] and the [`LEVELS`].
/// `data` is high from `FETCH` to `WB`: the instruction is latched and the instruction memory
/// may serve a load.
pub fn sequencer(cfg: &ClockConfig) -> Result<BuiltTile, String> {
    cfg.validate()?;
    let mut t = BuiltTile::new("sequencer");
    let mut parts = Parts { nets: Vec::new() };
    t.place(&pla("control", &INPUTS, &equations()), (0, 0, 0), "");

    // Storage in a row north of the array, delay lines behind it.
    for (name, x, set) in [
        ("park", 2, true),
        ("go", 16, false),
        ("req", 30, false),
        ("halt", 44, false),
        ("data_l", 58, false),
    ] {
        t.place(&sr_latch(set), (x, 0, -20), &format!("{name}."));
    }
    t.place(&bus::latch(1).0, (74, 1, -20), "rst_l.");
    t.place(
        &delay_line("launch", &[cfg.pulse], NORTH)?,
        (32, 0, -34),
        "launch.",
    );
    let segments = [cfg.fetch, cfg.exec, cfg.mem, cfg.wb, cfg.tail];
    t.place(
        &delay_line("phases", &segments, NORTH)?,
        (2, 0, -34),
        "line.",
    );

    let pins = ["run", "stall", "halt_req", "reset"];
    for (i, name) in pins.iter().enumerate() {
        let p = (-14, 1, -26 + 6 * i as i32);
        t.repeater(p, EAST, 1, STONE);
        t.outputs.insert(format!("pin.{name}"), vec![p]);
    }

    let ring = Some(0);
    let echo = Some(1);
    for name in &pins[..3] {
        parts.wire(&t, &format!("pin.{name}"), 0, name, SOUTH, None);
    }
    parts.wire(&t, "pin.reset", 0, "req.set", WEST, None);
    parts.wire(&t, "launch", 0, "go.set", WEST, None);
    parts.wire(&t, "park.nq", 0, "go.reset", EAST, None);
    parts.wire(&t, "go.safe", 0, "launch.in", EAST, None);
    parts.wire(&t, "launch.taps", 0, "n0", SOUTH, echo);
    parts.wire(&t, "launch.taps", 1, "n1", SOUTH, echo);
    parts.wire(&t, "park_clr", 0, "park.reset", EAST, None);
    parts.wire(&t, "token", 0, "line.in", EAST, None);
    for (k, tap) in ["t1", "t2", "t3", "t4"].into_iter().enumerate() {
        parts.wire(&t, "line.taps", k + 1, tap, SOUTH, ring);
    }
    parts.wire(&t, "line.taps", 5, "park.set", WEST, None);
    parts.wire(&t, "park.q", 0, "rst_l.en", SOUTH, None);
    parts.wire(&t, "park.q2", 0, "parked", SOUTH, None);
    parts.wire(&t, "req.q", 0, "rst_l.in", EAST, None);
    parts.wire(&t, "req.q2", 0, "req", SOUTH, None);
    parts.wire(&t, "req_clr", 0, "req.reset", EAST, None);
    parts.wire(&t, "halt_set", 0, "halt.set", WEST, None);
    parts.wire(&t, "halt_clr", 0, "halt.reset", EAST, None);
    parts.wire(&t, "halt.q2", 0, "halt", SOUTH, None);
    parts.wire(&t, "rst_l.out", 0, "rst_on", SOUTH, None);
    parts.wire(&t, "data_set", 0, "data_l.set", WEST, None);
    parts.wire(&t, "data_clr", 0, "data_l.reset", EAST, None);

    // What stays visible, and the cells their users will need.
    let mut outputs: Vec<(String, P3, P3)> = STROBES
        .iter()
        .chain(&LEVELS[..3])
        .map(|n| (n.to_string(), t.outputs[*n][0], EAST))
        .collect();
    outputs.push(("data".into(), t.outputs["data_l.q2"][0], SOUTH));
    // Enough of them that a wire can leave between the others.
    let exit = |&(_, p, flow): &(String, P3, P3)| (1..=EXIT).map(move |n| add(p, scale(flow, n)));
    let mut keep: Vec<P3> = outputs.iter().flat_map(exit).collect();
    let inputs = pins.map(|n| (n.to_string(), t.outputs[&format!("pin.{n}")].clone()));
    keep.extend(inputs.iter().map(|(_, p)| add(p[0], neg(EAST))));

    connect(&mut t, &parts.nets, &keep, 8)?;
    t.inputs = inputs.into_iter().collect();
    t.outputs = outputs.into_iter().map(|(n, p, _)| (n, vec![p])).collect();
    Ok(t.finish(cfg.slots()))
}

struct Parts {
    nets: Vec<Net>,
}

impl Parts {
    fn wire(
        &mut self,
        t: &BuiltTile,
        from: &str,
        bit: usize,
        to: &str,
        flow: P3,
        group: Option<u8>,
    ) {
        let from = t
            .outputs
            .get(from)
            .unwrap_or_else(|| panic!("no output {from}"))[bit];
        let to = t.inputs.get(to).unwrap_or_else(|| panic!("no input {to}"))[0];
        self.nets.push(Net {
            from,
            to,
            flow,
            group,
        });
    }
}
