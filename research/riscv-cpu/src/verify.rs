//! Runs a tile's own blocks in `mc-tick` and in `mc-tick-jit`, tick by tick, side by side.
//!
//! Inputs are driven by real levers placed outside the tile. After every game tick in which
//! anything switched, each gate of the native graph is compared with the block in `mc-tick`; the
//! first difference ends the test. A result from [`TileSim`] is therefore a result from both engines.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use mc_tick::vanilla::{
    fluid_tables, has_dynamic_shape, is_collision_full_cube, physics_tables, rail_tables,
};
use mc_tick::{intern_companions, register_all, Pos, Simulation, StateId, Structure};
use mc_tick_jit::{GateRef, NativeTickGraph, TickGraph};

use crate::contract::{
    add, diode_flow, neg, BuiltTile, DOWN, EAST, GLASS, NORTH, P3, SOUTH, UP, WEST,
};

/// Game ticks a tile may take to settle after it is loaded. Placing the sequencer or the GPU link
/// sends a glitch down their delay lines, so this is longer than a cycle of the machine and than
/// a command of the GPU link.
const SETTLE_GT: u64 = 60_000;
/// Width of the columns in which the blocks get their first update, like a schematic that is pasted
/// piece by piece.
const SECTION: i32 = 64;
const JIT_NODES: usize = 1 << 20;

/// When the bits of a port moved after an input change, in game ticks.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Timing {
    /// First and last tick at which any watched bit changed.
    pub first: u32,
    pub last: u32,
    /// Per bit, the tick of its last change; `None` if it never moved.
    pub settled: Vec<Option<u32>>,
}

impl Timing {
    /// Ticks between the first and the last bit to arrive.
    pub fn skew(&self) -> u32 {
        let moved = || self.settled.iter().flatten();
        moved().max().copied().unwrap_or(0) - moved().min().copied().unwrap_or(0)
    }
}

/// The levers of each port and whether they are on.
pub(crate) type Levers = BTreeMap<String, Vec<(P3, bool)>>;

/// The blocks of a tile with a lever on every input pin.
pub(crate) fn with_levers(
    tile: &BuiltTile,
    preset: &[(&str, u64)],
) -> Result<(BTreeMap<P3, String>, Levers), String> {
    let mut blocks = tile.blocks.clone();
    let (lo, hi) = tile.bounds();
    let mut inputs = BTreeMap::new();
    for (name, pins) in &tile.inputs {
        let value = preset
            .iter()
            .find(|(n, _)| n == name)
            .map_or(0, |(_, v)| *v);
        let mut levers = Vec::new();
        for (b, &pin) in pins.iter().enumerate() {
            let on = b < 64 && value >> b & 1 == 1;
            let lever = if blocks.get(&pin).is_some_and(|s| s.contains("lever")) {
                pin
            } else {
                let p = driver_cell(&blocks, pin, lo, hi)
                    .ok_or_else(|| format!("no room for a lever at {name}[{b}] {pin:?}"))?;
                let block = format!("minecraft:lever[face=floor,facing=east,powered={on}]");
                blocks.insert(p, block);
                blocks
                    .entry(add(p, DOWN))
                    .or_insert_with(|| GLASS.to_string());
                p
            };
            levers.push((lever, on));
        }
        inputs.insert(name.clone(), levers);
    }
    Ok((blocks, inputs))
}

pub struct TileSim {
    sim: Simulation,
    jit: NativeTickGraph,
    gates: Vec<(Pos, GateRef)>,
    origin: P3,
    inputs: Levers,
    outputs: BTreeMap<String, Vec<P3>>,
    now: u32,
    strength: HashMap<StateId, Option<u8>>,
    /// Block changes in `mc-tick` and gate updates in the native graph at the last comparison.
    compared: (u64, u64),
}

impl TileSim {
    /// Load the tile with a lever on every input pin, all off, and let it settle.
    pub fn new(tile: &BuiltTile) -> Result<Self, String> {
        Self::with_inputs(tile, &[])
    }

    /// As [`TileSim::new`], with some ports already set when the blocks are placed.
    pub fn with_inputs(tile: &BuiltTile, preset: &[(&str, u64)]) -> Result<Self, String> {
        let (blocks, inputs) = with_levers(tile, preset)?;
        let lo = tile.bounds().0;
        let origin = blocks
            .keys()
            .fold(lo, |a, p| (a.0.min(p.0), a.1.min(p.1), a.2.min(p.2)));
        let sim = load(&blocks, origin)?;
        if !sim.is_quiescent() {
            return Err(format!("{} did not settle in {SETTLE_GT} gt", tile.name));
        }
        let graph = TickGraph::compile(&sim).map_err(|e| format!("jit graph: {e}"))?;
        let jit = graph
            .compile_native(JIT_NODES)
            .map_err(|e| format!("jit native: {e}"))?;
        let gates = jit.all_gates().to_vec();
        let mut this = Self {
            sim,
            jit,
            gates,
            origin,
            inputs,
            outputs: tile.outputs.clone(),
            now: 0,
            strength: HashMap::new(),
            compared: (0, 0),
        };
        this.compare()?;
        Ok(this)
    }

    fn local(&self, p: P3) -> Pos {
        let q = add(p, neg(self.origin));
        Pos::new(q.0, q.1, q.2)
    }

    /// Game ticks stepped so far.
    pub fn now(&self) -> u32 {
        self.now
    }

    /// Gates the native code simulates.
    pub fn gate_count(&self) -> usize {
        self.gates.len()
    }

    /// Flip the levers of a port to `value`.
    pub fn set(&mut self, port: &str, value: u64) {
        let levers = self
            .inputs
            .get_mut(port)
            .unwrap_or_else(|| panic!("no input {port}"));
        let mut flips = Vec::new();
        for (b, (p, on)) in levers.iter_mut().enumerate() {
            let want = value >> b & 1 == 1;
            if *on != want {
                *on = want;
                flips.push(*p);
            }
        }
        for p in flips {
            let q = self.local(p);
            self.sim.use_block(q);
            self.jit
                .use_block(q)
                .unwrap_or_else(|e| panic!("jit lever {p:?}: {e}"));
        }
    }

    /// Advance both engines one game tick and compare every gate.
    pub fn step(&mut self) -> Result<(), String> {
        self.sim.step();
        self.jit.step();
        self.now += 1;
        // While neither engine changes anything, the last comparison still stands.
        let seen = (self.sim.world().state_gen(), self.jit.total_updates());
        if seen == self.compared {
            return Ok(());
        }
        self.compared = seen;
        self.compare()
    }

    pub fn run(&mut self, ticks: u32) -> Result<(), String> {
        (0..ticks).try_for_each(|_| self.step())
    }

    fn compare(&mut self) -> Result<(), String> {
        for i in 0..self.gates.len() {
            let (pos, gate) = self.gates[i];
            let native = self.jit.read_gate(gate);
            let Some(vanilla) = self.block_strength(pos) else {
                continue;
            };
            if vanilla != native {
                let p = add((pos.x, pos.y, pos.z), self.origin);
                return Err(format!(
                    "tick {}: {} at {p:?} is {vanilla} in mc-tick and {native} in mc-tick-jit",
                    self.now,
                    self.sim
                        .registry()
                        .descriptor(self.sim.world().get(pos))
                        .unwrap_or("?"),
                ));
            }
        }
        Ok(())
    }

    /// Signal strength of the block, or `None` for a block with no signal.
    fn block_strength(&mut self, pos: Pos) -> Option<u8> {
        let id = self.sim.world().get(pos);
        let sim = &self.sim;
        let known = *self.strength.entry(id).or_insert_with(|| {
            let d = mc_tick::Descriptor::parse(sim.registry().descriptor(id)?);
            match (d.get("power"), d.get("powered"), d.get("lit")) {
                (Some(p), ..) => p.parse().ok(),
                (_, _, Some(lit)) => Some(if lit == "true" { 15 } else { 0 }),
                (_, Some(on), _) => Some(if on == "true" { 15 } else { 0 }),
                _ => None,
            }
        });
        // A comparator's strength lives in its block entity.
        match self.sim.comparator_outputs().get(&pos) {
            Some(&s) if known.is_some() => Some(s),
            _ => known,
        }
    }

    /// Strength of the block at a tile position.
    pub fn strength(&mut self, p: P3) -> u8 {
        self.block_strength(self.local(p)).unwrap_or(0)
    }

    fn output_pins(&self, port: &str) -> Vec<P3> {
        self.outputs
            .get(port)
            .unwrap_or_else(|| panic!("no output {port}"))
            .clone()
    }

    /// Value of an output port, bit `b` from pin `b`.
    pub fn read(&mut self, port: &str) -> u64 {
        let pins = self.output_pins(port);
        pins.iter()
            .enumerate()
            .fold(0, |v, (b, &p)| v | u64::from(self.strength(p) > 0) << b)
    }

    pub fn is_quiet(&self) -> bool {
        self.sim.is_quiescent()
    }

    /// Step until nothing is scheduled. Fails after `budget` ticks.
    pub fn settle(&mut self, budget: u32) -> Result<u32, String> {
        let start = self.now;
        while !self.is_quiet() {
            if self.now - start >= budget {
                return Err(format!("still switching after {budget} gt"));
            }
            self.step()?;
        }
        Ok(self.now - start)
    }

    /// Change inputs, settle, and report when each bit of `watch` last moved.
    pub fn measure(
        &mut self,
        set: &[(&str, u64)],
        watch: &str,
        budget: u32,
    ) -> Result<Timing, String> {
        let pins = self.output_pins(watch);
        let read = |s: &mut Self| -> Vec<u8> { pins.iter().map(|&p| s.strength(p)).collect() };
        let mut before = read(self);
        for (port, value) in set {
            self.set(port, *value);
        }
        let start = self.now;
        let mut t = Timing {
            first: 0,
            last: 0,
            settled: vec![None; pins.len()],
        };
        while !self.is_quiet() {
            if self.now - start >= budget {
                return Err(format!("still switching after {budget} gt"));
            }
            self.step()?;
            let after = read(self);
            for (b, (x, y)) in before.iter().zip(&after).enumerate() {
                if x != y {
                    let gt = self.now - start;
                    t.settled[b] = Some(gt);
                    t.last = gt;
                    t.first = if t.first == 0 { gt } else { t.first };
                }
            }
            before = after;
        }
        Ok(t)
    }

    /// The tile's blocks as they stand now, for saving a settled machine.
    pub fn snapshot(&self, tile: &BuiltTile) -> BuiltTile {
        let mut out = tile.clone();
        for (&p, block) in &mut out.blocks {
            let id = self.sim.world().get(self.local(p));
            if let Some(d) = self.sim.registry().descriptor(id) {
                *block = d.to_string();
            }
        }
        out.signals = signals(&self.sim, self.origin);
        out
    }
}

/// A free cell next to an input pin where a lever powers that pin and nothing else.
fn driver_cell(blocks: &BTreeMap<P3, String>, pin: P3, lo: P3, hi: P3) -> Option<P3> {
    let block = blocks.get(&pin)?;
    let sides = match diode_flow(block) {
        Some(flow) => vec![neg(flow)],
        None => vec![WEST, NORTH, EAST, SOUTH],
    };
    let inside = |p: P3| {
        (lo.0..=hi.0).contains(&p.0) && (lo.1..=hi.1).contains(&p.1) && (lo.2..=hi.2).contains(&p.2)
    };
    let live = |p: P3| {
        blocks.get(&p).is_some_and(|s| {
            s.contains("redstone")
                || s.contains("comparator")
                || s.contains("repeater")
                || s.contains("bulb")
        })
    };
    let mut free: Vec<P3> = sides
        .into_iter()
        .map(|d| add(pin, d))
        .filter(|&p| !blocks.contains_key(&p) && !live(add(p, DOWN)))
        .filter(|&p| {
            [EAST, WEST, NORTH, SOUTH, UP]
                .iter()
                .all(|&d| add(p, d) == pin || !live(add(p, d)))
        })
        .collect();
    free.sort_by_key(|&p| inside(p));
    free.first().copied()
}

/// Place the blocks the way a schematic is pasted and run until nothing is scheduled.
pub(crate) fn load(blocks: &BTreeMap<P3, String>, origin: P3) -> Result<Simulation, String> {
    load_by_section(blocks, origin, SECTION, None)
}

/// Place the blocks as they are, the way a saved world is loaded or a schematic is pasted without block
/// updates. Only those in `changed` hear that they were put down.
pub(crate) fn resume(
    tile: &BuiltTile,
    origin: P3,
    changed: &BTreeSet<P3>,
) -> Result<Simulation, String> {
    load_by_section(
        &tile.blocks,
        origin,
        SECTION,
        Some((&tile.signals, changed)),
    )
}

/// What the comparators of `sim` put out, if it is more than 0.
pub(crate) fn signals(sim: &Simulation, origin: P3) -> BTreeMap<P3, u8> {
    let all = sim.comparator_outputs().iter();
    all.filter(|(_, &n)| n > 0)
        .map(|(p, &n)| (add((p.x, p.y, p.z), origin), n))
        .collect()
}

/// As [`load`], with square sections of the given width, or as [`resume`].
fn load_by_section(
    blocks: &BTreeMap<P3, String>,
    origin: P3,
    section: i32,
    rest: Option<(&BTreeMap<P3, u8>, &BTreeSet<P3>)>,
) -> Result<Simulation, String> {
    let mut palette: Vec<String> = Vec::new();
    let mut index: HashMap<&str, usize> = HashMap::new();
    let mut cells = Vec::with_capacity(blocks.len());
    let mut size = (0, 0, 0);
    for (&p, block) in blocks {
        let (x, y, z) = add(p, neg(origin));
        size = (size.0.max(x + 1), size.1.max(y + 1), size.2.max(z + 1));
        let i = *index.entry(block).or_insert_with(|| {
            palette.push(block.clone());
            palette.len() - 1
        });
        cells.push((Pos::new(x, y, z), i));
    }
    let structure = Structure {
        experimental_minecarts: false,
        experimental_redstone: false,
        creaking_hearts: Vec::new(),
        size,
        data_version: None,
        palette,
        blocks: cells,
        inventories: Vec::new(),
        inventory_blocked_slots: Vec::new(),
        comparator_outputs: Vec::new(),
        block_entities: Vec::new(),
        commands: Vec::new(),
        entities: Vec::new(),
        item_entities: Vec::new(),
    };
    let mut sim = Simulation::new(structure.bounds(4));
    {
        let (registry, world) = sim.registry_and_world_mut();
        structure.place(world, registry, Pos::new(0, 0, 0));
    }
    intern_companions(sim.registry_mut());
    let mut table = std::mem::take(sim.behaviours_mut());
    register_all(sim.registry_mut(), &mut table);
    *sim.behaviours_mut() = table;
    if let Some(report) = sim.unknown_report() {
        return Err(format!("blocks mc-tick does not know: {report}"));
    }
    let (solid, friction, height, webs) = physics_tables(sim.registry());
    sim.set_physics_tables(solid, friction, height, webs);
    let (water, bubbles) = fluid_tables(sim.registry());
    sim.set_fluid_tables(water, bubbles);
    let (rails, conductors) = rail_tables(sim.registry());
    sim.set_rail_tables(rails, conductors);
    let mut order = structure.placement_order(is_collision_full_cube, has_dynamic_shape);
    if let Some((signals, changed)) = rest {
        for (&p, &strength) in signals {
            let (x, y, z) = add(p, neg(origin));
            sim.set_comparator_output(Pos::new(x, y, z), strength);
        }
        order.retain(|p| changed.contains(&add((p.x, p.y, p.z), origin)));
    }
    sim.place_on_place(&order);
    // `mc-tick` walks the whole box around the blocks it is given, air included.
    let mut sections: BTreeMap<(i32, i32), Vec<Pos>> = BTreeMap::new();
    for p in order {
        sections
            .entry((p.x / section, p.z / section))
            .or_default()
            .push(p);
    }
    for order in sections.values() {
        sim.settle_with_order(order);
    }
    // Pasting the wall of the GPU sends a pulse through every pixel. For each of them the compiled engine of
    // `mc-tick` searches all that is scheduled, which takes minutes; the ordinary scheduler does not.
    sim.set_compiled_tick_suppressed(true);
    sim.run_until_quiescent(SETTLE_GT);
    sim.set_compiled_tick_suppressed(false);
    Ok(sim)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every block ends up in the same state whether the tile settles in sections or as a whole.
    #[test]
    fn sections_settle_like_the_whole() {
        let tile = crate::lsu::load_aligner().unwrap();
        let origin = tile.bounds().0;
        let whole = load_by_section(&tile.blocks, origin, i32::MAX, None).unwrap();
        let parts = load(&tile.blocks, origin).unwrap();
        assert!(whole.is_quiescent() && parts.is_quiescent());
        let state = |sim: &Simulation, p: P3| {
            let q = add(p, neg(origin));
            let id = sim.world().get(Pos::new(q.0, q.1, q.2));
            sim.registry().descriptor(id).map(str::to_string)
        };
        for &p in tile.blocks.keys() {
            assert_eq!(state(&whole, p), state(&parts, p), "{p:?}");
        }
    }
}
