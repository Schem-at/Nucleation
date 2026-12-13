//! Compare every block against the v0.16 filter decisions. The old spelling
//! rules live only in this test. Use --nocapture to review changes after a refresh.
use nucleation::blockpedia::{
    color::block_palettes::BlockFilter, get_block, get_block_families, get_enhanced_block_families,
    AllBlocks, BlockQuery, BLOCKS,
};
use std::collections::{HashMap, HashSet};

fn contains_any(id: &str, names: &str) -> bool {
    names.split_whitespace().any(|word| id.contains(word))
}

fn old_support(id: &str) -> bool {
    contains_any(
        id,
        "torch flower fern sapling wheat carrot potato beetroot sugar_cane cactus \
        bamboo vine lily_pad seagrass kelp button lever sign banner painting",
    ) || (id.contains("grass") && !id.contains("grass_block"))
        || (id.contains("mushroom") && !id.contains("mushroom_block"))
        || (id.contains("coral") && !id.contains("coral_block"))
}

// The old query, basic catalog and enhanced catalog used three different
// classifications. These are their reachable branches for block IDs.
fn old_family<'a>(name: &'a str, view: &str) -> &'a str {
    let groups = match view {
        "family" => "stairs slab wool concrete log planks leaves",
        "basic" => "stairs slab wool log planks leaves door fence wall",
        "enhanced" => "stairs slab wall fence fence_gate door trapdoor button pressure_plate \
            wood log planks leaves sapling wool carpet concrete concrete_powder terracotta glass glass_pane",
        _ => unreachable!(),
    };
    for group in groups.split_whitespace() {
        if name.ends_with(&format!("_{group}")) {
            return if view == "enhanced" && group == "log" {
                "wood"
            } else {
                group
            };
        }
    }
    if view == "basic" && name.contains("_wood") {
        return "wood";
    }
    if name.contains("stone") && !name.contains("redstone") {
        return if view == "enhanced" && name.contains("sandstone") {
            "sandstone"
        } else {
            "stone"
        };
    }
    if view == "family" && name.contains("glass") {
        return "glass";
    }
    if view == "enhanced" {
        for group in ["granite", "diorite", "andesite", "redstone"] {
            if name.contains(group) {
                return group;
            }
        }
        if name.ends_with("_ore") {
            return "ore";
        }
        if name.starts_with("raw_") {
            return "raw_materials";
        }
        if contains_any(name, "bread cake cookie") {
            return "food";
        }
    }
    name
}

fn ids(query: BlockQuery) -> HashSet<&'static str> {
    query.collect().into_iter().map(|b| b.id).collect()
}

fn by_id(groups: HashMap<String, Vec<String>>) -> HashMap<String, String> {
    let mut index = HashMap::new();
    for (family, ids) in groups {
        for id in ids {
            assert!(index.insert(id, family.clone()).is_none());
        }
    }
    assert_eq!(index.len(), BLOCKS.len());
    index
}

// Supply an earlier snapshot to include data changes as well as predicate
// changes in the migration ledger. Do not vendor a second copy of the data.
fn previous_geometry() -> HashMap<String, (bool, bool)> {
    let Some(dir) = std::env::var_os("NUCLEATION_PREVIOUS_BLOCKPEDIA") else {
        return HashMap::new();
    };
    let read = |name: &str| -> serde_json::Value {
        let file = std::fs::File::open(std::path::Path::new(&dir).join(name)).unwrap();
        serde_json::from_reader(flate2::read::GzDecoder::new(file)).unwrap()
    };
    let semantics = read("block_semantics.json.gz");
    read("prismarinejs_blocks.json.gz")
        .as_array()
        .unwrap()
        .iter()
        .map(|b| {
            let id = format!("minecraft:{}", b["name"].as_str().unwrap());
            let full = semantics[&id]["full_cube"].as_bool().unwrap();
            (id, (full, b["transparent"].as_bool().unwrap()))
        })
        .collect()
}

#[test]
fn palette_and_query_decisions_cover_the_catalog() {
    let previous = previous_geometry();
    let query = AllBlocks::new();
    let stable = ids(query.clone().exclude_falling());
    let free_standing = ids(query.clone().exclude_needs_support());
    let survival = ids(query.clone().survival_only());
    let glass = ids(query.clone().from_families(&["glass"]));
    let others = ids(query.exclude_families(&["glass"]));
    let basic = by_id(get_block_families());
    let enhanced = by_id(get_enhanced_block_families());

    let filters = [
        BlockFilter {
            exclude_falling: true,
            ..Default::default()
        },
        BlockFilter {
            exclude_needs_support: true,
            ..Default::default()
        },
        BlockFilter {
            survival_obtainable_only: true,
            ..Default::default()
        },
    ];
    let solid = BlockFilter::solid_blocks_only();
    let structural = BlockFilter::structural_blocks_only();
    let decorative = BlockFilter::decorative_blocks();
    let mut rows: Vec<_> = BLOCKS.values().copied().collect();
    rows.sort_by_key(|b| b.id);
    for b in rows {
        let id = b.id;
        let name = id.strip_prefix("minecraft:").unwrap_or(id);
        let old_falls = contains_any(id, "sand gravel anvil concrete_powder");
        let old_support = old_support(id);
        let old_survival = !contains_any(
            id,
            "barrier structure_void structure_block command_block \
            jigsaw debug_stick knowledge_book spawn_egg",
        );

        assert_eq!(stable.contains(id), !b.has_gravity(), "{id}");
        assert_eq!(free_standing.contains(id), !b.requires_support(), "{id}");
        assert_eq!(
            survival.contains(id),
            !(b.operator_only()
                || matches!(
                    b.kind(),
                    "minecraft:barrier" | "minecraft:light" | "minecraft:structure_void"
                )),
            "{id}"
        );
        for (filter, allowed) in filters.iter().zip([&stable, &free_standing, &survival]) {
            assert_eq!(filter.allows_block(b), allowed.contains(id), "{id}");
        }
        assert_eq!(glass.contains(id), b.is_glass(), "{id}");
        assert_eq!(others.contains(id), !b.is_glass(), "{id}");
        assert_eq!(basic[id], b.family(), "{id}");

        let decor = survival.contains(id) && stable.contains(id) && !b.has_block_entity;
        let full = decor && free_standing.contains(id) && b.full_cube && !b.transparent;
        assert_eq!(decorative.allows_block(b), decor, "{id}");
        assert_eq!(solid.allows_block(b), full, "{id}");
        assert_eq!(
            structural.allows_block(b),
            full && !b.is_light_source(),
            "{id}"
        );

        let (old_cube, old_transparent) = previous
            .get(id)
            .copied()
            .unwrap_or((b.full_cube, b.transparent));
        let old_decor = old_survival && !old_falls && !b.has_block_entity;
        let old_full = old_decor
            && !old_support
            && old_cube
            && !old_transparent
            && !contains_any(
                id,
                "_slab _stairs _fence _gate _wall _button _pressure_plate _door _trapdoor",
            );
        let old_struct =
            old_full && !b.is_light_source() && !contains_any(id, "glass water lava air");
        for (field, old, new) in [
            ("full_cube", old_cube, b.full_cube),
            ("transparent", old_transparent, b.transparent),
            ("gravity", old_falls, b.has_gravity()),
            ("support", old_support, b.requires_support()),
            ("survival", old_survival, survival.contains(id)),
            ("decorative", old_decor, decor),
            ("solid", old_full, full),
            ("structural", old_struct, structural.allows_block(b)),
        ] {
            if old != new {
                println!("palette\t{field}\t{name}\t{old}\t{new}");
            }
        }
        for (field, new) in [
            ("family", b.family()),
            ("basic", &basic[id]),
            ("enhanced", &enhanced[id]),
        ] {
            let old = old_family(name, field);
            if old != new {
                println!("palette\t{field}\t{name}\t{old}\t{new}");
            }
        }
    }
}

#[test]
fn facts_determine_families_and_support_even_for_misleading_names() {
    for (name, family) in [
        ("glass", "glass"),
        ("tinted_glass", "glass"),
        ("red_stained_glass", "glass"),
        ("glass_pane", "glass_pane"),
        ("red_stained_glass_pane", "glass_pane"),
        ("iron_bars", "iron_bars"),
        ("waxed_copper_bars", "waxed_copper_bars"),
        ("bamboo_planks", "planks"),
        ("warped_stem", "log"),
        ("oak_wood", "log"),
        ("red_concrete_stairs", "stairs"),
        ("stone_button", "button"),
    ] {
        assert_eq!(
            get_block(&format!("minecraft:{name}")).unwrap().family(),
            family,
            "{name}"
        );
    }
    for (id, expected) in [
        ("sand", true),
        ("sandstone", false),
        ("soul_sand", false),
        ("gravel", true),
        ("suspicious_gravel", true),
        ("dragon_egg", true),
    ] {
        assert_eq!(
            get_block(&format!("minecraft:{id}")).unwrap().has_gravity(),
            expected,
            "{id}"
        );
    }
    for (id, expected) in [
        ("torch", true),
        ("bamboo_planks", false),
        ("bamboo_block", false),
        ("stone", false),
    ] {
        assert_eq!(
            get_block(&format!("minecraft:{id}"))
                .unwrap()
                .requires_support(),
            expected,
            "{id}"
        );
    }
    let mut alias = get_block("minecraft:stone").unwrap().clone();
    alias.id = "minecraft:glass_with_sand_and_torch_stairs";
    assert_eq!(alias.family(), "stone");
    assert!(BlockFilter::solid_blocks_only().exclude_patterns.is_empty());
    assert!(BlockFilter::structural_blocks_only()
        .exclude_patterns
        .is_empty());
}
