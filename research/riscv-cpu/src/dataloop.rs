//! The data loop of the computer in its smallest closed form, as one physical build.
//!
//! ```text
//!        ┌── gate(rst) ── state latch (WB) ── result latch (MEM) ──┐
//!        └──── four corners, one lane sideways, bit 31 inverted ───┘
//! ```
//!
//! The state latch stands for PC and registers, the result latch for the writeback register,
//! and the way back for all logic between them. The shift makes it a 32-bit Johnson counter:
//! every cycle moves every bit and the sequence only repeats after 64 cycles, so one lost,
//! doubled or late strobe shows up in all later states.

use crate::bus::{self, Bus};
use crate::clock::{sequencer, ClockConfig};
use crate::contract::{add, neg, BuiltTile, BIT_PITCH, EAST, P3, SOUTH};
use crate::route::{connect, Net};

const WIDTH: usize = 32;
/// Lane level of latches and gate inputs, and of the gate outputs.
const LANES_Y: i32 = 3;
const GATED_Y: i32 = 4;

/// The loop, and how long a change of the result latch takes to arrive at the state latch.
pub struct DataLoop {
    pub tile: BuiltTile,
    pub way_back_gt: u32,
}

/// The state that follows `s`.
pub fn next_state(s: u64) -> u64 {
    (s << 1 & 0xFFFF_FFFF) | (!s >> 31 & 1)
}

/// Build the loop with its sequencer. Inputs are those of the sequencer; `state` and `result`
/// are the latch outputs.
pub fn build(cfg: &ClockConfig) -> Result<DataLoop, String> {
    let mut t = BuiltTile::new("data_loop");
    let (gate, gate_t) = bus::gate(WIDTH);
    let (latch, latch_t) = bus::latch(WIDTH);
    let start = |port: P3| add(port, EAST);

    t.place(&gate, (0, 0, 0), "gate.");
    let state_x = 18;
    t.place(&latch, (state_x, 0, 0), "state.");
    let result_x = 42;
    t.place(&latch, (result_x, 0, 0), "result.");

    // The last cell of each bus is a repeater right before the next pin.
    let from = start(t.outputs["gate.out"][0]);
    let gate_to_state = Bus::flat(from, EAST, WIDTH)
        .sink(GATED_Y - LANES_Y)
        .ahead(state_x - 1 - from.0 - 2)
        .build(&mut t, None)?;
    let from = start(t.outputs["state.out"][0]);
    Bus::flat(from, EAST, WIDTH)
        .ahead(result_x - 1 - from.0)
        .build(&mut t, None)?;

    // Around the outside. The way south is one lane longer than the way north, so bit b comes
    // back in lane b + 1.
    let from = start(t.outputs["result.out"][0]);
    let (out, south, west) = (6, 16, 96);
    let mut around = Bus::flat(from, EAST, WIDTH)
        .ahead(out)
        .invert(WIDTH - 1)
        .ahead(4)
        .turn_right()
        .ahead(south)
        .turn_right()
        .ahead(west)
        .turn_right()
        .ahead(south - BIT_PITCH)
        .turn_right();
    let here = around.position(0);
    around = around.ahead(-1 - here.0);
    let around_gt = around.build(&mut t, None)?;
    let wrap = around.position(WIDTH - 1);

    let seq = sequencer(cfg)?;
    let (_, hi) = seq.bounds();
    t.place(&seq, (0, 0, -14 - hi.2), "seq.");
    let pin = |t: &BuiltTile, name: &str| t.inputs[name][0];
    let out_of = |t: &BuiltTile, name: &str| t.outputs[name][0];
    let nets = [
        Net {
            from: wrap,
            to: pin(&t, "gate.in"),
            flow: EAST,
            group: None,
        },
        Net {
            from: out_of(&t, "seq.rst"),
            to: pin(&t, "gate.kill"),
            flow: SOUTH,
            group: None,
        },
        Net {
            from: out_of(&t, "seq.wb"),
            to: pin(&t, "state.en"),
            flow: SOUTH,
            group: None,
        },
        Net {
            from: out_of(&t, "seq.mem"),
            to: pin(&t, "result.en"),
            flow: SOUTH,
            group: None,
        },
    ];
    let controls: Vec<String> = seq.inputs.keys().cloned().collect();
    let keep: Vec<P3> = controls
        .iter()
        .map(|c| add(pin(&t, &format!("seq.{c}")), neg(EAST)))
        .collect();
    let delays = connect(&mut t, &nets, &keep, 8)?;

    let inputs = controls
        .into_iter()
        .map(|c| (c.clone(), t.inputs[&format!("seq.{c}")].clone()));
    t.inputs = inputs.collect();
    let ports = [
        ("state", "state.out"),
        ("result", "result.out"),
        ("halted", "seq.halted"),
        ("parked", "seq.parked"),
    ];
    t.outputs = ports
        .into_iter()
        .map(|(n, p)| (n.to_string(), t.outputs[p].clone()))
        .collect();
    let way_back_gt = around_gt + delays[0] + gate_t.data_gt + gate_to_state + latch_t.data_gt;
    Ok(DataLoop {
        tile: t.finish(cfg.slots()),
        way_back_gt,
    })
}
