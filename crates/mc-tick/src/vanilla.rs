//! Wiring Minecraft block descriptors to behaviour.
//!
//! Everything else in this crate is deliberately ignorant of Minecraft's block
//! list: [`StateRegistry`] interns opaque strings, and behaviours are registered
//! one state at a time. That keeps the engine free of a data dependency and a
//! version dependency, and it is the right shape for a core.
//!
//! It is the wrong shape for *using* the thing. Running a real schematic means
//! turning `minecraft:sticky_piston[extended=false,facing=east]` into a
//! [`Piston`] with the right facing, and doing that by hand for the hundreds of
//! states in a build is not work anybody should do twice.
//!
//! This module is that translation, and only that. It parses a descriptor into a
//! name and properties, decides which behaviour the name implies, and registers
//! it. Nothing here knows how the tick loop works.
//!
//! # What it deliberately does not do
//!
//! It does not guess. A block it does not recognise is left **unregistered**, so
//! [`BehaviourTable::unknown_report`] names it and a conformance run fails loudly
//! rather than simulating a contraption with a hole in it. Growing the coverage is
//! a matter of adding arms below, each backed by a captured trace.

use crate::behaviour::{
    BehaviourTable, Inert, FLAG_HAS_ON_REMOVED, FLAG_HAS_ON_STATE_CHANGED, FLAG_NO_NEIGHBOR,
    FLAG_NO_SHAPE_UPDATE,
};
use crate::components::{
    Button, CommandBlock, Comparator, ComparatorMode, CopperBulb, CrossCollision, CrossKind, Door,
    Dropper, Hopper, Ice, Lamp, NoteBlock, PowerSource, PressurePlate, Repeater, StatePair,
    TestAccept, Torch, Trapdoor,
};
use crate::entity_kind::{EntityKind, EntityTable};
use crate::observer::Observer;
use crate::piston::{Movability, Piston, Sticky};
use crate::pos::{Dir, Pos};
use crate::state::{StateId, StateRegistry, StateSet, StateTable};
use crate::world::World;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

/// A block descriptor split into its name and properties.
///
/// `minecraft:repeater[delay=2,facing=north]` becomes
/// `("minecraft:repeater", {delay: "2", facing: "north"})`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Descriptor {
    /// The block's identifier.
    pub name: String,
    /// Its properties, in the order they appeared.
    pub properties: Vec<(String, String)>,
}

impl Descriptor {
    /// Split a descriptor string.
    pub fn parse(text: &str) -> Self {
        match text.split_once('[') {
            None => Descriptor {
                name: text.to_string(),
                properties: Vec::new(),
            },
            Some((name, rest)) => {
                let rest = rest.strip_suffix(']').unwrap_or(rest);
                let properties = rest
                    .split(',')
                    .filter(|part| !part.is_empty())
                    .filter_map(|part| part.split_once('='))
                    .map(|(k, v)| (k.to_string(), v.to_string()))
                    .collect();
                Descriptor {
                    name: name.to_string(),
                    properties,
                }
            }
        }
    }

    /// A property's value.
    pub fn get(&self, key: &str) -> Option<&str> {
        self.properties
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    }

    /// A boolean property, defaulting to false.
    pub fn flag(&self, key: &str) -> bool {
        self.get(key) == Some("true")
    }

    /// The `facing` property as a direction.
    pub fn facing(&self) -> Option<Dir> {
        match self.get("facing")? {
            "down" => Some(Dir::Down),
            "up" => Some(Dir::Up),
            "north" => Some(Dir::North),
            "south" => Some(Dir::South),
            "west" => Some(Dir::West),
            "east" => Some(Dir::East),
            _ => None,
        }
    }

    /// Rebuild a descriptor with one property replaced.
    ///
    /// Used to find a block's opposite state — the powered twin of an unpowered
    /// repeater, say — without the caller assembling strings by hand.
    pub fn with(&self, key: &str, value: &str) -> String {
        self.with_values([(key, value)])
    }

    /// Rebuild a descriptor after replacing several properties.
    fn with_values<const N: usize>(&self, values: [(&str, &str); N]) -> String {
        let mut props: smallvec::SmallVec<[(&str, &str); 8]> = self
            .properties
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
        for (key, value) in values {
            let mut found = false;
            for (existing_key, existing_value) in &mut props {
                if *existing_key == key {
                    *existing_value = value;
                    found = true;
                }
            }
            if !found {
                props.push((key, value));
            }
        }
        format_descriptor(&self.name, &mut props)
    }
}

fn format_descriptor(name: &str, props: &mut [(&str, &str)]) -> String {
    if props.is_empty() {
        return name.to_string();
    }
    props.sort_unstable();
    let cap = name.len()
        + 2
        + props
            .iter()
            .map(|(k, v)| k.len() + v.len() + 2)
            .sum::<usize>();
    let mut out = String::with_capacity(cap);
    out.push_str(name);
    out.push('[');
    for (i, (k, v)) in props.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str(k);
        out.push('=');
        out.push_str(v);
    }
    out.push(']');
    out
}

/// Zero-allocation borrowed view of a parsed block descriptor for internal
/// registration and table-building passes.
struct DescriptorRef<'a> {
    name: &'a str,
    properties: smallvec::SmallVec<[(&'a str, &'a str); 6]>,
}

impl<'a> DescriptorRef<'a> {
    fn parse(text: &'a str) -> Self {
        match text.split_once('[') {
            None => Self {
                name: text,
                properties: smallvec::SmallVec::new(),
            },
            Some((name, rest)) => {
                let rest = rest.strip_suffix(']').unwrap_or(rest);
                let mut properties = smallvec::SmallVec::new();
                for part in rest.split(',') {
                    if let Some((k, v)) = part.split_once('=') {
                        properties.push((k, v));
                    }
                }
                Self { name, properties }
            }
        }
    }

    #[inline]
    fn get(&self, key: &str) -> Option<&'a str> {
        self.properties
            .iter()
            .find(|(k, _)| *k == key)
            .map(|(_, v)| *v)
    }

    #[inline]
    fn flag(&self, key: &str) -> bool {
        self.get(key) == Some("true")
    }

    #[inline]
    fn facing(&self) -> Option<Dir> {
        match self.get("facing")? {
            "down" => Some(Dir::Down),
            "up" => Some(Dir::Up),
            "north" => Some(Dir::North),
            "south" => Some(Dir::South),
            "west" => Some(Dir::West),
            "east" => Some(Dir::East),
            _ => None,
        }
    }

    fn with(&self, key: &str, value: &str) -> String {
        self.with_values([(key, value)])
    }

    fn with_values<const N: usize>(&self, values: [(&str, &str); N]) -> String {
        let mut props: smallvec::SmallVec<[(&str, &str); 8]> =
            self.properties.iter().copied().collect();
        for (key, value) in values {
            let mut found = false;
            for (existing_key, existing_value) in &mut props {
                if *existing_key == key {
                    *existing_value = value;
                    found = true;
                }
            }
            if !found {
                props.push((key, value));
            }
        }
        format_descriptor(self.name, &mut props)
    }

    fn to_owned(&self) -> Descriptor {
        Descriptor {
            name: self.name.to_string(),
            properties: self
                .properties
                .iter()
                .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
                .collect(),
        }
    }
}

pub(crate) const INFO_CONDUCTOR: u32 = 1 << 0;
pub(crate) const INFO_WIRE: u32 = 1 << 1;
pub(crate) const INFO_POWERED: u32 = 1 << 2;
pub(crate) const INFO_COMPARATOR: u32 = 1 << 3;
pub(crate) const INFO_REDSTONE_BLOCK: u32 = 1 << 4;
pub(crate) const INFO_SIGNAL_SOURCE: u32 = 1 << 5;
pub(crate) const INFO_STURDY_UP: u32 = 1 << 6;
pub(crate) const INFO_FULL_CUBE: u32 = 1 << 7;
pub(crate) const SHIFT_STRONG_INTO: u32 = 8;
pub(crate) const SHIFT_EMIT_ONLY: u32 = 11;
pub(crate) const SHIFT_EMIT_EXCEPT: u32 = 14;
pub(crate) const SHIFT_LEVEL: u32 = 17;
pub(crate) const INFO_REPEATER: u32 = 1 << 21;
pub(crate) const INFO_OBSERVER: u32 = 1 << 22;
pub(crate) const SHIFT_FACING: u32 = 23;
pub(crate) const INFO_WIRE_CONNECTED: u32 = 1 << 26;
pub(crate) const SHIFT_WIRE_SIDES: u32 = 27;
pub(crate) const INFO_DIODE: u32 = 1 << 31;

#[inline]
pub(crate) const fn dir_code(dir: Dir) -> u32 {
    match dir {
        Dir::Down => 1,
        Dir::Up => 2,
        Dir::North => 3,
        Dir::South => 4,
        Dir::West => 5,
        Dir::East => 6,
    }
}

#[inline]
pub(crate) const fn code_to_dir(code: u32) -> Option<Dir> {
    match code {
        1 => Some(Dir::Down),
        2 => Some(Dir::Up),
        3 => Some(Dir::North),
        4 => Some(Dir::South),
        5 => Some(Dir::West),
        6 => Some(Dir::East),
        _ => None,
    }
}

/// Minecraft's power and movability rules, over whatever states have been seen.
///
/// Built alongside the behaviour registration so both agree on which blocks emit
/// power and which can be shoved.
#[cfg_attr(not(any(feature = "experiment-wire-plan", feature = "experiment-piston-plan")), derive(Debug))]
#[derive(Clone, Default)]
pub struct VanillaRules {
    /// Compact 4-byte packed power/connection metadata per `StateId` so hot
    /// redstone queries read a single L1-resident `u32` instead of chasing
    /// eight separate rule tables.
    power_info: Vec<u32>,
    /// Where this world's `(0, 0, 0)` sits in the game's coordinates — see
    /// [`crate::wire::WireWorld::hash_origin`]. Zero unless a capture says
    /// otherwise.
    hash_origin: Pos,
    powered: StateSet,
    /// States that emit a *level* rather than a flat 15.
    ///
    /// A weighted pressure plate's signal is the number of entities on it
    /// (`WeightedPressurePlateBlock.getSignalStrength`), carried in its `power`
    /// property. Everything else in `powered` answers 15, so without this a
    /// plate holding one item would drive a full-strength line.
    analog_emission: StateTable<u8>,
    /// Detector rails, for the comparator's container-cart read.
    detector_rails: StateSet,
    /// Double-chest halves: `(is_first, direction of the partner half)`.
    ///
    /// From `ChestBlock`: the partner sits at `getConnectedDirection` (a LEFT
    /// half's partner is clockwise of its facing, a RIGHT half's counter-
    /// clockwise), and `getBlockType` makes the RIGHT half FIRST in the
    /// combined container — its slots come before the left half's.
    chest_halves: StateTable<(bool, Dir)>,
    /// Chest states whose lid a solid block can pin shut — a *blocked*
    /// chest's analog reads 0 (`ChestBlock.getContainer` answers null).
    lidded_chests: StateSet,
    /// States that emit in **one** direction only, and which one.
    ///
    /// An observer powers only out of its back — `ObserverBlock.getSignal`
    /// checks the queried direction against `FACING`. Reading it as an
    /// omnidirectional source made a pulsing observer power the very note block
    /// it was watching, which re-triggered it forever. States absent from this
    /// map emit every way, like a redstone block.
    emit_only: StateTable<Dir>,
    /// States that **strongly** power the block in the given direction.
    ///
    /// A strongly powered conductor re-emits weak power on every face —
    /// `Level.getSignal` falls back to `getDirectSignal` when the queried block
    /// `isRedstoneConductor`. This is how an observer drives a piston through a
    /// slime block (captured: `flying_machine.json`, tick 1).
    strong_into: StateTable<Dir>,
    /// States that conduct strong power.
    ///
    /// Growing this list is capture-driven: slime is on it because the flying
    /// machine's trace proves the signal crossed it. Glass famously is not.
    conductors: StateSet,
    /// Container states and their slot counts, for the comparator's analog read.
    containers: StateTable<u32>,
    /// Crafter states use occupied-or-disabled slot count instead of ordinary
    /// container fullness for their comparator output.
    crafters: StateSet,
    jukeboxes: StateSet,
    /// Hopper states, for the destination-cooldown rule.
    hoppers: StateSet,
    /// Full-cube states, for hopper-suction blocking and item collision.
    full_cubes: StateSet,
    /// Wire states: power level and horizontal connections (true = side or up).
    wires: StateTable<(u8, [crate::wire::WireSide; 4])>,
    /// `(power, connections)` -> the wire state with that shape, for the
    /// connection recompute in `RedStoneWireBlock.updateShape`.
    wire_shapes: Vec<Option<StateId>>,
    /// `isSignalSource`: whether the block *can* emit, powered or not — which
    /// is what decides whether dust turns to face it.
    signal_sources: StateSet,
    /// Redstone blocks bypass the direct-signal gate for comparator side inputs.
    redstone_blocks: StateSet,
    /// Blocks dust can climb: `canSurviveOn`, i.e. a sturdy upward face.
    sturdy_up: StateSet,
    /// `PushReaction.DESTROY`: broken by a push rather than carried.
    destroyed_by_push: StateSet,
    /// A leaf state's `distance`, and the log states that count as distance 0.
    leaf_distance: StateTable<u8>,
    scaffold_distances: StateTable<u8>,
    scaffold_supports: StateSet,
    wall_boxes: StateTable<Vec<crate::wall::ShapeBox>>,
    wall_coverage: StateTable<[bool; 5]>,
    wall_moving: StateSet,
    wall_connections: StateTable<u8>,
    cross_connections: StateTable<[u8; 3]>,
    wall_posts: StateSet,
    wall_post_override: StateSet,
    logs: StateSet,
    /// Repeater states, which dust faces only along their axis.
    repeaters: StateSet,
    /// Observer states and the direction they look, which is the only face
    /// dust turns toward.
    observer_facing: StateTable<Dir>,
    immovable: StateSet,
    /// `PushReaction.PUSH_ONLY` — shoved, never dragged back. See
    /// [`crate::piston::Movability::push_only`].
    push_only: StateSet,
    slime: StateSet,
    honey: StateSet,
    diodes: StateTable<Dir>,
    /// Water per state: plain water blocks, waterlogged states and bubble
    /// columns (`getFluidState`).
    waters: StateTable<crate::fluid::WaterKind>,
    /// The plain `minecraft:water` state for each legacy `level` value.
    water_levels: HashMap<u8, StateId>,
    /// Bubble columns: `Some(drag_down)`.
    bubbles: StateTable<bool>,
    /// States with live block-entity output (comparators and loaded jukeboxes).
    comparators: StateSet,
    /// States that emit in every direction **except** one — a lit redstone
    /// torch, which powers everything but the block beneath it
    /// (`RedstoneTorchBlock.getSignal` returns 0 for a query from below).
    emit_except: StateTable<Dir>,
    /// States whose comparator read comes from the block state itself —
    /// a composter's `level` (0-8).
    state_analog: StateTable<u8>,
    /// Powered and activator rail metadata `(is_activator, shape, powered)` for
    /// O(1) chain traversal without parsing block descriptors.
    powered_rails: StateTable<(bool, crate::minecart::RailShape, bool)>,
    #[cfg(all(feature = "experiment-wire-plan", not(feature = "experiment-world-plan-cache")))]
    plan_cache: crate::wire_plan::Cache,
    #[cfg(feature = "experiment-world-plan-cache")]
    plan_identity: crate::wire_plan::RulesIdentity,
    #[cfg(feature = "experiment-piston-plan")]
    piston_plan_identity: crate::piston_plan::RulesIdentity,
    #[cfg(feature = "experiment-transition-signatures")]
    transition_signatures: crate::wire_plan::TransitionSignatures,
}

#[cfg(any(feature = "experiment-wire-plan", feature = "experiment-piston-plan"))]
impl std::fmt::Debug for VanillaRules {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Exactly the semantic fields emitted by the reference derive.
        f.debug_struct("VanillaRules")
            .field("hash_origin", &self.hash_origin)
            .field("powered", &self.powered)
            .field("analog_emission", &self.analog_emission)
            .field("detector_rails", &self.detector_rails)
            .field("chest_halves", &self.chest_halves)
            .field("lidded_chests", &self.lidded_chests)
            .field("emit_only", &self.emit_only)
            .field("strong_into", &self.strong_into)
            .field("conductors", &self.conductors)
            .field("containers", &self.containers)
            .field("crafters", &self.crafters)
            .field("jukeboxes", &self.jukeboxes)
            .field("hoppers", &self.hoppers)
            .field("full_cubes", &self.full_cubes)
            .field("wires", &self.wires)
            .field("wire_shapes", &self.wire_shapes)
            .field("signal_sources", &self.signal_sources)
            .field("redstone_blocks", &self.redstone_blocks)
            .field("sturdy_up", &self.sturdy_up)
            .field("destroyed_by_push", &self.destroyed_by_push)
            .field("leaf_distance", &self.leaf_distance)
            .field("logs", &self.logs)
            .field("repeaters", &self.repeaters)
            .field("observer_facing", &self.observer_facing)
            .field("immovable", &self.immovable)
            .field("push_only", &self.push_only)
            .field("slime", &self.slime)
            .field("honey", &self.honey)
            .field("diodes", &self.diodes)
            .field("waters", &self.waters)
            .field("water_levels", &self.water_levels)
            .field("bubbles", &self.bubbles)
            .field("comparators", &self.comparators)
            .field("emit_except", &self.emit_except)
            .field("state_analog", &self.state_analog)
            .finish()
    }
}

#[cfg(feature = "experiment-piston-plan")]
impl VanillaRules {
    fn same_piston_input_structure(&self, from: StateId, to: StateId) -> bool {
        // Dust's level and stored sides are deliberately absent: each planned
        // dust input still runs its complete current-world emission query.
        self.powered.contains(&from) == self.powered.contains(&to)
            && self.analog_emission.get(&from) == self.analog_emission.get(&to)
            && self.emit_only.get(&from) == self.emit_only.get(&to)
            && self.emit_except.get(&from) == self.emit_except.get(&to)
            && self.strong_into.get(&from) == self.strong_into.get(&to)
            && self.conductors.contains(&from) == self.conductors.contains(&to)
            && self.comparators.contains(&from) == self.comparators.contains(&to)
            && self.wires.contains_key(&from) == self.wires.contains_key(&to)
    }

    fn append_piston_emission(&self, plan: &mut crate::piston_plan::Plan, world: &World,
        pos: Pos, state: StateId, toward: Dir) -> bool {
        use crate::piston_plan::Input;
        if self.powered.contains(&state)
            && self.emit_only.get(&state).is_none_or(|only| *only == toward)
            && self.emit_except.get(&state).is_none_or(|except| *except != toward) {
            if self.comparators.contains(&state) {
                plan.inputs.push(Input::Comparator(pos));
            } else if self.analog_emission.get(&state).copied().unwrap_or(15) > 0 {
                plan.inputs.push(Input::Positive);
                return true;
            }
        } else if self.wires.contains_key(&state) {
            plan.inputs.push(Input::wire(world, pos, toward));
        }
        false
    }

    fn build_piston_plan(&self, world: &World, pos: Pos, facing: Dir) -> crate::piston_plan::Plan {
        let mut plan = crate::piston_plan::Plan::default();
        for (center, skip) in [(pos, facing), (pos.offset(Dir::Up), Dir::Down)] {
            for dir in crate::pos::ALL_DIRS {
                if dir == skip { continue; }
                let neighbour = center.offset(dir);
                let state = world.get(neighbour);
                if self.append_piston_emission(&mut plan, world, neighbour, state, dir.opposite()) {
                    return plan;
                }
                if self.conductors.contains(&state) {
                    for inner in crate::pos::ALL_DIRS {
                        let source = neighbour.offset(inner);
                        let state = world.get(source);
                        if (self.wires.contains_key(&state)
                            || self.strong_into.get(&state) == Some(&inner.opposite()))
                            && self.append_piston_emission(&mut plan, world, source, state, inner.opposite()) {
                            return plan;
                        }
                    }
                }
            }
        }
        plan
    }

    fn reference_piston_power(&self, world: &World, outputs: &crate::behaviour::ComparatorOutputs,
        pos: Pos, facing: Dir) -> bool {
        crate::pos::ALL_DIRS.into_iter().filter(|dir| *dir != facing)
            .any(|dir| self.is_powered(world, outputs, pos.offset(dir), dir.opposite()))
            || crate::pos::ALL_DIRS.into_iter().filter(|dir| *dir != Dir::Down)
                .any(|dir| self.is_powered(world, outputs, pos.offset(Dir::Up).offset(dir), dir.opposite()))
    }

    fn planned_piston_power_mode(&self, world: &World, outputs: &crate::behaviour::ComparatorOutputs,
        pos: Pos, facing: Dir, mode: crate::piston_plan::Mode) -> Option<bool> {
        use crate::piston_plan::Mode;
        // Eager topology discovery and live dust shape reads may reach farther
        // than the reference's first positive input. Preserve its overflow path.
        if mode == Mode::Off || [pos.x, pos.y, pos.z].into_iter().any(|v| {
            !(i32::MIN + 5..=i32::MAX - 5).contains(&v)
        }) { return None; }
        let result = world.piston_plan_cache().query(self.piston_plan_identity.token(), world, outputs,
            pos, facing, |from, to| self.same_piston_input_structure(from, to),
            || self.build_piston_plan(world, pos, facing),
            |source, state, toward| self.emitted_state(world, outputs, source, state, toward, true) > 0);
        if mode == Mode::Shadow {
            assert_eq!(result, self.reference_piston_power(world, outputs, pos, facing),
                "piston input plan diverged at {pos:?} facing {facing:?}");
        }
        Some(result)
    }
}

#[cfg(all(test, feature = "experiment-piston-plan"))]
mod piston_plan_tests {
    use super::*;
    use crate::{Bounds, Simulation};
    use crate::behaviour::ComparatorOutputs;
    use crate::piston_plan::Mode;
    use crate::wire::WireSide;

    fn rules() -> VanillaRules {
        let mut rules = VanillaRules::default();
        for power in 0..=255u8 {
            rules.wires.insert(StateId(u16::from(power) + 1), (power, [WireSide::Side; 4]));
        }
        rules.wires.insert(StateId(299), (7, [WireSide::None; 4]));
        rules.conductors.insert(StateId(300));
        rules.sturdy_up.insert(StateId(300));
        rules.full_cubes.insert(StateId(300));
        for (i, dir) in crate::pos::ALL_DIRS.into_iter().enumerate() {
            let id = StateId(310 + i as u16);
            rules.powered.insert(id);
            rules.comparators.insert(id);
            rules.emit_only.insert(id, dir);
            rules.strong_into.insert(id, dir);
            rules.signal_sources.insert(id);
        }
        rules.signal_sources.insert(StateId(316));
        for (id, power) in [(320, 0), (321, 1), (322, 15), (323, 255)] {
            rules.powered.insert(StateId(id));
            rules.analog_emission.insert(StateId(id), power);
            rules.signal_sources.insert(StateId(id));
        }
        rules.containers.insert(StateId(330), 1);
        rules
    }

    fn world() -> World {
        World::new(Bounds::new(Pos::new(-8, -8, -8), Pos::new(8, 8, 8)))
    }

    fn query(rules: &VanillaRules, world: &World, outputs: &ComparatorOutputs,
        pos: Pos, facing: Dir) -> bool {
        rules.planned_piston_power_mode(world, outputs, pos, facing, Mode::Shadow).unwrap()
    }

    #[test]
    fn every_facing_excludes_its_front_but_preserves_quasi_connectivity() {
        let rules = rules();
        let pos = Pos::new(-2, -1, -2);
        let outputs = ComparatorOutputs::new();
        for facing in crate::pos::ALL_DIRS {
            let mut world = world();
            world.set(pos.offset(facing), StateId(322));
            assert!(!query(&rules, &world, &outputs, pos, facing));
            world.set(pos.offset(facing), StateId::AIR);
            world.set(pos.offset(Dir::Up).offset(Dir::Up), StateId(321));
            assert!(query(&rules, &world, &outputs, pos, facing));
        }
    }

    #[test]
    fn zero_comparator_dependencies_and_inventory_driven_values_stay_live() {
        let rules = rules();
        let pos = Pos::new(-2, 0, -2);
        let comparator = pos.offset(Dir::East);
        let container = comparator.offset(Dir::East);
        let mut world = world();
        let mut outputs = ComparatorOutputs::new();
        world.set(comparator, StateId(316));
        world.set(container, StateId(330));
        outputs.insert(comparator, 11);
        assert!(!query(&rules, &world, &outputs, pos, Dir::North));
        world.set(comparator, StateId(314));
        for value in [0, 1, 15, 16, 127, 255, 0] {
            *outputs.entry(comparator).or_insert(0) = value;
            assert_eq!(query(&rules, &world, &outputs, pos, Dir::North), value > 0);
        }
        outputs.remove(&comparator);
        assert!(!query(&rules, &world, &outputs, pos, Dir::North));
        outputs = [(comparator, 3)].into_iter().collect();
        assert!(query(&rules, &world, &outputs, pos, Dir::North));
        let mut inventories = crate::inventory::InventoryMap::new();
        for count in [0, 1, 64, 0] {
            let mut inventory = crate::inventory::Inventory::empty(1);
            if count != 0 {
                inventory.stacks.push(crate::inventory::ItemStack {
                    slot: 0, id: "minecraft:stone".into(), count, contents: None,
                });
            }
            inventories.insert(container, inventory);
            let value = rules.analog_signal(&world, &inventories, &[], container).unwrap();
            outputs.insert(comparator, value);
            assert_eq!(query(&rules, &world, &outputs, pos, Dir::North), count != 0);
        }
        world.set(comparator, StateId(315));
        outputs.insert(comparator, 255);
        assert!(!query(&rules, &world, &outputs, pos, Dir::North));
    }

    #[test]
    fn wire_power_shape_and_far_connection_queries_remain_live() {
        let rules = rules();
        let pos = Pos::new(0, 0, 0);
        let outputs = ComparatorOutputs::new();
        let mut world = world();
        let source = pos.offset(Dir::East);
        world.set(source, StateId(8));
        assert!(query(&rules, &world, &outputs, pos, Dir::North));
        world.set(source, StateId(1));
        assert!(!query(&rules, &world, &outputs, pos, Dir::North));
        world.set(source, StateId(299));
        assert!(!query(&rules, &world, &outputs, pos, Dir::North));
        world.set(source, StateId(8));
        assert!(query(&rules, &world, &outputs, pos, Dir::North));
        assert_eq!(world.piston_plan_cache().test_builds(), 1);

        let mut world = self::world();
        world.set(Pos::new(1, 1, 0), StateId(300));
        world.set(Pos::new(2, 1, 0), StateId(299));
        assert!(!query(&rules, &world, &outputs, pos, Dir::Down));
        let builds = world.piston_plan_cache().test_builds();
        // Outside the cached structural radius, but inside a live dust shape
        // query. It connects the opposite side and symmetry makes dust emit west.
        world.set(Pos::new(3, 1, 0), StateId(1));
        assert!(query(&rules, &world, &outputs, pos, Dir::Down));
        assert_eq!(world.piston_plan_cache().test_builds(), builds);
    }

    #[test]
    fn within_tick_conductor_changes_and_short_circuit_state_changes_are_visible() {
        let rules = rules();
        let pos = Pos::new(0, 0, 0);
        let mut world = world();
        let mut outputs = ComparatorOutputs::new();
        let source = Pos::new(2, 0, 0);
        world.set(source, StateId(314));
        outputs.insert(source, 255);
        assert!(!query(&rules, &world, &outputs, pos, Dir::North));
        world.set(Pos::new(1, 0, 0), StateId(300));
        assert!(query(&rules, &world, &outputs, pos, Dir::North));
        world.set(Pos::new(1, 0, 0), StateId::AIR);
        assert!(!query(&rules, &world, &outputs, pos, Dir::North));
        world.set(pos.offset(Dir::Down), StateId(321));
        assert!(query(&rules, &world, &outputs, pos, Dir::North));
        world.set(pos.offset(Dir::Down), StateId(320));
        assert!(!query(&rules, &world, &outputs, pos, Dir::North));
    }

    #[test]
    fn growth_clone_restore_and_overlapping_rule_ids_never_reuse_other_plans() {
        let rules = rules();
        let pos = Pos::new(0, 0, 0);
        let source = pos.offset(Dir::East);
        let outputs = ComparatorOutputs::new();
        let mut sim = Simulation::new(Bounds::new(Pos::new(-5, -5, -5), Pos::new(5, 5, 5)));
        sim.registry_and_world_mut().1.set(source, StateId(321));
        let checkpoint = sim.checkpoint();
        assert!(query(&rules, sim.world(), &outputs, pos, Dir::North));
        sim.registry_and_world_mut().1.set(source, StateId::AIR);
        assert!(!query(&rules, sim.world(), &outputs, pos, Dir::North));
        sim.restore(&checkpoint);
        assert!(query(&rules, sim.world(), &outputs, pos, Dir::North));
        let mut clone = sim.world().clone();
        assert_eq!(clone.piston_plan_cache().test_builds(), 0);
        assert!(clone.grow_to_include(Pos::new(30, 0, 0)));
        assert!(query(&rules, &clone, &outputs, pos, Dir::North));
        let mut other_rules = rules.clone();
        other_rules.analog_emission.insert(StateId(321), 0);
        assert!(!query(&other_rules, &clone, &outputs, pos, Dir::North));
        assert!(query(&rules, &clone, &outputs, pos, Dir::North));
        fn send_sync<T: Send + Sync>() {}
        send_sync::<World>();
        send_sync::<VanillaRules>();
    }

    #[test]
    fn signed_coordinate_edges_fall_back_without_eager_discovery_overflow() {
        let rules = rules();
        let outputs = ComparatorOutputs::new();
        for x in [i32::MIN, i32::MAX] {
            let pos = Pos::new(x, 0, 0);
            let mut world = World::new(Bounds::new(Pos::new(x.saturating_sub(5), -5, -5),
                Pos::new(x.saturating_add(5), 5, 5)));
            world.set(pos.offset(Dir::Down), StateId(321));
            assert!(rules.reference_piston_power(&world, &outputs, pos, Dir::North));
            assert_eq!(rules.planned_piston_power_mode(&world, &outputs, pos, Dir::North, Mode::Shadow), None);
        }
    }

    #[test]
    fn randomized_piston_inputs_match_the_uncached_boolean_queries() {
        let rules = rules();
        let mut world = world();
        let mut outputs = ComparatorOutputs::new();
        let states = [0, 1, 2, 8, 16, 17, 256, 299, 300, 310, 311, 312, 313, 314, 315, 316, 320, 321, 322, 323];
        let mut seed = 0x7531_ace1u32;
        let mut next = || { seed ^= seed << 13; seed ^= seed >> 17; seed ^= seed << 5; seed };
        for _ in 0..2000 {
            let pos = Pos::new((next() % 9) as i32 - 4, (next() % 9) as i32 - 4, (next() % 9) as i32 - 4);
            world.set(pos, StateId(states[next() as usize % states.len()]));
            if next() & 1 == 0 { outputs.insert(pos, next() as u8); } else { outputs.remove(&pos); }
            for facing in crate::pos::ALL_DIRS {
                query(&rules, &world, &outputs, Pos::new(-1, -1, -1), facing);
                query(&rules, &world, &outputs, Pos::new(1, 1, 1), facing);
            }
        }
    }
}

fn wire_shape_index(power: u8, sides: [crate::wire::WireSide; 4]) -> usize {
    sides.into_iter().fold(power as usize, |index, side| {
        index * 3 + match side {
            crate::wire::WireSide::None => 0,
            crate::wire::WireSide::Side => 1,
            crate::wire::WireSide::Up => 2,
        }
    })
}

#[cfg(all(test, feature = "experiment-wire-plan"))]
mod wire_plan_tests {
    use super::*;
    use crate::behaviour::ComparatorOutputs;
    use crate::pos::Bounds;
    use crate::wire::WireSide;
    use crate::wire_plan::Mode;

    fn rules() -> VanillaRules {
        let mut rules = VanillaRules::default();
        for power in 0..=255u8 {
            rules.wires.insert(StateId(u16::from(power) + 1), (power, [WireSide::Side; 4]));
        }
        // Same power and every possible shape: these transitions have no effect
        // on the muted-input plan, despite changing the actual StateId.
        rules.wires.insert(StateId(299), (7, [WireSide::None; 4]));
        rules.conductors.insert(StateId(300));
        for (id, value) in [(301, 1), (302, 15), (303, 255)] {
            rules.powered.insert(StateId(id));
            rules.analog_emission.insert(StateId(id), value);
        }
        for (i, dir) in crate::pos::ALL_DIRS.into_iter().enumerate() {
            let state = StateId(310 + i as u16);
            rules.powered.insert(state);
            rules.comparators.insert(state);
            rules.emit_only.insert(state, dir);
            rules.strong_into.insert(state, dir);
        }
        rules
    }

    fn query(rules: &VanillaRules, world: &World, outputs: &ComparatorOutputs, pos: Pos) -> u8 {
        rules.planned_wire_target(world, outputs, pos, Mode::Shadow).unwrap()
    }

    #[test]
    fn comparator_maps_are_live_without_world_writes_and_activation_rebuilds() {
        let rules = rules();
        let pos = Pos::new(-2, 0, -2);
        let source = pos.offset(Dir::East);
        let mut world = World::new(Bounds::new(Pos::new(-5, -3, -5), Pos::new(3, 3, 3)));
        let mut outputs = ComparatorOutputs::new();
        world.set(source, StateId(316)); // Unpowered/off state has no emission metadata.
        outputs.insert(source, 9);
        assert_eq!(query(&rules, &world, &outputs, pos), 0);
        world.set(source, StateId(314)); // Powered, emits west toward the wire.
        for value in [0, 1, 15, 16, 127, 255, 0] {
            *outputs.entry(source).or_insert(0) = value;
            assert_eq!(query(&rules, &world, &outputs, pos), value);
        }
        outputs.insert(source, 11);
        assert_eq!(query(&rules, &world, &outputs, pos), 11);
        outputs.remove(&source);
        assert_eq!(query(&rules, &world, &outputs, pos), 0);
        outputs = [(source, 13)].into_iter().collect();
        assert_eq!(query(&rules, &world, &outputs, pos), 13);
        world.set(source, StateId(315)); // Same output map, wrong emission direction.
        assert_eq!(query(&rules, &world, &outputs, pos), 0);
    }

    #[test]
    fn ordered_fifteen_short_circuit_is_not_an_unrestricted_maximum() {
        let rules = rules();
        let pos = Pos::new(0, 0, 0);
        let mut world = World::new(Bounds::new(Pos::new(-3, -3, -3), Pos::new(3, 3, 3)));
        let outputs = ComparatorOutputs::new();
        world.set(pos.offset(Dir::Down), StateId(302));
        world.set(pos.offset(Dir::Up), StateId(303));
        assert_eq!(query(&rules, &world, &outputs, pos), 15);
        world.set(pos.offset(Dir::Down), StateId(301));
        assert_eq!(query(&rules, &world, &outputs, pos), 255);
    }

    #[test]
    fn eager_plan_discovery_falls_back_before_signed_coordinate_overflow() {
        let rules = rules();
        let outputs = ComparatorOutputs::new();
        for x in [i32::MIN, i32::MAX] {
            let pos = Pos::new(x, 0, 0);
            let bounds = Bounds::new(
                Pos::new(x.saturating_sub(3), -3, -3),
                Pos::new(x.saturating_add(3), 3, 3));
            let mut world = World::new(bounds);
            world.set(pos.offset(Dir::Down), StateId(302));
            assert_eq!(rules.reference_wire_target(&world, &outputs, pos), 15);
            assert_eq!(rules.planned_wire_target(&world, &outputs, pos, Mode::Shadow), None);
            let mut sim = crate::Simulation::new(bounds);
            sim.registry_and_world_mut().1.set(pos, StateId(16));
            sim.registry_and_world_mut().1.set(pos.offset(Dir::Down), StateId(302));
            sim.behaviours_mut().register(StateId(16), Box::new(crate::wire::Wire {
                power_level: 15, rules: Arc::new(rules.clone()),
            }));
            sim.record_updates(true);
            let before = sim.world().clone();
            let source = Pos::new(if x == i32::MIN { x + 1 } else { x - 1 }, 0, 0);
            sim.notify_neighbors(source);
            assert_eq!(sim.world(), &before);
            assert_eq!(sim.recorded_updates().len(), 6);
        }
    }

    #[test]
    fn writes_inside_a_tick_change_wire_values_conduction_and_diagonal_paths() {
        let rules = rules();
        let pos = Pos::new(-1, 0, -1);
        let east = pos.offset(Dir::East);
        let mut world = World::new(Bounds::new(Pos::new(-5, -4, -5), Pos::new(5, 4, 5)));
        let mut outputs = ComparatorOutputs::new();
        for power in [0u8, 1, 7, 15, 16, 255, 0] {
            world.set(east, StateId(u16::from(power) + 1));
            assert_eq!(query(&rules, &world, &outputs, pos), power.saturating_sub(1));
        }
        world.set(east, StateId(8));
        assert_eq!(query(&rules, &world, &outputs, pos), 6);
        world.set(east, StateId(299));
        assert_eq!(query(&rules, &world, &outputs, pos), 6);
        world.set(east, StateId(300));
        world.set(east.offset(Dir::Up), StateId(16));
        assert_eq!(query(&rules, &world, &outputs, pos), 14);
        world.set(pos.offset(Dir::Up), StateId(300));
        assert_eq!(query(&rules, &world, &outputs, pos), 0);
        let source = east.offset(Dir::East);
        world.set(source, StateId(314));
        outputs.insert(source, 12);
        assert_eq!(query(&rules, &world, &outputs, pos), 12);
        world.set(east, StateId::AIR);
        assert_eq!(query(&rules, &world, &outputs, pos), 0);
    }

    #[test]
    fn world_rules_clone_growth_and_checkpoint_restore_cannot_reuse_other_answers() {
        let rules = rules();
        let bounds = Bounds::new(Pos::new(-3, -3, -3), Pos::new(3, 3, 3));
        let pos = Pos::new(0, 0, 0);
        let source = pos.offset(Dir::East);
        let mut sim = crate::Simulation::new(bounds);
        let outputs = ComparatorOutputs::new();
        sim.registry_and_world_mut().1.set(source, StateId(8));
        let checkpoint = sim.checkpoint();
        assert_eq!(query(&rules, sim.world(), &outputs, pos), 6);
        sim.registry_and_world_mut().1.set(source, StateId(16));
        assert_eq!(query(&rules, sim.world(), &outputs, pos), 14);
        sim.restore(&checkpoint);
        assert_eq!(query(&rules, sim.world(), &outputs, pos), 6);
        let mut clone = sim.world().clone();
        clone.set(source, StateId(2));
        assert_eq!(query(&rules, &clone, &outputs, pos), 0);
        assert_eq!(query(&rules, sim.world(), &outputs, pos), 6);
        assert!(clone.grow_to_include(Pos::new(20, 0, 0)));
        clone.set(source, StateId(256));
        assert_eq!(query(&rules, &clone, &outputs, pos), 254);
        let mut other_rules = rules.clone();
        other_rules.wires.insert(StateId(256), (3, [WireSide::Up; 4]));
        assert_eq!(query(&other_rules, &clone, &outputs, pos), 2);
        assert_eq!(query(&rules, &clone, &outputs, pos), 254);
        fn send_sync<T: Send + Sync>() {}
        send_sync::<VanillaRules>();
        send_sync::<World>();
    }

    #[test]
    fn randomized_neighbourhood_mutations_match_uncached_queries() {
        let rules = rules();
        let mut world = World::new(Bounds::new(Pos::new(-5, -5, -5), Pos::new(5, 5, 5)));
        let mut outputs = ComparatorOutputs::new();
        let choices = [0, 1, 2, 8, 16, 17, 128, 256, 299, 300, 301, 302, 303, 310, 311, 312, 313, 314, 315, 316];
        let mut seed = 0x1234_5678u32;
        let mut next = || { seed ^= seed << 13; seed ^= seed >> 17; seed ^= seed << 5; seed };
        for _ in 0..3000 {
            let p = Pos::new((next() % 7) as i32 - 3, (next() % 7) as i32 - 3, (next() % 7) as i32 - 3);
            world.set(p, StateId(choices[next() as usize % choices.len()]));
            if next() & 1 == 0 { outputs.insert(p, next() as u8); } else { outputs.remove(&p); }
            for pos in [Pos::new(0, 0, 0), Pos::new(-1, -1, -1), Pos::new(1, 1, 1)] {
                query(&rules, &world, &outputs, pos);
            }
        }
    }

    #[cfg(feature = "experiment-world-plan-cache")]
    #[test]
    fn shared_rules_keep_separate_world_plans_warm_and_clones_start_empty() {
        let rules = Arc::new(rules());
        let pos = Pos::new(0, 0, 0);
        let source = pos.offset(Dir::East);
        let bounds = Bounds::new(Pos::new(-3, -3, -3), Pos::new(3, 3, 3));
        let mut first = World::new(bounds);
        let mut second = World::new(bounds);
        first.set(source, StateId(8));
        second.set(source, StateId(16));
        let before = format!("{first:?}");
        let outputs = ComparatorOutputs::new();
        for _ in 0..64 {
            assert_eq!(query(&rules, &first, &outputs, pos), 6);
            assert_eq!(query(&rules, &second, &outputs, pos), 14);
        }
        assert_eq!(first.wire_plan_cache().test_builds(), 1);
        assert_eq!(second.wire_plan_cache().test_builds(), 1);
        assert_eq!(format!("{first:?}"), before);
        let clone = first.clone();
        assert_eq!(clone, first);
        assert_eq!(clone.wire_plan_cache().test_builds(), 0);
        assert_eq!(query(&rules, &clone, &outputs, pos), 6);
        assert_eq!(clone.wire_plan_cache().test_builds(), 1);
        assert_eq!(first.wire_plan_cache().test_builds(), 1);
    }

    #[cfg(feature = "experiment-world-plan-cache")]
    #[test]
    fn changed_rules_clone_cannot_reuse_a_worlds_overlapping_state_ids() {
        let rules = rules();
        let mut changed = rules.clone();
        assert!(!Arc::ptr_eq(rules.plan_identity.token(), changed.plan_identity.token()));
        changed.wires.insert(StateId(8), (4, [WireSide::Side; 4]));
        let pos = Pos::new(0, 0, 0);
        let mut world = World::new(Bounds::new(Pos::new(-3, -3, -3), Pos::new(3, 3, 3)));
        world.set(pos.offset(Dir::East), StateId(8));
        let outputs = ComparatorOutputs::new();
        assert_eq!(query(&rules, &world, &outputs, pos), 6);
        assert_eq!(query(&changed, &world, &outputs, pos), 3);
        assert_eq!(query(&rules, &world, &outputs, pos), 6);
        assert_eq!(world.wire_plan_cache().test_builds(), 3);
    }

    #[cfg(feature = "experiment-world-plan-cache")]
    #[test]
    fn actual_shared_rules_are_safe_and_retain_plans_across_concurrent_worlds() {
        let rules = Arc::new(rules());
        let barrier = Arc::new(std::sync::Barrier::new(2));
        let mut handles = Vec::new();
        for (id, wire_signal) in [(StateId(8), 6u8), (StateId(16), 14u8)] {
            let rules = Arc::clone(&rules);
            let barrier = Arc::clone(&barrier);
            handles.push(std::thread::spawn(move || {
                let pos = Pos::new(0, 0, 0);
                let comparator = pos.offset(Dir::Up);
                let mut world = World::new(Bounds::new(Pos::new(-3, -3, -3), Pos::new(3, 3, 3)));
                world.set(pos.offset(Dir::East), id);
                world.set(comparator, StateId(310));
                let mut outputs = ComparatorOutputs::new();
                for value in [0, 3, 15, 16, 255].into_iter().cycle().take(64) {
                    outputs.insert(comparator, value);
                    barrier.wait();
                    assert_eq!(query(&rules, &world, &outputs, pos),
                        if value == 15 { 15 } else { value.max(wire_signal) });
                }
                assert_eq!(world.wire_plan_cache().test_builds(), 1);
            }));
        }
        for handle in handles { handle.join().unwrap(); }
    }
}

#[cfg(all(test, feature = "experiment-transition-signatures"))]
mod transition_signature_tests {
    use super::*;
    use crate::wire::WireSide;
    use crate::wire_plan::{Mode, Transition};

    fn check(rules: &VanillaRules, from: StateId, to: StateId) {
        assert_eq!(rules.wire_plan_transition_mode(from, to, Mode::Shadow),
            rules.reference_wire_plan_transition(from, to), "{from:?} -> {to:?}");
    }

    fn registered_logic_palette() -> (VanillaRules, usize) {
        let mut registry = StateRegistry::new();
        for descriptor in ["minecraft:stone", "minecraft:glass", "minecraft:redstone_block"] {
            registry.intern(descriptor).unwrap();
        }
        for power in 0..=15 {
            for sides in ["east=none,north=none,south=none,west=none",
                "east=side,north=side,south=side,west=side"] {
                registry.intern(&format!("minecraft:redstone_wire[{sides},power={power}]")).unwrap();
            }
            for block in ["light_weighted_pressure_plate", "heavy_weighted_pressure_plate"] {
                registry.intern(&format!("minecraft:{block}[power={power}]")).unwrap();
            }
        }
        for powered in [false, true] {
            registry.intern(&format!("minecraft:redstone_torch[lit={powered}]")).unwrap();
            registry.intern(&format!("minecraft:stone_pressure_plate[powered={powered}]")).unwrap();
            for facing in ["north", "south", "west", "east"] {
                registry.intern(&format!("minecraft:repeater[delay=1,facing={facing},locked=false,powered={powered}]")).unwrap();
                registry.intern(&format!("minecraft:comparator[facing={facing},mode=compare,powered={powered}]")).unwrap();
                registry.intern(&format!("minecraft:redstone_wall_torch[facing={facing},lit={powered}]")).unwrap();
                for face in ["floor", "wall", "ceiling"] {
                    registry.intern(&format!("minecraft:lever[face={face},facing={facing},powered={powered}]")).unwrap();
                    registry.intern(&format!("minecraft:stone_button[face={face},facing={facing},powered={powered}]")).unwrap();
                }
            }
            for facing in ["down", "up", "north", "south", "west", "east"] {
                registry.intern(&format!("minecraft:observer[facing={facing},powered={powered}]")).unwrap();
            }
        }
        let rules = register_all(&mut registry, &mut BehaviourTable::new());
        (rules, registry.len())
    }

    #[test]
    fn every_pair_in_a_registered_logic_palette_matches_the_original_classifier() {
        let (rules, palette_states) = registered_logic_palette();
        let before = format!("{rules:?}");
        assert!(!rules.transition_signatures.initialized());
        for from in 0..palette_states {
            for to in 0..palette_states {
                check(&rules, StateId(from as u16), StateId(to as u16));
            }
        }
        assert!(rules.transition_signatures.initialized());
        assert_eq!(format!("{rules:?}"), before, "derived metadata is not semantic Debug state");
    }

    /// Manual measurement only. This isolates rule compilation/classification;
    /// it is not a circuit benchmark and excludes World/journal/plan work.
    #[test]
    #[ignore = "manual release-mode timing; run alone on the benchmark host"]
    fn measure_transition_signature_cold_and_warm() {
        use std::hint::black_box;
        use std::time::Instant;
        use cpu_time::ThreadTime;
        assert!(!cfg!(debug_assertions), "this manual measurement requires --release");
        const WARMUPS: usize = 3;
        const SAMPLES: usize = 21;
        const PAIRS: usize = 4096;
        const REPEATS: usize = 256;
        let (template, palette_states) = registered_logic_palette();
        let mut random = 0x1234_5678u64;
        let pairs = (0..PAIRS).map(|_| {
            random = random.wrapping_mul(6364136223846793005).wrapping_add(1);
            let from = StateId(((random >> 32) as usize % palette_states) as u16);
            random = random.wrapping_mul(6364136223846793005).wrapping_add(1);
            let to = StateId(((random >> 32) as usize % palette_states) as u16);
            (from, to)
        }).collect::<Vec<_>>();
        let measure = |operation: &mut dyn FnMut()| {
            let elapsed = Instant::now();
            let cpu = ThreadTime::now();
            operation();
            let cpu_ns = cpu.elapsed().as_nanos() as u64;
            let elapsed_ns = elapsed.elapsed().as_nanos() as u64;
            (cpu_ns, elapsed_ns)
        };
        for sample in 0..WARMUPS + SAMPLES {
            // Clone and allocation of result rows are outside every timer.
            // The wrapper's Clone starts cold even if its source was warmed.
            let rules = template.clone();
            assert!(!rules.transition_signatures.initialized());
            let mut rows = Vec::with_capacity(3);
            let (from, to) = pairs[0];
            let (cpu_ns, elapsed_ns) = measure(&mut || {
                black_box(black_box(&rules).wire_plan_transition_mode(
                    black_box(from), black_box(to), Mode::On));
            });
            rows.push(("first_signature_classification", 1, cpu_ns, elapsed_ns));
            assert!(rules.transition_signatures.initialized());

            // Alternate the warmed/reference order to avoid always measuring
            // one after the other. Both use the same deterministic pair stream
            // and include identical loop/black_box overhead.
            for reference in if sample % 2 == 0 { [false, true] } else { [true, false] } {
                let (cpu_ns, elapsed_ns) = if reference {
                    measure(&mut || {
                        for _ in 0..REPEATS {
                            for &(from, to) in &pairs {
                                black_box(black_box(&rules).reference_wire_plan_transition(
                                    black_box(from), black_box(to)));
                            }
                        }
                    })
                } else {
                    measure(&mut || {
                        for _ in 0..REPEATS {
                            for &(from, to) in &pairs {
                                black_box(black_box(&rules).wire_plan_transition_mode(
                                    black_box(from), black_box(to), Mode::On));
                            }
                        }
                    })
                };
                rows.push((if reference { "reference_classification" } else { "warmed_signature_classification" },
                    PAIRS * REPEATS, cpu_ns, elapsed_ns));
            }
            // Table/rule destruction is outside timers, as is JSON formatting.
            drop(rules);
            if sample < WARMUPS { continue; }
            for (case, iterations, cpu_ns, elapsed_ns) in rows {
                println!("{}", serde_json::json!({
                    "benchmark": "transition_signature_microbenchmark",
                    "scope": "registered mixed logic palette; classifier only; includes loop and black_box overhead; excludes environment mode lookup, world and journal work",
                    "case": case,
                    "sample": sample - WARMUPS,
                    "samples": SAMPLES,
                    "warmups": WARMUPS,
                    "palette_states": palette_states,
                    "table_states": 65536,
                    "table_bytes": 524288,
                    "iterations": iterations,
                    "samples_cpu_ns": cpu_ns,
                    "samples_ns": elapsed_ns
                }));
            }
        }
    }

    #[test]
    fn full_u8_values_sparse_ids_and_absent_zero_metadata_remain_distinct() {
        let mut rules = VanillaRules::default();
        for power in 0..=255u8 {
            rules.wires.insert(StateId(u16::from(power) + 1), (power, [WireSide::Side; 4]));
            // Intentionally leave powered=false: the reference still compares
            // metadata on these unusual custom states, including Some(0).
            rules.analog_emission.insert(StateId(u16::from(power) + 257), power);
        }
        let high = StateId(u16::MAX);
        rules.powered.insert(high);
        rules.analog_emission.insert(high, 255);
        rules.emit_only.insert(high, Dir::Down);
        rules.emit_except.insert(high, Dir::Up);
        rules.strong_into.insert(high, Dir::East);
        rules.conductors.insert(high);
        rules.comparators.insert(high);
        rules.wires.insert(high, (255, [WireSide::Up; 4]));
        for from in 0..=512u16 {
            for to in 0..=512u16 { check(&rules, StateId(from), StateId(to)); }
            check(&rules, StateId(from), high);
            check(&rules, high, StateId(from));
        }
        // Every unassigned ID, including the highest sparse gap, has the
        // reference's absent metadata; table lookup cannot alias a populated ID.
        for id in 513..u16::MAX { check(&rules, StateId(id), StateId::AIR); }
        assert_eq!(rules.wire_plan_transition_mode(StateId(1), StateId(256), Mode::On), Transition::WireValue);
        assert_eq!(rules.wire_plan_transition_mode(StateId::AIR, StateId(1), Mode::On), Transition::Structural);
        assert_eq!(rules.wire_plan_transition_mode(StateId::AIR, StateId(257), Mode::On), Transition::Structural);
    }

    #[test]
    fn all_direction_options_and_stored_wire_shape_omission_match_exactly() {
        let mut rules = VanillaRules::default();
        for (index, dir) in crate::pos::ALL_DIRS.into_iter().enumerate() {
            rules.emit_only.insert(StateId(100 + index as u16), dir);
            rules.emit_except.insert(StateId(200 + index as u16), dir);
            rules.strong_into.insert(StateId(300 + index as u16), dir);
        }
        rules.wires.insert(StateId(400), (0, [WireSide::None; 4]));
        rules.wires.insert(StateId(401), (0, [WireSide::Up; 4]));
        let states = std::iter::once(StateId::AIR)
            .chain((100..106).map(StateId)).chain((200..206).map(StateId))
            .chain((300..306).map(StateId)).chain([StateId(400), StateId(401)])
            .collect::<Vec<_>>();
        for &from in &states { for &to in &states { check(&rules, from, to); } }
        assert_eq!(rules.wire_plan_transition_mode(StateId(400), StateId(401), Mode::On), Transition::Irrelevant);
        for id in [100, 200, 300] {
            assert_eq!(rules.wire_plan_transition_mode(StateId::AIR, StateId(id), Mode::On), Transition::Structural,
                "Some(Down) must not alias None");
        }
    }

    #[test]
    fn warmed_rules_clone_rebuilds_after_private_custom_rule_edits_and_off_stays_cold() {
        let mut rules = VanillaRules::default();
        rules.wires.insert(StateId(1), (0, [WireSide::Side; 4]));
        rules.wires.insert(StateId(2), (1, [WireSide::Side; 4]));
        assert_eq!(rules.wire_plan_transition_mode(StateId(1), StateId(2), Mode::Off), Transition::WireValue);
        assert!(!rules.transition_signatures.initialized(), "off mode must not allocate the table");
        check(&rules, StateId(1), StateId(2));
        let mut changed = rules.clone();
        assert!(!changed.transition_signatures.initialized());
        // No public API mutates these private rule fields after registration.
        // Internal custom-rule construction may edit a clone before sharing it;
        // a warmed source's table must not survive into that new identity.
        changed.powered.insert(StateId(1));
        changed.analog_emission.insert(StateId(1), 0);
        changed.emit_only.insert(StateId(1), Dir::Down);
        changed.emit_except.insert(StateId(1), Dir::Up);
        changed.strong_into.insert(StateId(1), Dir::East);
        changed.conductors.insert(StateId(1));
        changed.comparators.insert(StateId(1));
        changed.wires.insert(StateId(1), (255, [WireSide::Up; 4]));
        check(&changed, StateId(1), StateId(2));
        assert_eq!(changed.wire_plan_transition_mode(StateId(1), StateId(2), Mode::On), Transition::Structural);
        assert_eq!(rules.wire_plan_transition_mode(StateId(1), StateId(2), Mode::On), Transition::WireValue);
        let mut value_only = rules.clone();
        value_only.wires.insert(StateId(1), (1, [WireSide::None; 4]));
        assert_eq!(value_only.wire_plan_transition_mode(StateId(1), StateId(2), Mode::Shadow), Transition::Irrelevant);
        fn send_sync<T: Send + Sync>() {}
        send_sync::<VanillaRules>();
    }
}

#[cfg(feature = "experiment-wire-plan")]
impl VanillaRules {
    fn wire_plan_transition(&self, from: StateId, to: StateId) -> crate::wire_plan::Transition {
        #[cfg(feature = "experiment-transition-signatures")]
        { self.wire_plan_transition_mode(from, to, crate::wire_plan::transition_mode()) }
        #[cfg(not(feature = "experiment-transition-signatures"))]
        { self.reference_wire_plan_transition(from, to) }
    }

    #[cfg(feature = "experiment-transition-signatures")]
    fn wire_plan_transition_mode(&self, from: StateId, to: StateId,
        mode: crate::wire_plan::Mode) -> crate::wire_plan::Transition {
        use crate::wire_plan::Mode;
        if mode == Mode::Off { return self.reference_wire_plan_transition(from, to); }
        let result = self.transition_signatures.classify(from, to,
            |state| self.wire_plan_signature(state));
        if mode == Mode::Shadow {
            assert_eq!(result, self.reference_wire_plan_transition(from, to),
                "wire transition signature diverged for {from:?} -> {to:?}");
        }
        result
    }

    #[cfg(feature = "experiment-transition-signatures")]
    fn wire_plan_signature(&self, state: StateId) -> u64 {
        // Options have distinct absent encodings: Some(0) is not None, and
        // Dir::Down (zero in the enum) is not an unrestricted direction.
        // Keep all properties compared by the original classifier, including
        // metadata on currently unpowered states and arbitrary u8 emissions.
        let direction = |value: Option<&Dir>| value.map_or(0, |dir| *dir as u64 + 1);
        let analog = self.analog_emission.get(&state).map_or(0, |value| 256 + u64::from(*value));
        let wire = self.wires.get(&state);
        u64::from(self.powered.contains(&state))
            | (analog << 1)
            | (direction(self.emit_only.get(&state)) << 10)
            | (direction(self.emit_except.get(&state)) << 13)
            | (direction(self.strong_into.get(&state)) << 16)
            | (u64::from(self.conductors.contains(&state)) << 19)
            | (u64::from(self.comparators.contains(&state)) << 20)
            | (u64::from(wire.is_some()) << 21)
            | (wire.map_or(0, |(power, _)| u64::from(*power)) << 32)
    }

    fn reference_wire_plan_transition(&self, from: StateId, to: StateId) -> crate::wire_plan::Transition {
        use crate::wire_plan::Transition;
        let same = self.powered.contains(&from) == self.powered.contains(&to)
            && self.analog_emission.get(&from) == self.analog_emission.get(&to)
            && self.emit_only.get(&from) == self.emit_only.get(&to)
            && self.emit_except.get(&from) == self.emit_except.get(&to)
            && self.strong_into.get(&from) == self.strong_into.get(&to)
            && self.conductors.contains(&from) == self.conductors.contains(&to)
            && self.comparators.contains(&from) == self.comparators.contains(&to)
            && self.wires.contains_key(&from) == self.wires.contains_key(&to);
        if !same { return Transition::Structural; }
        if self.wires.get(&from).map(|(power, _)| power)
            != self.wires.get(&to).map(|(power, _)| power) {
            Transition::WireValue
        } else {
            Transition::Irrelevant
        }
    }

    fn plan_emission(
        &self,
        plan: &mut crate::wire_plan::InputPlan,
        group: usize,
        pos: Pos,
        state: StateId,
        toward: Dir,
    ) {
        if !self.powered.contains(&state)
            || self.emit_only.get(&state).is_some_and(|only| *only != toward)
            || self.emit_except.get(&state).is_some_and(|except| *except == toward) {
            return;
        }
        if self.comparators.contains(&state) {
            plan.add_comparator(group, pos);
        } else {
            let emission = self.analog_emission.get(&state).copied().unwrap_or(15);
            plan.groups[group].fixed = plan.groups[group].fixed.max(emission);
        }
    }

    fn build_wire_plan(&self, world: &World, pos: Pos) -> crate::wire_plan::InputPlan {
        let mut plan = crate::wire_plan::InputPlan::default();
        for (group, dir) in crate::pos::ALL_DIRS.into_iter().enumerate() {
            let neighbour = pos.offset(dir);
            let state = world.get(neighbour);
            self.plan_emission(&mut plan, group, neighbour, state, dir.opposite());
            if self.conductors.contains(&state) {
                for inner in crate::pos::ALL_DIRS {
                    let source = neighbour.offset(inner);
                    let state = world.get(source);
                    if self.strong_into.get(&state) == Some(&inner.opposite()) {
                        self.plan_emission(&mut plan, group, source, state, inner.opposite());
                    }
                }
            }
        }
        let covered = self.conductors.contains(&world.get(pos.offset(Dir::Up)));
        for dir in crate::wire::WIRE_SIDES {
            let side = pos.offset(dir);
            if self.wires.contains_key(&world.get(side)) {
                plan.wire_inputs.push(side);
            }
            let diagonal = if self.conductors.contains(&world.get(side)) {
                if covered { continue; }
                side.offset(Dir::Up)
            } else {
                side.offset(Dir::Down)
            };
            if self.wires.contains_key(&world.get(diagonal)) {
                plan.wire_inputs.push(diagonal);
            }
        }
        plan
    }

    fn reference_wire_target(&self, world: &World, outputs: &crate::behaviour::ComparatorOutputs, pos: Pos) -> u8 {
        let mut block = 0u8;
        for dir in crate::pos::ALL_DIRS {
            block = block.max(self.signal_no_wire(world, outputs, pos.offset(dir), dir.opposite()));
            if block == 15 { return 15; }
        }
        block.max(crate::wire::incoming(self, world, pos))
    }

    fn planned_wire_target(
        &self,
        world: &World,
        outputs: &crate::behaviour::ComparatorOutputs,
        pos: Pos,
        mode: crate::wire_plan::Mode,
    ) -> Option<u8> {
        use crate::wire_plan::Mode;
        if mode == Mode::Off { return None; }
        // The compiled plan discovers all radius-two inputs eagerly, whereas
        // the reference may return on an earlier exact-15 contribution. Do not
        // introduce coordinate overflow on a path the reference never visits.
        if [pos.x, pos.y, pos.z].into_iter().any(|v| {
            !(i32::MIN + 2..=i32::MAX - 2).contains(&v)
        }) {
            return None;
        }
        #[cfg(not(feature = "experiment-world-plan-cache"))]
        let result = self.plan_cache.query(world, outputs, pos,
            |from, to| self.wire_plan_transition(from, to),
            || self.build_wire_plan(world, pos),
            |_, state| self.wires.get(&state).map_or(0, |(power, _)| *power));
        #[cfg(feature = "experiment-world-plan-cache")]
        let result = world.wire_plan_cache().query_for_rules(self.plan_identity.token(), world, outputs, pos,
            |from, to| self.wire_plan_transition(from, to),
            || self.build_wire_plan(world, pos),
            |_, state| self.wires.get(&state).map_or(0, |(power, _)| *power));
        if mode == Mode::Shadow {
            assert_eq!(result, self.reference_wire_target(world, outputs, pos),
                "wire input plan diverged at {pos:?}");
        }
        Some(result)
    }
}

impl VanillaRules {
    #[inline]
    pub(crate) fn has_power_info(&self) -> bool {
        !self.power_info.is_empty()
    }

    #[inline]
    pub(crate) fn info(&self, state: StateId) -> u32 {
        self.power_info.get(state.raw() as usize).copied().unwrap_or(0)
    }

    #[inline]
    pub(crate) fn should_connect_info(&self, info: u32, from: Option<Dir>) -> bool {
        if info & INFO_WIRE != 0 {
            return true;
        }
        if info & INFO_REPEATER != 0 {
            let f = (info >> SHIFT_FACING) & 7;
            return from.is_some_and(|dir| {
                f != 0 && (f == dir_code(dir) || f == dir_code(dir.opposite()))
            });
        }
        if info & INFO_OBSERVER != 0 {
            let f = (info >> SHIFT_FACING) & 7;
            return from.is_some_and(|dir| f == dir_code(dir));
        }
        (info & INFO_SIGNAL_SOURCE != 0) && from.is_some()
    }

    fn build_power_info(&mut self, state_count: usize) {
        let mut table = vec![0u32; state_count];
        for raw in 0..state_count {
            let id = StateId(raw as u16);
            let mut bits = 0u32;
            if self.conductors.contains(&id) {
                bits |= INFO_CONDUCTOR;
            }
            if let Some(&(power, sides)) = self.wires.get(&id) {
                bits |= INFO_WIRE | (u32::from(power & 15) << SHIFT_LEVEL);
                let mut side_mask = 0u32;
                for (idx, side) in sides.into_iter().enumerate() {
                    if side.connected() {
                        side_mask |= 1u32 << idx;
                    }
                }
                if side_mask != 0 {
                    bits |= INFO_WIRE_CONNECTED | (side_mask << SHIFT_WIRE_SIDES);
                }
            }
            if self.powered.contains(&id) {
                bits |= INFO_POWERED;
                if self.comparators.contains(&id) {
                    bits |= INFO_COMPARATOR;
                } else {
                    let level = self.analog_emission.get(&id).copied().unwrap_or(15);
                    bits |= u32::from(level & 15) << SHIFT_LEVEL;
                }
            }
            if self.redstone_blocks.contains(&id) {
                bits |= INFO_REDSTONE_BLOCK;
            }
            if self.signal_sources.contains(&id) {
                bits |= INFO_SIGNAL_SOURCE;
            }
            if self.sturdy_up.contains(&id) {
                bits |= INFO_STURDY_UP;
            }
            if self.full_cubes.contains(&id) {
                bits |= INFO_FULL_CUBE;
            }
            if let Some(&dir) = self.strong_into.get(&id) {
                bits |= dir_code(dir) << SHIFT_STRONG_INTO;
            }
            if let Some(&dir) = self.emit_only.get(&id) {
                bits |= dir_code(dir) << SHIFT_EMIT_ONLY;
            }
            if let Some(&dir) = self.emit_except.get(&id) {
                bits |= dir_code(dir) << SHIFT_EMIT_EXCEPT;
            }
            if self.repeaters.contains(&id) {
                bits |= INFO_REPEATER;
            }
            if let Some(&dir) = self.diodes.get(&id) {
                bits |= INFO_DIODE | (dir_code(dir) << SHIFT_FACING);
            } else if let Some(&dir) = self.observer_facing.get(&id) {
                bits |= INFO_OBSERVER | (dir_code(dir) << SHIFT_FACING);
            }
            table[raw] = bits;
        }
        self.power_info = table;
    }

    #[inline]
    fn emitted_info(
        &self,
        world: &World,
        outs: &crate::behaviour::ComparatorOutputs,
        pos: Pos,
        info: u32,
        toward: Dir,
        with_wires: bool,
    ) -> u8 {
        if info & INFO_POWERED != 0 {
            let tc = dir_code(toward);
            let only = (info >> SHIFT_EMIT_ONLY) & 7;
            let except = (info >> SHIFT_EMIT_EXCEPT) & 7;
            if (only == 0 || only == tc) && (except == 0 || except != tc) {
                return if info & INFO_COMPARATOR != 0 {
                    outs.get(&pos).copied().unwrap_or(0)
                } else {
                    ((info >> SHIFT_LEVEL) & 15) as u8
                };
            }
        }
        if !with_wires || (info & INFO_WIRE == 0) {
            return 0;
        }
        let power = ((info >> SHIFT_LEVEL) & 15) as u8;
        if power > 0 {
            match toward {
                Dir::Down => return power,
                Dir::Up => return 0,
                side => {
                    if crate::wire::connects_toward_fast(
                        self,
                        world,
                        pos,
                        info & INFO_WIRE_CONNECTED != 0,
                        side,
                    ) {
                        return power;
                    }
                }
            }
        }
        0
    }

    /// What the block at `pos` emits toward `toward` on its own — vanilla's
    /// `BlockState.getSignal`, plus dust's own emission rules.
    ///
    /// `with_wires` is `shouldSignal`: the dust evaluator turns wire
    /// contributions off while computing a wire's own target, which is what
    /// stops a wire feeding on the floor block it powers.
    fn emitted(
        &self,
        world: &World,
        outs: &crate::behaviour::ComparatorOutputs,
        pos: Pos,
        toward: Dir,
        with_wires: bool,
    ) -> u8 {
        self.emitted_state(world, outs, pos, world.get(pos), toward, with_wires)
    }

    #[inline]
    fn emitted_state(
        &self,
        world: &World,
        outs: &crate::behaviour::ComparatorOutputs,
        pos: Pos,
        state: StateId,
        toward: Dir,
        with_wires: bool,
    ) -> u8 {
        if state == StateId::AIR {
            return 0;
        }
        if !self.power_info.is_empty() {
            return self.emitted_info(world, outs, pos, self.info(state), toward, with_wires);
        }
        if self.powered.contains(&state)
            && self
                .emit_only
                .get(&state)
                .is_none_or(|only| *only == toward)
            && self
                .emit_except
                .get(&state)
                .is_none_or(|except| *except != toward)
        {
            // A comparator emits its **stored block-entity strength**, not a
            // flat 15 — and a freshly placed one holds 0 even while its block
            // state says `powered=true`.
            return if self.comparators.contains(&state) {
                outs.get(&pos).copied().unwrap_or(0)
            } else if let Some(&level) = self.analog_emission.get(&state) {
                level
            } else {
                15
            };
        }
        if !with_wires {
            return 0;
        }
        // Dust powers the block beneath it and the sides it connects to,
        // never the block above.
        if let Some((power, stored)) = self.wires.get(&state) {
            if *power > 0 {
                match toward {
                    Dir::Down => return *power,
                    Dir::Up => return 0,
                    side => {
                        if crate::wire::connects_toward(self, world, pos, *stored, side) {
                            return *power;
                        }
                    }
                }
            }
        }
        0
    }

    /// `Level.getDirectSignalTo`: the strongest *strong* signal into `pos`.
    ///
    /// Dust is the subtle one. `RedStoneWireBlock.getDirectSignal` delegates
    /// straight to `getSignal`, so dust strongly powers **everything it powers
    /// weakly** — the block below it *and* every side it connects into. A
    /// community door hangs on exactly that: dust running beside a solid block
    /// makes that block a source for anything touching it.
    fn direct_signal_to(
        &self,
        world: &World,
        outs: &crate::behaviour::ComparatorOutputs,
        pos: Pos,
        with_wires: bool,
    ) -> u8 {
        let mut best = 0u8;
        if !self.power_info.is_empty() {
            for (dir, state) in crate::pos::ALL_DIRS.into_iter().zip(world.neighbours(pos)) {
                if state == StateId::AIR {
                    continue;
                }
                let info = self.info(state);
                let toward = dir.opposite();
                if (with_wires && (info & INFO_WIRE != 0))
                    || (((info >> SHIFT_STRONG_INTO) & 7) == dir_code(toward))
                {
                    let strong =
                        self.emitted_info(world, outs, pos.offset(dir), info, toward, with_wires);
                    best = best.max(strong);
                    if best == 15 {
                        break;
                    }
                }
            }
            return best;
        }
        for (dir, state) in crate::pos::ALL_DIRS.into_iter().zip(world.neighbours(pos)) {
            if state == StateId::AIR {
                continue;
            }
            let toward = dir.opposite();
            if (with_wires && self.wires.contains_key(&state))
                || self.strong_into.get(&state) == Some(&toward)
            {
                let neighbour = pos.offset(dir);
                let strong = self.emitted_state(world, outs, neighbour, state, toward, with_wires);
                best = best.max(strong);
                if best == 15 {
                    break;
                }
            }
        }
        best
    }

    /// `signal_strength` with `shouldSignal` off — every wire contribution
    /// muted, including dust strongly powering the conductor it sits on. This
    /// is what the dust evaluator's `getBlockSignal` reads.
    #[inline]
    fn signal_no_wire(
        &self,
        world: &World,
        outs: &crate::behaviour::ComparatorOutputs,
        pos: Pos,
        toward: Dir,
    ) -> u8 {
        let state = world.get(pos);
        if state == StateId::AIR {
            return 0;
        }
        if !self.power_info.is_empty() {
            let info = self.info(state);
            let mut strength = self.emitted_info(world, outs, pos, info, toward, false);
            if strength < 15 && (info & INFO_CONDUCTOR != 0) {
                strength = strength.max(self.direct_signal_to(world, outs, pos, false));
            }
            return strength;
        }
        let mut strength = self.emitted_state(world, outs, pos, state, toward, false);
        if strength < 15 && self.conductors.contains(&state) {
            strength = strength.max(self.direct_signal_to(world, outs, pos, false));
        }
        strength
    }

    fn block_signal_cursor(&self, world: &World, outs: &crate::behaviour::ComparatorOutputs, pos: Pos) -> Option<u8> {
        let reader = world.local_reader(pos)?;
        let mut best = 0u8;
        if !self.power_info.is_empty() {
            let states = reader.states;
            let base = reader.base;
            let row = reader.row;
            let layer = reader.layer;
            let steps: [(Dir, isize, u32); 6] = [
                (Dir::Down, -layer, 2),
                (Dir::Up, layer, 1),
                (Dir::North, -row, 4),
                (Dir::South, row, 3),
                (Dir::West, -1, 6),
                (Dir::East, 1, 5),
            ];
            for (dir, step, toward_code) in steps {
                let n_idx = base.wrapping_add_signed(step);
                let state = states[n_idx];
                if state == StateId::AIR {
                    continue;
                }
                let info = self.info(state);
                if info & (INFO_POWERED | INFO_CONDUCTOR) == 0 {
                    continue;
                }
                let mut signal = if info & INFO_POWERED != 0 {
                    let only = (info >> SHIFT_EMIT_ONLY) & 7;
                    let except = (info >> SHIFT_EMIT_EXCEPT) & 7;
                    if (only == 0 || only == toward_code) && (except == 0 || except != toward_code)
                    {
                        if info & INFO_COMPARATOR != 0 {
                            outs.get(&pos.offset(dir)).copied().unwrap_or(0)
                        } else {
                            ((info >> SHIFT_LEVEL) & 15) as u8
                        }
                    } else {
                        0
                    }
                } else {
                    0
                };
                if signal < 15 && (info & INFO_CONDUCTOR != 0) {
                    for (sdir, sstep, st_code) in steps {
                        let source = states[n_idx.wrapping_add_signed(sstep)];
                        if source == StateId::AIR {
                            continue;
                        }
                        let sinfo = self.info(source);
                        if ((sinfo >> SHIFT_STRONG_INTO) & 7) == st_code
                            && (sinfo & INFO_POWERED != 0)
                        {
                            let only = (sinfo >> SHIFT_EMIT_ONLY) & 7;
                            let except = (sinfo >> SHIFT_EMIT_EXCEPT) & 7;
                            if (only == 0 || only == st_code) && (except == 0 || except != st_code)
                            {
                                let emitted = if sinfo & INFO_COMPARATOR != 0 {
                                    outs.get(&pos.offset(dir).offset(sdir))
                                        .copied()
                                        .unwrap_or(0)
                                } else {
                                    ((sinfo >> SHIFT_LEVEL) & 15) as u8
                                };
                                if emitted > signal {
                                    signal = emitted;
                                    if signal == 15 {
                                        break;
                                    }
                                }
                            }
                        }
                    }
                }
                if signal > best {
                    best = signal;
                    if best == 15 {
                        break;
                    }
                }
            }
            return Some(best);
        }
        for dir in crate::pos::ALL_DIRS {
            let (x, y, z) = dir.delta();
            let state = reader.get([x, y, z]);
            if state == StateId::AIR {
                continue;
            }
            let neighbour = pos.offset(dir);
            let mut signal = self.emitted_state(world, outs, neighbour, state, dir.opposite(), false);
            if signal < 15 && self.conductors.contains(&state) {
                for strong_dir in crate::pos::ALL_DIRS {
                    let (dx, dy, dz) = strong_dir.delta();
                    let source = reader.get([x + dx, y + dy, z + dz]);
                    if source == StateId::AIR {
                        continue;
                    }
                    let toward = strong_dir.opposite();
                    if self.strong_into.get(&source) == Some(&toward) {
                        signal = signal.max(self.emitted_state(world, outs,
                            neighbour.offset(strong_dir), source, toward, false));
                        if signal == 15 {
                            break;
                        }
                    }
                }
            }
            best = best.max(signal);
            if best == 15 { break; }
        }
        Some(best)
    }

    /// Why `pos` does or does not power `toward` — a diagnostic for tracing a
    /// dust level back to its source.
    pub fn explain_power(&self, world: &World, pos: Pos, toward: Dir) -> String {
        let outs = crate::behaviour::ComparatorOutputs::new();
        let state = world.get(pos);
        format!(
            "emitted={} direct_to={} conductor={} => {}",
            self.emitted(world, &outs, pos, toward, true),
            self.direct_signal_to(world, &outs, pos, true),
            self.conductors.contains(&state),
            self.signal_strength(world, &outs, pos, toward)
        )
    }

    /// A power-source tree for `pos` — who powers this cell and why — as JSON.
    ///
    /// Every debugging session over a broken redstone build reconstructs this
    /// by hand, one probe at a time; the engine already knows, so it says.
    /// Each node reports the cell's state, what it carries or emits, and the
    /// inputs that feed it, decomposed the way vanilla computes them:
    ///
    /// - a **wire** splits into per-neighbour `block_signal` (the non-wire
    ///   signal each side pushes in) and `wire`/`wire_up`/`wire_down` steps
    ///   (adjacent and diagonal dust, one level down each);
    /// - a **conductor** lists the `strong` signals into it — what it
    ///   re-emits on every face;
    /// - anything else lists `signal` per side — `Level.getSignal` from each
    ///   neighbour, the read a torch base, repeater rear or comparator side
    ///   actually makes.
    ///
    /// Inputs recurse toward their sources. A cycle (a repeater ring holding
    /// a phantom carry) stops with `"cycle": true`; depth caps with
    /// `"truncated": true` so a long dust run stays readable. `outs` carries
    /// the comparator block-entity strengths ([`crate::Simulation::comparator_outputs`]);
    /// pass an empty map only if the build has no comparators.
    pub fn conduction_trace(
        &self,
        registry: &StateRegistry,
        world: &World,
        outs: &crate::behaviour::ComparatorOutputs,
        pos: Pos,
    ) -> String {
        let mut out = String::new();
        let mut path = Vec::new();
        self.trace_node(registry, world, outs, pos, &mut path, &mut out);
        out
    }

    fn trace_node(
        &self,
        registry: &StateRegistry,
        world: &World,
        outs: &crate::behaviour::ComparatorOutputs,
        pos: Pos,
        path: &mut Vec<Pos>,
        out: &mut String,
    ) {
        use std::fmt::Write as _;
        /// Deep enough for a full 15-cell dust run with sources behind it,
        /// shallow enough that the tree stays a diagnostic and not a dump.
        const MAX_DEPTH: usize = 24;
        let state = world.get(pos);
        let descriptor = registry.descriptor(state).unwrap_or("minecraft:air");
        let _ = write!(
            out,
            "{{\"pos\":[{},{},{}],\"state\":\"{descriptor}\"",
            pos.x, pos.y, pos.z
        );
        if path.contains(&pos) {
            out.push_str(",\"cycle\":true}");
            return;
        }
        if path.len() >= MAX_DEPTH {
            out.push_str(",\"truncated\":true}");
            return;
        }

        struct Input {
            mechanism: &'static str,
            dir: &'static str,
            from: Pos,
            power: u8,
        }
        let wire_power_at = |p: Pos| self.wires.get(&world.get(p)).map(|(power, _)| *power);
        let conductor_at = |p: Pos| self.conductors.contains(&world.get(p));
        let mut inputs: Vec<Input> = Vec::new();
        let kind;
        let power;
        if let Some((wire_power, _)) = self.wires.get(&state).copied() {
            kind = "wire";
            power = wire_power;
            // `getBlockSignal`, decomposed per neighbour: the strongest
            // non-wire signal each side pushes into the dust.
            for dir in crate::pos::ALL_DIRS {
                let n = pos.offset(dir);
                let signal = self.signal_no_wire(world, outs, n, dir.opposite());
                if signal > 0 {
                    inputs.push(Input {
                        mechanism: "block_signal",
                        dir: dir_name(dir),
                        from: n,
                        power: signal,
                    });
                }
            }
            // `getIncomingWireSignal`, decomposed: adjacent dust and the
            // up/down diagonals, each one level down. The up-diagonal is cut
            // by a conductor over this dust, exactly as in vanilla.
            let covered = conductor_at(pos.offset(Dir::Up));
            for dir in [Dir::North, Dir::South, Dir::West, Dir::East] {
                let side = pos.offset(dir);
                if let Some(p) = wire_power_at(side) {
                    if p > 1 {
                        inputs.push(Input {
                            mechanism: "wire",
                            dir: dir_name(dir),
                            from: side,
                            power: p - 1,
                        });
                    }
                }
                if conductor_at(side) {
                    if !covered {
                        if let Some(p) = wire_power_at(side.offset(Dir::Up)) {
                            if p > 1 {
                                inputs.push(Input {
                                    mechanism: "wire_up",
                                    dir: dir_name(dir),
                                    from: side.offset(Dir::Up),
                                    power: p - 1,
                                });
                            }
                        }
                    }
                } else if let Some(p) = wire_power_at(side.offset(Dir::Down)) {
                    if p > 1 {
                        inputs.push(Input {
                            mechanism: "wire_down",
                            dir: dir_name(dir),
                            from: side.offset(Dir::Down),
                            power: p - 1,
                        });
                    }
                }
            }
        } else if self.conductors.contains(&state) {
            kind = "conductor";
            // What the conductor re-emits: the strongest strong signal into it.
            power = self.direct_signal_to(world, outs, pos, true);
            for dir in crate::pos::ALL_DIRS {
                let n = pos.offset(dir);
                let toward = dir.opposite();
                let n_state = world.get(n);
                // Mirrors `direct_signal_to`: dust strongly powers everything
                // it powers weakly, components only out of `strong_into`.
                let strong = if self.wires.contains_key(&n_state)
                    || self.strong_into.get(&n_state) == Some(&toward)
                {
                    self.emitted(world, outs, n, toward, true)
                } else {
                    0
                };
                if strong > 0 {
                    inputs.push(Input {
                        mechanism: "strong",
                        dir: dir_name(dir),
                        from: n,
                        power: strong,
                    });
                }
            }
        } else {
            kind = if self.signal_sources.contains(&state) {
                "source"
            } else {
                "block"
            };
            let mut best = 0u8;
            for dir in crate::pos::ALL_DIRS {
                best = best.max(self.emitted(world, outs, pos, dir, true));
            }
            power = best;
            for dir in crate::pos::ALL_DIRS {
                let n = pos.offset(dir);
                let signal = self.signal_strength(world, outs, n, dir.opposite());
                if signal > 0 {
                    inputs.push(Input {
                        mechanism: "signal",
                        dir: dir_name(dir),
                        from: n,
                        power: signal,
                    });
                }
            }
        }
        let _ = write!(out, ",\"kind\":\"{kind}\",\"power\":{power},\"inputs\":[");
        path.push(pos);
        for (i, input) in inputs.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            let _ = write!(
                out,
                "{{\"mechanism\":\"{}\",\"dir\":\"{}\",\"power\":{},\"source\":",
                input.mechanism, input.dir, input.power
            );
            self.trace_node(registry, world, outs, input.from, path, out);
            out.push('}');
        }
        path.pop();
        out.push_str("]}");
    }
}

/// The lowercase name vanilla uses for a direction, for JSON.
fn dir_name(dir: Dir) -> &'static str {
    match dir {
        Dir::Down => "down",
        Dir::Up => "up",
        Dir::North => "north",
        Dir::South => "south",
        Dir::West => "west",
        Dir::East => "east",
    }
}

impl crate::wire::WireWorld for VanillaRules {
    #[cfg(feature = "experiment-wire-plan")]
    fn planned_target(&self, world: &World, outputs: &crate::behaviour::ComparatorOutputs, pos: Pos) -> Option<u8> {
        self.planned_wire_target(world, outputs, pos, crate::wire_plan::mode())
    }

    fn hash_origin(&self) -> Pos {
        self.hash_origin
    }

    /// `getBlockSignal`: the strongest non-wire signal into the wire.
    ///
    /// Comparator strengths, strongly powered conductors and one-directional
    /// diodes all fall out of the shared power model — the wire path used to
    /// special-case comparators and answer a flat 15 for everything else,
    /// which lit a whole door's dust from a comparator that was emitting 0.
    fn block_signal(&self, ctx: &crate::behaviour::TickCtx<'_>, pos: Pos) -> u8 {
        if let Some(signal) = self.block_signal_cursor(ctx.world, ctx.comparator_out, pos) {
            return signal;
        }
        let mut best = 0u8;
        for dir in crate::pos::ALL_DIRS {
            best = best.max(self.signal_no_wire(
                ctx.world,
                ctx.comparator_out,
                pos.offset(dir),
                dir.opposite(),
            ));
            if best == 15 {
                break;
            }
        }
        best
    }

    fn conductor(&self, world: &World, pos: Pos) -> bool {
        // isRedstoneConductor: the diagonal rules run on conductivity, which
        // is what makes glass a diode — full-cube-ness is not enough.
        self.conductors.contains(&world.get(pos))
    }

    fn wire_power(&self, world: &World, pos: Pos) -> Option<u8> {
        self.wires.get(&world.get(pos)).map(|(power, _)| *power)
    }

    fn wire_with_power(&self, world: &World, pos: Pos, power: u8) -> Option<StateId> {
        if power > 15 { return None; }
        let (_, sides) = self.wires.get(&world.get(pos))?;
        self.wire_with_shape(power, *sides)
    }

    fn wire_shape(&self, world: &World, pos: Pos) -> Option<(u8, [crate::wire::WireSide; 4])> {
        self.wires.get(&world.get(pos)).copied()
    }

    fn wire_with_shape(&self, power: u8, sides: [crate::wire::WireSide; 4]) -> Option<StateId> {
        self.wire_shapes.get(wire_shape_index(power, sides)).copied().flatten()
    }

    fn should_connect_to(&self, world: &World, pos: Pos, from: Option<Dir>) -> bool {
        let state = world.get(pos);
        if !self.power_info.is_empty() {
            return self.should_connect_info(self.info(state), from);
        }
        if self.wires.contains_key(&state) {
            return true;
        }
        if self.repeaters.contains(&state) {
            let facing = self.diodes.get(&state);
            return from
                .is_some_and(|dir| facing.is_some_and(|f| dir == *f || dir == f.opposite()));
        }
        if let Some(facing) = self.observer_facing.get(&state) {
            return from == Some(*facing);
        }
        self.signal_sources.contains(&state) && from.is_some()
    }

    fn sturdy_up(&self, world: &World, pos: Pos) -> bool {
        let state = world.get(pos);
        if !self.power_info.is_empty() {
            return self.info(state) & INFO_STURDY_UP != 0;
        }
        self.sturdy_up.contains(&state)
    }

    fn full_block(&self, world: &World, pos: Pos) -> bool {
        let state = world.get(pos);
        if !self.power_info.is_empty() {
            return self.info(state) & INFO_FULL_CUBE != 0;
        }
        self.full_cubes.contains(&state)
    }

    fn incoming_signal(&self, world: &World, pos: Pos) -> u8 {
        let mut best = 0u8;
        if !self.power_info.is_empty() {
            if let Some(reader) = world.local_reader(pos) {
                let states = reader.states;
                let base = reader.base;
                let row = reader.row;
                let layer = reader.layer;
                let covered =
                    self.info(states[base.wrapping_add_signed(layer)]) & INFO_CONDUCTOR != 0;
                for step in [-row, row, -1, 1] {
                    let side_idx = base.wrapping_add_signed(step);
                    let sstate = states[side_idx];
                    let sinfo = self.info(sstate);
                    if sinfo & INFO_WIRE != 0 {
                        best = best.max(((sinfo >> SHIFT_LEVEL) & 15) as u8);
                    }
                    if sinfo & INFO_CONDUCTOR != 0 {
                        if !covered {
                            let ustate = states[side_idx.wrapping_add_signed(layer)];
                            if ustate != StateId::AIR {
                                let uinfo = self.info(ustate);
                                if uinfo & INFO_WIRE != 0 {
                                    best = best.max(((uinfo >> SHIFT_LEVEL) & 15) as u8);
                                }
                            }
                        }
                    } else {
                        let dstate = states[side_idx.wrapping_add_signed(-layer)];
                        if dstate != StateId::AIR {
                            let dinfo = self.info(dstate);
                            if dinfo & INFO_WIRE != 0 {
                                best = best.max(((dinfo >> SHIFT_LEVEL) & 15) as u8);
                            }
                        }
                    }
                }
                return best.saturating_sub(1);
            }
            let covered = self.info(world.get(pos.offset(Dir::Up))) & INFO_CONDUCTOR != 0;
            for dir in [Dir::North, Dir::South, Dir::West, Dir::East] {
                let side = pos.offset(dir);
                let sinfo = self.info(world.get(side));
                if sinfo & INFO_WIRE != 0 {
                    best = best.max(((sinfo >> SHIFT_LEVEL) & 15) as u8);
                }
                if sinfo & INFO_CONDUCTOR != 0 {
                    if !covered {
                        let uinfo = self.info(world.get(side.offset(Dir::Up)));
                        if uinfo & INFO_WIRE != 0 {
                            best = best.max(((uinfo >> SHIFT_LEVEL) & 15) as u8);
                        }
                    }
                } else {
                    let dinfo = self.info(world.get(side.offset(Dir::Down)));
                    if dinfo & INFO_WIRE != 0 {
                        best = best.max(((dinfo >> SHIFT_LEVEL) & 15) as u8);
                    }
                }
            }
            return best.saturating_sub(1);
        }
        let covered = self.conductors.contains(&world.get(pos.offset(Dir::Up)));
        for dir in [Dir::North, Dir::South, Dir::West, Dir::East] {
            let side = pos.offset(dir);
            let side_state = world.get(side);
            if let Some((power, _)) = self.wires.get(&side_state) {
                best = best.max(*power);
            }
            if self.conductors.contains(&side_state) {
                if !covered {
                    if let Some((power, _)) = self.wires.get(&world.get(side.offset(Dir::Up))) {
                        best = best.max(*power);
                    }
                }
            } else if let Some((power, _)) = self.wires.get(&world.get(side.offset(Dir::Down))) {
                best = best.max(*power);
            }
        }
        best.saturating_sub(1)
    }
}

impl crate::wire::WireWorld for Arc<VanillaRules> {
    #[cfg(feature = "experiment-wire-plan")]
    fn planned_target(&self, world: &World, outputs: &crate::behaviour::ComparatorOutputs, pos: Pos) -> Option<u8> {
        <VanillaRules as crate::wire::WireWorld>::planned_target(self.as_ref(), world, outputs, pos)
    }

    fn hash_origin(&self) -> Pos {
        <VanillaRules as crate::wire::WireWorld>::hash_origin(self.as_ref())
    }

    fn block_signal(&self, ctx: &crate::behaviour::TickCtx<'_>, pos: Pos) -> u8 {
        <VanillaRules as crate::wire::WireWorld>::block_signal(self.as_ref(), ctx, pos)
    }

    fn conductor(&self, world: &World, pos: Pos) -> bool {
        <VanillaRules as crate::wire::WireWorld>::conductor(self.as_ref(), world, pos)
    }

    fn wire_power(&self, world: &World, pos: Pos) -> Option<u8> {
        <VanillaRules as crate::wire::WireWorld>::wire_power(self.as_ref(), world, pos)
    }

    fn wire_with_power(&self, world: &World, pos: Pos, power: u8) -> Option<StateId> {
        <VanillaRules as crate::wire::WireWorld>::wire_with_power(self.as_ref(), world, pos, power)
    }

    fn wire_shape(&self, world: &World, pos: Pos) -> Option<(u8, [crate::wire::WireSide; 4])> {
        <VanillaRules as crate::wire::WireWorld>::wire_shape(self.as_ref(), world, pos)
    }

    fn wire_with_shape(&self, power: u8, sides: [crate::wire::WireSide; 4]) -> Option<StateId> {
        <VanillaRules as crate::wire::WireWorld>::wire_with_shape(self.as_ref(), power, sides)
    }

    fn should_connect_to(&self, world: &World, pos: Pos, from: Option<Dir>) -> bool {
        <VanillaRules as crate::wire::WireWorld>::should_connect_to(self.as_ref(), world, pos, from)
    }

    fn sturdy_up(&self, world: &World, pos: Pos) -> bool {
        <VanillaRules as crate::wire::WireWorld>::sturdy_up(self.as_ref(), world, pos)
    }

    fn full_block(&self, world: &World, pos: Pos) -> bool {
        <VanillaRules as crate::wire::WireWorld>::full_block(self.as_ref(), world, pos)
    }

    fn incoming_signal(&self, world: &World, pos: Pos) -> u8 {
        <VanillaRules as crate::wire::WireWorld>::incoming_signal(self.as_ref(), world, pos)
    }
}

impl crate::fluid::FluidWorld for VanillaRules {
    fn water(&self, world: &World, pos: Pos) -> Option<crate::fluid::WaterKind> {
        self.waters.get(&world.get(pos)).copied()
    }

    fn can_flow_into(&self, world: &World, pos: Pos) -> bool {
        // Air only; vanilla also floods replaceable plants, which this engine
        // does not model yet.
        world.get(pos) == StateId::AIR
    }

    fn is_solid(&self, world: &World, pos: Pos) -> bool {
        self.full_cubes.contains(&world.get(pos))
    }

    fn water_state(&self, level: u8) -> Option<StateId> {
        self.water_levels.get(&level).copied()
    }
}

impl crate::fluid::FluidWorld for Arc<VanillaRules> {
    fn water(&self, world: &World, pos: Pos) -> Option<crate::fluid::WaterKind> {
        <VanillaRules as crate::fluid::FluidWorld>::water(self.as_ref(), world, pos)
    }

    fn can_flow_into(&self, world: &World, pos: Pos) -> bool {
        <VanillaRules as crate::fluid::FluidWorld>::can_flow_into(self.as_ref(), world, pos)
    }

    fn is_solid(&self, world: &World, pos: Pos) -> bool {
        <VanillaRules as crate::fluid::FluidWorld>::is_solid(self.as_ref(), world, pos)
    }

    fn water_state(&self, level: u8) -> Option<StateId> {
        <VanillaRules as crate::fluid::FluidWorld>::water_state(self.as_ref(), level)
    }
}

/// A command-block command the engine can run, before state resolution.
///
/// The `setblock`/`fill` subset lithium's block-based tests drive machines
/// with: relative (`~`/`~N`) coordinates only, one block state. `None` for
/// anything else — the block will power on and run nothing, exactly like an
/// unparseable command in game.
#[derive(Debug, Clone, PartialEq)]
pub enum ParsedCommand {
    /// `setblock ~dx ~dy ~dz <state>`.
    SetBlock {
        /// Offset from the command block.
        offset: (i32, i32, i32),
        /// The normalised state descriptor to intern and write.
        state: String,
    },
    /// `fill ~.. ~.. ~.. ~.. ~.. ~.. <state>`.
    Fill {
        /// First corner offset.
        a: (i32, i32, i32),
        /// Second corner offset.
        b: (i32, i32, i32),
        /// The normalised state descriptor to intern and write.
        state: String,
    },
    /// `summon <kind> ~dx ~dy ~dz [{nbt}]` — the corpus's three kinds. The
    /// offsets are doubles from the command block's **centre**, which is
    /// where a command block executes.
    Summon {
        /// Normalised entity id, e.g. `minecraft:tnt`.
        kind: String,
        /// Offset from the block centre.
        offset: [f64; 3],
        /// A `{fuse:N}` tag, when present.
        fuse: Option<i32>,
    },
    /// `data merge entity @e[type=item,distance=..N,limit=1] {Item:{id: X}}`
    /// — retype the nearest item entity. The one `/data` shape the corpus
    /// uses; anything else `data`-flavoured stays unsupported.
    RetypeNearestItem {
        /// Selector radius in blocks.
        radius: f64,
        /// The item id to write.
        item: String,
    },
}

/// Parse one command-block `Command` string into the supported subset.
/// `Block.getExplosionResistance` for every block an explosion has been
/// allowed near — the `Blocks.java` registration literals. `None` means air
/// or a fluid-free cell with nothing to resist **only for `minecraft:air`**;
/// an unlisted block panics at the explosion site instead of guessing,
/// because a wrong resistance silently flips a machine.
pub fn blast_resistance(name: &str) -> Option<f32> {
    let short = name.strip_prefix("minecraft:").unwrap_or(name);
    Some(match short {
        "air" | "cave_air" | "void_air" => return None,
        "obsidian" | "crying_obsidian" => 1200.0,
        "light" => 3_600_000.8,
        "bedrock"
        | "command_block"
        | "chain_command_block"
        | "repeating_command_block"
        | "test_block"
        | "barrier" => 3_600_000.0,
        "water" | "lava" => 100.0,
        "stone" | "smooth_stone" | "andesite" | "granite" | "diorite" | "stone_bricks"
        | "cobblestone" | "furnace" | "dropper" | "quartz_block" => 6.0,
        "dispenser" => 3.5,
        "observer" | "sticky_piston" | "piston" | "piston_head" | "moving_piston" => 3.0,
        "redstone_block" | "iron_block" | "gold_block" => 6.0,
        "hopper" => 4.8,
        "iron_trapdoor" => 5.0,
        "barrel" | "chest" | "trapped_chest" | "crafting_table" => 2.5,
        "target"
        | "dirt"
        | "sand"
        | "gravel"
        | "grass_block"
        | "stone_pressure_plate"
        | "stone_button" => 0.5,
        "slime_block"
        | "honey_block"
        | "redstone_wire"
        | "redstone_torch"
        | "redstone_wall_torch"
        | "repeater"
        | "comparator"
        | "lever"
        | "tripwire"
        | "tripwire_hook"
        | "tnt" => 0.0,
        "rail" | "powered_rail" | "detector_rail" | "activator_rail" => 0.7,
        "glass" | "tinted_glass" => 0.3,
        n if n.ends_with("_wool") => 0.8,
        n if n.ends_with("_concrete") => 1.8,
        n if n.ends_with("_concrete_powder") => 0.5,
        n if n.ends_with("_stained_glass") || n.ends_with("_glass_pane") => 0.3,
        n if n.ends_with("_carpet") => 0.1,
        n if n.ends_with("_terracotta") => 4.2,
        n if n.ends_with("_planks") || n.ends_with("_log") => 3.0,
        n if n.ends_with("_slab") || n.ends_with("_stairs") => 6.0,
        other => panic!(
            "an explosion reached minecraft:{other}, whose blast resistance this \
             engine has not measured — add the Blocks.java literal before trusting \
             this run"
        ),
    })
}

/// Parse a command block's command, or `None` for anything this engine does
/// not run.
pub fn parse_command(text: &str) -> Option<ParsedCommand> {
    let mut words = text.trim().trim_start_matches('/').split_whitespace();
    match words.next()? {
        "setblock" => {
            let offset = (
                rel(words.next()?)?,
                rel(words.next()?)?,
                rel(words.next()?)?,
            );
            let state = normalize_command_state(words.next()?);
            words
                .next()
                .is_none()
                .then_some(ParsedCommand::SetBlock { offset, state })
        }
        "fill" => {
            let a = (
                rel(words.next()?)?,
                rel(words.next()?)?,
                rel(words.next()?)?,
            );
            let b = (
                rel(words.next()?)?,
                rel(words.next()?)?,
                rel(words.next()?)?,
            );
            let state = normalize_command_state(words.next()?);
            words
                .next()
                .is_none()
                .then_some(ParsedCommand::Fill { a, b, state })
        }
        "summon" => {
            let kind = words.next()?;
            let kind = if kind.contains(':') {
                kind.to_string()
            } else {
                format!("minecraft:{kind}")
            };
            let offset = [
                rel_f(words.next()?)?,
                rel_f(words.next()?)?,
                rel_f(words.next()?)?,
            ];
            // Only kinds the engine can actually spawn parse; an unsupported
            // kind leaves the command block programless — powering silently,
            // exactly like every other unsupported command shape — which is
            // what keeps spawn_almost_all_entities honest instead of
            // panicking at runtime.
            let spawnable = matches!(
                kind.as_str(),
                "minecraft:tnt"
                    | "minecraft:minecart"
                    | "minecraft:chest_minecart"
                    | "minecraft:hopper_minecart"
                    | "minecraft:tnt_minecart"
            ) || (crate::entity::entity_dimensions(&kind).is_some()
                && crate::entity::mob_health(&kind).is_some());
            if !spawnable {
                return None;
            }
            // The only NBT shapes the corpus writes: `{fuse:N}` and
            // `{PersistenceRequired:1b}` — the latter suppresses despawning,
            // which this engine never does anyway.
            let rest: Vec<&str> = words.collect();
            let rest = rest.join(" ");
            let fuse = rest.split("fuse:").nth(1).and_then(|tail| {
                tail.split(|c: char| !c.is_ascii_digit() && c != '-')
                    .find(|s| !s.is_empty())
                    .and_then(|n| n.parse::<i32>().ok())
            });
            Some(ParsedCommand::Summon { kind, offset, fuse })
        }
        "data" => {
            // `data merge entity @e[type=item,distance=..N,limit=1] {Item:{id: "X"}}`.
            let rest = text.trim().trim_start_matches('/');
            if !rest.contains("merge entity @e[") || !rest.contains("type=item") {
                return None;
            }
            let radius = rest
                .split("distance=..")
                .nth(1)
                .and_then(|tail| {
                    tail.split(|c: char| !c.is_ascii_digit() && c != '.')
                        .next()
                        .and_then(|n| n.parse::<f64>().ok())
                })
                .unwrap_or(2.0);
            let item = rest.split("id:").nth(1)?;
            let item = item.split('"').nth(1)?;
            let item = if item.contains(':') {
                item.to_string()
            } else {
                format!("minecraft:{item}")
            };
            Some(ParsedCommand::RetypeNearestItem { radius, item })
        }
        _ => None,
    }
}

/// `~` / `~N`: a relative coordinate. Absolute coordinates are refused —
/// a structure-local program must not write at world-absolute positions.
/// `~` / `~N` with a fractional part — summon offsets are doubles measured
/// from the block centre, and the corpus writes `~.5` and `~-3.5`.
fn rel_f(token: &str) -> Option<f64> {
    let rest = token.strip_prefix('~')?;
    if rest.is_empty() {
        Some(0.0)
    } else {
        // Rust's float grammar takes `.5` and `-3.5` both.
        rest.parse().ok()
    }
}

fn rel(token: &str) -> Option<i32> {
    let rest = token.strip_prefix('~')?;
    if rest.is_empty() {
        Some(0)
    } else {
        rest.parse().ok()
    }
}

/// Normalise a command's block token into a full engine descriptor.
///
/// Commands write states with vanilla's *default* properties filled in
/// (`setblock ~ ~ ~ chest` places `chest[facing=north,type=single,...]`).
/// The engine has no per-block default tables, so the blocks the corpus
/// actually setblocks are listed here; anything else passes through as
/// written and had better be a complete descriptor.
fn normalize_command_state(token: &str) -> String {
    let (name, explicit) = match token.split_once('[') {
        Some((name, props)) => (name, props.trim_end_matches(']')),
        None => (token, ""),
    };
    let name = if name.contains(':') {
        name.to_string()
    } else {
        format!("minecraft:{name}")
    };
    let defaults: &[(&str, &str)] = match name.as_str() {
        "minecraft:chest" | "minecraft:trapped_chest" => &[
            ("facing", "north"),
            ("type", "single"),
            ("waterlogged", "false"),
        ],
        "minecraft:hopper" => &[("enabled", "true"), ("facing", "down")],
        "minecraft:redstone_wire" => &[
            ("east", "none"),
            ("north", "none"),
            ("power", "0"),
            ("south", "none"),
            ("west", "none"),
        ],
        "minecraft:activator_rail" => &[
            ("powered", "false"),
            ("shape", "north_south"),
            ("waterlogged", "false"),
        ],
        _ => &[],
    };
    let mut props: Vec<(String, String)> = explicit
        .split(',')
        .filter(|p| !p.is_empty())
        .filter_map(|p| {
            p.split_once('=')
                .map(|(k, v)| (k.to_string(), v.to_string()))
        })
        .collect();
    for (key, value) in defaults {
        if !props.iter().any(|(k, _)| k == key) {
            props.push((key.to_string(), value.to_string()));
        }
    }
    if props.is_empty() {
        return name;
    }
    props.sort_unstable();
    let joined: Vec<String> = props.into_iter().map(|(k, v)| format!("{k}={v}")).collect();
    format!("{name}[{}]", joined.join(","))
}

/// An item's max stack size — `Item.getMaxStackSize`, the part comparators
/// and hopper merges genuinely depend on. Shears in a barrel read fullness
/// per *their* stack limit (1), not per 64; lithium's
/// hopper_dc_interaction_change counts shears with a comparator and is off
/// by a factor of 64 otherwise. Unlisted ids default to 64, which is right
/// for ordinary blocks and materials.
pub fn max_stack(id: &str) -> u8 {
    let name = id.strip_prefix("minecraft:").unwrap_or(id);
    // Unstackables: tools, weapons, armor, and the odd utility item.
    const ONES: &[&str] = &[
        "shears",
        "flint_and_steel",
        "fishing_rod",
        "bow",
        "crossbow",
        "trident",
        "shield",
        "elytra",
        "saddle",
        "spyglass",
        "brush",
        "mace",
        "totem_of_undying",
        "water_bucket",
        "lava_bucket",
        "milk_bucket",
        "powder_snow_bucket",
    ];
    const SIXTEENS: &[&str] = &[
        "ender_pearl",
        "snowball",
        "egg",
        "sign",
        "bucket",
        "honey_bottle",
    ];
    if ONES.contains(&name)
        || name.ends_with("_sword")
        || name.ends_with("_pickaxe")
        || name.ends_with("_axe")
        || name.ends_with("_shovel")
        || name.ends_with("_hoe")
        || name.ends_with("_helmet")
        || name.ends_with("_chestplate")
        || name.ends_with("_leggings")
        || name.ends_with("_boots")
        || name.ends_with("_horse_armor")
        || name.ends_with("_music_disc")
        || name.starts_with("music_disc")
    {
        1
    } else if SIXTEENS.contains(&name) || name.ends_with("_banner_pattern") {
        16
    } else {
        64
    }
}

/// `Direction.getClockWise`, horizontals only (vertical dirs pass through).
fn clockwise(dir: Dir) -> Dir {
    match dir {
        Dir::North => Dir::East,
        Dir::East => Dir::South,
        Dir::South => Dir::West,
        Dir::West => Dir::North,
        other => other,
    }
}

impl crate::scaffolding::ScaffoldingWorld for Arc<VanillaRules> {
    fn scaffold_distance(&self, world: &World, pos: Pos) -> Option<u8> {
        self.scaffold_distances.get(&world.get(pos)).copied()
    }
    fn scaffold_support(&self, ctx: &crate::TickCtx<'_>, pos: Pos) -> bool {
        let state = ctx.world.get(pos);
        if !ctx.states.descriptor(state).is_some_and(|s| s.starts_with("minecraft:moving_piston[")) {
            return self.scaffold_supports.contains(&state);
        }
        let Some(movement) = ctx.moves.iter().find(|m| m.pos == pos) else { return false; };
        let Some(sweep) = movement.sweep else { return false; };
        let progress = (1.0 - movement.resolve_on.saturating_sub(ctx.tick) as f64 * 0.5).max(0.0);
        if movement.source_piston {
            let mut boxes: Vec<_> = crate::piston::shove_shape_boxes(Pos::new(0, 0, 0), sweep, progress, true)
                .into_iter().map(|b| (b.min, b.max)).collect();
            if !sweep.extending {
                boxes.push(crate::piston::retracting_base_box(Pos::new(0, 0, 0), sweep.travel));
            }
            crate::scaffolding::full_top_face(&boxes)
        } else if self.full_cubes.contains(&movement.state) {
            let (x, y, z) = sweep.travel.delta();
            let lo = [x, y, z].map(|v| -f64::from(v) * (1.0 - progress));
            crate::scaffolding::full_top_face(&[(lo, lo.map(|v| v + 1.0))])
        } else {
            progress == 1.0 && self.scaffold_supports.contains(&movement.state)
        }
    }
}

fn cross_kind(name: &str) -> Option<CrossKind> {
    match name.strip_prefix("minecraft:")? {
        "nether_brick_fence" => Some(CrossKind::NetherFence),
        n if n.ends_with("_fence") => Some(CrossKind::WoodenFence),
        "iron_bars" | "glass_pane" => Some(CrossKind::Pane),
        n if n.ends_with("_stained_glass_pane") => Some(CrossKind::Pane),
        _ => None,
    }
}

fn cross_state(d: &DescriptorRef<'_>, sides: [bool; 4], waterlogged: bool) -> String {
    let [north, east, south, west] = sides.map(|side| if side { "true" } else { "false" });
    d.with_values([
        ("north", north),
        ("east", east),
        ("south", south),
        ("west", west),
        ("waterlogged", if waterlogged { "true" } else { "false" }),
    ])
}

impl crate::components::CrossWorld for Arc<VanillaRules> {
    fn connects(&self, kind: CrossKind, state: StateId, face: Dir) -> bool {
        self.cross_connections
            .get(&state)
            .is_some_and(|mask| mask[kind as usize] & (1 << face as u8) != 0)
    }
}

impl crate::wall::WallWorld for Arc<VanillaRules> {
    fn wall_connects(&self, ctx: &crate::TickCtx<'_>, pos: Pos, face: Dir) -> bool {
        self.wall_connections.get(&ctx.world.get(pos)).is_some_and(|mask| mask & (1 << face as u8) != 0)
    }
    fn wall_cover(&self, ctx: &crate::TickCtx<'_>, pos: Pos) -> ([bool; 5], bool) {
        let state = ctx.world.get(pos);
        let mut coverage = if self.wall_moving.contains(&state) {
            let Some(movement) = ctx.moves.iter().find(|m| m.pos == pos) else { return ([false; 5], false); };
            let Some(sweep) = movement.sweep else { return ([false; 5], false); };
            let progress = (1.0 - movement.resolve_on.saturating_sub(ctx.tick) as f64 * 0.5).max(0.0);
            let mut boxes = if movement.source_piston {
                crate::piston::shove_shape_boxes(Pos::new(0,0,0), sweep, progress, true)
                    .into_iter().map(|b| (b.min,b.max)).collect::<Vec<_>>()
            } else {
                let (x,y,z) = sweep.travel.delta();
                let offset = [x,y,z].map(|v| -f64::from(v) * (1.0-progress));
                self.wall_boxes.get(&movement.state).into_iter().flatten().map(|(lo,hi)|
                    (std::array::from_fn(|i| lo[i]+offset[i]), std::array::from_fn(|i| hi[i]+offset[i]))).collect()
            };
            if movement.source_piston && !sweep.extending {
                boxes.push(crate::piston::retracting_base_box(Pos::new(0,0,0), sweep.travel));
            }
            crate::wall::bottom_cover(&boxes)
        } else {
            self.wall_coverage.get(&state).copied().unwrap_or([false; 5])
        };
        coverage[4] |= self.wall_post_override.contains(&state);
        (coverage, self.wall_posts.contains(&state))
    }
}

impl VanillaRules {
    #[inline(always)]
    #[allow(clippy::too_many_arguments)]
    fn piston_cell_powers(
        &self,
        world: &World,
        outs: &crate::behaviour::ComparatorOutputs,
        states: &[StateId],
        steps: &[(Dir, isize, Dir, u32); 6],
        cell_idx: usize,
        cell_pos: Pos,
        toward: Dir,
        toward_code: u32,
    ) -> bool {
        let state = states[cell_idx];
        if state == StateId::AIR {
            return false;
        }
        let info = self.info(state);
        if info & (INFO_POWERED | INFO_WIRE | INFO_CONDUCTOR) == 0 {
            return false;
        }
        let powered_matches = (info & INFO_POWERED != 0) && {
            let only = (info >> SHIFT_EMIT_ONLY) & 7;
            let except = (info >> SHIFT_EMIT_EXCEPT) & 7;
            (only == 0 || only == toward_code) && (except == 0 || except != toward_code)
        };
        if powered_matches {
            let emitted = if info & INFO_COMPARATOR != 0 {
                outs.get(&cell_pos).copied().unwrap_or(0)
            } else {
                ((info >> SHIFT_LEVEL) & 15) as u8
            };
            if emitted > 0 {
                return true;
            }
        } else if (info & INFO_WIRE != 0) && ((info >> SHIFT_LEVEL) & 15) != 0 {
            match toward {
                Dir::Down => return true,
                Dir::Up => {}
                side => {
                    if crate::wire::connects_toward_fast(
                        self,
                        world,
                        cell_pos,
                        info & INFO_WIRE_CONNECTED != 0,
                        side,
                    ) {
                        return true;
                    }
                }
            }
        }
        if info & INFO_CONDUCTOR != 0 {
            for &(sdir, sstep, st, st_code) in steps {
                let sstate = states[cell_idx.wrapping_add_signed(sstep)];
                if sstate == StateId::AIR {
                    continue;
                }
                let sinfo = self.info(sstate);
                let is_wire = sinfo & INFO_WIRE != 0;
                if is_wire || (((sinfo >> SHIFT_STRONG_INTO) & 7) == st_code) {
                    let s_powered = (sinfo & INFO_POWERED != 0) && {
                        let only = (sinfo >> SHIFT_EMIT_ONLY) & 7;
                        let except = (sinfo >> SHIFT_EMIT_EXCEPT) & 7;
                        (only == 0 || only == st_code) && (except == 0 || except != st_code)
                    };
                    if s_powered {
                        let emitted = if sinfo & INFO_COMPARATOR != 0 {
                            outs.get(&cell_pos.offset(sdir)).copied().unwrap_or(0)
                        } else {
                            ((sinfo >> SHIFT_LEVEL) & 15) as u8
                        };
                        if emitted > 0 {
                            return true;
                        }
                    } else if is_wire && ((sinfo >> SHIFT_LEVEL) & 15) != 0 {
                        match st {
                            Dir::Down => return true,
                            Dir::Up => {}
                            side => {
                                if crate::wire::connects_toward_fast(
                                    self,
                                    world,
                                    cell_pos.offset(sdir),
                                    sinfo & INFO_WIRE_CONNECTED != 0,
                                    side,
                                ) {
                                    return true;
                                }
                            }
                        }
                    }
                }
            }
        }
        false
    }
}

impl PowerSource for VanillaRules {
    #[cfg(feature = "experiment-piston-plan")]
    fn planned_piston_power(&self, world: &World, outputs: &crate::behaviour::ComparatorOutputs,
        pos: Pos, facing: Dir) -> Option<bool> {
        self.planned_piston_power_mode(world, outputs, pos, facing, crate::piston_plan::mode())
    }

    fn analog_signal(
        &self,
        world: &World,
        inventories: &crate::inventory::InventoryMap,
        carts: &[crate::minecart::MinecartState],
        pos: Pos,
    ) -> Option<u8> {
        if let Some((_, signal)) = world.creaking_hearts.get(&pos) {
            return Some(*signal);
        }
        // State-derived reads first: a composter's level is its signal.
        if let Some(level) = self.state_analog.get(&world.get(pos)) {
            return Some(*level);
        }
        // JukeboxBlock.getAnalogOutputSignal depends on the disc, even
        // after playback ends. Ordinary container fullness does not apply.
        if self.jukeboxes.contains(&world.get(pos)) {
            return Some(
                inventories
                    .get(&pos)
                    .and_then(|inv| inv.stacks.first())
                    .and_then(|disc| crate::components::jukebox_song(&disc.id))
                    .map_or(0, |(strength, _)| strength),
            );
        }
        if self.crafters.contains(&world.get(pos)) {
            return Some(
                inventories
                    .get(&pos)
                    .map_or(0, crate::inventory::Inventory::crafter_signal),
            );
        }
        // `DetectorRailBlock.getAnalogOutputSignal`: a comparator behind a
        // detector rail reads the fullness of the first container cart in
        // the rail's search box — the cell, inset 0.2 on the horizontals and
        // 0.8 tall (`getSearchShape`). A rail with no cart reads 0.
        if self.detector_rails.contains(&world.get(pos)) {
            let (bmin, bmax) = (
                [
                    f64::from(pos.x) + 0.2,
                    f64::from(pos.y),
                    f64::from(pos.z) + 0.2,
                ],
                [
                    f64::from(pos.x) + 0.8,
                    f64::from(pos.y) + 0.8,
                    f64::from(pos.z) + 0.8,
                ],
            );
            let cart = carts.iter().find(|cart| {
                if cart.removed {
                    return false;
                }
                let Some(_) = cart.inventory.as_ref() else {
                    return false;
                };
                let (emin, emax) = crate::minecart::cart_aabb(cart.pos);
                (0..3).all(|axis| emin[axis] < bmax[axis] && emax[axis] > bmin[axis])
            });
            return Some(cart.map_or(0, |cart| {
                let inv = cart.inventory.as_ref().expect("filtered above");
                crate::inventory::analog_from(
                    inv.stacks
                        .iter()
                        .map(|stack| f32::from(stack.count) / f32::from(max_stack(&stack.id)))
                        .sum(),
                    inv.slots,
                )
            }));
        }
        // `ChestBlock.getAnalogOutputSignal` goes through `getContainer`,
        // and a *blocked* chest — a solid block sitting on it (or vanilla's
        // cat, unmodelled) — answers null there: the comparator reads 0 from
        // a chest whose lid cannot open, whatever the slots hold.
        // lithium's comparator_update_collection turns exactly this on and
        // off by pistoning the concrete above its chests.
        if self.lidded_chests.contains(&world.get(pos))
            && self.is_solid_at(world, Pos::new(pos.x, pos.y + 1, pos.z))
        {
            return Some(0);
        }
        // Segments, so a double chest reads as its combined 54 slots. The
        // *block's* slot count is authoritative: an inventory materialised by
        // a runtime insertion (a hopper pushing into a container the save
        // left empty) is stored with `slots: 0`, and reading fullness against
        // that would call every such container empty forever — which parked
        // lithium's hopper_transfer_speed item at its relay dropper. An
        // absent inventory is an empty container: a real 0, not an absence.
        let segments = self.container_segments(world, pos)?;
        let slots: u32 = segments.iter().map(|(_, slots)| *slots).sum();
        let fullness: f32 = segments
            .iter()
            .map(|(pos, _)| {
                inventories.get(pos).map_or(0.0, |inv| {
                    inv.stacks
                        .iter()
                        .map(|stack| f32::from(stack.count) / f32::from(max_stack(&stack.id)))
                        .sum::<f32>()
                })
            })
            .sum();
        Some(crate::inventory::analog_from(fullness, slots))
    }

    fn is_conductor(&self, world: &World, pos: Pos) -> bool {
        self.conductors.contains(&world.get(pos))
    }

    fn leaf_distance(&self, world: &World, pos: Pos) -> u8 {
        let state = world.get(pos);
        if self.logs.contains(&state) {
            return 0;
        }
        self.leaf_distance.get(&state).copied().unwrap_or(7)
    }

    fn container_slots_at(&self, world: &World, pos: Pos) -> Option<u32> {
        self.containers.get(&world.get(pos)).copied()
    }

    fn container_segments(&self, world: &World, pos: Pos) -> Option<Vec<(Pos, u32)>> {
        let slots = self.container_slots_at(world, pos)?;
        if let Some((first, dir)) = self.chest_halves.get(&world.get(pos)) {
            let partner = pos.offset(*dir);
            if let Some((partner_first, partner_dir)) = self.chest_halves.get(&world.get(partner)) {
                // A real pair is one of each half, each pointing at the other.
                if *partner_first != *first && partner.offset(*partner_dir) == pos {
                    let partner_slots = self.container_slots_at(world, partner).unwrap_or(slots);
                    return Some(if *first {
                        vec![(pos, slots), (partner, partner_slots)]
                    } else {
                        vec![(partner, partner_slots), (pos, slots)]
                    });
                }
            }
        }
        Some(vec![(pos, slots)])
    }

    fn hopper_at(&self, world: &World, pos: Pos) -> bool {
        self.hoppers.contains(&world.get(pos))
    }

    fn max_stack_of(&self, id: &str) -> u8 {
        max_stack(id)
    }

    fn rail_support_at(&self, world: &World, pos: Pos) -> bool {
        self.sturdy_up.contains(&world.get(pos))
    }

    #[inline]
    fn powered_rail_at(
        &self,
        world: &World,
        pos: Pos,
        block: &str,
    ) -> Option<Option<(crate::minecart::RailShape, bool)>> {
        if self.power_info.is_empty() {
            return None;
        }
        let want_activator = match block {
            "minecraft:powered_rail" => false,
            "minecraft:activator_rail" => true,
            _ => return None,
        };
        let found = self
            .powered_rails
            .get(&world.get(pos))
            .filter(|&&(is_activator, _, _)| is_activator == want_activator)
            .map(|&(_, shape, powered)| (shape, powered));
        Some(found)
    }

    fn is_solid_at(&self, world: &World, pos: Pos) -> bool {
        self.full_cubes.contains(&world.get(pos))
    }

    fn piston_is_powered(
        &self,
        world: &World,
        outs: &crate::behaviour::ComparatorOutputs,
        pos: Pos,
        facing: Dir,
    ) -> bool {
        if !self.power_info.is_empty() {
            if let Some(reader) = world.piston_reader(pos) {
                let states = reader.states;
                let base = reader.base;
                let row = reader.row;
                let layer = reader.layer;
                let steps: [(Dir, isize, Dir, u32); 6] = [
                    (Dir::Down, -layer, Dir::Up, 2),
                    (Dir::Up, layer, Dir::Down, 1),
                    (Dir::North, -row, Dir::South, 4),
                    (Dir::South, row, Dir::North, 3),
                    (Dir::West, -1, Dir::East, 6),
                    (Dir::East, 1, Dir::West, 5),
                ];
                for &(dir, step, toward, toward_code) in &steps {
                    if dir != facing
                        && self.piston_cell_powers(
                            world,
                            outs,
                            states,
                            &steps,
                            base.wrapping_add_signed(step),
                            pos.offset(dir),
                            toward,
                            toward_code,
                        )
                    {
                        return true;
                    }
                }
                let up_base = base.wrapping_add_signed(layer);
                let up_pos = Pos::new(pos.x, pos.y + 1, pos.z);
                for &(dir, step, toward, toward_code) in &steps[1..] {
                    if self.piston_cell_powers(
                        world,
                        outs,
                        states,
                        &steps,
                        up_base.wrapping_add_signed(step),
                        up_pos.offset(dir),
                        toward,
                        toward_code,
                    ) {
                        return true;
                    }
                }
                return false;
            }
        }
        let has_signal = |base: Pos, skip: Dir| {
            crate::pos::ALL_DIRS
                .into_iter()
                .filter(|&dir| dir != skip)
                .any(|dir| self.is_powered(world, outs, base.offset(dir), dir.opposite()))
        };
        has_signal(pos, facing) || has_signal(pos.offset(Dir::Up), Dir::Down)
    }

    fn is_powered(
        &self,
        world: &World,
        outs: &crate::behaviour::ComparatorOutputs,
        pos: Pos,
        toward: Dir,
    ) -> bool {
        let state = world.get(pos);
        if state == StateId::AIR {
            return false;
        }
        if !self.power_info.is_empty() {
            let info = self.info(state);
            if info & (INFO_POWERED | INFO_WIRE | INFO_CONDUCTOR) == 0 {
                return false;
            }
            if (info & (INFO_POWERED | INFO_WIRE) != 0)
                && self.emitted_info(world, outs, pos, info, toward, true) > 0
            {
                return true;
            }
            return (info & INFO_CONDUCTOR != 0)
                && crate::pos::ALL_DIRS
                    .into_iter()
                    .zip(world.neighbours(pos))
                    .any(|(dir, nstate)| {
                        if nstate == StateId::AIR {
                            return false;
                        }
                        let ninfo = self.info(nstate);
                        let toward = dir.opposite();
                        ((ninfo & INFO_WIRE != 0)
                            || (((ninfo >> SHIFT_STRONG_INTO) & 7) == dir_code(toward)))
                            && self.emitted_info(world, outs, pos.offset(dir), ninfo, toward, true)
                                > 0
                    });
        }
        if self.emitted_state(world, outs, pos, state, toward, true) > 0 {
            return true;
        }
        self.conductors.contains(&state)
            && crate::pos::ALL_DIRS
                .into_iter()
                .zip(world.neighbours(pos))
                .any(|(dir, nstate)| {
                    if nstate == StateId::AIR {
                        return false;
                    }
                    let toward = dir.opposite();
                    (self.wires.contains_key(&nstate)
                        || self.strong_into.get(&nstate) == Some(&toward))
                        && self.emitted_state(
                            world,
                            outs,
                            pos.offset(dir),
                            nstate,
                            toward,
                            true,
                        ) > 0
                })
    }

    /// `Level.getSignal`: the block's own emission, and — when it conducts —
    /// the strongest strong signal into it.
    fn signal_strength(
        &self,
        world: &World,
        outs: &crate::behaviour::ComparatorOutputs,
        pos: Pos,
        toward: Dir,
    ) -> u8 {
        let state = world.get(pos);
        if state == StateId::AIR {
            return 0;
        }
        if !self.power_info.is_empty() {
            let info = self.info(state);
            let mut strength = self.emitted_info(world, outs, pos, info, toward, true);
            if strength < 15 && (info & INFO_CONDUCTOR != 0) {
                strength = strength.max(self.direct_signal_to(world, outs, pos, true));
            }
            return strength;
        }
        let mut strength = self.emitted_state(world, outs, pos, state, toward, true);
        if strength < 15 && self.conductors.contains(&state) {
            strength = strength.max(self.direct_signal_to(world, outs, pos, true));
        }
        strength
    }

    fn control_input_signal(
        &self,
        world: &World,
        outs: &crate::behaviour::ComparatorOutputs,
        pos: Pos,
        toward: Dir,
    ) -> u8 {
        let state = world.get(pos);
        if state == StateId::AIR {
            return 0;
        }
        if !self.power_info.is_empty() {
            let info = self.info(state);
            if info & INFO_REDSTONE_BLOCK != 0 {
                return 15;
            }
            if info & INFO_WIRE != 0 {
                return ((info >> SHIFT_LEVEL) & 15) as u8;
            }
            if (info & INFO_SIGNAL_SOURCE != 0)
                && (((info >> SHIFT_STRONG_INTO) & 7) == dir_code(toward))
            {
                return self.emitted_info(world, outs, pos, info, toward, false);
            }
            return 0;
        }
        if self.redstone_blocks.contains(&state) {
            15
        } else if let Some((power, _)) = self.wires.get(&state) {
            *power
        } else if self.signal_sources.contains(&state)
            && self.strong_into.get(&state) == Some(&toward)
        {
            self.emitted_state(world, outs, pos, state, toward, false)
        } else {
            0
        }
    }
    fn is_diode(&self, world: &World, pos: Pos) -> bool {
        let state = world.get(pos);
        if !self.power_info.is_empty() {
            return self.info(state) & INFO_DIODE != 0;
        }
        self.diodes.contains_key(&state)
    }
    fn diode_facing(&self, world: &World, pos: Pos) -> Option<Dir> {
        let state = world.get(pos);
        if !self.power_info.is_empty() {
            let info = self.info(state);
            return if info & INFO_DIODE != 0 {
                code_to_dir((info >> SHIFT_FACING) & 7)
            } else {
                None
            };
        }
        self.diodes.get(&state).copied()
    }
}

impl PowerSource for Arc<VanillaRules> {
    #[cfg(feature = "experiment-piston-plan")]
    fn planned_piston_power(&self, world: &World, outputs: &crate::behaviour::ComparatorOutputs,
        pos: Pos, facing: Dir) -> Option<bool> {
        <VanillaRules as PowerSource>::planned_piston_power(self.as_ref(), world, outputs, pos, facing)
    }

    fn control_input_signal(
        &self,
        world: &World,
        outs: &crate::behaviour::ComparatorOutputs,
        pos: Pos,
        toward: Dir,
    ) -> u8 {
        self.as_ref().control_input_signal(world, outs, pos, toward)
    }
    fn leaf_distance(&self, world: &World, pos: Pos) -> u8 {
        <VanillaRules as PowerSource>::leaf_distance(self.as_ref(), world, pos)
    }

    fn piston_is_powered(
        &self,
        world: &World,
        outs: &crate::behaviour::ComparatorOutputs,
        pos: Pos,
        facing: Dir,
    ) -> bool {
        <VanillaRules as PowerSource>::piston_is_powered(self.as_ref(), world, outs, pos, facing)
    }

    fn is_powered(
        &self,
        world: &World,
        outs: &crate::behaviour::ComparatorOutputs,
        pos: Pos,
        toward: Dir,
    ) -> bool {
        <VanillaRules as PowerSource>::is_powered(self.as_ref(), world, outs, pos, toward)
    }

    fn analog_signal(
        &self,
        world: &World,
        inventories: &crate::inventory::InventoryMap,
        carts: &[crate::minecart::MinecartState],
        pos: Pos,
    ) -> Option<u8> {
        <VanillaRules as PowerSource>::analog_signal(self.as_ref(), world, inventories, carts, pos)
    }

    fn is_conductor(&self, world: &World, pos: Pos) -> bool {
        <VanillaRules as PowerSource>::is_conductor(self.as_ref(), world, pos)
    }

    fn container_slots_at(&self, world: &World, pos: Pos) -> Option<u32> {
        <VanillaRules as PowerSource>::container_slots_at(self.as_ref(), world, pos)
    }

    fn container_segments(&self, world: &World, pos: Pos) -> Option<Vec<(Pos, u32)>> {
        <VanillaRules as PowerSource>::container_segments(self.as_ref(), world, pos)
    }

    fn hopper_at(&self, world: &World, pos: Pos) -> bool {
        <VanillaRules as PowerSource>::hopper_at(self.as_ref(), world, pos)
    }

    fn rail_support_at(&self, world: &World, pos: Pos) -> bool {
        <VanillaRules as PowerSource>::rail_support_at(self.as_ref(), world, pos)
    }

    fn powered_rail_at(
        &self,
        world: &World,
        pos: Pos,
        block: &str,
    ) -> Option<Option<(crate::minecart::RailShape, bool)>> {
        <VanillaRules as PowerSource>::powered_rail_at(self.as_ref(), world, pos, block)
    }

    fn max_stack_of(&self, id: &str) -> u8 {
        <VanillaRules as PowerSource>::max_stack_of(self.as_ref(), id)
    }

    fn is_solid_at(&self, world: &World, pos: Pos) -> bool {
        <VanillaRules as PowerSource>::is_solid_at(self.as_ref(), world, pos)
    }

    fn is_diode(&self, world: &World, pos: Pos) -> bool {
        <VanillaRules as PowerSource>::is_diode(self.as_ref(), world, pos)
    }

    fn diode_facing(&self, world: &World, pos: Pos) -> Option<Dir> {
        <VanillaRules as PowerSource>::diode_facing(self.as_ref(), world, pos)
    }

    fn signal_strength(
        &self,
        world: &World,
        outs: &crate::behaviour::ComparatorOutputs,
        pos: Pos,
        toward: Dir,
    ) -> u8 {
        <VanillaRules as PowerSource>::signal_strength(self.as_ref(), world, outs, pos, toward)
    }
}

impl Movability for VanillaRules {
    fn destroys(&self, world: &World, pos: Pos) -> bool {
        self.destroyed_by_push.contains(&world.get(pos))
    }

    fn is_movable(&self, world: &World, pos: Pos) -> bool {
        let state = world.get(pos);
        state != StateId::AIR && !self.immovable.contains(&state)
    }
    fn push_only(&self, world: &World, pos: Pos) -> bool {
        self.push_only.contains(&world.get(pos))
    }
    fn sticky(&self, world: &World, pos: Pos) -> Option<Sticky> {
        let state = world.get(pos);
        if self.slime.contains(&state) {
            Some(Sticky::Slime)
        } else if self.honey.contains(&state) {
            Some(Sticky::Honey)
        } else {
            None
        }
    }
}

impl Movability for Arc<VanillaRules> {
    fn is_movable(&self, world: &World, pos: Pos) -> bool {
        <VanillaRules as Movability>::is_movable(self.as_ref(), world, pos)
    }

    fn destroys(&self, world: &World, pos: Pos) -> bool {
        <VanillaRules as Movability>::destroys(self.as_ref(), world, pos)
    }

    fn is_empty(&self, world: &World, pos: Pos) -> bool {
        <VanillaRules as Movability>::is_empty(self.as_ref(), world, pos)
    }

    fn push_only(&self, world: &World, pos: Pos) -> bool {
        <VanillaRules as Movability>::push_only(self.as_ref(), world, pos)
    }

    fn sticky(&self, world: &World, pos: Pos) -> Option<Sticky> {
        <VanillaRules as Movability>::sticky(self.as_ref(), world, pos)
    }
}

/// Blocks that emit a constant full-strength signal.
const CONSTANT_SOURCES: &[&str] = &["minecraft:redstone_block"];

/// Blocks nothing can push.
const IMMOVABLE: &[&str] = &[
    // Blocks with block entities have PushReaction.BLOCK.
    "minecraft:barrel",
    "minecraft:beacon",
    "minecraft:chest",
    "minecraft:trapped_chest",
    "minecraft:hopper",
    "minecraft:dropper",
    "minecraft:dispenser",
    "minecraft:crafter",
    "minecraft:obsidian",
    "minecraft:crying_obsidian",
    "minecraft:bedrock",
    "minecraft:barrier",
    "minecraft:light",
    "minecraft:moving_piston",
    "minecraft:piston_head",
    "minecraft:jukebox",
    "minecraft:creaking_heart",
    "minecraft:furnace",
    "minecraft:blast_furnace",
    "minecraft:smoker",
    // Shulker boxes of every colour are also immovable; they match by name
    // pattern in `register_all_at` rather than sixteen entries here.
];

/// Blocks with no behaviour at all, but which are legitimate build material.
///
/// Listing one here asserts it is inert. It is not a way to silence a block that
/// simply has not been implemented — that is what leaving it unregistered is for.
const INERT: &[&str] = &[
    "minecraft:stone",
    "minecraft:smooth_stone",
    "minecraft:cobblestone",
    "minecraft:dirt",
    "minecraft:grass_block",
    "minecraft:obsidian",
    "minecraft:bedrock",
    "minecraft:barrier",
    "minecraft:light",
    "minecraft:quartz_block",
    "minecraft:netherite_block",
    "minecraft:iron_block",
    "minecraft:gold_block",
    "minecraft:glass",
    "minecraft:white_stained_glass",
    "minecraft:barrel",
    "minecraft:chest",
    "minecraft:trapped_chest",
    "minecraft:sea_lantern",
    "minecraft:slime_block",
    "minecraft:honey_block",
    "minecraft:moving_piston",
    "minecraft:redstone_block",
    "minecraft:soul_sand",
    "minecraft:magma_block",
    "minecraft:packed_ice",
    "minecraft:blue_ice",
    "minecraft:cobweb",
    // Door-build material, asserted inert (the census of the first five
    // community doors).
    "minecraft:chiseled_quartz_block",
    "minecraft:quartz_block",
    "minecraft:white_concrete",
    "minecraft:cyan_concrete",
    "minecraft:lime_concrete",
    // The floor the vault door stands on, which only an in-world recording
    // includes — a pasted build brings the machine and none of its setting.
    "minecraft:gray_concrete",
    "minecraft:cyan_wool",
    "minecraft:lime_wool",
    "minecraft:orange_wool",
    "minecraft:pink_wool",
    "minecraft:red_wool",
    "minecraft:oak_wood",
    "minecraft:smooth_stone_slab",
    "minecraft:composter",
    // Shulker boxes (all sixteen colours plus undyed) are inert too; they
    // match by name pattern in the second registration pass.
    "minecraft:birch_wall_sign",
    "minecraft:player_wall_head",
    "minecraft:lightning_rod",
    "minecraft:tripwire_hook",
    // Smelting is not modelled, but a furnace is comparator-readable and its
    // slot count is carried in `container_slots`, so a stocked one still
    // reads correctly.
    "minecraft:furnace",
    "minecraft:blast_furnace",
    "minecraft:smoker",
];

/// Every minecart variant shares one hitbox — furnace, chest, hopper and TNT
/// carts included. A furnace minecart is dimensionally an ordinary cart.
///
/// `EntityDimensions.scalable(0.98F, 0.7F)` — float literals, so the real box is
/// 0.9800000190734863 by 0.699999988079071. The width's eighth decimal is
/// observable now that carts clip against each other: `cart_gap` measures a
/// squeezed approach as 0.009999981, which is the float width and not the
/// decimal one.
const CART_BOX: (f64, f64) = (0.98_f32 as f64, 0.7_f32 as f64);

/// The seats measured on a plain minecart; see
/// [`crate::entity_kind::EntityBehaviour::seat_for`].
///
/// Only the plain cart is measured. The container and furnace variants share its
/// *hitbox*, but an attachment point is not a hitbox — none of them was put
/// under the oracle, so none of them is assumed to match, and each carries an
/// empty seat list.
const MINECART_SEATS: &[(&str, [f64; 3])] = &[
    ("minecraft:blaze", [0.0, 0.1875, 0.0]),
    ("minecraft:small_fireball", [0.0, 0.1875, 0.0]),
    ("minecraft:villager", [0.0, 0.0, 0.0]),
    // PassengerProbe.java, 1.20.2, 1.20.4, 24w33a and 1.21.3.
    // The attachment components are floats. Keep their promoted values.
    // Creaking was probed separately in 1.21.5 and 1.21.6.
    ("minecraft:creaking", [0.0, 0.1875, 0.0]),
    ("minecraft:pig", [0.0, 0.1875, 0.0]),
    ("minecraft:chicken", [0.0, 0.1875, 0.0]),
    (
        "minecraft:zombified_piglin",
        [0.0, 0.1875 - 0.7_f32 as f64, 0.0],
    ),
    ("minecraft:pillager", [0.0, 0.1875 - 0.6_f32 as f64, 0.0]),
    ("minecraft:skeleton", [0.0, 0.1875 - 0.7_f32 as f64, 0.0]),
    ("minecraft:wither_skeleton", [0.0, -0.6875, 0.0]),
    ("minecraft:shulker", [0.0, 0.1875, 0.0]),
    ("minecraft:witch", [0.0, 0.1875, 0.0]),
    ("minecraft:allay", [0.0, 0.1875 + 0.04_f32 as f64, 0.0]),
    ("minecraft:strider", [0.0, 0.1875, 0.0]),
    ("minecraft:goat", [0.0, 0.1875, 0.0]),
    ("minecraft:enderman", [0.0, 0.1875, 0.0]),
    ("minecraft:cow", [0.0, 0.1875, 0.0]),
    ("minecraft:llama", [0.0, 0.1875, 0.0]),
    ("minecraft:wolf", [0.0, 0.1875, 0.0]),
    ("minecraft:parrot", [0.0, 0.1875, 0.0]),
    ("minecraft:glow_squid", [0.0, 0.1875, 0.0]),
];

/// PassengerProbe on 1.19.4 and 1.20.1 (DataVersions 3337 and 3465). These offsets are
/// doubles. In particular, a pillager and a skeleton sit at different heights.
pub(crate) fn legacy_minecart_seat(rider: &str) -> Option<[f64; 3]> {
    let y = match rider {
        "minecraft:pig" | "minecraft:chicken" | "minecraft:strider" | "minecraft:goat"
        | "minecraft:cow" | "minecraft:llama" | "minecraft:wolf" | "minecraft:parrot" => 0.14,
        "minecraft:zombified_piglin" | "minecraft:pillager" | "minecraft:witch" => -0.45,
        "minecraft:skeleton" | "minecraft:wither_skeleton" => -0.6,
        "minecraft:shulker" => 0.1875,
        "minecraft:allay" => 0.4,
        "minecraft:blaze"
        | "minecraft:villager"
        | "minecraft:enderman"
        | "minecraft:glow_squid" => 0.0,
        _ => return None,
    };
    Some([0.0, y, 0.0])
}

/// The pale-oak boat seat used by the decorated elevator.
///
/// Captured in vanilla 26.2 with `TraceCapture --spawn ...:ride`: after the
/// first vehicle tick a silverfish is pinned at the boat position plus exactly
/// 3/16 block on Y and remains there. The fixture's 192 saved pairs carry the
/// same offset once their source-world passenger positions are translated back
/// from the litematic region origin.
const PALE_OAK_BOAT_SEATS: &[(&str, [f64; 3])] = &[("minecraft:silverfish", [0.0, 0.1875, 0.0])];

/// Every entity kind this engine models, in one place.
///
/// The entity-side counterpart of [`register_all`]: one row per type, and a
/// type with no row is refused by name wherever it turns up. See
/// [`crate::entity_kind`] for what a row has to say and why.
///
/// Dimensions are the game's own (`tools/gametest/src/EntityDims.java`); the
/// cart column of `obstructs_a_cart` is measured in
/// `tools/gametest/captures/cart_body*.entities.log`.
pub fn entity_table() -> EntityTable {
    use crate::entity_kind::EntityMotion::{Frozen, Item, Minecart};
    let mut table = EntityTable::new();

    // --- minecarts ----------------------------------------------------------
    // Cart on cart: `cart_body` drops one onto another and it rests at
    // 1.699999988079071 — the lower cart's exact float top. The five cart-cart
    // goldens are the horizontal half of the same fact.
    for (name, seats) in [
        ("minecraft:minecart", MINECART_SEATS),
        ("minecraft:furnace_minecart", &[][..]),
        ("minecraft:chest_minecart", &[][..]),
        ("minecraft:hopper_minecart", &[][..]),
        ("minecraft:tnt_minecart", &[][..]),
    ] {
        table.add(EntityKind {
            name,
            width: CART_BOX.0,
            height: CART_BOX.1,
            obstructs_a_cart: true,
            motion: Minecart,
            seats,
        });
    }

    // --- item entities ------------------------------------------------------
    // `cart_body4`: an authored item on the rail, and a cart dropped on one,
    // both reproduce the empty control to the last digit.
    table.add(EntityKind {
        name: "minecraft:item",
        width: 0.25,
        height: 0.25,
        obstructs_a_cart: false,
        motion: Item,
        seats: &[],
    });

    // --- projectiles, frozen ------------------------------------------------
    // Every projectile measured is transparent to a cart, in both axes.
    //
    // Verified against the oracle in `fireball_reach.json`, which walks both
    // fireballs across a weighted plate's touch box and finds the edge exactly
    // where these widths put it: the dragon registers at 0.90 from centre and
    // not at 0.95, the small one at 0.55 and not at 0.65.
    for name in ["minecraft:dragon_fireball", "minecraft:fireball"] {
        table.add(EntityKind {
            name,
            width: 1.0,
            height: 1.0,
            obstructs_a_cart: false,
            motion: Frozen,
            seats: &[],
        });
    }
    table.add(EntityKind {
        name: "minecraft:small_fireball",
        width: 0.3125,
        height: 0.3125,
        obstructs_a_cart: false,
        motion: Frozen,
        seats: &[],
    });

    // PassengerProbe.java measures EntityType dimensions, positionRider and
    // canCollideWith on both the carrier and an unrelated cart. All these
    // adult riders obstruct the latter. Only mounted instances are supported.
    for (name, width, height) in [
        ("minecraft:pig", 0.9_f32, 0.9_f32),
        ("minecraft:chicken", 0.4, 0.7),
        ("minecraft:creaking", 0.9, 2.7),
        ("minecraft:zombified_piglin", 0.6, 1.95),
        ("minecraft:pillager", 0.6, 1.95),
        ("minecraft:skeleton", 0.6, 1.99),
        ("minecraft:wither_skeleton", 0.7, 2.4),
        ("minecraft:shulker", 1.0, 1.0),
        ("minecraft:allay", 0.35, 0.6),
        ("minecraft:strider", 0.9, 1.7),
        ("minecraft:goat", 0.9, 1.3),
        ("minecraft:enderman", 0.6, 2.9),
        ("minecraft:cow", 0.9, 1.4),
        ("minecraft:llama", 0.9, 1.87),
        ("minecraft:wolf", 0.6, 0.85),
        ("minecraft:parrot", 0.5, 0.9),
        ("minecraft:glow_squid", 0.8, 0.8),
    ] {
        table.add(EntityKind {
            name,
            width: f64::from(width),
            height: f64::from(height),
            obstructs_a_cart: true,
            motion: crate::entity_kind::EntityMotion::Passenger,
            seats: &[],
        });
    }

    // --- mobs, frozen -------------------------------------------------------
    // `EntityType.VILLAGER` is `sized(0.6F, 1.95F)`, and both literals are
    // **floats**: 0.6000000238418579 by 1.9500000476837158. Written as decimals
    // until a cart could stand on one, at which point the eighth decimal became
    // observable and wrong — `blaze_ride_ai` rests a cart on a villager at
    // exactly `2.950000047683716`, which is 1.0 + 1.95f and not 1.0 + 1.95.
    //
    // `cart_body2`: a furnace cart rolling east stops with its east face at
    // 6.199999988079071, which is the blaze's and the villager's west face to
    // the last bit.
    table.add(EntityKind {
        name: "minecraft:villager",
        width: 0.6_f32 as f64,
        height: 1.95_f32 as f64,
        obstructs_a_cart: true,
        motion: Frozen,
        seats: &[],
    });
    // `EntityType.WITCH` is `sized(0.6F, 1.95F)` — the villager's box. The
    // corpus summons one as an explosion's knockback target; the *type* still
    // registers Frozen, and the summoned instance carries ballistic physics.
    table.add(EntityKind {
        name: "minecraft:witch",
        width: 0.6_f32 as f64,
        height: 1.95_f32 as f64,
        obstructs_a_cart: true,
        motion: Frozen,
        seats: &[],
    });
    // The record 3x3 door's two riders. Registry says `sized(0.6F, 1.8F)`, and
    // `blaze_reach.entities.log` walks a blaze across a weighted plate's touch
    // box at twelve offsets and agrees at all twelve: clear at 1.76 and 11.24,
    // touching at 5.77 and 15.23, which bounds the half-width in (0.2925,
    // 0.3025). The four baby-villager offsets are the cross-check — a 0.49-wide
    // body reads clear at 17.81 and 27.19 and a blaze reads *touching*, so the
    // width cannot be the baby's.
    //
    // Height is bounded the same way by a plate two blocks up: a blaze with its
    // feet at 1.205 reaches it and one at 1.195 does not, so the height is in
    // (1.795, 1.805). `blaze_reach_villager_control.entities.log` is the
    // negative control — the same rig, a 1.95-tall villager, and *both* plates
    // fire. Written as the float the registry holds because the eighth decimal
    // is observable: in `blaze_ride_ai` a cart dropped onto a blaze settles at
    // exactly 1.0 + 1.7999999523162842.
    table.add(EntityKind {
        name: "minecraft:blaze",
        width: 0.6_f32 as f64,
        height: 1.8_f32 as f64,
        obstructs_a_cart: true,
        motion: Frozen,
        seats: &[],
    });

    // --- the two the vehicle predicate was rewritten for ---------------------
    // A boat is **not** a `LivingEntity` and stops a cart dead. Two independent
    // captures put a cart on top of one and it rests at y = 1.5625 on a boat at
    // 1.0 (`cart_body` id 11, `cart_body2` id 22) — a top of 0.5625 exactly. The
    // sideways half is `cart_body2` lane z = 7.5: a furnace cart driving east
    // stops at x = 5.322499990463257, whose east face is 5.322499990463257 +
    // 0.98f/2 = 5.8125, so the boat's west face is 6.5 − 0.6875 and the width is
    // 1.375. The registry agrees exactly: `sized(1.375F, 0.5625F)`. Both
    // literals are dyadic — 11/8 and 9/16 — so float and decimal cannot differ
    // here, unlike the mobs above.
    //
    // No seat: `blaze_ride` measured riders on a *minecart* only, and a boat is
    // the vehicle people actually ride. Until one is put under the oracle, a
    // passenger on a boat refuses.
    table.add(EntityKind {
        name: "minecraft:oak_boat",
        width: 1.375,
        height: 0.5625,
        obstructs_a_cart: true,
        motion: Frozen,
        seats: &[],
    });
    // Every boat wood uses AbstractBoat's 1.375 × 0.5625 box. The pale-oak
    // variant is registered separately because it is the measured carrier in
    // `Elevator Decorated.litematic`, including its silverfish seat.
    table.add(EntityKind {
        name: "minecraft:pale_oak_boat",
        width: 1.375,
        height: 0.5625,
        obstructs_a_cart: true,
        motion: Frozen,
        seats: PALE_OAK_BOAT_SEATS,
    });
    // Vanilla 26.2's registry reports `sized(0.4F, 0.3F)`. A furnace cart
    // driven into a no-AI silverfish stops flush at its 0.4f west face, so it
    // participates in the same measured cart-obstacle rule as the other mobs.
    table.add(EntityKind {
        name: "minecraft:silverfish",
        width: 0.4_f32 as f64,
        height: 0.3_f32 as f64,
        obstructs_a_cart: true,
        motion: Frozen,
        seats: &[],
    });
    // An armor stand **is** a `LivingEntity` and a cart falls straight through
    // it — the measurement that refutes "living is solid". `cart_body` drops a
    // cart from y = 3 onto a stand at y = 1 and it lands on the *floor* at 1.0,
    // not on the stand; `cart_body2` lane z = 10.5 drives a furnace cart at it
    // and the cart is still rolling (x = 5.7646, v = 0.0261) on the last tick,
    // where the boat lane one row over stopped dead. `ArmorStand.isPushable` is
    // overridden to `false` and it cannot be collided with, so vanilla's
    // `canBeCollidedWith() || isPushable()` says the same thing.
    //
    // The box is the game's own `sized(0.5F, 1.975F)`; 1.975f is
    // 1.9750000238418579 and is written as the float for the same reason the
    // mobs above are. Nothing measures it yet — a cart never touches it — but a
    // non-marker armor stand does trigger pressure plates
    // (`ArmorStand.isIgnoringBlockTriggers` returns `isMarker()`), so the box is
    // load-bearing the moment one stands on a plate.
    table.add(EntityKind {
        name: "minecraft:armor_stand",
        width: 0.5,
        height: 1.975_f32 as f64,
        obstructs_a_cart: false,
        motion: Frozen,
        seats: &[],
    });

    table
}

/// Register vanilla behaviour for every state currently in `registry`.
///
/// Returns the rules, which callers may keep to interrogate power or movability.
/// Any state whose block is not recognised is left unregistered on purpose; see the
/// module docs.
pub fn register_all(registry: &mut StateRegistry, table: &mut BehaviourTable) -> VanillaRules {
    register_all_at(registry, table, Pos::new(0, 0, 0))
}

/// As [`register_all`], for a build that sits at `origin` in the game's own
/// coordinates.
///
/// The only thing this changes is the iteration order of the `HashSet<BlockPos>`
/// in `updatePowerStrength`, which is a function of absolute position — so a
/// trace recorded where a build stands can only be reproduced by hashing the
/// positions it was recorded at.
pub fn register_all_at(
    registry: &mut StateRegistry,
    table: &mut BehaviourTable,
    origin: Pos,
) -> VanillaRules {
    // Two passes. The first classifies every state, because a piston's behaviour
    // needs to know which blocks are sticky and which emit power — facts about
    // *other* states that may not have been seen yet when it is reached.
    let raw_descriptors: Vec<(StateId, Arc<str>)> = (0..registry.len())
        .map(|i| StateId(i as u16))
        .filter_map(|id| registry.descriptor_arc(id).map(|d| (id, d)))
        .collect();
    let descriptors: Vec<(StateId, DescriptorRef<'_>)> = raw_descriptors
        .iter()
        .map(|(id, d)| (*id, DescriptorRef::parse(d)))
        .collect();

    let mut rules = VanillaRules {
        hash_origin: origin,
        ..VanillaRules::default()
    };
    for (id, descriptor) in &descriptors {
        match descriptor.name {
            n if CONSTANT_SOURCES.contains(&n) => {
                rules.powered.push(*id);
                rules.redstone_blocks.push(*id);
            }
            "minecraft:slime_block" => {
                rules.slime.push(*id);
            }
            "minecraft:honey_block" => rules.honey.push(*id),
            "minecraft:detector_rail" => rules.detector_rails.push(*id),
            n if container_slots(n).is_some() => {
                rules.containers.insert(*id, container_slots(n).unwrap());
                if n == "minecraft:crafter" {
                    rules.crafters.push(*id);
                }
                if n == "minecraft:hopper" {
                    rules.hoppers.push(*id);
                }
                if n == "minecraft:jukebox" {
                    rules.jukeboxes.push(*id);
                }
                if matches!(n, "minecraft:chest" | "minecraft:trapped_chest") {
                    rules.lidded_chests.push(*id);
                }
                if n == "minecraft:chest" || n == "minecraft:trapped_chest" {
                    if let (Some(half), Some(facing)) =
                        (descriptor.get("type"), descriptor.facing())
                    {
                        if half != "single" {
                            // `ChestBlock.getConnectedDirection`.
                            let partner = if half == "left" {
                                clockwise(facing)
                            } else {
                                clockwise(facing).opposite()
                            };
                            rules.chest_halves.insert(*id, (half == "right", partner));
                        }
                    }
                }
            }
            _ => {}
        }
        if IMMOVABLE.contains(&descriptor.name)
            || descriptor.name.ends_with("_hanging_sign")
            || is_shulker_box(descriptor.name)
        {
            rules.immovable.push(*id);
        }
        // Glazed terracotta is the whole of `PushReaction.PUSH_ONLY` in the
        // vanilla block list. Matched on the full suffix, not `_terracotta`,
        // which also names the sixteen ordinary dyed terracottas and the
        // undyed one — those are plain NORMAL blocks and pull like anything
        // else.
        if descriptor.name.ends_with("_glazed_terracotta") {
            rules.push_only.push(*id);
        }
        // `PistonBaseBlock.getPistonPushReaction` answers BLOCK while
        // EXTENDED: an extended piston base cannot be pushed, though a
        // retracted one can. The immovable list keys on block *name*, so this
        // state-dependent case needs saying separately — without it a slime
        // structure happily dragged an extended piston along, and a flying
        // machine performed a push the game refuses.
        if matches!(
            descriptor.name,
            "minecraft:piston" | "minecraft:sticky_piston"
        ) && descriptor.flag("extended")
        {
            rules.immovable.push(*id);
        }
        if is_full_cube(descriptor) {
            rules.full_cubes.push(*id);
        }
        if is_conductor(descriptor) {
            rules.conductors.push(*id);
        }
        match descriptor.name {
            "minecraft:water" => {
                let level = descriptor
                    .get("level")
                    .and_then(|l| l.parse().ok())
                    .unwrap_or(0);
                rules
                    .waters
                    .insert(*id, crate::fluid::WaterKind::from_level(level));
                rules.water_levels.insert(level, *id);
            }
            "minecraft:bubble_column" => {
                // A bubble column's fluid state is a full water source.
                rules.waters.insert(*id, crate::fluid::WaterKind::Source);
                rules
                    .bubbles
                    .insert(*id, descriptor.get("drag") == Some("true"));
            }
            // A comparator reads a cauldron's fill level directly: 0 when
            // empty, 1-3 for the layers of a water or powder-snow cauldron,
            // and a full 3 for lava, which has no partial states.
            n if n.ends_with("cauldron") => {
                let level = if n == "minecraft:lava_cauldron" {
                    3
                } else {
                    descriptor
                        .get("level")
                        .and_then(|l| l.parse().ok())
                        .unwrap_or(0)
                };
                rules.state_analog.insert(*id, level);
            }
            n if n.ends_with("copper_bulb") => {
                rules.state_analog.insert(*id, 15 * u8::from(descriptor.flag("lit")));
            }
            "minecraft:composter" => {
                let level = descriptor
                    .get("level")
                    .and_then(|l| l.parse().ok())
                    .unwrap_or(0);
                rules.state_analog.insert(*id, level);
            }
            _ => {
                if descriptor.get("waterlogged") == Some("true") {
                    rules.waters.insert(*id, crate::fluid::WaterKind::Source);
                }
            }
        }
        if descriptor.name == "minecraft:redstone_wire" {
            let power = descriptor
                .get("power")
                .and_then(|p| p.parse().ok())
                .unwrap_or(0);
            // Connection order matches Dir: North, South, West, East.
            let side = |key: &str| match descriptor.get(key) {
                Some("up") => crate::wire::WireSide::Up,
                Some("side") => crate::wire::WireSide::Side,
                _ => crate::wire::WireSide::None,
            };
            let sides = [side("north"), side("south"), side("west"), side("east")];
            rules.wires.insert(*id, (power, sides));
            let index = wire_shape_index(power, sides);
            if rules.wire_shapes.len() <= index {
                rules.wire_shapes.resize(index + 1, None);
            }
            rules.wire_shapes[index] = Some(*id);
        }
        // A powered diode, torch or observer is itself a source.
        let emits = match descriptor.name {
            "minecraft:repeater" | "minecraft:comparator" | "minecraft:observer" => {
                descriptor.flag("powered")
            }
            // A weighted plate carries `power`, not `powered`, and emits that
            // number rather than a flat 15 — see `analog_emission`.
            n if n.ends_with("_weighted_pressure_plate") || n == "minecraft:target" => {
                analog_power(descriptor).is_some_and(|power| power > 0)
            }
            n if n.ends_with("_button") || n.ends_with("_pressure_plate") => {
                descriptor.flag("powered")
            }
            // `DetectorRailBlock.getSignal` answers 15 whenever POWERED.
            "minecraft:detector_rail" => descriptor.flag("powered"),
            "minecraft:redstone_torch" | "minecraft:redstone_wall_torch" => descriptor.flag("lit"),
            "minecraft:lever" => descriptor.flag("powered"),
            "minecraft:jukebox" => descriptor.flag("has_record"),
            _ => false,
        };
        // `isSignalSource` is a property of the *block*, not of this state:
        // an unlit torch and an unpowered lever are still signal sources, and
        // dust connects to them either way.
        if matches!(
            descriptor.name,
            "minecraft:repeater"
                | "minecraft:comparator"
                | "minecraft:observer"
                | "minecraft:redstone_torch"
                | "minecraft:redstone_wall_torch"
                | "minecraft:lever"
                | "minecraft:redstone_block"
                | "minecraft:daylight_detector"
                | "minecraft:trapped_chest"
                | "minecraft:target"
                | "minecraft:jukebox"
                // Emitters that never emit in these builds and still matter,
                // because `shouldConnectTo` asks the block whether it is a
                // source and not whether it is emitting. Missing the hook cost
                // the 6x6 door its first divergence: dust that should have
                // faced north found nothing there, and the symmetry rule then
                // ran it east-west instead of north-south. The set is the
                // game's own answer for every block in the corpus.
                | "minecraft:tripwire_hook"
                | "minecraft:lightning_rod"
                // `DetectorRailBlock.isSignalSource` is true whatever POWERED
                // says, so dust turns to face one even while it is dark.
                | "minecraft:detector_rail"
                // `TestBlock.isSignalSource` is true in every mode — an
                // accept block only listens, but dust still turns to face it,
                // and lithium's lava machine relies on exactly that: a dust L
                // that reshaped away from the accept never delivers the
                // plate's pulse.
                | "minecraft:test_block"
        ) || is_button_or_plate(descriptor.name)
        {
            rules.signal_sources.push(*id);
        }
        if descriptor.name == "minecraft:repeater" {
            rules.repeaters.push(*id);
        }
        if descriptor.name.ends_with("_leaves") {
            let distance = descriptor
                .get("distance")
                .and_then(|d| d.parse().ok())
                .unwrap_or(7);
            rules.leaf_distance.insert(*id, distance);
        }
        // `BlockTags.LOGS` members answer 0, which is what pulls a nearby
        // leaf's distance down to 1.
        if descriptor.name.ends_with("_log")
            || descriptor.name.ends_with("_wood")
            || matches!(
                descriptor.name,
                "minecraft:crimson_stem"
                    | "minecraft:warped_stem"
                    | "minecraft:stripped_crimson_stem"
                    | "minecraft:stripped_warped_stem"
            )
            || descriptor.name.ends_with("_hyphae")
        {
            rules.logs.push(*id);
        }
        // `PushReaction.DESTROY`. Dust and torches are the ones that matter for
        // redstone: a piston pushing into them breaks them, and the break is a
        // power change the circuit has to hear about.
        if matches!(
            descriptor.name,
            "minecraft:redstone_wire"
                | "minecraft:redstone_torch"
                | "minecraft:redstone_wall_torch"
                | "minecraft:lever"
                | "minecraft:torch"
                | "minecraft:wall_torch"
                // `DiodeBlock` is `PushReaction.DESTROY`: a repeater or
                // comparator in a piston's way breaks, it does not ride along.
                // Carrying them inflates the push line — a honey slab reaching
                // down to a repeater collected two extra blocks, and a line of
                // thirteen is refused where vanilla's eleven goes through.
                | "minecraft:repeater"
                | "minecraft:comparator"
                // Both registrations name PushReaction.DESTROY in the 26.2
                // Blocks initialiser.
                | "minecraft:glow_lichen"
                | "minecraft:pumpkin"
        )
            // Doors are `PushReaction.DESTROY` — captured, not assumed. A
            // piston reaching either half breaks it, and the other half then
            // breaks for want of a partner (`Door::on_shape_update`). Oak and
            // iron alike, and a slime array carrying both halves at once fares
            // no better. `door_push.json` pins all five arrangements.
            //
            // `_trapdoor` does not end with `_door`, so trapdoors keep riding
            // pistons intact as `trapdoor_push.json` requires.
            || descriptor.name.ends_with("_door")
            // Shulker boxes register `PushReaction.DESTROY` in their block
            // properties (`Blocks` bytecode) — a piston breaks one, and the
            // break drops the box as an item that keeps its slots.
            || is_shulker_box(descriptor.name)
            || is_button_or_plate(descriptor.name)
        {
            rules.destroyed_by_push.push(*id);
        }
        if descriptor.name == "minecraft:observer" {
            if let Some(facing) = descriptor.facing() {
                rules.observer_facing.insert(*id, facing);
            }
        }
        if descriptor.name == "minecraft:scaffolding" {
            rules.scaffold_distances.insert(*id,
                descriptor.get("distance").and_then(|v| v.parse().ok()).unwrap_or(7));
        }
        // Scaffolding asks for a full support face, not a conductor or dust's
        // moving-piston approximation. Up-facing heads and closed top trapdoors
        // have a complete top face even though they are not full cubes.
        if (is_full_cube(descriptor) && !descriptor.name.ends_with("_leaves"))
            || descriptor.name == "minecraft:soul_sand"
            || (matches!(descriptor.name, "minecraft:piston" | "minecraft:sticky_piston")
                && descriptor.facing() == Some(Dir::Down))
            || (descriptor.name == "minecraft:piston_head" && descriptor.facing() == Some(Dir::Up))
            || (descriptor.name.ends_with("_slab") && descriptor.get("type") == Some("top"))
            || (descriptor.name.ends_with("_stairs") && descriptor.get("half") == Some("top"))
            || (descriptor.name.ends_with("_trapdoor") && descriptor.get("half") == Some("top")
                && !descriptor.flag("open"))
        {
            rules.scaffold_supports.push(*id);
        }
        // `canSurviveOn`: dust sits on, and climbs, anything with a sturdy top
        // face — full cubes, plus the top halves of slabs and stairs.
        //
        // A `moving_piston` counts. `MovingPistonBlock.getShape` asks the block
        // entity, which answers with the shape of the block it is carrying, so
        // dust rests on a block in motion as it did on the block itself. It is
        // deliberately not a full cube: `getConnectingSide` gates on the top
        // face and then picks UP or SIDE by the face pointing back at the wire,
        // and a carried block that has begun to move no longer fills that one.
        // Without this a wire beside a piston that starts moving drops the
        // connection entirely instead of lowering it from `up` to `side`.
        // An *extended* piston base is a 12/16 box pushed to the far side of
        // its facing, so its top face is a full square only when it faces down —
        // then the body fills the upper twelve sixteenths and the block's own
        // top is the box's top. Facing up the box stops at 12/16; facing
        // sideways the top is 1x0.75. Dust beside a piston that has just
        // extended downward keeps its connection because of this, dropping from
        // `up` to `side` rather than to `none`, since the box is still not a
        // full cube.
        let extended_base_facing_down = matches!(
            descriptor.name,
            "minecraft:piston" | "minecraft:sticky_piston"
        ) && descriptor.flag("extended")
            && descriptor.facing() == Some(Dir::Down);
        if is_full_cube(descriptor)
            || extended_base_facing_down
            || descriptor.name == "minecraft:moving_piston"
            || (descriptor.name.ends_with("_slab")
                && matches!(descriptor.get("type"), Some("top") | Some("double")))
            || (descriptor.name.ends_with("_stairs") && descriptor.get("half") == Some("top"))
        {
            rules.sturdy_up.push(*id);
        }
        if emits {
            rules.powered.push(*id);
            // HAS_RECORD survives the song. The live power lookup, shared
            // with comparators, returns 15 only while the music plays.
            if descriptor.name == "minecraft:jukebox" {
                rules.comparators.push(*id);
            }
            // An observer's pulse leaves through its back face only — and it
            // powers that block *strongly*, which a conductor then re-emits.
            if descriptor.name == "minecraft:observer" {
                if let Some(facing) = descriptor.facing() {
                    rules.emit_only.insert(*id, facing.opposite());
                    rules.strong_into.insert(*id, facing.opposite());
                }
            }
            // A diode emits in exactly one direction too. `DiodeBlock.getSignal`
            // answers only when the querying step equals `FACING`, which puts
            // the output on the *opposite* side (the input comes from
            // `pos.relative(FACING)`). Without this a powered repeater or
            // comparator lit dust on all six sides — invisible in every small
            // golden, and the reason the community doors' settle came out
            // fully powered.
            if matches!(
                descriptor.name,
                "minecraft:repeater" | "minecraft:comparator"
            ) {
                if let Some(facing) = descriptor.facing() {
                    rules.emit_only.insert(*id, facing.opposite());
                    rules.strong_into.insert(*id, facing.opposite());
                }
                if descriptor.name == "minecraft:comparator" {
                    rules.comparators.push(*id);
                }
            }
            // Plates strongly power their floor. A detector rail does the same:
            // `DetectorRailBlock.getDirectSignal` answers 15 only for
            // `Direction.UP`, i.e. only to the block beneath it. Captured in
            // `detector_strong.json`, where dust that touches the block under
            // the rail — and nothing else — reads 15. Neither block carries a
            // `face`, so Down is their only attachment.
            if descriptor.name.ends_with("_pressure_plate")
                || descriptor.name == "minecraft:detector_rail"
            {
                rules.strong_into.insert(*id, Dir::Down);
            }
            // A button strongly powers whatever it hangs on, in every one of
            // its orientations — `ButtonBlock.getDirectSignal` answers 15 for
            // `getConnectedDirection(state)`, the same `FaceAttachedHorizontal
            // DirectionalBlock` helper the lever uses. Captured across all six
            // in `button_strong.snbt`: a pressed button lights exactly one
            // lamp, the one beyond its support, and a glass support (not a
            // redstone conductor) relays nothing.
            //
            // This used to read `face == "floor"` only, so a wall or ceiling
            // button was not a strong source at all and no conductor ever
            // relayed it — `button_wall.json` / `button_ceiling.json`.
            if descriptor.name.ends_with("_button") {
                if let Some(attached) = lever_attachment(descriptor) {
                    rules.strong_into.insert(*id, attached);
                }
            }
            // A weighted plate emits its `power`, not 15.
            if let Some(power) = analog_power(descriptor) {
                rules.analog_emission.insert(*id, power);
            }
            // A lit torch powers every face but the one below it, and
            // strongly powers the block **above** — which is how a torch
            // under a solid block feeds dust sitting on that block, the
            // signal path a whole community door was missing.
            if matches!(
                descriptor.name,
                "minecraft:redstone_torch" | "minecraft:redstone_wall_torch"
            ) {
                // A torch powers everything around it *except the block it is
                // attached to* — `RedstoneTorchBlock.getSignal` excludes `UP`
                // for a standing torch, and `RedstoneWallTorchBlock`'s excludes
                // `FACING`, which is the wall behind it. Reading both as "not
                // downward" gave a wall torch the wrong exclusion twice over:
                // it powered its own support, and refused to power the block
                // below it.
                //
                // Powering its own support is self-defeating in the exact
                // sense — the torch then reads its support as lit and books a
                // tick to turn itself off, one vanilla never books.
                let support = if descriptor.name == "minecraft:redstone_wall_torch" {
                    descriptor.facing().map(Dir::opposite).unwrap_or(Dir::Down)
                } else {
                    Dir::Down
                };
                rules.emit_except.insert(*id, support);
                rules.strong_into.insert(*id, Dir::Up);
            }
            // A lever strongly powers the block it hangs on.
            if descriptor.name == "minecraft:lever" {
                if let Some(attached) = lever_attachment(descriptor) {
                    rules.strong_into.insert(*id, attached);
                }
            }
        }
        if matches!(
            descriptor.name,
            "minecraft:repeater" | "minecraft:comparator"
        ) {
            if let Some(facing) = descriptor.facing() {
                rules.diodes.insert(*id, facing);
            }
        }
        if matches!(
            descriptor.name,
            "minecraft:powered_rail" | "minecraft:activator_rail"
        ) {
            if let Some(shape) = descriptor
                .get("shape")
                .and_then(crate::minecart::RailShape::from_name)
            {
                rules.powered_rails.insert(
                    *id,
                    (
                        descriptor.name == "minecraft:activator_rail",
                        shape,
                        descriptor.flag("powered"),
                    ),
                );
            }
        }
    }

    // FenceBlock, IronBarsBlock and WallBlock all inspect the face of the
    // neighbour touching them. An open trapdoor has exactly one sturdy side.
    let walls = descriptors.iter().any(|(_, d)| d.name.ends_with("_wall"));
    let crosses = descriptors
        .iter()
        .any(|(_, d)| cross_kind(d.name).is_some());
    if walls || crosses {
        for (id, d) in &descriptors {
            let owned = d.to_owned();
            let n = d.name;
            let kind = cross_kind(n);
            // A pane directly above a wall covers exactly the arms it joins.
            let boxes = if kind.is_some() {
                crate::collision::Shape::from_descriptor(&owned).parts
            } else {
                crate::wall::boxes(&owned, is_full_cube(d))
            };
            let mut sturdy = 0;
            let mut gates = 0;
            let exception = n.ends_with("_leaves") || is_shulker_box(n)
                || matches!(n, "minecraft:barrier" | "minecraft:pumpkin" | "minecraft:carved_pumpkin"
                    | "minecraft:jack_o_lantern" | "minecraft:melon");
            for face in crate::wall::SIDES {
                let gate = n.ends_with("_fence_gate") && d.facing().is_some_and(|f|
                    matches!(f, Dir::North | Dir::South) != matches!(face, Dir::North | Dir::South));
                if gate {
                    gates |= 1 << face as u8;
                }
                if !exception && crate::wall::covers(&boxes, face, [0.; 2], [1.; 2]) {
                    sturdy |= 1 << face as u8;
                }
            }
            let pane = if n.ends_with("_wall") || kind == Some(CrossKind::Pane) {
                u8::MAX
            } else {
                sturdy
            };
            if crosses {
                let mut masks = [sturdy | gates; 3];
                masks[CrossKind::Pane as usize] = pane;
                // Only fences with the same wooden_fences tag connect.
                if let Some(kind) = kind {
                    masks[kind as usize] = u8::MAX;
                }
                rules.cross_connections.insert(*id, masks);
            }
            if !walls {
                continue;
            }
            if n.ends_with("_wall") && d.flag("up") { rules.wall_posts.push(*id); }
            if n == "minecraft:moving_piston" { rules.wall_moving.push(*id); }
            if matches!(n, "minecraft:torch" | "minecraft:soul_torch" | "minecraft:redstone_torch"
                | "minecraft:copper_torch" | "minecraft:tripwire" | "minecraft:cactus_flower")
                || n.ends_with("_sign") || n.ends_with("_banner") || n.ends_with("_pressure_plate") {
                rules.wall_post_override.push(*id);
            }
            rules.wall_coverage.insert(*id, crate::wall::bottom_cover(&boxes));
            rules.wall_boxes.insert(*id, boxes);
            rules.wall_connections.insert(*id, pane | gates);
        }
    }

    // Build the compact packed power/connection table once all rules are ready.
    rules.build_power_info(registry.len());

    // Behaviours only read the completed rules. Share that immutable table
    // instead of deep-cloning every map into every registered state.
    let rules = Arc::new(rules);

    // Second pass: register behaviour, resolving paired states through the
    // registry so a block can find its own opposite.
    let mut wall_families = HashMap::<String, Arc<[Option<StateId>; 162]>>::new();
    for (id, descriptor) in &descriptors {
        let name = descriptor.name;

        // Wire is the largest family (1,296 states) — check it first so it
        // skips the 60-element INERT scan on every wire state.
        if name == "minecraft:redstone_wire" {
            let power = descriptor
                .get("power")
                .and_then(|p| p.parse().ok())
                .unwrap_or(0);
            table.register_vanilla_wire(
                *id,
                crate::wire::Wire {
                    power_level: power,
                    rules: rules.clone(),
                },
            );
            continue;
        }

        if INERT.contains(&name) || is_shulker_box(name) {
            table.register_inert(*id, Inert::new("vanilla"));
            continue;
        }

        match name {
            "minecraft:repeater" => {
                let (Some(facing), Some(delay)) = (
                    descriptor.facing(),
                    descriptor.get("delay").and_then(|d| d.parse().ok()),
                ) else {
                    continue;
                };
                let Some(states) = powered_pair(registry, descriptor) else {
                    continue;
                };
                table.register_vanilla(
                    *id,
                    Box::new(Repeater {
                        facing,
                        delay,
                        powered: descriptor.flag("powered"),
                        states,
                        locked: descriptor.flag("locked"),
                        locked_twin: registry.get(&descriptor.with(
                            "locked",
                            if descriptor.flag("locked") {
                                "false"
                            } else {
                                "true"
                            },
                        )),
                        power: rules.clone(),
                    }),
                    0,
                );
            }
            "minecraft:comparator" => {
                let Some(facing) = descriptor.facing() else {
                    continue;
                };
                let Some(states) = powered_pair(registry, descriptor) else {
                    continue;
                };
                table.register_vanilla(
                    *id,
                    Box::new(Comparator {
                        facing,
                        powered: descriptor.flag("powered"),
                        mode: match descriptor.get("mode") {
                            Some("subtract") => ComparatorMode::Subtract,
                            _ => ComparatorMode::Compare,
                        },
                        states,
                        power: rules.clone(),
                    }),
                    FLAG_NO_SHAPE_UPDATE,
                );
            }
            "minecraft:observer" => {
                let Some(facing) = descriptor.facing() else {
                    continue;
                };
                let Some(states) = powered_pair(registry, descriptor) else {
                    continue;
                };
                table.register_vanilla(
                    *id,
                    Box::new(Observer {
                        facing,
                        powered: descriptor.flag("powered"),
                        states,
                    }),
                    FLAG_NO_NEIGHBOR | FLAG_HAS_ON_REMOVED,
                );
            }
            n if n.ends_with("_button") => {
                let Some(states) = powered_pair(registry, descriptor) else {
                    continue;
                };
                let Some(attached) = lever_attachment(descriptor) else {
                    continue;
                };
                table.register_vanilla(
                    *id,
                    Box::new(Button {
                        powered: descriptor.flag("powered"),
                        states,
                        // BlockSetType: the stone family presses for 20 game
                        // ticks, every wooden one for 30.
                        duration: if is_stone_button(n) { 20 } else { 30 },
                        attached,
                        power: rules.clone(),
                    }),
                    FLAG_NO_NEIGHBOR | FLAG_NO_SHAPE_UPDATE,
                );
            }
            "minecraft:redstone_lamp" => {
                let Some(states) = lit_pair(registry, descriptor) else {
                    continue;
                };
                table.register_vanilla(
                    *id,
                    Box::new(Lamp {
                        lit: descriptor.flag("lit"),
                        states,
                        power: rules.clone(),
                    }),
                    FLAG_NO_SHAPE_UPDATE,
                );
            }
            "minecraft:command_block" => {
                table.register_vanilla(
                    *id,
                    Box::new(CommandBlock {
                        power: rules.clone(),
                    }),
                    FLAG_NO_SHAPE_UPDATE,
                );
            }
            "minecraft:ice" => {
                let Some(water) = registry.get("minecraft:water[level=0]") else {
                    continue;
                };
                table.register_vanilla(
                    *id,
                    Box::new(Ice { water }),
                    FLAG_NO_NEIGHBOR | FLAG_NO_SHAPE_UPDATE,
                );
            }
            "minecraft:test_block" => {
                // A gametest structure's own assertion carrier. `accept`
                // latches to an engine-internal `fired=true` variant on its
                // first neighbour signal — see [`TestAccept`]. Other modes
                // are inert here: the start pulse is a harness's job, and
                // log/fail assert nothing an engine must model.
                if descriptor.get("mode") == Some("accept") && !descriptor.flag("fired") {
                    let Some(fired) = registry.get(&descriptor.with("fired", "true")) else {
                        continue;
                    };
                    table.register_vanilla(
                        *id,
                        Box::new(TestAccept {
                            fired,
                            power: rules.clone(),
                        }),
                        FLAG_NO_SHAPE_UPDATE,
                    );
                } else {
                    table.register_inert(*id, Inert::new("test_block"));
                }
            }
            n if n.contains("copper_bulb") => {
                let Some(states) = bulb_states(registry, descriptor) else {
                    continue;
                };
                table.register_vanilla(
                    *id,
                    Box::new(CopperBulb {
                        lit: descriptor.flag("lit"),
                        powered: descriptor.flag("powered"),
                        states,
                        power: rules.clone(),
                    }),
                    FLAG_NO_SHAPE_UPDATE,
                );
            }
            n if n.ends_with("_door") => {
                let Some(states) = trapdoor_pair(registry, descriptor) else {
                    continue;
                };
                // `half` says which way the other half lies. Anything else is
                // not a door state we can reason about, so leave it unregistered.
                let (other_half, partner_half) = match descriptor.get("half") {
                    Some("lower") => (Dir::Up, "upper"),
                    Some("upper") => (Dir::Down, "lower"),
                    _ => continue,
                };
                // Every state of *this* door block in the opposite half. Keyed
                // on the block name, so an oak door stacked on an iron one is
                // two broken halves rather than one tall door.
                let partner: std::sync::Arc<[StateId]> = descriptors
                    .iter()
                    .filter(|(_, d)| {
                        d.name == descriptor.name && d.get("half") == Some(partner_half)
                    })
                    .map(|(sid, _)| *sid)
                    .collect();
                table.register_vanilla(
                    *id,
                    Box::new(Door {
                        powered: descriptor.flag("powered"),
                        other_half,
                        states,
                        power: rules.clone(),
                        partner,
                    }),
                    0,
                );
            }
            // AbstractSkullBlock tracks the neighbour signal with the same
            // flag-2 write as a trapdoor, changing only the powered property.
            "minecraft:wither_skeleton_skull" if descriptor.get("powered").is_some() => {
                let Some(states) = powered_pair(registry, descriptor) else {
                    continue;
                };
                table.register_vanilla(
                    *id,
                    Box::new(Trapdoor {
                        powered: descriptor.flag("powered"),
                        states,
                        power: rules.clone(),
                    }),
                    FLAG_NO_SHAPE_UPDATE,
                );
            }
            // A fence gate's power response is a trapdoor's exactly: `open` and
            // `powered` written together, quietly, off the plain neighbour signal.
            n if n.ends_with("_fence_gate") => {
                let Some(states) = trapdoor_pair(registry, descriptor) else {
                    continue;
                };
                table.register_vanilla(
                    *id,
                    Box::new(Trapdoor {
                        powered: descriptor.flag("powered"),
                        states,
                        power: rules.clone(),
                    }),
                    FLAG_NO_SHAPE_UPDATE,
                );
            }
            n if n.ends_with("_trapdoor") => {
                let Some(states) = trapdoor_pair(registry, descriptor) else {
                    continue;
                };
                table.register_vanilla(
                    *id,
                    Box::new(Trapdoor {
                        powered: descriptor.flag("powered"),
                        states,
                        power: rules.clone(),
                    }),
                    FLAG_NO_SHAPE_UPDATE,
                );
            }
            // Weighted plates carry `power` rather than `powered`, so they must
            // be turned away *before* this arm — matching `_pressure_plate` and
            // then bailing out of `powered_pair` would consume them here and
            // starve the arm further down that actually handles them.
            n if n.ends_with("_pressure_plate") && !n.ends_with("_weighted_pressure_plate") => {
                let Some(states) = powered_pair(registry, descriptor) else {
                    continue;
                };
                table.register_vanilla(
                    *id,
                    Box::new(PressurePlate {
                        powered: descriptor.flag("powered"),
                        states,
                        // Only the stone family ignores items; every wooden
                        // plate is triggered by anything, dropped items too.
                        senses_items: !is_stone_button(n),
                        power: rules.clone(),
                    }),
                    FLAG_NO_NEIGHBOR | FLAG_NO_SHAPE_UPDATE,
                );
            }
            "minecraft:note_block" => {
                let Some(note) = descriptor.get("note").and_then(|n| n.parse::<u8>().ok()) else {
                    continue;
                };
                let Some(states) = powered_pair(registry, descriptor) else {
                    continue;
                };
                // The click target: same powered flag, next pitch, wrapping at 24.
                let next = (note + 1) % crate::components::NOTE_VALUES;
                let Some(cycled) = registry.get(&descriptor.with("note", &next.to_string())) else {
                    continue;
                };
                let instrument_states: Vec<(&'static str, StateId)> = ["harp", "basedrum", "snare"]
                    .into_iter()
                    .filter_map(|name| {
                        registry
                            .get(&descriptor.with("instrument", name))
                            .map(|state| (name, state))
                    })
                    .collect();
                let instrument = match descriptor.get("instrument") {
                    Some("basedrum") => "basedrum",
                    Some("snare") => "snare",
                    _ => "harp",
                };
                table.register_vanilla(
                    *id,
                    Box::new(NoteBlock {
                        powered: descriptor.flag("powered"),
                        states,
                        cycled,
                        instrument,
                        instrument_states,
                        power: rules.clone(),
                    }),
                    0,
                );
            }
            "minecraft:redstone_torch" => {
                let Some(states) = lit_pair(registry, descriptor) else {
                    continue;
                };
                table.register_vanilla(
                    *id,
                    Box::new(Torch {
                        attached: Dir::Down,
                        lit: descriptor.flag("lit"),
                        states,
                        power: rules.clone(),
                    }),
                    FLAG_NO_SHAPE_UPDATE | FLAG_HAS_ON_STATE_CHANGED,
                );
            }
            "minecraft:redstone_wall_torch" => {
                // A wall torch hangs off the block behind it, which is the opposite
                // of the way it faces.
                let Some(facing) = descriptor.facing() else {
                    continue;
                };
                let Some(states) = lit_pair(registry, descriptor) else {
                    continue;
                };
                table.register_vanilla(
                    *id,
                    Box::new(Torch {
                        attached: facing.opposite(),
                        lit: descriptor.flag("lit"),
                        states,
                        power: rules.clone(),
                    }),
                    FLAG_NO_SHAPE_UPDATE | FLAG_HAS_ON_STATE_CHANGED,
                );
            }
            n if cross_kind(n).is_some() => {
                let kind = cross_kind(n).unwrap();
                let sides = crate::wall::PROPERTIES.map(|p| descriptor.flag(p));
                let waterlogged = descriptor.flag("waterlogged");
                let toggled = std::array::from_fn(|i| {
                    let mut updated = sides;
                    updated[i] = !updated[i];
                    registry.get(&cross_state(descriptor, updated, waterlogged))
                });
                table.register_vanilla(
                    *id,
                    Box::new(CrossCollision {
                        kind,
                        sides,
                        toggled,
                        waterlogged,
                        rules: rules.clone(),
                    }),
                    FLAG_NO_NEIGHBOR,
                );
            }
            n if n.ends_with("_wall") => {
                let key = descriptor.with_values([("north", "none"), ("east", "none"),
                    ("south", "none"), ("west", "none"), ("up", "false")]);
                let family = wall_families.entry(key).or_insert_with(|| {
                    let mut family = [None; 162];
                    for a in 0..3 { for b in 0..3 { for c in 0..3 { for d in 0..3 {
                        for up in [false, true] {
                            let v = crate::wall::VALUES;
                            family[crate::wall::index([a,b,c,d],up)] = registry.get(&descriptor.with_values([
                                ("north",v[a as usize]), ("east",v[b as usize]), ("south",v[c as usize]),
                                ("west",v[d as usize]), ("up",if up { "true" } else { "false" })]));
                        }
                    }}}}
                    Arc::new(family)
                }).clone();
                table.register_vanilla(
                    *id,
                    Box::new(crate::wall::Wall {
                        sides: crate::wall::PROPERTIES.map(|p| crate::wall::VALUES.iter()
                            .position(|v| Some(*v) == descriptor.get(p)).unwrap_or(0) as u8),
                        waterlogged: descriptor.flag("waterlogged"), family, rules: rules.clone(),
                    }),
                    FLAG_NO_NEIGHBOR,
                );
            }
            "minecraft:scaffolding" => {
                let mut family = [None; 16];
                for distance in 0..=7 {
                    for bottom in [false, true] {
                        family[distance * 2 + usize::from(bottom)] = registry.get(
                            &descriptor.with_values([("distance", &distance.to_string()),
                                ("bottom", if bottom { "true" } else { "false" })]));
                    }
                }
                table.register_vanilla(
                    *id,
                    Box::new(crate::scaffolding::Scaffolding {
                        distance: descriptor.get("distance").and_then(|v| v.parse().ok()).unwrap_or(7),
                        waterlogged: descriptor.flag("waterlogged"), family, rules: rules.clone(),
                    }),
                    FLAG_NO_NEIGHBOR | FLAG_HAS_ON_STATE_CHANGED,
                );
            }
            n if n.ends_with("_leaves") => {
                let distance = descriptor
                    .get("distance")
                    .and_then(|d| d.parse().ok())
                    .unwrap_or(7u8);
                let mut family = [None; 8];
                // Interned, not looked up: a schematic holds only the
                // distances it was saved with, and the tick needs the whole
                // family to write into.
                for want in 1u8..=7 {
                    family[want as usize] = registry
                        .intern(&descriptor.with("distance", &want.to_string()))
                        .ok();
                }
                table.register_vanilla(
                    *id,
                    Box::new(crate::components::Leaves {
                        distance,
                        family,
                        rules: rules.clone(),
                    }),
                    FLAG_NO_NEIGHBOR,
                );
            }
            "minecraft:piston_head" => {
                let Some(facing) = descriptor.facing() else {
                    continue;
                };
                // `canSurvive` is `isFittingBase(base) || (base is MOVING_PISTON
                // with the same FACING)`. The second half is the whole point: a
                // base mid-retract *is* a moving_piston, and that is exactly
                // when the head still has to forward to it. Allowing only the
                // extended piston made the head go silent for the one dispatch
                // that decides whether the retract is heard.
                let bases: Vec<StateId> = descriptors
                    .iter()
                    .filter(|(_, d)| d.facing() == Some(facing))
                    .filter(|(_, d)| match d.name {
                        "minecraft:piston" | "minecraft:sticky_piston" => d.flag("extended"),
                        "minecraft:moving_piston" => true,
                        _ => false,
                    })
                    .map(|(id, _)| *id)
                    .collect();
                table.register_vanilla(
                    *id,
                    Box::new(crate::piston::PistonHead { bases, facing }),
                    FLAG_NO_SHAPE_UPDATE,
                );
            }
            "minecraft:piston" | "minecraft:sticky_piston" => {
                let Some(facing) = descriptor.facing() else {
                    continue;
                };
                let extended = descriptor.flag("extended");
                let Some(states) = extended_pair(registry, descriptor) else {
                    continue;
                };
                let kind = if name == "minecraft:sticky_piston" {
                    "sticky"
                } else {
                    "normal"
                };
                let head = registry
                    .get(&format!(
                        "minecraft:piston_head[facing={},short=false,type={kind}]",
                        face_name(facing),
                    ))
                    .unwrap_or(StateId::AIR);
                // Drawn, never placed: the arm the game shortens while the head
                // is beside its body.
                let head_short = registry
                    .get(&format!(
                        "minecraft:piston_head[facing={},short=true,type={kind}]",
                        face_name(facing),
                    ))
                    .unwrap_or(head);
                let moving = registry
                    .get(&format!(
                        "minecraft:moving_piston[facing={},type={}]",
                        face_name(facing),
                        if name == "minecraft:sticky_piston" {
                            "sticky"
                        } else {
                            "normal"
                        }
                    ))
                    .unwrap_or(StateId::AIR);
                // Pushed and pulled blocks always ride a type=normal placeholder,
                // whatever the piston's own type; see Piston::moving_block.
                let moving_block = registry
                    .get(&format!(
                        "minecraft:moving_piston[facing={},type=normal]",
                        face_name(facing)
                    ))
                    .unwrap_or(StateId::AIR);
                table.register_vanilla(
                    *id,
                    Box::new(Piston {
                        facing,
                        extended,
                        sticky: name == "minecraft:sticky_piston",
                        states,
                        head,
                        head_short,
                        moving,
                        moving_block,
                        power: rules.clone(),
                        movability: rules.clone(),
                    }),
                    FLAG_NO_SHAPE_UPDATE,
                );
            }
            "minecraft:creaking_heart" => {
                table.register_vanilla(
                    *id,
                    Box::new(crate::components::CreakingHeart),
                    FLAG_NO_NEIGHBOR | FLAG_NO_SHAPE_UPDATE | FLAG_HAS_ON_REMOVED,
                );
            }
            "minecraft:jukebox" => {
                table.register_vanilla(
                    *id,
                    Box::new(crate::components::Jukebox),
                    FLAG_NO_NEIGHBOR | FLAG_NO_SHAPE_UPDATE | FLAG_HAS_ON_REMOVED,
                );
            }
            "minecraft:hopper" => {
                let Some(facing) = descriptor.facing() else {
                    continue;
                };
                let Some(states) = enabled_pair(registry, descriptor) else {
                    continue;
                };
                table.register_vanilla(
                    *id,
                    Box::new(Hopper {
                        facing,
                        enabled: descriptor.get("enabled") != Some("false"),
                        states,
                        power: rules.clone(),
                    }),
                    FLAG_NO_SHAPE_UPDATE,
                );
            }
            // The decorated elevator uses this as a passive nine-slot
            // container and comparator source. Item routing and disabled slots
            // are modelled below; active recipe execution is deliberately not
            // claimed, so authored triggered/crafting states remain loud.
            "minecraft:crafter"
                if !descriptor.flag("triggered") && !descriptor.flag("crafting") =>
            {
                table.register_inert(*id, Inert::new("idle-crafter-container"));
            }
            "minecraft:dropper" | "minecraft:dispenser" => {
                let Some(facing) = descriptor.facing() else {
                    continue;
                };
                let Some(states) = triggered_pair(registry, descriptor) else {
                    continue;
                };
                table.register_vanilla(
                    *id,
                    Box::new(Dropper {
                        facing,
                        triggered: descriptor.flag("triggered"),
                        states,
                        dispenser: name == "minecraft:dispenser",
                        power: rules.clone(),
                    }),
                    FLAG_NO_SHAPE_UPDATE,
                );
            }
            "minecraft:lever" => {
                let Some(attached) = lever_attachment(descriptor) else {
                    continue;
                };
                let Some(states) = powered_pair(registry, descriptor) else {
                    continue;
                };
                table.register_vanilla(
                    *id,
                    Box::new(crate::components::Lever {
                        powered: descriptor.flag("powered"),
                        states,
                        attached,
                    }),
                    FLAG_NO_NEIGHBOR | FLAG_NO_SHAPE_UPDATE,
                );
            }
            "minecraft:rail" => {
                // Cart physics reads rails through the rail tables; the only
                // block behaviour a plain rail has is popping off a vanished
                // support.
                table.register_vanilla(
                    *id,
                    Box::new(crate::components::PlainRail {
                        power: rules.clone(),
                    }),
                    FLAG_NO_SHAPE_UPDATE,
                );
            }
            "minecraft:detector_rail" => {
                let Some(states) = powered_pair(registry, descriptor) else {
                    continue;
                };
                table.register_vanilla(
                    *id,
                    Box::new(crate::components::DetectorRail {
                        powered: descriptor.flag("powered"),
                        states,
                        power: rules.clone(),
                    }),
                    FLAG_NO_SHAPE_UPDATE,
                );
            }
            "minecraft:powered_rail" | "minecraft:activator_rail" => {
                let Some(shape) = descriptor
                    .get("shape")
                    .and_then(crate::minecart::RailShape::from_name)
                else {
                    continue;
                };
                let Some(states) = powered_pair(registry, descriptor) else {
                    continue;
                };
                table.register_vanilla(
                    *id,
                    Box::new(crate::minecart::PoweredRail {
                        block: if descriptor.name == "minecraft:activator_rail" {
                            "minecraft:activator_rail"
                        } else {
                            "minecraft:powered_rail"
                        },
                        shape,
                        powered: descriptor.flag("powered"),
                        states,
                        power: rules.clone(),
                    }),
                    FLAG_NO_SHAPE_UPDATE | FLAG_HAS_ON_STATE_CHANGED,
                );
            }
            "minecraft:water" => {
                let level = descriptor
                    .get("level")
                    .and_then(|l| l.parse().ok())
                    .unwrap_or(0);
                table.register_vanilla(
                    *id,
                    Box::new(crate::fluid::Water {
                        kind: crate::fluid::WaterKind::from_level(level),
                        rules: rules.clone(),
                    }),
                    FLAG_NO_SHAPE_UPDATE | FLAG_HAS_ON_STATE_CHANGED,
                );
            }
            // Bubble columns are inert as *blocks* here; their column-integrity
            // ticks are not modelled. Their water and their entity effects live
            // in the rules and the item physics.
            "minecraft:bubble_column" => {
                table.register_inert(*id, Inert::new("bubble_column"));
            }
            // Building material, checked only once every implemented block has
            // had its say. Order matters: `minecraft:piston_head` ends in
            // `_head` and a decoration family that ran first would claim it,
            // replacing a piston's arm with a brick and quietly breaking every
            // door in the corpus.
            // The blocks below have real vanilla behaviour, but every input
            // that could drive it is a player or a mob — and a headless door
            // simulation has neither. Each is registered only in the state
            // that is a *fixed point* under that absence; any other state is
            // left unregistered so the build fails loudly rather than quietly
            // simulating something the engine cannot actually reproduce.
            //
            // This covers the cauldron, the campfire, the lectern and unpressed
            // tripwire. It used to cover the weighted pressure plates too, on
            // the reasoning that nothing could stand on one. The record 3x3
            // door disproved that: its plates are pressed by *entities the
            // pistons move* — frozen fireballs — with no player anywhere. They
            // are now fully simulated, below.

            // A cauldron only fills or empties by hand or by weather. Its
            // `level` is read by a comparator and otherwise never moves.
            n if n.ends_with("cauldron") => {
                table.register_inert(*id, Inert::new("cauldron"));
            }
            // A campfire lights, smokes and cooks; none of that is redstone,
            // and nothing in a door can extinguish it.
            "minecraft:campfire" | "minecraft:soul_campfire" => {
                table.register_inert(*id, Inert::new("campfire"));
            }
            // A lectern pulses and feeds a comparator when a *player* turns a
            // page. With no book there is no page and no signal, ever.
            "minecraft:lectern" if !descriptor.flag("has_book") => {
                table.register_inert(*id, Inert::new("lectern"));
            }
            // Tripwire is pressed by entities intersecting it. An unpressed
            // string in an entity-free world stays unpressed.
            "minecraft:tripwire" => {
                let Some(states) = powered_pair(registry, descriptor) else {
                    continue;
                };
                table.register_vanilla(
                    *id,
                    Box::new(crate::components::TripWire {
                        attached: descriptor.flag("attached"),
                        powered: descriptor.flag("powered"),
                        states,
                    }),
                    FLAG_NO_NEIGHBOR | FLAG_NO_SHAPE_UPDATE,
                );
            }
            "minecraft:target" => {
                if let Some(off) = registry.get(&descriptor.with("power", "0")) {
                    table.register_vanilla(
                        *id,
                        Box::new(crate::components::Target { off }),
                        FLAG_NO_NEIGHBOR | FLAG_NO_SHAPE_UPDATE,
                    );
                }
            }
            // A weighted plate's `power` is the number of entities standing on
            // it — every entity type, items included
            // (`getEntitiesOfClass(Entity.class, ...)`). `maxWeight` is 15 for
            // the light plate and 150 for the heavy one, which is the whole
            // difference between them: light reads one per entity, heavy one
            // per ten. Captured in `weighted_plates.json`.
            "minecraft:light_weighted_pressure_plate"
            | "minecraft:heavy_weighted_pressure_plate" => {
                let Some(power) = analog_power(descriptor) else {
                    continue;
                };
                let mut states = Vec::with_capacity(16);
                for level in 0u8..16 {
                    let Some(state) = registry.get(&descriptor.with("power", &level.to_string()))
                    else {
                        break;
                    };
                    states.push(state);
                }
                if states.len() != 16 {
                    continue;
                }
                table.register_vanilla(
                    *id,
                    Box::new(crate::components::WeightedPlate {
                        power,
                        max_weight: if descriptor.name == "minecraft:heavy_weighted_pressure_plate"
                        {
                            150
                        } else {
                            15
                        },
                        states,
                    }),
                    FLAG_NO_NEIGHBOR | FLAG_NO_SHAPE_UPDATE,
                );
            }
            n if n.ends_with("_concrete_powder") => {
                table.register_vanilla(
                    *id,
                    Box::new(crate::sim::falling::ConcretePowder),
                    FLAG_NO_NEIGHBOR | FLAG_HAS_ON_STATE_CHANGED,
                );
            }
            n if decor_kind(n).is_some() => {
                table.register_inert(*id, Inert::new("material"));
            }
            // Anything else stays unregistered, and will be named in the report.
            _ => {}
        }
    }

    (*rules).clone()
}

/// How many inventory slots a container block has.
///
/// Sizes are the block entities' declared container sizes (`BarrelBlockEntity`
/// and `ChestBlockEntity` are 27, `HopperBlockEntity` 5, `DispenserBlockEntity`
/// 9). Hoppers, droppers and dispensers appear here so their inventories load,
/// even though their behaviours are not implemented yet — they stay
/// unregistered and loud until they are.
pub fn container_slots(name: &str) -> Option<u32> {
    match name {
        "minecraft:barrel" | "minecraft:chest" | "minecraft:trapped_chest" => Some(27),
        n if is_shulker_box(n) => Some(27),
        "minecraft:hopper" => Some(5),
        "minecraft:jukebox" => Some(1),
        "minecraft:dropper" | "minecraft:dispenser" | "minecraft:crafter" => Some(9),
        // A furnace is comparator-readable, so it needs its slot count even
        // though its smelting is not modelled — registering it inert without
        // this would silently read every furnace as empty.
        "minecraft:furnace" | "minecraft:blast_furnace" | "minecraft:smoker" => Some(3),
        _ => None,
    }
}

/// Whether a block state conducts redstone (`isRedstoneConductor`).
///
/// `BlockBehaviour.Properties` defaults the predicate to
/// `state.blocksMotion() && state.isCollisionShapeFullBlock(...)` — so a solid
/// block conducts unless its registration overrides it. The exclusions below
/// are exactly the blocks whose registration calls `isRedstoneConductor`,
/// read off `Blocks`' static initialiser in the 26.2 server jar. Slime and
/// honey call `noOcclusion` and no more: occlusion is a lighting concern, and
/// slime's collision box is a full cube, so slime conducts (which the flying
/// machine capture independently shows) while honey's inset box does not.
///
/// Two blocks used to be listed here on the assumption that emitting a signal
/// implies not conducting one. It does not — `TARGET` and `REDSTONE_LAMP`
/// register with no override at all, and the vault door turns a torch off by
/// strongly powering the target block the torch stands on.
fn is_conductor(descriptor: &DescriptorRef<'_>) -> bool {
    // Soul sand overrides the default predicate despite its 14/16
    // collision box. A weighted plate above it can quasi-power a piston
    // two cells below the sand. Measured with BlockState.isRedstoneConductor.
    if descriptor.name == "minecraft:soul_sand" {
        return true;
    }
    // All copper bulbs register isRedstoneConductor = never. A lever
    // attached to one cannot strongly power a piston through it.
    if !is_full_cube(descriptor) || descriptor.name.ends_with("copper_bulb") {
        return false;
    }
    !matches!(
        descriptor.name,
        "minecraft:glass"
            | "minecraft:white_stained_glass"
            | "minecraft:sea_lantern"
            | "minecraft:redstone_block"
            | "minecraft:observer"
            // Honey's collision shape is inset, so it fails the default
            // predicate rather than overriding it.
            | "minecraft:honey_block"
            // `leavesProperties` and `pistonProperties` both call
            // `isRedstoneConductor`. A piston base is a full *collision* cube
            // when retracted, but declares itself no conductor — which is why
            // an observer's strong power once leaked through one into a door's
            // dust line.
            | "minecraft:oak_leaves"
            | "minecraft:piston"
            | "minecraft:sticky_piston"
    )
    // The rest of the same families: every stained glass, tinted glass, the
    // ices and every leaf. Generalising the entries above rather than adding
    // new judgement — `glass`, `white_stained_glass`, `sea_lantern` and
    // `oak_leaves` were each read off a capture, and their siblings share the
    // registration that produced them.
    && decor_kind(descriptor.name) != Some(Decor::Glassy)
}

/// Whether a block state is a full collision cube.
///
/// Drives hopper-suction blocking and item-entity collision. Everything
/// registered defaults to a full cube except the shapes that plainly are not;
/// chests and hoppers are close-but-not-full and count as not-full, which
/// matches `isCollisionShapeFullBlock` for suction. An extended piston base is
/// not a full cube; a retracted one is.
fn is_full_cube(descriptor: &DescriptorRef<'_>) -> bool {
    match descriptor.name {
        "minecraft:air" | "minecraft:light" | "minecraft:water" | "minecraft:lava"
        | "minecraft:bubble_column" => false,
        // Soul sand's collision column tops at 14/16: not a full cube, so it
        // it does not block hopper suction (isCollisionShapeFullBlock).
        "minecraft:soul_sand" | "minecraft:cobweb" => false,
        "minecraft:rail"
        | "minecraft:powered_rail"
        | "minecraft:detector_rail"
        | "minecraft:activator_rail" => false,
        "minecraft:birch_wall_sign"
        | "minecraft:player_wall_head"
        | "minecraft:lightning_rod"
        | "minecraft:tripwire_hook"
        | "minecraft:composter" => false,
        // A slab is a full cube only when doubled.
        n if n.ends_with("_slab") => descriptor.get("type") == Some("double"),
        // A trapdoor is a 3/16 plate whatever its pose: never a full cube, so
        // it neither conducts nor blocks hopper suction. A door is the same
        // 3/16 slice stood upright, and getting this wrong would route redstone
        // through the door leaf as if it were a solid block.
        n if n.ends_with("_trapdoor") || n.ends_with("_door") => false,
        // Hollow, low or flat: a cauldron's basin, a campfire's logs, a
        // lectern's desk, a plate and a string. None is a full collision cube,
        // so none conducts and none blocks a hopper.
        n if n.ends_with("cauldron") => false,
        "minecraft:campfire"
        | "minecraft:soul_campfire"
        | "minecraft:lectern"
        | "minecraft:tripwire" => false,
        n if n.ends_with("_pressure_plate") || n.ends_with("_button") => false,
        "minecraft:redstone_wire"
        | "minecraft:redstone_torch"
        | "minecraft:redstone_wall_torch"
        | "minecraft:repeater"
        | "minecraft:comparator"
        | "minecraft:lever"
        | "minecraft:chest"
        | "minecraft:trapped_chest"
        | "minecraft:hopper"
        | "minecraft:piston_head"
        | "minecraft:moving_piston" => false,
        "minecraft:piston" | "minecraft:sticky_piston" => !descriptor.flag("extended"),
        // Building material whose shape is not a full cell — walls, fences,
        // panes, stairs, carpets. They must not conduct and must not block a
        // hopper, which both follow from answering false here.
        n if decor_kind(n) == Some(Decor::Partial) => false,
        _ => true,
    }
}

/// Collision and friction tables for item physics, indexed by `StateId`.
///
/// Friction is `Block.getFriction` from the `Blocks` static initialiser: 0.6
/// default, slime 0.8, ice/packed/frosted 0.98, blue ice 0.989. The third
/// table is each solid state's collision-box height (soul sand tops at 14/16;
/// everything else solid is a full cube here). The fourth marks cobwebs,
/// whose `entityInside` sets the stuck-speed multiplier.
pub fn physics_tables(registry: &StateRegistry) -> (Vec<bool>, Vec<f32>, Vec<f32>, Vec<bool>) {
    let descriptors = parsed_descriptors(registry);
    physics_tables_from(&descriptors)
}

fn parsed_descriptors(registry: &StateRegistry) -> Vec<Option<DescriptorRef<'_>>> {
    (0..registry.len())
        .map(|index| {
            registry
                .descriptor(StateId(index as u16))
                .map(DescriptorRef::parse)
        })
        .collect()
}

fn physics_tables_from(
    descriptors: &[Option<DescriptorRef<'_>>],
) -> (Vec<bool>, Vec<f32>, Vec<f32>, Vec<bool>) {
    let mut solidity = Vec::with_capacity(descriptors.len());
    let mut frictions = Vec::with_capacity(descriptors.len());
    let mut heights = Vec::with_capacity(descriptors.len());
    let mut webs = Vec::with_capacity(descriptors.len());
    for descriptor in descriptors {
        let (solid, friction, height, web) = match descriptor {
            None => (false, 0.6, 1.0, false),
            Some(d) => {
                let friction = match d.name {
                    "minecraft:slime_block" => 0.8,
                    "minecraft:ice" | "minecraft:packed_ice" | "minecraft:frosted_ice" => 0.98,
                    "minecraft:blue_ice" => 0.989,
                    _ => 0.6,
                };
                match d.name {
                    "minecraft:soul_sand" => (true, friction, 0.875, false),
                    "minecraft:cobweb" => (false, friction, 1.0, true),
                    "minecraft:piston" | "minecraft:sticky_piston" => (true, friction, 1.0, false),
                    n if n.ends_with("_carpet") || n == "minecraft:moss_carpet" => {
                        (true, friction, 0.0625, false)
                    }
                    n if n.ends_with("_trapdoor")
                        && d.get("half") == Some("top")
                        && d.get("open") == Some("false") =>
                    {
                        (true, friction, 1.0, false)
                    }
                    "minecraft:hopper" => (true, friction, 0.6875, false),
                    _ => (is_full_cube(d), friction, 1.0, false),
                }
            }
        };
        solidity.push(solid);
        frictions.push(friction);
        heights.push(height);
        webs.push(web);
    }
    (solidity, frictions, heights, webs)
}

/// Fluid tables for item physics, indexed by `StateId`: the water in each
/// state and whether it is a bubble column (`Some(drag_down)`).
pub fn fluid_tables(
    registry: &StateRegistry,
) -> (Vec<Option<crate::fluid::WaterKind>>, Vec<Option<bool>>) {
    let descriptors = parsed_descriptors(registry);
    fluid_tables_from(&descriptors)
}

fn fluid_tables_from(
    descriptors: &[Option<DescriptorRef<'_>>],
) -> (Vec<Option<crate::fluid::WaterKind>>, Vec<Option<bool>>) {
    let mut water_kinds = Vec::with_capacity(descriptors.len());
    let mut bubble_kinds = Vec::with_capacity(descriptors.len());
    for descriptor in descriptors {
        let (water, bubble) = match descriptor {
            None => (None, None),
            Some(d) => match d.name {
                "minecraft:water" => {
                    let level = d.get("level").and_then(|l| l.parse().ok()).unwrap_or(0);
                    (Some(crate::fluid::WaterKind::from_level(level)), None)
                }
                "minecraft:bubble_column" => (
                    Some(crate::fluid::WaterKind::Source),
                    Some(d.get("drag") == Some("true")),
                ),
                _ if d.get("waterlogged") == Some("true") => {
                    (Some(crate::fluid::WaterKind::Source), None)
                }
                _ => (None, None),
            },
        };
        water_kinds.push(water);
        bubble_kinds.push(bubble);
    }
    (water_kinds, bubble_kinds)
}

/// Lava per state, indexed by `StateId` — the lava analog of
/// [`fluid_tables`], separate because most wiring recipes never need it.
/// Lava reuses the water-kind vocabulary: source / flowing(n) / falling is
/// a property of the level, not the material.
pub fn lava_table(registry: &StateRegistry) -> Vec<Option<crate::fluid::WaterKind>> {
    let descriptors = parsed_descriptors(registry);
    lava_table_from(&descriptors)
}

fn lava_table_from(descriptors: &[Option<DescriptorRef<'_>>]) -> Vec<Option<crate::fluid::WaterKind>> {
    let mut lava_kinds = Vec::with_capacity(descriptors.len());
    for descriptor in descriptors {
        lava_kinds.push(match descriptor {
            Some(d) if d.name == "minecraft:lava" => {
                let level = d.get("level").and_then(|l| l.parse().ok()).unwrap_or(0);
                Some(crate::fluid::WaterKind::from_level(level))
            }
            _ => None,
        });
    }
    lava_kinds
}

/// All construction-time physics tables, parsing each descriptor once.
///
/// The nested tuples are the values returned by [`physics_tables`],
/// [`fluid_tables`], [`lava_table`] and [`rail_tables`], in that order.
pub fn environment_tables(
    registry: &StateRegistry,
) -> (
    (Vec<bool>, Vec<f32>, Vec<f32>, Vec<bool>),
    (Vec<Option<crate::fluid::WaterKind>>, Vec<Option<bool>>),
    Vec<Option<crate::fluid::WaterKind>>,
    (Vec<Option<crate::minecart::Rail>>, Vec<bool>),
) {
    let descriptors = parsed_descriptors(registry);
    (
        physics_tables_from(&descriptors),
        fluid_tables_from(&descriptors),
        lava_table_from(&descriptors),
        rail_tables_from(&descriptors),
    )
}

/// Whether a block is a button or a pressure plate of any material. Both are
/// signal sources whatever their state, and both are `PushReaction.DESTROY`.
fn is_button_or_plate(name: &str) -> bool {
    name.ends_with("_button") || name.ends_with("_pressure_plate")
}

/// The `power` property of an analog emitter.
fn analog_power(descriptor: &DescriptorRef<'_>) -> Option<u8> {
    if !descriptor.name.ends_with("_weighted_pressure_plate") && descriptor.name != "minecraft:target" {
        return None;
    }
    descriptor.get("power").and_then(|p| p.parse().ok())
}

/// Whether a button or pressure plate belongs to the *stone* `BlockSetType`
/// rather than a wooden one. Stone presses for 20 game ticks and its plate
/// ignores dropped items; wood presses for 30 and senses anything.
fn is_stone_button(name: &str) -> bool {
    matches!(
        name,
        "minecraft:stone_button"
            | "minecraft:polished_blackstone_button"
            | "minecraft:stone_pressure_plate"
            | "minecraft:polished_blackstone_pressure_plate"
    )
}

/// The direction from a lever or button to its support block —
/// `FaceAttachedHorizontalDirectionalBlock.getConnectedDirection` inverted.
/// Both blocks strongly power exactly this neighbour, captured for the lever in
/// `lever_lamp.json` and for the button in all six orientations by
/// `button_strong.snbt` (`button_wall.json`, `button_ceiling.json`).
fn lever_attachment(descriptor: &DescriptorRef<'_>) -> Option<Dir> {
    match descriptor.get("face") {
        Some("floor") => Some(Dir::Down),
        Some("ceiling") => Some(Dir::Up),
        _ => descriptor.facing().map(Dir::opposite),
    }
}

/// Whether a block descriptor is a full collision cube — `isCollisionShapeFullBlock`
/// against an empty world, which is what `StructureTemplate.addToLists` uses to
/// decide a placed block's update-pass group.
pub fn is_collision_full_cube(descriptor: &str) -> bool {
    is_full_cube(&DescriptorRef::parse(descriptor))
}

/// Whether a block's shape depends on its surroundings (`hasDynamicShape`).
///
/// Only the shulker box in this corpus, and it carries a block entity anyway,
/// so the distinction never changes a group.
pub fn has_dynamic_shape(descriptor: &str) -> bool {
    let name = descriptor.split('[').next().unwrap_or(descriptor);
    is_shulker_box(name)
}

/// Whether a block is a shulker box — any of the sixteen dye colours or the
/// undyed `minecraft:shulker_box`.
fn is_shulker_box(name: &str) -> bool {
    name.ends_with("_shulker_box") || name == "minecraft:shulker_box"
}

/// Check a loaded container before settle can trigger its dispenser.
///
/// A thrown egg can hatch even when the dispenser points straight into a
/// target. The 1.20.x captures show an eight-tick signal and occasional
/// chicks at the impact point. Ejecting an item would miss both effects.
/// Eggs in droppers and other containers are ordinary inventory items.
pub fn validate_dispenser_contents(
    world: &World,
    states: &StateRegistry,
    pos: Pos,
    stacks: &[crate::ItemStack],
) -> Result<(), String> {
    validate_dispenser_contents_for_version(world, states, pos, stacks, None)
}

/// Validate a dispenser with its save version. Only horizontal launch into
/// an adjacent target has a measured trajectory, impact and hatch lifecycle.
pub fn validate_dispenser_contents_for_version(
    world: &World,
    states: &StateRegistry,
    pos: Pos,
    stacks: &[crate::ItemStack],
    version: Option<i32>,
) -> Result<(), String> {
    let dispenser = DescriptorRef::parse(states.descriptor(world.get(pos)).unwrap_or_default());
    if dispenser.name != "minecraft:dispenser" {
        return Ok(());
    }
    let target = dispenser.facing().map(|d| pos.offset(d)).filter(|&front| {
        let block = states.descriptor(world.get(front)).unwrap_or_default();
        DescriptorRef::parse(block).name == "minecraft:target"
    });
    for stack in stacks {
        if stack.count == 0 || !is_projectile_egg(&stack.id) {
            continue;
        }
        if target.is_some() && dispenser.facing().is_some_and(|d| d.axis() != 1)
            && matches!(stack.id.as_str(), "egg" | "minecraft:egg")
            && measured_egg_version(version)
        {
            continue;
        }
        let detail = target.map(|front| format!(" facing an adjacent target at {front:?}"))
            .unwrap_or_default();
        return Err(format!(
            "dispenser at {pos:?}{detail} holds {} in slot {}. Egg projectiles and hatching \
             require plain eggs, a horizontal launch directly into a target and measured DataVersion \
             3465, 3578, 3700 or 4058 (got {version:?})",
            stack.id, stack.slot
        ));
    }
    Ok(())
}

pub(crate) fn is_projectile_egg(id: &str) -> bool {
    let item = id.split('[').next().unwrap_or_default();
    matches!(item.strip_prefix("minecraft:").unwrap_or(item), "egg" | "blue_egg" | "brown_egg")
}

pub(crate) fn measured_egg_version(version: Option<i32>) -> bool {
    matches!(version, Some(3465 | 3578 | 3700 | 4058))
}

/// What a **dispenser** does with a bucket in its slot.
///
/// Vanilla splits the bucket family in two (`DispenseItemBehavior`'s static
/// registration, `$3` and `$4`): every *filled* bucket empties its contents
/// into the cell in front, and the *empty* bucket picks a placeable block back
/// up. Both are measured end to end — `bucket_dispense.json` and
/// `bucket_pickup.json`, five and six lanes, both directions on the same
/// geometry — and both leave the dispenser holding the other half of the pair.
///
/// The third arm is why this is a table and not an `if`. `$3` is registered for
/// ten items, and seven of them are mob buckets whose `emptyContents` *also*
/// spawns a mob. That is not measured, and the default eject is not what
/// vanilla does with them, so they are named rather than approximated.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BucketDispense {
    /// A filled bucket. `emptyContents` writes `block` into the front cell —
    /// `SolidBucketItem` gates on `isEmptyBlock` (strictly air) and writes with
    /// flags 3, so the landing block hands out ordinary neighbour updates and
    /// an observer watching that cell pulses two ticks later. The dispenser is
    /// left holding `minecraft:bucket`.
    ///
    /// A non-air front cell is *not* a refusal: `emptyContents` returns false
    /// and `$3` falls through to `DefaultDispenseItemBehavior`, ejecting the
    /// filled bucket as an item entity. Lane `z=6` of `bucket_dispense.json`
    /// is that case — the slot empties and no block changes.
    Empties {
        /// The block state the contents become.
        block: &'static str,
    },
    /// The empty bucket. `BucketPickup.pickupBlock` on the front cell, then the
    /// same `consumeWithRemainder`. See [`bucket_pickup`] for what the front
    /// cell may be.
    Fills,
    /// Vanilla gives this bucket a dispense behaviour this engine has not
    /// measured. Refused by name at dispense time: falling through to the
    /// default eject would be a plausible, wrong answer.
    Unmeasured,
}

/// [`BucketDispense`] for an item id, or `None` for an item vanilla gives no
/// bucket behaviour at all (`minecraft:milk_bucket` is the one that looks like
/// it should and does not — it appears nowhere in `DispenseItemBehavior`).
pub fn bucket_dispense(item: &str) -> Option<BucketDispense> {
    let name = item.split('[').next().unwrap_or(item);
    Some(match name {
        // `bucket_dispense.json` tick 13: lanes z=0 and z=8.
        "minecraft:powder_snow_bucket" => {
            BucketDispense::Empties { block: "minecraft:powder_snow" }
        }
        // Lane z=2. `level=0` — a source, not flowing.
        "minecraft:water_bucket" => BucketDispense::Empties { block: "minecraft:water[level=0]" },
        // Lane z=4.
        "minecraft:lava_bucket" => BucketDispense::Empties { block: "minecraft:lava[level=0]" },
        // `bucket_pickup.json` tick 13, all six lanes.
        "minecraft:bucket" => BucketDispense::Fills,
        // `MobBucketItem.emptyContents` places the fluid *and* spawns the mob
        // it carries. The block half would be easy; the entity half is a whole
        // subsystem, so the pair is refused rather than half-modelled.
        "minecraft:cod_bucket"
        | "minecraft:salmon_bucket"
        | "minecraft:pufferfish_bucket"
        | "minecraft:tropical_fish_bucket"
        | "minecraft:axolotl_bucket"
        | "minecraft:tadpole_bucket"
        // Registered alongside them in `$3`'s item list and equally unmeasured.
        | "minecraft:sulfur_cube_bucket" => BucketDispense::Unmeasured,
        _ => return None,
    })
}

/// What the **empty** bucket finds in the cell in front of the dispenser.
///
/// Exactly four types implement `BucketPickup` in 26.2 — `LiquidBlock`,
/// `PowderSnowBlock`, `BubbleColumnBlock` and every `SimpleWaterloggedBlock`.
/// Cauldrons do **not**, which is worth stating because they used to and a
/// remembered rule would have added them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BucketPickupOutcome {
    /// `pickupBlock` writes air (flags 11 — neighbour updates included, so the
    /// observers fire) and yields this item.
    Yields(&'static str),
    /// A `BucketPickup` whose pickup this engine has not measured. Named, not
    /// guessed.
    Unmeasured,
    /// Not a pickup: `$4` falls through to `DefaultDispenseItemBehavior` and
    /// the empty bucket is ejected as an item entity. Lane `z=6` of
    /// `bucket_pickup.json` — an air front cell — is that case.
    Ejects,
}

/// [`BucketPickupOutcome`] for the block state in front of the dispenser.
pub fn bucket_pickup(descriptor: &str) -> BucketPickupOutcome {
    let name = descriptor.split('[').next().unwrap_or(descriptor);
    match name {
        // `bucket_pickup.json` lanes z=0, z=8, z=10.
        "minecraft:powder_snow" => BucketPickupOutcome::Yields("minecraft:powder_snow_bucket"),
        // Lanes z=2 and z=4. `LiquidBlock.pickupBlock` yields a bucket only for
        // `level=0`; for a flowing level it returns an empty stack and the
        // bucket is ejected instead. That fall-through is legible in the
        // bytecode but no capture of ours exercises it, so it is refused.
        "minecraft:water" if descriptor.contains("level=0") => {
            BucketPickupOutcome::Yields("minecraft:water_bucket")
        }
        "minecraft:lava" if descriptor.contains("level=0") => {
            BucketPickupOutcome::Yields("minecraft:lava_bucket")
        }
        "minecraft:water" | "minecraft:lava" | "minecraft:bubble_column" => {
            BucketPickupOutcome::Unmeasured
        }
        // `SimpleWaterloggedBlock.pickupBlock` drains the block rather than
        // removing it, and re-checks `canSurvive` afterwards. Unmeasured.
        // `waterlogged=false` is a plain empty return and ejects, which is the
        // measured shape.
        _ if descriptor.contains("waterlogged=true") => BucketPickupOutcome::Unmeasured,
        _ => BucketPickupOutcome::Ejects,
    }
}

/// Every block state a dispenser could have to write because it holds `item`.
///
/// Behaviours bind to *interned* states, so a block a dispenser can produce out
/// of an item has to be in the registry before the behaviour table is built —
/// it is by definition not in the build's own palette. Every loader performs
/// this pre-intern; it lives here so the three of them cannot drift.
pub fn dispensable_states(item: &str) -> Vec<String> {
    let name = item.split('[').next().unwrap_or(item);
    if is_shulker_box(name) {
        return ["up", "down", "north", "south", "west", "east"]
            .iter()
            .map(|facing| format!("{name}[facing={facing}]"))
            .collect();
    }
    match bucket_dispense(name) {
        Some(BucketDispense::Empties { block }) => vec![block.to_string()],
        // The empty bucket only ever *removes* a block, and air is always
        // interned.
        _ => Vec::new(),
    }
}

/// The shape of an inert building material, for the two questions the engine
/// asks about a block that does nothing: does it fill its cell, and does it
/// carry redstone?
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Decor {
    /// An ordinary opaque cube: fills the cell, conducts.
    Cube,
    /// Fills the cell but its registration calls `isRedstoneConductor(never)`
    /// — glass and its kin. Conducts nothing.
    Glassy,
    /// Not a full cell at all: walls, fences, panes, stairs, carpets. Neither
    /// conducts nor blocks a hopper.
    Partial,
}

/// Classify a block as inert building material, or `None` if the engine has no
/// business guessing.
///
/// A door is mostly decoration, and refusing a whole build because one cell
/// holds yellow wool is useless — 20 of 28 real community doors were rejected
/// that way, several for a single colour. But the gate exists for a reason: a
/// block wrongly called a conductor silently changes where redstone goes, and
/// a wrong answer is worse than a refusal. So this names families whose vanilla
/// answer is not in doubt and leaves everything else unregistered.
///
/// Deliberately absent, and still failing loudly:
/// - **copper bulbs** — they latch on a pulse and a comparator reads them.
///   They are redstone components wearing a building block's shape.
/// - **doors, lecterns, cauldrons, campfires** — each has behaviour worth
///   modelling properly rather than asserting away.
///
/// Known simplification: gravity is not simulated, so `sand` and `gravel` are
/// inert here. A door whose pattern is sand (§5.5) holds its shape while
/// vanilla would drop an unsupported grain.
pub(crate) fn decor_kind(name: &str) -> Option<Decor> {
    let short = name.strip_prefix("minecraft:")?;

    // Blocks the engine implements, or means to, are never decoration however
    // their name reads. `piston_head` ends in `_head` and would otherwise be
    // claimed by the head-and-skull family — replacing a piston's arm with a
    // brick. The registration match already puts material last, but this is
    // also called straight from `is_full_cube` and `is_conductor`, where no
    // ordering protects anything.
    if matches!(
        short,
        "piston_head"
            | "moving_piston"
            | "piston"
            | "sticky_piston"
            | "observer"
            | "redstone_lamp"
            | "note_block"
            | "target"
            | "lectern"
    ) || short.ends_with("_door")
        || short.ends_with("_trapdoor")
        || short.contains("copper_bulb")
    {
        return None;
    }

    // Unlike crimson and warped roots this fills the whole cell. The
    // detector rail above it survives a neighbour update (1.20.4).
    if short == "mangrove_roots" {
        return Some(Decor::Cube);
    }
    // Shapes that plainly do not fill their cell. Checked first: a
    // `stone_brick_wall` must never be mistaken for the stone family below.
    //
    // `_slab` belongs here even though a doubled slab *is* a full cube:
    // [`is_full_cube`] reads the `type` property and answers that question
    // state by state. What this function decides is only "is it decoration",
    // and every slab is.
    const PARTIAL_SUFFIX: &[&str] = &[
        "_stairs",
        "_slab",
        "_wall",
        "_fence",
        "_fence_gate",
        "_pane",
        "_carpet",
        "_sign",
        "_head",
        "_skull",
        "_banner",
        "_candle",
        "_lantern",
        "_bars",
        "_ladder",
        "_coral_fan",
        "_coral_wall_fan",
        "_coral",
        "_amethyst_bud",
        "_sapling",
        "_mushroom",
        "_flower",
        "_tulip",
        "_orchid",
        "_bush",
        "_fern",
        "_grass",
        "_vines",
        "_roots",
        "_sprouts",
        "_pot",
    ];
    if PARTIAL_SUFFIX.iter().any(|s| short.ends_with(s))
        // `powder_snow` reads as a full cube and is not one. Its registration is
        // `Properties.of().dynamicShape().noOcclusion().isRedstoneConductor(Blocks::never)`,
        // so it never carries redstone; and `PowderSnowBlock.getCollisionShape`
        // returns `Shapes.empty()` for a placement context, a descending entity
        // and — the case the state cache uses — a context with a **null**
        // entity, which is what makes `isCollisionShapeFullBlock` false. A
        // dispenser can put one of these anywhere (`bucket_dispense.json`), so
        // the engine needs it whether or not a build was saved with one.
        || matches!(
            short,
            "chain"
                | "scaffolding"
                | "iron_bars"
                | "ladder"
                | "snow"
                | "powder_snow"
                | "end_rod"
                | "lightning_rod"
                | "amethyst_cluster"
                | "torch"
                | "wall_torch"
                | "soul_torch"
                | "soul_wall_torch"
                | "flower_pot"
                | "turtle_egg"
                | "sea_pickle"
                | "conduit"
                | "bell"
                | "glow_lichen"
        )
    {
        // A wall sign is a sign; a player head is a head. Both land here.
        return Some(Decor::Partial);
    }

    // Glass and its kin: full cells whose registration refuses to conduct.
    // The engine already carried `glass`, `white_stained_glass` and
    // `sea_lantern` from capture-verified builds; these are the rest of the
    // same families, and `*_leaves` generalises the verified `oak_leaves`.
    if short.ends_with("_stained_glass")
        || short.ends_with("_leaves")
        || matches!(
            short,
            "glass" | "tinted_glass" | "ice" | "packed_ice" | "blue_ice" | "sea_lantern"
        )
    {
        return Some(Decor::Glassy);
    }

    // Ordinary opaque cubes. Dye-colour and wood-species families are matched
    // by suffix so a new colour never has to be added by hand again — that is
    // the mistake this whole function exists to stop repeating.
    const CUBE_SUFFIX: &[&str] = &[
        "_wool",
        "_concrete",
        "_concrete_powder",
        "_terracotta", // covers `*_glazed_terracotta`
        "_planks",
        "_log",
        "_wood",
        "_bricks",
        "_ore",
        "_nylium",
        "_wart_block",
    ];
    // The rest of the building palette, by family rather than by name — the
    // same reasoning as CUBE_SUFFIX. A battleship's hull is nothing but
    // these, and every one of them refusing to register stopped whole builds
    // from simulating at all.
    //
    // `polished_*` and `*sandstone` need care: `polished_blackstone_button`
    // and friends carry behaviour, and this function is called straight from
    // `is_full_cube`, where no match ordering protects them. The
    // partial-shape and behaviour checks above already claimed those, so by
    // here a `polished_` name is the plain block.
    // Workstations, furniture and the other block-entity-bearing cubes that
    // carry no *redstone* behaviour. A player's build is full of them and
    // each one refusing stopped the whole simulation; none of them can
    // power, move or observe anything, so inert is the honest answer.
    if matches!(
        short,
        "loom"
            | "stonecutter"
            | "heavy_core"
            | "cartography_table"
            | "fletching_table"
            | "smithing_table"
            | "crafting_table"
            | "grindstone"
            | "anvil"
            | "chipped_anvil"
            | "damaged_anvil"
            | "enchanting_table"
            | "brewing_stand"
            | "bookshelf"
            | "chiseled_bookshelf"
            | "lectern_base"
            | "beehive"
            | "bee_nest"
            | "lodestone"
            | "respawn_anchor"
            | "bell_base"
            | "decorated_pot"
            | "flower_bed"
            | "sniffer_egg"
            | "spawner"
            | "trial_spawner"
            | "vault"
            | "end_portal_frame"
            | "dragon_egg"
            | "cake"
            | "beacon"
            | "mushroom_stem"
            | "ochre_froglight"
            | "pumpkin"
    ) {
        return Some(Decor::Cube);
    }
    if CUBE_SUFFIX.iter().any(|s| short.ends_with(s))
        || short.starts_with("stripped_")
        || short.starts_with("polished_")
        || short.starts_with("smooth_")
        || short.starts_with("cut_")
        || short.starts_with("chiseled_")
        || short.ends_with("sandstone")
        || short.ends_with("_block")
        || short.ends_with("_tiles")
        || short.ends_with("_pillar")
        || short.ends_with("_stone")
        || short.ends_with("_deepslate")
        || short.ends_with("_basalt")
        || short.ends_with("_prismarine")
    {
        return Some(Decor::Cube);
    }
    if matches!(
        short,
        // Stone family.
        "stone" | "granite" | "diorite" | "andesite" | "calcite" | "tuff" | "basalt"
            | "smooth_basalt" | "deepslate" | "cobbled_deepslate" | "polished_deepslate"
            | "blackstone" | "polished_blackstone" | "netherrack" | "end_stone"
            | "dripstone_block" | "obsidian" | "crying_obsidian" | "bricks" | "prismarine"
            | "purpur_block" | "clay" | "mud" | "snow_block"
            // Quartz family.
            | "quartz_block" | "quartz_bricks" | "smooth_quartz" | "chiseled_quartz_block"
            | "quartz_pillar"
            // Mineral blocks.
            | "iron_block" | "gold_block" | "diamond_block" | "emerald_block" | "lapis_block"
            | "coal_block" | "netherite_block" | "copper_block" | "raw_iron_block"
            | "raw_gold_block" | "raw_copper_block"
            // Miscellany that turns up in builds.
            | "hay_block" | "bone_block" | "sponge" | "wet_sponge" | "dried_kelp_block"
            | "moss_block" | "glowstone" | "tnt" | "sand" | "red_sand" | "gravel"
            | "shroomlight" | "sculk" | "amethyst_block" | "budding_amethyst"
    ) {
        return Some(Decor::Cube);
    }
    None
}

/// Whether a block belongs to the active component that should be simulated
/// around a local edit.
///
/// Ordinary building material is deliberately excluded: a continuous stone
/// floor must not turn two otherwise independent circuits into one enormous
/// component. Unknown blocks are included conservatively, as are blocks with
/// implemented behaviour, signal sources, piston structure, and inventories.
/// The local-simulation caller adds passive blocks back as read-only spatial
/// context after it has found the active component.
pub fn is_simulation_component(descriptor: &str) -> bool {
    use crate::machine_graph::PartKind;

    let name = descriptor
        .split_once('[')
        .map_or(descriptor, |(name, _)| name);
    if matches!(
        name,
        "minecraft:air" | "minecraft:cave_air" | "minecraft:void_air"
    ) {
        return false;
    }
    if !matches!(crate::machine_graph::classify(descriptor), PartKind::Solid) {
        return true;
    }

    // These participate in simulation even when their current state emits no
    // power. Several are intentionally inert under neighbour updates but own
    // inventory/ticker/movement state read by another active block.
    let short = name.strip_prefix("minecraft:").unwrap_or(name);
    if matches!(
        short,
        "piston_head"
            | "moving_piston"
            | "redstone_lamp"
            | "note_block"
            | "scaffolding"
            | "lectern"
            | "jukebox"
            | "creaking_heart"
            | "hopper"
            | "dropper"
            | "dispenser"
            | "crafter"
            | "barrel"
            | "chest"
            | "trapped_chest"
            | "furnace"
            | "blast_furnace"
            | "smoker"
            | "brewing_stand"
            | "chiseled_bookshelf"
            | "decorated_pot"
            | "tripwire"
            | "tripwire_hook"
            | "powered_rail"
            | "activator_rail"
            | "test_block"
    ) || short.ends_with("shulker_box")
        || short.ends_with("_door")
        || short.ends_with("_trapdoor")
        || short.ends_with("_fence_gate")
        || cross_kind(name).is_some()
        || short.ends_with("_wall")
        || short.contains("copper_bulb")
    {
        return true;
    }

    // `decor_kind` is the engine's conservative catalogue of blocks known to
    // do nothing. Anything it refuses to call decoration remains part of the
    // component so a newly supported or modded block is never silently cut
    // out of local simulation.
    decor_kind(name).is_none()
}

/// The instrument a block gives a note block sitting on it.
///
/// Vanilla reads this from each block's `BlockBehaviour.Properties.instrument`,
/// a per-block data table. The entries here are **derived from placement
/// captures** (`--dump-placed`): a note block whose instrument vanilla rewrote
/// at placement told us what the block below it provides. Anything unlisted
/// answers `harp`, which is vanilla's own default, so a missing entry surfaces
/// as a loud trace divergence rather than a quiet wrong note.
///
/// Only instruments that do **not** work above a note block are modelled, so
/// the block above never wins — true for everything in the corpus (the
/// exceptions are mob heads).
pub fn instrument_below(name: &str) -> &'static str {
    let name = name.split('[').next().unwrap_or(name);
    match name {
        "minecraft:observer" => "basedrum",
        n if n.ends_with("_concrete_powder") => "snare",
        n if n.ends_with("_concrete") => "basedrum",
        "minecraft:stone"
        | "minecraft:smooth_stone"
        | "minecraft:cobblestone"
        | "minecraft:obsidian"
        | "minecraft:quartz_block"
        | "minecraft:chiseled_quartz_block" => "basedrum",
        _ => "harp",
    }
}

/// Rail and conductor tables for cart physics, indexed by `StateId`.
pub fn rail_tables(registry: &StateRegistry) -> (Vec<Option<crate::minecart::Rail>>, Vec<bool>) {
    let descriptors = parsed_descriptors(registry);
    rail_tables_from(&descriptors)
}

fn rail_tables_from(
    descriptors: &[Option<DescriptorRef<'_>>],
) -> (Vec<Option<crate::minecart::Rail>>, Vec<bool>) {
    let mut rails = Vec::with_capacity(descriptors.len());
    let mut conductors = Vec::with_capacity(descriptors.len());
    for descriptor in descriptors {
        let (rail, conductor) = match descriptor {
            None => (None, false),
            Some(d) => {
                let rail = match d.name {
                    "minecraft:rail"
                    | "minecraft:powered_rail"
                    | "minecraft:detector_rail"
                    | "minecraft:activator_rail" => d
                        .get("shape")
                        .and_then(crate::minecart::RailShape::from_name)
                        .map(|shape| crate::minecart::Rail {
                            shape,
                            powered_rail: d.name == "minecraft:powered_rail",
                            powered: d.flag("powered"),
                        }),
                    _ => None,
                };
                (rail, is_conductor(d))
            }
        };
        rails.push(rail);
        conductors.push(conductor);
    }
    (rails, conductors)
}

/// The unpowered/powered pair for a descriptor, if both states are interned.
fn powered_pair(registry: &StateRegistry, descriptor: &DescriptorRef<'_>) -> Option<StatePair> {
    Some(StatePair {
        off: registry.get(&descriptor.with("powered", "false"))?,
        on: registry.get(&descriptor.with("powered", "true"))?,
    })
}

fn lit_pair(registry: &StateRegistry, descriptor: &DescriptorRef<'_>) -> Option<StatePair> {
    Some(StatePair {
        off: registry.get(&descriptor.with("lit", "false"))?,
        on: registry.get(&descriptor.with("lit", "true"))?,
    })
}

fn enabled_pair(registry: &StateRegistry, descriptor: &DescriptorRef<'_>) -> Option<StatePair> {
    Some(StatePair {
        off: registry.get(&descriptor.with("enabled", "false"))?,
        on: registry.get(&descriptor.with("enabled", "true"))?,
    })
}

/// The four `(lit, powered)` states a copper bulb cycles through, indexed
/// `lit * 2 + powered` to match [`CopperBulb::states`].
fn bulb_states(registry: &StateRegistry, descriptor: &DescriptorRef<'_>) -> Option<[StateId; 4]> {
    let mut states = [StateId(0); 4];
    for lit in [false, true] {
        let lit_str = if lit { "true" } else { "false" };
        for powered in [false, true] {
            let pow_str = if powered { "true" } else { "false" };
            let name = descriptor.with_values([("lit", lit_str), ("powered", pow_str)]);
            states[usize::from(lit) * 2 + usize::from(powered)] = registry.get(&name)?;
        }
    }
    Some(states)
}

/// A trapdoor's power response sets `open` and `powered` together (see
/// [`Trapdoor`]): off is both-false, on is both-true.
fn trapdoor_pair(registry: &StateRegistry, descriptor: &DescriptorRef<'_>) -> Option<StatePair> {
    let both = |value: &str| {
        registry.get(&descriptor.with_values([("open", value), ("powered", value)]))
    };
    Some(StatePair {
        off: both("false")?,
        on: both("true")?,
    })
}

fn triggered_pair(registry: &StateRegistry, descriptor: &DescriptorRef<'_>) -> Option<StatePair> {
    Some(StatePair {
        off: registry.get(&descriptor.with("triggered", "false"))?,
        on: registry.get(&descriptor.with("triggered", "true"))?,
    })
}

fn extended_pair(registry: &StateRegistry, descriptor: &DescriptorRef<'_>) -> Option<StatePair> {
    Some(StatePair {
        off: registry.get(&descriptor.with("extended", "false"))?,
        on: registry.get(&descriptor.with("extended", "true"))?,
    })
}

fn face_name(dir: Dir) -> &'static str {
    match dir {
        Dir::Down => "down",
        Dir::Up => "up",
        Dir::North => "north",
        Dir::South => "south",
        Dir::West => "west",
        Dir::East => "east",
    }
}

/// The values a wire's four side properties take — `RedstoneSide`.
const WIRE_SIDE_VALUES: [&str; 3] = ["none", "side", "up"];

/// Intern every state a block needs, including the ones it transitions into.
///
/// A structure only contains the states it was saved with: an unextended piston
/// has no reason to mention `extended=true`, and a build never mentions
/// `moving_piston` at all. Without their counterparts a block cannot change state,
/// so a simulation would silently freeze.
pub fn intern_companions(registry: &mut StateRegistry) {
    let existing: Vec<Arc<str>> = (0..registry.len())
        .filter_map(|i| registry.descriptor_arc(StateId(i as u16)))
        .collect();
    let mut wire_families = HashSet::new();
    let mut wall_families = HashSet::new();
    let mut cross_families = HashSet::new();
    const POWER_STRS: [&str; 16] = [
        "0", "1", "2", "3", "4", "5", "6", "7", "8", "9", "10", "11", "12", "13", "14", "15",
    ];

    for text in &existing {
        let descriptor = DescriptorRef::parse(text);
        let companions: Vec<String> = match descriptor.name {
            "minecraft:repeater" => {
                // Both powered *and* both locked variants: `locked` is derived
                // by updateShape, so either value may be needed at runtime.
                let mut all = Vec::with_capacity(4);
                for locked in ["false", "true"] {
                    all.push(descriptor.with_values([("locked", locked), ("powered", "false")]));
                    all.push(descriptor.with_values([("locked", locked), ("powered", "true")]));
                }
                all
            }
            "minecraft:comparator"
            | "minecraft:observer"
            | "minecraft:lever"
            | "minecraft:tripwire" => {
                vec![
                    descriptor.with("powered", "false"),
                    descriptor.with("powered", "true"),
                ]
            }
            "minecraft:redstone_torch" | "minecraft:redstone_wall_torch" => {
                vec![
                    descriptor.with("lit", "false"),
                    descriptor.with("lit", "true"),
                ]
            }
            "minecraft:redstone_wire" => {
                // Every member of one wire family reaches the same 1,296
                // `(power, north, south, east, west)` states. Preserve any
                // future non-wire properties in the key rather than assuming
                // the mutable five are the whole descriptor.
                let mut family: smallvec::SmallVec<[(&str, &str); 2]> = descriptor
                    .properties
                    .iter()
                    .copied()
                    .filter(|(key, _)| {
                        !matches!(*key, "power" | "north" | "south" | "east" | "west")
                    })
                    .collect();
                family.sort_unstable();
                let family_key: Vec<(String, String)> = family
                    .iter()
                    .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
                    .collect();
                if !wire_families.insert(family_key) {
                    continue;
                }
                if family.is_empty() {
                    // Fast path: format directly into a single reusable buffer
                    // in canonical sorted key order (east, north, power, south, west).
                    use std::fmt::Write as _;
                    let mut buf = String::with_capacity(72);
                    for power in POWER_STRS {
                        for north in WIRE_SIDE_VALUES {
                            for south in WIRE_SIDE_VALUES {
                                for east in WIRE_SIDE_VALUES {
                                    for west in WIRE_SIDE_VALUES {
                                        buf.clear();
                                        let _ = write!(
                                            buf,
                                            "minecraft:redstone_wire[east={east},north={north},power={power},south={south},west={west}]"
                                        );
                                        let _ = registry.intern(&buf);
                                    }
                                }
                            }
                        }
                    }
                    continue;
                }
                let mut all = Vec::with_capacity(16 * 81);
                for power in POWER_STRS {
                    for north in WIRE_SIDE_VALUES {
                        for south in WIRE_SIDE_VALUES {
                            for east in WIRE_SIDE_VALUES {
                                for west in WIRE_SIDE_VALUES {
                                    all.push(descriptor.with_values([
                                        ("power", power),
                                        ("north", north),
                                        ("south", south),
                                        ("east", east),
                                        ("west", west),
                                    ]));
                                }
                            }
                        }
                    }
                }
                all
            }
            n if cross_kind(n).is_some() => {
                if !cross_families.insert(n) {
                    continue;
                }
                let mut all: Vec<String> = (0..=8)
                    .map(|l| format!("minecraft:water[level={l}]"))
                    .collect();
                for mask in 0..16 {
                    let sides = std::array::from_fn(|i| mask & (1 << i) != 0);
                    for waterlogged in [false, true] {
                        all.push(cross_state(&descriptor, sides, waterlogged));
                    }
                }
                all
            }
            // Every distance a leaf can take. `register_all` interns these too,
            // for the family it writes into — but it does so while iterating a
            // snapshot of the registry, so a distance the schematic never held
            // would exist as a state with no behaviour attached. A leaf pulled
            // to distance 1 by a log then went inert: it could no longer book
            // its own re-check, and the observer watching it never fired again.
            n if n.ends_with("_wall") => {
                let key = descriptor.with_values([("north", "none"), ("east", "none"),
                    ("south", "none"), ("west", "none"), ("up", "false"), ("waterlogged", "false")]);
                if !wall_families.insert(key) { continue; }
                let mut all: Vec<String> = (0..=8).map(|l| format!("minecraft:water[level={l}]")).collect();
                for n in crate::wall::VALUES { for e in crate::wall::VALUES {
                    for s in crate::wall::VALUES { for w in crate::wall::VALUES {
                        for up in ["false", "true"] { for wet in ["false", "true"] {
                            all.push(descriptor.with_values([("north",n), ("east",e), ("south",s),
                                ("west",w), ("up",up), ("waterlogged",wet)]));
                        }}
                    }}
                }}
                all
            }
            "minecraft:scaffolding" => {
                let mut all: Vec<String> = (0..=8).map(|l| format!("minecraft:water[level={l}]")).collect();
                for distance in 0..=7 {
                    for bottom in ["false", "true"] {
                        for waterlogged in ["false", "true"] {
                            all.push(descriptor.with_values([("distance", &distance.to_string()),
                                ("bottom", bottom), ("waterlogged", waterlogged)]));
                        }
                    }
                }
                all
            }
            n if n.ends_with("_leaves") => (1u8..=7)
                .map(|d| descriptor.with("distance", &d.to_string()))
                .collect(),
            "minecraft:stone_button"
            | "minecraft:oak_button"
            | "minecraft:wither_skeleton_skull"
            | "minecraft:stone_pressure_plate"
            | "minecraft:cherry_pressure_plate"
            | "minecraft:polished_blackstone_pressure_plate"
            | "minecraft:oak_pressure_plate" => {
                vec![
                    descriptor.with("powered", "false"),
                    descriptor.with("powered", "true"),
                ]
            }
            "minecraft:redstone_lamp" => {
                vec![
                    descriptor.with("lit", "false"),
                    descriptor.with("lit", "true"),
                ]
            }
            // Melting needs somewhere to melt to.
            "minecraft:ice" => vec!["minecraft:water[level=0]".to_string()],
            // An accept test_block's latched variant must exist before its
            // behaviour can bind to it — see `TestAccept`.
            "minecraft:test_block" if descriptor.get("mode") == Some("accept") => {
                vec![
                    descriptor.with("fired", "false"),
                    descriptor.with("fired", "true"),
                ]
            }
            // A bulb's `lit` survives losing power, so any of the four
            // `(lit, powered)` pairings is reachable and all four must exist
            // before a behaviour can bind to them.
            n if n.contains("copper_bulb") => {
                let mut variants = Vec::new();
                for lit in ["false", "true"] {
                    let with_lit = Descriptor::parse(&descriptor.with("lit", lit));
                    for powered in ["false", "true"] {
                        variants.push(with_lit.with("powered", powered));
                    }
                }
                variants
            }
            // Doors and fence gates write `open` and `powered` together, as a
            // trapdoor does, but a structure may hold any of the four.
            n if n.ends_with("_door") || n.ends_with("_fence_gate") => {
                let mut variants = Vec::new();
                for open in ["false", "true"] {
                    let opened = Descriptor::parse(&descriptor.with("open", open));
                    for powered in ["false", "true"] {
                        variants.push(opened.with("powered", powered));
                    }
                }
                variants
            }
            // A trapdoor's power write flips `open` and `powered` together,
            // but a structure may hold any of the four combinations.
            n if n.ends_with("_trapdoor") => {
                let mut variants = Vec::new();
                for open in ["false", "true"] {
                    let opened = Descriptor::parse(&descriptor.with("open", open));
                    for powered in ["false", "true"] {
                        variants.push(opened.with("powered", powered));
                    }
                }
                variants
            }
            "minecraft:jukebox" => {
                vec![
                    descriptor.with("has_record", "false"),
                    descriptor.with("has_record", "true"),
                ]
            }
            "minecraft:hopper" => {
                vec![
                    descriptor.with("enabled", "false"),
                    descriptor.with("enabled", "true"),
                ]
            }
            "minecraft:dropper" | "minecraft:dispenser" => {
                vec![
                    descriptor.with("triggered", "false"),
                    descriptor.with("triggered", "true"),
                ]
            }
            "minecraft:note_block" => {
                // Every pitch, powered and not: a click cycles `note` and wraps at
                // 24, and a product run may click any number of times, so the
                // whole cycle is interned rather than one step of it.
                //
                // The instrument is read off the block *underneath* — wool gives
                // `guitar`, glass `hat`, wood `bass` — so harp and basedrum alone
                // cover only note blocks sitting on dirt or stone. Interning just
                // those two left every other note block without its powered
                // partner, `powered_pair` returned nothing, and the block was
                // dropped as unimplemented: three doors in the corpus were
                // rejected over an instrument we simply never interned. The
                // instrument each note block actually has is added to the pair,
                // so the palette's own instruments are always covered without
                // interning all twenty-three.
                let mut all = Vec::new();
                let own = descriptor.get("instrument").unwrap_or("harp").to_string();
                for instrument in ["harp", "basedrum", "snare", own.as_str()] {
                    let at_inst = Descriptor::parse(&descriptor.with("instrument", instrument));
                    for note in 0..crate::components::NOTE_VALUES {
                        let at_note = Descriptor::parse(&at_inst.with("note", &note.to_string()));
                        all.push(at_note.with("powered", "false"));
                        all.push(at_note.with("powered", "true"));
                    }
                }
                all
            }
            "minecraft:powered_rail" | "minecraft:activator_rail" | "minecraft:detector_rail" => {
                vec![
                    descriptor.with("powered", "false"),
                    descriptor.with("powered", "true"),
                ]
            }
            // Every analog signal strength.
            "minecraft:target"
            | "minecraft:light_weighted_pressure_plate"
            | "minecraft:heavy_weighted_pressure_plate" => (0u8..16)
                .map(|power| descriptor.with("power", &power.to_string()))
                .collect(),
            "minecraft:water" | "minecraft:bubble_column" => {
                // Every level a flow can take, and air to empty into. Falling
                // water beyond level 8 never appears from our spread rules.
                (0u8..=8)
                    .map(|l| format!("minecraft:water[level={l}]"))
                    .collect()
            }
            "minecraft:piston" | "minecraft:sticky_piston" => {
                let sticky = descriptor.name == "minecraft:sticky_piston";
                let kind = if sticky { "sticky" } else { "normal" };
                let Some(facing) = descriptor.facing() else {
                    continue;
                };
                vec![
                    descriptor.with("extended", "false"),
                    descriptor.with("extended", "true"),
                    format!(
                        "minecraft:piston_head[facing={},short=false,type={kind}]",
                        face_name(facing)
                    ),
                    // Never placed by the simulation — the game only ever
                    // *draws* it, while a moving head is within half a block of
                    // its body. Interned so that a renderer can be handed the
                    // state instead of assembling one; see
                    // `MovingBlock::carried_short`.
                    format!(
                        "minecraft:piston_head[facing={},short=true,type={kind}]",
                        face_name(facing)
                    ),
                    format!(
                        "minecraft:moving_piston[facing={},type={kind}]",
                        face_name(facing)
                    ),
                    // Moved blocks always ride a type=normal placeholder, even
                    // when a sticky piston does the moving.
                    format!(
                        "minecraft:moving_piston[facing={},type=normal]",
                        face_name(facing)
                    ),
                ]
            }
            _ => Vec::new(),
        };
        for companion in companions {
            let _ = registry.intern(&companion);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn connection_circuit(blocks: &[(Pos, &str)]) -> (crate::Simulation, StateId) {
        let mut sim =
            crate::Simulation::new(crate::Bounds::new(Pos::new(-3, -2, -2), Pos::new(3, 2, 2)));
        for &(pos, name) in blocks {
            let state = sim.registry_mut().intern(name).unwrap();
            sim.world_mut().set(pos, state);
        }
        let source = sim
            .registry_mut()
            .intern("minecraft:redstone_block")
            .unwrap();
        intern_companions(sim.registry_mut());
        let mut table = BehaviourTable::new();
        register_all(sim.registry_mut(), &mut table);
        *sim.behaviours_mut() = table;
        (sim, source)
    }

    #[test]
    fn fence_sends_a_shape_update_to_its_observer_on_both_trapdoor_edges() {
        let fence = Pos::default();
        let observer = fence.offset(Dir::Up);
        let source = Pos::new(2, 0, 0);
        let (mut sim, power) = connection_circuit(&[
            (observer, "minecraft:observer[facing=down,powered=false]"),
            (fence, "minecraft:cherry_fence[east=false,north=false,south=false,waterlogged=false,west=true]"),
            (fence.offset(Dir::East), "minecraft:iron_trapdoor[facing=east,half=top,open=false,powered=false,waterlogged=false]"),
        ]);
        let off = sim.world().get(observer);
        for (state, attached) in [(power, true), (StateId::AIR, false)] {
            sim.place_block(source, state);
            let d = Descriptor::parse(sim.registry().descriptor(sim.world().get(fence)).unwrap());
            assert_eq!(d.flag("east"), attached);
            assert!(d.flag("west"), "the west side has received no shape update");
            assert_eq!(sim.world().get(observer), off);
            sim.run(2);
            assert_ne!(sim.world().get(observer), off);
            sim.run(2);
            assert_eq!(sim.world().get(observer), off);
            assert!(sim.is_quiescent());
        }
    }

    #[test]
    fn glass_pane_over_a_wall_changes_its_arm_height_and_post() {
        let pane = Pos::default();
        let wall = pane.offset(Dir::Down);
        let source = Pos::new(-2, 0, 0);
        let (mut sim, power) = connection_circuit(&[
            (pane, "minecraft:cyan_stained_glass_pane[east=true,north=false,south=false,waterlogged=false,west=false]"),
            (wall, "minecraft:cobblestone_wall[east=tall,north=none,south=none,up=true,waterlogged=false,west=low]"),
            (pane.offset(Dir::West), "minecraft:iron_trapdoor[facing=west,half=top,open=false,powered=false,waterlogged=false]"),
        ]);
        let before = [sim.world().get(pane), sim.world().get(wall)];
        sim.place_block(source, power);
        let read =
            |pos| Descriptor::parse(sim.registry().descriptor(sim.world().get(pos)).unwrap());
        assert!(read(pane).flag("west"));
        assert_eq!(read(wall).get("east"), Some("tall"));
        assert_eq!(read(wall).get("west"), Some("tall"));
        assert!(!read(wall).flag("up"));
        sim.place_block(source, StateId::AIR);
        assert_eq!([sim.world().get(pane), sim.world().get(wall)], before);
    }

    #[test]
    fn horizontal_connections_respect_fence_tags_gate_axis_and_sturdy_faces() {
        let mut registry = StateRegistry::new();
        let cases = [
            ("minecraft:oak_fence", [true, false, false]),
            ("minecraft:nether_brick_fence", [false, true, false]),
            ("minecraft:iron_bars", [false, false, true]),
            ("minecraft:cobblestone_wall", [false, false, true]),
            (
                "minecraft:oak_fence_gate[facing=north]",
                [true, true, false],
            ),
            ("minecraft:oak_fence_gate[facing=east]", [false; 3]),
            ("minecraft:oak_leaves", [false; 3]),
            ("minecraft:iron_trapdoor[facing=west,open=true]", [false; 3]),
            ("minecraft:iron_trapdoor[facing=east,open=true]", [true; 3]),
            ("minecraft:piston[extended=false,facing=up]", [true; 3]),
            ("minecraft:piston[extended=true,facing=up]", [false; 3]),
        ];
        let states = cases.map(|(name, _)| registry.intern(name).unwrap());
        let rules = Arc::new(register_all(&mut registry, &mut BehaviourTable::new()));
        use crate::components::CrossWorld;
        use CrossKind::*;
        for (state, (name, expected)) in states.into_iter().zip(cases) {
            let actual =
                [WoodenFence, NetherFence, Pane].map(|kind| rules.connects(kind, state, Dir::West));
            assert_eq!(actual, expected, "{name}");
        }
    }

    #[cfg(feature = "experiment-cursor")]
    #[test]
    fn cursor_power_matches_reference_with_live_arbitrary_comparator_outputs() {
        let mut registry = StateRegistry::new();
        let states: Vec<_> = ["minecraft:air", "minecraft:stone", "minecraft:glass",
            "minecraft:redstone_block", "minecraft:observer[facing=east,powered=true]",
            "minecraft:observer[facing=west,powered=true]",
            "minecraft:comparator[facing=west,mode=compare,powered=true]",
            "minecraft:comparator[facing=north,mode=compare,powered=false]",
            "minecraft:comparator[facing=north,mode=compare,powered=true]",
            "minecraft:lever[face=floor,facing=east,powered=true]",
            "minecraft:redstone_wire[east=side,north=none,power=15,south=none,west=side]"]
            .into_iter().map(|d| registry.intern(d).unwrap()).collect();
        let rules = register_all(&mut registry, &mut BehaviourTable::new());
        let mut world = World::new(crate::Bounds::new(Pos::new(-5, -5, -5), Pos::new(5, 5, 5)));
        let mut outputs = crate::behaviour::ComparatorOutputs::new();
        let mut rng = 7u32;
        for iteration in 0..256 {
            outputs.clear();
            for x in -2..=2 { for y in -2..=2 { for z in -2..=2 {
                rng = rng.wrapping_mul(1664525).wrapping_add(1013904223);
                let p = Pos::new(x, y, z);
                world.set(p, states[(rng as usize >> 8) % states.len()]);
                if rng & 1 == 0 { outputs.insert(p, (rng >> 24) as u8); }
            } } }
            let mut expected = 0;
            for dir in crate::pos::ALL_DIRS {
                expected = expected.max(rules.signal_no_wire(&world, &outputs, Pos::default().offset(dir), dir.opposite()));
                if expected == 15 { break; }
            }
            assert_eq!(rules.block_signal_cursor(&world, &outputs, Pos::default()), Some(expected), "iteration {iteration}");
        }
        assert!(rules.block_signal_cursor(&world, &outputs, Pos::new(-5, 0, 0)).is_none());
    }

    /// A redstone block driving two dust cells: the second cell's trace names
    /// the first as a one-level wire step, the first names the block as its
    /// block signal — and the back-reference from the first cell to the
    /// second stops as a cycle instead of recursing forever.
    #[test]
    fn a_conduction_trace_walks_back_to_the_source() {
        let mut registry = StateRegistry::new();
        let block = registry.intern("minecraft:redstone_block").unwrap();
        let wire15 = registry
            .intern("minecraft:redstone_wire[east=side,north=none,power=15,south=none,west=side]")
            .unwrap();
        let wire14 = registry
            .intern("minecraft:redstone_wire[east=none,north=none,power=14,south=none,west=side]")
            .unwrap();
        let mut table = BehaviourTable::new();
        let rules = register_all(&mut registry, &mut table);

        let mut world = World::new(crate::pos::Bounds::new(
            Pos::new(0, 0, 0),
            Pos::new(3, 2, 1),
        ));
        world.set(Pos::new(0, 1, 0), block);
        world.set(Pos::new(1, 1, 0), wire15);
        world.set(Pos::new(2, 1, 0), wire14);

        let outs = crate::behaviour::ComparatorOutputs::new();
        let trace = rules.conduction_trace(&registry, &world, &outs, Pos::new(2, 1, 0));

        assert!(
            trace.starts_with("{\"pos\":[2,1,0]"),
            "the root is the queried cell: {trace}"
        );
        assert!(
            trace.contains("\"kind\":\"wire\",\"power\":14"),
            "the dust reports the power it carries: {trace}"
        );
        assert!(
            trace.contains("\"mechanism\":\"wire\",\"dir\":\"west\",\"power\":14"),
            "the neighbour dust is a one-level step down: {trace}"
        );
        assert!(
            trace.contains("\"state\":\"minecraft:redstone_block\""),
            "the chain ends at the block that drives it: {trace}"
        );
        assert!(
            trace.contains("\"cycle\":true"),
            "the wire pair's mutual feed stops as a cycle: {trace}"
        );
    }

    #[test]
    fn descriptors_split_into_name_and_properties() {
        let d = Descriptor::parse("minecraft:repeater[delay=2,facing=north,powered=false]");
        assert_eq!(d.name, "minecraft:repeater");
        assert_eq!(d.get("delay"), Some("2"));
        assert_eq!(d.facing(), Some(Dir::North));
        assert!(!d.flag("powered"));
    }

    #[test]
    fn a_descriptor_without_properties_still_parses() {
        let d = Descriptor::parse("minecraft:stone");
        assert_eq!(d.name, "minecraft:stone");
        assert!(d.properties.is_empty());
        assert_eq!(d.facing(), None);
    }

    #[test]
    fn with_rebuilds_a_sorted_descriptor() {
        // Sorted, because the registry interns by string: an unsorted rebuild would
        // mint a second id for a state that already exists.
        let d = Descriptor::parse("minecraft:repeater[facing=north,delay=2,powered=false]");
        assert_eq!(
            d.with("powered", "true"),
            "minecraft:repeater[delay=2,facing=north,powered=true]"
        );
    }

    #[test]
    fn companions_are_interned_so_blocks_can_change_state() {
        // A structure holds only the states it was saved with. Without their
        // counterparts a block cannot transition and the simulation freezes.
        let mut registry = StateRegistry::new();
        registry
            .intern("minecraft:piston[extended=false,facing=east]")
            .unwrap();
        intern_companions(&mut registry);

        assert!(registry
            .get("minecraft:piston[extended=true,facing=east]")
            .is_some());
        assert!(registry
            .get("minecraft:piston_head[facing=east,short=false,type=normal]")
            .is_some());
        assert!(registry
            .get("minecraft:moving_piston[facing=east,type=normal]")
            .is_some());
    }

    #[test]
    fn a_whole_contraption_registers_without_gaps() {
        let mut registry = StateRegistry::new();
        for descriptor in [
            "minecraft:stone",
            "minecraft:redstone_block",
            "minecraft:sticky_piston[extended=false,facing=east]",
            "minecraft:observer[facing=west,powered=false]",
            "minecraft:repeater[delay=1,facing=east,locked=false,powered=false]",
            "minecraft:comparator[facing=west,mode=subtract,powered=false]",
            "minecraft:redstone_torch[lit=true]",
            "minecraft:slime_block",
            "minecraft:honey_block",
        ] {
            registry.intern(descriptor).unwrap();
        }
        intern_companions(&mut registry);

        let mut table = BehaviourTable::new();
        let rules = register_all(&mut registry, &mut table);

        table.note_unknown_in(&World::new(crate::pos::Bounds::new(
            Pos::new(0, 0, 0),
            Pos::new(1, 1, 1),
        )));
        assert_eq!(
            table.unknown_report(&registry),
            None,
            "every block above must be recognised"
        );
        assert!(!rules.slime.is_empty(), "slime must be classified sticky");
        assert!(!rules.honey.is_empty(), "honey must be classified sticky");
    }

    #[test]
    fn dust_re_faces_itself_when_a_neighbour_leaves() {
        // `RedStoneWireBlock.updateShape`. Dust beside a solid block faces it
        // (a block that takes a signal is worth connecting to); take the block
        // away and the connection has to go with it — otherwise the wire keeps
        // powering a hole, which is what kept this engine's dust frozen in the
        // shape its schematic was saved in.
        use crate::wire::{WireSide, WireWorld};
        let mut registry = StateRegistry::new();
        for descriptor in [
            "minecraft:air",
            "minecraft:redstone_wire[east=side,north=none,power=0,south=none,west=none]",
            "minecraft:redstone_wire[east=none,north=none,power=0,south=none,west=none]",
            "minecraft:redstone_wire[east=side,north=side,power=0,south=side,west=side]",
            "minecraft:lever[face=floor,facing=west,powered=false]",
            "minecraft:cyan_concrete",
        ] {
            registry.intern(descriptor).unwrap();
        }
        intern_companions(&mut registry);
        let mut table = BehaviourTable::new();
        let rules = register_all(&mut registry, &mut table);

        let mut world = World::new(crate::pos::Bounds::new(
            Pos::new(-1, -1, -1),
            Pos::new(2, 2, 2),
        ));
        let dust = Pos::new(0, 0, 0);
        let east = Pos::new(1, 0, 0);
        world.set(
            dust,
            registry
                .get("minecraft:redstone_wire[east=side,north=none,power=0,south=none,west=none]")
                .unwrap(),
        );
        world.set(
            east,
            registry
                .get("minecraft:lever[face=floor,facing=west,powered=false]")
                .unwrap(),
        );

        // A lever is a signal source, so the wire faces it.
        let sides = crate::wire::connection_state(&rules, &world, dust, [WireSide::None; 4]);
        assert_eq!(sides[3], WireSide::Side, "east faces the lever");
        // With only one connection, the opposite face is forced to `side` too —
        // the symmetry rule that renders a lone neighbour as a line.
        assert_eq!(sides[2], WireSide::Side, "west is filled in by symmetry");
        assert_eq!(sides[0], WireSide::None);

        // Take the lever away and the wire has nothing to face — so the
        // symmetry rule fills in all four and it renders as a cross, which is
        // what isolated dust looks like in vanilla. A dot only survives if the
        // wire was already a dot.
        world.set(east, StateId::AIR);
        let sides = crate::wire::connection_state(&rules, &world, dust, sides);
        assert_eq!(sides, [WireSide::Side; 4], "isolated dust is a cross");
        let dot = crate::wire::connection_state(&rules, &world, dust, [WireSide::None; 4]);
        assert_eq!(
            dot,
            [WireSide::None; 4],
            "a dot with no neighbours stays a dot"
        );
        assert!(
            rules.wire_with_shape(0, sides).is_some(),
            "the recomputed shape must resolve back to a real state"
        );
    }

    #[test]
    fn dust_climbs_a_full_block_and_only_leans_on_a_slab() {
        // `getConnectingSide`: the wire connects *up* a block it can walk onto
        // when dust sits above it, but renders that connection as `up` only
        // when the block is a full cube. A top slab carries the signal just the
        // same and stays `side`, which is why a slab staircase looks flat.
        use crate::wire::WireSide;
        let mut registry = StateRegistry::new();
        for descriptor in [
            "minecraft:air",
            "minecraft:redstone_wire[east=none,north=none,power=0,south=none,west=none]",
            "minecraft:cyan_concrete",
            "minecraft:smooth_stone_slab[type=top,waterlogged=false]",
        ] {
            registry.intern(descriptor).unwrap();
        }
        intern_companions(&mut registry);
        let mut table = BehaviourTable::new();
        let rules = register_all(&mut registry, &mut table);

        let mut world = World::new(crate::pos::Bounds::new(
            Pos::new(-1, -1, -1),
            Pos::new(3, 3, 3),
        ));
        let wire = registry
            .get("minecraft:redstone_wire[east=none,north=none,power=0,south=none,west=none]")
            .unwrap();
        let dust = Pos::new(0, 0, 0);
        world.set(dust, wire);
        // A full cube to the east with dust on top of it.
        world.set(
            Pos::new(1, 0, 0),
            registry.get("minecraft:cyan_concrete").unwrap(),
        );
        world.set(Pos::new(1, 1, 0), wire);
        assert_eq!(
            crate::wire::connecting_side(&rules, &world, dust, Dir::East, true),
            WireSide::Up
        );
        // The same climb over a top slab is a `side` connection.
        world.set(
            Pos::new(1, 0, 0),
            registry
                .get("minecraft:smooth_stone_slab[type=top,waterlogged=false]")
                .unwrap(),
        );
        assert_eq!(
            crate::wire::connecting_side(&rules, &world, dust, Dir::East, true),
            WireSide::Side
        );
        // Cover the wire and it cannot climb at all.
        assert_eq!(
            crate::wire::connecting_side(&rules, &world, dust, Dir::East, false),
            WireSide::None,
            "a covered wire ignores what is above its neighbour"
        );
    }

    #[test]
    fn an_unrecognised_block_is_left_unregistered_rather_than_guessed() {
        // The whole point: a block we do not implement must be *named*, not
        // silently simulated as something plausible.
        let mut registry = StateRegistry::new();
        let hopper = registry
            .intern("minecraft:hopper[facing=down,enabled=true]")
            .unwrap();
        let mut table = BehaviourTable::new();
        register_all(&mut registry, &mut table);

        assert!(!table.is_registered(hopper), "hopper is not implemented");
        table.note_unknown(hopper);
        let report = table.unknown_report(&registry).expect("must be reported");
        assert!(report.contains("minecraft:hopper"), "{report}");
    }

    #[test]
    fn a_strongly_powered_conductor_re_emits_on_every_face() {
        // Captured with the flying machine: an observer's back strongly powers
        // a slime block, and the piston on the slime's far side reads that
        // signal. Glass-like blocks are not conductors and stay dark.
        let mut registry = StateRegistry::new();
        let observer_on = registry
            .intern("minecraft:observer[facing=west,powered=true]")
            .unwrap();
        let slime = registry.intern("minecraft:slime_block").unwrap();
        let glass = registry.intern("minecraft:white_stained_glass").unwrap();
        registry
            .intern("minecraft:observer[facing=west,powered=false]")
            .unwrap();
        let mut table = BehaviourTable::new();
        let rules = register_all(&mut registry, &mut table);

        let mut world = World::new(crate::pos::Bounds::new(
            Pos::new(0, 0, 0),
            Pos::new(7, 1, 1),
        ));
        // observer(facing west, so its back is east) | slime | reader at x=2
        world.set(Pos::new(0, 0, 0), observer_on);
        world.set(Pos::new(1, 0, 0), slime);
        assert!(
            rules.is_powered(&world, &Default::default(), Pos::new(1, 0, 0), Dir::East),
            "the slime re-emits the strong power behind the observer"
        );

        world.set(Pos::new(1, 0, 0), glass);
        assert!(
            !rules.is_powered(&world, &Default::default(), Pos::new(1, 0, 0), Dir::East),
            "glass does not conduct"
        );
    }

    #[test]
    fn comparator_side_inputs_use_direct_sources_and_ignore_wire_connections() {
        let mut registry = StateRegistry::new();
        let descriptors = [
            ("minecraft:redstone_block", [15, 15, 15, 15, 15, 15]),
            (
                "minecraft:redstone_wire[east=none,north=none,power=7,south=none,west=none]",
                [7, 7, 7, 7, 7, 7],
            ),
            (
                "minecraft:lever[face=wall,facing=east,powered=true]",
                [0, 0, 0, 0, 15, 0],
            ),
            ("minecraft:redstone_torch[lit=true]", [0, 15, 0, 0, 0, 0]),
            (
                "minecraft:observer[facing=west,powered=true]",
                [0, 0, 0, 0, 0, 15],
            ),
            (
                "minecraft:comparator[facing=west,mode=compare,powered=true]",
                [0, 0, 0, 0, 0, 9],
            ),
            ("minecraft:observer[facing=west,powered=false]", [0; 6]),
            ("minecraft:stone", [0; 6]),
        ];
        let states: Vec<_> = descriptors
            .iter()
            .map(|(name, _)| registry.intern(name).unwrap())
            .collect();
        let mut table = BehaviourTable::new();
        let rules = register_all(&mut registry, &mut table);
        let pos = Pos::new(0, 0, 0);
        let mut world = World::new(crate::Bounds::new(Pos::new(-2, -2, -2), Pos::new(2, 2, 2)));
        let mut outputs = crate::behaviour::ComparatorOutputs::new();
        outputs.insert(pos, 9);
        let directions = [
            Dir::Down,
            Dir::Up,
            Dir::North,
            Dir::South,
            Dir::West,
            Dir::East,
        ];
        for (state, (name, expected)) in states.iter().zip(descriptors) {
            world.set(pos, *state);
            for (direction, strength) in directions.into_iter().zip(expected) {
                assert_eq!(
                    rules.control_input_signal(&world, &outputs, pos, direction),
                    strength,
                    "{name} toward {direction:?}"
                );
            }
        }
        // Strongly powered stone emits ordinary power on every face, but is
        // still not a comparator side source. This is the Hipster door's wool.
        world.set(pos, *states.last().unwrap());
        world.set(pos.offset(Dir::West), states[4]);
        assert_eq!(rules.signal_strength(&world, &outputs, pos, Dir::East), 15);
        assert_eq!(
            rules.control_input_signal(&world, &outputs, pos, Dir::East),
            0
        );
    }

    #[test]
    fn powered_components_are_classified_as_sources() {
        let mut registry = StateRegistry::new();
        let off = registry
            .intern("minecraft:repeater[delay=1,facing=east,locked=false,powered=false]")
            .unwrap();
        let on = registry
            .intern("minecraft:repeater[delay=1,facing=east,locked=false,powered=true]")
            .unwrap();
        let mut table = BehaviourTable::new();
        let rules = register_all(&mut registry, &mut table);

        assert!(rules.powered.contains(&on), "a powered repeater emits");
        assert!(!rules.powered.contains(&off), "an unpowered one does not");
        assert!(rules.diodes.contains_key(&off), "both states are diodes");
    }

    #[test]
    fn the_elevators_idle_crafter_is_a_disabled_slot_analog_container() {
        let mut registry = StateRegistry::new();
        let idle = registry
            .intern("minecraft:crafter[crafting=false,orientation=west_up,triggered=false]")
            .unwrap();
        let active = registry
            .intern("minecraft:crafter[crafting=true,orientation=west_up,triggered=true]")
            .unwrap();
        let mut table = BehaviourTable::new();
        let rules = register_all(&mut registry, &mut table);
        assert_eq!(
            table.get(idle).map(|behaviour| behaviour.name()),
            Some("idle-crafter-container")
        );
        assert!(
            !table.is_registered(active),
            "active recipe execution must remain a loud unsupported state"
        );

        let pos = Pos::new(0, 0, 0);
        let mut world = World::new(crate::Bounds::new(pos, pos));
        world.set(pos, idle);
        let mut inventory = crate::inventory::Inventory::empty(9);
        inventory.blocked_slots = 1;
        let mut inventories = crate::inventory::InventoryMap::new();
        inventories.insert(pos, inventory);
        assert_eq!(rules.analog_signal(&world, &inventories, &[], pos), Some(1));
        inventories
            .get_mut(&pos)
            .unwrap()
            .stacks
            .push(crate::inventory::ItemStack {
                slot: 1,
                id: "minecraft:stone".to_string(),
                count: 1,
                contents: None,
            });
        assert_eq!(rules.analog_signal(&world, &inventories, &[], pos), Some(2));
        assert_eq!(rules.container_slots_at(&world, pos), Some(9));
    }

    #[test]
    fn a_hopper_inserts_after_the_crafters_disabled_slot() {
        let hopper_pos = Pos::new(0, 0, 0);
        let crafter_pos = Pos::new(1, 0, 0);
        let mut sim =
            crate::Simulation::new(crate::Bounds::new(Pos::new(-1, -1, -1), Pos::new(2, 1, 1)));
        let hopper = sim
            .registry_mut()
            .intern("minecraft:hopper[enabled=true,facing=east]")
            .unwrap();
        let crafter = sim
            .registry_mut()
            .intern("minecraft:crafter[crafting=false,orientation=west_up,triggered=false]")
            .unwrap();
        intern_companions(sim.registry_mut());
        sim.world_mut().set(hopper_pos, hopper);
        sim.world_mut().set(crafter_pos, crafter);
        let mut source = crate::inventory::Inventory::empty(5);
        source.stacks.push(crate::inventory::ItemStack {
            slot: 0,
            id: "minecraft:stone".to_string(),
            count: 1,
            contents: None,
        });
        sim.set_inventory(hopper_pos, source);
        let mut target = crate::inventory::Inventory::empty(9);
        target.blocked_slots = 1;
        sim.set_inventory(crafter_pos, target);
        {
            let mut table = std::mem::take(sim.behaviours_mut());
            register_all(sim.registry_mut(), &mut table);
            *sim.behaviours_mut() = table;
        }
        sim.add_block_entity_ticker(hopper_pos);
        sim.run(1);

        let target = sim.inventory(crafter_pos).unwrap();
        assert!(
            target.stacks.iter().all(|stack| stack.slot != 0),
            "the disabled slot must reject insertion"
        );
        assert!(target
            .stacks
            .iter()
            .any(|stack| { stack.slot == 1 && stack.id == "minecraft:stone" && stack.count == 1 }));
    }

    /// The blocks that rejected twenty of twenty-eight community doors, each
    /// one an ordinary piece of decoration. Taken from the minimal breaking
    /// sets the batch run bisected out of the real files.
    #[test]
    fn ordinary_decoration_is_building_material() {
        for name in [
            "minecraft:yellow_wool",
            "minecraft:light_blue_wool",
            "minecraft:green_wool",
            "minecraft:white_wool",
            "minecraft:red_concrete",
            "minecraft:yellow_concrete",
            "minecraft:orange_concrete",
            "minecraft:purple_concrete",
            "minecraft:purple_concrete_powder",
            "minecraft:magenta_stained_glass",
            "minecraft:quartz_bricks",
            "minecraft:stone_brick_wall",
            "minecraft:polished_deepslate_wall",
            "minecraft:oak_log",
            "minecraft:sand",
            "minecraft:gray_glazed_terracotta",
            "minecraft:polished_deepslate_stairs",
            "minecraft:cyan_carpet",
            "minecraft:white_stained_glass_pane",
            "minecraft:glow_lichen",
            "minecraft:mushroom_stem",
            "minecraft:ochre_froglight",
            "minecraft:pumpkin",
        ] {
            assert!(
                decor_kind(name).is_some(),
                "{name} should be building material"
            );
        }
    }

    /// Shape drives conduction and hopper suction, so a wall must never be
    /// mistaken for the stone it is cut from.
    #[test]
    fn decoration_keeps_its_shape() {
        for name in [
            "minecraft:stone_brick_wall",
            "minecraft:oak_fence",
            "minecraft:quartz_stairs",
            "minecraft:cyan_carpet",
            "minecraft:glass_pane",
            "minecraft:glow_lichen",
        ] {
            assert_eq!(
                decor_kind(name),
                Some(Decor::Partial),
                "{name} is not a full cell"
            );
            assert!(
                !is_full_cube(&DescriptorRef::parse(name)),
                "{name} must not fill its cell"
            );
            assert!(
                !is_conductor(&DescriptorRef::parse(name)),
                "{name} must not conduct"
            );
        }
        for name in [
            "minecraft:blue_stained_glass",
            "minecraft:birch_leaves",
            "minecraft:ice",
        ] {
            assert_eq!(
                decor_kind(name),
                Some(Decor::Glassy),
                "{name} is glass-like"
            );
            assert!(
                is_full_cube(&DescriptorRef::parse(name)),
                "{name} still fills its cell"
            );
            assert!(
                !is_conductor(&DescriptorRef::parse(name)),
                "{name} must not conduct"
            );
        }
        for name in [
            "minecraft:yellow_wool",
            "minecraft:red_concrete",
            "minecraft:oak_planks",
            "minecraft:mushroom_stem",
            "minecraft:ochre_froglight",
            "minecraft:pumpkin",
        ] {
            assert!(
                is_conductor(&DescriptorRef::parse(name)),
                "{name} is an ordinary solid"
            );
        }
    }

    #[test]
    fn a_mushroom_stem_is_not_a_log_and_soft_decor_breaks_when_pushed() {
        let mut registry = StateRegistry::new();
        let mushroom = registry.intern("minecraft:mushroom_stem").unwrap();
        let crimson = registry.intern("minecraft:crimson_stem").unwrap();
        let pumpkin = registry.intern("minecraft:pumpkin").unwrap();
        let lichen = registry
            .intern("minecraft:glow_lichen[down=false,east=false,north=true,south=false,up=false,waterlogged=false,west=false]")
            .unwrap();
        let mut table = BehaviourTable::new();
        let rules = register_all(&mut registry, &mut table);
        assert!(!rules.logs.contains(&mushroom));
        assert!(rules.logs.contains(&crimson));

        let mut world = World::new(crate::Bounds::new(Pos::new(0, 0, 0), Pos::new(1, 0, 0)));
        world.set(Pos::new(0, 0, 0), pumpkin);
        world.set(Pos::new(1, 0, 0), lichen);
        assert!(rules.destroys(&world, Pos::new(0, 0, 0)));
        assert!(rules.destroys(&world, Pos::new(1, 0, 0)));
    }

    /// `minecraft:piston_head` ends in `_head`. A decoration family that ran
    /// before the implemented blocks claimed it and replaced a piston's arm
    /// with a brick, which broke every door in the corpus — the reason the
    /// material check is the *last* arm of the registration match.
    #[test]
    fn implemented_blocks_outrank_the_decoration_families() {
        let mut registry = StateRegistry::new();
        let head = registry
            .intern("minecraft:piston_head[facing=up,short=false,type=normal]")
            .unwrap();
        let mut table = BehaviourTable::default();
        register_all(&mut registry, &mut table);
        assert_eq!(
            table.get(head).map(|b| b.name()),
            Some("piston_head"),
            "a piston head is an arm, not decoration"
        );
    }

    /// Blocks that carry redstone state are not decoration, however solid they
    /// look. Asserting one away would silently change what a door does.
    #[test]
    fn redstone_components_are_never_called_decoration() {
        for name in [
            "minecraft:waxed_copper_bulb",
            "minecraft:waxed_oxidized_copper_bulb",
            "minecraft:piston_head",
            "minecraft:observer",
            "minecraft:redstone_lamp",
            "minecraft:iron_door",
        ] {
            assert_eq!(
                decor_kind(name),
                None,
                "{name} has behaviour worth modelling"
            );
        }
    }

    /// The whole point, end to end: a build dressed in the decoration that used
    /// to be fatal still loads *and* still works. Twenty of twenty-eight
    /// community doors were rejected outright because a wool block somewhere in
    /// the casing had no behaviour, so this asserts both halves — nothing is
    /// reported unknown, and the piston the decoration surrounds still extends.
    #[test]
    fn a_decorated_build_loads_and_its_piston_still_fires() {
        use crate::Bounds;
        let mut sim = crate::Simulation::new(Bounds::new(Pos::new(0, 0, 0), Pos::new(15, 15, 15)));

        // A note block sitting on wool plays `guitar`, not `harp` — the
        // instrument is read off the block underneath. Interning only harp and
        // basedrum left every other note block without its powered partner and
        // dropped it as unimplemented, which is three more doors in the corpus.
        let decoration = [
            "minecraft:yellow_wool",
            "minecraft:purple_concrete",
            "minecraft:magenta_stained_glass",
            "minecraft:stone_brick_wall",
            "minecraft:polished_deepslate_stairs",
            "minecraft:cyan_carpet",
            "minecraft:oak_log",
            "minecraft:quartz_bricks",
            "minecraft:shroomlight",
            "minecraft:note_block[instrument=guitar,note=0,powered=false]",
        ];
        let mut placed = Vec::new();
        for (i, name) in decoration.iter().enumerate() {
            let id = sim.registry_mut().intern(name).unwrap();
            let at = Pos::new(7, 1 + i as i32, 7);
            sim.world_mut().set(at, id);
            placed.push((at, id, *name));
        }

        let piston = sim
            .registry_mut()
            .intern("minecraft:piston[extended=false,facing=east]")
            .unwrap();
        let lever = sim
            .registry_mut()
            .intern("minecraft:lever[face=floor,facing=north,powered=false]")
            .unwrap();
        let base = sim.registry_mut().intern("minecraft:stone").unwrap();
        sim.world_mut().set(Pos::new(2, 1, 2), piston);
        sim.world_mut().set(Pos::new(2, 0, 3), base);
        sim.world_mut().set(Pos::new(2, 1, 3), lever);

        intern_companions(sim.registry_mut());
        let mut table = std::mem::take(sim.behaviours_mut());
        register_all(sim.registry_mut(), &mut table);
        *sim.behaviours_mut() = table;

        assert_eq!(
            sim.unknown_report(),
            None,
            "ordinary decoration must not reject the build"
        );
        for (at, id, name) in placed {
            assert_eq!(sim.world().get(at), id, "{name} must survive registration");
        }

        sim.use_block(Pos::new(2, 1, 3));
        sim.run_until_quiescent(50);
        assert!(
            Descriptor::parse(
                sim.registry()
                    .descriptor(sim.world().get(Pos::new(2, 1, 2)))
                    .unwrap()
            )
            .flag("extended"),
            "the piston inside the decoration must still extend"
        );
    }
}

#[cfg(test)]
mod indexed_wire_tests {
    use super::*;
    use crate::wire::{WireSide, WireWorld};
    #[test]
    fn every_shape_index_and_api_domain() {
        let mut rules = VanillaRules::default();
        let mut seen = vec![false; 256 * 81];
        let mut world = World::new(crate::Bounds::new(Pos::new(-2,-2,-2), Pos::new(2,2,2)));
        let pos = Pos::new(0,0,0);
        assert_eq!(rules.wire_with_power(&world, pos, 0), None);
        for power in 0..=u8::MAX {
            for n in [WireSide::None, WireSide::Side, WireSide::Up] {
                for s in [WireSide::None, WireSide::Side, WireSide::Up] {
                    for w in [WireSide::None, WireSide::Side, WireSide::Up] {
                        for e in [WireSide::None, WireSide::Side, WireSide::Up] {
                            let sides = [n,s,w,e];
                            let index = wire_shape_index(power, sides);
                            assert!(!seen[index]); seen[index] = true;
                            assert_eq!(rules.wire_with_shape(power, sides), None);
                            rules.wire_shapes.resize(index + 1, None);
                            let id = StateId((index + 1) as u16);
                            rules.wire_shapes[index] = Some(id);
                            rules.wires.insert(id, (power, sides));
                            world.set(pos, id);
                            assert_eq!(rules.wire_with_shape(power, sides), Some(id));
                            assert_eq!(rules.wire_with_power(&world, pos, power), if power <= 15 {Some(id)} else {None});
                        }
                    }
                }
            }
        }
        assert!(seen.into_iter().all(|v| v));
        world.set(pos, StateId(u16::MAX));
        assert_eq!(rules.wire_with_power(&world,pos,0),None);
    }
}
