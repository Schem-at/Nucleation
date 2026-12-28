use super::descriptor::{cross_state, DescriptorRef};
use super::environment::{is_conductor, is_full_cube, is_material, slots_for, washes_away};
use super::{wire_shape_index, VanillaRules, WireFaces, WIRE_SIDE_VALUES};
use crate::behaviour::{
    BehaviourTable, Inert, FLAG_HAS_ENTITY_INSIDE, FLAG_HAS_ON_REMOVED,
    FLAG_HAS_ON_STATE_CHANGED, FLAG_HOPPER_DISABLED, FLAG_NON_TOPO_BOUNDARY, FLAG_NO_NEIGHBOR,
    FLAG_NO_SHAPE_UPDATE, FLAG_PLAIN_WATER, FLAG_SHAPE_WATCHES_WIRE_POWER,
};
use crate::blockpedia::physics::{self, Physics};
use crate::components::{
    Button, CommandBlock, Comparator, ComparatorMode, CopperBulb, CrossCollision, CrossKind, Door,
    Dropper, Hopper, Ice, Lamp, NoteBlock, PressurePlate, Repeater, StatePair, TestAccept, Torch,
    Trapdoor,
};
use crate::observer::Observer;
use crate::piston::Piston;
use crate::pos::{Dir, Pos};
use crate::state::{StateId, StateRegistry};
use std::collections::HashMap;
use std::sync::Arc;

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

/// Blocks that emit a constant full-strength signal.
const CONSTANT_SOURCES: &[&str] = &["minecraft:redstone_block"];

/// Blocks with no behaviour at all, but which are legitimate build material.
///
/// Listing one here asserts it is inert. It is not a way to silence a block that
/// simply has not been implemented — that is what leaving it unregistered is for.
const INERT: &[&str] = &[
    "minecraft:stone",
    "minecraft:smooth_stone",
    "minecraft:cobblestone",
    "minecraft:dirt",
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
    // Shulker boxes are matched by kind in the second registration pass.
    "minecraft:birch_wall_sign",
    "minecraft:player_wall_head",
];

/// Register vanilla behaviour for every state currently in `registry`.
///
/// Returns the rules, which callers may keep to interrogate power or movability.
/// Any state whose block is not recognised is left unregistered on purpose; see the
/// module docs.
pub fn register_all(registry: &mut StateRegistry, table: &mut BehaviourTable) -> VanillaRules {
    register_all_at(registry, table, Pos::new(0, 0, 0))
}

/// Process-wide cache of all 1,296 canonical `minecraft:redstone_wire` descriptors
/// in sorted key order (`east,north,power,south,west`). Avoids re-formatting and
/// allocating 1,296 strings every time a circuit containing dust is constructed.
pub(super) fn canonical_wire_descriptors() -> &'static [Arc<str>] {
    static CACHE: std::sync::OnceLock<Box<[Arc<str>]>> = std::sync::OnceLock::new();
    CACHE.get_or_init(|| {
        const POWER_STRS: [&str; 16] = [
            "0", "1", "2", "3", "4", "5", "6", "7", "8", "9", "10", "11", "12", "13", "14", "15",
        ];
        use std::fmt::Write as _;
        let mut out = Vec::with_capacity(16 * 81);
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
                            out.push(Arc::from(buf.as_str()));
                        }
                    }
                }
            }
        }
        out.into_boxed_slice()
    })
}

/// Fast parser for canonical `minecraft:redstone_wire[east=...,north=...,power=...,south=...,west=...]`.
#[inline]
fn parse_canonical_wire(text: &str) -> Option<(u8, [crate::wire::WireSide; 4])> {
    let rest = text.strip_prefix("minecraft:redstone_wire[east=")?;
    fn parse_side(s: &str) -> Option<(crate::wire::WireSide, &str)> {
        if let Some(r) = s.strip_prefix("none") {
            Some((crate::wire::WireSide::None, r))
        } else if let Some(r) = s.strip_prefix("side") {
            Some((crate::wire::WireSide::Side, r))
        } else if let Some(r) = s.strip_prefix("up") {
            Some((crate::wire::WireSide::Up, r))
        } else {
            None
        }
    }
    let (east, rest) = parse_side(rest)?;
    let rest = rest.strip_prefix(",north=")?;
    let (north, rest) = parse_side(rest)?;
    let rest = rest.strip_prefix(",power=")?;
    let (power, rest) = {
        let b = rest.as_bytes();
        if b.is_empty() || !b[0].is_ascii_digit() {
            return None;
        }
        if b.len() >= 2 && b[1].is_ascii_digit() {
            ((b[0] - b'0') * 10 + (b[1] - b'0'), &rest[2..])
        } else {
            (b[0] - b'0', &rest[1..])
        }
    };
    if power > 15 {
        return None;
    }
    let rest = rest.strip_prefix(",south=")?;
    let (south, rest) = parse_side(rest)?;
    let rest = rest.strip_prefix(",west=")?;
    let (west, rest) = parse_side(rest)?;
    if rest != "]" {
        return None;
    }
    Some((power, [north, south, west, east]))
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
    //
    // Canonical `minecraft:redstone_wire` accounts for 1,296 identical-physics
    // states whenever a build contains dust: handle them on a direct byte-level
    // fast path to avoid 1,296 `DescriptorRef::parse` + `blockpedia::lookup` calls.
    static WIRE_PHYSICS: std::sync::OnceLock<Option<Physics>> = std::sync::OnceLock::new();
    let wire_physics = *WIRE_PHYSICS.get_or_init(|| physics::lookup("minecraft:redstone_wire", |_| None));
    let wire_immovable = wire_physics.is_none_or(|p| {
        p.push_reaction() == "immoveable" || p.has_block_entity() || p.destroy_speed() < 0.0
    });
    let wire_push_reaction = wire_physics.map(|p| p.push_reaction());
    let wire_signal_source = wire_physics.is_some_and(|p| p.signal_source());
    let wire_faces_const = wire_physics.map(WireFaces::from_physics).unwrap_or_default();
    let wire_sturdy_up = wire_physics.is_some_and(|p| p.wire_climb());

    let state_count = registry.len();
    let mut rules = VanillaRules {
        hash_origin: origin,
        wire_faces: vec![WireFaces::default(); state_count],
        ..VanillaRules::default()
    };

    let mut raw_non_wire: Vec<(StateId, Arc<str>)> = Vec::with_capacity(state_count.min(256));
    let mut fast_wires: Vec<(StateId, u8)> = Vec::new();
    let mut has_any_wire = false;
    for (raw, d) in registry.descriptors_slice().iter().enumerate() {
        let id = StateId(raw as u16);
        if let Some((power, sides)) = parse_canonical_wire(d) {
            if !has_any_wire {
                has_any_wire = true;
                rules.wire_shapes.resize(16 * 81, None);
            }
            if wire_immovable {
                rules.immovable.push(id);
            }
            match wire_push_reaction {
                Some("push") => rules.push_only.push(id),
                Some("popped") => rules.destroyed_by_push.push(id),
                _ => {}
            }
            if wire_signal_source {
                rules.signal_sources.push(id);
            }
            rules.washable.push(id);
            rules.wire_faces[raw] = wire_faces_const;
            if wire_sturdy_up {
                rules.sturdy_up.push(id);
            }
            rules.wires.insert(id, (power, sides));
            rules.wire_shapes[wire_shape_index(power, sides)] = Some(id);
            fast_wires.push((id, power));
        } else {
            raw_non_wire.push((id, Arc::clone(d)));
        }
    }
    let descriptors: Vec<(StateId, DescriptorRef<'_>)> = raw_non_wire
        .iter()
        .map(|(id, d)| (*id, DescriptorRef::parse(d)))
        .collect();
    for (id, descriptor) in &descriptors {
        let is_shulker = descriptor.kind() == "minecraft:shulker_box";
        if is_shulker {
            rules.shulker_boxes.push(*id);
        }
        let slots = slots_for(descriptor.name, is_shulker);
        let number = |key: &str| -> u8 {
            let value = descriptor.get(key).and_then(|v| v.parse().ok());
            value.unwrap_or(0)
        };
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
            n if slots.is_some() => {
                rules.containers.insert(*id, slots.unwrap());
                if n == "minecraft:crafter" {
                    rules.crafters.push(*id);
                }
                if n == "minecraft:hopper" {
                    rules.hoppers.push(*id);
                }
                if n == "minecraft:jukebox" {
                    rules.jukeboxes.push(*id);
                }
                if n == "minecraft:chiseled_bookshelf" {
                    rules.kept_signals.push(*id);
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
        // PistonBaseBlock is registered as immoveable. Piston movement
        // explicitly allows retracted bases and rejects extended ones.
        let immovable = descriptor.physics.map_or(!is_lightning_rod(descriptor.name), |p| {
            if p.kind() == "minecraft:piston_base" {
                descriptor.flag("extended")
            } else {
                p.push_reaction() == "immoveable" || p.has_block_entity() || p.destroy_speed() < 0.0
            }
        });
        if immovable {
            rules.immovable.push(*id);
        }
        match descriptor.physics.map(|p| p.push_reaction()) {
            Some("push") => rules.push_only.push(*id),
            Some("popped") => rules.destroyed_by_push.push(*id),
            _ => {}
        }
        if is_full_cube(descriptor) {
            rules.full_cubes.push(*id);
        }
        if descriptor.name.ends_with("_wool") {
            rules.muffling.push(*id);
        }
        if descriptor.name == "minecraft:amethyst_block" {
            rules.resonators.push(*id);
        }
        if is_sensor(descriptor.name) {
            rules.sensors.push(*id);
        }
        if washes_away(descriptor) {
            rules.washable.push(*id);
        }
        if is_conductor(descriptor) {
            rules.conductors.push(*id);
        }
        let mut blocked_faces = 0u8;
        if is_full_cube(descriptor) {
            blocked_faces = 0x3F;
        } else if descriptor.kind() == "minecraft:slab" {
            blocked_faces = match descriptor.get("type") {
                Some("bottom") => 1 << (Dir::Down as u8),
                Some("top") => 1 << (Dir::Up as u8),
                Some("double") => 0x3F,
                _ => 0,
            };
        } else if descriptor.trapdoor() {
            if descriptor.flag("open") {
                if let Some(facing) = descriptor.facing() {
                    blocked_faces = 1 << (facing.opposite() as u8);
                }
            } else if descriptor.get("half") == Some("top") {
                blocked_faces = 1 << (Dir::Up as u8);
            } else {
                blocked_faces = 1 << (Dir::Down as u8);
            }
        } else if descriptor.kind() == "minecraft:stair" {
            blocked_faces |= if descriptor.get("half") == Some("top") {
                1 << (Dir::Up as u8)
            } else {
                1 << (Dir::Down as u8)
            };
            if let Some(facing) = descriptor.facing() {
                let cw = match facing {
                    Dir::North => Dir::East,
                    Dir::East => Dir::South,
                    Dir::South => Dir::West,
                    Dir::West => Dir::North,
                    other => other,
                };
                let ccw = match facing {
                    Dir::North => Dir::West,
                    Dir::West => Dir::South,
                    Dir::South => Dir::East,
                    Dir::East => Dir::North,
                    other => other,
                };
                match descriptor.get("shape") {
                    Some("straight") | None => blocked_faces |= 1 << (facing as u8),
                    Some("inner_left") => {
                        blocked_faces |= (1 << (facing as u8)) | (1 << (ccw as u8));
                    }
                    Some("inner_right") => {
                        blocked_faces |= (1 << (facing as u8)) | (1 << (cw as u8));
                    }
                    _ => {}
                }
            }
        }
        let raw_idx = id.raw() as usize;
        if rules.fluid_blocked_faces.len() <= raw_idx {
            rules.fluid_blocked_faces.resize(raw_idx + 1, 0);
        }
        rules.fluid_blocked_faces[raw_idx] = blocked_faces;
        if blocked_faces != 0 && blocked_faces != 0x3F {
            rules.has_partial_fluid_walls = true;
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
                if usize::from(level) < rules.water_levels.len() {
                    rules.water_levels[usize::from(level)] = Some(*id);
                }
            }
            "minecraft:lava" => {
                let level = descriptor
                    .get("level")
                    .and_then(|l| l.parse().ok())
                    .unwrap_or(0);
                rules
                    .lavas
                    .insert(*id, crate::fluid::WaterKind::from_level(level));
                if usize::from(level) < rules.lava_levels.len() {
                    rules.lava_levels[usize::from(level)] = Some(*id);
                }
            }
            "minecraft:cobblestone" => {
                rules.cobblestone_state = Some(*id);
            }
            "minecraft:obsidian" => {
                rules.obsidian_state = Some(*id);
            }
            "minecraft:stone" => {
                rules.stone_state = Some(*id);
            }
            "minecraft:basalt" => {
                rules.basalt_state = Some(*id);
            }
            "minecraft:soul_soil" => {
                rules.soul_soil_state = Some(*id);
            }
            "minecraft:blue_ice" => {
                rules.blue_ice_state = Some(*id);
            }
            "minecraft:bubble_column" => {
                // A bubble column's fluid state is a full water source.
                let drag = descriptor.get("drag") == Some("true");
                rules.waters.insert(*id, crate::fluid::WaterKind::Source);
                rules.bubbles.insert(*id, drag);
                rules.bubble_states[usize::from(drag)] = Some(*id);
            }
            "minecraft:soul_sand" => {
                rules.soul_sand_state = Some(*id);
            }
            "minecraft:magma_block" => {
                rules.magma_state = Some(*id);
            }
            // A comparator reads a cauldron's fill level directly: 0 when
            // empty, 1-3 for the layers of a water or powder-snow cauldron,
            // and a full 3 for lava, which has no partial states.
            n if descriptor.cauldron() => {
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
            _ if descriptor.bulb() => {
                rules.state_analog.insert(*id, 15 * u8::from(descriptor.flag("lit")));
            }
            "minecraft:cake" => {
                rules.state_analog.insert(*id, (7 - number("bites").min(7)) * 2);
            }
            n if n == "minecraft:candle_cake" || n.ends_with("_candle_cake") => {
                rules.state_analog.insert(*id, 14);
            }
            "minecraft:respawn_anchor" => {
                rules.state_analog.insert(*id, number("charges").min(4) * 15 / 4);
            }
            "minecraft:beehive" | "minecraft:bee_nest" => {
                rules.state_analog.insert(*id, number("honey_level"));
            }
            "minecraft:end_portal_frame" => {
                rules.state_analog.insert(*id, 15 * u8::from(descriptor.flag("eye")));
            }
            "minecraft:lectern" if descriptor.flag("has_book") => {
                rules.kept_signals.push(*id);
            }
            "minecraft:composter" => {
                let level = descriptor
                    .get("level")
                    .and_then(|l| l.parse().ok())
                    .unwrap_or(0);
                rules.state_analog.insert(*id, level);
                rules.composters.insert(*id, level);
            }
            _ => {
                if descriptor.get("waterlogged") == Some("true") {
                    rules.waters.insert(*id, crate::fluid::WaterKind::Source);
                } else if descriptor.get("waterlogged") == Some("false")
                    && !(descriptor.kind() == "minecraft:slab"
                        && descriptor.get("type") == Some("double"))
                {
                    if let Some(wet_id) = registry.get(&descriptor.with("waterlogged", "true")) {
                        rules.waterlog_wet.insert(*id, wet_id);
                    }
                }
            }
        }
        // Vanilla `BlockStateBase.isSolid()` floor predicate for infinite water
        // (`FlowingFluid.getNewLiquid`).
        let is_fluid_floor = is_full_cube(descriptor)
            || descriptor.cross_kind().is_some()
            || descriptor.kind() == "minecraft:wall"
            || descriptor.trapdoor()
            || descriptor.door()
            || matches!(
                descriptor.kind(),
                "minecraft:fence_gate" | "minecraft:slab" | "minecraft:stair" | "minecraft:anvil"
            )
            || matches!(
                descriptor.name,
                "minecraft:piston"
                    | "minecraft:sticky_piston"
                    | "minecraft:piston_head"
                    | "minecraft:hopper"
                    | "minecraft:soul_sand"
                    | "minecraft:chest"
                    | "minecraft:trapped_chest"
                    | "minecraft:composter"
                    | "minecraft:cauldron"
                    | "minecraft:water_cauldron"
                    | "minecraft:lava_cauldron"
                    | "minecraft:powder_snow_cauldron"
                    | "minecraft:daylight_detector"
                    | "minecraft:enchanting_table"
                    | "minecraft:lectern"
                    | "minecraft:stonecutter"
                    | "minecraft:grindstone"
                    | "minecraft:bell"
                    | "minecraft:brewing_stand"
            );
        if is_fluid_floor {
            rules.fluid_floors.push(*id);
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
            n if descriptor.kind() == "minecraft:weighted_pressure_plate"
                || n == "minecraft:target"
                || is_sensor(n) =>
            {
                analog_power(descriptor).is_some_and(|power| power > 0)
            }
            _ if matches!(descriptor.kind(), "minecraft:button" | "minecraft:pressure_plate") => {
                descriptor.flag("powered")
            }
            // `DetectorRailBlock.getSignal` answers 15 whenever POWERED.
            "minecraft:detector_rail" | "minecraft:tripwire_hook" => descriptor.flag("powered"),
            "minecraft:redstone_torch" | "minecraft:redstone_wall_torch" => descriptor.flag("lit"),
            "minecraft:lever" => descriptor.flag("powered"),
            n if is_lightning_rod(n) => descriptor.flag("powered"),
            "minecraft:jukebox" => descriptor.flag("has_record"),
            _ => false,
        };
        if let Some(physics) = descriptor.physics {
            if physics.signal_source() || is_lightning_rod(descriptor.name) {
                rules.signal_sources.push(*id);
            }
            rules.wire_faces[id.raw() as usize] = WireFaces::from_physics(physics);
        } else if is_lightning_rod(descriptor.name) {
            rules.signal_sources.push(*id);
        }
        if descriptor.leaves() {
            let distance = descriptor
                .get("distance")
                .and_then(|d| d.parse().ok())
                .unwrap_or(7);
            rules.leaf_distance.insert(*id, distance);
        }
        // `BlockTags.LOGS` members answer 0, which is what pulls a nearby
        // leaf's distance down to 1.
        if descriptor.tagged("minecraft:logs") {
            rules.logs.push(*id);
        }
        if descriptor.name == "minecraft:scaffolding" {
            rules.scaffold_distances.insert(*id,
                descriptor.get("distance").and_then(|v| v.parse().ok()).unwrap_or(7));
        }
        // A full support face is distinct from a full collision cube.
        if descriptor.physics.is_some_and(|p| p.sturdy_up()) {
            rules.scaffold_supports.push(*id);
            rules.wire_floors.push(*id);
        } else if descriptor.name == "minecraft:hopper" {
            rules.wire_floors.push(*id);
        }
        // MovingPistonBlock asks the block entity for its carried shape.
        // Empty-world data alone would lose a connection during travel.
        let moving = descriptor.name == "minecraft:moving_piston";
        if moving {
            rules.moving_pistons.push(*id);
        }
        if moving || descriptor.physics.is_some_and(|p| p.wire_climb()) {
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
            if matches!(descriptor.kind(), "minecraft:pressure_plate" | "minecraft:weighted_pressure_plate")
                || descriptor.name == "minecraft:detector_rail"
                || is_sensor(descriptor.name)
            {
                rules.strong_into.insert(*id, Dir::Down);
            }
            // A calibrated sensor listens to its back and gives it nothing.
            if descriptor.name == "minecraft:calibrated_sculk_sensor" {
                if let Some(facing) = descriptor.facing() {
                    rules.emit_except.insert(*id, facing.opposite());
                }
            }
            // `TripWireHookBlock.getDirectSignal`: into the block it hangs on.
            if descriptor.name == "minecraft:tripwire_hook" {
                if let Some(facing) = descriptor.facing() {
                    rules.strong_into.insert(*id, facing.opposite());
                }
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
            if descriptor.kind() == "minecraft:button" {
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
            // `LightningRodBlock.getDirectSignal`: strongly powers the mounted
            // support block (`pos.relative(FACING.getOpposite())`) while emitting
            // weak power 15 in all six directions.
            if is_lightning_rod(descriptor.name) {
                let facing = descriptor.facing().unwrap_or(Dir::Up);
                rules.strong_into.insert(*id, facing.opposite());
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
            "minecraft:rail"
                | "minecraft:powered_rail"
                | "minecraft:detector_rail"
                | "minecraft:activator_rail"
        ) {
            let shape = descriptor.get("shape").and_then(crate::minecart::RailShape::from_name);
            if let Some(shape) = shape {
                rules.rail_shapes.insert(*id, (shape, descriptor.name != "minecraft:rail"));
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
    let walls = descriptors.iter().any(|(_, d)| d.kind() == "minecraft:wall");
    let crosses = descriptors
        .iter()
        .any(|(_, d)| d.cross_kind().is_some());
    if walls || crosses {
        for &(id, _) in &fast_wires {
            if crosses {
                rules.cross_connections.insert(id, [0; 3]);
            }
            if walls {
                rules.wall_coverage.insert(id, [false; 5]);
                rules.wall_boxes.insert(id, Vec::new());
                rules.wall_connections.insert(id, 0);
            }
        }
        for (id, d) in &descriptors {
            let owned = d.to_owned();
            let n = d.name;
            let kind = d.cross_kind();
            // A pane directly above a wall covers exactly the arms it joins.
            let boxes = if kind.is_some() {
                crate::collision::Shape::from_descriptor(&owned).parts
            } else {
                crate::wall::boxes(&owned, is_full_cube(d))
            };
            let mut sturdy = 0;
            let mut gates = 0;
            let exception = d.leaves() || d.kind() == "minecraft:shulker_box"
                || matches!(n, "minecraft:barrier" | "minecraft:pumpkin" | "minecraft:carved_pumpkin"
                    | "minecraft:jack_o_lantern" | "minecraft:melon");
            for face in crate::wall::SIDES {
                let gate = d.kind() == "minecraft:fence_gate" && d.facing().is_some_and(|f|
                    matches!(f, Dir::North | Dir::South) != matches!(face, Dir::North | Dir::South));
                if gate {
                    gates |= 1 << face as u8;
                }
                if !exception && crate::wall::covers(&boxes, face, [0.; 2], [1.; 2]) {
                    sturdy |= 1 << face as u8;
                }
            }
            let pane = if d.kind() == "minecraft:wall" || kind == Some(CrossKind::Pane) {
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
            if d.kind() == "minecraft:wall" && d.flag("up") { rules.wall_posts.push(*id); }
            if d.tagged("minecraft:wall_post_override") {
                rules.wall_post_override.push(*id);
            }
            rules.wall_coverage.insert(*id, crate::wall::bottom_cover(&boxes));
            rules.wall_boxes.insert(*id, boxes);
            rules.wall_connections.insert(*id, pane | gates);
        }
    }

    // Build the compact packed power/connection table once all rules are ready.
    rules.build_power_info(state_count);

    // Behaviours only read the completed rules. Share that immutable table
    // instead of deep-cloning every map into every registered state.
    let rules = Arc::new(rules);
    table.installed_rules = Some(rules.clone());
    // Register all canonical wire states first on the direct fast path.
    for &(id, power) in &fast_wires {
        table.register_vanilla_wire(
            id,
            crate::wire::Wire {
                power_level: power,
                rules: rules.clone(),
            },
        );
    }

    // Second pass: register behaviour, resolving paired states through the
    // registry so a block can find its own opposite.
    let mut wall_families = HashMap::<String, Arc<[Option<StateId>; 162]>>::new();
    let mut note_instrument_table: Option<Arc<[u8]>> = None;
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

        if INERT.contains(&name) || descriptor.kind() == "minecraft:shulker_box" {
            if descriptor.flag("waterlogged") {
                table.register_vanilla(
                    *id,
                    Box::new(crate::fluid::WaterloggedInert {
                        rules: rules.clone(),
                    }),
                    FLAG_NO_NEIGHBOR,
                );
            } else {
                table.register_inert(*id, Inert::new("vanilla"));
            }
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
                let next_delay = if delay >= 4 { 1 } else { delay + 1 };
                let cycled = registry.get(&descriptor.with("delay", &next_delay.to_string()));
                table.register_vanilla_repeater(
                    *id,
                    Repeater {
                        facing,
                        delay,
                        powered: descriptor.flag("powered"),
                        states,
                        cycled,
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
                    },
                );
            }
            "minecraft:comparator" => {
                let Some(facing) = descriptor.facing() else {
                    continue;
                };
                let Some(states) = powered_pair(registry, descriptor) else {
                    continue;
                };
                table.register_vanilla_comparator(
                    *id,
                    Comparator {
                        facing,
                        powered: descriptor.flag("powered"),
                        mode: match descriptor.get("mode") {
                            Some("subtract") => ComparatorMode::Subtract,
                            _ => ComparatorMode::Compare,
                        },
                        states,
                        toggled: {
                            let mode = match descriptor.get("mode") {
                                Some("subtract") => "compare",
                                _ => "subtract",
                            };
                            let state = |on| {
                                registry
                                    .get(&descriptor.with_values([("mode", mode), ("powered", on)]))
                            };
                            state("false").zip(state("true")).map(|(off, on)| StatePair { off, on })
                        },
                        power: rules.clone(),
                    },
                );
            }
            "minecraft:observer" => {
                let Some(facing) = descriptor.facing() else {
                    continue;
                };
                let Some(states) = powered_pair(registry, descriptor) else {
                    continue;
                };
                table.register_vanilla_observer(
                    *id,
                    Observer {
                        facing,
                        powered: descriptor.flag("powered"),
                        states,
                    },
                );
            }
            _ if descriptor.kind() == "minecraft:button" => {
                let Some(states) = powered_pair(registry, descriptor) else {
                    continue;
                };
                let Some(attached) = lever_attachment(descriptor) else {
                    continue;
                };
                let powered = descriptor.flag("powered");
                let wooden = !descriptor.tagged("minecraft:stone_buttons");
                let shape = button_shape(descriptor, powered);
                table.register_vanilla_button(
                    *id,
                    Button {
                        powered,
                        states,
                        // BlockSetType: the stone family presses for 20 game
                        // ticks, every wooden one for 30.
                        duration: if wooden { 30 } else { 20 },
                        attached,
                        wooden,
                        shape,
                        power: rules.clone(),
                    },
                );
            }
            "minecraft:bell" => {
                let Some(states) = powered_pair(registry, descriptor) else {
                    continue;
                };
                table.register_vanilla(
                    *id,
                    Box::new(crate::components::Bell {
                        powered: descriptor.flag("powered"),
                        states,
                        power: rules.clone(),
                    }),
                    FLAG_NO_SHAPE_UPDATE,
                );
            }
            "minecraft:redstone_lamp" => {
                let Some(states) = lit_pair(registry, descriptor) else {
                    continue;
                };
                table.register_vanilla_lamp(
                    *id,
                    Lamp {
                        lit: descriptor.flag("lit"),
                        states,
                        power: rules.clone(),
                    },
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
            _ if descriptor.bulb() => {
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
            _ if descriptor.door() => {
                let Some(states) = trapdoor_pair(registry, descriptor) else {
                    continue;
                };
                // `half` says which way the other half lies. Anything else is
                // not a door state we can reason about, so leave it unregistered.
                let (my_half, other_half, partner_half) = match descriptor.get("half") {
                    Some("lower") => ("lower", Dir::Up, "upper"),
                    Some("upper") => ("upper", Dir::Down, "lower"),
                    _ => continue,
                };
                // Every state of *this* door block in the opposite half, paired
                // with the corresponding mirrored state of *this* half. Keyed
                // on the block name, so an oak door stacked on an iron one is
                // two broken halves rather than one tall door.
                let partner: std::sync::Arc<[(StateId, StateId)]> = descriptors
                    .iter()
                    .filter(|(_, d)| {
                        d.name == descriptor.name && d.get("half") == Some(partner_half)
                    })
                    .map(|(sid, d)| {
                        let mirrored = registry.get(&d.with("half", my_half)).unwrap_or(*id);
                        (*sid, mirrored)
                    })
                    .collect();
                table.register_vanilla(
                    *id,
                    Box::new(Door {
                        powered: descriptor.flag("powered"),
                        other_half,
                        states,
                        by_hand: opens_by_hand(descriptor)
                            .then(|| {
                                let open = flipped(descriptor, "open");
                                Some([
                                    registry.get(&descriptor.with("open", open))?,
                                    registry.get(&descriptor.with_values([
                                        ("open", open),
                                        ("half", partner_half),
                                    ]))?,
                                ])
                            })
                            .flatten(),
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
                        by_hand: None,
                        power: rules.clone(),
                    }),
                    FLAG_NO_SHAPE_UPDATE,
                );
            }
            // A fence gate's power response is a trapdoor's exactly: `open` and
            // `powered` written together, quietly, off the plain neighbour signal.
            _ if descriptor.kind() == "minecraft:fence_gate" => {
                let Some(states) = trapdoor_pair(registry, descriptor) else {
                    continue;
                };
                table.register_vanilla(
                    *id,
                    Box::new(Trapdoor {
                        powered: descriptor.flag("powered"),
                        states,
                        by_hand: opened_by_hand(registry, descriptor),
                        power: rules.clone(),
                    }),
                    FLAG_NO_SHAPE_UPDATE,
                );
            }
            _ if descriptor.trapdoor() => {
                let Some(states) = trapdoor_pair(registry, descriptor) else {
                    continue;
                };
                if descriptor.flag("waterlogged") {
                    table.register_vanilla(
                        *id,
                        Box::new(crate::components::WaterloggedTrapdoor {
                            powered: descriptor.flag("powered"),
                            states,
                            by_hand: opened_by_hand(registry, descriptor),
                            rules: rules.clone(),
                        }),
                        0,
                    );
                } else {
                    table.register_vanilla(
                        *id,
                        Box::new(Trapdoor {
                            powered: descriptor.flag("powered"),
                            states,
                            by_hand: opened_by_hand(registry, descriptor),
                            power: rules.clone(),
                        }),
                        FLAG_NO_SHAPE_UPDATE,
                    );
                }
            }
            // Weighted plates carry `power` rather than `powered`, so they must
            // be turned away *before* this arm — matching `_pressure_plate` and
            // then bailing out of `powered_pair` would consume them here and
            // starve the arm further down that actually handles them.
            _ if descriptor.kind() == "minecraft:pressure_plate" => {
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
                        senses_items: !descriptor.tagged("minecraft:stone_pressure_plates"),
                        power: rules.clone(),
                    }),
                    FLAG_NO_NEIGHBOR
                        | FLAG_NO_SHAPE_UPDATE
                        | FLAG_HAS_ENTITY_INSIDE
                        | FLAG_HAS_ON_REMOVED,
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
                let instrument_states = std::array::from_fn(|i| {
                    registry.get(&descriptor.with("instrument", super::NOTE_INSTRUMENTS[i]))
                });
                let raw_instrument = descriptor.get("instrument").unwrap_or("harp");
                let (instrument, instrument_id) = match super::NOTE_INSTRUMENTS
                    .iter()
                    .position(|&known| known == raw_instrument)
                {
                    Some(idx) => (super::NOTE_INSTRUMENTS[idx], idx as u8),
                    None => ("harp", 0u8),
                };
                let instrument_table = note_instrument_table
                    .get_or_insert_with(|| {
                        let table: Vec<u8> = registry
                            .descriptors_slice()
                            .iter()
                            .map(|desc| {
                                super::note_instrument_id(super::environment::instrument_below(
                                    desc,
                                ))
                            })
                            .collect();
                        table.into()
                    })
                    .clone();
                table.register_vanilla(
                    *id,
                    Box::new(NoteBlock {
                        powered: descriptor.flag("powered"),
                        states,
                        cycled,
                        instrument,
                        instrument_id,
                        instrument_states,
                        instrument_table,
                        power: rules.clone(),
                    }),
                    FLAG_NON_TOPO_BOUNDARY,
                );
            }
            "minecraft:redstone_torch" => {
                let Some(states) = lit_pair(registry, descriptor) else {
                    continue;
                };
                table.register_vanilla_torch(
                    *id,
                    Torch {
                        attached: Dir::Down,
                        lit: descriptor.flag("lit"),
                        states,
                        power: rules.clone(),
                    },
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
                table.register_vanilla_torch(
                    *id,
                    Torch {
                        attached: facing.opposite(),
                        lit: descriptor.flag("lit"),
                        states,
                        power: rules.clone(),
                    },
                );
            }
            _ if descriptor.cross_kind().is_some() => {
                let kind = descriptor.cross_kind().unwrap();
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
                    FLAG_NO_NEIGHBOR | FLAG_SHAPE_WATCHES_WIRE_POWER,
                );
            }
            _ if descriptor.kind() == "minecraft:wall" => {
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
                    FLAG_NO_NEIGHBOR | FLAG_SHAPE_WATCHES_WIRE_POWER,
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
                let dry = ["false", "true"].map(|bottom| {
                    registry.get(&descriptor.with_values([
                        ("distance", "7"),
                        ("bottom", bottom),
                        ("waterlogged", "false"),
                    ]))
                });
                table.register_vanilla(
                    *id,
                    Box::new(crate::scaffolding::Scaffolding {
                        dry,
                        distance: descriptor.get("distance").and_then(|v| v.parse().ok()).unwrap_or(7),
                        waterlogged: descriptor.flag("waterlogged"), family, rules: rules.clone(),
                    }),
                    FLAG_NO_NEIGHBOR | FLAG_HAS_ON_STATE_CHANGED,
                );
            }
            "minecraft:grass_block" | "minecraft:mycelium" | "minecraft:podzol" => {
                if let (Some(snowy_false), Some(snowy_true)) = (
                    registry.get(&descriptor.with("snowy", "false")),
                    registry.get(&descriptor.with("snowy", "true")),
                ) {
                    table.register_vanilla(
                        *id,
                        Box::new(crate::components::SnowyBlock {
                            snowy_false,
                            snowy_true,
                        }),
                        FLAG_NO_NEIGHBOR,
                    );
                }
            }
            _ if descriptor.leaves() => {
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
                    FLAG_NO_NEIGHBOR | FLAG_SHAPE_WATCHES_WIRE_POWER,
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
                if let Some(fast_head) = crate::piston::FastPistonHead::from_slice(&bases, facing) {
                    table.register_vanilla_piston_head(*id, fast_head);
                } else {
                    table.register_vanilla(
                        *id,
                        Box::new(crate::piston::PistonHead { bases, facing }),
                        FLAG_HAS_ON_REMOVED,
                    );
                }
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
                table.register_vanilla_piston(
                    *id,
                    Piston {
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
                    },
                );
            }
            "minecraft:creaking_heart" => {
                table.register_vanilla(
                    *id,
                    Box::new(crate::components::CreakingHeart),
                    FLAG_NO_NEIGHBOR | FLAG_NO_SHAPE_UPDATE | FLAG_HAS_ON_REMOVED,
                );
            }
            "minecraft:furnace" | "minecraft:blast_furnace" | "minecraft:smoker" => {
                let lit = |value| registry.get(&descriptor.with("lit", value)).unwrap_or(*id);
                table.register_vanilla(
                    *id,
                    Box::new(crate::components::Furnace {
                        states: StatePair {
                            off: lit("false"),
                            on: lit("true"),
                        },
                    }),
                    FLAG_NO_NEIGHBOR
                        | FLAG_NO_SHAPE_UPDATE
                        | FLAG_NON_TOPO_BOUNDARY
                        | FLAG_HAS_ON_REMOVED,
                );
            }
            "minecraft:jukebox" => {
                table.register_vanilla(
                    *id,
                    Box::new(crate::components::Jukebox),
                    FLAG_NO_NEIGHBOR | FLAG_NO_SHAPE_UPDATE | FLAG_HAS_ON_REMOVED,
                );
            }
            "minecraft:composter" => {
                let level = descriptor
                    .get("level")
                    .and_then(|l| l.parse().ok())
                    .unwrap_or(0u8)
                    .min(8);
                let mut levels = [StateId::AIR; 9];
                let mut complete = true;
                for (l, slot) in levels.iter_mut().enumerate() {
                    if let Some(sid) = registry.get(&format!("minecraft:composter[level={l}]")) {
                        *slot = sid;
                    } else {
                        complete = false;
                        break;
                    }
                }
                if complete {
                    table.register_vanilla(
                        *id,
                        Box::new(crate::components::Composter { level, levels }),
                        FLAG_NO_NEIGHBOR | FLAG_NO_SHAPE_UPDATE | FLAG_NON_TOPO_BOUNDARY,
                    );
                } else {
                    table.register_inert(*id, Inert::new("composter"));
                }
            }
            "minecraft:hopper" => {
                let Some(facing) = descriptor.facing() else {
                    continue;
                };
                let Some(states) = enabled_pair(registry, descriptor) else {
                    continue;
                };
                let enabled = descriptor.get("enabled") != Some("false");
                table.register_vanilla(
                    *id,
                    Box::new(Hopper {
                        facing,
                        enabled,
                        states,
                        power: rules.clone(),
                    }),
                    FLAG_NO_SHAPE_UPDATE
                        | FLAG_NON_TOPO_BOUNDARY
                        | FLAG_HAS_ENTITY_INSIDE
                        | if enabled { 0 } else { FLAG_HOPPER_DISABLED },
                );
            }
            "minecraft:crafter" => {
                let front = match descriptor
                    .get("orientation")
                    .and_then(|o| o.split('_').next())
                {
                    Some("down") => Dir::Down,
                    Some("up") => Dir::Up,
                    Some("north") => Dir::North,
                    Some("south") => Dir::South,
                    Some("west") => Dir::West,
                    Some("east") => Dir::East,
                    _ => continue,
                };
                let states = [
                    registry.get(&descriptor.with_values([
                        ("crafting", "false"),
                        ("triggered", "false"),
                    ])),
                    registry.get(&descriptor.with_values([
                        ("crafting", "true"),
                        ("triggered", "false"),
                    ])),
                    registry.get(&descriptor.with_values([
                        ("crafting", "false"),
                        ("triggered", "true"),
                    ])),
                    registry.get(&descriptor.with_values([
                        ("crafting", "true"),
                        ("triggered", "true"),
                    ])),
                ];
                let [Some(s0), Some(s1), Some(s2), Some(s3)] = states else {
                    // Fallback when companions were not interned (e.g. direct unit tests):
                    // preserve passive container registration for idle crafter states.
                    if !descriptor.flag("triggered") && !descriptor.flag("crafting") {
                        table.register_inert(*id, Inert::new("crafter"));
                    }
                    continue;
                };
                table.register_vanilla(
                    *id,
                    Box::new(crate::components::Crafter {
                        front,
                        triggered: descriptor.flag("triggered"),
                        crafting: descriptor.flag("crafting"),
                        states: [s0, s1, s2, s3],
                        power: rules.clone(),
                    }),
                    FLAG_NO_SHAPE_UPDATE | FLAG_NON_TOPO_BOUNDARY | FLAG_HAS_ON_REMOVED,
                );
            }
            "minecraft:tnt" => {
                table.register_vanilla(
                    *id,
                    Box::new(crate::components::Tnt {
                        power: rules.clone(),
                    }),
                    FLAG_NO_SHAPE_UPDATE,
                );
            }
            "minecraft:cactus" => {
                table.register_vanilla(
                    *id,
                    Box::new(crate::components::Cactus),
                    FLAG_NO_NEIGHBOR | FLAG_NO_SHAPE_UPDATE,
                );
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
                    FLAG_NO_SHAPE_UPDATE | FLAG_NON_TOPO_BOUNDARY,
                );
            }
            "minecraft:lever" => {
                let Some(attached) = lever_attachment(descriptor) else {
                    continue;
                };
                let Some(states) = powered_pair(registry, descriptor) else {
                    continue;
                };
                table.register_vanilla_lever(
                    *id,
                    crate::components::Lever {
                        powered: descriptor.flag("powered"),
                        states,
                        attached,
                        power: rules.clone(),
                    },
                );
            }
            "minecraft:rail" => {
                let shape = descriptor.get("shape").and_then(crate::minecart::RailShape::from_name);
                let rail = Box::new(crate::components::PlainRail {
                    shape: shape.unwrap_or(crate::minecart::RailShape::NorthSouth),
                    power: rules.clone(),
                });
                register_rail(table, *id, descriptor, &rules, rail, 0);
            }
            "minecraft:detector_rail" => {
                let Some(states) = powered_pair(registry, descriptor) else {
                    continue;
                };
                let rail = Box::new(crate::components::DetectorRail {
                    powered: descriptor.flag("powered"),
                    states,
                    power: rules.clone(),
                });
                register_rail(table, *id, descriptor, &rules, rail, FLAG_HAS_ENTITY_INSIDE);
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
                let rail = Box::new(crate::minecart::PoweredRail {
                    block: if descriptor.name == "minecraft:activator_rail" {
                        "minecraft:activator_rail"
                    } else {
                        "minecraft:powered_rail"
                    },
                    shape,
                    powered: descriptor.flag("powered"),
                    states,
                    power: rules.clone(),
                });
                let flags = FLAG_HAS_ON_STATE_CHANGED | FLAG_NON_TOPO_BOUNDARY;
                register_rail(table, *id, descriptor, &rules, rail, flags);
            }
            "minecraft:water" => {
                let level = descriptor
                    .get("level")
                    .and_then(|l| l.parse().ok())
                    .unwrap_or(0);
                // Source water (`level=0`) listens to shape updates from below so
                // `LiquidBlock.updateShape` schedules the 20-tick bubble column check
                // when soul_sand / magma_block is placed or pushed underneath it.
                let flags = if level == 0 {
                    FLAG_HAS_ON_STATE_CHANGED | FLAG_PLAIN_WATER
                } else {
                    FLAG_NO_SHAPE_UPDATE | FLAG_HAS_ON_STATE_CHANGED | FLAG_PLAIN_WATER
                };
                table.register_vanilla(
                    *id,
                    Box::new(crate::fluid::Water {
                        kind: crate::fluid::WaterKind::from_level(level),
                        rules: rules.clone(),
                    }),
                    flags,
                );
            }
            "minecraft:lava" => {
                let level = descriptor
                    .get("level")
                    .and_then(|l| l.parse().ok())
                    .unwrap_or(0);
                table.register_vanilla(
                    *id,
                    Box::new(crate::fluid::Lava {
                        kind: crate::fluid::WaterKind::from_level(level),
                        rules: rules.clone(),
                    }),
                    FLAG_NO_SHAPE_UPDATE | FLAG_HAS_ON_STATE_CHANGED,
                );
            }
            // Bubble columns (`BubbleColumnBlock`): vertical column-integrity
            // ticks (5-tick check, flag-2 column update triggering side observers)
            // plus water source fluid spreading. Does not override neighborChanged.
            "minecraft:bubble_column" => {
                let drag = descriptor.get("drag") == Some("true");
                table.register_vanilla(
                    *id,
                    Box::new(crate::fluid::BubbleColumn {
                        drag,
                        rules: rules.clone(),
                    }),
                    FLAG_NO_NEIGHBOR,
                );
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
            _ if descriptor.cauldron() => {
                table.register_inert(*id, Inert::new("cauldron"));
            }
            // A campfire lights, smokes and cooks; none of that is redstone,
            // and nothing in a door can extinguish it.
            "minecraft:campfire" | "minecraft:soul_campfire" => {
                table.register_inert(*id, Inert::new("campfire"));
            }
            // A lectern pulses only when a player turns a page. When unpowered it
            // stays fixed (comparator readings of its current page survive via
            // ComparatorBlockEntity OutputSignal).
            "minecraft:lectern" if !descriptor.flag("powered") => {
                table.register_inert(*id, Inert::new("lectern"));
            }
            // MC 1.21.9+ / 26.x decorative wood shelves store hotbar items on
            // player right-click and never schedule redstone ticks on their own.
            name if name.ends_with("_shelf") => {
                table.register_inert(*id, Inert::new("shelf"));
            }
            // `minecraft:lightning_rod` and oxidized/waxed copper lightning rods.
            name if is_lightning_rod(name) => {
                let Some(states) = powered_pair(registry, descriptor) else {
                    continue;
                };
                let facing = descriptor.facing().unwrap_or(Dir::Up);
                let powered = descriptor.flag("powered");
                let waterlogged = descriptor.flag("waterlogged");
                let mut flags = FLAG_NO_NEIGHBOR;
                if !waterlogged {
                    flags |= FLAG_NO_SHAPE_UPDATE;
                }
                if powered {
                    flags |= FLAG_HAS_ON_REMOVED;
                }
                table.register_vanilla(
                    *id,
                    Box::new(crate::components::LightningRod {
                        powered,
                        facing,
                        waterlogged,
                        states,
                        rules: rules.clone(),
                    }),
                    flags,
                );
            }
            // Fully oxidized copper cannot weather further and has no redstone behaviour.
            "minecraft:oxidized_copper" => {
                table.register_inert(*id, Inert::new("oxidized_copper"));
            }
            // Chain/repeating command blocks without scripted programs act as solid blocks.
            "minecraft:chain_command_block" | "minecraft:repeating_command_block" => {
                table.register_inert(*id, Inert::new("command_block"));
            }
            name if is_sensor(name) => {
                use crate::sculk::{Phase, Sensor};
                let state = |phase: &str, power: usize| {
                    registry.get(&descriptor.with_values([
                        ("sculk_sensor_phase", phase),
                        ("power", &power.to_string()),
                    ]))
                };
                let (Some(inactive), Some(cooldown)) = (state("inactive", 0), state("cooldown", 0))
                else {
                    continue;
                };
                let active: Vec<StateId> = (0..16).filter_map(|p| state("active", p)).collect();
                let Ok(active) = active.try_into() else {
                    continue;
                };
                table.register_vanilla(
                    *id,
                    Box::new(Sensor {
                        phase: match descriptor.get("sculk_sensor_phase") {
                            Some("active") => Phase::Active,
                            Some("cooldown") => Phase::Cooldown,
                            _ => Phase::Inactive,
                        },
                        calibrated: descriptor
                            .facing()
                            .filter(|_| name == "minecraft:calibrated_sculk_sensor"),
                        inactive,
                        cooldown,
                        active,
                        rules: rules.clone(),
                    }),
                    FLAG_NO_NEIGHBOR | FLAG_NO_SHAPE_UPDATE | FLAG_HAS_ON_REMOVED,
                );
            }
            "minecraft:tripwire_hook" => {
                table.register_vanilla(
                    *id,
                    Box::new(crate::tripwire::Hook { state: descriptor.to_owned() }),
                    FLAG_NO_NEIGHBOR | FLAG_NO_SHAPE_UPDATE | FLAG_HAS_ON_REMOVED,
                );
            }
            // Tripwire is pressed by entities intersecting it.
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
                        joined: crate::wall::SIDES.map(|dir| descriptor.flag(dir.name())),
                        toggled: crate::wall::SIDES.map(|dir| {
                            let joined = if descriptor.flag(dir.name()) { "false" } else { "true" };
                            registry.get(&descriptor.with(dir.name(), joined))
                        }),
                    }),
                    FLAG_NO_NEIGHBOR | FLAG_HAS_ENTITY_INSIDE | FLAG_HAS_ON_REMOVED,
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
                    FLAG_NO_NEIGHBOR
                        | FLAG_NO_SHAPE_UPDATE
                        | FLAG_HAS_ENTITY_INSIDE
                        | FLAG_HAS_ON_REMOVED,
                );
            }
            _ if descriptor.kind() == "minecraft:concrete_powder"
                || matches!(
                    name,
                    "minecraft:sand"
                        | "minecraft:red_sand"
                        | "minecraft:gravel"
                        | "minecraft:anvil"
                        | "minecraft:chipped_anvil"
                        | "minecraft:damaged_anvil"
                ) =>
            {
                let sets_as = name.strip_suffix("_powder").and_then(|solid| registry.get(solid));
                table.register_vanilla(
                    *id,
                    Box::new(crate::sim::falling::Loose {
                        sets_as,
                        rules: rules.clone(),
                    }),
                    FLAG_NO_NEIGHBOR | FLAG_HAS_ON_STATE_CHANGED | FLAG_SHAPE_WATCHES_WIRE_POWER,
                );
            }
            n if n == "minecraft:candle" || n.ends_with("_candle") => {
                if descriptor.flag("waterlogged") {
                    table.register_vanilla(
                        *id,
                        Box::new(crate::fluid::WaterloggedInert {
                            rules: rules.clone(),
                        }),
                        FLAG_NO_NEIGHBOR,
                    );
                } else {
                    let extinguish = descriptor
                        .flag("lit")
                        .then(|| registry.get(&descriptor.with("lit", "false")))
                        .flatten();
                    table.register_vanilla(
                        *id,
                        Box::new(crate::components::Candle { extinguish }),
                        FLAG_NO_NEIGHBOR | FLAG_NO_SHAPE_UPDATE,
                    );
                }
            }
            _ if is_material(descriptor) && descriptor.flag("waterlogged") => {
                table.register_vanilla(
                    *id,
                    Box::new(crate::fluid::WaterloggedInert {
                        rules: rules.clone(),
                    }),
                    FLAG_NO_NEIGHBOR,
                );
            }
            _ if is_material(descriptor) => {
                table.register_inert(*id, Inert::new("material"));
            }
            // Anything else stays unregistered, and will be named in the report.
            _ => {}
        }
    }

    // Build the combined power-emitter + 4×4×4 subchunk listener table AFTER
    // all behaviours are registered so `table.flags` is complete.
    let pinfo = rules.power_info_slice();
    const POWER_RELEVANT_INFO: u32 = super::INFO_POWERED
        | super::INFO_LIT_WIRE
        | super::INFO_CONDUCTOR
        | super::INFO_WIRE
        | super::INFO_STURDY_UP
        | super::INFO_SIGNAL_SOURCE
        | super::INFO_DIODE
        | super::INFO_COMPARATOR
        | super::INFO_REDSTONE_BLOCK;
    let emit_mask: Vec<u32> = pinfo
        .iter()
        .enumerate()
        .map(|(raw, &v)| {
            let mut m = 0u32;
            if (v & super::INFO_POWERED) != 0 {
                m |= 0x0001;
            }
            if (v & super::INFO_LIT_WIRE) != 0 {
                m |= 0x0100;
            }
            let sid = StateId(raw as u16);
            let affects = (v & POWER_RELEVANT_INFO) != 0
                || [Dir::North, Dir::South, Dir::East, Dir::West]
                    .into_iter()
                    .any(|d| rules.wire_connects(sid, d));
            if affects {
                m |= crate::world::POWER_AFFECTS_BIT;
            }
            m
        })
        .collect();
    table.set_power_emit_mask(pinfo.as_ptr() as usize, emit_mask);
    table.set_analog_output(rules.analog_kind.iter().map(|&kind| kind != 0).collect());

    (*rules).clone()
}

/// Register a rail, which in water also keeps the water flowing.
fn register_rail(
    table: &mut BehaviourTable,
    id: StateId,
    descriptor: &DescriptorRef<'_>,
    rules: &Arc<VanillaRules>,
    rail: Box<dyn crate::behaviour::BlockBehaviour>,
    flags: u16,
) {
    if descriptor.flag("waterlogged") {
        let rules = rules.clone();
        table.register_vanilla(id, Box::new(crate::components::WetRail { rail, rules }), flags);
    } else {
        table.register_vanilla(id, rail, flags | FLAG_NO_SHAPE_UPDATE);
    }
}

/// The `power` property of an analog emitter.
fn is_sensor(name: &str) -> bool {
    matches!(name, "minecraft:sculk_sensor" | "minecraft:calibrated_sculk_sensor")
}

fn analog_power(descriptor: &DescriptorRef<'_>) -> Option<u8> {
    if descriptor.kind() != "minecraft:weighted_pressure_plate"
        && descriptor.name != "minecraft:target"
        && !is_sensor(descriptor.name)
    {
        return None;
    }
    descriptor.get("power").and_then(|p| p.parse().ok())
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

/// Exact Vanilla `ButtonBlock.getShape` local AABB for arrow hit-testing.
fn button_shape(descriptor: &DescriptorRef<'_>, powered: bool) -> ([f64; 3], [f64; 3]) {
    let h = if powered { 1.0 / 16.0 } else { 2.0 / 16.0 };
    match (descriptor.get("face"), descriptor.get("facing")) {
        (Some("floor"), Some("east" | "west")) => (
            [6.0 / 16.0, 0.0, 5.0 / 16.0],
            [10.0 / 16.0, h, 11.0 / 16.0],
        ),
        (Some("floor"), _) => (
            [5.0 / 16.0, 0.0, 6.0 / 16.0],
            [11.0 / 16.0, h, 10.0 / 16.0],
        ),
        (Some("ceiling"), Some("east" | "west")) => (
            [6.0 / 16.0, 1.0 - h, 5.0 / 16.0],
            [10.0 / 16.0, 1.0, 11.0 / 16.0],
        ),
        (Some("ceiling"), _) => (
            [5.0 / 16.0, 1.0 - h, 6.0 / 16.0],
            [11.0 / 16.0, 1.0, 10.0 / 16.0],
        ),
        (_, Some("east")) => (
            [0.0, 6.0 / 16.0, 5.0 / 16.0],
            [h, 10.0 / 16.0, 11.0 / 16.0],
        ),
        (_, Some("west")) => (
            [1.0 - h, 6.0 / 16.0, 5.0 / 16.0],
            [1.0, 10.0 / 16.0, 11.0 / 16.0],
        ),
        (_, Some("south")) => (
            [5.0 / 16.0, 6.0 / 16.0, 0.0],
            [11.0 / 16.0, 10.0 / 16.0, h],
        ),
        _ => (
            [5.0 / 16.0, 6.0 / 16.0, 1.0 - h],
            [11.0 / 16.0, 10.0 / 16.0, 1.0],
        ),
    }
}

/// The unpowered/powered pair for a descriptor, if both states are interned.
fn powered_pair(registry: &StateRegistry, descriptor: &DescriptorRef<'_>) -> Option<StatePair> {
    Some(StatePair {
        off: registry.get(&descriptor.with("powered", "false"))?,
        on: registry.get(&descriptor.with("powered", "true"))?,
    })
}

/// Plain `minecraft:lightning_rod` and oxidized/waxed `*_lightning_rod` variants.
fn is_lightning_rod(name: &str) -> bool {
    name == "minecraft:lightning_rod" || name.ends_with("_lightning_rod")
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

/// `BlockSetType.canOpenByHand`: everything but iron. Gates have no such test,
/// and there is no iron one.
fn opens_by_hand(descriptor: &DescriptorRef<'_>) -> bool {
    !matches!(descriptor.name, "minecraft:iron_door" | "minecraft:iron_trapdoor")
}

fn flipped(descriptor: &DescriptorRef<'_>, key: &str) -> &'static str {
    if descriptor.flag(key) { "false" } else { "true" }
}

fn opened_by_hand(registry: &StateRegistry, descriptor: &DescriptorRef<'_>) -> Option<StateId> {
    opens_by_hand(descriptor)
        .then(|| registry.get(&descriptor.with("open", flipped(descriptor, "open"))))
        .flatten()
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

pub(super) fn face_name(dir: Dir) -> &'static str {
    match dir {
        Dir::Down => "down",
        Dir::Up => "up",
        Dir::North => "north",
        Dir::South => "south",
        Dir::West => "west",
        Dir::East => "east",
    }
}
