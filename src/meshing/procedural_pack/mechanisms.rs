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
    pane(pack, "glass");
    containers(pack);
    let wall = model(pack, "wall_core", &[([4, 0, 4], [12, 16, 12], "stone")]);
    let low = model(pack, "wall_low", &[([5, 0, 0], [11, 13, 8], "stone")]);
    let tall = model(pack, "wall_tall", &[([5, 0, 0], [11, 16, 8], "stone")]);
    connected(
        pack,
        "cobblestone_wall",
        json!({"when":{"up":"true"},"apply":wall}),
        &[("low", low), ("tall", tall)],
    );
    add_cube_all(pack, "soul_sand", solid_speckle([96., 68., 59.], 25., 128));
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
        let id = format!("minecraft:{name}");
        if let Some(levels) =
            crate::blockpedia::get_block(&id).and_then(|f| f.get_property_values("power"))
        {
            for level in levels {
                let model = if level == "0" { &raised } else { &pressed };
                variants.insert(format!("power={level}"), model.clone());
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

fn connected(pack: &mut ResourcePackSource, name: &str, core: Value, arms: &[(&str, Value)]) {
    let mut parts = vec![core];
    for (rot, dir) in ["north", "east", "south", "west"].iter().enumerate() {
        for (property, arm) in arms {
            let mut apply = arm.clone();
            apply["y"] = json!(rot * 90);
            parts.push(json!({"when":{(*dir):property},"apply":apply}));
        }
    }
    pack.add_blockstate_json(
        &format!("minecraft:{name}"),
        &json!({"multipart":parts}).to_string(),
    )
    .unwrap();
}

pub(super) fn pane(pack: &mut ResourcePackSource, glass: &str) {
    let name = format!("{glass}_pane");
    let core = model(pack, &name, &[([7, 0, 7], [9, 16, 9], glass)]);
    let arm = model(
        pack,
        &format!("{name}_arm"),
        &[([7, 0, 0], [9, 16, 7], glass)],
    );
    connected(pack, &name, json!({"apply":core}), &[("true", arm)]);
}

fn containers(pack: &mut ResourcePackSource) {
    // Chests have a dedicated entity atlas in the mesher. Draw our own
    // wood grain and a contrasting latch at the expected atlas size.
    let mut atlas = Vec::with_capacity(64 * 64 * 4);
    for y in 0..64 {
        for x in 0..64 {
            let rgb = if x < 8 && y < 5 {
                [186, 191, 187]
            } else if (y + 2) % 14 == 0 || x % 14 == 0 {
                [83, 53, 36]
            } else {
                [163 + ((x * 5 + y * 7) % 19) as u8, 104, 50]
            };
            atlas.extend_from_slice(&[rgb[0], rgb[1], rgb[2], 255]);
        }
    }
    pack.add_texture("minecraft:entity/chest/normal", 64, 64, atlas)
        .unwrap();
    add_cube_all(pack, "chest", solid_speckle([176., 113., 54.], 12., 121));
    add_cube_all(
        pack,
        "jukebox",
        make_tex(|x, y| {
            if x == 0 || x == 15 || y == 0 || y == 15 || (y == 3 && (3..13).contains(&x)) {
                [57., 35., 32., 255.]
            } else if (x + y) % 2 == 0 {
                [140., 80., 56., 255.]
            } else {
                [109., 63., 44., 255.]
            }
        }),
    );
    let wood = "oak_planks";
    let dark = "plate_stone";
    let composter = model(
        pack,
        "composter",
        &[
            ([0, 0, 0], [16, 2, 16], wood),
            ([0, 2, 0], [16, 16, 2], wood),
            ([0, 2, 14], [16, 16, 16], wood),
            ([0, 2, 2], [2, 16, 14], wood),
            ([14, 2, 2], [16, 16, 14], wood),
        ],
    );
    let anvil = model(
        pack,
        "anvil",
        &[
            ([2, 0, 2], [14, 4, 14], dark),
            ([5, 4, 3], [11, 10, 13], dark),
            ([3, 10, 0], [13, 16, 16], dark),
        ],
    );
    let mut across = anvil.clone();
    across["y"] = json!(90);
    pack.add_blockstate_json(
        "minecraft:anvil",
        &json!({"variants":{
            "facing=north":anvil,"facing=south":anvil,"facing=east":across,"facing=west":across
        }})
        .to_string(),
    )
    .unwrap();
    pack.add_blockstate_json(
        "minecraft:composter",
        &json!({"variants":{"":composter}}).to_string(),
    )
    .unwrap();
    let wire = model(pack, "tripwire", &[([7, 1, 7], [8, 2, 8], "iron_block")]);
    let strand = model(
        pack,
        "tripwire_arm",
        &[([7, 1, 0], [8, 2, 7], "iron_block")],
    );
    connected(pack, "tripwire", json!({"apply":wire}), &[("true", strand)]);
}
