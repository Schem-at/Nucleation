//! Puts finished parts together and proves that they only touch where they are meant to.
//!
//! Every cell remembers which part placed it: a component, or a single bit of a bus. Parts meet
//! at contacts, the pins of tiles and the two ends of every wire. [`Assembly::audit`] then looks
//! at each piece of dust and each gate and refuses any signal that crosses from one part to
//! another elsewhere, which is what a short is.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use mc_tick::Descriptor;

use crate::bus::Bus;
use crate::contract::{add, audit, diode_flow, neg, scale, BuiltTile, DrcReport, HORIZONTAL, P3};
use crate::hash::{Map, Set};
use crate::route::{connect_in, Net};

/// Reflections of a tile. Redstone does not care about handedness.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Flip {
    pub x: bool,
    pub z: bool,
}

impl Flip {
    pub const NONE: Self = Self { x: false, z: false };
    /// Exchange east and west.
    pub const X: Self = Self { x: true, z: false };
    /// Exchange north and south.
    pub const Z: Self = Self { x: false, z: true };
    /// Half a turn.
    pub const XZ: Self = Self { x: true, z: true };

    pub fn point(self, (x, y, z): P3) -> P3 {
        (if self.x { -x } else { x }, y, if self.z { -z } else { z })
    }

    fn name(self, dir: &str) -> &str {
        match dir {
            "east" if self.x => "west",
            "west" if self.x => "east",
            "south" if self.z => "north",
            "north" if self.z => "south",
            same => same,
        }
    }

    pub(crate) fn block(self, block: &str) -> String {
        let d = Descriptor::parse(block);
        if d.properties.is_empty() {
            return block.to_string();
        }
        let mut props: Vec<String> = d
            .properties
            .iter()
            .map(|(k, v)| {
                let value = if k == "facing" { self.name(v) } else { v };
                format!("{}={value}", self.name(k))
            })
            .collect();
        props.sort_unstable();
        format!("{}[{}]", d.name, props.join(","))
    }
}

/// Reflect a tile about the origin and move its lowest corner to (0, 0, 0).
pub fn flipped(tile: BuiltTile, flip: Flip) -> BuiltTile {
    let (lo, hi) = tile.bounds();
    let (a, b) = (flip.point(lo), flip.point(hi));
    let shift = (-a.0.min(b.0), -a.1.min(b.1), -a.2.min(b.2));
    let to = |p: P3| add(flip.point(p), shift);
    let mut states: HashMap<String, String> = HashMap::new();
    let blocks = tile
        .blocks
        .into_iter()
        .map(|(p, s)| {
            let s = states
                .entry(s)
                .or_insert_with_key(|s| flip.block(s))
                .clone();
            (to(p), s)
        })
        .collect();
    let ports = |ports: BTreeMap<String, Vec<P3>>| {
        ports
            .into_iter()
            .map(|(n, pins)| (n, pins.into_iter().map(to).collect()))
            .collect()
    };
    BuiltTile {
        blocks,
        inputs: ports(tile.inputs),
        outputs: ports(tile.outputs),
        always_zero: tile.always_zero.into_iter().map(to).collect(),
        ..tile
    }
}

/// Take the levers off the input pins. The last repeater of a bus goes there instead.
pub fn without_levers(mut tile: BuiltTile) -> BuiltTile {
    for pin in tile.inputs.values().flatten() {
        if tile.blocks.get(pin).is_some_and(|b| b.contains("lever")) {
            tile.blocks.remove(pin);
        }
    }
    tile
}

/// The machine under construction.
#[derive(Default)]
pub struct Assembly {
    pub tile: BuiltTile,
    owner: Map<P3, u32>,
    labels: Vec<String>,
    contacts: Set<P3>,
    /// Input pins of all placed tiles, with their names.
    pins: Vec<(P3, String)>,
    /// Overlaps between parts: the later one, the earlier one and how many cells.
    clashes: BTreeMap<(String, String), (usize, P3)>,
}

impl Assembly {
    pub fn new(name: &str) -> Self {
        let mut tile = BuiltTile::new(name);
        tile.log = Some(Vec::new());
        Self {
            tile,
            ..Self::default()
        }
    }

    /// Everything `place` puts into the tile belongs to a new part called `label`.
    pub fn claim<R>(&mut self, label: String, place: impl FnOnce(&mut BuiltTile) -> R) -> R {
        let id = self.labels.len() as u32;
        self.labels.push(label.clone());
        let out = place(&mut self.tile);
        for p in std::mem::take(&mut self.tile.clashes) {
            let names = (label.clone(), self.owner_of(p).to_string());
            self.clashes.entry(names).or_insert((0, p)).0 += 1;
        }
        let log = self.tile.log.as_mut().expect("an assembly keeps a log");
        self.owner.extend(log.drain(..).map(|p| (p, id)));
        out
    }

    /// Allow other parts to touch this cell.
    pub fn contact(&mut self, p: P3) {
        self.contacts.insert(p);
    }

    /// Leave an input pin without a driver, which reads as 0.
    pub fn tie_low(&mut self, pin: P3) {
        self.pins.retain(|(p, _)| *p != pin);
    }

    /// Place a part. Its pins become contacts and its ports appear as `name.port`.
    pub fn place(&mut self, tile: &BuiltTile, at: P3, name: &str) {
        self.claim(name.to_string(), |t| t.place(tile, at, &format!("{name}.")));
        for (port, pins) in &tile.inputs {
            let named = |(b, &p): (usize, &P3)| (add(p, at), format!("{name}.{port}[{b}]"));
            self.pins.extend(pins.iter().enumerate().map(named));
        }
        for pin in tile.inputs.values().chain(tile.outputs.values()).flatten() {
            self.contacts.insert(add(*pin, at));
        }
    }

    /// Build a bus with equal delay on all bits. Returns that delay.
    pub fn bus(&mut self, bus: &Bus, label: &str) -> Result<u32, String> {
        let delay = bus.min_delay().map_err(|e| format!("{label}: {e}"))?;
        for (b, path) in bus.paths().iter().enumerate() {
            self.claim(format!("{label}[{b}]"), |t| path.build(t, delay))
                .map_err(|e| format!("{label}[{b}]: {e}"))?;
            let cells = path.cells();
            self.contacts.extend([cells[0], cells[cells.len() - 1]]);
        }
        Ok(delay)
    }

    /// Route single wires and place them. Returns the delay of each.
    pub fn connect(
        &mut self,
        nets: &[(String, Net)],
        keep: &[P3],
        region: (P3, P3),
    ) -> Result<Vec<u32>, String> {
        self.check_overlaps()?;
        let plain: Vec<Net> = nets.iter().map(|n| n.1).collect();
        let paths = connect_in(&self.tile, &plain, keep, region).map_err(|e| {
            let named = |line: &str| {
                let net = line.strip_prefix("net ").and_then(|l| l.split(':').next());
                let net = net.and_then(|n| n.parse::<usize>().ok()).map(|n| &nets[n]);
                net.map_or(line.to_string(), |(name, net)| {
                    let near = [net.from, net.to].map(|p| self.neighbours(p));
                    format!("{name}: {line}; near its ends: {near:?}")
                })
            };
            e.lines().map(named).collect::<Vec<_>>().join("\n")
        })?;
        let mut delays = Vec::new();
        for ((name, _), (path, delay)) in nets.iter().zip(paths) {
            self.claim(name.clone(), |t| path.build(t, delay))
                .map_err(|e| format!("{name}: {e}"))?;
            let cells = path.cells();
            self.contacts.extend([cells[0], cells[cells.len() - 1]]);
            delays.push(delay);
        }
        Ok(delays)
    }

    /// Input pins that nothing outside their tile drives and that are no inputs of the whole.
    fn undriven(&self) -> Vec<&str> {
        let ports: Set<P3> = self.tile.inputs.values().flatten().copied().collect();
        let driven = |p: P3, name: &str| {
            let tile = name.split('.').next().unwrap_or(name);
            let other = |q: P3| self.owner.contains_key(&q) && self.owner_of(q) != tile;
            // Either the driver's last repeater took the pin's cell, or it stands next to it.
            other(p)
                || HORIZONTAL.iter().any(|&d| {
                    let q = add(p, d);
                    let block = self.tile.blocks.get(&q);
                    other(q) && block.and_then(|b| diode_flow(b)) == Some(neg(d))
                })
        };
        self.pins
            .iter()
            .filter(|(p, name)| !ports.contains(p) && !driven(*p, name))
            .map(|(_, name)| name.as_str())
            .collect()
    }

    /// The parts within a few blocks of `p`.
    fn neighbours(&self, p: P3) -> BTreeSet<&str> {
        let r = -3..=3;
        r.clone()
            .flat_map(|x| {
                r.clone()
                    .flat_map(move |z| (-2..=2).map(move |y| (x, y, z)))
            })
            .map(|d| self.owner_of(add(p, d)))
            .filter(|&n| n != "nothing")
            .collect()
    }

    /// Fails if any two parts wanted the same cell.
    pub fn check_overlaps(&self) -> Result<(), String> {
        if self.clashes.is_empty() {
            return Ok(());
        }
        // One line for each pair of buses, not for each pair of bits.
        let bus = |s: &str| s.split('[').next().unwrap_or(s).to_string();
        let mut pairs: BTreeMap<(String, String), (usize, P3)> = BTreeMap::new();
        for ((a, b), &(n, p)) in &self.clashes {
            pairs.entry((bus(a), bus(b))).or_insert((0, p)).0 += n;
        }
        let show: Vec<String> = pairs
            .iter()
            .map(|((a, b), (n, p))| format!("{a} overlaps {b} in {n} cells, e.g. {p:?}"))
            .collect();
        Err(show.join("\n"))
    }

    pub fn owner_of(&self, p: P3) -> &str {
        self.owner
            .get(&p)
            .map_or("nothing", |&i| self.labels[i as usize].as_str())
    }

    /// Settle the wire shapes and run both checks. Fails with the first few problems.
    pub fn finish(mut self, latency_gt: u32) -> Result<(BuiltTile, DrcReport), String> {
        self.check_overlaps()?;
        self.tile.log = None;
        self.tile = std::mem::take(&mut self.tile).finish(latency_gt);
        let open = self.undriven();
        if !open.is_empty() {
            return Err(format!("nothing drives {}", open.join(", ")));
        }
        let report = self.audit()?;
        Ok((self.tile, report))
    }

    /// The design-rule check, and no signal from one part to another outside the contacts.
    pub fn audit(&self) -> Result<DrcReport, String> {
        let report = audit(&self.tile, &self.owner, &self.contacts).map_err(|shorts| {
            let show: Vec<String> = shorts
                .iter()
                .take(8)
                .map(|&(p, q)| {
                    format!(
                        "{} {p:?} hears {} {q:?}",
                        self.owner_of(p),
                        self.owner_of(q)
                    )
                })
                .collect();
            format!("{} shorts: {}", shorts.len(), show.join("; "))
        })?;
        if !report.is_clean() {
            let show: Vec<String> = report
                .violations
                .iter()
                .take(8)
                .map(|v| format!("{v:?}"))
                .collect();
            return Err(format!(
                "{} design-rule violations: {}",
                report.violations.len(),
                show.join("; ")
            ));
        }
        Ok(report)
    }
}

/// The cell a signal leaves an output pin into.
pub fn after(pin: P3, flow: P3) -> P3 {
    add(pin, flow)
}

/// The cell `n` blocks before an input pin.
pub fn before(pin: P3, flow: P3, n: i32) -> P3 {
    add(pin, scale(flow, -n))
}
