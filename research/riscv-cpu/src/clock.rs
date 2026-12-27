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
use crate::contract::{add, neg, scale, BuiltTile, EAST, P3, SOUTH, STONE, WEST};
use crate::logic::{delay_coil, delay_line, pla, sr_latch, Literal, Sum};
use crate::route::{connect_within, Net};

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
    /// Slow enough for any plan of the computer without GPU, with memories of up to 2,048 words. The
    /// search for places starts with it; the machines have faster clocks, see [`crate::cpu::refit`].
    pub const CORE: Self = Self {
        fetch: 110,
        exec: 440,
        mem: 440,
        wb: 186,
        tail: 40,
        pulse: 8,
    };
    /// The same with GPU, whose registers take longer to read than the memories, and whose link has
    /// to stop the sequencer in time.
    pub const WITH_GPU: Self = Self {
        mem: 780,
        ..Self::CORE
    };
    /// The shortest cycle the sequencer itself supports.
    pub const FASTEST: Self = Self {
        fetch: 40,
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
pub const RELAUNCH_GT: u32 = 112;

/// The part of it that is spent inside latches, arrays and lines.
const PARTS_GT: u32 = 74;

/// How long before the end of the last slot `stall` must be high to hold the next instruction back.
pub const STALL_SETUP_GT: u32 = 20;

pub const STROBES: [&str; 4] = ["fetch", "exec", "mem", "wb"];
pub const LEVELS: [&str; 4] = ["rst", "halted", "parked", "data"];

/// What the two arrays read. `halt` goes to both.
const STROBE_INPUTS: [&str; 7] = ["t1", "t2", "t3", "t4", "rst_on", "halt", "halt_req"];
const LAUNCH_INPUTS: [&str; 7] = ["n0", "n1", "run", "stall", "parked", "req", "halt"];

const YES: bool = true;
const NO: bool = false;

fn one(name: &'static str, product: &[Literal]) -> Sum {
    Sum::new(name, &[product])
}

/// What the line taps `t1`–`t4` do.
fn strobe_equations() -> Vec<Sum> {
    vec![
        one("fetch", &[("t1", YES)]),
        one("exec", &[("rst_on", NO), ("t2", YES)]),
        one("mem", &[("halt", NO), ("rst_on", NO), ("t3", YES)]),
        one("wb", &[("halt", NO), ("t4", YES)]),
        one("rst", &[("rst_on", YES)]),
        one("halted", &[("halt", YES)]),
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

/// When a token leaves. `n0` and `n1` are the launch and its echo one pulse width later.
fn launch_equations() -> Vec<Sum> {
    vec![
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
    ]
}

/// Cells kept clear in front of every output.
const EXIT: i32 = 8;

/// Build the sequencer.
///
/// In the north the strobes' array, its latches and the delay line, coiled up, lie above each
/// other, in the south the launch array above its latches.
///
/// Inputs: `run`, `stall`, `halt_req`, `reset`. Outputs: the [`STROBES`] and the [`LEVELS`].
/// `data` is high from `FETCH` to `WB`: the instruction is latched and the instruction memory
/// may serve a load.
pub fn sequencer(cfg: &ClockConfig) -> Result<BuiltTile, String> {
    cfg.validate()?;
    // The way round depends a little on where the coil ends. Its last segment makes up for that.
    let mut tail = cfg.tail;
    for _ in 0..5 {
        let (t, relaunch) = wired(cfg, tail)?;
        if tail + relaunch == cfg.tail + RELAUNCH_GT {
            return Ok(t);
        }
        tail = (cfg.tail + RELAUNCH_GT)
            .checked_sub(relaunch)
            .ok_or(format!("the relaunch takes {relaunch} gt"))?;
    }
    Err(format!("the relaunch of {cfg:?} does not settle"))
}

/// Levels of the latches of the strobes, of the launch array, and of the coil.
const DECK: i32 = 8;
const LAUNCH: i32 = 10;
const COIL: i32 = 12;

/// The sequencer with a last segment of `tail`, and the ticks from the end of that to `line.in`
/// and its first tap.
fn wired(cfg: &ClockConfig, tail: u32) -> Result<(BuiltTile, u32), String> {
    let mut t = BuiltTile::new("sequencer");
    let mut parts = Parts { nets: Vec::new() };
    let strobes = pla("strobes", &STROBE_INPUTS, &strobe_equations());
    let launcher = pla("launcher", &LAUNCH_INPUTS, &launch_equations());
    t.place(&strobes, (4, 0, 0), "s.");
    t.place(&launcher, (4, LAUNCH - 2, 25), "l.");
    let segments = [cfg.fetch, cfg.exec, cfg.mem, cfg.wb, tail];
    t.place(&delay_coil("phases", &segments)?, (4, COIL, -4), "line.");
    for (name, corner, set) in [
        ("req", (4, DECK, 4), false),
        ("halt", (17, DECK, 4), false),
        ("data_l", (30, DECK, 4), false),
        ("park", (4, 2, 28), true),
        ("go", (17, 2, 28), false),
    ] {
        t.place(&sr_latch(set), corner, &format!("{name}."));
    }
    t.place(&bus::latch(1).0, (10, DECK, 16), "rst_l.");
    let launch = delay_line("launch", &[cfg.pulse], SOUTH)?;
    t.place(&launch, (29, 2, 28), "launch.");

    let pins = ["run", "stall", "halt_req", "reset"];
    for (i, name) in pins.iter().enumerate() {
        let p = (0, 1, 2 + 9 * i as i32);
        t.repeater(p, EAST, 1, STONE);
        t.outputs.insert(format!("pin.{name}"), vec![p]);
    }

    let ring = Some(0);
    let echo = Some(1);
    for (from, bit, to, flow, group) in [
        ("line.taps", 5, "park.set", WEST, None),
        ("launch.taps", 0, "l.n0", SOUTH, echo),
        ("launch.taps", 1, "l.n1", SOUTH, echo),
        ("l.token", 0, "line.in", EAST, None),
        ("line.taps", 1, "s.t1", SOUTH, ring),
        ("line.taps", 2, "s.t2", SOUTH, ring),
        ("line.taps", 3, "s.t3", SOUTH, ring),
        ("line.taps", 4, "s.t4", SOUTH, ring),
        ("pin.run", 0, "l.run", SOUTH, None),
        ("pin.stall", 0, "l.stall", SOUTH, None),
        ("pin.halt_req", 0, "s.halt_req", SOUTH, None),
        ("pin.reset", 0, "req.set", WEST, None),
        ("l.launch", 0, "go.set", WEST, None),
        ("park.nq", 0, "go.reset", EAST, None),
        ("go.safe", 0, "launch.in", EAST, None),
        ("l.park_clr", 0, "park.reset", EAST, None),
        ("park.q", 0, "rst_l.en", SOUTH, None),
        ("park.q2", 0, "l.parked", SOUTH, None),
        ("req.q", 0, "rst_l.in", EAST, None),
        ("req.q2", 0, "l.req", SOUTH, None),
        ("s.req_clr", 0, "req.reset", EAST, None),
        ("s.halt_set", 0, "halt.set", WEST, None),
        ("s.halt_clr", 0, "halt.reset", EAST, None),
        ("halt.q", 0, "s.halt", SOUTH, None),
        ("halt.q2", 0, "l.halt", SOUTH, None),
        ("rst_l.out", 0, "s.rst_on", SOUTH, None),
        ("s.data_set", 0, "data_l.set", WEST, None),
        ("s.data_clr", 0, "data_l.reset", EAST, None),
    ] {
        parts.wire(&t, from, bit, to, flow, group);
    }

    // What stays visible, and the cells their users will need.
    let mut outputs: Vec<(String, P3, P3)> = ["s.fetch", "s.exec", "s.mem", "s.wb", "s.rst"]
        .iter()
        .chain(&["s.halted", "l.parked"])
        .map(|n| (n[2..].to_string(), t.outputs[*n][0], EAST))
        .collect();
    outputs.push(("data".into(), t.outputs["data_l.q2"][0], SOUTH));
    // Enough of them that a wire can leave between the others.
    let exit = |&(_, p, flow): &(String, P3, P3)| (1..=EXIT).map(move |n| add(p, scale(flow, n)));
    let mut keep: Vec<P3> = outputs.iter().flat_map(exit).collect();
    let inputs = pins.map(|n| (n.to_string(), t.outputs[&format!("pin.{n}")].clone()));
    keep.extend(inputs.iter().map(|(_, p)| add(p[0], neg(EAST))));

    let lo = t.bounds().0;
    let region = ((0, lo.1 + 1, -6), (41, lo.1 + 15, 35));
    let delays = connect_within(&mut t, &parts.nets, &keep, region)?;
    // The token's way round: `line.taps` to `park.set`, `parked`, `go`, `launch`, `n0`, `line.in`.
    let round: u32 = [0, 17, 12, 14, 1, 3].iter().map(|&k| delays[k]).sum();
    let relaunch = round + PARTS_GT;
    t.inputs = inputs.into_iter().collect();
    t.outputs = outputs.into_iter().map(|(n, p, _)| (n, vec![p])).collect();
    Ok((t.finish(cfg.slots()), relaunch))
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
