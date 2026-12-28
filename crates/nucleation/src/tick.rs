//! Load a schematic into the headless tick engine with the same semantics as
//! the language bindings. Requires only the `mc-tick` feature.

use crate::{formats::gametest::to_gametest_snbt, UniversalSchematic};
pub use mc_tick::{Bounds, Pos, Simulation, StopReason};
pub use mc_tick::{sim::{TransitionRunner, TransitionStats}, LiveWireStats};

mod measurement;
pub use measurement::{measure_aperture, ApertureMeasurement, ApertureWatch};

/// How the simulation is initialized before tick zero.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum TickSettleMode {
    /// Run placement callbacks and ordered neighbor updates.
    Placement,
    /// Run placement callbacks only.
    Quiet,
    /// Preserve the saved state without placement callbacks or settling.
    InWorld,
}

/// A failed load never yields a partial simulation.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum LoadError {
    /// The schematic exceeds the cell limit.
    #[error("{0}")]
    Volume(String),
    /// The structure could not be converted or contains unsupported behavior.
    #[error("{0}")]
    Simulation(String),
}

/// Load blocks, inventories and entities using the source save's data version.
///
/// The schematic's bounding-box minimum becomes local (0, 0, 0). Pass the
/// **world** position of that corner as `origin` for redstone update ordering
/// and entity physics. For a rebased crop this is the original crop minimum.
/// Supply block descriptors the caller plans to place in `extra_states`.
/// Change recording starts after initialization. Call
/// [`Simulation::discard_recording`] for runs that do not consume the log.
///
/// # Errors
///
/// Returns the same refusal detail as `TickSimulation.from_schematic`,
/// including unsupported entities and the pre-conversion volume limit.
pub fn from_schematic(
    schematic: &UniversalSchematic,
    settle: TickSettleMode,
    origin: Pos,
    extra_states: &[&str],
) -> Result<Simulation, LoadError> {
    check_volume(dimensions(schematic)).map_err(LoadError::Volume)?;
    load_checked(schematic, settle, origin, extra_states)
}

/// Load a schematic after trimming any empty air border around its occupied
/// blocks, block entities, and entities. Returns `(sim, offset)` where `offset`
/// is the world coordinate corresponding to local `(0, 0, 0)` in `sim`.
///
/// Useful for WorldEdit exports with padded chunk headers (e.g. `256×256×256`
/// boxes whose actual redstone machinery occupies far fewer cells).
pub fn from_schematic_cropped(
    schematic: &UniversalSchematic,
    settle: TickSettleMode,
    extra_states: &[&str],
) -> Result<(Simulation, Pos), LoadError> {
    let bb = schematic.get_bounding_box();
    let cur_vol = dimensions(schematic);
    if check_volume(cur_vol).is_ok() {
        let origin = Pos::new(bb.min.0, bb.min.1, bb.min.2);
        let sim = load_checked(schematic, settle, origin, extra_states)?;
        return Ok((sim, origin));
    }

    // Compute tight bounding box across non-air blocks, block entities, and entities.
    let mut min = (i32::MAX, i32::MAX, i32::MAX);
    let mut max = (i32::MIN, i32::MIN, i32::MIN);
    for (p, st) in schematic.iter_blocks() {
        if st.name != "minecraft:air" {
            min.0 = min.0.min(p.x);
            min.1 = min.1.min(p.y);
            min.2 = min.2.min(p.z);
            max.0 = max.0.max(p.x);
            max.1 = max.1.max(p.y);
            max.2 = max.2.max(p.z);
        }
    }
    for be in schematic.get_block_entities_as_list() {
        min.0 = min.0.min(be.position.0);
        min.1 = min.1.min(be.position.1);
        min.2 = min.2.min(be.position.2);
        max.0 = max.0.max(be.position.0);
        max.1 = max.1.max(be.position.1);
        max.2 = max.2.max(be.position.2);
    }
    if min.0 > max.0 {
        return Err(LoadError::Volume("schematic contains no non-air blocks".into()));
    }
    let tight_size = (
        max.0.saturating_sub(min.0).saturating_add(1),
        max.1.saturating_sub(min.1).saturating_add(1),
        max.2.saturating_sub(min.2).saturating_add(1),
    );
    check_volume(tight_size).map_err(LoadError::Volume)?;

    let mut cropped = UniversalSchematic::new(
        schematic
            .metadata
            .name
            .clone()
            .unwrap_or_else(|| "cropped".to_string()),
    );
    cropped.metadata = schematic.metadata.clone();
    for (p, st) in schematic.iter_blocks() {
        if st.name != "minecraft:air" {
            cropped.set_block(p.x - min.0, p.y - min.1, p.z - min.2, st);
        }
    }
    for be in schematic.get_block_entities_as_list() {
        let np = (
            be.position.0 - min.0,
            be.position.1 - min.1,
            be.position.2 - min.2,
        );
        let mut be2 = be.clone();
        be2.position = np;
        cropped.set_block_entity(crate::block_position::BlockPosition::new(np.0, np.1, np.2), be2);
    }
    for ent in schematic.get_entities_as_list() {
        let mut e2 = ent.clone();
        e2.position = (
            ent.position.0 - min.0 as f64,
            ent.position.1 - min.1 as f64,
            ent.position.2 - min.2 as f64,
        );
        cropped.add_entity(e2);
    }
    let origin = Pos::new(min.0, min.1, min.2);
    let sim = load_checked(&cropped, settle, origin, extra_states)?;
    Ok((sim, origin))
}

/// Load a generated circuit with an explicit native memory budget.
///
/// The limit counts cells in the bounding box, including air. The engine
/// also needs a four-block margin on all sides. This entry point refuses
/// padded worlds larger than the engine's default growth ceiling even
/// when the caller supplies a larger budget. Size the budget for available
/// memory, including the intermediate structure and simulation state.
///
/// All other semantics match [`from_schematic`]. The default loader and
/// language bindings retain their existing limit.
///
/// # Errors
///
/// Returns [`LoadError::Volume`] before conversion if either limit is
/// exceeded. Conversion and behavior errors match [`from_schematic`].
#[cfg(not(target_arch = "wasm32"))]
pub fn from_schematic_with_volume_limit(
    schematic: &UniversalSchematic,
    settle: TickSettleMode,
    origin: Pos,
    extra_states: &[&str],
    max_cells: usize,
) -> Result<Simulation, LoadError> {
    let size = dimensions(schematic);
    check_limit(size, max_cells).map_err(LoadError::Volume)?;
    let padded = [size.0, size.1, size.2]
        .map(|n| i128::from(n) + 2 * i128::from(MARGIN))
        .into_iter()
        .product::<i128>();
    let ceiling = mc_tick::world::DEFAULT_GROWTH_LIMIT;
    if padded > i128::from(ceiling) {
        return Err(LoadError::Volume(format!(
            "padded world requires {padded} cells, over the {ceiling}-cell native limit"
        )));
    }
    load_checked(schematic, settle, origin, extra_states)
}

/// Load a schematic into `mc-tick`, overriding the simulation's target
/// Minecraft data version when `data_version` is `Some(v)` (else using the
/// schematic's stated `source_data_version`, defaulting to the latest canonical
/// version [`crate::dataconverter::CANONICAL_DATA_VERSION`]).
pub fn from_schematic_for_version(
    schematic: &UniversalSchematic,
    settle: TickSettleMode,
    origin: Pos,
    extra_states: &[&str],
    data_version: Option<i32>,
) -> Result<Simulation, LoadError> {
    check_limit(dimensions(schematic), MAX_VOLUME).map_err(LoadError::Volume)?;
    load_checked_for_version(schematic, settle, origin, extra_states, data_version)
}

fn dimensions(schematic: &UniversalSchematic) -> (i32, i32, i32) {
    let bb = schematic.get_bounding_box();
    let span = |min: i32, max: i32| max.saturating_sub(min).saturating_add(1);
    (
        span(bb.min.0, bb.max.0),
        span(bb.min.1, bb.max.1),
        span(bb.min.2, bb.max.2),
    )
}

fn load_checked(
    schematic: &UniversalSchematic,
    settle: TickSettleMode,
    origin: Pos,
    extra_states: &[&str],
) -> Result<Simulation, LoadError> {
    load_checked_for_version(schematic, settle, origin, extra_states, None)
}

fn load_checked_for_version(
    schematic: &UniversalSchematic,
    settle: TickSettleMode,
    origin: Pos,
    extra_states: &[&str],
    data_version_override: Option<i32>,
) -> Result<Simulation, LoadError> {
    let structure = if let Some(direct) = build_structure_direct(schematic) {
        direct
    } else {
        mc_tick::Structure::parse(&to_gametest_snbt(schematic))
            .map_err(|e| LoadError::Simulation(structure_parse_detail(&e, true)))?
    };
    let effective_dv = data_version_override.or(schematic.metadata.source_data_version);
    wire_simulation(&structure, origin, settle, extra_states, effective_dv)
        .map_err(LoadError::Simulation)
}

/// Fast in-memory `UniversalSchematic -> mc_tick::Structure` path for modern
/// block-only schematics (no entities, block entities, or experimental feature
/// flags). Skips SNBT text serialization and re-parsing while producing the
/// exact same normalized coordinates, palette descriptors, and bounds.
fn build_structure_direct(schematic: &UniversalSchematic) -> Option<mc_tick::Structure> {
    const FLATTENING_DATA_VERSION: i32 = 1519;
    let source_dv = schematic
        .metadata
        .source_data_version
        .or(schematic.metadata.mc_version);
    if source_dv.is_some_and(|dv| dv < FLATTENING_DATA_VERSION) {
        return None;
    }
    if !schematic.get_entities_as_list().is_empty()
        || !schematic.get_block_entities_as_list().is_empty()
        || !schematic.metadata.source_enabled_features.is_empty()
    {
        return None;
    }

    let bb = schematic.get_bounding_box();
    let (mx, my, mz) = bb.min;
    let size = (bb.max.0 - mx + 1, bb.max.1 - my + 1, bb.max.2 - mz + 1);
    let data_version = Some(source_dv.unwrap_or(crate::dataconverter::CANONICAL_DATA_VERSION));

    let mut palette: Vec<String> = Vec::new();
    let mut palette_index: std::collections::HashMap<String, usize> =
        std::collections::HashMap::new();
    let mut blocks: Vec<(Pos, usize)> = Vec::new();
    let mut props: Vec<(&str, &str)> = Vec::new();
    let mut desc_buf = String::new();

    for (pos, state) in schematic.iter_blocks() {
        if state.name == "minecraft:air" {
            continue;
        }
        desc_buf.clear();
        desc_buf.push_str(&state.name);
        if !state.properties.is_empty() {
            props.clear();
            props.extend(
                state
                    .properties
                    .iter()
                    .map(|(k, v)| (k.as_str(), v.as_str())),
            );
            props.sort_unstable();
            desc_buf.push('[');
            for (i, (k, v)) in props.iter().enumerate() {
                if i > 0 {
                    desc_buf.push(',');
                }
                desc_buf.push_str(k);
                desc_buf.push('=');
                desc_buf.push_str(v);
            }
            desc_buf.push(']');
        }
        let idx = if let Some(&existing) = palette_index.get(&desc_buf) {
            existing
        } else {
            let owned = desc_buf.clone();
            let id = palette.len();
            palette.push(owned.clone());
            palette_index.insert(owned, id);
            id
        };
        blocks.push((Pos::new(pos.x - mx, pos.y - my, pos.z - mz), idx));
    }

    Some(mc_tick::Structure {
        size,
        data_version,
        experimental_minecarts: false,
        experimental_redstone: false,
        palette,
        blocks,
        inventories: Vec::new(),
        inventory_blocked_slots: Vec::new(),
        comparator_outputs: Vec::new(),
        creaking_hearts: Vec::new(),
        block_entities: Vec::new(),
        commands: Vec::new(),
        entities: Vec::new(),
        item_entities: Vec::new(),
    })
}

const MARGIN: i32 = 4;

/// Default limit on the number of cells in a build.
///
/// `IRIS_B.schem` is 499x379x442 — 83.5 million cells, a saved world rather
/// than a door. Loading one exhausts the wasm heap, and a Rust OOM in wasm is
/// an `unreachable` trap that poisons the whole instance: every later call on
/// it traps too, so one oversized upload takes down every door after it. Eight
/// million cells is roughly a 200-cube, far past any real door and well inside
/// what the heap survives.
pub(crate) const MAX_VOLUME: usize = 8_000_000;

/// Refuse a build too large to load before allocating for it.
pub(crate) fn check_volume(size: (i32, i32, i32)) -> Result<(), String> {
    check_limit(size, MAX_VOLUME)
}

fn check_limit(size: (i32, i32, i32), limit: usize) -> Result<(), String> {
    let volume = (size.0 as i128) * (size.1 as i128) * (size.2 as i128);
    if volume > limit as i128 {
        return Err(format!(
            "build is {} x {} x {} = {volume} cells, over the {limit}-cell limit — \
             this looks like a saved world rather than a contraption",
            size.0, size.1, size.2
        ));
    }
    Ok(())
}

/// The sentence shown to whoever is holding a structure that will not load.
///
/// Two very different failures reach the same `parse` call and they need
/// opposite answers. An unsupported entity means their *build* names something
/// the engine cannot model — nothing is wrong with the file, so it is reported
/// by name and without blame. Anything else means the text itself is bad;
/// when we generated that text (`converted`), that is our bug and saying so
/// keeps us from accusing a perfectly good upload.
pub(crate) fn structure_parse_detail(
    error: &mc_tick::structure::StructureError,
    converted: bool,
) -> String {
    if let mc_tick::structure::StructureError::UnsupportedEntity { entity_type, .. } = error {
        return format!(
            "this build contains a `{entity_type}` entity, which the engine cannot simulate \
             yet — loading it would mean dropping the entity, and a run without it would not \
             match the real build"
        );
    }
    if matches!(
        error,
        mc_tick::structure::StructureError::UnsupportedEntityState { .. }
            | mc_tick::structure::StructureError::UnsupportedFeatures(_)
    ) {
        return error.to_string();
    }
    if converted {
        format!(
            "converted structure did not parse: {error:?} — this is an engine fault, \
             not a problem with the uploaded file"
        )
    } else {
        format!("structure SNBT did not parse: {error:?}")
    }
}

pub(crate) fn wire_simulation(
    structure: &mc_tick::Structure,
    hash_origin: mc_tick::Pos,
    settle: impl Into<TickSettleMode>,
    extra_states: &[&str],
    source_data_version: Option<i32>,
) -> Result<mc_tick::Simulation, String> {
    let settle = settle.into();
    let mut sim = Simulation::new(structure.bounds(MARGIN));
    {
        let (registry, world) = sim.registry_and_world_mut();
        structure.place(world, registry, Pos::new(0, 0, 0));
    }
    // Which game's `Entity.load` these entities came through.
    //
    // The blocks in `structure` have been converted to the canonical data
    // version; the *entities* have not been reinterpreted, and whether a NaN
    // velocity survives being read is decided by the version of the save it
    // was read from. `Motion` handling changed at 1.21.11, and the record 3x3
    // door is 1.21.3 — under the new rules its nan carts do not exist. Only
    // the caller knows the source version, which is why it is a parameter and
    // not something the engine tries to infer. See [`mc_tick::MotionSemantics`].
    if let Some(version) = source_data_version.or(structure.data_version) {
        sim.set_data_version(version);
        sim.set_experimental_minecarts(structure.experimental_minecarts);
        sim.set_experimental_redstone(structure.experimental_redstone);
    }
    sim.set_physics_origin(hash_origin);
    // The universal actuator, plus anything the caller names.
    let mut wanted: Vec<String> = vec!["minecraft:redstone_block".to_string()];
    wanted.extend(extra_states.iter().map(|s| s.to_string()));
    // A dispenser can *place* a block it holds as an item — a shulker box, or a
    // bucket's contents. Behaviours bind only to interned states, and those
    // states are by definition absent from the build's own palette.
    for (_, stacks) in &structure.inventories {
        for stack in stacks {
            wanted.extend(mc_tick::vanilla::dispensable_states(&stack.id));
        }
    }
    for descriptor in &wanted {
        sim.registry_mut()
            .intern(descriptor)
            .map_err(|e| format!("interning {descriptor}: {e:?}"))?;
    }
    for pos in &structure.block_entities {
        sim.mark_block_entity(*pos);
    }
    for (pos, strength) in &structure.comparator_outputs {
        sim.set_comparator_output(*pos, *strength);
    }
    for (pos, stacks) in &structure.inventories {
        let entry = structure
            .blocks
            .iter()
            .find(|(p, _)| p == pos)
            .map(|(_, e)| *e)
            .ok_or_else(|| format!("inventory at {pos:?} with no block"))?;
        let name = structure.palette[entry]
            .split('[')
            .next()
            .unwrap_or_default()
            .to_string();
        let slots = mc_tick::vanilla::container_slots(&name)
            .ok_or_else(|| format!("{name} has an inventory but no slot count"))?;
        mc_tick::vanilla::validate_dispenser_contents_for_version(
            sim.world(),
            sim.registry(),
            *pos,
            stacks,
            source_data_version,
        )?;
        sim.set_inventory(
            *pos,
            mc_tick::Inventory {
                slots,
                stacks: stacks.clone(),
                blocked_slots: structure.blocked_slots_at(*pos),
            },
        );
    }
    mc_tick::intern_companions(sim.registry_mut());
    {
        let mut table = std::mem::take(sim.behaviours_mut());
        mc_tick::register_all_at(sim.registry_mut(), &mut table, hash_origin);
        *sim.behaviours_mut() = table;
    }
    if let Some(report) = sim.unknown_report() {
        return Err(format!("blocks without behaviour: {report}"));
    }
    {
        let (physics, fluids, lava, rails) = mc_tick::vanilla::environment_tables(sim.registry());
        let (solidity, frictions, heights, webs) = physics;
        sim.set_physics_tables(solidity, frictions, heights, webs);
        let (water_kinds, bubble_kinds) = fluids;
        sim.set_fluid_tables(water_kinds, bubble_kinds);
        sim.set_lava_table(lava);
        let (rail_kinds, rail_conductors) = rails;
        sim.set_rail_tables(rail_kinds, rail_conductors);
    }
    // Entities the parser can read but the engine cannot yet run.
    //
    // This is the entity half of the `unknown_report` gate above: a build is
    // refused whole rather than simulated with pieces missing. It lives here,
    // at construction, rather than in the parser, because "can this be read"
    // and "is there a behaviour for it" are different questions — the parser
    // answering both meant the behaviours agent could not even load a villager
    // to develop against.
    //
    // The match is deliberately exhaustive with no catch-all: a new
    // `SpawnedEntity` variant will fail to compile here until someone decides
    // whether it can be simulated. That is the whole point of the split — the
    // gate cannot silently fall out of date.
    let mut refused: Vec<String> = Vec::new();
    for spawned in &structure.entities {
        match spawned {
            mc_tick::structure::SpawnedEntity::Item(item) => {
                sim.spawn_authored_item(item);
            }
            mc_tick::structure::SpawnedEntity::Minecart(cart) => {
                let vehicle = sim.spawn_authored_minecart(cart, None);
                // Riders are seated immediately after their vehicle, so a
                // capture's ids line up and so the rider cannot outlive a
                // vehicle that failed to spawn.
                for rider in &cart.passengers {
                    if let Err(why) = sim.spawn_authored_rider(vehicle, rider) {
                        refused.push(why);
                    }
                }
            }
            // A furnace cart is dimensionally an ordinary cart, so an
            // *unfuelled* one needs nothing more than being a cart. A fuelled
            // one drives itself and is refused rather than run as a passenger.
            mc_tick::structure::SpawnedEntity::FurnaceMinecart(cart) => {
                if let Err(why) = sim.spawn_authored_furnace_minecart(cart, None) {
                    refused.push(why);
                }
            }
            // Fireballs and villagers exist in the record doors as scaffolding:
            // a hitbox a pressure plate can see and a piston can shove. That is
            // all that is implemented, and anything that would need more — a
            // fireball with velocity, a villager that should walk — refuses by
            // name rather than being quietly frozen.
            // A blaze reached here is one standing on its own, not riding — a
            // rider is spawned by its vehicle's arm above and never appears in
            // this list. Standing alone it is scaffolding like a villager, and a
            // blaze that should fly or fight refuses by name.
            mc_tick::structure::SpawnedEntity::Body(body) => match sim.spawn_authored_body(body) {
                Ok(vehicle) => {
                    for rider in &body.passengers {
                        if let Err(why) = sim.spawn_authored_rider(vehicle, rider) {
                            refused.push(why);
                        }
                    }
                }
                Err(why) => {
                    refused.push(why);
                }
            },
            mc_tick::structure::SpawnedEntity::Arrow(arrow) => {
                sim.spawn_authored_arrow(arrow);
            }
            mc_tick::structure::SpawnedEntity::WindCharge(wc) => {
                sim.spawn_authored_wind_charge(wc);
            }
        }
    }
    if !refused.is_empty() {
        return Err(format!(
            "{} entit{} in this build need behaviour that is not implemented, and the \
             build is refused rather than simulated with them standing still:\n  - {}",
            refused.len(),
            if refused.len() == 1 { "y" } else { "ies" },
            refused.join("\n  - ")
        ));
    }
    sim.bind_creaking_hearts(structure)?;
    for (pos, entry) in &structure.blocks {
        let state = sim.registry().get(&structure.palette[*entry]);
        let is_ticker = state
            .and_then(|s| sim.behaviours().get(s))
            .is_some_and(|b| b.ticks_as_block_entity());
        if is_ticker {
            sim.add_block_entity_ticker(*pos);
        }
    }
    if settle == TickSettleMode::InWorld {
        sim.order_loaded_tickers(structure, hash_origin);
    } else {
        let order = structure.placement_order(
            mc_tick::vanilla::is_collision_full_cube,
            mc_tick::vanilla::has_dynamic_shape,
        );
        sim.place_on_place(&order);
        if settle == TickSettleMode::Placement {
            sim.settle_with_order(&order);
        }
    }
    sim.record();
    Ok(sim)
}
