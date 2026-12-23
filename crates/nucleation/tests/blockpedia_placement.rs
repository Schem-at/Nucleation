//! Check the generated tables in both the standalone and tick-backed builds.
use flate2::read::GzDecoder;
use nucleation::blockpedia::{
    all_blocks, block_for_item, facts_json::block_facts_json, get_item, item_max_stack_size,
    placement_items, placement_rules, ItemCount,
};
use nucleation::BlockState;
use serde_json::Value;

fn snapshot() -> Value {
    let bytes = include_bytes!("../data/blockpedia/placement.json.gz");
    serde_json::from_reader(GzDecoder::new(&bytes[..])).unwrap()
}

#[test]
fn registered_items_agree_with_the_tick_engine() {
    let catalog = snapshot();
    let items = catalog["items"].as_object().unwrap();
    for (id, raw) in items {
        let facts = get_item(id).unwrap();
        assert_eq!(facts.id, id);
        assert_eq!(facts.block_id, raw["block_id"].as_str(), "{id}");
        assert_eq!(
            facts.stack_size,
            raw["stack_size"].as_u64().unwrap() as u32,
            "{id}"
        );
        assert_eq!(item_max_stack_size(id), Some(facts.stack_size));
        assert_eq!(
            u32::from(mc_tick::vanilla::max_stack(id)),
            facts.stack_size,
            "{id}"
        );
        assert_eq!(block_for_item(id).map(|b| b.id), facts.block_id, "{id}");
    }
    assert_eq!(item_max_stack_size("oak_sign"), Some(16));
    assert_eq!(item_max_stack_size("white_bed"), Some(1));
    assert_eq!(item_max_stack_size("redstone"), Some(64));
    assert_eq!(item_max_stack_size("other:oak_sign"), None);
    assert!(block_for_item("diamond").is_none());
    println!("Checked {} registered items", items.len());
}

// Evaluate the uncompiled Java export independently, including the fallback
// property value when a schematic omits a property.
fn quantity(state: &BlockState, spec: &Value) -> u32 {
    match spec["kind"].as_str().unwrap() {
        "fixed" => spec["count"].as_u64().unwrap() as u32,
        "property" => {
            let value = state
                .get_property(spec["property"].as_str().unwrap())
                .map(|v| v.as_str())
                .unwrap_or_else(|| spec["fallback"].as_str().unwrap());
            spec["values"][value].as_u64().unwrap() as u32
        }
        "faces" => spec["properties"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|key| {
                state
                    .get_property(key.as_str().unwrap())
                    .is_some_and(|v| v == "true")
            })
            .count()
            .max(1) as u32,
        _ => panic!("unrecognized quantity for {state}"),
    }
}

#[test]
fn compiled_placement_matches_every_exported_block_and_state() {
    let catalog = snapshot();
    let raw = catalog["blocks"].as_object().unwrap();
    let mut checked = 0;
    assert_eq!(all_blocks().count(), raw.len());
    for block in all_blocks() {
        let rules = raw[block.id].as_array().unwrap();
        assert_eq!(block.items, placement_rules(block.id).unwrap());
        assert_eq!(block.items.len(), rules.len());
        assert_eq!(block.item, rules.first().and_then(|r| r["item"].as_str()));
        assert_eq!(block.stack_size, block.item.and_then(item_max_stack_size));
        assert_eq!(
            block.item_count,
            block
                .items
                .first()
                .map_or(ItemCount::Fixed(0), |r| r.item_count)
        );
        for r in block.items {
            assert!(
                block_for_item(r.item).is_some(),
                "missing representative for {}",
                r.item
            );
        }
        let empty = BlockState::new(block.id);
        let mut states = vec![empty.clone()];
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
        checked += states.len();
        for state in states.iter().chain([&empty]) {
            let expected: Vec<_> = rules
                .iter()
                .filter_map(|rule| {
                    let n = quantity(state, &rule["item_count"]);
                    let id = rule["item"].as_str().unwrap();
                    let size = catalog["items"][id]["stack_size"].as_u64().unwrap() as u32;
                    (n != 0).then_some((id, n, size))
                })
                .collect();
            let actual: Vec<_> = placement_items(state)
                .into_iter()
                .map(|r| (r.item, r.count, r.stack_size))
                .collect();
            assert_eq!(actual, expected, "{state}");
        }
    }
    println!("Checked {} block IDs and {checked} states", raw.len());
}

#[test]
fn placement_is_distinct_from_drops_and_generated_parts() {
    for (state, item, n) in [
        ("redstone_wire[power=15]", "redstone", 1),
        ("tripwire", "string", 1),
        ("wall_torch", "torch", 1),
        ("wheat[age=7]", "wheat_seeds", 1),
        ("redstone_ore", "redstone_ore", 1),
        ("piston[extended=true]", "piston", 1),
        ("oak_slab[type=bottom]", "oak_slab", 1),
        ("oak_slab[type=double]", "oak_slab", 2),
        ("oak_trapdoor[half=top]", "oak_trapdoor", 1),
        ("oak_stairs[half=top]", "oak_stairs", 1),
        ("oak_door[half=lower]", "oak_door", 1),
        ("sunflower[half=lower]", "sunflower", 1),
        ("tall_seagrass[half=lower]", "seagrass", 1),
        ("white_bed[part=head]", "white_bed", 1),
        ("orange_candle[candles=3]", "orange_candle", 3),
        ("sea_pickle[pickles=4]", "sea_pickle", 4),
        ("turtle_egg[eggs=2,hatch=1]", "turtle_egg", 2),
        ("snow[layers=7]", "snow", 7),
        ("pink_petals[flower_amount=3]", "pink_petals", 3),
        ("vine[north=true,east=true]", "vine", 2),
        ("water[level=0]", "water_bucket", 1),
    ] {
        let block = BlockState::from_block_string(&format!("minecraft:{state}")).unwrap();
        let cost = placement_items(&block);
        assert_eq!(cost.len(), 1, "{state}");
        assert_eq!(cost[0].item, format!("minecraft:{item}"), "{state}");
        assert_eq!(cost[0].count, n, "{state}");
    }
    for state in [
        "air",
        "piston_head",
        "moving_piston",
        "fire",
        "soul_fire",
        "nether_portal",
        "end_portal",
        "oak_door[half=upper]",
        "white_bed[part=foot]",
        "sunflower[half=upper]",
        "tall_seagrass[half=upper]",
        "water[level=1]",
    ] {
        let block = BlockState::from_block_string(&format!("minecraft:{state}")).unwrap();
        assert!(placement_rules(block.get_name()).is_some());
        assert!(placement_items(&block).is_empty(), "{state}");
    }
    assert!(placement_rules("other:oak_slab").is_none());
    assert!(placement_items(&BlockState::new("other:oak_slab")).is_empty());
}

#[test]
fn compound_placements_and_json_expose_ingredients_and_quantity_rules() {
    for (id, items) in [
        (
            "minecraft:potted_cactus",
            ["minecraft:cactus", "minecraft:flower_pot"],
        ),
        (
            "minecraft:candle_cake",
            ["minecraft:cake", "minecraft:candle"],
        ),
    ] {
        let parts = placement_items(&BlockState::new(id));
        assert_eq!(parts.iter().map(|p| p.item).collect::<Vec<_>>(), items);
        assert!(parts.iter().all(|p| p.count == 1));
        let json: Value = serde_json::from_str(&block_facts_json(id).unwrap()).unwrap();
        assert_eq!(json["item"], items[0]);
        assert_eq!(json["items"][1]["item"], items[1]);
    }
    let slab: Value = serde_json::from_str(&block_facts_json("oak_slab").unwrap()).unwrap();
    assert_eq!(slab["item_count"]["property"], "type");
    assert_eq!(slab["item_count"]["values"]["double"], 2);
    assert_eq!(slab["stack_size"], 64);
    let head: Value = serde_json::from_str(&block_facts_json("piston_head").unwrap()).unwrap();
    assert!(head["item"].is_null());
    assert_eq!(head["item_count"]["count"], 0);
    assert!(head["items"].as_array().unwrap().is_empty());
}
