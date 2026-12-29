//! mc-tick: the vanilla-accurate, headless tick engine.
//!
//! New surface — no old `ffi/` counterpart. An opaque [`ffi::TickSimulation`]
//! wraps `mc_tick::Simulation` with the full wiring recipe the engine's own
//! conformance tests use (inventories, behaviours, physics/fluid/rail tables,
//! entities, block-entity tickers), so any schematic that loads runs exactly
//! as the Rust test harness would run it.
//!
//! Design notes:
//! - Everything is headless — no rendering feature involved. Hosts pull
//!   per-tick JSON logs out and compute stats/animations themselves.
//! - Behaviours bind to *interned* states at construction, so any state a
//!   later `place_block` will write (a redstone block, typically) must be
//!   named up front: the constructors take a semicolon-separated
//!   `extra_states` list. `minecraft:redstone_block` and every facing of any
//!   shulker box held as an item are always pre-interned.
//! - Structured data crosses as JSON strings (PORTING.md rule 9).

use crate::formats::gametest::to_gametest_snbt;
use crate::tick::{check_volume, structure_parse_detail, MAX_VOLUME};
pub(crate) use crate::tick::wire_simulation;

impl From<ffi::TickSettleMode> for crate::tick::TickSettleMode {
    fn from(mode: ffi::TickSettleMode) -> Self {
        match mode {
            ffi::TickSettleMode::Placement => Self::Placement,
            ffi::TickSettleMode::Quiet => Self::Quiet,
            ffi::TickSettleMode::InWorld => Self::InWorld,
        }
    }
}

/// `{simulate=true}`: simulate only the active component around this edit,
/// using nearby blocks as environmental context without allowing unrelated
/// parts of a large schematic to become part of the update.
pub(crate) fn simulate_placement_into(
    schematic: &mut crate::UniversalSchematic,
    x: i32,
    y: i32,
    z: i32,
    descriptor: &str,
) -> Result<usize, String> {
    simulate_placements_into(schematic, &[(x, y, z)], descriptor)
}

const LOCAL_COMPONENT_LINK: i32 = 2;
const LOCAL_EFFECT_MARGIN: i32 = 2;
const LOCAL_PISTON_EFFECT_MARGIN: i32 = 12;
const LOCAL_CONTEXT_MARGIN: i32 = 4;

fn block_is_air(block: Option<&crate::BlockState>) -> bool {
    block.is_none_or(|block| {
        crate::universal_schematic::is_air(block.get_name())
    })
}

fn active_near_placements(
    schematic: &crate::UniversalSchematic,
    positions: &[(i32, i32, i32)],
) -> bool {
    positions.iter().any(|&(x, y, z)| {
        for dx in -LOCAL_COMPONENT_LINK..=LOCAL_COMPONENT_LINK {
            for dy in -LOCAL_COMPONENT_LINK..=LOCAL_COMPONENT_LINK {
                for dz in -LOCAL_COMPONENT_LINK..=LOCAL_COMPONENT_LINK {
                    if dx.abs() + dy.abs() + dz.abs() > LOCAL_COMPONENT_LINK {
                        continue;
                    }
                    let Some(candidate) = x
                        .checked_add(dx)
                        .zip(y.checked_add(dy))
                        .zip(z.checked_add(dz))
                        .map(|((x, y), z)| (x, y, z))
                    else {
                        continue;
                    };
                    if schematic
                        .get_block(candidate.0, candidate.1, candidate.2)
                        .is_some_and(|block| {
                            mc_tick::vanilla::is_simulation_component(&block.to_string())
                        })
                    {
                        return true;
                    }
                }
            }
        }
        false
    })
}

/// Resolve a placement without constructing a tick engine when its complete
/// result is a pure function of local block states.
///
/// `Some` means the resolver proved the shortcut safe and applied it; `None`
/// means a component with observable events was present and the caller must
/// use the normal simulator. This is deliberately a generic dispatch point:
/// inert blocks use the identity resolver today and simple dust/source
/// networks use the static wire resolver below. More block families can add a
/// resolver without changing the public `simulate` API.
fn try_resolve_placements(
    schematic: &mut crate::UniversalSchematic,
    positions: &[(i32, i32, i32)],
    descriptor: &str,
    core: Option<&crate::BoundingBox>,
    requested_cells: usize,
) -> Result<Option<usize>, String> {
    let name = descriptor
        .split_once('[')
        .map_or(descriptor, |(name, _)| name);

    // A block the engine itself classifies as passive has no on-place or tick
    // behaviour. With no active neighbour in update range, simulation is
    // exactly the plain write regardless of how large or sparse the rest of
    // the schematic is.
    if !mc_tick::vanilla::is_simulation_component(descriptor)
        && !active_near_placements(schematic, positions)
    {
        for &(x, y, z) in positions {
            schematic.set_block_from_string(x, y, z, descriptor)?;
        }
        return Ok(Some(requested_cells));
    }

    if !matches!(name, "minecraft:redstone_wire" | "minecraft:redstone_block") {
        return Ok(None);
    }
    let Some(core) = core else {
        return Ok(None);
    };
    try_resolve_simple_wire_network(schematic, positions, descriptor, core, requested_cells)
}

fn try_resolve_simple_wire_network(
    schematic: &mut crate::UniversalSchematic,
    positions: &[(i32, i32, i32)],
    descriptor: &str,
    core: &crate::BoundingBox,
    requested_cells: usize,
) -> Result<Option<usize>, String> {
    use std::collections::{HashMap, HashSet, VecDeque};

    const WIRE: &str = "minecraft:redstone_wire";
    const SOURCE: &str = "minecraft:redstone_block";
    const HORIZONTAL: [(i32, i32, i32); 4] = [(0, 0, -1), (0, 0, 1), (-1, 0, 0), (1, 0, 0)];
    const ALL_FACES: [(i32, i32, i32); 6] = [
        (0, -1, 0),
        (0, 1, 0),
        (0, 0, -1),
        (0, 0, 1),
        (-1, 0, 0),
        (1, 0, 0),
    ];

    let placed_name = descriptor
        .split_once('[')
        .map_or(descriptor, |(name, _)| name);
    let mut wires = HashSet::new();
    let mut sources = HashSet::new();
    let mut wire_y = None;

    for x in core.min.0..=core.max.0 {
        for y in core.min.1..=core.max.1 {
            for z in core.min.2..=core.max.2 {
                let Some(block) = schematic.get_block(x, y, z) else {
                    continue;
                };
                let name = block.get_name();
                if mc_tick::vanilla::is_simulation_component(&block.to_string())
                    && !matches!(name, WIRE | SOURCE)
                {
                    return Ok(None);
                }
                if name == WIRE {
                    if wire_y.is_some_and(|level| level != y) {
                        return Ok(None); // stairs/vertical dust need vanilla shape updates
                    }
                    wire_y = Some(y);
                    wires.insert((x, y, z));
                } else if name == SOURCE {
                    sources.insert((x, y, z));
                }
            }
        }
    }

    for &position in positions {
        wires.remove(&position);
        sources.remove(&position);
        if placed_name == WIRE {
            if wire_y.is_some_and(|level| level != position.1) {
                return Ok(None);
            }
            wire_y = Some(position.1);
            wires.insert(position);
        } else {
            sources.insert(position);
        }
    }

    // Keep this resolver strictly planar. Covered dust, unsupported dust and
    // a wire climbing a neighbouring block all have observable shape rules;
    // those cases fall through to the event engine.
    for &(x, y, z) in &wires {
        if !block_is_air(schematic.get_block(x, y + 1, z)) {
            return Ok(None);
        }
        if block_is_air(schematic.get_block(x, y - 1, z)) && !sources.contains(&(x, y - 1, z)) {
            return Ok(None);
        }
        for &(dx, _, dz) in &HORIZONTAL {
            if wires.contains(&(x + dx, y + 1, z + dz)) || wires.contains(&(x + dx, y - 1, z + dz))
            {
                return Ok(None);
            }
        }
    }

    let mut power: HashMap<(i32, i32, i32), u8> = wires
        .iter()
        .copied()
        .map(|position| (position, 0))
        .collect();
    let mut queue = VecDeque::new();
    for &wire in &wires {
        if ALL_FACES
            .iter()
            .any(|&(dx, dy, dz)| sources.contains(&(wire.0 + dx, wire.1 + dy, wire.2 + dz)))
        {
            power.insert(wire, 15);
            queue.push_back(wire);
        }
    }
    while let Some(position) = queue.pop_front() {
        let next_power = power[&position].saturating_sub(1);
        if next_power == 0 {
            continue;
        }
        for &(dx, _, dz) in &HORIZONTAL {
            let next = (position.0 + dx, position.1, position.2 + dz);
            if wires.contains(&next) && power[&next] < next_power {
                power.insert(next, next_power);
                queue.push_back(next);
            }
        }
    }

    let mut written = 0;
    for &position in positions {
        if placed_name == SOURCE {
            let before = schematic
                .get_block(position.0, position.1, position.2)
                .map(ToString::to_string);
            if before.as_deref() != Some(descriptor) {
                schematic.set_block_from_string(position.0, position.1, position.2, descriptor)?;
                written += 1;
            }
        }
    }
    for &(x, y, z) in &wires {
        let mut sides = [false; 4]; // north, south, west, east
        for (index, &(dx, _, dz)) in HORIZONTAL.iter().enumerate() {
            sides[index] =
                wires.contains(&(x + dx, y, z + dz)) || sources.contains(&(x + dx, y, z + dz));
        }
        let no_north_south = !sides[0] && !sides[1];
        let no_west_east = !sides[2] && !sides[3];
        if !sides[2] && no_north_south {
            sides[2] = true;
        }
        if !sides[3] && no_north_south {
            sides[3] = true;
        }
        if !sides[0] && no_west_east {
            sides[0] = true;
        }
        if !sides[1] && no_west_east {
            sides[1] = true;
        }
        let side = |connected| if connected { "side" } else { "none" };
        let resolved = format!(
            "{WIRE}[east={},north={},power={},south={},west={}]",
            side(sides[3]),
            side(sides[0]),
            power[&(x, y, z)],
            side(sides[1]),
            side(sides[2])
        );
        let before = schematic.get_block(x, y, z).map(ToString::to_string);
        if before.as_deref() != Some(resolved.as_str()) {
            schematic.set_block_from_string(x, y, z, &resolved)?;
            written += 1;
        }
    }
    Ok(Some(written.max(requested_cells)))
}

fn checked_local_bounds(
    schematic: &crate::UniversalSchematic,
    positions: &[(i32, i32, i32)],
    descriptor: &str,
) -> Result<Option<(crate::BoundingBox, crate::BoundingBox)>, String> {
    use std::collections::{HashSet, VecDeque};

    if positions.is_empty() {
        return Ok(None);
    }

    let is_active = |position: (i32, i32, i32)| {
        schematic
            .get_block(position.0, position.1, position.2)
            .is_some_and(|block| mc_tick::vanilla::is_simulation_component(&block.to_string()))
    };
    let mut active = HashSet::new();
    let mut queue = VecDeque::new();

    // A placement into air is not itself available to the selector yet. Seed
    // from active neighbours within the maximum two-cell static interaction
    // link, and treat an active descriptor as a synthetic seed of its own.
    for &position in positions {
        if mc_tick::vanilla::is_simulation_component(descriptor) {
            active.insert(position);
            queue.push_back(position);
        }
        for dx in -LOCAL_COMPONENT_LINK..=LOCAL_COMPONENT_LINK {
            for dy in -LOCAL_COMPONENT_LINK..=LOCAL_COMPONENT_LINK {
                for dz in -LOCAL_COMPONENT_LINK..=LOCAL_COMPONENT_LINK {
                    if dx.abs() + dy.abs() + dz.abs() > LOCAL_COMPONENT_LINK {
                        continue;
                    }
                    let Some(candidate) = position
                        .0
                        .checked_add(dx)
                        .zip(position.1.checked_add(dy))
                        .zip(position.2.checked_add(dz))
                        .map(|((x, y), z)| (x, y, z))
                    else {
                        continue;
                    };
                    if is_active(candidate) && active.insert(candidate) {
                        queue.push_back(candidate);
                    }
                }
            }
        }
    }

    while let Some(position) = queue.pop_front() {
        for dx in -LOCAL_COMPONENT_LINK..=LOCAL_COMPONENT_LINK {
            for dy in -LOCAL_COMPONENT_LINK..=LOCAL_COMPONENT_LINK {
                for dz in -LOCAL_COMPONENT_LINK..=LOCAL_COMPONENT_LINK {
                    if dx.abs() + dy.abs() + dz.abs() > LOCAL_COMPONENT_LINK {
                        continue;
                    }
                    let Some(candidate) = position
                        .0
                        .checked_add(dx)
                        .zip(position.1.checked_add(dy))
                        .zip(position.2.checked_add(dz))
                        .map(|((x, y), z)| (x, y, z))
                    else {
                        continue;
                    };
                    if is_active(candidate) && active.insert(candidate) {
                        queue.push_back(candidate);
                    }
                }
            }
        }
    }

    let is_motion = |descriptor: &str| {
        matches!(
            mc_tick::machine_graph::classify(descriptor),
            mc_tick::machine_graph::PartKind::Piston { .. }
                | mc_tick::machine_graph::PartKind::Slime
                | mc_tick::machine_graph::PartKind::Honey
        ) || matches!(
            descriptor.split('[').next(),
            Some("minecraft:moving_piston" | "minecraft:piston_head")
        )
    };
    let motion_component = is_motion(descriptor)
        || active.iter().any(|&(x, y, z)| {
            schematic
                .get_block(x, y, z)
                .is_some_and(|block| is_motion(&block.to_string()))
        });
    let effect_margin = if motion_component {
        LOCAL_PISTON_EFFECT_MARGIN
    } else {
        LOCAL_EFFECT_MARGIN
    };

    let mut min = positions[0];
    let mut max = positions[0];
    for &(x, y, z) in positions.iter().chain(active.iter()) {
        min.0 = min.0.min(x);
        min.1 = min.1.min(y);
        min.2 = min.2.min(z);
        max.0 = max.0.max(x);
        max.1 = max.1.max(y);
        max.2 = max.2.max(z);
    }
    let expand = |value: i32, amount: i32, lower: bool| {
        if lower {
            value.saturating_sub(amount)
        } else {
            value.saturating_add(amount)
        }
    };
    let core = crate::BoundingBox::new(
        (
            expand(min.0, effect_margin, true),
            expand(min.1, effect_margin, true),
            expand(min.2, effect_margin, true),
        ),
        (
            expand(max.0, effect_margin, false),
            expand(max.1, effect_margin, false),
            expand(max.2, effect_margin, false),
        ),
    );
    let context = crate::BoundingBox::new(
        (
            expand(core.min.0, LOCAL_CONTEXT_MARGIN, true),
            expand(core.min.1, LOCAL_CONTEXT_MARGIN, true),
            expand(core.min.2, LOCAL_CONTEXT_MARGIN, true),
        ),
        (
            expand(core.max.0, LOCAL_CONTEXT_MARGIN, false),
            expand(core.max.1, LOCAL_CONTEXT_MARGIN, false),
            expand(core.max.2, LOCAL_CONTEXT_MARGIN, false),
        ),
    );
    let dimensions = (
        i64::from(context.max.0) - i64::from(context.min.0) + 1,
        i64::from(context.max.1) - i64::from(context.min.1) + 1,
        i64::from(context.max.2) - i64::from(context.min.2) + 1,
    );
    let volume = dimensions
        .0
        .checked_mul(dimensions.1)
        .and_then(|xy| xy.checked_mul(dimensions.2))
        .unwrap_or(i64::MAX);
    if volume > MAX_VOLUME as i64 {
        return Err(format!(
            "local simulated component is {} x {} x {} = {volume} cells, over the \
             {MAX_VOLUME}-cell limit; split the placement batch by component",
            dimensions.0, dimensions.1, dimensions.2
        ));
    }
    Ok(Some((core, context)))
}

/// Sequentially place blocks in a local simulated component. Runtime depends
/// on the selected component and its propagation, not on unrelated schematic
/// volume. A four-cell context halo is loaded but treated as read-only.
pub(crate) fn simulate_placements_into(
    schematic: &mut crate::UniversalSchematic,
    positions: &[(i32, i32, i32)],
    descriptor: &str,
) -> Result<usize, String> {
    if positions.is_empty() {
        return Ok(0);
    }
    let requested_cells = positions
        .iter()
        .copied()
        .collect::<std::collections::HashSet<_>>()
        .len();
    if schematic.total_blocks() == 0 {
        for &(x, y, z) in positions {
            schematic.set_block_from_string(x, y, z, descriptor)?;
        }
        return Ok(requested_cells);
    }

    // Identity resolvers do not need component bounds at all, which matters
    // for sparse batches whose positions are millions of cells apart.
    if let Some(written) =
        try_resolve_placements(schematic, positions, descriptor, None, requested_cells)?
    {
        return Ok(written);
    }

    let Some((core, context)) = checked_local_bounds(schematic, positions, descriptor)? else {
        return Ok(0);
    };
    if let Some(written) = try_resolve_placements(
        schematic,
        positions,
        descriptor,
        Some(&core),
        requested_cells,
    )? {
        return Ok(written);
    }
    let mut local = schematic.create_schematic_from_region(&context);
    local.metadata = schematic.metadata.clone();
    let local_positions: Vec<(i32, i32, i32)> = positions
        .iter()
        .map(|&(x, y, z)| {
            (
                x.saturating_sub(context.min.0),
                y.saturating_sub(context.min.1),
                z.saturating_sub(context.min.2),
            )
        })
        .collect();
    simulate_placements_into_world(&mut local, &local_positions, descriptor)?;

    let mut written = 0;
    for x in core.min.0..=core.max.0 {
        for y in core.min.1..=core.max.1 {
            for z in core.min.2..=core.max.2 {
                let local_pos = (
                    x.saturating_sub(context.min.0),
                    y.saturating_sub(context.min.1),
                    z.saturating_sub(context.min.2),
                );
                let after = local
                    .get_block(local_pos.0, local_pos.1, local_pos.2)
                    .map(ToString::to_string)
                    .unwrap_or_else(|| "minecraft:air".to_string());
                let before = schematic
                    .get_block(x, y, z)
                    .map(ToString::to_string)
                    .unwrap_or_else(|| "minecraft:air".to_string());
                if before != after {
                    schematic.set_block_from_string(x, y, z, &after)?;
                    written += 1;
                }
            }
        }
    }
    // An explicit hand placement is a touched cell even when its final state
    // equals the one already stored, matching the full-world API's contract.
    Ok(written.max(requested_cells))
}

/// Full-world opt-in: place a block into the entire schematic and let the
/// engine react — connectivity, power, scheduled ticks, all of it — then write
/// every resulting block change back into the schematic.
///
/// The semantics are "a hand placed this block in a loaded world": the rest
/// of the schematic is trusted exactly as saved (`InWorld`), the new block
/// arrives through the engine's `place_block` (vanilla's flag-3 write, so
/// `onPlace` runs and neighbours hear about it), and the world then runs to
/// quiescence. A wire comes out with its real connections and power; a
/// repeater locks or lights; a piston that ends up powered genuinely
/// extends, head and all — the write-back records whatever the world became.
///
/// A placement more than three blocks from everything else can interact with
/// nothing, so it short-circuits to a plain write — which also covers the
/// first block of an empty schematic.
///
/// Returns the number of blocks the write-back touched (at least one: the
/// placed block itself).
pub(crate) fn simulate_placement_into_world(
    schematic: &mut crate::UniversalSchematic,
    x: i32,
    y: i32,
    z: i32,
    descriptor: &str,
) -> Result<usize, String> {
    use mc_tick::Pos;

    // Far from everything (or into an empty schematic): nothing to react.
    let bb = schematic.get_bounding_box();
    let isolated = schematic.total_blocks() == 0 || {
        let (min, max) = (bb.min, bb.max);
        x < min.0 - 3
            || x > max.0 + 3
            || y < min.1 - 3
            || y > max.1 + 3
            || z < min.2 - 3
            || z > max.2 + 3
    };
    if isolated {
        schematic.set_block_from_string(x, y, z, descriptor)?;
        return Ok(1);
    }

    check_volume(bb.get_dimensions())?;

    // The world is the schematic *without* the new block; gametest SNBT
    // rebases everything to the bounding box's low corner, so the engine
    // works in shifted coordinates and the write-back shifts them home.
    let offset = (bb.min.0, bb.min.1, bb.min.2);
    let snbt = to_gametest_snbt(schematic);
    let structure = mc_tick::Structure::parse(&snbt)
        .map_err(|e| format!("simulate=true could not load this schematic: {e:?}"))?;
    let mut sim = wire_simulation(
        &structure,
        Pos::new(0, 0, 0),
        ffi::TickSettleMode::InWorld,
        &[descriptor],
        schematic.metadata.source_data_version,
    )
    .map_err(|e| format!("simulate=true could not simulate this schematic: {e}"))?;

    let state = sim
        .registry_mut()
        .intern(descriptor)
        .map_err(|e| format!("simulate=true: interning {descriptor}: {e:?}"))?;
    let pos = Pos::new(x - offset.0, y - offset.1, z - offset.2);
    let placed_bounds = structure.bounds(4);
    if pos.x < placed_bounds.min.x
        || pos.x > placed_bounds.max.x
        || pos.y < placed_bounds.min.y
        || pos.y > placed_bounds.max.y
        || pos.z < placed_bounds.min.z
        || pos.z > placed_bounds.max.z
    {
        // Inside the 3-block interaction range but outside the engine's
        // padded world — cannot happen while the margin is 4, but a changed
        // margin must fail loudly here rather than panic in the engine.
        return Err("simulate=true: position outside the simulated bounds".to_string());
    }
    sim.record();
    // A *genuine* hand placement: the state derives its shape from the
    // neighbourhood first (a wire arrives connected), then `onPlace` runs
    // (the wire powers, a repeater locks), then the neighbours are told.
    sim.place_block_by_hand(pos, state);
    sim.run_until_quiescent(255);

    // The placed cell first, then every recorded change on top — including
    // the placed cell's own evolved state, and anything the placement set
    // off elsewhere.
    schematic.set_block_from_string(x, y, z, descriptor)?;
    let mut finals: std::collections::HashMap<Pos, mc_tick::StateId> =
        std::collections::HashMap::new();
    for change in sim.recorded() {
        finals.insert(change.pos, change.to);
    }
    let mut written = 1;
    for (cell, state) in finals {
        let descriptor = sim
            .registry()
            .descriptor(state)
            .ok_or_else(|| "simulate=true: a written state with no descriptor".to_string())?;
        schematic.set_block_from_string(
            cell.x + offset.0,
            cell.y + offset.1,
            cell.z + offset.2,
            descriptor,
        )?;
        written += 1;
    }
    Ok(written)
}

/// Sequentially hand-place one descriptor at many positions in a single live
/// simulated world, settling after every placement and baking the final block
/// states back once.
///
/// This is the amortized counterpart to repeated `{simulate=true}` calls.
/// Repeated calls rebuild the structure, registry, behaviour tables, physics
/// tables, and world every time; this pays that O(world volume) setup once.
/// The update work itself cannot be constant-time because a placement may
/// propagate through an arbitrarily large redstone network or move structures.
pub(crate) fn simulate_placements_into_world(
    schematic: &mut crate::UniversalSchematic,
    positions: &[(i32, i32, i32)],
    descriptor: &str,
) -> Result<usize, String> {
    use mc_tick::Pos;
    use std::collections::HashMap;

    if positions.is_empty() {
        return Ok(0);
    }
    if positions.len() == 1 {
        let (x, y, z) = positions[0];
        return simulate_placement_into_world(schematic, x, y, z, descriptor);
    }

    let bb = schematic.get_bounding_box();
    let mut min = bb.min;
    let mut max = bb.max;
    for &(x, y, z) in positions {
        min.0 = min.0.min(x);
        min.1 = min.1.min(y);
        min.2 = min.2.min(z);
        max.0 = max.0.max(x);
        max.1 = max.1.max(y);
        max.2 = max.2.max(z);
    }
    let dimensions = (
        i64::from(max.0) - i64::from(min.0) + 1,
        i64::from(max.1) - i64::from(min.1) + 1,
        i64::from(max.2) - i64::from(min.2) + 1,
    );
    let volume = dimensions
        .0
        .checked_mul(dimensions.1)
        .and_then(|xy| xy.checked_mul(dimensions.2))
        .unwrap_or(i64::MAX);
    if volume > MAX_VOLUME as i64 {
        return Err(format!(
            "simulated placement span is {} x {} x {} = {volume} cells, over the \
             {MAX_VOLUME}-cell limit",
            dimensions.0, dimensions.1, dimensions.2
        ));
    }

    // The structure renderer rebases the schematic's current minimum to zero.
    // Keep that stable while the live world grows around sequential placements.
    let offset = bb.min;
    let snbt = to_gametest_snbt(schematic);
    let structure = mc_tick::Structure::parse(&snbt)
        .map_err(|e| format!("simulated batch could not load this schematic: {e:?}"))?;
    let mut sim = wire_simulation(
        &structure,
        Pos::new(0, 0, 0),
        ffi::TickSettleMode::InWorld,
        &[descriptor],
        schematic.metadata.source_data_version,
    )
    .map_err(|e| format!("simulated batch could not simulate this schematic: {e}"))?;
    let state = sim
        .registry()
        .get(descriptor)
        .ok_or_else(|| format!("simulated batch did not intern `{descriptor}`"))?;

    // wire_simulation records construction/settle changes for other callers.
    // This operation wants only changes caused by the requested placements.
    sim.clear_recorded();
    let mut placed = Vec::with_capacity(positions.len());
    for &(x, y, z) in positions {
        let pos = Pos::new(
            x.checked_sub(offset.0)
                .ok_or("simulated x coordinate overflow")?,
            y.checked_sub(offset.1)
                .ok_or("simulated y coordinate overflow")?,
            z.checked_sub(offset.2)
                .ok_or("simulated z coordinate overflow")?,
        );
        sim.place_block_by_hand(pos, state);
        sim.run_until_quiescent(255);
        placed.push(pos);
    }

    // Last write wins at each changed cell. Explicitly include each requested
    // cell as well: a placement whose final state equals its prior state may
    // legitimately produce no change record, but it was still requested.
    let mut finals: HashMap<Pos, mc_tick::StateId> = HashMap::new();
    for change in sim.recorded() {
        finals.insert(change.pos, change.to);
    }
    for pos in placed {
        finals.insert(pos, sim.world().get(pos));
    }

    let written = finals.len();
    for (cell, state) in finals {
        let block = sim
            .registry()
            .descriptor(state)
            .ok_or_else(|| "simulated batch produced a state with no descriptor".to_string())?;
        let x = cell
            .x
            .checked_add(offset.0)
            .ok_or("simulated write-back x overflow")?;
        let y = cell
            .y
            .checked_add(offset.1)
            .ok_or("simulated write-back y overflow")?;
        let z = cell
            .z
            .checked_add(offset.2)
            .ok_or("simulated write-back z overflow")?;
        schematic.set_block_from_string(x, y, z, block)?;
    }
    Ok(written)
}

/// Whether a block's simulated behaviour depends on block-entity data.
///
/// Only the ones whose *absence changes the run*: a comparator without
/// `OutputSignal` reads 0, a container without `Items` is empty and so reads
/// 0 through a comparator and has nothing to transfer. Signs, banners and
/// heads carry block entities too, and losing them changes nothing that
/// ticks — listing them would bury the two that matter.
fn needs_block_entity(name: &str) -> bool {
    crate::blockpedia::physics::descriptor(name).is_some_and(|s| {
        matches!(
            s.kind(),
            "minecraft:comparator"
                | "minecraft:chest"
                | "minecraft:trapped_chest"
                | "minecraft:barrel"
                | "minecraft:hopper"
                | "minecraft:dropper"
                | "minecraft:dispenser"
                | "minecraft:furnace"
                | "minecraft:blast_furnace"
                | "minecraft:smoker"
                | "minecraft:brewing_stand"
                | "minecraft:crafter"
                | "minecraft:chiseled_book_shelf"
                | "minecraft:jukebox"
                | "minecraft:lectern"
                | "minecraft:decorated_pot"
                | "minecraft:shulker_box"
        )
    })
}

/// See [`ffi::TickSimulation::block_entity_audit_json`].
fn block_entity_audit(schematic: &crate::UniversalSchematic) -> String {
    use std::collections::{HashMap, HashSet};
    use std::fmt::Write as _;

    let have: HashSet<(i32, i32, i32)> = schematic
        .get_block_entities_as_list()
        .into_iter()
        .map(|be| be.position)
        .collect();

    let mut missing: HashMap<String, u32> = HashMap::new();
    for (pos, state) in schematic.iter_blocks() {
        if !needs_block_entity(&state.name) {
            continue;
        }
        if !have.contains(&(pos.x, pos.y, pos.z)) {
            *missing.entry(state.name.to_string()).or_default() += 1;
        }
    }

    let mut rows: Vec<(String, u32)> = missing.into_iter().collect();
    // Descending count, then name — a stable order so two runs of the same
    // file produce byte-identical JSON.
    rows.sort_unstable_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    let total: u32 = rows.iter().map(|(_, n)| *n).sum();

    let mut json = String::from("{\"present\":");
    let _ = write!(json, "{}", have.len());
    let _ = write!(json, ",\"missing_total\":{total},\"missing\":[");
    for (i, (name, count)) in rows.iter().enumerate() {
        if i > 0 {
            json.push(',');
        }
        let _ = write!(json, "{{\"name\":\"{name}\",\"count\":{count}}}");
    }
    json.push_str("],\"summary\":\"");
    if total > 0 {
        let named: Vec<String> = rows
            .iter()
            .take(3)
            .map(|(name, count)| {
                let short = name.strip_prefix("minecraft:").unwrap_or(name);
                let plural = if *count == 1 { "" } else { "s" };
                format!("{count} {short}{plural}")
            })
            .collect();
        let more = if rows.len() > 3 { ", and others" } else { "" };
        let _ = write!(
            json,
            "This schematic contains {}{} with no block-entity data. \
             Comparator outputs and container contents are simulated as empty, \
             so results may not reflect the original build.",
            named.join(", "),
            more
        );
    }
    json.push_str("\"}");
    json
}

/// Serialise recorded updates for ticks in `[from, to)`.
///
/// Shared by the whole-log and per-tick-range accessors so both emit exactly
/// one schema. `state` is the block at dispatch time, not at the tick boundary.
fn updates_json_range(sim: &mc_tick::Simulation, from: u64, to: u64) -> String {
    use std::fmt::Write as _;
    let mut json = String::from("[");
    let mut first = true;
    for update in sim.recorded_updates() {
        if update.tick < from || update.tick >= to {
            continue;
        }
        if !first {
            json.push(',');
        }
        first = false;
        let state = sim
            .registry()
            .descriptor(update.state)
            .unwrap_or("minecraft:air");
        let kind = match update.kind {
            mc_tick::UpdateKind::Neighbor => "neighbor",
            mc_tick::UpdateKind::Shape => "shape",
        };
        // No phase means a boundary dispatch: placement, a click, a break —
        // the server loop rather than a phase of the tick.
        let phase = update.phase.map_or("boundary", |p| p.name());
        let _ = write!(
            json,
            "{{\"tick\":{},\"seq\":{},\"pos\":[{},{},{}],\"from\":\"{:?}\",\"kind\":\"{}\",\"phase\":\"{}\",\"state\":\"{}\"}}",
            update.tick,
            update.seq,
            update.pos.x,
            update.pos.y,
            update.pos.z,
            update.from,
            kind,
            phase,
            state
        );
    }
    json.push(']');
    json
}

/// Format live item entities, minecarts, and frozen bodies as RFC 8259 JSON,
/// emitting `"NaN"`, `"Infinity"`, and `"-Infinity"` for non-finite floats so
/// `JSON.parse` succeeds while preserving the exact IEEE-754 distinction
/// (matching SNBT spellings and parseable with `Number()` / `float()`).
fn format_item_entities_json(sim: &mc_tick::Simulation) -> String {
    use std::fmt::Write as _;

    struct JsonFloat(f64);
    impl std::fmt::Display for JsonFloat {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            if self.0.is_finite() {
                write!(f, "{}", self.0)
            } else if self.0.is_nan() {
                f.write_str("\"NaN\"")
            } else if self.0.is_sign_positive() {
                f.write_str("\"Infinity\"")
            } else {
                f.write_str("\"-Infinity\"")
            }
        }
    }
    let jf = JsonFloat;

    let mut json = String::from("{\"items\":[");
    let mut first = true;
    for entity in sim.item_entities() {
        if entity.removed {
            continue;
        }
        if !first {
            json.push(',');
        }
        first = false;
        let _ = write!(
            json,
            "{{\"id\":{},\"item\":\"{}\",\"count\":{},\"pos\":[{},{},{}],\"vel\":[{},{},{}],\"on_ground\":{}",
            entity.id,
            entity.item.0,
            entity.item.1,
            jf(entity.pos[0]), jf(entity.pos[1]), jf(entity.pos[2]),
            jf(entity.vel[0]), jf(entity.vel[1]), jf(entity.vel[2]),
            entity.on_ground,
        );
        json.push_str(",\"contents\":[");
        let contents = sim.item_contents(entity.id).unwrap_or(&[]);
        for (i, stack) in contents.iter().enumerate() {
            if i > 0 {
                json.push(',');
            }
            let _ = write!(
                json,
                "{{\"id\":\"{}\",\"count\":{}}}",
                stack.id, stack.count
            );
        }
        json.push_str("]}");
    }
    json.push_str("],\"minecarts\":[");
    let mut first = true;
    for cart in sim.minecarts() {
        if cart.removed {
            continue;
        }
        if !first {
            json.push(',');
        }
        first = false;
        let _ = write!(
            json,
            "{{\"id\":{},\"kind\":\"{}\",\"pos\":[{},{},{}],\"vel\":[{},{},{}],\"yaw\":{}}}",
            cart.id,
            cart.kind,
            jf(cart.pos[0]),
            jf(cart.pos[1]),
            jf(cart.pos[2]),
            jf(cart.vel[0]),
            jf(cart.vel[1]),
            jf(cart.vel[2]),
            jf(cart.yaw),
        );
    }
    json.push_str("],\"frozen\":[");
    let mut first = true;
    for body in sim.entity_bodies() {
        if body.is_minecart {
            continue;
        }
        if !first {
            json.push(',');
        }
        first = false;
        // `size` is the measured hitbox, not a guess a viewer would
        // otherwise have to make from the kind name — a boat is
        // 1.375 x 0.5625 and nothing about "minecraft:oak_boat" says
        // so. `leashed` distinguishes a tethered boat from one resting
        // on the ground; they are the same box and not the same thing.
        let _ = write!(
            json,
            "{{\"id\":{},\"kind\":\"{}\",\"pos\":[{},{},{}],\"size\":[{},{},{}],\"leashed\":{}}}",
            body.id,
            body.kind,
            jf((body.min[0] + body.max[0]) / 2.0),
            jf(body.min[1]),
            jf((body.min[2] + body.max[2]) / 2.0),
            jf(body.max[0] - body.min[0]),
            jf(body.max[1] - body.min[1]),
            jf(body.max[2] - body.min[2]),
            body.leashed,
        );
    }
    json.push_str("]}");
    json
}

/// One detected cycle as `{"start":T,"end":T,"period":N,"drift":[x,y,z]}`, or
/// `null` when none was found — a build with no recurrence is normal, not an
/// error.
fn cycle_json(cycle: Option<mc_tick::Cycle>) -> String {
    match cycle {
        None => "null".to_string(),
        Some(c) => format!(
            "{{\"start\":{},\"end\":{},\"period\":{},\"drift\":[{},{},{}]}}",
            c.start_tick, c.end_tick, c.period, c.drift.x, c.drift.y, c.drift.z
        ),
    }
}

/// The phase legend shared by the compact update views: index 0 is a boundary
/// dispatch (outside the phase walk), then [`mc_tick::PHASE_ORDER`].
fn phase_legend() -> Vec<&'static str> {
    let mut names = vec!["boundary"];
    names.extend(mc_tick::PHASE_ORDER.iter().map(|p| p.name()));
    names
}

/// A record's index into [`phase_legend`].
fn phase_code(update: &mc_tick::UpdateRecord) -> usize {
    match update.phase {
        None => 0,
        Some(phase) => mc_tick::PHASE_ORDER
            .iter()
            .position(|p| *p == phase)
            .map_or(0, |i| i + 1),
    }
}

/// A direction's index into [`mc_tick::ALL_DIRS`].
fn dir_code(dir: mc_tick::Dir) -> usize {
    mc_tick::ALL_DIRS
        .iter()
        .position(|d| *d == dir)
        .unwrap_or(0)
}

/// Per-tick, per-cell update counts — the resolution playback runs at.
///
/// The raw log is unusable for a UI: one tick of a 6x6 door is ~20k updates and
/// megabytes of JSON, and twenty thousand individual flares are not legible
/// anyway. Collapsing to "which cells lit up this tick, and how hot" turns that
/// into a few hundred rows while keeping the two breakdowns worth colouring by.
fn updates_heat_range(sim: &mc_tick::Simulation, from: u64, to: u64) -> String {
    use std::collections::BTreeMap;
    use std::fmt::Write as _;

    let phases = phase_legend();
    // BTreeMap so ticks and cells come out in a stable, sorted order.
    type HeatCells = BTreeMap<(i32, i32, i32), (u32, u32, u32, Vec<u32>)>;
    let mut per_tick: BTreeMap<u64, HeatCells> = BTreeMap::new();
    for update in sim.recorded_updates() {
        if update.tick < from || update.tick >= to {
            continue;
        }
        let cells = per_tick.entry(update.tick).or_default();
        let cell = cells
            .entry((update.pos.x, update.pos.y, update.pos.z))
            .or_insert_with(|| (0, 0, 0, vec![0; phases.len()]));
        cell.0 += 1;
        match update.kind {
            mc_tick::UpdateKind::Neighbor => cell.1 += 1,
            mc_tick::UpdateKind::Shape => cell.2 += 1,
        }
        cell.3[phase_code(update)] += 1;
    }

    let mut json = String::from("{\"phases\":[");
    for (i, name) in phases.iter().enumerate() {
        let _ = write!(json, "{}\"{name}\"", if i > 0 { "," } else { "" });
    }
    json.push_str("],\"ticks\":[");
    for (i, (tick, cells)) in per_tick.iter().enumerate() {
        if i > 0 {
            json.push(',');
        }
        let total: u32 = cells.values().map(|c| c.0).sum();
        let _ = write!(json, "{{\"tick\":{tick},\"total\":{total},\"cells\":[");
        for (j, ((x, y, z), (n, nb, sh, ph))) in cells.iter().enumerate() {
            if j > 0 {
                json.push(',');
            }
            let _ = write!(
                json,
                "{{\"p\":[{x},{y},{z}],\"n\":{n},\"nb\":{nb},\"sh\":{sh},\"ph\":["
            );
            for (k, count) in ph.iter().enumerate() {
                let _ = write!(json, "{}{count}", if k > 0 { "," } else { "" });
            }
            json.push_str("]}");
        }
        json.push_str("]}");
    }
    json.push_str("]}");
    json
}

/// One tick's updates in delivery order, as parallel arrays.
///
/// The wavefront resolution: everything the raw log has for a single tick, but
/// without repeating a field name per record. `seq` is the array index; every
/// small enum is an integer code with its legend in the payload; and the
/// dispatch-time state is an index into a deduplicated table, which is where
/// most of the saving comes from — a tick touches thousands of cells but only
/// tens of distinct states.
fn updates_wave(sim: &mc_tick::Simulation, tick: u64) -> String {
    use std::collections::HashMap;
    use std::fmt::Write as _;

    let mut pos = String::new();
    let mut kinds = String::new();
    let mut phases_arr = String::new();
    let mut froms = String::new();
    let mut states_arr = String::new();
    let mut table: Vec<&str> = Vec::new();
    let mut seen: HashMap<mc_tick::StateId, usize> = HashMap::new();
    let mut n = 0usize;

    for update in sim.recorded_updates() {
        if update.tick != tick {
            continue;
        }
        let sep = if n > 0 { "," } else { "" };
        let _ = write!(
            pos,
            "{sep}{},{},{}",
            update.pos.x, update.pos.y, update.pos.z
        );
        let _ = write!(
            kinds,
            "{sep}{}",
            match update.kind {
                mc_tick::UpdateKind::Neighbor => 0,
                mc_tick::UpdateKind::Shape => 1,
            }
        );
        let _ = write!(phases_arr, "{sep}{}", phase_code(update));
        let _ = write!(froms, "{sep}{}", dir_code(update.from));
        let index = *seen.entry(update.state).or_insert_with(|| {
            table.push(
                sim.registry()
                    .descriptor(update.state)
                    .unwrap_or("minecraft:air"),
            );
            table.len() - 1
        });
        let _ = write!(states_arr, "{sep}{index}");
        n += 1;
    }

    let mut json = String::new();
    let _ = write!(
        json,
        "{{\"tick\":{tick},\"n\":{n},\"pos\":[{pos}],\"kind\":[{kinds}],"
    );
    let _ = write!(
        json,
        "\"phase\":[{phases_arr}],\"from\":[{froms}],\"state\":[{states_arr}],"
    );
    json.push_str("\"states\":[");
    for (i, descriptor) in table.iter().enumerate() {
        let _ = write!(json, "{}\"{descriptor}\"", if i > 0 { "," } else { "" });
    }
    json.push_str("],\"phases\":[");
    for (i, name) in phase_legend().iter().enumerate() {
        let _ = write!(json, "{}\"{name}\"", if i > 0 { "," } else { "" });
    }
    json.push_str("],\"dirs\":[");
    for (i, dir) in mc_tick::ALL_DIRS.iter().enumerate() {
        let _ = write!(json, "{}\"{dir:?}\"", if i > 0 { "," } else { "" });
    }
    json.push_str("],\"kinds\":[\"neighbor\",\"shape\"]}");
    json
}

/// Why the last constructor failed. Set on every failure path, cleared on
/// success, read back through `TickSimulation::last_error_detail` — and,
/// because the store is bridge-wide, through `NucleationError::detail` on the
/// caught error itself.
fn set_last_error(detail: impl Into<String>) {
    crate::bridge::set_last_error_detail(detail);
}

fn clear_last_error() {
    crate::bridge::clear_last_error_detail();
}

pub(crate) fn canonicalize_state_descriptor(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let (name_raw, props_raw) = match trimmed.find('[') {
        Some(idx) if trimmed.ends_with(']') => (&trimmed[..idx], Some(&trimmed[idx + 1..trimmed.len() - 1])),
        _ => (trimmed, None),
    };
    let name = if name_raw.contains(':') {
        name_raw.to_string()
    } else {
        format!("minecraft:{name_raw}")
    };
    let Some(props_str) = props_raw else {
        return name;
    };
    let mut pairs: Vec<&str> = props_str
        .split(',')
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .collect();
    if pairs.is_empty() {
        return name;
    }
    pairs.sort_unstable_by_key(|p| p.split('=').next().unwrap_or(*p));
    format!("{name}[{}]", pairs.join(","))
}

pub(crate) fn ensure_state_interned(
    sim: &mut mc_tick::Simulation,
    hash_origin: mc_tick::Pos,
    canonical: &str,
) -> Result<mc_tick::StateId, String> {
    if let Some(id) = sim.registry().get(canonical) {
        return Ok(id);
    }
    // Validate against a scratch registry+table first so unsupported blocks
    // never pollute the live simulation's state palette.
    let mut probe_reg = mc_tick::StateRegistry::new();
    let probe_id = probe_reg
        .intern(canonical)
        .map_err(|e| format!("interning {canonical}: {e:?}"))?;
    mc_tick::intern_companions(&mut probe_reg);
    let mut probe_table = mc_tick::BehaviourTable::default();
    mc_tick::register_all_at(&mut probe_reg, &mut probe_table, hash_origin);
    if !probe_table.is_registered(probe_id) {
        return Err(format!("unsupported block state: {canonical}"));
    }

    let id = sim
        .registry_mut()
        .intern(canonical)
        .map_err(|e| format!("interning {canonical}: {e:?}"))?;
    mc_tick::intern_companions(sim.registry_mut());
    {
        let mut table = mc_tick::BehaviourTable::default();
        mc_tick::register_all_at(sim.registry_mut(), &mut table, hash_origin);
        *sim.behaviours_mut() = table;
    }
    {
        let (solidity, frictions, heights, webs) = mc_tick::vanilla::physics_tables(sim.registry());
        sim.set_physics_tables(solidity, frictions, heights, webs);
        let (water_kinds, bubble_kinds) = mc_tick::vanilla::fluid_tables(sim.registry());
        sim.set_fluid_tables(water_kinds, bubble_kinds);
        let (rails, conductors) = mc_tick::vanilla::rail_tables(sim.registry());
        sim.set_rail_tables(rails, conductors);
    }
    Ok(id)
}

/// Event summary categories are defined by the public API. A transition
/// between categories counts once in each category.
fn event_classes(descriptor: &str) -> (bool, bool) {
    match crate::blockpedia::physics::descriptor(descriptor).map(|s| s.kind()) {
        Some("minecraft:piston_base" | "minecraft:piston_head" | "minecraft:moving_piston") => {
            (true, false)
        }
        Some(
            "minecraft:redstone_wire"
            | "minecraft:redstone_torch"
            | "minecraft:redstone_wall_torch"
            | "minecraft:repeater"
            | "minecraft:comparator"
            | "minecraft:observer"
            | "minecraft:redstone_lamp"
            | "minecraft:lever"
            | "minecraft:button"
            | "minecraft:pressure_plate"
            | "minecraft:weighted_pressure_plate",
        ) => (false, true),
        _ => (false, false),
    }
}

/// One pass over the world: (non-air count, center-of-mass x, min x, max x).
fn non_air_stats(sim: &mc_tick::Simulation) -> (u32, f64, i32, i32) {
    let mut n = 0u32;
    let mut sum = 0.0;
    let mut min = i32::MAX;
    let mut max = i32::MIN;
    for (pos, _) in sim.world().iter_non_air() {
        n += 1;
        sum += f64::from(pos.x);
        if pos.x < min {
            min = pos.x;
        }
        if pos.x > max {
            max = pos.x;
        }
    }
    (
        n,
        if n == 0 { f64::NAN } else { sum / f64::from(n) },
        min,
        max,
    )
}

/// Build a Structure directly from a flat genome-cell array — the GA fast
/// path, no SNBT text. Layout mirrors the flying-ga corridor: machine at
/// `x_off`, world size `[bx + travel, by + 2, bz + 2]`, cells flattened as
/// `((y * bz) + z) * bx + x`, `air` the palette index meaning empty. The
/// full palette rides along (indices are alphabet indices verbatim), so
/// behaviours bind to every alphabet state exactly as the SNBT path did via
/// its EXTRA_STATES list.
#[allow(clippy::too_many_arguments)]
fn structure_from_blocks(
    bx: i32,
    by: i32,
    bz: i32,
    travel: i32,
    x_off: i32,
    palette: &[String],
    cells: &[u16],
    air: u16,
) -> Result<mc_tick::Structure, String> {
    let volume = (bx.max(0) as usize) * (by.max(0) as usize) * (bz.max(0) as usize);
    if cells.len() != volume {
        return Err(format!("cells len {} != bbox volume {volume}", cells.len()));
    }
    let mut blocks = Vec::new();
    let mut i = 0usize;
    for _y in 0..by {
        for _z in 0..bz {
            for _x in 0..bx {
                let s = cells[i];
                let (x, y, z) = (_x, _y, _z);
                i += 1;
                if s == air {
                    continue;
                }
                if s as usize >= palette.len() {
                    return Err(format!("palette index {s} out of range"));
                }
                blocks.push((mc_tick::Pos::new(x + x_off, y, z), s as usize));
            }
        }
    }
    Ok(mc_tick::Structure {
        // Genome cells, not a save: there is no file and so no version to
        // report. The caller's own default decides Motion semantics, and this
        // path authors no entities for it to apply to.
        data_version: None,
        experimental_minecarts: false,
        experimental_redstone: false,
        creaking_hearts: Vec::new(),
        size: (bx + travel, by + 2, bz + 2),
        palette: palette.to_vec(),
        blocks,
        inventories: Vec::new(),
        inventory_blocked_slots: Vec::new(),
        comparator_outputs: Vec::new(),
        block_entities: Vec::new(),
        entities: Vec::new(),
        item_entities: Vec::new(),
        // Genome cells carry no command blocks.
        commands: Vec::new(),
    })
}

/// The modal gait period from min-x rise gaps — bit-identical port of the
/// app's `modalGap` (mode, ties to the smaller gap, modal share >= 0.6).
fn modal_gap(gaps: &[u32]) -> u32 {
    if gaps.len() < 3 {
        return 0;
    }
    let mut order: Vec<u32> = Vec::new();
    let mut counts: Vec<u32> = Vec::new();
    for &g in gaps {
        match order.iter().position(|&o| o == g) {
            Some(i) => counts[i] += 1,
            None => {
                order.push(g);
                counts.push(1);
            }
        }
    }
    let mut best = 0u32;
    let mut best_gap: Option<u32> = None;
    for (i, &g) in order.iter().enumerate() {
        let n = counts[i];
        if n > best || (n == best && best_gap.is_some_and(|b| g < b)) {
            best = n;
            best_gap = Some(g);
        }
    }
    match best_gap {
        Some(g) if (best as f64) / (gaps.len() as f64) >= 0.6 => g,
        _ => 0,
    }
}

/// The flight itself, on an already-wired sim (fresh, quiet-settled).
#[allow(clippy::too_many_arguments)]
fn fly_on(
    sim: &mut mc_tick::Simulation,
    kick: (i32, i32, i32),
    eval_ticks: u32,
    seed: i64,
    must_move_by_tick: i32,
    need_period: bool,
    early_exit: bool,
) -> Result<[f64; 11], String> {
    const PERIOD_WINDOW: u32 = 120;
    const EARLY_TICK: u32 = 40;
    sim.set_rng_seed(seed);

    let (n0, start_com, start_min, start_max) = non_air_stats(sim);
    let mut row = [f64::NAN; 11];
    row[0] = f64::from(n0);
    row[1] = start_com;
    row[2] = f64::from(start_min);
    row[3] = f64::from(start_max);
    if n0 == 0 {
        return Ok(row); // the caller short-circuits on n0 before reading on
    }

    let redstone = sim
        .registry()
        .get("minecraft:redstone_block")
        .ok_or("redstone_block not interned")?;
    let kick_pos = mc_tick::Pos::new(kick.0, kick.1, kick.2);
    sim.run(2);
    sim.place_block(kick_pos, redstone);
    sim.run(2);
    sim.place_block(kick_pos, mc_tick::StateId::AIR);
    let mut elapsed: u32 = 4;

    let mid_tick = eval_ticks.min((eval_ticks / 2).max(elapsed));
    let move_check: Option<u32> = if must_move_by_tick >= 0 {
        Some((must_move_by_tick as u32).max(elapsed).min(eval_ticks))
    } else {
        None
    };
    let mut probes: Vec<u32> = Vec::new();
    if let Some(mc) = move_check {
        probes.push(mc);
    }
    probes.push(mid_tick);
    if early_exit && eval_ticks > EARLY_TICK {
        probes.push(EARLY_TICK.max(elapsed));
    }
    probes.sort_unstable();
    probes.dedup();

    let mut com_mid = start_com;
    let mut com_move = f64::NAN;
    let mut frozen = false;
    for &t in &probes {
        if t > elapsed {
            sim.run(u64::from(t - elapsed));
            elapsed = t;
        }
        let (_, com, _, _) = non_air_stats(sim);
        if Some(t) == move_check {
            com_move = com;
        }
        if t == mid_tick {
            com_mid = com;
        }
        if early_exit && t == EARLY_TICK && sim.is_quiescent() && (com - start_com).abs() < 0.25 {
            frozen = true;
            if mid_tick > t {
                com_mid = com;
            }
            if let Some(mc) = move_check {
                if mc > t && com_move.is_nan() {
                    com_move = com;
                }
            }
            break;
        }
    }

    let mut period = 0u32;
    if need_period && !frozen {
        let win_start = elapsed.max(eval_ticks.saturating_sub(PERIOD_WINDOW));
        if win_start > elapsed {
            sim.run(u64::from(win_start - elapsed));
            elapsed = win_start;
        }
        let mut gaps: Vec<u32> = Vec::new();
        let (_, _, mut prev_min, _) = non_air_stats(sim);
        let mut last_rise: i64 = -1;
        while elapsed < eval_ticks {
            sim.run(1);
            elapsed += 1;
            let (_, _, mx, _) = non_air_stats(sim);
            if mx > prev_min {
                if last_rise >= 0 {
                    gaps.push(elapsed - last_rise as u32);
                }
                last_rise = i64::from(elapsed);
            }
            prev_min = mx;
        }
        period = modal_gap(&gaps);
    }
    if !frozen && eval_ticks > elapsed {
        sim.run(u64::from(eval_ticks - elapsed));
    }

    let (n1, end_com, end_min, end_max) = non_air_stats(sim);
    row[4] = com_move;
    row[5] = com_mid;
    row[6] = f64::from(period);
    row[7] = f64::from(n1);
    row[8] = end_com;
    row[9] = f64::from(end_min);
    row[10] = f64::from(end_max);
    Ok(row)
}

#[diplomat::bridge]
pub mod ffi {
    use super::super::schematic::ffi::Schematic;
    use super::super::shared::ffi::NucleationError;
    use diplomat_runtime::{DiplomatStr, DiplomatWrite};
    use std::fmt::Write;

    /// How the loaded structure is settled before tick 0.
    #[derive(PartialEq, Eq)]
    pub enum TickSettleMode {
        /// Vanilla placement pass + ordered settle — a build saved at rest.
        Placement,
        /// `onPlace` only, no settle — a knownShape capture.
        Quiet,
        /// Neither — a build recorded mid-state in the world it stood in.
        InWorld,
    }

    /// A headless, vanilla-accurate tick simulation of one structure.
    #[diplomat::opaque_mut]
    pub struct TickSimulation {
        pub(crate) sim: mc_tick::Simulation,
        pub(crate) hash_origin: mc_tick::Pos,
        pub(crate) checkpoints: Vec<mc_tick::sim::Checkpoint>,
        /// The span the last [`TickSimulation::stop_timeline`] ended.
        ///
        /// Stop must end a recording *and keep it*: a host's Stop button leaves
        /// the span selectable and exportable, which it cannot be if stopping
        /// threw it away.
        pub(crate) stopped_timeline: Option<mc_tick::timeline::RunTimeline>,
    }

    impl TickSimulation {
        /// Why the last constructor on this thread failed, in words.
        ///
        /// The enum cannot carry a message, and "Simulation" is useless to
        /// someone holding a door that will not load: the engine already knows
        /// it is `minecraft:waxed_copper_bulb` at (4,2,1) and says so here.
        /// Empty when the last construction succeeded.
        pub fn last_error_detail(out: &mut DiplomatWrite) {
            let _ = write!(out, "{}", crate::bridge::last_error_detail());
        }

        /// Largest build this will attempt, in cells.
        ///
        /// A 500x379x442 "door" is a saved world, and loading one exhausts the
        /// wasm heap — after which every later call on that instance traps,
        /// not just the one that overflowed. Refused up front instead.
        pub fn max_volume() -> u32 {
            super::MAX_VOLUME as u32
        }

        /// Load from Java structure SNBT text.
        ///
        /// `extra_states`: semicolon-separated block-state descriptors that
        /// later `place_block` calls may write (behaviours bind at
        /// construction). `minecraft:redstone_block` is always available.
        /// `origin_*`: where the build's (0,0,0) sits in world coordinates —
        /// wire update order hashes absolute positions.
        ///
        /// The text's own `DataVersion` selects `Entity.load` Motion semantics,
        /// exactly as [`TickSimulation::from_schematic`] uses the schematic's —
        /// so `gametest_snbt` → `from_snbt` keeps a nan-cart build's NaN
        /// velocities instead of quietly sanitising them. A text with no
        /// `DataVersion` gets the engine default (the modern, NaN-dropping
        /// rule); read [`TickSimulation::motion_semantics`] to see which
        /// applied.
        pub fn from_snbt(
            snbt: &DiplomatStr,
            settle: TickSettleMode,
            origin_x: i32,
            origin_y: i32,
            origin_z: i32,
            extra_states: &DiplomatStr,
        ) -> Result<Box<TickSimulation>, NucleationError> {
            super::clear_last_error();
            let snbt = std::str::from_utf8(snbt).map_err(|_| {
                super::set_last_error("snbt is not valid UTF-8");
                NucleationError::InvalidArgument
            })?;
            let extra = std::str::from_utf8(extra_states).map_err(|_| {
                super::set_last_error("extra_states is not valid UTF-8");
                NucleationError::InvalidArgument
            })?;
            let structure = mc_tick::Structure::parse(snbt).map_err(|e| {
                super::set_last_error(super::structure_parse_detail(&e, false));
                // An entity we cannot model is not a malformed file, so it
                // reports as a simulator limit rather than a parse failure.
                if matches!(
                    e,
                    mc_tick::structure::StructureError::UnsupportedEntity { .. }
                        | mc_tick::structure::StructureError::UnsupportedEntityState { .. }
                        | mc_tick::structure::StructureError::UnsupportedFeatures(_)
                ) {
                    NucleationError::Simulation
                } else {
                    NucleationError::Parse
                }
            })?;
            super::check_volume(structure.size).map_err(|e| {
                super::set_last_error(e);
                NucleationError::InvalidArgument
            })?;
            let extras: Vec<&str> = extra
                .split(';')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .collect();
            let sim = super::wire_simulation(
                &structure,
                mc_tick::Pos::new(origin_x, origin_y, origin_z),
                settle,
                &extras,
                // The text states the version it was saved at, and that decides
                // whether its non-finite `Motion` vectors survive being read.
                // Ignoring it made this path disagree with `from_schematic`
                // about the same build: the NaN token round-trips through the
                // SNBT fine, but the load rule chosen for it did not, so a
                // door held together by nan carts came out as ordinary carts.
                structure.data_version,
            )
            .map_err(|e| {
                super::set_last_error(e);
                NucleationError::Simulation
            })?;
            Ok(Box::new(TickSimulation {
                sim,
                hash_origin: mc_tick::Pos::new(origin_x, origin_y, origin_z),
                checkpoints: Vec::new(),
                stopped_timeline: None,
            }))
        }

        /// Load from a schematic (any format nucleation can read), rendered
        /// to gametest-flavor structure SNBT for mc-tick's parser.
        pub fn from_schematic(
            schematic: &Schematic,
            settle: TickSettleMode,
            origin_x: i32,
            origin_y: i32,
            origin_z: i32,
            extra_states: &DiplomatStr,
        ) -> Result<Box<TickSimulation>, NucleationError> {
            super::clear_last_error();
            let extra = std::str::from_utf8(extra_states).map_err(|_| {
                super::set_last_error("extra_states is not valid UTF-8");
                NucleationError::InvalidArgument
            })?;
            let extras: Vec<&str> = extra
                .split(';')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .collect();
            let hash_origin = mc_tick::Pos::new(origin_x, origin_y, origin_z);
            let sim = crate::tick::from_schematic(&schematic.0, settle.into(), hash_origin, &extras)
                .map_err(|e| {
                    let kind = match e {
                        crate::tick::LoadError::Volume(_) => NucleationError::InvalidArgument,
                        crate::tick::LoadError::Simulation(_) => NucleationError::Simulation,
                    };
                    super::set_last_error(e.to_string());
                    kind
                })?;
            Ok(Box::new(TickSimulation {
                sim,
                hash_origin,
                checkpoints: Vec::new(),
                stopped_timeline: None,
            }))
        }

        /// Load from a schematic with an explicit Minecraft data version
        /// override (`data_version <= 0` uses the schematic's stated version or
        /// the latest canonical version `26.4.1` / `5141`).
        #[allow(clippy::too_many_arguments)]
        pub fn from_schematic_for_version(
            schematic: &Schematic,
            settle: TickSettleMode,
            origin_x: i32,
            origin_y: i32,
            origin_z: i32,
            extra_states: &DiplomatStr,
            data_version: i32,
        ) -> Result<Box<TickSimulation>, NucleationError> {
            super::clear_last_error();
            let extra = std::str::from_utf8(extra_states).map_err(|_| {
                super::set_last_error("extra_states is not valid UTF-8");
                NucleationError::InvalidArgument
            })?;
            let extras: Vec<&str> = extra
                .split(';')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .collect();
            let hash_origin = mc_tick::Pos::new(origin_x, origin_y, origin_z);
            let override_dv = (data_version > 0).then_some(data_version);
            let sim = crate::tick::from_schematic_for_version(
                &schematic.0,
                settle.into(),
                hash_origin,
                &extras,
                override_dv,
            )
            .map_err(|e| {
                let kind = match e {
                    crate::tick::LoadError::Volume(_) => NucleationError::InvalidArgument,
                    crate::tick::LoadError::Simulation(_) => NucleationError::Simulation,
                };
                super::set_last_error(e.to_string());
                kind
            })?;
            Ok(Box::new(TickSimulation {
                sim,
                hash_origin,
                checkpoints: Vec::new(),
                stopped_timeline: None,
            }))
        }

        /// GA fast path: construct from a flat genome-cell array — no SNBT
        /// text built or parsed. Corridor layout matches the flying-ga app:
        /// machine at `x_off`, world size `[bx + travel, by + 2, bz + 2]`,
        /// cells flattened `((y * bz) + z) * bx + x`, `air_index` = empty
        /// cell. `palette` is the run's alphabet, semicolon-separated; every
        /// entry is pre-interned so behaviours bind exactly as the SNBT
        /// path's EXTRA_STATES did.
        #[allow(clippy::too_many_arguments)]
        pub fn from_blocks(
            bx: i32,
            by: i32,
            bz: i32,
            travel: i32,
            x_off: i32,
            palette: &DiplomatStr,
            cells: &[u16],
            air_index: u16,
            settle: TickSettleMode,
            origin_x: i32,
            origin_y: i32,
            origin_z: i32,
        ) -> Result<Box<TickSimulation>, NucleationError> {
            super::clear_last_error();
            let palette = std::str::from_utf8(palette).map_err(|_| {
                super::set_last_error("palette is not valid UTF-8");
                NucleationError::InvalidArgument
            })?;
            let pal: Vec<String> = palette
                .split(';')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .collect();
            let structure =
                super::structure_from_blocks(bx, by, bz, travel, x_off, &pal, cells, air_index)
                    .map_err(|e| {
                        super::set_last_error(e);
                        NucleationError::InvalidArgument
                    })?;
            let extras: Vec<&str> = pal.iter().map(String::as_str).collect();
            let sim = super::wire_simulation(
                &structure,
                mc_tick::Pos::new(origin_x, origin_y, origin_z),
                settle,
                &extras,
                None,
            )
            .map_err(|e| {
                super::set_last_error(e);
                NucleationError::Simulation
            })?;
            Ok(Box::new(TickSimulation {
                sim,
                hash_origin: mc_tick::Pos::new(origin_x, origin_y, origin_z),
                checkpoints: Vec::new(),
                stopped_timeline: None,
            }))
        }

        /// Evaluate a whole batch of kicked flights inside the engine — one
        /// wasm call per generation chunk instead of a dozen boundary calls
        /// per machine. `cells` holds N genomes concatenated (each
        /// `bx*by*bz` entries), `kicks` N structure-space `[x,y,z]` triples.
        /// The flight protocol, probe schedule and gait detection mirror the
        /// app's evalCore exactly; `early_exit` stops provably-frozen
        /// machines at tick 40 without changing any reported value. Writes
        /// JSON rows `[n0, startCom, startMinX, startMaxX, comAtMoveCheck |
        /// null, comAtMid, period, n1, endCom, endMinX, endMaxX]`.
        #[allow(clippy::too_many_arguments)]
        pub fn eval_flight_batch(
            bx: i32,
            by: i32,
            bz: i32,
            travel: i32,
            x_off: i32,
            palette: &DiplomatStr,
            cells: &[u16],
            air_index: u16,
            kicks: &[i32],
            eval_ticks: u32,
            seed: i64,
            must_move_by_tick: i32,
            need_period: bool,
            early_exit: bool,
            out: &mut DiplomatWrite,
        ) -> Result<(), NucleationError> {
            let palette =
                std::str::from_utf8(palette).map_err(|_| NucleationError::InvalidArgument)?;
            let pal: Vec<String> = palette
                .split(';')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .collect();
            let extras: Vec<&str> = pal.iter().map(String::as_str).collect();
            let volume = (bx.max(0) as usize) * (by.max(0) as usize) * (bz.max(0) as usize);
            if volume == 0
                || !cells.len().is_multiple_of(volume)
                || kicks.len() != (cells.len() / volume) * 3
            {
                return Err(NucleationError::InvalidArgument);
            }
            let n_genomes = cells.len() / volume;
            // Wire ONE empty-corridor sim (registry, behaviours, physics
            // tables — the expensive part), checkpoint it pristine, and per
            // genome restore + place. Construction cost is paid once per
            // batch instead of once per machine.
            let empty = vec![air_index; volume];
            let empty_structure =
                super::structure_from_blocks(bx, by, bz, travel, x_off, &pal, &empty, air_index)
                    .map_err(|_| NucleationError::InvalidArgument)?;
            let mut sim = super::wire_simulation(
                &empty_structure,
                mc_tick::Pos::new(0, 0, 0),
                TickSettleMode::Quiet,
                &extras,
                None,
            )
            .map_err(|_| NucleationError::Simulation)?;
            let pristine = sim.checkpoint();
            let mut json = String::from("[");
            for g in 0..n_genomes {
                let slice = &cells[g * volume..(g + 1) * volume];
                let structure =
                    super::structure_from_blocks(bx, by, bz, travel, x_off, &pal, slice, air_index)
                        .map_err(|_| NucleationError::InvalidArgument)?;
                sim.restore(&pristine);
                {
                    let (registry, world) = sim.registry_and_world_mut();
                    structure.place(world, registry, mc_tick::Pos::new(0, 0, 0));
                }
                // Quiet settle for the placed genome, exactly as
                // wire_simulation would have done for a fresh sim.
                let order = structure.placement_order(
                    mc_tick::vanilla::is_collision_full_cube,
                    mc_tick::vanilla::has_dynamic_shape,
                );
                sim.place_on_place(&order);
                sim.record();
                let kick = (kicks[g * 3], kicks[g * 3 + 1], kicks[g * 3 + 2]);
                let row = super::fly_on(
                    &mut sim,
                    kick,
                    eval_ticks,
                    seed,
                    must_move_by_tick,
                    need_period,
                    early_exit,
                )
                .map_err(|_| NucleationError::Simulation)?;
                if g > 0 {
                    json.push(',');
                }
                json.push('[');
                for (i, v) in row.iter().enumerate() {
                    if i > 0 {
                        json.push(',');
                    }
                    if v.is_nan() {
                        json.push_str("null");
                    } else {
                        let _ = write!(json, "{v:?}");
                    }
                }
                json.push(']');
            }
            json.push(']');
            let _ = write!(out, "{json}");
            Ok(())
        }

        /// Seed the vanilla random source (`java.util.Random`'s LCG,
        /// bit-for-bit). Unseeded, jittering behaviours use each
        /// distribution's mean — fully deterministic, no noise.
        pub fn set_rng_seed(&mut self, seed: i64) {
            self.sim.set_rng_seed(seed);
        }

        /// Advance one game tick. See `run_checked` to propagate stops as errors.
        pub fn step(&mut self) {
            let _ = self.run_checked(1);
        }

        /// Advance up to `ticks` game ticks. For new callers, `run_checked`
        /// additionally propagates any early stop as a simulation error.
        pub fn run(&mut self, ticks: u32) {
            let _ = self.run_checked(ticks);
        }

        /// Advance exactly `ticks` game ticks, or fail with a reason in
        /// `last_error_detail`. A refused tick does not increment the clock.
        pub fn run_checked(&mut self, ticks: u32) -> Result<(), NucleationError> {
            super::clear_last_error();
            let stop = self.sim.run(u64::from(ticks));
            if stop != mc_tick::StopReason::Completed {
                let reason = self.sim.refusal().map(str::to_owned)
                    .unwrap_or_else(|| format!("{stop:?}"));
                super::set_last_error(format!("tick {} stopped: {reason}", self.sim.tick_count()));
                return Err(NucleationError::Simulation);
            }
            Ok(())
        }

        /// Persistent reason for a runtime refusal, empty for a runnable world.
        /// Restore a checkpoint predating the refusal before continuing.
        pub fn refusal_detail(&self, out: &mut DiplomatWrite) {
            let _ = write!(out, "{}", self.sim.refusal().unwrap_or_default());
        }

        /// Run until nothing is scheduled or `budget` ticks pass. Returns
        /// whether the world went quiet.
        pub fn run_until_quiescent(&mut self, budget: u32) -> bool {
            super::clear_last_error();
            self.sim.run_until_quiescent(u64::from(budget));
            if let Some(reason) = self.sim.refusal() {
                super::set_last_error(reason.to_owned());
                return false;
            }
            self.sim.is_quiescent()
        }

        /// Game ticks elapsed since settle.
        pub fn tick_count(&self) -> u32 {
            self.sim.tick_count() as u32
        }

        /// Whether nothing is scheduled or queued.
        pub fn is_quiescent(&self) -> bool {
            self.sim.is_quiescent()
        }

        /// Right-click a block with an empty hand (lever, button, note block).
        pub fn use_block(&mut self, x: i32, y: i32, z: i32) {
            self.sim.use_block(mc_tick::Pos::new(x, y, z));
        }

        /// Write a block state (`minecraft:air` breaks).
        ///
        /// Property ordering is canonicalized automatically, and supported
        /// vanilla states not yet in the simulation's palette are interned on
        /// demand together with their companion states and behaviour/physics
        /// tables. Unsupported block states fail with `NotFound` and populate
        /// `last_error_detail()`.
        pub fn place_block(
            &mut self,
            x: i32,
            y: i32,
            z: i32,
            state: &DiplomatStr,
        ) -> Result<(), NucleationError> {
            super::clear_last_error();
            let raw = std::str::from_utf8(state).map_err(|_| {
                super::set_last_error("block state is not valid UTF-8");
                NucleationError::InvalidArgument
            })?;
            let canonical = super::canonicalize_state_descriptor(raw);
            if canonical.is_empty() {
                super::set_last_error("block state must not be empty");
                return Err(NucleationError::InvalidArgument);
            }
            let id = super::ensure_state_interned(&mut self.sim, self.hash_origin, &canonical)
                .map_err(|e| {
                    super::set_last_error(e);
                    NucleationError::NotFound
                })?;
            self.sim.place_block(mc_tick::Pos::new(x, y, z), id);
            Ok(())
        }

        /// The block state descriptor at a position (`minecraft:air` for empty).
        pub fn get_block(&self, x: i32, y: i32, z: i32, out: &mut DiplomatWrite) {
            let id = self.sim.world().get(mc_tick::Pos::new(x, y, z));
            let descriptor = self
                .sim
                .registry()
                .descriptor(id)
                .unwrap_or("minecraft:air");
            let _ = write!(out, "{descriptor}");
        }

        /// Whether a block collision shape intersects the inclusive box between
        /// two local block positions. Both corners must be in the simulation.
        /// Includes piston motion and shapes extending from neighbouring cells.
        /// Uses the selected version's physics tables and excludes entities.
        pub fn has_block_collision(
            &self,
            x1: i32,
            y1: i32,
            z1: i32,
            x2: i32,
            y2: i32,
            z2: i32,
        ) -> Result<bool, NucleationError> {
            super::clear_last_error();
            if let Some(reason) = self.sim.refusal() {
                super::set_last_error(reason.to_owned());
                return Err(NucleationError::Simulation);
            }
            let a = mc_tick::Pos::new(x1, y1, z1);
            let b = mc_tick::Pos::new(x2, y2, z2);
            let bounds = self.sim.world().bounds();
            if !bounds.contains(a) || !bounds.contains(b) {
                super::set_last_error("collision query extends outside the simulation");
                return Err(NucleationError::InvalidArgument);
            }
            Ok(self.sim.has_block_collision(mc_tick::Bounds::new(a, b)))
        }

        /// Advance the simulation for `ticks` and report collision clearance
        /// in the inclusive local box. Tick +1 is the first completed tick.
        /// `stable_clear_tick` is null without an obstruction followed by
        /// at least `required_ticks` clear samples through the end.
        #[allow(clippy::too_many_arguments)]
        pub fn measure_aperture_json(
            &mut self,
            x1: i32, y1: i32, z1: i32,
            x2: i32, y2: i32, z2: i32,
            ticks: u32,
            required_ticks: u32,
            out: &mut DiplomatWrite,
        ) -> Result<(), NucleationError> {
            super::clear_last_error();
            let bounds = mc_tick::Bounds::new(
                mc_tick::Pos::new(x1, y1, z1),
                mc_tick::Pos::new(x2, y2, z2),
            );
            let reading = crate::tick::measure_aperture(
                &mut self.sim, bounds, ticks.into(), required_ticks.into(),
            ).map_err(|detail| {
                super::set_last_error(detail);
                NucleationError::Simulation
            })?;
            let _ = write!(out, "{}", serde_json::json!(reading));
            Ok(())
        }

        /// Batched block-state reads: `positions_json` is `[[x,y,z], ...]`,
        /// the answer a JSON array of descriptors in the same order
        /// (`"minecraft:air"` for empty).
        ///
        /// A verification sweep over a computational build is thousands of
        /// probe reads per settle; one boundary call per sweep instead of one
        /// per probe is the difference between the FFI being the throughput
        /// ceiling and not.
        pub fn read_probes(
            &self,
            positions_json: &DiplomatStr,
            out: &mut DiplomatWrite,
        ) -> Result<(), NucleationError> {
            let positions: Vec<[i32; 3]> = serde_json::from_slice(positions_json).map_err(|e| {
                crate::bridge::set_last_error_detail(format!(
                    "positions_json must be [[x,y,z], ...]: {e}"
                ));
                NucleationError::InvalidArgument
            })?;
            let states: Vec<&str> = positions
                .iter()
                .map(|&[x, y, z]| {
                    let id = self.sim.world().get(mc_tick::Pos::new(x, y, z));
                    self.sim
                        .registry()
                        .descriptor(id)
                        .unwrap_or("minecraft:air")
                })
                .collect();
            let json = serde_json::to_string(&states).map_err(|_| NucleationError::Serialize)?;
            let _ = write!(out, "{json}");
            Ok(())
        }

        /// Who powers this cell and why — a power-source tree from the
        /// simulation's current state, as JSON.
        ///
        /// Each node carries `pos`, `state`, `kind` (`wire` / `conductor` /
        /// `source` / `block`), the `power` the cell carries or emits, and
        /// `inputs`: the per-side contributions that explain it, each with a
        /// `mechanism` (`block_signal`, `wire`, `wire_up`, `wire_down`,
        /// `strong`, `signal`), the arriving `power`, and a recursive
        /// `source` node. Cycles stop with `"cycle": true`. Coordinates are
        /// the same structure-local space `get_block` reads.
        ///
        /// This is the static complement of running the sim: an open (a dead
        /// route that settles quiescent) shows up as an empty `inputs` list
        /// exactly where the feed should have been.
        pub fn conduction_trace(&self, x: i32, y: i32, z: i32, out: &mut DiplomatWrite) {
            let _ = write!(
                out,
                "{}",
                super::conduction_trace_json(&self.sim, mc_tick::Pos::new(x, y, z))
            );
        }

        /// Write every settled non-air state back into `schematic` — the bulk
        /// form of `{simulate=true}`: settle once, keep the world the engine
        /// ended on. Returns how many blocks changed.
        ///
        /// The schematic's bounding-box minimum corresponds to the
        /// simulation's `(0, 0, 0)`, which is exactly how `from_schematic`
        /// loaded it. A file baked this way carries real wire connections and
        /// power in its palette, loads quiescent under `InWorld`, and renders
        /// correctly in any static consumer. Cells the simulation turned into
        /// air (a popped-off component) are left as the schematic had them.
        pub fn bake_to(&self, schematic: &mut Schematic) -> u32 {
            super::bake_into(&self.sim, &mut schematic.0)
        }

        /// Snapshot the entire simulation; returns a checkpoint id.
        pub fn checkpoint(&mut self) -> u32 {
            self.checkpoints.push(self.sim.checkpoint());
            (self.checkpoints.len() - 1) as u32
        }

        /// Restore a checkpoint taken earlier on this simulation.
        pub fn restore(&mut self, id: u32) -> Result<(), NucleationError> {
            let checkpoint = self
                .checkpoints
                .get(id as usize)
                .ok_or(NucleationError::NotFound)?;
            self.sim.restore(checkpoint);
            Ok(())
        }

        /// Render a schematic as gametest-flavor structure SNBT — the text
        /// `from_snbt` and the corpus/render tooling consume. Lets hosts hand
        /// a converted `.litematic`/`.schem` to the video renderer.
        pub fn gametest_snbt(schematic: &Schematic, out: &mut DiplomatWrite) {
            let _ = write!(out, "{}", super::to_gametest_snbt(&schematic.0));
        }

        /// Report blocks whose behaviour is defined by block-entity data the
        /// file does not carry.
        ///
        /// Some exporters write the blocks and drop the block entities. The
        /// build then loads clean and simulates *wrongly but plausibly*: a
        /// comparator with no `OutputSignal` reads 0, a barrel holding the
        /// item that latched a repeater reads empty, and the door quietly
        /// fails to reset. Two files with identical block arrays get
        /// different verdicts and nothing says why. `0.45_4x4_funnel.schem`
        /// is exactly this — 4 comparators, 2 furnaces, `BlockEntities` of
        /// length 0, while its `.litematic` twin carries all 9.
        ///
        /// This does not refuse the build; it names the doubt so a host can.
        /// JSON: `{"present":N,"missing_total":N,"missing":[{"name":..,
        /// "count":N}],"summary":"..."}` — `summary` is empty when nothing
        /// is missing, and otherwise a sentence fit to show as-is.
        pub fn block_entity_audit_json(schematic: &Schematic, out: &mut DiplomatWrite) {
            let _ = write!(out, "{}", super::block_entity_audit(&schematic.0));
        }

        /// Start (or stop) recording every delivered redstone update.
        ///
        /// Off by default and much larger than the block-change log — a door's
        /// cycle runs several updates per change — so a propagation view asks
        /// for it explicitly and pages with
        /// [`TickSimulation::updates_json_between`].
        ///
        /// Switching it off keeps what was recorded; use
        /// [`TickSimulation::clear_updates`] to free it.
        pub fn record_updates(&mut self, on: bool) {
            self.sim.record_updates(on);
        }

        /// Drop the recorded updates without changing whether recording is on.
        ///
        /// A cycle of a 6x6 door is tens of megabytes of log, so a page that
        /// certifies several builds on one instance needs to release one
        /// before recording the next.
        pub fn clear_updates(&mut self) {
            self.sim.clear_updates();
        }

        /// Start recording a run timeline from the current tick.
        ///
        /// A timeline is what makes a span of simulation reviewable after the
        /// fact: block deltas, the inputs that caused them and the piston
        /// strokes they drove, plus one whole-world frame to replay them from.
        /// Off by default — a simulation used for timing should not pay for it.
        ///
        /// Called again, it restarts from the current tick, and the previously
        /// stopped span is released.
        ///
        /// Starting a recording also wipes the plain block-change log that
        /// [`TickSimulation::changes_json`] and [`TickSimulation::changes_count`]
        /// read back to empty — a separate reset from
        /// [`TickSimulation::record_updates`]/[`TickSimulation::clear_updates`],
        /// which govern a different log. A host holding a cursor into the
        /// change log (the sim lab keeps a cumulative one) must reset that
        /// cursor when it calls this, or it will read past the end of a log
        /// that is no longer the one it was walking.
        pub fn record_timeline(&mut self) {
            self.stopped_timeline = None;
            self.sim.record_timeline();
        }

        /// End the recording, keeping the span readable.
        ///
        /// This is a host's Stop button, and it is not a rewind: the span stays
        /// readable and exportable until the next
        /// [`TickSimulation::record_timeline`], while the simulation is free to
        /// run on without the recording following it. No-op if nothing was
        /// recording.
        pub fn stop_timeline(&mut self) {
            if let Some(timeline) = self.sim.stop_timeline() {
                self.stopped_timeline = Some(timeline);
            }
        }

        /// Which timeline a read query answers from.
        ///
        /// The live recorder if one is running, otherwise the span the last
        /// [`TickSimulation::stop_timeline`] ended — a stopped span stays
        /// readable until the next [`TickSimulation::record_timeline`]. Every
        /// timeline reader resolves through here so that they cannot disagree
        /// about which recording the host is looking at.
        ///
        /// It hands back a **borrowed** view because most readers only want the
        /// event vectors, and a host draws a timeline strip by polling. An
        /// owned `RunTimeline` carries the initial frame — every non-air block
        /// in the world, near a megabyte on a real build — so resolving to one
        /// here would copy that on every poll, which is the unbounded copying
        /// this recording model exists to avoid. Readers that genuinely need a
        /// whole timeline call `.to_timeline()` on the result, and say in their
        /// own docs that they pay for it.
        fn timeline(&self) -> Option<mc_tick::timeline::TimelineView<'_>> {
            self.sim.timeline_view().or_else(|| {
                self.stopped_timeline
                    .as_ref()
                    .map(mc_tick::timeline::TimelineView::of)
            })
        }

        /// Where the recorded run was busy, as JSON:
        /// `{"start":T,"end":T,"ticks":[{"tick":T,"changes":N,"inputs":N,
        ///   "pistons":N}]}`.
        ///
        /// The strip a host draws to let someone pick a span worth exporting.
        /// Only ticks that did something appear: an idle tick is **absent**
        /// rather than present with zeroes, so a build that sits still does not
        /// advance the strip and a long quiet run stays cheap to send.
        ///
        /// `{"start":0,"end":0,"ticks":[]}` when nothing has been recorded.
        pub fn timeline_activity_json(&self, out: &mut DiplomatWrite) {
            let Some(timeline) = self.timeline() else {
                let _ = write!(out, "{{\"start\":0,\"end\":0,\"ticks\":[]}}");
                return;
            };
            // Counted straight off the three borrowed event vectors: this
            // copies nothing, unlike the other timeline queries (no world-sized
            // clone, no frame or digest rebuild). But it is not free — it is
            // O(changes + inputs + pistons), re-scanning the whole accumulated
            // log into a fresh `BTreeMap` on every call, so a host should choose
            // its poll rate knowing the cost grows with the recording, not just
            // call this as often as it likes.
            let mut active: std::collections::BTreeMap<u64, [u32; 3]> =
                std::collections::BTreeMap::new();
            for change in timeline.changes {
                active.entry(change.tick).or_default()[0] += 1;
            }
            for input in timeline.inputs {
                active.entry(input.tick()).or_default()[1] += 1;
            }
            for piston in timeline.pistons {
                active.entry(piston.tick).or_default()[2] += 1;
            }
            let mut json = format!(
                "{{\"start\":{},\"end\":{},\"ticks\":[",
                timeline.start_tick, timeline.end_tick
            );
            for (i, (tick, counts)) in active.iter().enumerate() {
                if i > 0 {
                    json.push(',');
                }
                let _ = write!(
                    json,
                    "{{\"tick\":{},\"changes\":{},\"inputs\":{},\"pistons\":{}}}",
                    tick, counts[0], counts[1], counts[2]
                );
            }
            json.push_str("]}");
            let _ = write!(out, "{json}");
        }

        /// Exact and translated recurrence in the timeline a read query would
        /// resolve to (see [`Self::timeline`]), as JSON:
        /// `{"exact":{"start":T,"end":T,"period":N,"drift":[x,y,z]}|null,
        ///   "translated":{...}|null}`.
        ///
        /// **An absent cycle is `null`, not an error.** Most builds — an
        /// adder, a door — never repeat their own state, and that is the
        /// ordinary outcome, not a failed search.
        ///
        /// **O(ticks × blocks): replays the whole recorded span to build one
        /// digest per tick boundary**, then rebuilds full frames for the
        /// handful of candidates that survive. This is an on-demand "find
        /// cycles" action for a host UI button, never something to call per
        /// tick or per frame — poll [`Self::timeline_activity_json`] instead.
        ///
        /// Materialises the whole recorded timeline once to answer this call
        /// (an owned `RunTimeline`'s `initial` frame copies every non-air
        /// block) — acceptable for one on-demand press, not for a loop.
        ///
        /// `{"exact":null,"translated":null}` when nothing has been recorded.
        pub fn timeline_cycles_json(&self, out: &mut DiplomatWrite) {
            let Some(view) = self.timeline() else {
                let _ = write!(out, "{{\"exact\":null,\"translated\":null}}");
                return;
            };
            let timeline = view.to_timeline();
            let report = timeline.detect_cycles(self.sim.registry());
            let _ = write!(
                out,
                "{{\"exact\":{},\"translated\":{}}}",
                super::cycle_json(report.exact),
                super::cycle_json(report.translated)
            );
        }

        /// Project `[start_tick, end_tick)` of the timeline a read query would
        /// resolve to (see [`Self::timeline`]) into the animated-GLB mesher's
        /// `Timeline` JSON — `{"origin":[x,y,z],"tick_ms":F,
        /// "events":[{"kind":"set_block"|"piston",...}]}` — via
        /// `crate::tick_timeline::mesher_timeline_json`.
        ///
        /// **Materialises the whole recorded timeline to answer this call**
        /// (an owned `RunTimeline`'s `initial` frame copies every non-air
        /// block in the world) — this is an on-demand "export this
        /// selection" action, not something to call per frame or poll.
        ///
        /// Fails if no timeline has been recorded, or if `start_tick..
        /// end_tick` is empty or outside the recorded span.
        pub fn animation_timeline_json(
            &self,
            start_tick: u32,
            end_tick: u32,
            tick_ms: f32,
            out: &mut DiplomatWrite,
        ) -> Result<(), NucleationError> {
            let Some(view) = self.timeline() else {
                super::set_last_error("no timeline has been recorded on this simulation");
                return Err(NucleationError::NotFound);
            };
            // One materialisation for this call: `select_ticks` and the
            // projection below both need an owned `RunTimeline` to read, and
            // there is nothing else in this call to share the copy with.
            let timeline = view.to_timeline();
            let selection = timeline
                .select_ticks(u64::from(start_tick), u64::from(end_tick))
                .map_err(|e| {
                    super::set_last_error(e.to_string());
                    NucleationError::InvalidArgument
                })?;
            // The `ProjectionWarnings` are discarded here: the host has no
            // channel to show them yet, and inventing one before anything
            // needs it is YAGNI.
            let (json, _warnings) = crate::tick_timeline::mesher_timeline_json(
                &timeline,
                selection,
                self.sim.registry(),
                tick_ms,
            )
            .map_err(|e| {
                super::set_last_error(e);
                NucleationError::Simulation
            })?;
            let _ = write!(out, "{json}");
            Ok(())
        }

        /// The selection's starting scene — `[start_tick, end_tick)` of the
        /// timeline a read query would resolve to (see [`Self::timeline`]) —
        /// as schematic bytes, base64-encoded.
        ///
        /// A WASM handle cannot cross a worker boundary, so this exists for a
        /// host to hand the bytes to a worker, which rebuilds the schematic
        /// with `Schematic.fromData`.
        ///
        /// **Materialises the whole recorded timeline to answer this call**
        /// — see [`Self::animation_timeline_json`]; an on-demand export
        /// action, not a per-frame poll.
        ///
        /// Fails if no timeline has been recorded, or if `start_tick..
        /// end_tick` is empty or outside the recorded span.
        pub fn selection_schematic_b64(
            &self,
            start_tick: u32,
            end_tick: u32,
            out: &mut DiplomatWrite,
        ) -> Result<(), NucleationError> {
            let Some(view) = self.timeline() else {
                super::set_last_error("no timeline has been recorded on this simulation");
                return Err(NucleationError::NotFound);
            };
            let timeline = view.to_timeline();
            let selection = timeline
                .select_ticks(u64::from(start_tick), u64::from(end_tick))
                .map_err(|e| {
                    super::set_last_error(e.to_string());
                    NucleationError::InvalidArgument
                })?;
            let schematic = crate::tick_timeline::selection_schematic(
                &timeline,
                selection,
                self.sim.registry(),
            )
            .map_err(|e| {
                super::set_last_error(e);
                NucleationError::Simulation
            })?;
            // Same serialisation `Schematic::to_schematic_b64` uses, so a
            // worker's `Schematic.fromData` reads this back identically.
            let data = crate::formats::schematic::to_schematic(&schematic).map_err(|e| {
                super::set_last_error(e.to_string());
                NucleationError::Serialize
            })?;
            // `schematic`'s b64 helper, not `meshing`'s: this module is gated on
            // `mc-tick` alone and must stay buildable without `meshing`.
            let _ = write!(out, "{}", super::super::schematic::b64(&data));
            Ok(())
        }

        /// How many updates have been recorded — page before pulling them.
        pub fn updates_count(&self) -> u32 {
            self.sim.recorded_updates().len() as u32
        }

        /// Every recorded update, in delivery order.
        ///
        /// `seq` counts from 0 within each tick: that is the sub-tick axis, and
        /// `(tick, seq)` is the order the engine actually delivered them in.
        /// `state` is the block as it stood **at dispatch time**, which is what
        /// makes intra-tick order legible — a snapshot cannot show it.
        pub fn updates_json(&self, out: &mut DiplomatWrite) {
            let _ = write!(out, "{}", super::updates_json_range(&self.sim, 0, u64::MAX));
        }

        /// The recorded updates for ticks in `[from_tick, to_tick)`.
        ///
        /// The whole log for a 6x6 door's cycle is megabytes; a scrubber only
        /// ever shows one tick, so it should ask for one tick.
        pub fn updates_json_between(&self, from_tick: u32, to_tick: u32, out: &mut DiplomatWrite) {
            let _ = write!(
                out,
                "{}",
                super::updates_json_range(&self.sim, u64::from(from_tick), u64::from(to_tick))
            );
        }

        /// Per-tick, per-cell update counts for ticks in `[from_tick, to_tick)`.
        ///
        /// The resolution playback should run at: `{phases, ticks:[{tick, total,
        /// cells:[{p:[x,y,z], n, nb, sh, ph:[…]}]}]}`, where `nb`/`sh` split
        /// neighbour from shape and `ph` indexes the `phases` legend. Collapses
        /// a tick's tens of thousands of updates into a few hundred cells.
        pub fn updates_heat_json(&self, from_tick: u32, to_tick: u32, out: &mut DiplomatWrite) {
            let _ = write!(
                out,
                "{}",
                super::updates_heat_range(&self.sim, u64::from(from_tick), u64::from(to_tick))
            );
        }

        /// One tick's updates in delivery order, as parallel arrays.
        ///
        /// For stepping *within* a tick: `seq` is the array index, `pos` is flat
        /// x,y,z triples, `kind`/`phase`/`from` are integer codes with legends
        /// in the payload, and `state` indexes a deduplicated `states` table.
        pub fn updates_wave_json(&self, tick: u32, out: &mut DiplomatWrite) {
            let _ = write!(out, "{}", super::updates_wave(&self.sim, u64::from(tick)));
        }

        /// Every block a piston currently has in flight, as JSON:
        /// `[{"to":[x,y,z],"from":[x,y,z],"state":"...","carried":"...",
        ///    "carried_short":"..."|null,"remains":"..."|null,"dir":"east",
        ///    "extending":bool,"started":T,"lands":T,"source_piston":bool}]`.
        ///
        /// Draw `carried` travelling `from` -> `to`, and `remains` (when it is
        /// not null) parked at `to` for the whole move. They differ from
        /// `state` — what actually lands — only for a retracting piston, whose
        /// body stays put while its head comes home; vanilla's
        /// `PistonHeadRenderer` splits exactly these two slots.
        ///
        /// `carried_short` is the same arm with `short=true`. Draw it while the
        /// head is **within half a block of its body** — `progress <= 0.5`
        /// extending, `progress >= 0.5` retracting — or the shaft passes
        /// visibly through the back of the piston as it comes home. Which form
        /// to use is yours; naming the state is the engine's.
        ///
        /// What a renderer needs to animate a stroke, from the simulator that
        /// dispatched it. The block-change stream cannot answer this: it says a
        /// cell became a `moving_piston` placeholder, not which block set off,
        /// which cell it left, or which tick it arrives — so a host that
        /// reconstructs strokes from changes is reimplementing piston mechanics
        /// downstream of the engine, and animating on a clock the simulation
        /// does not share. That desync is what draws a block twice, leaves a
        /// gap where one should be, and shears a piston head off its load.
        ///
        /// `started` and `lands` are tick numbers in the engine's frame, where
        /// [`Self::tick_count`] counts *completed* ticks: after stepping to
        /// `tick_count == t`, a flight's progress is
        /// `(t - started) / (lands - started)`, clamped to 1. Draw it while it
        /// is listed and drop it when it stops being listed — the same call
        /// that stops reporting it is the tick the real block is written, so
        /// there is no frame with both and none with neither.
        pub fn moving_blocks_json(&self, out: &mut DiplomatWrite) {
            let mut json = String::from("[");
            for (i, m) in self.sim.moving_blocks().iter().enumerate() {
                if i > 0 {
                    json.push(',');
                }
                let state = self.sim.registry().descriptor(m.state).unwrap_or("?");
                let carried = self.sim.registry().descriptor(m.carried).unwrap_or("?");
                let quoted = |s: Option<mc_tick::StateId>| match s
                    .and_then(|s| self.sim.registry().descriptor(s))
                {
                    Some(descriptor) => format!("\"{descriptor}\""),
                    None => "null".to_string(),
                };
                let carried_short = quoted(m.carried_short);
                let remains = quoted(m.remains);
                let _ = write!(
                    json,
                    "{{\"to\":[{},{},{}],\"from\":[{},{},{}],\"state\":\"{}\",\
                     \"carried\":\"{}\",\"carried_short\":{},\"remains\":{},\
                     \"dir\":\"{}\",\"extending\":{},\"started\":{},\"lands\":{},\
                     \"source_piston\":{}}}",
                    m.to.x,
                    m.to.y,
                    m.to.z,
                    m.from.x,
                    m.from.y,
                    m.from.z,
                    state,
                    carried,
                    carried_short,
                    remains,
                    m.travel.name(),
                    m.extending,
                    m.started_on,
                    m.lands_on,
                    m.source_piston
                );
            }
            json.push(']');
            let _ = write!(out, "{json}");
        }

        /// Drop the recorded block changes without stopping recording.
        ///
        /// The log grows for as long as the simulation runs and nothing
        /// empties it, so a long-running host — a browser session driving
        /// thousands of ticks — accumulates every block change forever. A
        /// host that has already consumed [`TickSimulation::changes_json`]
        /// can say so here and keep recording on. A host holding a cursor
        /// into the change log must reset that cursor when it calls this, or
        /// it will read past the end of a log that is no longer the one it
        /// was walking — the same hazard [`TickSimulation::record_timeline`]
        /// names for its own reset of this log.
        ///
        /// Refuses — and leaves the log untouched — while
        /// [`TickSimulation::record_timeline`] is recording: a run timeline
        /// is a seed frame plus this same log, and every timeline reader
        /// trusts that the log describes every mutation since recording
        /// began. Clearing it out from under a live recording would make
        /// replay silently wrong rather than fail loudly. Returns `true` if
        /// the log was cleared, `false` if the call was refused — following
        /// [`TickSimulation::run_until_quiescent`]'s convention of reporting
        /// whether the call achieved what it was asked, rather than swallowing
        /// a no-op.
        pub fn clear_changes(&mut self) -> bool {
            self.sim.clear_recorded()
        }

        pub fn changes_json(&self, out: &mut DiplomatWrite) {
            self.changes_json_from(0, out);
        }

        /// The same JSON array [`TickSimulation::changes_json`] produces,
        /// but only the entries from index `start` onward.
        ///
        /// Exists for a host draining the log every frame while a run
        /// timeline recording refuses [`TickSimulation::clear_changes`]: the
        /// log only ever grows in that state, so without this,
        /// `changes_json` re-serialises the whole backlog on every single
        /// drain — a cost that climbs for as long as the recording runs,
        /// which is exactly when a session runs longest. Reading from a
        /// cursor keeps a drain's cost to what is actually new.
        ///
        /// `start` at or past the end of the log yields `[]`, not an error —
        /// a host racing a draining cursor against a growing log should not
        /// have to special-case "nothing new yet".
        pub fn changes_json_from(&self, start: u32, out: &mut DiplomatWrite) {
            let recorded = self.sim.recorded();
            let start = (start as usize).min(recorded.len());
            let mut json = String::from("[");
            for (i, change) in recorded[start..].iter().enumerate() {
                if i > 0 {
                    json.push(',');
                }
                let from = self.sim.registry().descriptor(change.from).unwrap_or("?");
                let to = self.sim.registry().descriptor(change.to).unwrap_or("?");
                let _ = write!(
                    json,
                    "{{\"tick\":{},\"pos\":[{},{},{}],\"from\":\"{}\",\"to\":\"{}\"}}",
                    change.tick, change.pos.x, change.pos.y, change.pos.z, from, to
                );
            }
            json.push(']');
            let _ = write!(out, "{json}");
        }

        /// Live item entities and minecarts, as JSON:
        /// `{"items":[{"id":N,"item":"...","count":N,"pos":[..],"vel":[..],
        ///   "on_ground":bool,"contents":[{"id":"...","count":N}]}],
        ///  "minecarts":[{"id":N,"kind":"...","pos":[..],"vel":[..],"yaw":N}]}`.
        /// Cart yaw is the engine's polar XZ angle in degrees (0 = +X, 90 = +Z).
        /// Non-finite floats (`NaN`, `inf`, `-inf`) are emitted as `null` so
        /// the output is always valid JSON.
        pub fn item_entities_json(&self, out: &mut DiplomatWrite) {
            let _ = write!(out, "{}", super::format_item_entities_json(&self.sim));
        }

        /// Which `Entity.load` Motion semantics this run uses:
        /// `"clamp_abs_ten"` (DataVersion <= 4556 — NaN survives a cold load)
        /// or `"drop_non_finite"` (>= 4671 — it does not).
        ///
        /// Exposed because a door built on nan carts is a *different machine*
        /// under the two, and a caller that cannot tell them apart cannot
        /// report why it came apart.
        pub fn motion_semantics(&self, out: &mut DiplomatWrite) {
            let name = match self.sim.motion_semantics() {
                mc_tick::MotionSemantics::ClampAbsTen => "clamp_abs_ten",
                mc_tick::MotionSemantics::DropNonFinite => "drop_non_finite",
            };
            let _ = write!(out, "{name}");
        }

        /// How many times an entity stood in a **retracting** piston's sweep
        /// that the engine could not reproduce.
        ///
        /// A tripwire from when retraction was unmodelled — extension
        /// displacement was measured and implemented while
        /// `tools/gametest/captures/piston_pull.entities.log`'s sub-0.03
        /// movements, not uniformly backwards, had no model here. All three
        /// retraction geometries are implemented now, so this reports **0**,
        /// including on the record 3x3 door, which used to name six. It is kept
        /// because the next geometry that turns out not to be covered should be
        /// reported rather than guessed at: non-zero means this run leaned on
        /// behaviour we do not reproduce and its result is not trustworthy.
        pub fn piston_retract_contacts(&self) -> u32 {
            self.sim.piston_retract_contacts().len() as u32
        }

        /// Per-tick aggregates over the recorded changes, as JSON:
        /// `[{"tick":N,"changes":N,"piston":N,"redstone":N}]` — `piston`
        /// counts changes touching piston blocks (base, head, moving), and
        /// `redstone` changes touching wire/torch/repeater/comparator/
        /// observer/lamp/lever/button/pressure-plate states.
        pub fn events_summary_json(&self, out: &mut DiplomatWrite) {
            use std::collections::BTreeMap;
            #[derive(Default)]
            struct Row {
                changes: u32,
                piston: u32,
                redstone: u32,
            }
            let mut rows: BTreeMap<u64, Row> = BTreeMap::new();
            for change in self.sim.recorded() {
                let from = self.sim.registry().descriptor(change.from).unwrap_or("");
                let to = self.sim.registry().descriptor(change.to).unwrap_or("");
                let row = rows.entry(change.tick).or_default();
                row.changes += 1;
                let a = super::event_classes(from);
                let b = super::event_classes(to);
                row.piston += u32::from(a.0 || b.0);
                row.redstone += u32::from(a.1 || b.1);
            }
            let mut json = String::from("[");
            for (i, (tick, row)) in rows.iter().enumerate() {
                if i > 0 {
                    json.push(',');
                }
                let _ = write!(
                    json,
                    "{{\"tick\":{},\"changes\":{},\"piston\":{},\"redstone\":{}}}",
                    tick, row.changes, row.piston, row.redstone
                );
            }
            json.push(']');
            let _ = write!(out, "{json}");
        }

        /// Every non-air block, as JSON:
        /// `[{"pos":[x,y,z],"state":"..."}]`.
        /// How many non-air blocks stand in the world right now.
        pub fn non_air_count(&self) -> u32 {
            self.sim.world().non_air_count() as u32
        }

        /// Center of mass (x) of every non-air block — the GA's displacement
        /// metric without a JSON round-trip. NaN when the world is empty.
        pub fn non_air_center_x(&self) -> f64 {
            let mut sum = 0.0;
            let mut n = 0u32;
            for (pos, _) in self.sim.world().iter_non_air() {
                sum += f64::from(pos.x);
                n += 1;
            }
            if n == 0 {
                f64::NAN
            } else {
                sum / f64::from(n)
            }
        }

        /// Smallest x holding a non-air block; `i32::MAX` when empty.
        pub fn non_air_min_x(&self) -> i32 {
            self.sim
                .world()
                .iter_non_air()
                .map(|(pos, _)| pos.x)
                .min()
                .unwrap_or(i32::MAX)
        }

        /// Largest x holding a non-air block; `i32::MIN` when empty.
        pub fn non_air_max_x(&self) -> i32 {
            self.sim
                .world()
                .iter_non_air()
                .map(|(pos, _)| pos.x)
                .max()
                .unwrap_or(i32::MIN)
        }

        /// How many block changes recording has captured so far.
        pub fn changes_count(&self) -> u32 {
            self.sim.recorded().len() as u32
        }

        pub fn world_snapshot_json(&self, out: &mut DiplomatWrite) {
            let mut json = String::from("[");
            let mut first = true;
            for (pos, id) in self.sim.world().iter_non_air() {
                if !first {
                    json.push(',');
                }
                first = false;
                let state = self.sim.registry().descriptor(id).unwrap_or("?");
                let _ = write!(
                    json,
                    "{{\"pos\":[{},{},{}],\"state\":\"{}\"}}",
                    pos.x, pos.y, pos.z, state
                );
            }
            json.push(']');
            let _ = write!(out, "{json}");
        }

        /// Static structural analysis of the build standing in this world.
        ///
        /// One call, one JSON document: adhesion groups, piston/observer/source
        /// nodes, the four edge kinds, every minimal self-translating subgraph
        /// (the engine), payload, kickers, dead weight, and any proof that the
        /// machine cannot move.
        ///
        /// The analysis lives in the engine rather than in the caller on
        /// purpose. Every "what would this piston move?" answer comes from
        /// `resolve_push`/`resolve_pull` — the same oracle-verified resolver the
        /// tick loop runs — and a second copy of Minecraft's push rules written
        /// on the far side of this boundary would drift from it silently.
        pub fn machine_graph_json(&self, out: &mut DiplomatWrite) {
            let graph = super::analyse_world(self.sim.world(), self.sim.registry());
            let _ = write!(out, "{}", graph.to_json());
        }

        /// GA pre-filter: static verdicts for a whole batch of genomes.
        ///
        /// Same flat-cell layout as [`Self::eval_flight_batch`], and meant to run
        /// immediately before it: whatever this rejects never needs simulating.
        /// Writes one row per genome, `[rejected, rejected_for_sustained,
        /// engine_cell_count, payload_cell_count, dead_cell_count, "codes"]`.
        ///
        /// The registry, behaviour table and movability rules are built once for
        /// the batch — building them per genome costs more than the analysis.
        #[allow(clippy::too_many_arguments)]
        pub fn machine_graph_batch_json(
            bx: i32,
            by: i32,
            bz: i32,
            travel: i32,
            x_off: i32,
            palette: &DiplomatStr,
            cells: &[u16],
            air_index: u16,
            out: &mut DiplomatWrite,
        ) -> Result<(), NucleationError> {
            let palette =
                std::str::from_utf8(palette).map_err(|_| NucleationError::InvalidArgument)?;
            let json =
                super::machine_graph_batch(bx, by, bz, travel, x_off, palette, cells, air_index)
                    .map_err(|_| NucleationError::InvalidArgument)?;
            let _ = write!(out, "{json}");
            Ok(())
        }
    }
}

/// Static verdicts for a batch of genomes, as JSON rows.
///
/// Split out of the bridge method so the GA's contract can be tested without
/// standing up a `DiplomatWrite`.
#[allow(clippy::too_many_arguments)]
fn machine_graph_batch(
    bx: i32,
    by: i32,
    bz: i32,
    travel: i32,
    x_off: i32,
    palette: &str,
    cells: &[u16],
    air_index: u16,
) -> Result<String, String> {
    use std::fmt::Write as _;

    let pal: Vec<String> = palette
        .split(';')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect();
    let volume = (bx.max(0) as usize) * (by.max(0) as usize) * (bz.max(0) as usize);
    if volume == 0 || cells.is_empty() || !cells.len().is_multiple_of(volume) {
        return Err("cells length is not a whole number of bbox volumes".into());
    }
    let n_genomes = cells.len() / volume;

    // One registry, one behaviour table and one set of movability rules for the
    // whole batch. Building them per genome costs more than the analysis does.
    let mut registry = mc_tick::StateRegistry::new();
    for descriptor in &pal {
        registry.intern(descriptor).map_err(|e| format!("{e:?}"))?;
    }
    mc_tick::intern_companions(&mut registry);
    let mut table = mc_tick::BehaviourTable::default();
    let rules = mc_tick::register_all_at(&mut registry, &mut table, mc_tick::Pos::new(0, 0, 0));

    let empty = vec![air_index; volume];
    let reference = structure_from_blocks(bx, by, bz, travel, x_off, &pal, &empty, air_index)?;
    let bounds = reference.bounds(4);

    let mut json = String::from("[");
    for g in 0..n_genomes {
        let slice = &cells[g * volume..(g + 1) * volume];
        let structure = structure_from_blocks(bx, by, bz, travel, x_off, &pal, slice, air_index)?;
        let mut world = mc_tick::World::new(bounds);
        structure.place(&mut world, &mut registry, mc_tick::Pos::new(0, 0, 0));
        let graph = mc_tick::machine_graph::analyse(&world, &registry, &rules);
        let codes: Vec<&str> = graph.rejections.iter().map(|r| r.code).collect();
        let engine_cells: usize = graph.engines.iter().map(|e| e.cells.len()).sum();
        if g > 0 {
            json.push(',');
        }
        let _ = write!(
            json,
            "[{},{},{},{},{},\"{}\"]",
            graph.rejected(),
            graph.rejected_for_sustained(),
            engine_cells,
            graph.payload.len(),
            graph.dead_weight.len(),
            codes.join("|")
        );
    }
    json.push(']');
    Ok(json)
}

/// Build the machine graph for a world, deriving the movability rules it needs.
///
/// `Simulation` does not keep the [`mc_tick::vanilla::VanillaRules`] its wiring
/// produced, so they are rebuilt against a *clone* of the registry: cloning
/// preserves every existing [`mc_tick::StateId`], so the rules are valid for the
/// caller's world, and re-registering cannot disturb a live simulation.
fn analyse_world(
    world: &mc_tick::World,
    registry: &mc_tick::StateRegistry,
) -> mc_tick::machine_graph::MachineGraph {
    let rules = rebuild_rules(registry);
    mc_tick::machine_graph::analyse(world, registry, &rules)
}

/// Rebuild the [`mc_tick::VanillaRules`] a simulation's wiring produced but
/// did not keep, against a *clone* of its registry: cloning preserves every
/// existing [`mc_tick::StateId`], so the rules are valid for the caller's
/// world, and re-registering cannot disturb a live simulation.
fn rebuild_rules(registry: &mc_tick::StateRegistry) -> mc_tick::VanillaRules {
    let mut scratch = registry.clone();
    let mut table = mc_tick::BehaviourTable::default();
    mc_tick::register_all_at(&mut scratch, &mut table, mc_tick::Pos::new(0, 0, 0))
}

/// A power-source tree for one cell of a live simulation — see
/// [`mc_tick::VanillaRules::conduction_trace`] for the shape. The rules are
/// rebuilt per call (they carry only power tables, and the query is a
/// diagnostic, not a hot path); the comparator strengths come from the
/// simulation so a comparator-fed line traces truthfully.
fn conduction_trace_json(sim: &mc_tick::Simulation, pos: mc_tick::Pos) -> String {
    let rules = rebuild_rules(sim.registry());
    rules.conduction_trace(sim.registry(), sim.world(), sim.comparator_outputs(), pos)
}

/// Write every settled non-air state of `sim` back into `schem`, mapping the
/// simulation's `(0, 0, 0)` onto the schematic's bounding-box minimum — the
/// inverse of how `from_schematic` loaded it. Returns how many blocks changed.
pub(crate) fn bake_into(sim: &mc_tick::Simulation, schem: &mut crate::UniversalSchematic) -> u32 {
    let (mx, my, mz) = schem.get_bounding_box().min;
    let mut changed = 0u32;
    for (pos, id) in sim.world().iter_non_air() {
        let Some(descriptor) = sim.registry().descriptor(id) else {
            continue;
        };
        let (x, y, z) = (pos.x + mx, pos.y + my, pos.z + mz);
        // Comparing rendered strings, because both sides render sorted
        // properties; a cell the settle never touched writes nothing.
        if schem
            .get_block(x, y, z)
            .is_some_and(|current| current.to_string() == descriptor)
        {
            continue;
        }
        if schem.set_block_from_string(x, y, z, descriptor).is_ok() {
            changed += 1;
        }
    }
    changed
}

#[cfg(test)]
mod tests {
    use super::{
        block_entity_audit, machine_graph_batch, needs_block_entity, simulate_placement_into,
        simulate_placement_into_world, simulate_placements_into, simulate_placements_into_world,
        to_gametest_snbt,
    };
    use crate::{BlockState, UniversalSchematic};

    #[test]
    fn events_and_container_audits_require_registered_types() {
        assert_eq!(super::event_classes("minecraft:piston_head"), (true, false));
        assert_eq!(super::event_classes("minecraft:stone_button"), (false, true));
        assert_eq!(super::event_classes("minecraft:redstone_ore"), (false, false));
        assert_eq!(super::event_classes("other:piston"), (false, false));
        assert!(needs_block_entity("minecraft:red_shulker_box"));
        assert!(needs_block_entity("minecraft:chiseled_bookshelf"));
        assert!(!needs_block_entity("other:red_shulker_box"));
    }

    /// `{simulate=true}` places through the engine: a wire set next to a
    /// redstone block comes back with its real power and connections, not the
    /// default state — and the write-back also carries whatever the placement
    /// caused elsewhere.
    #[test]
    fn simulate_tag_derives_wire_power_and_connections() {
        let mut schem = UniversalSchematic::new("wired".into());
        for x in 0..4 {
            schem.set_block(x, 0, 0, &BlockState::new("minecraft:smooth_stone"));
        }
        schem.set_block(0, 1, 0, &BlockState::new("minecraft:redstone_block"));
        schem
            .set_block_from_string(1, 1, 0, "minecraft:redstone_wire{simulate=true}")
            .expect("simulated placement");
        let wire = schem.get_block(1, 1, 0).expect("wire exists").to_string();
        assert!(
            wire.contains("power=15"),
            "wire next to a redstone block reads 15, got {wire}"
        );
        assert!(
            wire.contains("west=side"),
            "wire connects toward the block powering it, got {wire}"
        );
    }

    #[test]
    fn simulate_world_tag_is_an_explicit_full_world_opt_in() {
        let mut schem = UniversalSchematic::new("wired world".into());
        for x in 0..4 {
            schem.set_block(x, 0, 0, &BlockState::new("minecraft:smooth_stone"));
        }
        schem.set_block(0, 1, 0, &BlockState::new("minecraft:redstone_block"));
        schem
            .set_block_from_string(1, 1, 0, "minecraft:redstone_wire{simulate=world}")
            .expect("full-world simulated placement");
        let wire = schem.get_block(1, 1, 0).expect("wire exists").to_string();
        assert!(
            wire.contains("power=15"),
            "unexpected full-world result: {wire}"
        );
    }

    #[test]
    fn simulated_batch_matches_sequential_convenience_placements() {
        fn base() -> UniversalSchematic {
            let mut schematic = UniversalSchematic::new("wired".into());
            for x in 0..7 {
                schematic.set_block(x, 0, 0, &BlockState::new("minecraft:smooth_stone"));
            }
            schematic.set_block(0, 1, 0, &BlockState::new("minecraft:redstone_block"));
            schematic
        }

        let positions = [(1, 1, 0), (2, 1, 0), (3, 1, 0), (4, 1, 0)];
        let mut sequential = base();
        for &(x, y, z) in &positions {
            sequential
                .set_block_from_string(x, y, z, "minecraft:redstone_wire{simulate=true}")
                .expect("sequential simulated placement");
        }

        let mut batched = base();
        let written = simulate_placements_into(&mut batched, &positions, "minecraft:redstone_wire")
            .expect("batched simulated placements");
        assert!(written >= positions.len());

        for x in 0..7 {
            for y in 0..=1 {
                assert_eq!(
                    batched.get_block(x, y, 0).map(ToString::to_string),
                    sequential.get_block(x, y, 0).map(ToString::to_string),
                    "different final state at ({x},{y},0)"
                );
            }
        }
        let last = batched
            .get_block(4, 1, 0)
            .expect("last wire exists")
            .to_string();
        assert!(last.contains("power=12"), "unexpected final wire: {last}");
    }

    #[test]
    fn simple_wire_resolver_matches_the_event_engine() {
        fn base() -> UniversalSchematic {
            let mut schematic = UniversalSchematic::new("wired".into());
            for x in 0..7 {
                schematic.set_block(x, 0, 0, &BlockState::new("minecraft:smooth_stone"));
            }
            schematic.set_block(0, 1, 0, &BlockState::new("minecraft:redstone_block"));
            schematic
        }

        let positions = [(1, 1, 0), (2, 1, 0), (3, 1, 0), (4, 1, 0)];
        let mut resolved = base();
        simulate_placements_into(&mut resolved, &positions, "minecraft:redstone_wire")
            .expect("static resolver");

        let mut simulated = base();
        simulate_placements_into_world(&mut simulated, &positions, "minecraft:redstone_wire")
            .expect("event engine");

        for x in 0..7 {
            for y in 0..=1 {
                assert_eq!(
                    resolved.get_block(x, y, 0).map(ToString::to_string),
                    simulated.get_block(x, y, 0).map(ToString::to_string),
                    "different final state at ({x},{y},0)"
                );
            }
        }
    }

    #[test]
    fn source_placement_resolver_matches_the_event_engine() {
        fn base() -> UniversalSchematic {
            let mut schematic = UniversalSchematic::new("unpowered line".into());
            for x in 0..7 {
                schematic.set_block(x, 0, 0, &BlockState::new("minecraft:smooth_stone"));
            }
            for x in 1..=4 {
                schematic
                    .set_block_from_string(
                        x,
                        1,
                        0,
                        "minecraft:redstone_wire[east=side,north=none,power=0,south=none,west=side]",
                    )
                    .unwrap();
            }
            schematic
        }

        let positions = [(0, 1, 0)];
        let mut resolved = base();
        simulate_placements_into(&mut resolved, &positions, "minecraft:redstone_block")
            .expect("static source resolver");
        let mut simulated = base();
        simulate_placements_into_world(&mut simulated, &positions, "minecraft:redstone_block")
            .expect("event engine");
        for x in 0..7 {
            for y in 0..=1 {
                assert_eq!(
                    resolved.get_block(x, y, 0).map(ToString::to_string),
                    simulated.get_block(x, y, 0).map(ToString::to_string),
                    "different final state at ({x},{y},0)"
                );
            }
        }
    }

    #[test]
    fn active_neighbour_forces_the_event_engine_fallback() {
        let mut schematic = UniversalSchematic::new("lamp".into());
        for x in 0..4 {
            schematic.set_block(x, 0, 0, &BlockState::new("minecraft:smooth_stone"));
        }
        schematic.set_block(0, 1, 0, &BlockState::new("minecraft:redstone_block"));
        schematic.set_block(
            2,
            1,
            0,
            &BlockState::from_block_string("minecraft:redstone_lamp[lit=false]").unwrap(),
        );
        simulate_placement_into(&mut schematic, 1, 1, 0, "minecraft:redstone_wire")
            .expect("wire placement beside a lamp");
        let lamp = schematic
            .get_block(2, 1, 0)
            .expect("lamp exists")
            .to_string();
        assert!(
            lamp.contains("lit=true"),
            "event side effect was lost: {lamp}"
        );
    }

    #[test]
    fn passive_resolver_skips_simulation_even_for_a_sparse_batch() {
        let mut schematic = UniversalSchematic::new("sparse passive edits".into());
        schematic.set_block(0, 0, 0, &BlockState::new("minecraft:smooth_stone"));
        let positions = [(10, 0, 0), (10_000_000, 0, 0)];
        let written =
            simulate_placements_into(&mut schematic, &positions, "minecraft:quartz_block")
                .expect("passive writes need no bounded simulated world");
        assert_eq!(written, 2);
        for &(x, y, z) in &positions {
            assert_eq!(
                schematic
                    .get_block(x, y, z)
                    .expect("block exists")
                    .get_name(),
                "minecraft:quartz_block"
            );
        }
    }

    #[test]
    fn local_simulation_cost_ignores_unrelated_world_span() {
        let mut local = UniversalSchematic::new("sparse world".into());
        for x in 0..4 {
            local.set_block(x, 0, 0, &BlockState::new("minecraft:smooth_stone"));
        }
        local.set_block(0, 1, 0, &BlockState::new("minecraft:redstone_block"));
        local.set_block(10_000_000, 0, 0, &BlockState::new("minecraft:smooth_stone"));

        let mut whole_world = local.clone();
        let full_error =
            simulate_placement_into_world(&mut whole_world, 1, 1, 0, "minecraft:redstone_wire")
                .expect_err("the complete sparse span is intentionally over the world limit");
        assert!(full_error.contains("over the 8000000-cell limit"));

        simulate_placement_into(&mut local, 1, 1, 0, "minecraft:redstone_wire")
            .expect("local component remains small");
        let wire = local.get_block(1, 1, 0).expect("wire exists").to_string();
        assert!(wire.contains("power=15"), "unexpected local result: {wire}");
        assert_eq!(
            local
                .get_block(10_000_000, 0, 0)
                .expect("unrelated environment survives")
                .get_name(),
            "minecraft:smooth_stone"
        );
    }

    /// The tag on an isolated placement (or the first block of an empty
    /// schematic) degrades to a plain write instead of refusing.
    #[test]
    fn simulate_tag_on_an_isolated_block_is_a_plain_write() {
        let mut schem = UniversalSchematic::new("empty".into());
        schem
            .set_block_from_string(0, 0, 0, "minecraft:redstone_wire{simulate=true}")
            .expect("plain write");
        let wire = schem.get_block(0, 0, 0).expect("wire exists").to_string();
        assert!(wire.contains("redstone_wire"), "got {wire}");
    }

    /// Combining simulate with the other brace shorthands is refused, not
    /// half-honoured.
    #[test]
    fn simulate_tag_refuses_company_in_the_braces() {
        let mut schem = UniversalSchematic::new("combo".into());
        let err = schem
            .set_block_from_string(0, 0, 0, "minecraft:barrel{signal=3,simulate=true}")
            .unwrap_err();
        assert!(err.contains("only tag"), "got {err}");
    }

    /// The GA's pre-filter contract, over the batch path it actually calls.
    ///
    /// Two genomes in one call: engine B, which must survive both tiers, and a
    /// lone slime block, which must be rejected outright. The order of the rows
    /// is the order of the genomes — the app maps them back positionally, so a
    /// silent reordering here would score the wrong machines zero.
    #[test]
    fn the_batch_prefilter_keeps_an_engine_and_rejects_a_lone_block() {
        // Same palette shape the app builds: air first, then the alphabet.
        const PALETTE: &str = "minecraft:air;minecraft:slime_block;\
            minecraft:sticky_piston[extended=false,facing=east];\
            minecraft:sticky_piston[extended=false,facing=west];\
            minecraft:observer[facing=east,powered=false];\
            minecraft:observer[facing=west,powered=false]";
        // bbox 4x1x2. `structure_from_blocks` walks y, then z, then x.
        // z=0: obsW slime stickyW  _        z=1: _ stickyE slime obsE
        let engine_b: [u16; 8] = [5, 1, 3, 0, 0, 2, 1, 4];
        let lone_slime: [u16; 8] = [0, 1, 0, 0, 0, 0, 0, 0];
        let mut cells = engine_b.to_vec();
        cells.extend_from_slice(&lone_slime);

        let json =
            machine_graph_batch(4, 1, 2, 26, 1, PALETTE, &cells, 0).expect("batch analysis runs");

        // [rejected, rejected_for_sustained, engine, payload, dead, "codes"]
        let rows: Vec<&str> = json
            .trim_start_matches('[')
            .trim_end_matches(']')
            .split("],[")
            .map(|r| r.trim_matches(|c| c == '[' || c == ']'))
            .collect();
        assert_eq!(rows.len(), 2, "one row per genome: {json}");

        assert!(
            rows[0].starts_with("false,false,"),
            "engine B must survive both filter tiers, got {}",
            rows[0]
        );
        assert!(
            rows[0].contains(",6,"),
            "engine B's engine is its six blocks, got {}",
            rows[0]
        );
        assert!(
            rows[1].starts_with("true,true,"),
            "a lone slime block cannot move, got {}",
            rows[1]
        );
        assert!(
            rows[1].contains("no_piston"),
            "and the reason is why: {}",
            rows[1]
        );
    }

    /// A 1.12 build must reach the engine flattened.
    ///
    /// The trap this pins is `minecraft:slime`: in 1.12 that is the *slime
    /// block*, and no modern block has the id — so an unconverted bore loads
    /// with every sticky cell inert and simulates as a machine that cannot
    /// fly, without erroring anywhere.
    #[test]
    fn pre_flattening_ids_are_converted_before_the_engine_sees_them() {
        let mut schem = UniversalSchematic::new("legacy".into());
        schem.metadata.source_data_version = Some(1343); // 1.12.2
        schem.set_block(0, 0, 0, &BlockState::new("minecraft:slime"));
        // 1.12 stored the sub-type as a property; the flattening rules key on
        // it, so a realistic file carries `variant` and a bare id does not
        // convert. Real .litematic/.schem imports always have it.
        schem.set_block(
            1,
            0,
            0,
            &BlockState::new("minecraft:stonebrick").with_property("variant", "stonebrick"),
        );

        let snbt = to_gametest_snbt(&schem);
        assert!(
            snbt.contains("minecraft:slime_block"),
            "slime block not flattened: {snbt}"
        );
        assert!(
            snbt.contains("minecraft:stone_bricks"),
            "stone brick not flattened: {snbt}"
        );
        assert!(
            !snbt.contains("\"minecraft:slime\""),
            "the 1.12 id survived into the engine's input: {snbt}"
        );
    }

    #[test]
    fn modern_builds_are_passed_through_untouched() {
        let mut schem = UniversalSchematic::new("modern".into());
        schem.metadata.source_data_version = Some(3955);
        schem.set_block(0, 0, 0, &BlockState::new("minecraft:slime_block"));
        assert!(to_gametest_snbt(&schem).contains("minecraft:slime_block"));
    }

    #[test]
    fn audit_names_blocks_whose_block_entity_is_missing() {
        let mut schem = UniversalSchematic::new("stripped".into());
        schem.set_block(0, 0, 0, &BlockState::new("minecraft:comparator"));
        schem.set_block(1, 0, 0, &BlockState::new("minecraft:comparator"));
        schem.set_block(2, 0, 0, &BlockState::new("minecraft:furnace"));
        // Carries no block-entity state that ticks; must not be reported.
        schem.set_block(3, 0, 0, &BlockState::new("minecraft:stone"));

        let json = block_entity_audit(&schem);
        assert!(json.contains("\"missing_total\":3"), "{json}");
        assert!(
            json.contains("\"name\":\"minecraft:comparator\",\"count\":2"),
            "{json}"
        );
        assert!(
            json.contains("\"name\":\"minecraft:furnace\",\"count\":1"),
            "{json}"
        );
        assert!(
            !json.contains("stone"),
            "a block with no ticking NBT was reported: {json}"
        );
        assert!(
            json.contains("2 comparators"),
            "summary not written: {json}"
        );
    }

    #[test]
    fn audit_is_silent_when_nothing_is_missing() {
        let mut schem = UniversalSchematic::new("plain".into());
        schem.set_block(0, 0, 0, &BlockState::new("minecraft:stone"));
        let json = block_entity_audit(&schem);
        assert!(json.contains("\"missing_total\":0"), "{json}");
        assert!(json.contains("\"summary\":\"\""), "{json}");
    }

    #[test]
    fn every_colour_of_shulker_box_counts_as_a_container() {
        assert!(needs_block_entity("minecraft:shulker_box"));
        assert!(needs_block_entity("minecraft:lime_shulker_box"));
        assert!(!needs_block_entity("minecraft:oak_sign"));
    }

    /// Entities survive the trip from schematic to engine input.
    ///
    /// The converter used to write a hardcoded `entities: []`, so a build whose
    /// mechanism depends on entities loaded clean and simulated as though they
    /// were not there. This asserts the whole path: emitted, re-read by the
    /// engine's own parser, with the fields that change a run intact.
    #[test]
    fn entities_round_trip_from_schematic_into_the_engines_parser() {
        use crate::entity::{Entity, NbtValue};
        use std::collections::HashMap;

        let mut schem = UniversalSchematic::new("carts".into());
        // Away from the origin on purpose: entity positions are absolute in
        // the schematic and structure-relative in the SNBT, so a missing
        // `bb.min` shift would sail through a build placed at 0,0,0.
        schem.set_block(10, 0, 5, &BlockState::new("minecraft:rail"));
        schem.set_block(12, 2, 7, &BlockState::new("minecraft:stone"));

        let mut cart = Entity::new("minecraft:minecart".into(), (10.5, 0.0625, 5.5));
        cart.nbt.insert(
            "Motion".into(),
            NbtValue::List(vec![
                NbtValue::Double(0.25),
                NbtValue::Double(0.0),
                NbtValue::Double(-0.5),
            ]),
        );
        assert!(schem.add_entity(cart));

        let mut stack = HashMap::new();
        stack.insert(
            "id".to_string(),
            NbtValue::String("minecraft:redstone".into()),
        );
        stack.insert("count".to_string(), NbtValue::Byte(7));
        let mut item = Entity::new("minecraft:item".into(), (11.5, 1.0, 6.5));
        item.nbt.insert("Item".into(), NbtValue::Compound(stack));
        item.nbt.insert("PickupDelay".into(), NbtValue::Short(40));
        assert!(schem.add_entity(item));

        let snbt = to_gametest_snbt(&schem);
        let parsed = mc_tick::Structure::parse(&snbt)
            .unwrap_or_else(|e| panic!("engine rejected our own output: {e}\n{snbt}"));

        assert_eq!(parsed.entities.len(), 2, "entities dropped: {snbt}");
        match &parsed.entities[0] {
            mc_tick::structure::SpawnedEntity::Minecart(cart) => {
                assert_eq!(cart.kind, "minecraft:minecart");
                assert_eq!(
                    cart.pos,
                    [0.5, 0.0625, 0.5],
                    "position not shifted into structure space"
                );
                assert_eq!(cart.motion, [0.25, 0.0, -0.5]);
            }
            other => panic!("expected a minecart, got {other:?}"),
        }
        match &parsed.entities[1] {
            mc_tick::structure::SpawnedEntity::Item(item) => {
                assert_eq!(item.pos, [1.5, 1.0, 1.5]);
                assert_eq!(item.item, ("minecraft:redstone".to_string(), 7));
                assert_eq!(item.pickup_delay, 40);
            }
            other => panic!("expected an item, got {other:?}"),
        }
        // The same list also reaches the item-entity view the simulator spawns from.
        assert_eq!(parsed.item_entities.len(), 1);
    }

    /// A denormal motion must not corrupt the entity it belongs to.
    ///
    /// Real furnace minecarts in the 55_3x3 door carry motions like 4.3e-59.
    /// Written with an exponent, the engine's reader takes `4.3` and `-59` as
    /// two numbers, turning a three-element `Motion` into four — which it then
    /// silently discards. The value has to be spelled out in full.
    #[test]
    fn tiny_motions_are_written_without_an_exponent() {
        use crate::entity::{Entity, NbtValue};

        let mut schem = UniversalSchematic::new("denormal".into());
        schem.set_block(0, 0, 0, &BlockState::new("minecraft:rail"));
        let mut cart = Entity::new("minecraft:minecart".into(), (0.5, 0.0, 0.5));
        cart.nbt.insert(
            "Motion".into(),
            NbtValue::List(vec![
                NbtValue::Double(4.27987680632209e-59),
                NbtValue::Double(0.0),
                NbtValue::Double(0.0),
            ]),
        );
        assert!(schem.add_entity(cart));

        let snbt = to_gametest_snbt(&schem);
        let (_, entities) = snbt.split_once("entities:").expect("an entities section");
        assert!(
            !entities.contains("e-") && !entities.contains("e+"),
            "an exponent reached the engine's input: {entities}"
        );

        let parsed = mc_tick::Structure::parse(&snbt).expect("parse");
        match &parsed.entities[0] {
            mc_tick::structure::SpawnedEntity::Minecart(cart) => {
                assert_eq!(cart.motion, [4.27987680632209e-59, 0.0, 0.0]);
            }
            other => panic!("expected a minecart, got {other:?}"),
        }
    }

    /// A nan cart's velocity must reach the engine as NaN, not as zero.
    ///
    /// These exact numbers are lifted from `55_3x3.zip`: a furnace minecart
    /// whose `Motion` is `[4.27987680632209e-59, 0.0, NaN]`. The NaN is the
    /// mechanism — it is what makes the cart's physics dead so it can be used
    /// as glue — so rewriting it to 0.0 turns the cart back into an ordinary
    /// one that moves, and the door quietly falls apart. This pins both halves
    /// at once: the denormal must not become an exponent, and the NaN must not
    /// become a number.
    #[test]
    fn a_nan_cart_velocity_survives_the_round_trip() {
        use crate::entity::{Entity, NbtValue};

        let mut schem = UniversalSchematic::new("nan cart".into());
        schem.set_block(0, 0, 0, &BlockState::new("minecraft:rail"));
        let mut cart = Entity::new("minecraft:minecart".into(), (0.5, 0.0, 0.5));
        cart.nbt.insert(
            "Motion".into(),
            NbtValue::List(vec![
                NbtValue::Double(4.27987680632209e-59),
                NbtValue::Double(0.0),
                NbtValue::Double(f64::NAN),
            ]),
        );
        assert!(schem.add_entity(cart));

        let snbt = to_gametest_snbt(&schem);
        let parsed = mc_tick::Structure::parse(&snbt)
            .unwrap_or_else(|e| panic!("a NaN motion must parse, not error: {e}\n{snbt}"));

        match &parsed.entities[0] {
            mc_tick::structure::SpawnedEntity::Minecart(cart) => {
                assert_eq!(
                    cart.motion[0], 4.27987680632209e-59,
                    "denormal mangled: {snbt}"
                );
                assert_eq!(cart.motion[1], 0.0);
                assert!(
                    cart.motion[2].is_nan(),
                    "the NaN was sanitised to {} — this un-glues the door: {snbt}",
                    cart.motion[2]
                );
            }
            other => panic!("expected a minecart, got {other:?}"),
        }
    }

    /// The ±Infinity that a nan cart is made from round-trips too.
    ///
    /// Overflowed-but-not-yet-collided carts hold these, and a build captured
    /// mid-sequence carries them. Signed, because `+Inf` and `-Inf` are what
    /// collide to produce the NaN in the first place.
    #[test]
    fn infinite_velocities_survive_the_round_trip() {
        use crate::entity::{Entity, NbtValue};

        let mut schem = UniversalSchematic::new("overflowed".into());
        schem.set_block(0, 0, 0, &BlockState::new("minecraft:rail"));
        let mut cart = Entity::new("minecraft:minecart".into(), (0.5, 0.0, 0.5));
        cart.nbt.insert(
            "Motion".into(),
            NbtValue::List(vec![
                NbtValue::Double(f64::INFINITY),
                NbtValue::Double(f64::NEG_INFINITY),
                NbtValue::Double(0.0),
            ]),
        );
        assert!(schem.add_entity(cart));

        let snbt = to_gametest_snbt(&schem);
        let parsed = mc_tick::Structure::parse(&snbt).expect("infinities must parse");
        match &parsed.entities[0] {
            mc_tick::structure::SpawnedEntity::Minecart(cart) => {
                assert_eq!(cart.motion[0], f64::INFINITY);
                assert_eq!(
                    cart.motion[1],
                    f64::NEG_INFINITY,
                    "the sign was lost: {snbt}"
                );
            }
            other => panic!("expected a minecart, got {other:?}"),
        }
    }

    /// External corpus only. These are the headless 1.20.4 input and
    /// transition times, measured by tools/gametest/run_door_capture.py.
    #[test]
    fn record_four_by_four_returns_to_its_open_state_twice() {
        use super::ffi::{TickSettleMode, TickSimulation};
        use crate::bridge::schematic::ffi::Schematic;
        use mc_tick::Pos;

        let path = std::env::var_os("DOOR_CORPUS")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| "../door-corpus".into())
            .join("Regular/99 4x4 v5 [1.19+]_");
        let bytes = match std::fs::read(path) {
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return,
            result => result.unwrap(),
        };
        let schematic = Schematic(
            crate::formats::world::from_world_zip_bounded(&bytes, 29, 12, -86, 39, 20, -85)
                .unwrap(),
        );
        let mut door =
            TickSimulation::from_schematic(&schematic, TickSettleMode::InWorld, 29, 12, -86, b"")
                .unwrap();
        assert!(door.has_block_collision(i32::MIN, 0, 0, 0, 0, 0).is_err());
        door.run(40);
        let initial = door.sim.world().raw_states().to_vec();
        for _ in 0..2 {
            for t in 1..=400 {
                if t == 1 || t == 201 {
                    door.use_block(1, 8, 0);
                }
                door.step();
                let closed = (3..=6).all(|x| {
                    (2..=5).all(|y| {
                        let state = door.sim.world().get(Pos::new(x, y, 1));
                        door.sim.registry().descriptor(state) == Some("minecraft:quartz_block")
                    })
                });
                assert_eq!(closed, (46..204).contains(&t), "stationary quartz t{t}");
                assert_eq!(
                    door.has_block_collision(3, 2, 1, 6, 5, 1).unwrap(),
                    (2..301).contains(&t),
                    "block collision t{t}"
                );
            }
            assert_eq!(door.sim.world().raw_states(), initial);
            assert!(door.sim.moving_blocks().is_empty());
        }
    }

    /// The record 3x3 door sample, as a schematic.
    fn record_door_schematic() -> UniversalSchematic {
        let path =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/samples/55_3x3.zip");
        let bytes = std::fs::read(&path).expect("the record-door sample must be present");
        crate::formats::world::from_world_zip(&bytes).expect("the sample loads")
    }

    /// How many of a run's minecarts hold a NaN anywhere in their velocity.
    ///
    /// The carts the record door is glued together by. Counted off the live
    /// simulation rather than off the text, because the question is what
    /// `Entity.load` did with the token, not whether the token was written.
    fn nan_carts(sim: &mc_tick::Simulation) -> usize {
        sim.minecarts()
            .iter()
            .filter(|c| c.vel.iter().any(|v| v.is_nan()))
            .count()
    }

    /// Load gametest SNBT through the shipped bridge entry point.
    fn from_snbt(snbt: &str) -> mc_tick::Simulation {
        super::ffi::TickSimulation::from_snbt(
            snbt.as_bytes(),
            super::ffi::TickSettleMode::InWorld,
            0,
            0,
            0,
            b"",
        )
        .expect("the round-tripped text must load")
        .sim
    }

    /// A lever driving a dust line: the settled world bakes back into the
    /// schematic with real wire power, and the far dust's conduction trace
    /// walks the chain back to the lever.
    #[test]
    fn a_settled_line_bakes_back_and_traces_to_its_lever() {
        let mut schem = UniversalSchematic::new("line".into());
        for x in 0..3 {
            schem.set_block(x, 0, 0, &BlockState::new("minecraft:smooth_stone"));
        }
        schem
            .set_block_from_string(
                0,
                1,
                0,
                "minecraft:lever[face=floor,facing=north,powered=true]",
            )
            .expect("lever");
        for x in 1..3 {
            schem
                .set_block_from_string(
                    x,
                    1,
                    0,
                    "minecraft:redstone_wire[east=none,north=none,power=0,south=none,west=none]",
                )
                .expect("wire");
        }
        let mut sim = super::ffi::TickSimulation::from_snbt(
            to_gametest_snbt(&schem).as_bytes(),
            super::ffi::TickSettleMode::Placement,
            0,
            0,
            0,
            b"",
        )
        .expect("the line loads")
        .sim;
        sim.run_until_quiescent(64);

        let trace = super::conduction_trace_json(&sim, mc_tick::Pos::new(2, 1, 0));
        assert!(
            trace.contains("\"kind\":\"wire\",\"power\":14"),
            "the far dust carries 14: {trace}"
        );
        assert!(
            trace.contains("\"mechanism\":\"wire\""),
            "it is fed by a one-level wire step: {trace}"
        );
        assert!(
            trace.contains("minecraft:lever"),
            "the tree reaches the lever: {trace}"
        );

        let changed = super::bake_into(&sim, &mut schem);
        assert!(changed >= 2, "both dust cells changed, got {changed}");
        let near = schem.get_block(1, 1, 0).expect("dust stays").to_string();
        assert!(
            near.contains("power=15"),
            "the baked schematic carries settled power: {near}"
        );
        assert_eq!(
            super::bake_into(&sim, &mut schem),
            0,
            "a second bake finds nothing left to write"
        );
    }

    /// A schematic's own DataVersion reaches the engine through the SNBT.
    ///
    /// The write half of the round trip. `to_gametest_snbt` used to stamp the
    /// canonical oracle version unconditionally, throwing the source's away
    /// before any reader could see it.
    #[test]
    fn the_emitted_snbt_states_the_schematics_own_data_version() {
        let mut schem = UniversalSchematic::new("versioned".into());
        schem.set_block(0, 0, 0, &BlockState::new("minecraft:stone"));

        schem.metadata.source_data_version = Some(4082);
        let snbt = to_gametest_snbt(&schem);
        assert!(
            snbt.contains("DataVersion: 4082"),
            "the file's own version must win: {snbt}"
        );
        assert_eq!(
            mc_tick::Structure::parse(&snbt)
                .expect("parses")
                .data_version,
            Some(4082),
            "and it must survive being read back"
        );

        // No provenance is not evidence of an old save, so it falls back to the
        // canonical version — a value, not a silent absence.
        schem.metadata.source_data_version = None;
        schem.metadata.mc_version = None;
        let snbt = to_gametest_snbt(&schem);
        assert!(
            snbt.contains(&format!(
                "DataVersion: {}",
                crate::dataconverter::CANONICAL_DATA_VERSION
            )),
            "a schematic with no version must still stamp one: {snbt}"
        );
    }

    /// `gametest_snbt` → `from_snbt` must not un-glue a nan-cart build.
    ///
    /// The NaN *token* always survived the text; the *load rule* did not. The
    /// emitted SNBT hardcoded the canonical oracle version (>= 4671) and
    /// mc-tick's parser never read `DataVersion` at all, so `from_snbt` chose
    /// `drop_non_finite` for a 1.21.3 save and its six nan carts came back as
    /// ordinary carts — live physics, in a machine whose whole construction
    /// depends on dead physics.
    ///
    /// `from_schematic` is the reference: it has always read the version off the
    /// file. Both sides assert `motion_semantics` *and* the cart count, because
    /// either alone can pass for the wrong reason — the semantics could be right
    /// while the entities were dropped, and the count could be right on a build
    /// that never had a NaN.
    #[test]
    fn the_snbt_round_trip_keeps_the_record_doors_nan_carts() {
        let schematic = record_door_schematic();
        assert_eq!(
            schematic.metadata.source_data_version,
            Some(4082),
            "the record door is a 1.21.3 save — if that changed, this test is measuring nothing"
        );

        let direct = wire_record_door(super::ffi::TickSettleMode::InWorld);
        assert_eq!(
            direct.motion_semantics(),
            mc_tick::MotionSemantics::ClampAbsTen,
            "4082 is below the boundary, so a cold load keeps NaN"
        );
        assert_eq!(nan_carts(&direct), 6, "the reference path's nan carts");

        let snbt = to_gametest_snbt(&schematic);
        let round_tripped = from_snbt(&snbt);
        assert_eq!(
            round_tripped.motion_semantics(),
            mc_tick::MotionSemantics::ClampAbsTen,
            "the round trip changed which game loaded the door"
        );
        assert_eq!(
            nan_carts(&round_tripped),
            nan_carts(&direct),
            "the same door, through its own SNBT, must be the same machine"
        );
    }

    /// The negative control: after the boundary, the NaN really is dropped.
    ///
    /// Without this, the test above could pass by the engine having simply
    /// stopped sanitising anything, which would be a different bug wearing the
    /// same result. The identical door stamped 4671 must lose every nan cart.
    #[test]
    fn a_build_stamped_after_the_boundary_still_drops_its_nan_carts() {
        let mut schematic = record_door_schematic();
        schematic.metadata.source_data_version =
            Some(mc_tick::motion::FIRST_NAN_DROPPING_DATA_VERSION);

        let snbt = to_gametest_snbt(&schematic);
        assert!(
            snbt.contains("DataVersion: 4671"),
            "the restamp must reach the text"
        );
        let sim = from_snbt(&snbt);
        assert_eq!(
            sim.motion_semantics(),
            mc_tick::MotionSemantics::DropNonFinite,
            "4671 and later guard the whole vector on `isFinite`"
        );
        assert_eq!(
            nan_carts(&sim),
            0,
            "the same six carts must come back finite — the door is un-glued, correctly"
        );
    }

    /// Load the record 3x3 door sample and wire it under `settle`.
    ///
    /// This goes through the product path — world zip, schematic, gametest
    /// SNBT, `wire_simulation` — because the question is about that path and a
    /// test that reached past it would answer a different one.
    fn wire_record_door(settle: super::ffi::TickSettleMode) -> mc_tick::Simulation {
        let schematic = record_door_schematic();
        let snbt = to_gametest_snbt(&schematic);
        let structure = mc_tick::Structure::parse(&snbt).expect("the sample parses");
        super::wire_simulation(
            &structure,
            mc_tick::Pos::new(0, 0, 0),
            settle,
            &[],
            schematic.metadata.source_data_version,
        )
        .expect("the engine must accept the record door")
    }

    /// A build cut out of a running world must load into that world's state.
    ///
    /// `--in-world` capture of this same save records **zero** block changes:
    /// the door is at rest in the game, so it must be at rest in us. The mode
    /// that means "the build *is* the world" is `InWorld`, and this pins that
    /// it genuinely places nothing and settles nothing.
    ///
    /// The `Quiet` half is the negative control, and it is not decoration —
    /// it is the entire reason this test is trustworthy. `Quiet` runs
    /// [`Simulation::place_on_place`], which blanks the region to air and
    /// re-writes every block one at a time, handing each landing block's
    /// already-placed neighbours a shape update. Every observer in the build
    /// therefore watches its facing neighbour *appear*, and pulses. That is
    /// correct for a paste and catastrophic for a load, and it is what made
    /// this door look like it actuated itself: the diagnostic was asking for
    /// `Quiet`. If the two modes ever stop differing here, one of them has
    /// silently become the other and this assertion says so.
    #[test]
    fn the_record_door_is_at_rest_under_in_world_and_disturbed_under_quiet() {
        let mut at_rest = wire_record_door(super::ffi::TickSettleMode::InWorld);
        at_rest.run(200);
        assert_eq!(
            at_rest.recorded().len(),
            0,
            "nobody touched this door: vanilla changes no block ticking the same save in \
             place, so neither may we. First few: {:?}",
            at_rest.recorded().iter().take(4).collect::<Vec<_>>()
        );
        assert!(
            at_rest.is_quiescent(),
            "a build at rest has nothing pending"
        );

        // The control. Placement *should* perturb this build, and if it does
        // not then the assertion above is passing for the wrong reason.
        let mut placed = wire_record_door(super::ffi::TickSettleMode::Quiet);
        placed.run(200);
        assert!(
            !placed.recorded().is_empty(),
            "placing this build must disturb it — an observer whose neighbour just \
             appeared pulses. If this is empty, `InWorld` proves nothing."
        );
    }

    /// The record door's two blazes are **passengers**, and they are now here.
    ///
    /// The save holds 22 top-level entities; vanilla's own capture of it
    /// (`tools/gametest/captures/door55_in_world.entities.log`) counts 24,
    /// because two of the four plain minecarts carry a `minecraft:blaze` in
    /// their `Passengers` list. This asserts both halves — that the top level is
    /// still 22, so the 24 cannot be a miscount of it, and that the two extra
    /// bodies are blazes seated at exactly the y the save records.
    ///
    /// `2.2500` and `2.1875` are lifted from the file, not from the seat
    /// constant: each is its vehicle's y plus 0.1875, which is what
    /// `blaze_ride.entities.log` measures a blaze's seat on a minecart to be,
    /// and getting them from the door as well makes this two independent
    /// measurements agreeing rather than one restated.
    #[test]
    fn the_record_doors_two_blazes_are_seated_passengers() {
        let path =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/samples/55_3x3.zip");
        let bytes = std::fs::read(&path).expect("the record-door sample must be present");
        let schematic = crate::formats::world::from_world_zip(&bytes).expect("the sample loads");
        let snbt = to_gametest_snbt(&schematic);
        let structure = mc_tick::Structure::parse(&snbt).expect("the sample parses");
        assert_eq!(
            structure.entities.len(),
            22,
            "the control: the *top level* is 22, so a 24 below cannot be a recount \
             of it — the two extra bodies have to come from somewhere else"
        );

        let sim = wire_record_door(super::ffi::TickSettleMode::InWorld);
        assert_eq!(
            sim.entity_bodies().len(),
            24,
            "22 top-level entities plus two riders is what vanilla counts in this world"
        );

        let riders = sim.riders();
        assert_eq!(
            riders.len(),
            2,
            "two blazes ride two of the four plain carts"
        );
        let mut seats: Vec<f64> = riders
            .iter()
            .map(|(_, kind, pos)| {
                assert_eq!(kind, "minecraft:blaze");
                pos[1]
            })
            .collect();
        seats.sort_unstable_by(f64::total_cmp);
        assert_eq!(seats, vec![2.1875, 2.25], "the exact y the save records");

        // And each sits 0.1875 above the cart it is on, horizontally identical.
        for (_, _, pos) in &riders {
            let vehicle = sim
                .minecarts()
                .iter()
                .find(|c| (c.pos[1] + 0.1875 - pos[1]).abs() < 1.0e-12)
                .expect("every rider has a vehicle 0.1875 below it");
            assert_eq!([vehicle.pos[0], vehicle.pos[2]], [pos[0], pos[2]]);
        }
    }

    /// Wire a one-rail structure carrying `entities`, as the app would.
    fn wire_with_entities(entities: &str) -> Result<mc_tick::Simulation, String> {
        let snbt = format!(
            "{{DataVersion: 4903, size: [1, 1, 1], \
              palette: [{{Name: \"minecraft:rail\"}}], \
              blocks: [{{pos: [0, 0, 0], state: 0}}], entities: [{entities}]}}"
        );
        let structure = mc_tick::Structure::parse(&snbt)
            .unwrap_or_else(|e| panic!("the parser must accept this: {e}\n{snbt}"));
        super::wire_simulation(
            &structure,
            mc_tick::Pos::new(0, 0, 0),
            super::ffi::TickSettleMode::InWorld,
            &[],
            None,
        )
    }

    /// The refusal moved from the parser to the simulator, and still names the
    /// type — but it now fires on *capability*, not on the type existing.
    ///
    /// Furnace carts, fireballs and villagers all load today, as the mass and
    /// hitboxes the record doors use them for. What is refused is any of them
    /// that would need behaviour nobody has implemented: a cart with fuel to
    /// drive itself, a fireball with velocity to fly, a villager with velocity
    /// to walk. That distinction is the whole gate — running one of those as a
    /// stationary box is a confident wrong answer, and the wrongness is
    /// invisible unless it is refused here.
    #[test]
    fn entities_needing_unimplemented_behaviour_are_refused_by_name() {
        for (entity, expected) in [
            (
                r#"{pos: [0.5d, 0.0d, 0.5d], nbt: {id: "minecraft:furnace_minecart", Fuel: 3600}}"#,
                "minecraft:furnace_minecart",
            ),
            (
                r#"{pos: [0.5d, 0.0d, 0.5d], nbt: {id: "minecraft:furnace_minecart", PushX: 1.0d}}"#,
                "minecraft:furnace_minecart",
            ),
            (
                r#"{pos: [0.5d, 0.0d, 0.5d], nbt: {id: "minecraft:dragon_fireball", Motion: [0.5d, 0.0d, 0.0d]}}"#,
                "minecraft:dragon_fireball",
            ),
            (
                r#"{pos: [0.5d, 0.0d, 0.5d], nbt: {id: "minecraft:small_fireball", Motion: [0.0d, -0.1d, 0.0d]}}"#,
                "minecraft:small_fireball",
            ),
            (
                r#"{pos: [0.5d, 0.0d, 0.5d], nbt: {id: "minecraft:villager", Motion: [0.0d, 0.0d, 0.2d]}}"#,
                "minecraft:villager",
            ),
        ] {
            let error = wire_with_entities(entity)
                .err()
                .unwrap_or_else(|| panic!("{expected} needs behaviour that does not exist"));
            assert!(
                error.contains(expected),
                "refusal does not name the type: {error}"
            );
        }
    }

    /// The scaffolding the record doors actually contain does load.
    ///
    /// An unfuelled furnace cart, a frozen fireball of each size and a
    /// motionless villager: mass and hitboxes, which is all those builds ask
    /// of them. Without this, a gate that refused every one of these types
    /// would pass the test above and look correct.
    #[test]
    fn frozen_scaffolding_entities_load_as_hitboxes() {
        let sim = wire_with_entities(
            r#"{pos: [0.5d, 0.0625d, 0.5d], nbt: {id: "minecraft:furnace_minecart", Fuel: 0}},
               {pos: [1.5d, 1.0d, 0.5d], nbt: {id: "minecraft:dragon_fireball"}},
               {pos: [2.5d, 1.0d, 0.5d], nbt: {id: "minecraft:small_fireball"}},
               {pos: [3.5d, 1.0d, 0.5d], nbt: {id: "minecraft:villager"}}"#,
        )
        .expect("the record doors' scaffolding is exactly what this supports");
        assert_eq!(sim.minecarts().len(), 1, "a furnace cart is a cart");
        let frozen: Vec<&str> = sim
            .entity_bodies()
            .iter()
            .filter(|b| !b.is_minecart)
            .map(|b| b.kind.as_str())
            .collect();
        assert_eq!(
            frozen,
            [
                "minecraft:dragon_fireball",
                "minecraft:small_fireball",
                "minecraft:villager"
            ],
            "each keeps its own identity, because each has its own hitbox"
        );
    }

    /// Negative control: the gate refuses the unmodelled, not everything.
    ///
    /// Without this, a gate that rejected every build in existence would pass
    /// the test above and look correct.
    #[test]
    fn entities_that_do_have_behaviour_still_load() {
        let sim = wire_with_entities(
            r#"{pos: [0.5d, 0.0625d, 0.5d], nbt: {id: "minecraft:minecart", Motion: [0.0d, 0.0d, 0.0d]}},
               {pos: [0.5d, 1.0d, 0.5d], nbt: {id: "minecraft:item", Item: {id: "minecraft:redstone", count: 1b}}}"#,
        )
        .expect("a plain cart and an item are both simulated today");
        assert_eq!(sim.minecarts().len(), 1, "the cart should be live");
        assert_eq!(sim.item_entities().len(), 1, "the item should be live");
    }

    /// A type the reader cannot even represent is still refused by name.
    ///
    /// This is the *other* refusal — not "no behaviour yet" but "no idea what
    /// this is". A creeper has no `SpawnedEntity` variant, so it cannot be
    /// carried at all, and saying so beats inventing a shape for it.
    #[test]
    fn an_unrepresentable_entity_is_refused_and_named() {
        use crate::entity::Entity;

        let mut schem = UniversalSchematic::new("creeper".into());
        schem.set_block(0, 0, 0, &BlockState::new("minecraft:rail"));
        assert!(schem.add_entity(Entity::new("minecraft:creeper".into(), (0.5, 0.0, 0.5))));

        let snbt = to_gametest_snbt(&schem);
        let err = mc_tick::Structure::parse(&snbt).expect_err("should refuse the creeper");
        assert!(
            matches!(
                &err,
                mc_tick::structure::StructureError::UnsupportedEntity { entity_type, .. }
                    if entity_type == "minecraft:creeper"
            ),
            "wrong error: {err}"
        );
        // And the sentence the app shows blames the build, not the converter.
        let detail = super::structure_parse_detail(&err, true);
        assert!(detail.contains("minecraft:creeper"), "{detail}");
        assert!(!detail.contains("engine fault"), "{detail}");
    }

    #[test]
    fn place_block_dynamically_interns_new_states_and_canonicalizes_props() {
        // Start with a schematic containing ONLY smooth_stone and NO extra_states.
        let mut schem = UniversalSchematic::new("plain_pad".into());
        for x in 0..=4 {
            schem.set_block(x, 0, 0, &BlockState::new("minecraft:smooth_stone"));
        }
        let bridge_schem = crate::bridge::schematic::ffi::Schematic(schem);
        let mut sim = super::ffi::TickSimulation::from_schematic(
            &bridge_schem,
            super::ffi::TickSettleMode::InWorld,
            0,
            0,
            0,
            b"",
        )
        .expect("base schematic loads");

        // Unsorted property order + no `minecraft:` prefix + not in initial palette!
        sim.place_block(1, 1, 0, b"sticky_piston[facing=east,extended=false]")
            .expect("sticky_piston should intern dynamically");
        sim.place_block(2, 1, 0, b"minecraft:gold_block")
            .expect("gold_block should intern dynamically");
        sim.place_block(0, 1, 0, b"minecraft:redstone_block")
            .expect("redstone_block should place");

        sim.run(6);

        let head_id = sim.sim.world().get(mc_tick::Pos::new(2, 1, 0));
        let head = sim.sim.registry().descriptor(head_id).unwrap_or("");
        assert!(head.contains("piston_head"), "expected piston_head, got {head}");

        let pushed_id = sim.sim.world().get(mc_tick::Pos::new(3, 1, 0));
        let pushed = sim.sim.registry().descriptor(pushed_id).unwrap_or("");
        assert_eq!(pushed, "minecraft:gold_block");

        // Genuinely unsupported block must fail cleanly without corrupting the sim.
        let err = sim.place_block(0, 2, 0, b"minecraft:totally_unknown_widget");
        assert!(err.is_err(), "unknown block should be rejected");
        let detail = crate::bridge::last_error_detail();
        assert!(detail.contains("totally_unknown_widget"), "unexpected detail: {detail}");
    }

    /// Regression for Schem-at/Nucleation#85: `item_frame` and `glow_item_frame`
    /// load through `TickSimulation::from_schematic`, and comparators read a
    /// frame's `ItemRotation` analog output through its supporting solid block.
    #[test]
    fn item_frames_and_glow_item_frames_load_and_drive_comparators() {
        use crate::bridge::schematic::ffi::Schematic;

        for id in ["minecraft:item_frame", "minecraft:glow_item_frame"] {
            // Exact Glinte #85 reproducer: decorative empty frame on stone.
            let mut bare = Schematic::create(b"repro85_bare");
            bare.set_block_from_string(0, 0, 0, b"minecraft:stone")
                .unwrap();
            let bare_snbt = format!(
                r#"{{id:"{id}",Pos:[0.5d,0.5d,1.03125d],Facing:3b,block_pos:[I;0,0,1],Motion:[0.0d,0.0d,0.0d],Rotation:[0.0f,0.0f]}}"#
            );
            bare.add_entity_from_snbt(bare_snbt.as_bytes()).unwrap();
            super::ffi::TickSimulation::from_schematic(
                &bare,
                super::ffi::TickSettleMode::InWorld,
                0,
                0,
                0,
                b"",
            )
            .unwrap_or_else(|e| {
                panic!(
                    "bare {id} should load: {e:?}: {}",
                    crate::bridge::last_error_detail()
                )
            });

            // Comparator on a solid floor reading an item frame through stone:
            // floor at (0,0,0), comparator at (0,1,0) facing south, stone at (0,1,1),
            // item frame at (0,1,2) facing south (+Z, Facing:3b) with ItemRotation=4 -> signal 5.
            let mut schem = Schematic::create(b"repro85_cmp");
            schem
                .set_block_from_string(0, 0, 0, b"minecraft:stone")
                .unwrap();
            schem
                .set_block_from_string(
                    0,
                    1,
                    0,
                    b"minecraft:comparator[facing=south,mode=compare,powered=false]",
                )
                .unwrap();
            schem
                .set_block_from_string(0, 1, 1, b"minecraft:stone")
                .unwrap();
            let snbt = format!(
                r#"{{id:"{id}",Pos:[0.5d,1.5d,2.03125d],Facing:3b,block_pos:[I;0,1,2],Motion:[0.0d,0.0d,0.0d],Rotation:[0.0f,0.0f],Item:{{id:"minecraft:diamond",count:1b}},ItemRotation:4b}}"#
            );
            schem.add_entity_from_snbt(snbt.as_bytes()).unwrap();

            let mut sim = super::ffi::TickSimulation::from_schematic(
                &schem,
                super::ffi::TickSettleMode::InWorld,
                0,
                0,
                0,
                b"",
            )
            .unwrap_or_else(|e| {
                panic!(
                    "{id} should load: {e:?}: {}",
                    crate::bridge::last_error_detail()
                )
            });

            // Trigger a neighbor update on the comparator so it samples ItemRotation=4 -> signal 5.
            sim.place_block(1, 1, 0, b"minecraft:stone").unwrap();
            sim.run(4);
            let cmp_pos = mc_tick::Pos::new(0, 1, 0);
            assert_eq!(
                sim.sim.comparator_outputs().get(&cmp_pos).copied(),
                Some(5),
                "{id} with ItemRotation=4 should produce comparator signal 5"
            );
        }
    }

    /// Regression for Schem-at/Nucleation#86: `item_entities_json` must emit
    /// valid RFC 8259 JSON while preserving `NaN`, `+inf`, and `-inf` as
    /// `"NaN"`, `"Infinity"`, and `"-Infinity"` strings instead of bare tokens
    /// or lossy `null`.
    #[test]
    fn item_entities_json_sanitizes_non_finite_floats() {
        use crate::bridge::schematic::ffi::Schematic;

        let mut schem = Schematic::create(b"nan86");
        schem
            .set_block_from_string(0, 0, 0, b"minecraft:rail[shape=north_south]")
            .unwrap();
        let mut sim = super::ffi::TickSimulation::from_schematic(
            &schem,
            super::ffi::TickSettleMode::InWorld,
            0,
            0,
            0,
            b"",
        )
        .unwrap();
        sim.sim.spawn_minecart(
            "minecraft:minecart".to_string(),
            [0.5, 0.0625, 0.5],
            [f64::NEG_INFINITY, f64::INFINITY, f64::NAN],
        );
        sim.sim.spawn_minecart(
            "minecraft:minecart".to_string(),
            [0.5, 0.0625, 0.5],
            [0.0, 0.25, -0.5],
        );

        let text = super::format_item_entities_json(&sim.sim);
        let parsed: serde_json::Value =
            serde_json::from_str(&text).unwrap_or_else(|e| panic!("invalid JSON: {e}\n{text}"));
        let carts = parsed["minecarts"].as_array().unwrap();
        let non_finite_vel = carts[0]["vel"].as_array().unwrap();
        assert_eq!(non_finite_vel[0].as_str(), Some("-Infinity"));
        assert_eq!(non_finite_vel[1].as_str(), Some("Infinity"));
        assert_eq!(non_finite_vel[2].as_str(), Some("NaN"));

        let finite_vel = carts[1]["vel"].as_array().unwrap();
        assert_eq!(finite_vel[0].as_f64(), Some(0.0));
        assert_eq!(finite_vel[1].as_f64(), Some(0.25));
        assert_eq!(finite_vel[2].as_f64(), Some(-0.5));
    }
}
