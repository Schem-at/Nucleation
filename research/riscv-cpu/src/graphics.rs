//! The GPU with its link: everything that `include_gpu` adds to the computer.
//!
//! ```text
//!      ┌──────────◄── results, 220 levels down ──────┐
//!      │   ┌──── clk, re ─────────────►┌─────────────┴──┐
//!      ▼   │                           │                │
//!   ┌──────┴─┐ addr, wdata ───────────►│      GPU       │
//!   │  link  ├─────────────────────────►│                │
//!   └────────┘ we ────────────────────►└────────────────┘
//! ```
//!
//! The tile stands by itself, so it can be checked and run without the CPU.

use crate::assembly::{after, flipped, Assembly, Flip};
use crate::bus::Bus;
use crate::contract::{add, neg, BuiltTile, DrcReport, EAST, NORTH, P3, SOUTH, WEST};
use crate::gpu_link::{gpu_link, LinkTiming};
use crate::lsu::net;
use crate::mmio_bridge::L;
use crate::parts;
use crate::route::Net;
use crate::wall::{Wall, Walls};

/// Level of the GPU's inputs. It leaves room for the parts of the GPU below them.
const PINS: i32 = 6;
/// How far the results rise before they pass over the GPU.
const RISE: i32 = 6;
/// Free of blocks west of the GPU's results; the way down starts there.
const LANE_Z: i32 = -244;
/// The part of the way down that lies before that lane.
const FALL_NORTH: i32 = 60;
/// `re` to valid `rdata` at the GPU, from its `DESIGN.md`.
const GPU_READ_GT: u32 = 1_270;

pub struct Graphics {
    pub tile: BuiltTile,
    pub report: DrcReport,
    /// The box around the link, without the GPU and the way to it.
    pub link: (P3, P3),
    /// How the tile was turned, and where the GPU's origin was before.
    flip: Flip,
    shift: P3,
    gpu_at: P3,
}

impl Graphics {
    /// The copper bulb that shows a pixel.
    pub fn pixel(&self, x: i32, y: i32) -> P3 {
        let p = add(astra_gpu::gpu_bulb(x, y), self.gpu_at);
        add(self.flip.point(p), self.shift)
    }

    /// Reflect the tile and move its lowest corner to (0, 0, 0).
    pub fn flipped(self, flip: Flip) -> Self {
        let (lo, hi) = self.tile.bounds();
        let corner = |(a, b): (P3, P3)| {
            let (a, b) = (flip.point(a), flip.point(b));
            let low = (a.0.min(b.0), a.1.min(b.1), a.2.min(b.2));
            (low, (a.0.max(b.0), a.1.max(b.1), a.2.max(b.2)))
        };
        let shift = neg(corner((lo, hi)).0);
        let link = corner(self.link);
        Self {
            tile: flipped(self.tile, flip),
            link: (add(link.0, shift), add(link.1, shift)),
            flip,
            shift,
            ..self
        }
    }
}

/// Build the tile. Its inputs are those of the link that come from the CPU, its outputs `stall`
/// and `raw[32]`. North of the link nothing comes closer to it than x = `clear`, so that another
/// tile can stand there.
pub fn graphics(clear: i32) -> Result<Graphics, String> {
    let timing = LinkTiming::GPU;
    let mut asm = Assembly::new("graphics");
    let link = gpu_link(timing)?;
    asm.place(&link, (0, 0, 0), "link");
    let link_bounds = link.bounds();
    let out = |name: &str| link.outputs[name].clone();
    let mut walls = Walls::default();

    // The command word decides where the GPU stands.
    let word = out("gpu_wdata")[0];
    let turn_z = word.2 - 7;
    let edge = link_bounds.1 .0 + 7;
    let far = edge.max(clear);
    let command = Wall::new("to_gpu", 0..32, after(word, NORTH), NORTH)
        .to(turn_z)
        .bend(EAST, 1)
        .to(far)
        .finish();
    let start = after(command.pos(), EAST);
    let command_bus = Bus::stacked(start, EAST, 32)
        .unstack(false)
        .sink(start.1 - PINS)
        .ahead(24);
    walls.add(command);
    let gpu = parts::gpu();
    let pin = |port: &str| gpu.inputs.get(port).unwrap_or_else(|| &gpu.outputs[port])[0];
    let end = command_bus.position(0);
    let wdata = pin("wdata");
    let gpu_at = (end.0 - wdata.0, PINS - wdata.1, end.2 - wdata.2);
    asm.place(&gpu, gpu_at, "gpu");
    let at = |port: &str| add(pin(port), gpu_at);
    let word_gt = asm.bus(&command_bus, "gpu_wdata")?;

    // Single wires. The router brings them to the first cell, the way to the GPU is straight.
    let straight = |start: P3, width: usize, corner: Option<P3>, to: P3| {
        let bus = Bus::flat(start, EAST, width);
        let bus = match corner {
            Some((x, _, z)) => {
                let bus = bus.ahead(x - start.0).turn_left();
                let left = bus.position(0).2 - z;
                bus.ahead(left).turn_right()
            }
            None => bus,
        };
        let left = to.0 - bus.position(0).0;
        bus.ahead(left)
    };
    let row = turn_z - 50;
    let (addr, we, clk, re) = (at("addr"), at("we"), at("clk"), at("re"));
    let wires = [
        (
            "gpu_addr",
            straight((edge + 8, addr.1, addr.2), 3, None, addr),
        ),
        ("gpu_we", straight((edge + 2, we.1, we.2), 1, None, we)),
        (
            "gpu_clk",
            straight(
                (edge + 2, clk.1, row + 4),
                1,
                Some((far + 8, 0, clk.2)),
                clk,
            ),
        ),
        (
            "gpu_re",
            straight((edge + 2, re.1, row), 1, Some((far + 4, 0, re.2)), re),
        ),
    ];
    let mut nets: Vec<(String, Net)> = Vec::new();
    let mut wire_gt = Vec::new();
    for (name, bus) in &wires {
        wire_gt.push(asm.bus(bus, &format!("{name}_far"))?);
        for (path, from) in bus.paths().iter().zip(out(name)) {
            nets.push((
                format!("{name}{}", nets.len()),
                net(from, path.cells()[0], EAST),
            ));
        }
    }

    // Results: up, over the northern end of the GPU and down to the link in the west.
    let back = link.inputs["gpu_rdata"][0];
    let rdata = Bus::flat_mirrored(after(at("rdata"), EAST), EAST, 32)
        .lift(RISE)
        .stack()
        .ahead(16);
    let top = rdata.position(0);
    let rise_gt = asm.bus(&rdata, "gpu_rdata_up")?;
    let lane = LANE_Z + gpu_at.2;
    let fall = top.1 - L;
    let descend = |name: &str, bits, start: P3, out: i32| {
        Wall::new(name, bits, start, EAST)
            .to(top.0 + 3 + out)
            .turn(NORTH)
            .ahead(2)
            .ramp(-FALL_NORTH)
            .to(lane - out)
            .turn(WEST)
            .ahead(2)
            .ramp(FALL_NORTH - fall)
            .to(far + 16 - out)
            .turn(SOUTH)
    };
    let results = descend("gpu_results", 0..32, after(top, EAST), 0)
        .to(back.2)
        .turn(WEST)
        .to(back.0 + 1)
        .finish();
    walls.add(results);
    let up = Bus::flat(after(at("busy"), EAST), EAST, 1)
        .lift(RISE)
        .ahead(2);
    asm.bus(&up, "gpu_busy_up")?;
    let busy = descend("gpu_busy", 0..1, after(up.position(0), EAST), 4)
        .to(back.2 - 16)
        .turn(WEST)
        .to(edge)
        .finish();
    nets.push((
        "busy".into(),
        net(busy.pos(), link.inputs["busy"][0], SOUTH),
    ));
    walls.add(busy);
    let delays = walls.build(&mut asm)?;

    asm.tile.inputs.clear();
    asm.tile.outputs.clear();
    let mut keep = Vec::new();
    for (port, pins) in &link.inputs {
        if !port.starts_with("gpu") && port != "busy" {
            asm.tile.inputs.insert(port.clone(), pins.clone());
            keep.extend(
                pins.iter()
                    .flat_map(|&p| (1..6).map(move |n| add(p, (0, 0, -n)))),
            );
        }
    }
    for port in ["stall", "raw"] {
        asm.tile.outputs.insert(port.into(), out(port));
        keep.extend(
            out(port)
                .iter()
                .flat_map(|&p| (1..6).map(move |n| add(p, (0, 0, -n)))),
        );
    }
    let region = (
        add(link_bounds.0, (-8, -1, -8)),
        (edge + 12, L + 80, link_bounds.1 .2 + 8),
    );
    let routed = asm.connect(&nets, &keep, region)?;

    // The link waits for the slowest wire. `clk` could in the worst case arrive at once.
    let near = routed.iter().max().copied().unwrap_or(0);
    let way = wire_gt.iter().max().copied().unwrap_or(0);
    let inputs = link.latency_gt + (near + way).max(delays["to_gpu"] + word_gt);
    let read = near + wire_gt[3] + GPU_READ_GT + rise_gt + delays["gpu_results"];
    if inputs > timing.settle || read > timing.read {
        return Err(format!(
            "the GPU needs settle {inputs} and read {read}, not {timing:?}"
        ));
    }
    drop((gpu, link));
    let (tile, report) = asm.finish(inputs)?;
    Ok(Graphics {
        tile,
        report,
        link: link_bounds,
        flip: Flip::default(),
        shift: (0, 0, 0),
        gpu_at,
    })
}
