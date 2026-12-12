//! Small procedural models used by flat redstone builds.
use super::{add_cube_all, make_tex, solid_speckle, ResourcePackSource};
use serde_json::{json, Value};

pub(super) fn glass(rgb: [f32; 3]) -> Vec<u8> {
    make_tex(|x, y| {
        let edge = x == 0 || x == 15 || y == 0 || y == 15;
        let gloss = (x + y == 7 || x + y == 10) && x > 1 && y > 1;
        let a = if edge {
            204.
        } else if gloss {
            118.
        } else {
            52.
        };
        [rgb[0], rgb[1], rgb[2], a]
    })
}

fn model(pack: &mut ResourcePackSource, name: &str, parts: &[([u8; 3], [u8; 3], &str)]) -> Value {
    let mut textures = serde_json::Map::new();
    let mut elements = vec![];
    for (i, (a, b, tex)) in parts.iter().enumerate() {
        textures.insert(format!("p{i}"), json!(format!("minecraft:block/{tex}")));
        let mut faces = serde_json::Map::new();
        for side in ["up", "down", "east", "west", "north", "south"] {
            faces.insert(side.into(), json!({"texture":format!("#p{i}")}));
        }
        elements.push(json!({"from":a,"to":b,"faces":faces}));
    }
    let key = format!("minecraft:block/{name}");
    pack.add_model_json(
        &key,
        &json!({"textures":textures,"elements":elements}).to_string(),
    )
    .unwrap();
    json!({"model":key})
}

pub(super) fn register(pack: &mut ResourcePackSource) {
    add_cube_all(pack, "glass", glass([194., 229., 246.]));
    add_cube_all(
        pack,
        "mangrove_roots",
        make_tex(|x, y| {
            if (x + y * 3) % 11 < 2 || (x + 32 - y * 2) % 13 < 2 {
                [121., 82., 53., 255.]
            } else {
                [71., 57., 52., 96.]
            }
        }),
    );
    for (name, tint) in [
        ("copper_rail", [208., 117., 77.]),
        ("cherry_wood", [217., 159., 151.]),
        ("plate_stone", [80., 75., 83.]),
    ] {
        pack.add_texture(
            &format!("minecraft:block/{name}"),
            16,
            16,
            solid_speckle(tint, 9., 120),
        )
        .unwrap();
    }
    for (name, texture) in [
        ("cherry_pressure_plate", "cherry_wood"),
        ("polished_blackstone_pressure_plate", "plate_stone"),
        ("light_weighted_pressure_plate", "gold_block"),
        ("heavy_weighted_pressure_plate", "iron_block"),
        ("stone_pressure_plate", "stone"),
        ("oak_pressure_plate", "oak_planks"),
    ] {
        let pressed = model(
            pack,
            &format!("{name}_pressed"),
            &[([1, 0, 1], [15, 1, 15], texture)],
        );
        let raised = model(pack, name, &[([1, 0, 1], [15, 2, 15], texture)]);
        let mut variants = serde_json::Map::new();
        if name.contains("weighted") {
            variants.insert("power=0".into(), raised);
            for level in 1..16 {
                variants.insert(format!("power={level}"), pressed.clone());
            }
        } else {
            variants.insert("powered=false".into(), raised);
            variants.insert("powered=true".into(), pressed);
        }
        pack.add_blockstate_json(
            &format!("minecraft:{name}"),
            &json!({"variants":variants}).to_string(),
        )
        .unwrap();
    }
    let post = model(
        pack,
        "cherry_post",
        &[([6, 0, 6], [10, 16, 10], "cherry_wood")],
    );
    let arm = model(
        pack,
        "cherry_arm",
        &[
            ([7, 6, 0], [9, 9, 6], "cherry_wood"),
            ([7, 12, 0], [9, 15, 6], "cherry_wood"),
        ],
    );
    let mut parts = vec![json!({"apply":post})];
    for (rot, dir) in ["north", "east", "south", "west"].iter().enumerate() {
        let mut apply = arm.clone();
        apply["y"] = json!(rot * 90);
        parts.push(json!({"when":{(*dir):"true"},"apply":apply}));
    }
    pack.add_blockstate_json(
        "minecraft:cherry_fence",
        &json!({"multipart":parts}).to_string(),
    )
    .unwrap();
    let rail = model(
        pack,
        "detector_rail",
        &[
            ([3, 0, 2], [13, 1, 14], "plate_stone"),
            ([4, 1, 4], [12, 2, 12], "copper_rail"),
            ([2, 0, 0], [4, 2, 16], "iron_block"),
            ([12, 0, 0], [14, 2, 16], "iron_block"),
        ],
    );
    let mut east = rail.clone();
    east["y"] = json!(90);
    pack.add_blockstate_json(
        "minecraft:detector_rail",
        &json!({"variants":{"shape=east_west":east,"shape=north_south":rail}}).to_string(),
    )
    .unwrap();
}
