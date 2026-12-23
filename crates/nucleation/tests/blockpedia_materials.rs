use nucleation::blockpedia::{materials, materials_json, placement_items};
use nucleation::{BlockState, UniversalSchematic};
use std::collections::BTreeMap;

fn place(s: &mut UniversalSchematic, layer: &str, x: i32, state: &str) {
    s.set_block_in_region(
        layer,
        x,
        0,
        0,
        &BlockState::from_block_string(state).unwrap(),
    );
}

#[test]
fn material_items_are_aggregated_before_rounding_stacks() {
    let mut s = UniversalSchematic::new("materials".into());
    for x in 0..32 {
        place(&mut s, "Main", x, "minecraft:oak_slab[type=double]");
    }
    place(&mut s, "other", 32, "minecraft:oak_slab[type=top]");
    for x in 33..50 {
        place(&mut s, "other", x, "minecraft:oak_wall_sign[facing=north]");
    }
    place(&mut s, "other", 50, "minecraft:redstone_wire[power=7]");
    place(
        &mut s,
        "other",
        51,
        "minecraft:redstone_wall_torch[facing=east]",
    );
    place(&mut s, "other", 52, "minecraft:redstone_torch");
    place(&mut s, "other", 53, "minecraft:oak_door[half=lower]");
    place(&mut s, "other", 54, "minecraft:oak_door[half=upper]");
    place(&mut s, "other", 55, "minecraft:piston_head");

    let rows = materials(&s);
    let actual: Vec<_> = rows
        .iter()
        .map(|r| (r.item, r.count, r.stack_size, r.stacks))
        .collect();
    assert_eq!(
        actual,
        [
            ("minecraft:oak_slab", 65, 64, 2),
            ("minecraft:oak_sign", 17, 16, 2),
            ("minecraft:redstone_torch", 2, 64, 1),
            ("minecraft:oak_door", 1, 64, 1),
            ("minecraft:redstone", 1, 64, 1),
        ]
    );
    assert_eq!(rows[1].facts.unwrap().id, "minecraft:oak_sign");
    assert_eq!(rows[4].facts.unwrap().id, "minecraft:redstone_wire");

    let json: serde_json::Value = serde_json::from_str(&materials_json(&s)).unwrap();
    assert_eq!(json[1]["item"], "minecraft:oak_sign");
    assert_eq!(json[1]["count"], 17);
    assert_eq!(json[1]["stack_size"], 16);
    assert_eq!(json[1]["stacks"], 2);
    assert_eq!(json[1]["facts"]["id"], "minecraft:oak_sign");
    assert_eq!(json[4]["facts"]["id"], "minecraft:redstone_wire");
}

#[test]
fn wiring_items_have_representative_blocks_in_rust_and_json() {
    let mut s = UniversalSchematic::new("wiring".into());
    place(&mut s, "Main", 0, "minecraft:tripwire");
    place(&mut s, "Main", 1, "minecraft:redstone_wire");
    let rows = materials(&s);
    let json: serde_json::Value = serde_json::from_str(&materials_json(&s)).unwrap();
    assert_eq!(rows.len(), 2);
    for (i, (item, block)) in [
        ("minecraft:redstone", "minecraft:redstone_wire"),
        ("minecraft:string", "minecraft:tripwire"),
    ]
    .into_iter()
    .enumerate()
    {
        assert_eq!(rows[i].item, item);
        assert_eq!(rows[i].facts.unwrap().id, block);
        assert_eq!(json[i]["item"], item);
        assert_eq!(json[i]["facts"]["id"], block);
    }
}

#[test]
fn materials_match_visible_blocks_including_air_masks_and_different_palettes() {
    let mut s = UniversalSchematic::new("overlap".into());
    s.ensure_bounds((-16, -1, -1), (16, 1, 1));
    // Lower layers are inserted first. The named layers overlap each
    // other and the default layer. Their palette indices are unrelated.
    for x in -6..=6 {
        place(&mut s, "zeta", x, "minecraft:stone");
    }
    for x in -4..=0 {
        place(&mut s, "beta", x, "minecraft:gold_block");
    }
    for x in -2..=2 {
        place(&mut s, "alpha", x, "minecraft:oak_slab[type=double]");
    }
    place(&mut s, "Main", 1, "minecraft:dirt");
    place(&mut s, "Main", 3, "minecraft:obsidian");
    // An unused palette entry must contribute nothing.
    place(&mut s, "Main", 3, "minecraft:glass");
    place(&mut s, "zeta", 0, "minecraft:diamond_block");
    s.set_block_in_region("zeta", 1, 1, 0, &BlockState::new("minecraft:stone"));

    let mut expected = BTreeMap::new();
    for y in -1..=1 {
        for x in -16..=16 {
            if let Some(state) = s.get_block(x, y, 0) {
                for part in placement_items(state) {
                    *expected.entry(part.item).or_insert(0u64) += u64::from(part.count);
                }
            }
        }
    }
    let actual: BTreeMap<_, _> = materials(&s)
        .into_iter()
        .map(|r| (r.item, r.count))
        .collect();
    assert_eq!(actual, expected);
    assert_eq!(actual["minecraft:oak_slab"], 6);
    assert_eq!(actual["minecraft:stone"], 6);
    assert!(!actual.contains_key("minecraft:diamond_block"));
    assert!(!actual.contains_key("minecraft:obsidian"));
}

#[test]
fn distant_regions_do_not_require_a_merged_volume() {
    let mut s = UniversalSchematic::new("sparse".into());
    assert!(materials(&s).is_empty());
    for (name, x) in [("left", -20_000_000), ("right", 20_000_000)] {
        s.set_block_in_region(name, x, 0, x, &BlockState::new("minecraft:stone"));
    }
    let rows = materials(&s);
    assert_eq!(rows.len(), 1);
    assert_eq!((rows[0].item, rows[0].count), ("minecraft:stone", 2));
}
