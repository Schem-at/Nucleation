//! Wiring Minecraft block descriptors to behaviour.
//!
//! Everything else in this crate is deliberately ignorant of Minecraft's block
//! list. [`StateRegistry`] interns opaque strings and behaviours are registered
//! one state at a time. This adapter resolves the versioned Blockpedia facts
//! before the tick loop reads its rule tables.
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

mod companions;
mod descriptor;
mod environment;
pub(crate) mod recipes;
mod register;
mod rules;
#[cfg(test)]
mod tests;

pub use companions::{
    bucket_dispense, bucket_pickup, dispensable_states, intern_companions, parse_command,
    validate_dispenser_contents, validate_dispenser_contents_for_version, BucketDispense,
    BucketPickupOutcome, ParsedCommand,
};
pub(crate) use companions::{is_projectile_egg, measured_egg_version, with_water, without_water};
pub use descriptor::Descriptor;
pub use environment::{
    blast_resistance, container_slots, entity_table, environment_tables, fluid_tables,
    has_dynamic_shape, instrument_below, is_collision_full_cube, is_simulation_component,
    lava_table, max_stack, note_instrument_id, physics_tables, rail_tables, NOTE_INSTRUMENTS,
};
pub(crate) use environment::{is_shulker_box, legacy_minecart_seat, washed_item};
pub use register::{register_all, register_all_at};

use crate::blockpedia::physics::Physics;
use crate::pos::{Dir, Pos};
use crate::state::{StateId, StateSet, StateTable};
#[cfg(feature = "live-wire-plans")]
use std::sync::Arc;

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
pub(crate) const INFO_LIT_WIRE: u32 = 1 << 21;
pub(crate) const INFO_STRONG_POWERED: u32 = 1 << 22;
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

/// Java supplies two independent predicates. A connection is horizontal and
/// queried in the direction from the wire, a support face on the neighbour.
#[derive(Clone, Copy, Debug, Default)]
struct WireFaces {
    connects: u8,
    sturdy: u8,
}

impl WireFaces {
    fn from_physics(physics: Physics) -> Self {
        let mut faces = Self::default();
        for dir in crate::wire::WIRE_SIDES {
            if physics.wire_connects(dir.name()) {
                faces.connects |= 1 << dir as u8;
            }
        }
        for dir in crate::pos::ALL_DIRS {
            if physics.sturdy(dir.name()) {
                faces.sturdy |= 1 << dir as u8;
            }
        }
        faces
    }
}

/// Minecraft's power and movability rules, over whatever states have been seen.
///
/// Built alongside the behaviour registration so both agree on which blocks emit
/// power and which can be shoved.
#[derive(Debug, Clone, Default)]
pub struct VanillaRules {
    /// Compact 4-byte packed power/connection metadata per `StateId` so hot
    /// redstone queries read a single L1-resident `u32` instead of chasing
    /// eight separate rule tables.
    #[cfg(not(feature = "live-wire-plans"))]
    power_info: Vec<u32>,
    #[cfg(feature = "live-wire-plans")]
    power_info: Arc<[u32]>,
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
    /// Every rail's shape, and whether it is a kind that cannot curve.
    rail_shapes: StateTable<(crate::minecart::RailShape, bool)>,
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
    /// Blockpedia's per-state redstone conductor predicate.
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
    /// Compact 1-byte wire shape code (0..81) indexed by `StateId::raw()` for
    /// O(1) `wire_with_power` without HashMap lookups (255 = non-wire).
    wire_shape_code: Vec<u8>,
    /// Compact 1-byte packed piston movability flags indexed by `StateId::raw()`
    /// so `PistonStructureResolver` checks empty/movable/destroys/push_only/sticky
    /// in a single byte load instead of 5 vtable + HashSet lookups per block.
    movability_flags: Vec<u8>,
    /// `isSignalSource` for comparator side inputs, regardless of current power.
    signal_sources: StateSet,
    /// Redstone blocks bypass the direct-signal gate for comparator side inputs.
    redstone_blocks: StateSet,
    /// Blocks dust can climb, including trapdoors and dynamic piston support.
    sturdy_up: StateSet,
    /// Blocks dust can lie on (`RedStoneWireBlock.canSurviveOn`).
    wire_floors: StateSet,
    /// Wool, which no vibration passes.
    muffling: StateSet,
    /// Amethyst, which passes on what a sensor beside it hears.
    resonators: StateSet,
    /// Sculk sensors.
    sensors: StateSet,
    /// Blocks flowing water destroys.
    washable: StateSet,
    /// `PushReaction.DESTROY`: broken by a push rather than carried.
    destroyed_by_push: StateSet,
    /// A leaf state's `distance`, and the log states that count as distance 0.
    leaf_distance: StateTable<u8>,
    scaffold_distances: StateTable<u8>,
    scaffold_supports: StateSet,
    wall_boxes: StateTable<Vec<crate::wall::ShapeBox>>,
    wall_coverage: StateTable<[bool; 5]>,
    moving_pistons: StateSet,
    wall_connections: StateTable<u8>,
    cross_connections: StateTable<[u8; 3]>,
    wall_posts: StateSet,
    wall_post_override: StateSet,
    logs: StateSet,
    /// Cached directional predicates indexed by StateId.
    wire_faces: Vec<WireFaces>,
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
    /// Dry `SimpleWaterloggedBlock` state -> `waterlogged=true` counterpart
    /// (`LiquidBlockContainer.placeLiquid` when infinite water forms a source).
    waterlog_wet: StateTable<StateId>,
    /// Dense O(1) lookup indexed by `StateId::raw()` for `waterlog_wet` (`StateId::AIR` = none).
    waterlog_wet_table: Vec<StateId>,
    /// Shulker-box states (for `MOV_SHULKER` without runtime descriptor parsing).
    shulker_boxes: StateSet,
    /// Vanilla `BlockStateBase.isSolid()` floor predicate for infinite-water
    /// source conversion (`FlowingFluid.getNewLiquid`).
    fluid_floors: StateSet,
    /// Compact 1-byte packed fluid metadata indexed by `StateId::raw()`:
    /// bits 0..=3 = water code (0=none, 1..=7=Flowing(1..=7), 8=Source, 9=Falling),
    /// bit 4 = `FLUID_SOLID`, bit 5 = `FLUID_FLOOR`, bit 6 = `FLUID_WATERLOGGABLE`,
    /// bit 7 = `FLUID_OPEN`.
    fluid_info: Vec<u8>,
    /// Per-state 6-bit mask of full collision faces (`1 << dir as u8`) that
    /// block fluid flow (`FlowingFluid.canPassThroughWall`).
    fluid_blocked_faces: Vec<u8>,
    /// True when any registered state has a partial (non-full-cube) blocked face
    /// such as a slab, stair, or trapdoor.
    has_partial_fluid_walls: bool,
    /// The plain `minecraft:water` state for each legacy `level` value (0..16).
    water_levels: [Option<StateId>; 16],
    /// Lava per state (`minecraft:lava[level=0..=8]`).
    lavas: StateTable<crate::fluid::WaterKind>,
    /// The plain `minecraft:lava` state for each legacy `level` value (0..16).
    lava_levels: [Option<StateId>; 16],
    /// Pre-interned lava-water/ice reaction target states.
    cobblestone_state: Option<StateId>,
    obsidian_state: Option<StateId>,
    stone_state: Option<StateId>,
    basalt_state: Option<StateId>,
    soul_soil_state: Option<StateId>,
    blue_ice_state: Option<StateId>,
    /// Bubble columns: `Some(drag_down)`.
    bubbles: StateTable<bool>,
    /// Pre-interned `minecraft:bubble_column[drag=false]` (0) and `[drag=true]` (1).
    bubble_states: [Option<StateId>; 2],
    /// Pre-interned `minecraft:soul_sand` (enables `drag=false` bubble columns).
    soul_sand_state: Option<StateId>,
    /// Pre-interned `minecraft:magma_block` (enables `drag=true` bubble columns).
    magma_state: Option<StateId>,
    /// States with live block-entity output (comparators and loaded jukeboxes).
    comparators: StateSet,
    /// States that emit in every direction **except** one — a lit redstone
    /// torch, which powers everything but the block beneath it
    /// (`RedstoneTorchBlock.getSignal` returns 0 for a query from below).
    emit_except: StateTable<Dir>,
    /// States whose comparator read comes from the block state itself —
    /// a composter's `level` (0-8).
    state_analog: StateTable<u8>,
    /// Lecterns holding a book, and chiseled bookshelves: their inventory
    /// carries the signal ([`crate::inventory::Inventory::kept_signal`]).
    kept_signals: StateSet,
    /// Powered and activator rail metadata `(is_activator, shape, powered)` for
    /// O(1) chain traversal without parsing block descriptors.
    powered_rails: StateTable<(bool, crate::minecart::RailShape, bool)>,
    /// Dense flat lookup indexed by `StateId::raw()` for zero-hash `powered_rail_at`.
    powered_rail_table: Vec<Option<(bool, crate::minecart::RailShape, bool)>>,
    /// Compact per-state auxiliary flags (`bit 0 = rail_support`, `bit 1 = hopper`, `bit 2 = crafter`).
    extra_flags: Vec<u8>,
    /// Dense per-state analog comparator source classification indexed by `StateId::raw()`:
    /// `0` = none, `1..=16` = static state analog (`kind - 1`), `17` = plain single-block
    /// container (slot count in `container_slots_table`), `18` = chest (lidded/double),
    /// `19` = crafter, `20` = jukebox, `21` = detector rail, `22` = lectern or chiseled
    /// bookshelf (signal kept with the inventory).
    analog_kind: Vec<u8>,
    /// Dense per-state container slot count indexed by `StateId::raw()` (0 = non-container).
    container_slots_table: Vec<u16>,
    /// Composter states and their `level` property (0..=8).
    composters: StateTable<u8>,
    /// Dense per-state composter level table indexed by `StateId::raw()` (`255` = non-composter).
    composter_level_table: Vec<u8>,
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

/// `VanillaRules::wire_shape_code` of a wire with these arms.
#[cfg(feature = "live-wire-plans")]
pub(crate) fn wire_shape_code(sides: [crate::wire::WireSide; 4]) -> u8 {
    wire_shape_index(0, sides) as u8
}

/// The arms behind a shape code below 81.
pub(crate) fn wire_sides_of_code(code: u8) -> [crate::wire::WireSide; 4] {
    use crate::wire::WireSide;
    [27, 9, 3, 1].map(|place| match code / place % 3 {
        0 => WireSide::None,
        1 => WireSide::Side,
        _ => WireSide::Up,
    })
}

/// The values a wire's four side properties take — `RedstoneSide`.
const WIRE_SIDE_VALUES: [&str; 3] = ["none", "side", "up"];
