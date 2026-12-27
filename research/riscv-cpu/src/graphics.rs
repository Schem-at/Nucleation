//! Puts the GPU and its link into the computer: everything that `include_gpu` adds.
//!
//! ```text
//!   ┌───────────┐  busy, 171 levels down   ┌──────┐
//!   │           ├──────────►───────────────┤      │◄──── rs2 ──────
//!   │    GPU    │◄── data, address, clock ─┤ link │◄──── address, strobes
//!   │           │                          │      ├────► stall
//!   │           ├─┐                        └──────┘
//!   └───────────┘ │ results, 160 levels down
//!                 └────────►─────────── row numbers ► read multiplexer
//! ```
//!
//! The GPU stands in the north-west, reflected, so that its wall looks north and column 0 is on the
//! left of whoever stands before it. Its data pins are at the level of the buses.

use crate::assembly::{after, flipped, Flip};
use crate::bus::Path;
use crate::contract::{add, diode_flow, scale, BuiltTile, EAST, NORTH, P3, SOUTH, WEST};
use crate::cpu::{Work, X, Z};
use crate::gpu_link::{gpu_link, LinkTiming, L};
use crate::lsu::invert_if;
use crate::parts;
use crate::wall::Wall;

/// Side of the screen in pixels.
pub const SIZE: i32 = 128;
/// Level at which the `busy` wires arrive, below all walls.
const BUSY_Y: i32 = Z - 10;
/// Free columns beside the GPU: two wires with their turns, then the results.
const RESULTS_X: i32 = 102;

/// Where everything was placed.
pub struct Graphics {
    flip: Flip,
    shift: P3,
    /// Position and direction of the GPU's single pins, by the link's name for them.
    pins: Vec<(String, P3)>,
    link: BuiltTile,
    link_at: P3,
    busy: [P3; 2],
}

impl Graphics {
    /// The copper bulbs, row by row from the top left. The GPU counts rows from the bottom.
    pub fn pixels(&self) -> Vec<P3> {
        let bulb = |x, y| astra_gpu::gpu_bulb(x, SIZE - 1 - y);
        (0..SIZE * SIZE)
            .map(|i| add(self.flip.point(bulb(i % SIZE, i / SIZE)), self.shift))
            .collect()
    }

    /// The pins of the GPU for a bus or signal, named as in the link.
    pub fn pins(&self, name: &str) -> Vec<P3> {
        let named = self.pins.iter().filter(|p| p.0.starts_with(name));
        named.map(|p| p.1).collect()
    }

    /// The machine without the GPU and the ways to it begins here.
    pub fn west(&self) -> i32 {
        self.link_at.0 - 10
    }
}

/// A picture as a binary PBM file, in which 1 is a lit pixel.
pub fn pbm(screen: &[bool]) -> Vec<u8> {
    let byte = |bits: &[bool]| bits.iter().fold(0, |b, &on| b << 1 | u8::from(on));
    let mut file = format!("P4\n{SIZE} {SIZE}\n").into_bytes();
    file.extend(screen.chunks(8).map(byte));
    file
}

/// A staircase, as steep as the repeaters allow.
fn stairs(path: Path, levels: i32) -> Path {
    (0..levels).fold(path, |p, i| {
        p.descend(1).ahead(if i % 10 == 9 { 3 } else { 0 })
    })
}

impl Work {
    /// Place both tiles and draw the walls between them, from the store data's row `row` (level
    /// [`X`]) and to `read`, the first cell west of the wall that leads to the load aligner. `east`
    /// is the first column that is taken.
    ///
    /// Returns where the store data has to go.
    pub fn place_gpu(&mut self, row: i32, read: P3, east: i32) -> Result<(Graphics, P3), String> {
        let built = gpu_link(LinkTiming::MACHINE)?;
        let link = built.tile;
        for (what, gt) in [
            ("link decodes", built.flip_gt),
            ("link enables", built.enable_gt),
            ("link inverts", built.data_gt),
            ("link raises stall", built.stall_gt),
            ("link raises clock", built.clock_gt),
            ("link waits for busy", built.busy_gt),
        ] {
            self.delays.insert(what.to_string(), gt);
        }
        let link_at = (east - 8 - link.bounds().1 .0, Z - L, row + 6);
        let _ = self.place(&link, link_at, "link");
        let out = |name: &str| add(link.outputs[name][0], link_at);

        // The GPU, seen from its own origin.
        let gpu = parts::gpu();
        let (lo, hi) = gpu.bounds();
        let wdata = Flip::X.point(gpu.inputs["wdata"][0]);
        let data_row = out("gpu_wdata").2 + 6;
        let origin = (link_at.0 - 10 - RESULTS_X, X - wdata.1, data_row + 104);
        let gpu = flipped(gpu, Flip::X);
        let ports = self.place(&gpu, add(origin, (-hi.0, lo.1, lo.2)), "gpu");
        drop(gpu);

        // Data: between the parts of the GPU that cross in front of the pins.
        let pin = ports("wdata")[0];
        let data = Wall::new("gpu_wdata", 0..32, after(out("gpu_wdata"), SOUTH), SOUTH)
            .to(data_row)
            .bend(WEST, 1)
            .to(origin.0 + 43)
            .bend(NORTH, -1)
            .to(pin.2)
            .bend(WEST, 1)
            .to(pin.0)
            .finish();
        self.walls.add(data);

        // Results: south beside the GPU, then around to the read multiplexer.
        let pin = ports("rdata")[0];
        let fall = pin.1 - read.1;
        let (first, second) = (fall * 11 / 16, fall / 8);
        let results = Wall::new("gpu_rdata", 0..32, after(pin, EAST), EAST)
            .to(origin.0 + RESULTS_X)
            .bend(SOUTH, -1)
            .ramp(-first)
            .ahead(2)
            .bend(EAST, -1)
            .ramp(-second)
            .ahead(2)
            .bend(NORTH, -1);
        let last = results.pos().1 - read.1 - 2;
        let results = results.ramp(-last).to(read.2).bend(EAST, -1);
        let results = invert_if(&mut self.walls, results, "flip_back", SOUTH, 0..7)
            .to(read.0 - 3)
            .step(-1)
            .to(read.0)
            .finish();
        self.walls.add(results);

        // Busy: down in the gap between the GPU and the link, there and back.
        let mut busy = [(0, 0, 0); 2];
        let legs = [&[(NORTH, 125)][..], &[(SOUTH, 98), (NORTH, 60)]];
        for (k, (port, legs)) in ["drawing", "multiplying"].into_iter().zip(legs).enumerate() {
            let pin = ports(port)[0];
            let label = format!("busy{k} down");
            let out = Path::new(after(pin, EAST), EAST).ahead(14 + 2 * k as i32);
            let path = legs.iter().fold(out, |path, &(flow, levels)| {
                stairs(path.turn(flow).ahead(2), levels)
                    .ahead(2)
                    .turn(EAST)
                    .ahead(3)
            });
            let left = path.pos().1 - BUSY_Y;
            let path = stairs(path.turn(SOUTH).ahead(2), left).ahead(3);
            let delay = path.min_delay().map_err(|e| format!("{label}: {e}"))?;
            self.asm
                .claim(label.clone(), |t| path.build(t, delay))
                .map_err(|e| format!("{label}: {e}"))?;
            busy[k] = path.pos();
            self.asm.contact(path.cells()[0]);
            self.asm.contact(busy[k]);
            self.delays.insert(label, delay);
        }

        let mut pins = Vec::new();
        for (port, name) in [
            ("addr", "gpu_addr"),
            ("wdata", "gpu_wdata"),
            ("we", "gpu_we"),
            ("re", "gpu_re"),
            ("clk", "gpu_clk"),
            ("rdata", "gpu_rdata"),
            ("drawing", "drawing"),
            ("multiplying", "multiplying"),
        ] {
            let all = ports(port).into_iter().enumerate();
            pins.extend(all.map(|(b, p)| (format!("{name}{b}"), p)));
        }
        let store = add(link.inputs["wdata"][0], link_at);
        let graphics = Graphics {
            flip: Flip::X,
            shift: origin,
            pins,
            link,
            link_at,
            busy,
        };
        Ok((graphics, store))
    }

    /// Wire the GPU to the link, after the walls are built, and announce the pins of the link that
    /// face the CPU as `link.NAME`.
    pub fn wire_gpu(&mut self, g: &Graphics) -> Result<(), String> {
        let at = |p: P3| add(p, g.link_at);
        let mut keep = Vec::new();
        for (port, pins) in &g.link.inputs {
            for (b, &p) in pins.iter().enumerate().filter(|_| port != "wdata") {
                let name = if pins.len() > 1 {
                    format!("{port}{b}")
                } else {
                    port.clone()
                };
                self.to.insert(format!("link.{name}"), (at(p), SOUTH));
                if port != "busy" {
                    keep.extend((1..6).map(|n| add(at(p), scale(NORTH, n))));
                }
            }
        }
        for (port, pins) in &g.link.outputs {
            for (b, &p) in pins.iter().enumerate().filter(|_| port != "gpu_wdata") {
                self.from.insert(format!("{port}{b}"), at(p));
                if !port.starts_with("gpu") {
                    let flow =
                        diode_flow(&g.link.blocks[&p]).ok_or("an output without a repeater")?;
                    keep.extend((1..6).map(|n| add(at(p), scale(flow, n))));
                }
            }
        }
        let others = std::mem::take(&mut self.nets);
        let routed = |name: &str| name.starts_with("gpu") && !name.contains("data");
        for (name, pin) in g.pins.iter().filter(|p| routed(&p.0)) {
            self.to.insert(format!("{name} pin"), (*pin, WEST));
            self.connect(name, &format!("{name} pin"));
        }
        for (k, &p) in g.busy.iter().enumerate() {
            self.from.insert(format!("busy{k}"), p);
            self.connect(&format!("busy{k}"), &format!("link.busy{k}"));
        }
        let (lo, hi) = g.link.bounds();
        let west = g.pins("gpu_we")[0].0;
        let south = g.pins("gpu_re")[0].2 + 40;
        let region = (
            add((west - 1, at(lo).1, at(lo).2), (0, -4, -20)),
            (at(hi).0 + 4, X + 20, south.max(at(hi).2 + 6)),
        );
        self.route(&keep, region)?;
        self.nets = others;
        Ok(())
    }
}
