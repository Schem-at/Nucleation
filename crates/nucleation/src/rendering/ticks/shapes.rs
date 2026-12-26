//! Original markers for entities without a model. Size follows the live body,
//! with the feet at the measured position and all motion applied by the renderer.

use crate::{
    meshing::{MeshConfig, MeshOutput, ResourcePackSource},
    UniversalSchematic,
};
use serde_json::json;

// The mesher draws a checkerboard for a model whose texture is missing.
// Select the marker before meshing that model. A nonempty mesh alone does
// not mean a resource pack contains an entity texture.
pub(super) fn has_model(pack: &ResourcePackSource, kind: &str) -> bool {
    let name = kind.strip_prefix("minecraft:").unwrap_or(kind);
    let path = match name {
        "armor_stand" => "armorstand/wood",
        "wither_skeleton" => "skeleton/wither_skeleton",
        "zombified_piglin" => "piglin/zombified_piglin",
        k if k.ends_with("minecart") => "minecart",
        other => other,
    };
    [
        format!("minecraft:entity/{path}"),
        format!("minecraft:entity/{path}/{path}"),
    ]
    .iter()
    .any(|key| pack.get_texture_info(key).is_some())
}

pub(super) fn proxy(kind: &str, size: [f64; 3], feet: [f64; 3]) -> Result<MeshOutput, String> {
    let mut pack = ResourcePackSource::from_resource_pack(Default::default());
    let palette: [[u8; 3]; 7] = [
        [40, 58, 77],
        [117, 152, 171],
        [221, 233, 236],
        [249, 165, 75],
        [46, 184, 167],
        [130, 115, 190],
        [236, 102, 90],
    ];
    let mut textures = serde_json::Map::new();
    for (i, [r, g, b]) in palette.into_iter().enumerate() {
        let path = format!("minecraft:block/marker_{i}");
        pack.add_texture(&path, 1, 1, vec![r, g, b, 255])
            .map_err(|e| e.to_string())?;
        textures.insert(format!("c{i}"), json!(path));
    }
    let mut elements = vec![];
    let mut part = |from: [i32; 3], to: [i32; 3], idx: usize| {
        let mut faces = serde_json::Map::new();
        for face in ["up", "down", "north", "south", "east", "west"] {
            faces.insert(face.to_owned(), json!({"texture":format!("#c{idx}")}));
        }
        elements.push(json!({"from":from,"to":to,"faces":faces}));
    };
    if kind.contains("minecart") {
        for x in [1, 12] {
            for z in [2, 10] {
                part([x, 0, z], [x + 3, 4, z + 4], 0);
            }
        }
        part([1, 3, 1], [15, 6, 15], 0);
        for (y, h, c) in [(6, 7, 1), (13, 3, 2)] {
            for x in [0, 14] {
                part([x, y, 0], [x + 2, y + h, 16], c);
            }
            for z in [0, 14] {
                part([2, y, z], [14, y + h, z + 2], c);
            }
        }
        if kind.contains("furnace") {
            part([3, 6, 3], [13, 16, 13], 0);
            part([5, 16, 5], [11, 17, 11], 3);
        }
    } else if kind.ends_with(":item") {
        part([1, 1, 4], [15, 15, 12], 3);
        part([3, 13, 5], [13, 16, 11], 2);
    } else if kind.ends_with(":arrow") || kind.ends_with(":spectral_arrow") {
        // Slim wood/iron arrow shaft with white fletching and flint head.
        part([1, 6, 6], [13, 10, 10], 3);
        part([12, 5, 5], [16, 11, 11], 0);
        part([0, 4, 4], [4, 12, 12], 2);
    } else if kind.contains("wind_charge") {
        // Faceted light wind-charge core + outer swirl bands.
        part([3, 3, 3], [13, 13, 13], 2);
        part([1, 5, 5], [15, 11, 11], 1);
        part([5, 1, 5], [11, 15, 11], 1);
        part([5, 5, 1], [11, 11, 15], 1);
    } else {
        // Split the silhouette at the shoulders, using a stable accent per kind.
        let accent = 3 + kind.bytes().fold(0, |a, b| a ^ (b as usize)) % 4;
        part([2, 0, 3], [7, 5, 13], 0);
        part([9, 0, 3], [14, 5, 13], 0);
        part([1, 4, 2], [15, 11, 14], accent);
        part([0, 11, 0], [16, 16, 16], 2);
        part([2, 12, 0], [14, 14, 1], 0);
        part([2, 12, 15], [14, 14, 16], 0);
    }
    let model = json!({"textures":textures,"elements":elements});
    pack.add_model_json("minecraft:block/marker", &model.to_string())
        .map_err(|e| e.to_string())?;
    pack.add_blockstate_json(
        "minecraft:stone",
        r#"{"variants":{"":{"model":"minecraft:block/marker"}}}"#,
    )
    .map_err(|e| e.to_string())?;
    let mut s = UniversalSchematic::new("entity marker".into());
    s.set_block_from_string(0, 0, 0, "minecraft:stone")?;
    let mut mesh = s
        .to_mesh(&pack, &MeshConfig::default())
        .map_err(|e| e.to_string())?;
    for p in &mut mesh.opaque.positions {
        for a in 0..3 {
            let relative = f64::from(p[a]) + if a == 1 { 0.5 } else { 0. };
            p[a] = (feet[a] - 0.5 + relative * size[a]) as f32;
        }
    }
    if mesh.is_empty() {
        return Err(format!("Failed to build marker for {kind}"));
    }
    Ok(mesh)
}

#[test]
fn a_cart_marker_is_fitted_to_the_engine_body() {
    let m = proxy("minecraft:minecart", [0.98, 0.7, 0.98], [0.5, 1., 0.5]).unwrap();
    assert!(m.total_vertices() > 36);
    for p in m.opaque.positions {
        assert!((0.5..=1.201).contains(&p[1]));
        assert!(p[0].abs() <= 0.491 && p[2].abs() <= 0.491);
    }
}
