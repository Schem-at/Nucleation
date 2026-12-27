//! The control side of a tile made of walls: logic arrays and latches between them, single wires.

use std::collections::{BTreeMap, HashMap};

use crate::assembly::Assembly;
use crate::contract::{add, diode_flow, BuiltTile, EAST, P3, SOUTH};
use crate::logic::{pla, Sum};
use crate::lsu::net;
use crate::route::Net;

/// Collects pins by name and wires them to each other in the end.
#[derive(Default)]
pub struct Wiring {
    sources: HashMap<String, P3>,
    /// Pin and the direction it is entered in.
    sinks: HashMap<String, (P3, P3)>,
    links: Vec<(String, String)>,
    /// The slowest array.
    pub logic_gt: u32,
}

impl Wiring {
    pub fn source(&mut self, name: impl Into<String>, pin: P3) {
        self.sources.insert(name.into(), pin);
    }

    pub fn sink(&mut self, name: impl Into<String>, pin: P3, flow: P3) {
        self.sinks.insert(name.into(), (pin, flow));
    }

    /// Place a logic array. Its inputs become `name.input`, its outputs keep their names.
    pub fn logic(
        &mut self,
        asm: &mut Assembly,
        name: &str,
        inputs: &[&'static str],
        sums: &[Sum],
        corner: P3,
    ) {
        let tile = pla(name, inputs, sums);
        self.logic_gt = self.logic_gt.max(tile.latency_gt);
        asm.place(&tile, corner, name);
        for (port, pins) in &tile.outputs {
            self.source(port.clone(), add(pins[0], corner));
        }
        for (port, pins) in &tile.inputs {
            self.sink(format!("{name}.{port}"), add(pins[0], corner), SOUTH);
        }
    }

    /// Place a tile whose dust pins, if any, lie on its west face. All its ports become `name.port`, with the bit appended
    /// if there is more than one.
    pub fn tile(&mut self, asm: &mut Assembly, name: &str, tile: &BuiltTile, corner: P3) {
        asm.place(tile, corner, name);
        for (ports, output) in [(&tile.inputs, false), (&tile.outputs, true)] {
            for (port, pins) in ports {
                for (b, &p) in pins.iter().enumerate() {
                    let bit = if pins.len() > 1 {
                        b.to_string()
                    } else {
                        String::new()
                    };
                    let label = format!("{name}.{port}{bit}");
                    let flow = tile.blocks.get(&p).and_then(|b| diode_flow(b));
                    if output {
                        self.source(label, add(p, corner));
                    } else {
                        self.sink(label, add(p, corner), flow.unwrap_or(EAST));
                    }
                }
            }
        }
    }

    /// The slowest wire from one of these `outputs`, in the result of [`Wiring::connect`].
    pub fn slowest(wires: &BTreeMap<String, u32>, outputs: &[&str]) -> u32 {
        let from = |n: &str| outputs.contains(&n.split(" to ").next().unwrap_or(n));
        wires
            .iter()
            .filter(|(n, _)| from(n))
            .map(|w| *w.1)
            .max()
            .unwrap_or(0)
    }

    pub fn link(&mut self, from: &str, to: &str) {
        self.links.push((from.to_string(), to.to_string()));
    }

    pub fn pin(&self, sink: &str) -> P3 {
        self.sinks
            .get(sink)
            .unwrap_or_else(|| panic!("no pin {sink}"))
            .0
    }

    pub fn output(&self, source: &str) -> P3 {
        *self
            .sources
            .get(source)
            .unwrap_or_else(|| panic!("nothing drives {source}"))
    }

    /// Connect what was linked, and every source to the wall tower of the same name. Returns the
    /// delays.
    pub fn connect(
        mut self,
        asm: &mut Assembly,
        keep: &[P3],
        region: (P3, P3),
    ) -> Result<BTreeMap<String, u32>, String> {
        for name in self.sources.keys() {
            if asm.tile.inputs.contains_key(name) {
                self.links.push((name.clone(), name.clone()));
            }
        }
        self.links.sort();
        self.links.dedup();
        let mut nets: Vec<(String, Net)> = Vec::new();
        for (from, to) in &self.links {
            let start = *self
                .sources
                .get(from)
                .ok_or(format!("nothing drives {from}"))?;
            let (pin, flow) = match self.sinks.get(to) {
                Some(&sink) => sink,
                None => {
                    let pin = asm.tile.inputs.get(to).ok_or(format!("no pin {to}"))?[0];
                    let block = &asm.tile.blocks[&pin];
                    (
                        pin,
                        diode_flow(block).ok_or(format!("{to} is no repeater"))?,
                    )
                }
            };
            // A pin without a block takes the last repeater itself.
            let pin = if asm.tile.is_free(pin) {
                add(pin, flow)
            } else {
                pin
            };
            nets.push((format!("{from} to {to}"), net(start, pin, flow)));
        }
        let delays = asm.connect(&nets, keep, region)?;
        Ok(nets.into_iter().map(|n| n.0).zip(delays).collect())
    }
}
