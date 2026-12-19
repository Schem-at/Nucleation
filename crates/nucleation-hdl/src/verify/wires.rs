//! Resolve the visible connections of generated wires without firing a clock.
use crate::pla::Build;
use mc_tick::{
    wire::{connection_state, WireWorld},
    BehaviourTable, Bounds, Pos, StateId, StateRegistry, World,
};

/// Apply vanilla connection rules to labeled dust. Power levels, isolated
/// dots and non-wire states are preserved. Only a local neighborhood is
/// needed, even for distant modules in a sparse layout.
pub fn resolve_wire_shapes(build: &mut Build) -> Result<(), String> {
    if build.labels.is_empty() {
        return Ok(());
    }
    let mut registry = StateRegistry::new();
    let mut states = std::collections::HashMap::new();
    for state in build.cells.values() {
        if !states.contains_key(state.as_str()) {
            let id = registry
                .intern(state)
                .map_err(|e| format!("wire palette: {e:?}"))?;
            states.insert(state.as_str(), id);
        }
    }
    mc_tick::intern_companions(&mut registry);
    let rules = mc_tick::register_all(&mut registry, &mut BehaviourTable::new());
    let mut world = World::new(Bounds::new(Pos::new(-1, -1, -1), Pos::new(1, 1, 1)));
    let origin = Pos::new(0, 0, 0);
    let mut edits = Vec::new();
    for &p @ (x, y, z) in build.labels.keys() {
        let Some(state) = build.cells.get(&p) else {
            continue;
        };
        if !state.starts_with("minecraft:redstone_wire[") {
            continue;
        }
        for (dx, dz) in [(0, 0), (-1, 0), (1, 0), (0, -1), (0, 1)] {
            for dy in -1..=1 {
                let q = (
                    x.saturating_add(dx),
                    y.saturating_add(dy),
                    z.saturating_add(dz),
                );
                let id = build
                    .cells
                    .get(&q)
                    .map(|s| states[s.as_str()])
                    .unwrap_or(StateId::AIR);
                world.set(Pos::new(dx, dy, dz), id);
            }
        }
        let Some((power, current)) = rules.wire_shape(&world, origin) else {
            continue;
        };
        let sides = connection_state(&rules, &world, origin, current);
        if current != sides {
            let descriptor = rules
                .wire_with_shape(power, sides)
                .and_then(|id| registry.descriptor(id))
                .ok_or_else(|| format!("missing wire shape at {p:?}"))?;
            edits.push((p, descriptor.to_owned()));
        }
    }
    build.cells.extend(edits);
    Ok(())
}
