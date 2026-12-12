//! The moving head and the stationary barrel share one continuous side texture.
use super::{make_tex, tex_hash, ResourcePackSource};
use serde_json::{json, Value};

fn textures(pack: &mut ResourcePackSource) {
    let mut add = |name: &str, pixels| {
        pack.add_texture(&format!("minecraft:block/{name}"), 16, 16, pixels)
            .unwrap();
    };
    let stone = |x: u32, y: u32| {
        // Stagger the joints and break up the edges of the cast stone.
        let v = y + u32::from(tex_hash(x / 2, y / 4, 185) > 0.6);
        let u = x + (v / 4 % 2) * 2 + u32::from(tex_hash(x / 4, y / 2, 186) > 0.5);
        let base = 121. + 31. * (tex_hash(u / 4, v / 4, 180) - 0.5);
        let light = match (u % 4, v % 4) {
            (0, _) | (_, 0) => -29.,
            (1, _) | (_, 1) => 14.,
            (_, 3) => -9.,
            _ => 0.,
        };
        let c = base + light + 12. * (tex_hash(x, y, 181) - 0.5);
        [c, c + 2., c + 4., 255.]
    };
    let oak = |x: u32, y: u32| {
        let n = 22. * (tex_hash(x / 2, y, 182) - 0.5) + [16., 2., -9., -38.][y as usize % 4];
        [188. + n, 147. + n, 89. + n, 255.]
    };
    add(
        "piston_side",
        make_tex(|x, y| match y {
            0..=3 if matches!(x, 1 | 2 | 13 | 14) => {
                let c = [215., 161., 125., 79.][y as usize];
                [c, c + 2., c + 4., 255.]
            }
            0..=3 => oak(x, y),
            4 => [44., 42., 39., 255.],
            5 => [76., 73., 69., 255.],
            _ => stone(x, y),
        }),
    );
    add("piston_bottom", make_tex(stone));
    add(
        "piston_inner",
        make_tex(|x, y| {
            let radius = x.max(15 - x).max(y.max(15 - y));
            match radius {
                0..=9 => [37., 31., 27., 255.],
                10 => [68., 65., 63., 255.],
                11 => [156., 151., 141., 255.],
                _ => stone(x, y),
            }
        }),
    );
    add("piston_arm", make_tex(|x, y| oak(y, x)));
    add("piston_top", make_tex(oak));
    add(
        "piston_top_sticky",
        make_tex(|x, y| {
            let n = tex_hash(x, y, 183);
            let edge = x.min(15 - x).min(y.min(15 - y));
            if edge == 0 || (edge == 1 && n < 0.45) {
                return oak(x, y);
            }
            let v = 41. * (tex_hash(x / 2, y / 2, 184) - 0.5) + 16. * n;
            [103. + v, 188. + v, 74. + v, 255.]
        }),
    );
}

// Author the mechanism facing north. On every lateral face, V increases
// from the working end towards the back. Blockstate rotations carry the
// whole assembly, including these UVs, to the other five facings.
fn sides(texture: &str, uv: [u8; 4], cull: bool) -> Value {
    let mut faces = json!({});
    for (side, rotation) in [("up", 0), ("east", 90), ("down", 180), ("west", 270)] {
        faces[side] = json!({"texture":texture, "uv":uv, "rotation":rotation});
        if cull {
            faces[side]["cullface"] = json!(side);
        }
    }
    faces
}

fn body(top: &str, extended: bool) -> Value {
    let start = if extended { 4 } else { 0 };
    let mut faces = sides("#side", [0, start, 16, 16], !extended);
    faces["north"] = json!({"texture":"#front"});
    faces["south"] = json!({"texture":"#back", "cullface":"south"});
    json!({
        "textures":{
            "front":if extended { "minecraft:block/piston_inner" } else { top },
            "back":"minecraft:block/piston_bottom",
            "side":"minecraft:block/piston_side"
        },
        "elements":[{"from":[0,0,start], "to":[16,16,16], "faces":faces}]
    })
}

fn head(top: &str, short: bool) -> Value {
    let mut rim = sides("#side", [0, 0, 16, 4], false);
    rim["north"] = json!({"texture":"#front"});
    rim["south"] = json!({"texture":"#back"});
    // The full shaft enters the base by four texels. Projecting its geometry
    // directly would sample past the tile edge into an unrelated atlas entry.
    let length = if short { 12 } else { 16 };
    let shaft = sides("#arm", [6, 0, 10, length], false);
    json!({
        "textures":{
            "front":top, "back":"minecraft:block/piston_top",
            "side":"minecraft:block/piston_side", "arm":"minecraft:block/piston_arm"
        },
        "elements":[
            {"from":[0,0,0], "to":[16,16,4], "faces":rim},
            {"from":[6,6,4], "to":[10,10,4 + length], "faces":shaft}
        ]
    })
}

pub(super) fn register(pack: &mut ResourcePackSource) {
    textures(pack);
    let mut heads = json!({});
    for (block, kind, top) in [
        ("piston", "normal", "minecraft:block/piston_top"),
        (
            "sticky_piston",
            "sticky",
            "minecraft:block/piston_top_sticky",
        ),
    ] {
        let mut bodies = json!({});
        for flag in [false, true] {
            let pose = if flag { "extended" } else { "retracted" };
            let suffix = if flag { "_short" } else { "" };
            let barrel = format!("minecraft:block/{block}_{pose}");
            let plate = format!("minecraft:block/piston_head_{kind}{suffix}");
            pack.add_model_json(&barrel, &body(top, flag).to_string())
                .unwrap();
            pack.add_model_json(&plate, &head(top, flag).to_string())
                .unwrap();
            for (facing, x, y) in [
                ("north", 0, 0),
                ("east", 0, 90),
                ("south", 0, 180),
                ("west", 0, 270),
                ("up", 270, 0),
                ("down", 90, 0),
            ] {
                bodies[format!("extended={flag},facing={facing}")] =
                    json!({"model":barrel,"x":x,"y":y});
                heads[format!("facing={facing},short={flag},type={kind}")] =
                    json!({"model":plate,"x":x,"y":y});
            }
        }
        pack.add_blockstate_json(
            &format!("minecraft:{block}"),
            &json!({"variants":bodies}).to_string(),
        )
        .unwrap();
    }
    pack.add_blockstate_json(
        "minecraft:piston_head",
        &json!({"variants":heads}).to_string(),
    )
    .unwrap();
}

#[cfg(test)]
mod tests {
    use super::*;
    use schematic_mesher::Direction::{Down, East, North, Up, West};

    #[test]
    fn both_shaft_lengths_stay_in_their_own_texture_tile() {
        let source = ResourcePackSource::builtin_procedural();
        let pack = source.pack();
        for kind in ["normal", "sticky"] {
            for (suffix, length) in [("", 16.0), ("_short", 12.0)] {
                let head = pack
                    .get_model(&format!("block/piston_head_{kind}{suffix}"))
                    .unwrap();
                let rod = &head.elements[1];
                assert_eq!(rod.size(), [4.0, 4.0, length]);
                assert_eq!(rod.faces.len(), 4);
                for (&dir, face) in &rod.faces {
                    let path = head.resolve_texture(&face.texture).unwrap();
                    assert!(pack.get_texture(path).is_some());
                    let uv = face.uv_or_auto(dir, &rod.from, &rod.to);
                    assert!(uv.iter().all(|v| (0.0..=16.0).contains(v)));
                    assert_eq!([uv[2] - uv[0], uv[3] - uv[1]], [4.0, length]);
                }
            }
        }
    }

    #[test]
    fn moving_plate_and_housing_partition_the_retracted_texture() {
        let source = ResourcePackSource::builtin_procedural();
        let pack = source.pack();
        let model = |name: &str| pack.get_model(&format!("block/{name}")).unwrap();
        for (block, kind) in [("piston", "normal"), ("sticky_piston", "sticky")] {
            let rest = model(&format!("{block}_retracted"));
            let base = model(&format!("{block}_extended"));
            for suffix in ["", "_short"] {
                let head = model(&format!("piston_head_{kind}{suffix}"));
                let front = |m: &schematic_mesher::BlockModel| {
                    m.resolve_texture(&m.elements[0].faces[&North].texture)
                        .unwrap()
                        .to_owned()
                };
                assert_eq!(front(head), front(rest));
                assert_ne!(front(base), front(rest));
                for (dir, turn) in [(Up, 0), (East, 90), (Down, 180), (West, 270)] {
                    for (m, start, end) in [(rest, 0., 16.), (base, 4., 16.), (head, 0., 4.)] {
                        let side = &m.elements[0].faces[&dir];
                        assert_eq!(side.rotation, turn);
                        assert_eq!(side.uv, Some([0., start, 16., end]));
                        assert_eq!(
                            m.resolve_texture(&side.texture),
                            Some("minecraft:block/piston_side")
                        );
                    }
                }
            }
        }
    }
}
