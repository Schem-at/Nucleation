//! Attach a procedural 2R1W memory to the front of a clocked logic panel.
//! The two read planes face the logic. Writeback wraps behind the array.
//! Only the interface fans from two-block memory pitch to six-block pins.
use super::{control, Memory, Point, Tile};
use crate::{
    components::Component,
    layout::{self, LaneLayout, PlanReport},
    pla::{repeater, DUST},
    Build, HdlError, LatchSpec, PortLayout,
};
use std::collections::BTreeMap;

/// A clocked logic panel physically connected to a decoded register file.
/// No host or external switches supply its operands or memory controls.
pub struct Banked {
    /// All blocks, including the three buses, control wiring and storage.
    pub build: Build,
    /// The only lever on the finished machine.
    pub clock: Point,
    /// Period estimate for the logic alone. The memory loop adds latency.
    pub logic_period_gt: u32,
    /// Timing, placement and bus runs for the logic in the assembled frame.
    /// The procedural memory and the three connecting words are excluded.
    pub logic_report: PlanReport,
    /// Internal logic registers, excluding the external register file.
    pub latches: Vec<LatchSpec>,
    /// Output lamps on the logic panel, excluding connections to the file.
    pub lamps: BTreeMap<String, Point>,
    /// Storage repeaters [word][bit][read plane], low bit first.
    pub storage: Vec<Vec<[Point; 2]>>,
    /// Read contacts of both operand words, low bit first.
    pub reads: [Vec<Point>; 2],
    /// Contacts where the writeback word enters the memory.
    pub data: Vec<Point>,
    /// Occupied cells in the procedural file before wiring it up.
    pub bank_blocks: usize,
    /// Bounds of the file without its external buses.
    pub bank_bounds: (Point, Point),
}

fn err(msg: impl Into<String>) -> HdlError {
    HdlError::Layout(msg.into())
}
fn add(b: &mut Build, p: Point, state: &str) -> Result<(), HdlError> {
    if let Some(prev) = b.cells.insert(p, state.into()) {
        return Err(err(format!("bank bus at {p:?} would overwrite {prev}")));
    }
    Ok(())
}

fn track(b: &mut Build, p: Point, state: &str, support: &str, label: &str) -> Result<(), HdlError> {
    add(b, (p.0, p.1 - 1, p.2), support)?;
    add(b, p, state)?;
    if state == DUST {
        b.labels.insert(p, label.to_owned());
    }
    Ok(())
}

const GLASS: &str = "minecraft:glass";

// Open one four-step stair at a time, starting with the highest lane.
// This keeps two adjacent staircases from cross-connecting. Each group
// of seven columns has an aligned repeater and two flat dust contacts.
fn fan(
    b: &mut Build,
    source: Point,
    bit: usize,
    width: usize,
    write: bool,
    label: &str,
) -> Result<(), HdlError> {
    let (x, mut y, z) = source;
    let diode = if write {
        repeater("east")
    } else {
        repeater("west")
    };
    for i in 1..=-x {
        let phase = (i - 1) % 7;
        let group = (i - 1) / 7;
        let climbing = group >= (width - 1 - bit) as i32 && group < (width - 1) as i32;
        if climbing && (2..=5).contains(&phase) {
            y += 1;
        }
        let at = (x + i, y, z);
        let support = if write && climbing && (2..=5).contains(&phase) {
            "minecraft:lime_concrete"
        } else {
            GLASS
        };
        if at.0 == 0 {
            let replaced = b
                .cells
                .remove(&at)
                .ok_or_else(|| err("missing bus contact"))?;
            if !replaced.starts_with(if write {
                "minecraft:redstone_lamp"
            } else {
                "minecraft:lever"
            }) {
                return Err(err(format!("wrong contact at {at:?}: {replaced}")));
            }
            track(b, at, &diode, support, label)?;
        } else {
            let state = if phase == 0 { diode.as_str() } else { DUST };
            track(b, at, state, support, label)?;
        }
    }
    Ok(())
}

// Run the third word around the file at native pitch. Restore both
// before and after turns, keeping dust at the bends.
fn writeback(b: &mut Build, from: Point, to: Point, label: &str) -> Result<(), HdlError> {
    let (x, y, z) = from;
    let (end, _, tz) = to;
    let turn = end - 4;
    for col in (turn..=x).rev() {
        let diode = repeater("east");
        let part = if col > turn && (x - col) % 12 == 2 {
            &diode
        } else {
            DUST
        };
        track(b, (col, y, z), part, GLASS, label)?;
    }
    for row in (tz..z).rev() {
        let diode = repeater("south");
        let part = if row > tz && (z - row) % 10 == 2 {
            &diode
        } else {
            DUST
        };
        track(b, (turn, y, row), part, GLASS, label)?;
    }
    for col in turn + 1..end {
        track(b, (col, y, tz), DUST, GLASS, label)?;
    }
    b.cells
        .remove(&to)
        .ok_or_else(|| err("missing bank input"))?;
    add(b, to, &repeater("west"))
}

impl Banked {
    /// Compile a logic component with clock input `clk`, unsigned operand
    /// inputs `q0` and `q1`, and outputs `data`, `enable`, `write_addr`,
    /// `read_addr0` and `read_addr1`. Address widths must match. The file
    /// has 2–16 words of 1–16 bits. Controls occupy negative rows, the
    /// three word columns are -1, 1 and 5. Supply lamp positions at
    /// columns 7 and above. Each step is exactly six blocks.
    pub fn compile(logic: &Component, lamps: &PortLayout) -> Result<Self, HdlError> {
        Self::assemble(logic, lamps, None)
    }

    /// Compile the same interface as [`Self::compile`] with repeated logic
    /// words and mandatory bus runs. Use signal names from the logic BLIF
    /// and a vertical panel word such as `q0` for [`LaneLayout::anchors`].
    /// The planner keeps all memory contacts fixed and routes every declared
    /// bus. A layout that cannot honor these constraints returns an error.
    pub fn compile_lanes(
        logic: &Component,
        lamps: &PortLayout,
        lanes: &LaneLayout,
    ) -> Result<Self, HdlError> {
        Self::assemble(logic, lamps, Some(lanes))
    }

    fn assemble(
        logic: &Component,
        lamps: &PortLayout,
        lanes: Option<&LaneLayout>,
    ) -> Result<Self, HdlError> {
        let inputs: BTreeMap<_, _> = logic.input_ports().collect();
        let outputs: BTreeMap<_, _> = logic.output_ports().collect();
        let width = *inputs.get("q0").ok_or_else(|| err("missing q0"))?;
        let bits = *outputs
            .get("write_addr")
            .ok_or_else(|| err("missing write_addr"))?;
        if !(1..=16).contains(&width)
            || !(1..=4).contains(&bits)
            || inputs.len() != 3
            || inputs.get("clk") != Some(&1)
            || inputs.get("q1") != Some(&width)
            || outputs.get("read_addr0") != Some(&bits)
            || outputs.get("read_addr1") != Some(&bits)
            || outputs.get("data") != Some(&width)
            || outputs.get("enable") != Some(&1)
            || lamps.values().any(|&(c, _)| c < 7)
        {
            return Err(err("invalid register-file interface"));
        }
        let mut pins = lamps.clone();
        let mut ports = control::pins(bits);
        for (name, col) in [("q0", 1), ("q1", -1), ("data", 5)] {
            ports.insert(name.into(), (0..width as i32).map(|i| (col, i)).collect());
        }
        let mut from = BTreeMap::new();
        for (name, locations) in ports {
            for (i, &(col, row)) in locations.iter().enumerate() {
                let pin = if locations.len() == 1 {
                    name.clone()
                } else {
                    format!("{name}[{i}]")
                };
                if pins.insert(pin, (col, row)).is_some() {
                    return Err(err("a lamp shadows a register-file contact"));
                }
            }
            if !matches!(name.as_str(), "data" | "q0" | "q1") {
                from.insert(
                    name,
                    locations
                        .into_iter()
                        .map(|(c, r)| (0, r * 6, c * 6))
                        .collect(),
                );
            }
        }
        let (chip, logic_report) = layout::plan_socket(&logic.blif()?, &pins, lanes)?;
        let clock = chip.clock.ok_or_else(|| err("expected clocked logic"))?;
        let depth = 1 << bits;
        let bank = Memory::register_file()
            .word_width(width)
            .depth(depth)
            .build()?
            .tile()?;
        let gap = 7 * (width as i32 - 1) + 5;
        let offset = -gap - bank.outputs["q0"][0].0;
        let mut placed = Tile {
            build: chip.build,
            ..Default::default()
        };
        placed.place("file", &bank, (offset, 0, 0))?;
        let mut build = placed.build;
        let reads = [
            placed.outputs["file.q0"].clone(),
            placed.outputs["file.q1"].clone(),
        ];
        let data = placed.inputs["file.data"].clone();
        for (port, word) in reads.iter().enumerate() {
            for (bit, &pin) in word.iter().enumerate() {
                fan(
                    &mut build,
                    pin,
                    bit,
                    width,
                    false,
                    &format!("q{port}[{bit}]"),
                )?;
            }
        }
        for (bit, &dest) in data.iter().enumerate() {
            let joint = (-gap, dest.1, 30);
            let label = format!("data[{bit}]");
            fan(&mut build, joint, bit, width, true, &label)?;
            writeback(&mut build, joint, dest, &label)?;
        }
        let to = from
            .keys()
            .map(|key| (key.clone(), placed.inputs[&format!("file.{key}")].clone()))
            .collect();
        control::route(&mut build, &from, &to)?;
        let bank_blocks = bank.build.cells.len();
        let ((x, y, z), (u, v, w)) = bank.build.bounds();
        let bank_bounds = ((x + offset, y, z), (u + offset, v, w));
        let storage = (0..depth)
            .map(|i| {
                let x = offset + i as i32 * super::array::word_pitch(width);
                (0..width)
                    .map(|bit| [(x, bit as i32 * 2, 2), (x, bit as i32 * 2, -2)])
                    .collect()
            })
            .collect();
        let lamps = lamps
            .iter()
            .map(|(key, &(col, row))| (key.clone(), (0, row * 6, col * 6)))
            .collect();
        Ok(Self {
            build,
            clock: clock.lever,
            logic_period_gt: clock.est_min_period_gt,
            logic_report,
            latches: chip.latches,
            lamps,
            storage,
            reads,
            data,
            bank_blocks,
            bank_bounds,
        })
    }
}

#[cfg(all(test, feature = "mc-tick"))]
mod tests;
