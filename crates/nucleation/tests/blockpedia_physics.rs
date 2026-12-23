//! Cross-check the offline table against the tick engine, and optionally
//! against the external Java door shape records. No world data is needed.
use mc_tick::{vanilla, StateRegistry};
use nucleation::{blockpedia, BlockState, UniversalSchematic};

// Frozen v0.16 behaviour, deliberately confined to the migration test.
fn old_opaque(name: &str) -> bool {
    !matches!(
        name,
        "minecraft:air"
            | "minecraft:cave_air"
            | "minecraft:void_air"
            | "minecraft:redstone_wire"
            | "minecraft:repeater"
            | "minecraft:comparator"
            | "minecraft:lever"
            | "minecraft:hopper"
    ) && ![
        "glass",
        "slab",
        "stairs",
        "fence",
        "wall",
        "iron_bars",
        "door",
        "trapdoor",
        "torch",
        "button",
        "pressure_plate",
        "sign",
    ]
    .iter()
    .any(|part| name.contains(part))
}

#[test]
fn compare_every_default_with_the_old_wire_blocker() {
    let mut blocks = blockpedia::all_blocks().collect::<Vec<_>>();
    blocks.sort_unstable_by_key(|b| b.id);
    let mut changed = [0, 0];
    for block in &blocks {
        let was = old_opaque(block.id);
        let state = BlockState::new(block.id);
        let now = state.physics().unwrap().redstone_conductor();
        assert_eq!(
            blockpedia::physics::is_air(block.id),
            block.physics().is_air()
        );
        assert_eq!(now, block.redstone_conductor(), "{}", block.id);
        assert_eq!(block.full_cube, block.physics().full_cube(), "{}", block.id);
        assert_eq!(block.transparent, !block.can_occlude(), "{}", block.id);
        assert_eq!(
            block.has_block_entity,
            block.physics().has_block_entity(),
            "{}",
            block.id
        );
        let explicit = state.with_properties(
            block
                .default_state
                .iter()
                .map(|&(k, v)| (k.into(), v.into()))
                .collect(),
        );
        assert_eq!(
            explicit.physics().unwrap().redstone_conductor(),
            now,
            "{}",
            block.id
        );
        let old_connects = matches!(
            block.id,
            "minecraft:redstone_wire"
                | "minecraft:repeater"
                | "minecraft:comparator"
                | "minecraft:observer"
                | "minecraft:target"
        );
        let sides = ["north", "south", "west", "east"];
        let before = if old_connects { "all" } else { "none" };
        let connections = sides
            .into_iter()
            .filter(|d| block.physics().wire_connects(d))
            .collect::<Vec<_>>();
        let after = match connections.len() {
            0 => "none".to_owned(),
            4 => "all".to_owned(),
            _ => connections.join("+"),
        };
        if before != after {
            println!("wire_faces\t{}\t{before}\t{after}", block.id);
        }
        if was != now {
            changed[now as usize] += 1;
            println!("opaque\t{}\t{was}\t{now}", block.id);
        }
    }
    println!(
        "Compared {} blocks. Lost {} and gained {} conductors.",
        blocks.len(),
        changed[0],
        changed[1]
    );
    assert!(!blocks.is_empty());
    // Pin the reviewed migration for this snapshot without blocking future versions.
    if include_str!("../data/blockpedia/DATA_VERSION").trim() == "26.3" {
        assert_eq!(blocks.len(), 1286);
        assert_eq!(changed, [416, 0]);
    }
}

#[test]
fn conductor_and_collision_match_tick_for_every_state() {
    // This uses mc-tick as a dev dependency even in a minimal build, so it
    // exercises both the standalone and workspace consumers of the data.
    let mut registry = StateRegistry::new();
    let mut rows = Vec::new();
    for block in blockpedia::all_blocks() {
        let mut states = vec![BlockState::new(block.id)];
        for &(prop, values) in block.properties {
            states = states
                .into_iter()
                .flat_map(|s| {
                    values
                        .iter()
                        .map(move |&v| s.clone().with_property(prop, v))
                })
                .collect();
        }
        for state in states {
            let text = state.to_string();
            let p = state.physics().unwrap();
            let id = registry.intern(&text).unwrap();
            assert_eq!(
                vanilla::is_collision_full_cube(&text),
                p.collision_full_cube(),
                "{text}"
            );
            if std::env::var_os("NUCLEATION_PRINT_PHYSICS").is_some() {
                println!(
                    "state\t{text}\t{}\t{}\t{}\t{}\t{}\t{}\t{}",
                    p.redstone_conductor(),
                    p.collision_full_cube(),
                    p.requires_support(),
                    p.sturdy_up(),
                    p.wire_support(),
                    p.full_cube(),
                    p.transparent()
                );
            }
            rows.push((id, text, p.redstone_conductor()));
        }
    }
    let (_, conductors) = vanilla::rail_tables(&registry);
    assert_eq!(conductors.len(), rows.len());
    println!("Checked {} states", rows.len());
    for (id, text, expected) in rows {
        assert_eq!(conductors[id.raw() as usize], expected, "{text}");
    }
}

#[test]
fn java_door_conductors() {
    let Some(path) = std::env::var_os("NUCLEATION_JAVA_SHAPES") else {
        return;
    };
    let mut seen = 0;
    for dir in std::fs::read_dir(path).unwrap() {
        let path = dir.unwrap().path().join("aabbs.json");
        if !path.is_file() {
            continue;
        }
        let records: serde_json::Map<String, serde_json::Value> =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        for (text, row) in records {
            let state = BlockState::from_block_string(&text).unwrap();
            assert_eq!(
                state.physics().unwrap().redstone_conductor(),
                row["conductor"].as_bool().unwrap(),
                "{path:?} {text}"
            );
            seen += 1;
        }
    }
    assert!(seen > 0, "no aabbs.json records found");
    println!("Checked {seen} Java shape records");
}

#[test]
fn conductor_is_not_render_opacity_or_shape_alone() {
    for (text, expected) in [
        ("stone", true),
        ("soul_sand", true),
        ("glass", false),
        ("tinted_glass", false),
        ("sea_lantern", false),
        ("observer", false),
        ("redstone_block", false),
        ("piston", false),
        ("oak_stairs[half=top,shape=straight]", false),
        ("oak_slab[type=bottom]", false),
        ("oak_slab[type=top]", false),
        ("minecraft:oak_slab[waterlogged=false,type=double]", true),
        ("copper_bulb[lit=true]", false),
        ("packed_ice", true),
    ] {
        assert_eq!(
            blockpedia::physics::descriptor(text)
                .unwrap()
                .redstone_conductor(),
            expected,
            "{text}"
        );
    }
    assert!(blockpedia::physics::descriptor("other:glass_slab").is_none());
}

// A wire to the north prevents the straight-line completion rule from
// masking a blocked path to the east.
fn east(above: &str, side: &str, step: i32) -> String {
    let mut s = UniversalSchematic::new("wire test".into());
    for (x, y, z, state) in [
        (1, 1, 1, "minecraft:redstone_wire[power=7]"),
        (1, 1, 0, "minecraft:redstone_wire"),
        (1, 2, 1, above),
        (2, 1, 1, side),
    ] {
        s.set_block(x, y, z, &BlockState::from_block_string(state).unwrap());
    }
    if step != 0 {
        s.set_block(2, 1 + step, 1, &BlockState::new("minecraft:redstone_wire"));
    }
    s.fix_redstone_connectivity();
    let wire = s.get_block(1, 1, 1).unwrap();
    assert_eq!(wire.get_property("power").unwrap(), "7");
    wire.get_property("east").unwrap().to_string()
}

#[test]
fn wire_repair_uses_measured_faces_steps_and_direction() {
    let air = "minecraft:air";
    assert_eq!(east("minecraft:observer", "minecraft:stone", 1), "up");
    assert_eq!(east("minecraft:soul_sand", "minecraft:stone", 1), "none");
    assert_eq!(
        east("minecraft:oak_slab[type=double]", "minecraft:stone", 1),
        "none"
    );
    assert_eq!(east(air, "minecraft:oak_slab[type=top]", 1), "side");
    assert_eq!(east(air, "minecraft:oak_slab[type=bottom]", 1), "none");
    assert_eq!(east(air, "minecraft:oak_slab[type=double]", 1), "up");
    assert_eq!(east(air, "minecraft:glass", -1), "side");
    assert_eq!(east(air, "minecraft:packed_ice", -1), "none");
    assert_eq!(east(air, "minecraft:repeater[facing=north]", 0), "none");
    assert_eq!(east(air, "minecraft:repeater[facing=east]", 0), "side");
    assert_eq!(east(air, "minecraft:observer[facing=west]", 0), "none");
    assert_eq!(east(air, "minecraft:observer[facing=east]", 0), "side");
    assert_eq!(east(air, "custom:glass_slab", -1), "none");
}

#[test]
fn refreshed_catalog_and_java_defaults_agree() {
    let bytes = include_bytes!("../data/blockpedia/prismarinejs_blocks.json.gz");
    let rows: Vec<serde_json::Value> =
        serde_json::from_reader(flate2::read::GzDecoder::new(&bytes[..])).unwrap();
    assert_eq!(rows.len(), blockpedia::all_blocks().count());
    for row in rows {
        let name = row["name"].as_str().unwrap();
        let id = format!("minecraft:{name}");
        let facts = blockpedia::get_block(&id).unwrap();
        let state = facts.physics();
        assert_eq!(
            row["hardness"].as_f64().unwrap() as f32,
            state.destroy_speed(),
            "{id}"
        );
        assert_eq!(
            row["resistance"].as_f64().unwrap() as f32,
            state.blast_resistance(),
            "{id}"
        );
        assert_eq!(row["emitLight"], facts.emit_light, "{id}");
        assert_eq!(facts.kind(), state.kind(), "{id}");
        for tag in facts.tags {
            assert!(state.has_tag(tag), "{id} missing {tag}");
        }
    }
}

#[test]
fn new_classes_keep_measured_facts_without_inheriting_an_unverified_handler() {
    if include_str!("../data/blockpedia/DATA_VERSION").trim() != "26.3" {
        return;
    }
    let mut registry = StateRegistry::new();
    let mut table = mc_tick::BehaviourTable::new();
    let names = ["minecraft:shelf_mushroom", "minecraft:straw_bed"];
    for name in names {
        let p = blockpedia::physics::descriptor(name).unwrap();
        assert_eq!(p.kind(), "nucleation:unknown");
        assert!(!p.redstone_conductor());
        registry.intern(name).unwrap();
    }
    vanilla::register_all(&mut registry, &mut table);
    for name in names {
        assert!(!table.is_registered(registry.get(name).unwrap()), "{name}");
    }
}

#[test]
fn rendered_cubes_and_transparency_follow_java_state_geometry() {
    for (text, full_cube, transparent) in [
        ("piston", true, false),
        ("sticky_piston[extended=false]", true, false),
        ("piston[extended=true]", false, false),
        ("sticky_piston[extended=true]", false, false),
        ("glass", true, true),
        ("honey_block", true, true),
        ("barrier", false, true),
        ("soul_sand", true, false),
        ("cactus", false, false),
        ("vine", false, true),
        ("chiseled_bookshelf", true, false),
        ("shulker_box", true, true),
        ("oak_slab[type=top]", false, false),
        ("oak_slab[type=double]", true, false),
        ("snow[layers=8]", true, false),
        ("poplar_fence", false, false),
        ("poplar_fence_gate", false, false),
        ("poplar_shelf", false, false),
    ] {
        let state = blockpedia::physics::descriptor(text).unwrap();
        assert_eq!(state.full_cube(), full_cube, "{text}");
        assert_eq!(state.transparent(), transparent, "{text}");
    }
    for id in ["minecraft:piston", "minecraft:sticky_piston"] {
        let f = blockpedia::get_block(id).unwrap();
        assert!(f.full_cube && !f.transparent);
        assert!(!f.redstone_conductor());
    }
}
