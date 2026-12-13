//! Compare the registry against the v0.16.0 role and routing predicates.
//! The previous guesses are frozen here only for migration review.
//! Run with `--features routing -- --nocapture` to print each changed ID.
use nucleation::{blockpedia, processing::BlockRole, BlockState};

fn contains_any(id: &str, names: &str) -> bool {
    names.split_whitespace().any(|s| id.contains(s))
}

fn difference(id: &str, property: &str, old: &str, new: &str) {
    if old != new {
        println!("role\t{property}\t{id}\t{old}\t{new}");
    }
}

fn changed(id: &str, property: &str, old: bool, new: bool) {
    difference(id, property, &old.to_string(), &new.to_string());
}

#[test]
fn material_roles_cover_the_registry() {
    let mut ids: Vec<_> = blockpedia::all_blocks().map(|b| b.id).collect();
    ids.sort_unstable();
    assert!(!ids.is_empty());
    for id in ids {
        let facts = blockpedia::get_block(id).unwrap();
        let name = id.strip_prefix("minecraft:").unwrap();
        let role = BlockRole::classify(&BlockState::new(id));
        assert!(role.known);
        assert_eq!(
            role.needs_support,
            facts.requires_support() || facts.has_gravity(),
            "{id}"
        );
        let old_support = contains_any(
            name,
            "torch flower fern sapling mushroom wheat carrot potato beetroot sugar_cane cactus \
             bamboo vine lily_pad seagrass kelp coral button lever sign banner rail tripwire \
             pressure_plate redstone_wire repeater comparator",
        );
        changed(name, "material_support", old_support, role.needs_support);
        let old_push = match name {
            "obsidian"
            | "crying_obsidian"
            | "reinforced_deepslate"
            | "moving_piston"
            | "piston_head" => "immovable",
            "slime_block" => "slime",
            "honey_block" => "honey",
            _ => "ordinary",
        };
        difference(name, "piston", old_push, &role.piston_class);
        // With mc-tick enabled the classifier already delegated to the engine.
        #[cfg(not(feature = "mc-tick"))]
        changed(
            name,
            "material_redstone",
            contains_any(
                name,
                "redstone repeater comparator piston observer lever button pressure_plate target \
                 tripwire dispenser dropper hopper crafter copper_bulb note_block jukebox barrel lectern",
            ),
            role.redstone_component,
        );
        #[cfg(feature = "routing")]
        compare_router(name, facts);
    }
}

#[cfg(feature = "routing")]
fn compare_router(name: &str, facts: &blockpedia::BlockFacts) {
    use nucleation::routing::{transport, wire};
    let id = facts.id;
    let old_glass = id.starts_with("minecraft:glass") || id.contains("stained_glass");
    let old_excluded = contains_any(
        name,
        "_slab redstone_wire repeater comparator redstone_torch redstone_wall_torch lever \
         slime_block honey_block _button _pressure_plate _stairs _fence _pane _door _sign \
         _wall _carpet _rail _trapdoor cutter",
    );
    let old_solid = !old_glass && !old_excluded && contains_any(
        name,
        "concrete lamp _wool planks terracotta stone deepslate cobble andesite diorite granite \
         bricks obsidian _log _block dirt _ore sandstone prismarine purpur basalt tuff calcite quartz",
    );
    let old_through = contains_any(
        name,
        "air redstone_wire repeater comparator redstone_torch redstone_wall_torch lever \
         button pressure_plate tripwire rail fence pane torch",
    );
    let conducts = transport::conducts(Some(id));
    let support = transport::sturdy(Some(id));
    assert_eq!(conducts, facts.redstone_conductor(), "{id}");
    assert_eq!(support, facts.physics().wire_support(), "{id}");
    assert_eq!(wire::caps_climb(id), conducts, "{id}");
    assert_eq!(wire::is_see_through(id), !conducts, "{id}");
    changed(name, "router_conducts", old_solid, conducts);
    changed(name, "router_support", old_solid || old_glass, support);
    changed(
        name,
        "router_through",
        old_through,
        wire::is_see_through(id),
    );
    changed(
        name,
        "router_cap",
        !old_through && !name.contains("glass"),
        wire::caps_climb(id),
    );
}
