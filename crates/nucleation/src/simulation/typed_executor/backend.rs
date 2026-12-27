//! `SimBackend`: one drive/settle/read contract over interchangeable
//! simulation engines (design: `ROUTING_CRATE_DESIGN.md`, "Unifying
//! CellTemplate with TypedCircuitExecutor + Insign", move 3).
//!
//! Two backends implement it:
//!
//! - [`MchprsBackend`] — today's fast path: the MCHPRS compile graph with
//!   custom-IO *signal injection* (`set_signals_batch`). Values are pushed
//!   straight into the graph; `is_lit` latching and interning quirks are
//!   owned here, not by callers.
//! - [`McTickBackend`] — the vanilla-accurate engine (crates/mc-tick).
//!   **mc-tick has no signal injection**: an input is real hardware at the
//!   mapped position, operated the way a player would. Levers toggle to the
//!   target level; buttons are pressed by a non-zero value and release
//!   themselves; containers are filled until a comparator reads the requested
//!   strength (analog input). Anything else is an error, not a silent no-op.
//!   By default each flip settles before the next one; with a per-flip budget
//!   of zero all inputs change between the same two ticks, which is what
//!   latency measurements need.
//!
//! [`BackendCircuitExecutor`] (entry point:
//! [`TypedCircuitExecutor::with_backend`]) reuses the typed word
//! encode/decode from [`IoMapping`] unchanged on either backend. The
//! existing `TypedCircuitExecutor` MCHPRS path is untouched.

use super::insign_io::Observe;
use super::{ExecutionMode, ExecutionResult, IoLayout, IoMapping, StateMode, Value};
use crate::simulation::{MchprsWorld, SimulationOptions};
use crate::UniversalSchematic;
use std::collections::{BTreeMap, HashMap};

/// A simulation engine the typed executor can run on.
///
/// Positions are schematic-space `(x, y, z)` — each backend owns its own
/// coordinate mapping. Values are signal strengths 0-15 per position
/// ("nibbles"), the same physical layer `IoMapping` encodes to.
pub trait SimBackend {
    /// Drive the given positions to the given signal strengths.
    ///
    /// Injection backends write the values directly; lever backends
    /// toggle levers toward the target (a nibble > 0 means "on") and may
    /// settle internally per flip.
    fn drive(&mut self, positions: &[(i32, i32, i32)], nibbles: &[u8]) -> Result<(), String>;

    /// Let the simulation propagate, spending at most `budget` ticks.
    /// Returns `true` when the world is quiescent (or the backend has no
    /// quiescence notion and completed the budget).
    fn settle(&mut self, budget: u32) -> bool;

    /// Advance exactly `ticks` engine ticks, active or not. Backends that
    /// cannot tell the difference may leave the default.
    fn advance(&mut self, ticks: u32) -> Result<(), String> {
        self.settle(ticks);
        Ok(())
    }

    /// Whether nothing is scheduled. `None` when the engine cannot say.
    fn is_quiescent(&mut self) -> Option<bool> {
        None
    }

    /// Engine ticks elapsed since loading, when the engine counts them.
    fn tick_count(&self) -> Option<u64> {
        None
    }

    /// Read the signal strengths at the given positions.
    fn read(&mut self, positions: &[(i32, i32, i32)]) -> Result<Vec<u8>, String>;

    /// Rebuild the simulation from the originally loaded schematic.
    fn reset(&mut self) -> Result<(), String>;

    /// Write the settled world state back into `schem` so the saved file
    /// carries real wire connections and power. Returns how many blocks
    /// changed.
    fn bake_to(&mut self, schem: &mut UniversalSchematic) -> Result<u32, String>;
}

/// The MCHPRS compile-graph backend: fast, with custom-IO signal injection.
pub struct MchprsBackend {
    world: MchprsWorld,
    original: UniversalSchematic,
    options: SimulationOptions,
}

impl MchprsBackend {
    /// Load a schematic with the given simulation options. Positions the
    /// executor will drive or read must already be listed in
    /// `options.custom_io`.
    pub fn load(schem: UniversalSchematic, options: SimulationOptions) -> Result<Self, String> {
        let world = MchprsWorld::with_options(schem.clone(), options.clone())?;
        Ok(MchprsBackend {
            world,
            original: schem,
            options,
        })
    }

    /// Load a schematic registering every position of `layout` as custom IO.
    pub fn for_layout(schem: UniversalSchematic, layout: &IoLayout) -> Result<Self, String> {
        let mut options = SimulationOptions::default();
        for mapping in layout.inputs.values().chain(layout.outputs.values()) {
            for &(x, y, z) in &mapping.positions {
                let pos = crate::simulation::BlockPos::new(x, y, z);
                if !options.custom_io.contains(&pos) {
                    options.custom_io.push(pos);
                }
            }
        }
        Self::load(schem, options)
    }

    /// The wrapped world (for advanced use).
    pub fn world_mut(&mut self) -> &mut MchprsWorld {
        &mut self.world
    }
}

impl SimBackend for MchprsBackend {
    fn drive(&mut self, positions: &[(i32, i32, i32)], nibbles: &[u8]) -> Result<(), String> {
        self.world.set_signals_batch(positions, nibbles)?;
        self.world.flush();
        Ok(())
    }

    fn settle(&mut self, budget: u32) -> bool {
        // MCHPRS has no quiescence signal; a budget of ticks plus a flush
        // is the settle discipline every existing caller uses.
        self.world.flush();
        self.world.tick(budget);
        self.world.flush();
        true
    }

    fn read(&mut self, positions: &[(i32, i32, i32)]) -> Result<Vec<u8>, String> {
        // Flush first: block states (lamps) lag the compile graph otherwise.
        self.world.flush();
        Ok(self.world.get_signals_batch(positions))
    }

    fn reset(&mut self) -> Result<(), String> {
        self.world = MchprsWorld::with_options(self.original.clone(), self.options.clone())?;
        Ok(())
    }

    fn bake_to(&mut self, schem: &mut UniversalSchematic) -> Result<u32, String> {
        self.world.sync_to_schematic();
        let mut changed = 0u32;
        for (bp, bs) in self.world.get_schematic().iter_blocks() {
            let rendered = bs.to_string();
            if schem
                .get_block(bp.x, bp.y, bp.z)
                .is_some_and(|current| current.to_string() == rendered)
            {
                continue;
            }
            schem.set_block_from_string(bp.x, bp.y, bp.z, &rendered)?;
            changed += 1;
        }
        Ok(changed)
    }
}

/// The block states redstone IO hardware can visit at runtime — interned up
/// front so late-placed or state-flipping cells never sit inert in the tick
/// engine (the `redstone-eda/rs.py` EXTRA_STATES list, Rust-side, plus the
/// probed material-model blocks).
pub fn standard_io_extra_states() -> Vec<String> {
    let dirs = ["north", "south", "east", "west"];
    let mut out = Vec::new();
    for d in dirs {
        for p in ["true", "false"] {
            out.push(format!(
                "minecraft:lever[face=floor,facing={d},powered={p}]"
            ));
            out.push(format!("minecraft:lever[face=wall,facing={d},powered={p}]"));
            out.push(format!("minecraft:redstone_wall_torch[facing={d},lit={p}]"));
        }
        for delay in [1, 2] {
            for locked in ["true", "false"] {
                for powered in ["true", "false"] {
                    out.push(format!(
                        "minecraft:repeater[facing={d},delay={delay},locked={locked},powered={powered}]"
                    ));
                }
            }
        }
    }
    for lit in ["true", "false"] {
        out.push(format!("minecraft:redstone_torch[lit={lit}]"));
        out.push(format!("minecraft:redstone_lamp[lit={lit}]"));
    }
    for b in [
        "minecraft:glass",
        "minecraft:white_stained_glass",
        "minecraft:smooth_stone_slab[type=top,waterlogged=false]",
        "minecraft:smooth_stone_slab[type=bottom,waterlogged=false]",
    ] {
        out.push(b.to_string());
    }
    out
}

/// The vanilla-accurate mc-tick backend. Inputs are real hardware: levers,
/// buttons and containers (see module docs). One tick is one game tick.
#[cfg(feature = "mc-tick")]
pub struct McTickBackend {
    sim: mc_tick::Simulation,
    /// The state right after loading; `reset` returns here without rebuilding.
    initial: mc_tick::Checkpoint,
    /// Schematic-space position of the simulation's `(0, 0, 0)` (the
    /// schematic bounding-box minimum, exactly as `TickSimulation::
    /// from_schematic` maps it).
    offset: (i32, i32, i32),
    /// Tick budget spent settling after each individual input flip.
    per_flip_budget: u32,
    /// Positions that report block presence instead of power.
    observe: HashMap<(i32, i32, i32), Observe>,
    /// Strength reported by each interned state, filled on first use, so a
    /// read is a table lookup rather than a descriptor parse.
    strengths: Vec<Option<Strength>>,
    /// Recent snapshots of `(pos, comparator_out)` while `sim.is_settled()`
    /// holds without full quiescence (self-subtracting comparators that
    /// alternate between positive strengths forever in vanilla).
    settled_comp_hist: Vec<Vec<(mc_tick::Pos, u8)>>,
}

/// How the strength at a cell is found from its block state.
#[cfg(feature = "mc-tick")]
#[derive(Clone, Copy)]
enum Strength {
    Fixed(u8),
    /// Held outside the block state: the comparator's output signal.
    Comparator,
    /// Held outside the block state: what a comparator reads off the contents.
    Container,
}

/// Input hardware the backend can operate.
#[cfg(feature = "mc-tick")]
enum Control {
    Lever { on: bool },
    Button { pressed: bool },
    Container { slots: u32 },
}

/// Redstone dust spread over a container so that a comparator reads `strength`.
#[cfg(feature = "mc-tick")]
fn inventory_reading(strength: u8, slots: u32) -> mc_tick::Inventory {
    const STACK: u32 = 64;
    // Vanilla: floor(fullness * 14) + 1 for any non-empty container.
    let items = match strength {
        0 => 0,
        1 => 1,
        s => (u32::from(s.min(15) - 1) * slots * STACK).div_ceil(14),
    };
    let stacks = (0..slots)
        .map(|slot| (slot, items.saturating_sub(slot * STACK).min(STACK)))
        .filter(|&(_, count)| count > 0)
        .map(|(slot, count)| mc_tick::ItemStack {
            slot: slot as u8,
            id: "minecraft:redstone".to_string(),
            count: count as u8,
            contents: None,
        })
        .collect();
    mc_tick::Inventory {
        stacks,
        ..mc_tick::Inventory::empty(slots)
    }
}

#[cfg(feature = "mc-tick")]
impl McTickBackend {
    /// Load a schematic into a fresh mc-tick simulation (InWorld settle:
    /// trust the saved block states). `extra_states` follows the
    /// `TickSimulation` contract: any state the run may create that is not
    /// in the build's own palette must be named up front.
    pub fn load(schem: UniversalSchematic, extra_states: &[&str]) -> Result<Self, String> {
        let offset = schem.get_bounding_box().min;
        let (x, y, z) = schem.simulation_origin().unwrap_or(offset);
        let mut sim = crate::tick::from_schematic(
            &schem,
            crate::tick::TickSettleMode::InWorld,
            mc_tick::Pos::new(x, y, z),
            extra_states,
        )
        .map_err(|e| e.to_string())?;
        // Nothing here reads the change log, and it grows with every tick.
        sim.discard_recording();
        Ok(McTickBackend {
            initial: sim.checkpoint(),
            sim,
            offset,
            per_flip_budget: 64,
            observe: HashMap::new(),
            strengths: Vec::new(),
            settled_comp_hist: Vec::new(),
        })
    }

    /// Change the per-flip settle budget (default 64 ticks). Zero applies all
    /// inputs of a drive between the same two ticks.
    pub fn set_per_flip_budget(&mut self, ticks: u32) {
        self.per_flip_budget = ticks;
    }

    /// Report block presence instead of power at these positions.
    pub fn observe(&mut self, positions: &[(i32, i32, i32)], mode: Observe) {
        self.observe.extend(positions.iter().map(|&p| (p, mode)));
    }

    /// The engine, for control the trait does not cover.
    pub fn simulation_mut(&mut self) -> &mut mc_tick::Simulation {
        &mut self.sim
    }

    fn check_running(&self) -> Result<(), String> {
        match self.sim.refusal() {
            Some(reason) => Err(reason.to_owned()),
            None => Ok(()),
        }
    }

    fn sim_pos(&self, (x, y, z): (i32, i32, i32)) -> mc_tick::Pos {
        mc_tick::Pos::new(x - self.offset.0, y - self.offset.1, z - self.offset.2)
    }

    fn descriptor_at(&self, p: mc_tick::Pos) -> &str {
        let id = self.sim.world().get(p);
        self.sim
            .registry()
            .descriptor(id)
            .unwrap_or("minecraft:air")
    }

    fn control_at(&self, pos: (i32, i32, i32)) -> Result<Control, String> {
        let descriptor = self.descriptor_at(self.sim_pos(pos));
        let name = descriptor.split('[').next().unwrap_or(descriptor);
        let powered = crate::tick_adapter::property(descriptor, "powered") == Some("true");
        if name == "minecraft:lever" {
            return Ok(Control::Lever { on: powered });
        }
        if let Some(slots) = mc_tick::vanilla::container_slots(name) {
            return Ok(Control::Container { slots });
        }
        if crate::blockpedia::get_block(name).is_some_and(|b| b.has_tag("buttons")) {
            return Ok(Control::Button { pressed: powered });
        }
        Err(format!(
            "mc-tick has no signal injection: input bit at ({}, {}, {}) must be a lever, a \
             button, or a container read by a comparator, found `{descriptor}`",
            pos.0, pos.1, pos.2
        ))
    }

    /// Operate one input. Returns whether anything changed.
    fn operate(&mut self, pos: (i32, i32, i32), target: u8) -> Result<bool, String> {
        let control = self.control_at(pos)?;
        let p = self.sim_pos(pos);
        match control {
            Control::Lever { on } => {
                // Toggle-to-target: flip only when the level differs.
                if on == (target > 0) {
                    return Ok(false);
                }
                self.sim.use_block(p);
            }
            Control::Button { pressed } => {
                if target == 0 {
                    return Ok(false);
                }
                if pressed {
                    return Err(format!("button at {pos:?} is still pressed"));
                }
                self.sim.use_block(p);
            }
            Control::Container { slots } => {
                let current = self.sim.inventory(p).map_or(0, |i| i.analog_signal());
                if current == target {
                    return Ok(false);
                }
                self.sim.set_inventory(p, inventory_reading(target, slots));
                self.sim.notify_comparator_output_changed(p);
            }
        }
        Ok(true)
    }

    /// Signal strength a settled block state reports: wire `power=N`,
    /// otherwise `powered=true` / `lit=true` count as full strength.
    fn strength_of(descriptor: &str) -> Strength {
        use crate::tick_adapter::property;
        let name = descriptor.split('[').next().unwrap_or(descriptor);
        if name == "minecraft:comparator" {
            return Strength::Comparator;
        }
        if mc_tick::vanilla::container_slots(name).is_some() {
            return Strength::Container;
        }
        if let Some(power) = property(descriptor, "power") {
            return Strength::Fixed(power.parse().unwrap_or(0));
        }
        // A copper bulb is both `lit` (its state) and `powered` (its input).
        let on = match property(descriptor, "lit") {
            Some(lit) => lit == "true",
            None => property(descriptor, "powered") == Some("true"),
        };
        Strength::Fixed(if on { 15 } else { 0 })
    }

    fn strength_at(&mut self, pos: (i32, i32, i32)) -> u8 {
        let p = self.sim_pos(pos);
        let id = self.sim.world().get(p);
        match self.observe.get(&pos) {
            None | Some(Observe::Power) => {}
            Some(mode) => {
                let block = self.descriptor_at(p);
                // A block in motion has left air but not arrived yet.
                let moving = block.starts_with("minecraft:moving_piston");
                let air = crate::universal_schematic::is_air(block);
                let holds = !moving && air == (*mode == Observe::Air);
                return if holds { 15 } else { 0 };
            }
        }
        let index = id.raw() as usize;
        if self.strengths.len() <= index {
            self.strengths.resize(index + 1, None);
        }
        let strength = match self.strengths[index] {
            Some(known) => known,
            None => {
                let found = Self::strength_of(self.descriptor_at(p));
                self.strengths[index] = Some(found);
                found
            }
        };
        match strength {
            Strength::Fixed(s) => s,
            Strength::Comparator => self.sim.comparator_outputs().get(&p).copied().unwrap_or(0),
            Strength::Container => self.sim.inventory(p).map_or(0, |i| i.analog_signal()),
        }
    }

    fn record_settled_tick(&mut self) {
        if self.sim.is_settled() && !self.sim.is_quiescent() {
            let outs = self.sim.comparator_outputs();
            let mut snap: Vec<(mc_tick::Pos, u8)> = self
                .sim
                .pending_ticks()
                .into_iter()
                .map(|(_, pos)| (pos, outs.get(&pos).copied().unwrap_or(0)))
                .collect();
            snap.sort_by_key(|&(p, _)| (p.x, p.y, p.z));
            snap.dedup();
            self.settled_comp_hist.push(snap);
            if self.settled_comp_hist.len() > 16 {
                self.settled_comp_hist.remove(0);
            }
        } else {
            self.settled_comp_hist.clear();
        }
    }

    fn is_quiescent_or_comparator_cycle(&self) -> bool {
        if self.sim.is_quiescent() {
            return true;
        }
        if !self.sim.is_settled() {
            return false;
        }
        let n = self.settled_comp_hist.len();
        self.sim.tick_count().is_multiple_of(2)
            && (2..=8).any(|period| {
                n >= period * 2
                    && (0..period).all(|k| {
                        self.settled_comp_hist[n - 1 - k]
                            == self.settled_comp_hist[n - 1 - k - period]
                    })
                    && (1..period).any(|k| {
                        self.settled_comp_hist[n - 1 - k] != self.settled_comp_hist[n - 1]
                    })
            })
    }
}

#[cfg(feature = "mc-tick")]
impl SimBackend for McTickBackend {
    fn drive(&mut self, positions: &[(i32, i32, i32)], nibbles: &[u8]) -> Result<(), String> {
        self.check_running()?;
        if positions.len() != nibbles.len() {
            return Err(format!(
                "position count ({}) does not match value count ({})",
                positions.len(),
                nibbles.len()
            ));
        }
        self.settled_comp_hist.clear();
        for (&pos, &nib) in positions.iter().zip(nibbles) {
            if self.operate(pos, nib)? {
                if self.per_flip_budget > 0 {
                    self.sim
                        .run_until_quiescent(u64::from(self.per_flip_budget));
                }
                self.check_running()?;
            }
        }
        Ok(())
    }

    fn settle(&mut self, budget: u32) -> bool {
        self.settled_comp_hist.clear();
        for _ in 0..budget {
            if self.sim.refusal().is_some() {
                return false;
            }
            if self.is_quiescent_or_comparator_cycle() {
                return true;
            }
            self.sim.step();
            self.record_settled_tick();
        }
        self.sim.refusal().is_none() && self.is_quiescent_or_comparator_cycle()
    }

    fn advance(&mut self, ticks: u32) -> Result<(), String> {
        match ticks {
            1 => {
                self.sim.step();
                self.record_settled_tick();
            }
            n => {
                self.settled_comp_hist.clear();
                self.sim.run(u64::from(n));
            }
        };
        self.check_running()
    }

    fn is_quiescent(&mut self) -> Option<bool> {
        Some(self.is_quiescent_or_comparator_cycle())
    }

    fn tick_count(&self) -> Option<u64> {
        Some(self.sim.tick_count())
    }

    fn read(&mut self, positions: &[(i32, i32, i32)]) -> Result<Vec<u8>, String> {
        self.check_running()?;
        Ok(positions.iter().map(|&p| self.strength_at(p)).collect())
    }

    fn reset(&mut self) -> Result<(), String> {
        self.sim.restore(&self.initial);
        self.settled_comp_hist.clear();
        Ok(())
    }

    fn bake_to(&mut self, schem: &mut UniversalSchematic) -> Result<u32, String> {
        self.check_running()?;
        let (mx, my, mz) = self.offset;
        let mut changed = 0;
        for (pos, id) in self.sim.world().iter_non_air() {
            let Some(descriptor) = self.sim.registry().descriptor(id) else {
                continue;
            };
            let (x, y, z) = (pos.x + mx, pos.y + my, pos.z + mz);
            // Both sides render sorted properties, so equal states compare equal.
            if schem
                .get_block(x, y, z)
                .is_some_and(|current| current.to_string() == descriptor)
            {
                continue;
            }
            schem.set_block_from_string(x, y, z, descriptor)?;
            changed += 1;
        }
        Ok(changed)
    }
}

/// When each output word moved during a traced run.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize)]
pub struct PortTiming {
    /// First tick on which any wire of the port changed.
    pub first_change: Option<u32>,
    /// Last tick on which any wire of the port changed: from here on the word
    /// is final.
    pub last_change: Option<u32>,
    /// Spread between the earliest and latest *final* arrival over the wires
    /// that changed. Reading inside this window sees a torn word.
    pub skew: u32,
}

/// Result of [`BackendCircuitExecutor::execute_traced`].
#[derive(Debug, Clone)]
pub struct CallTrace {
    pub outputs: BTreeMap<String, Value>,
    pub timing: BTreeMap<String, PortTiming>,
    /// Ticks from the stimulus to the last change on any output wire; zero
    /// when no output moved.
    pub settle_ticks: u32,
    /// Ticks simulated.
    pub ticks: u32,
    /// Whether the run ended with nothing scheduled.
    pub quiescent: bool,
}

/// A typed executor generic over [`SimBackend`]: the same word
/// encode/decode as [`super::TypedCircuitExecutor`], on whichever engine
/// was loaded. Create via [`TypedCircuitExecutor::with_backend`], or straight
/// from an Insign-annotated schematic with
/// [`TypedCircuitExecutor::mc_tick_from_insign`].
///
/// [`TypedCircuitExecutor::with_backend`]: super::TypedCircuitExecutor::with_backend
/// [`TypedCircuitExecutor::mc_tick_from_insign`]: super::TypedCircuitExecutor::mc_tick_from_insign
pub struct BackendCircuitExecutor {
    backend: Box<dyn SimBackend>,
    // Ordered, so inputs are always operated in the same sequence and a run is
    // reproducible tick for tick.
    inputs: BTreeMap<String, IoMapping>,
    outputs: BTreeMap<String, IoMapping>,
    state_mode: StateMode,
}

impl BackendCircuitExecutor {
    /// Wrap a loaded backend with an IO layout.
    pub fn new(backend: Box<dyn SimBackend>, layout: IoLayout) -> Self {
        BackendCircuitExecutor {
            backend,
            inputs: layout.inputs.into_iter().collect(),
            outputs: layout.outputs.into_iter().collect(),
            state_mode: StateMode::Stateful,
        }
    }

    /// Whether [`Self::execute_mode`] resets first. Unlike the MCHPRS
    /// executor, the default here is [`StateMode::Stateful`].
    pub fn set_state_mode(&mut self, mode: StateMode) {
        self.state_mode = mode;
    }

    /// Input ports by name.
    pub fn inputs(&self) -> &BTreeMap<String, IoMapping> {
        &self.inputs
    }

    /// Output ports by name.
    pub fn outputs(&self) -> &BTreeMap<String, IoMapping> {
        &self.outputs
    }

    /// Encode `value` and drive the named input's positions.
    pub fn set_input(&mut self, name: &str, value: &Value) -> Result<(), String> {
        let mapping = self
            .inputs
            .get(name)
            .ok_or_else(|| format!("Unknown input: {name}"))?;
        let nibbles = mapping.encode(value)?;
        self.backend.drive(&mapping.positions, &nibbles)
    }

    /// Drive several inputs, in port-name order.
    pub fn set_inputs(&mut self, inputs: &HashMap<String, Value>) -> Result<(), String> {
        let mut names: Vec<&String> = inputs.keys().collect();
        names.sort();
        for name in names {
            self.set_input(name, &inputs[name])?;
        }
        Ok(())
    }

    /// Settle the world for at most `budget` ticks; `true` = quiescent.
    pub fn settle(&mut self, budget: u32) -> bool {
        self.backend.settle(budget)
    }

    /// Advance exactly `ticks` ticks.
    pub fn advance(&mut self, ticks: u32) -> Result<(), String> {
        self.backend.advance(ticks)
    }

    /// Read and decode the named output.
    pub fn read_output(&mut self, name: &str) -> Result<Value, String> {
        let mapping = self
            .outputs
            .get(name)
            .ok_or_else(|| format!("Unknown output: {name}"))?;
        let nibbles = self.backend.read(&mapping.positions)?;
        mapping.decode(&nibbles)
    }

    /// Read and decode every output.
    pub fn read_outputs(&mut self) -> Result<BTreeMap<String, Value>, String> {
        let backend = &mut self.backend;
        self.outputs
            .iter()
            .map(|(name, mapping)| {
                let nibbles = backend.read(&mapping.positions)?;
                Ok((name.clone(), mapping.decode(&nibbles)?))
            })
            .collect()
    }

    /// Skew-aware read: the word on `name` once every one of its wires has
    /// held still for `stable_ticks`, plus the ticks that took.
    ///
    /// The bits of a word rarely arrive together (a ripple carry reaches bit 7
    /// long after bit 0), so a read at a fixed tick can return a mix of the old
    /// and new word. Errors when the port never holds still within `max_ticks`.
    pub fn read_output_stable(
        &mut self,
        name: &str,
        stable_ticks: u32,
        max_ticks: u32,
    ) -> Result<(Value, u32), String> {
        let mapping = self
            .outputs
            .get(name)
            .ok_or_else(|| format!("Unknown output: {name}"))?;
        let mut word = self.backend.read(&mapping.positions)?;
        let (mut held, mut ticks) = (0, 0);
        while held < stable_ticks {
            if ticks == max_ticks {
                return Err(format!("{name} never held still for {stable_ticks} ticks"));
            }
            self.backend.advance(1)?;
            ticks += 1;
            let now = self.backend.read(&mapping.positions)?;
            if now == word {
                held += 1;
            } else {
                held = 0;
                word = now;
            }
        }
        Ok((mapping.decode(&word)?, ticks))
    }

    /// Drive all `inputs`, settle within `budget`, read all outputs.
    pub fn execute(
        &mut self,
        inputs: &HashMap<String, Value>,
        budget: u32,
    ) -> Result<HashMap<String, Value>, String> {
        self.set_inputs(inputs)?;
        self.settle(budget);
        Ok(self.read_outputs()?.into_iter().collect())
    }

    /// [`Self::execute`] that also times every output: single-steps until
    /// quiescent (at most `budget` ticks), watching each wire.
    pub fn execute_traced(
        &mut self,
        inputs: &HashMap<String, Value>,
        budget: u32,
    ) -> Result<CallTrace, String> {
        let mut tracer = self.tracer()?;
        self.set_inputs(inputs)?;
        tracer.sample(self)?;
        while tracer.ticks < budget && self.backend.is_quiescent() != Some(true) {
            tracer.step(self)?;
        }
        tracer.finish(self)
    }

    /// Start timing the outputs from the present moment.
    pub(crate) fn tracer(&mut self) -> Result<Tracer, String> {
        let mut words = Vec::with_capacity(self.outputs.len());
        for mapping in self.outputs.values() {
            words.push(self.backend.read(&mapping.positions)?);
        }
        Ok(Tracer {
            ticks: 0,
            changes: words.iter().map(|w| vec![(None, None); w.len()]).collect(),
            words,
        })
    }

    /// Execute with the modes of the MCHPRS executor. Ticks are the backend's
    /// own: game ticks on mc-tick, redstone ticks on MCHPRS.
    pub fn execute_mode(
        &mut self,
        inputs: &HashMap<String, Value>,
        mode: &ExecutionMode,
    ) -> Result<ExecutionResult, String> {
        if self.state_mode == StateMode::Stateless {
            self.reset()?;
        }
        self.set_inputs(inputs)?;
        let mut ticks_elapsed = 0;
        let mut condition_met = false;
        match mode {
            ExecutionMode::FixedTicks { ticks } => {
                self.advance(*ticks)?;
                (ticks_elapsed, condition_met) = (*ticks, true);
            }
            ExecutionMode::UntilCondition {
                output_name,
                condition,
                max_ticks,
                check_interval,
            } => {
                while ticks_elapsed < *max_ticks && !condition_met {
                    self.advance(*check_interval)?;
                    ticks_elapsed += (*check_interval).max(1);
                    condition_met = condition.check(&self.read_output(output_name)?);
                }
            }
            ExecutionMode::UntilChange {
                max_ticks,
                check_interval,
            } => {
                let before = self.read_outputs()?;
                while ticks_elapsed < *max_ticks && !condition_met {
                    self.advance(*check_interval)?;
                    ticks_elapsed += (*check_interval).max(1);
                    condition_met = self.read_outputs()? != before;
                }
            }
            ExecutionMode::UntilStable {
                stable_ticks,
                max_ticks,
            } => {
                let mut last = self.read_outputs()?;
                let mut held = 0;
                while ticks_elapsed < *max_ticks && !condition_met {
                    self.advance(1)?;
                    ticks_elapsed += 1;
                    let now = self.read_outputs()?;
                    held = if now == last { held + 1 } else { 0 };
                    last = now;
                    condition_met = held >= *stable_ticks;
                }
            }
        }
        Ok(ExecutionResult {
            outputs: self.read_outputs()?.into_iter().collect(),
            ticks_elapsed,
            condition_met,
        })
    }

    /// Return to the state right after loading.
    pub fn reset(&mut self) -> Result<(), String> {
        self.backend.reset()
    }

    /// Bake the settled state back into `schem`.
    pub fn bake_to(&mut self, schem: &mut UniversalSchematic) -> Result<u32, String> {
        self.backend.bake_to(schem)
    }

    /// The backend, for engine-specific control.
    pub fn backend_mut(&mut self) -> &mut dyn SimBackend {
        self.backend.as_mut()
    }
}

/// First and last tick on which a wire changed.
type WireChanges = (Option<u32>, Option<u32>);

/// Watches every output wire tick by tick.
pub(crate) struct Tracer {
    pub(crate) ticks: u32,
    /// Last seen strengths, per output in name order.
    pub(crate) words: Vec<Vec<u8>>,
    changes: Vec<Vec<WireChanges>>,
}

impl Tracer {
    /// Advance one tick, then sample.
    pub(crate) fn step(&mut self, executor: &mut BackendCircuitExecutor) -> Result<(), String> {
        executor.backend.advance(1)?;
        self.ticks += 1;
        self.sample(executor)
    }

    /// Record what changed since the last sample.
    pub(crate) fn sample(&mut self, executor: &mut BackendCircuitExecutor) -> Result<(), String> {
        for ((mapping, word), changes) in executor
            .outputs
            .values()
            .zip(&mut self.words)
            .zip(&mut self.changes)
        {
            let now = executor.backend.read(&mapping.positions)?;
            for ((old, new), change) in word.iter().zip(&now).zip(changes) {
                if old != new {
                    change.0.get_or_insert(self.ticks);
                    change.1 = Some(self.ticks);
                }
            }
            *word = now;
        }
        Ok(())
    }

    pub(crate) fn finish(self, executor: &mut BackendCircuitExecutor) -> Result<CallTrace, String> {
        let mut outputs = BTreeMap::new();
        let mut timing = BTreeMap::new();
        for (((name, mapping), word), changes) in
            executor.outputs.iter().zip(&self.words).zip(&self.changes)
        {
            outputs.insert(name.clone(), mapping.decode(word)?);
            let arrivals = || changes.iter().filter_map(|c| c.1);
            let last_change = arrivals().max();
            timing.insert(
                name.clone(),
                PortTiming {
                    first_change: changes.iter().filter_map(|c| c.0).min(),
                    last_change,
                    skew: last_change.unwrap_or(0) - arrivals().min().unwrap_or(0),
                },
            );
        }
        Ok(CallTrace {
            settle_ticks: timing
                .values()
                .filter_map(|t| t.last_change)
                .max()
                .unwrap_or(0),
            outputs,
            timing,
            ticks: self.ticks,
            quiescent: executor.backend.is_quiescent() == Some(true),
        })
    }
}

#[cfg(feature = "mc-tick")]
impl BackendCircuitExecutor {
    /// Typed executor for a schematic that describes itself in Insign, on the
    /// vanilla-accurate engine. All inputs of a call change between the same
    /// two ticks.
    pub fn for_insign(circuit: &super::insign_io::InsignCircuit) -> Result<Self, String> {
        let mut backend = McTickBackend::load(circuit.machine.clone(), &[])?;
        backend.set_per_flip_budget(0);
        for (name, mode) in &circuit.observe {
            if let Some(mapping) = circuit.layout.outputs.get(name) {
                backend.observe(&mapping.positions, *mode);
            }
        }
        // Wrong input hardware should fail here, not on the first call.
        for (name, mapping) in &circuit.layout.inputs {
            for &pos in &mapping.positions {
                backend
                    .control_at(pos)
                    .map_err(|e| format!("input `{name}`: {e}"))?;
            }
        }
        Ok(BackendCircuitExecutor::new(
            Box::new(backend),
            circuit.layout.clone(),
        ))
    }

    /// Typed executor for a saved cell — a schematic plus its
    /// [`CellContract`](crate::io_contract::CellContract) — on the
    /// vanilla-accurate mc-tick oracle. `set_input("a", 11)` drives the
    /// lever bank the contract maps for port `a`; `read_output("f")`
    /// decodes the probe word. No caller ever touches coordinates.
    ///
    /// `extra_states` follows the `TickSimulation` contract: every state a
    /// run may create that is not in the schematic's palette (toggled
    /// levers, unlit torches, powered dust) must be named up front.
    pub fn for_cell(
        schem: UniversalSchematic,
        contract: &crate::io_contract::CellContract,
        extra_states: &[&str],
    ) -> Result<Self, String> {
        let backend = McTickBackend::load(schem, extra_states)?;
        Ok(BackendCircuitExecutor::new(
            Box::new(backend),
            contract.io.clone(),
        ))
    }
}

impl super::TypedCircuitExecutor {
    /// Load an Insign-annotated schematic on the vanilla-accurate mc-tick
    /// engine: the counterpart of
    /// [`create_executor_from_insign`](super::create_executor_from_insign),
    /// which runs on MCHPRS.
    #[cfg(feature = "mc-tick")]
    pub fn mc_tick_from_insign(
        schematic: &UniversalSchematic,
    ) -> Result<BackendCircuitExecutor, super::InsignIoError> {
        let circuit = super::InsignCircuit::from_schematic(schematic)?;
        BackendCircuitExecutor::for_insign(&circuit).map_err(super::InsignIoError::SchematicError)
    }

    /// Run the typed IO contract on an explicit [`SimBackend`] — the
    /// constructor-choice seam from the design doc. The classic
    /// `TypedCircuitExecutor` (MCHPRS-only, execution modes, state modes)
    /// is unchanged; this returns the backend-generic executor instead.
    pub fn with_backend(backend: Box<dyn SimBackend>, layout: IoLayout) -> BackendCircuitExecutor {
        BackendCircuitExecutor::new(backend, layout)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::io_contract::{IoLayoutBuilder, IoType, LayoutFunction};

    /// stone floor + dust line from (0,1,0) to (2,1,0).
    fn dust_line() -> UniversalSchematic {
        let mut schem = UniversalSchematic::new("backend_line".into());
        for x in 0..=2 {
            schem
                .set_block_from_string(x, 0, 0, "minecraft:stone")
                .unwrap();
            schem
                .set_block_from_string(
                    x,
                    1,
                    0,
                    "minecraft:redstone_wire[east=side,north=none,power=0,south=none,west=side]",
                )
                .unwrap();
        }
        schem
    }

    fn line_layout() -> IoLayout {
        IoLayoutBuilder::new()
            .add_input(
                "a",
                IoType::UnsignedInt { bits: 1 },
                LayoutFunction::OneToOne,
                vec![(0, 1, 0)],
            )
            .unwrap()
            .add_output(
                "y",
                IoType::UnsignedInt { bits: 1 },
                LayoutFunction::OneToOne,
                vec![(2, 1, 0)],
            )
            .unwrap()
            .build()
    }

    #[test]
    fn mchprs_backend_drives_and_reads_through_the_trait() {
        let schem = dust_line();
        let layout = line_layout();
        let backend = MchprsBackend::for_layout(schem, &layout).unwrap();
        let mut exec = super::super::TypedCircuitExecutor::with_backend(Box::new(backend), layout);

        let mut inputs = HashMap::new();
        inputs.insert("a".to_string(), Value::U32(1));
        let out = exec.execute(&inputs, 10).unwrap();
        assert_eq!(out["y"], Value::U32(1), "signal reaches the far dust");

        inputs.insert("a".to_string(), Value::U32(0));
        let out = exec.execute(&inputs, 10).unwrap();
        assert_eq!(out["y"], Value::U32(0), "and clears again");
    }

    #[test]
    fn mchprs_backend_bakes_back_into_a_schematic() {
        let schem = dust_line();
        let layout = line_layout();
        let mut backend = MchprsBackend::for_layout(schem.clone(), &layout).unwrap();
        backend.drive(&[(0, 1, 0)], &[15]).unwrap();
        backend.settle(10);
        let mut baked = schem.clone();
        backend.bake_to(&mut baked).unwrap();
        let wire = baked.get_block(1, 1, 0).unwrap().to_string();
        assert!(wire.contains("redstone_wire"), "{wire}");
    }

    #[cfg(feature = "mc-tick")]
    mod mc_tick_backend {
        use super::*;

        /// lever on stone, dust beside it: the smallest drivable circuit.
        fn lever_and_dust() -> UniversalSchematic {
            let mut schem = UniversalSchematic::new("lever_dust".into());
            schem
                .set_block_from_string(0, 0, 0, "minecraft:stone")
                .unwrap();
            schem
                .set_block_from_string(1, 0, 0, "minecraft:stone")
                .unwrap();
            schem
                .set_block_from_string(
                    0,
                    1,
                    0,
                    "minecraft:lever[face=floor,facing=north,powered=false]",
                )
                .unwrap();
            schem
                .set_block_from_string(
                    1,
                    1,
                    0,
                    "minecraft:redstone_wire[east=none,north=none,power=0,south=none,west=side]",
                )
                .unwrap();
            schem
        }

        fn lever_layout() -> IoLayout {
            IoLayoutBuilder::new()
                .add_input(
                    "a",
                    IoType::Boolean,
                    LayoutFunction::OneToOne,
                    vec![(0, 1, 0)],
                )
                .unwrap()
                .add_output(
                    "y",
                    IoType::Boolean,
                    LayoutFunction::OneToOne,
                    vec![(1, 1, 0)],
                )
                .unwrap()
                .build()
        }

        #[test]
        fn lever_toggle_to_target_drives_the_wire() {
            let backend = McTickBackend::load(lever_and_dust(), &[]).unwrap();
            let mut exec = crate::simulation::typed_executor::TypedCircuitExecutor::with_backend(
                Box::new(backend),
                lever_layout(),
            );
            let mut inputs = HashMap::new();
            inputs.insert("a".to_string(), Value::Bool(true));
            let out = exec.execute(&inputs, 64).unwrap();
            assert_eq!(out["y"], Value::Bool(true), "lever powers the dust");

            // Driving the SAME value again must be a no-op (toggle-to-target,
            // not blind toggling): the output holds.
            let out = exec.execute(&inputs, 64).unwrap();
            assert_eq!(out["y"], Value::Bool(true), "idempotent re-drive");

            inputs.insert("a".to_string(), Value::Bool(false));
            let out = exec.execute(&inputs, 64).unwrap();
            assert_eq!(out["y"], Value::Bool(false), "and back off");
        }

        #[test]
        fn driving_a_non_lever_position_is_an_error() {
            let mut backend = McTickBackend::load(lever_and_dust(), &[]).unwrap();
            let err = backend.drive(&[(1, 1, 0)], &[15]).unwrap_err();
            assert!(err.contains("no signal injection"), "{err}");
        }

        #[test]
        fn bake_to_writes_settled_lever_state_home() {
            let schem = lever_and_dust();
            let mut backend = McTickBackend::load(schem.clone(), &[]).unwrap();
            backend.drive(&[(0, 1, 0)], &[15]).unwrap();
            backend.settle(64);
            let mut baked = schem.clone();
            let changed = backend.bake_to(&mut baked).unwrap();
            assert!(changed > 0, "settled states differ from the authored file");
            let lever = baked.get_block(0, 1, 0).unwrap().to_string();
            assert!(lever.contains("powered=true"), "{lever}");
        }

        /// Barrel -> comparator -> dust: the vanilla way to feed a chosen
        /// signal strength into a circuit.
        fn barrel_comparator_dust() -> UniversalSchematic {
            let mut schem = UniversalSchematic::new("analog".into());
            for x in 0..=2 {
                schem
                    .set_block_from_string(x, 0, 0, "minecraft:stone")
                    .unwrap();
            }
            for (x, block) in [
                (0, "minecraft:barrel[facing=up,open=false]"),
                (
                    1,
                    "minecraft:comparator[facing=west,mode=compare,powered=false]",
                ),
                (
                    2,
                    "minecraft:redstone_wire[east=none,north=none,power=0,south=none,west=side]",
                ),
            ] {
                schem.set_block_from_string(x, 1, 0, block).unwrap();
            }
            schem
        }

        #[test]
        fn containers_drive_every_signal_strength() {
            let nibble = IoType::UnsignedInt { bits: 4 };
            let layout = IoLayoutBuilder::new()
                .add_input(
                    "a",
                    nibble.clone(),
                    LayoutFunction::Packed4,
                    vec![(0, 1, 0)],
                )
                .unwrap()
                .add_output(
                    "wire",
                    nibble.clone(),
                    LayoutFunction::Packed4,
                    vec![(2, 1, 0)],
                )
                .unwrap()
                .add_output("comp", nibble, LayoutFunction::Packed4, vec![(1, 1, 0)])
                .unwrap()
                .build();
            let backend = McTickBackend::load(barrel_comparator_dust(), &[]).unwrap();
            let mut exec = BackendCircuitExecutor::new(Box::new(backend), layout);
            for strength in (0..=15).chain((0..15).rev()) {
                let inputs = HashMap::from([("a".to_string(), Value::U32(strength))]);
                let out = exec.execute(&inputs, 64).unwrap();
                assert_eq!(out["wire"], Value::U32(strength));
                assert_eq!(out["comp"], Value::U32(strength));
            }
        }

        #[test]
        fn traced_calls_time_the_outputs_and_reset_restores() {
            let mut backend = McTickBackend::load(barrel_comparator_dust(), &[]).unwrap();
            backend.set_per_flip_budget(0);
            let nibble = IoType::UnsignedInt { bits: 4 };
            let layout = IoLayoutBuilder::new()
                .add_input(
                    "a",
                    nibble.clone(),
                    LayoutFunction::Packed4,
                    vec![(0, 1, 0)],
                )
                .unwrap()
                .add_output("y", nibble, LayoutFunction::Packed4, vec![(2, 1, 0)])
                .unwrap()
                .build();
            let mut exec = BackendCircuitExecutor::new(Box::new(backend), layout);
            let seven = HashMap::from([("a".to_string(), Value::U32(7))]);
            let first = exec.execute_traced(&seven, 64).unwrap();
            assert_eq!(first.outputs["y"], Value::U32(7));
            assert!(first.quiescent);
            // One comparator is one redstone tick; a change made between ticks
            // is seen by the tick after the delay has elapsed.
            assert!((2..=3).contains(&first.settle_ticks), "{first:?}");
            assert_eq!(first.timing["y"].skew, 0);

            // Same value again: nothing moves.
            assert_eq!(exec.execute_traced(&seven, 64).unwrap().settle_ticks, 0);

            exec.reset().unwrap();
            assert_eq!(exec.read_output("y").unwrap(), Value::U32(0));
            assert_eq!(
                exec.execute_traced(&seven, 64).unwrap().settle_ticks,
                first.settle_ticks,
                "a reset run repeats tick for tick"
            );
        }

        #[test]
        fn stable_reads_wait_out_the_transition() {
            let mut backend = McTickBackend::load(lever_and_dust(), &[]).unwrap();
            backend.set_per_flip_budget(0);
            let mut exec = BackendCircuitExecutor::new(Box::new(backend), lever_layout());
            exec.set_input("a", &Value::Bool(true)).unwrap();
            let (value, ticks) = exec.read_output_stable("y", 3, 20).unwrap();
            assert_eq!(value, Value::Bool(true));
            assert_eq!(ticks, 3);
        }

        #[test]
        fn execution_modes_match_the_mchprs_executor() {
            let backend = McTickBackend::load(lever_and_dust(), &[]).unwrap();
            let mut exec = BackendCircuitExecutor::new(Box::new(backend), lever_layout());
            exec.set_state_mode(StateMode::Stateless);
            let on = HashMap::from([("a".to_string(), Value::Bool(true))]);
            let run = exec
                .execute_mode(&on, &ExecutionMode::FixedTicks { ticks: 4 })
                .unwrap();
            assert_eq!((run.ticks_elapsed, run.condition_met), (4, true));
            assert_eq!(run.outputs["y"], Value::Bool(true));
            // Stateless: the lever is off again before the next call.
            let idle = exec
                .execute_mode(
                    &HashMap::new(),
                    &ExecutionMode::UntilStable {
                        stable_ticks: 2,
                        max_ticks: 10,
                    },
                )
                .unwrap();
            assert_eq!(idle.outputs["y"], Value::Bool(false));
            assert!(idle.condition_met);
        }
    }
}
