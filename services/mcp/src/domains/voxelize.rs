//! `voxelize.*` domain — convert `.glb` / `.obj` 3D triangle meshes into textured Minecraft
//! schematics using Nucleation's native surface-field voxelizer.

use std::path::Path;
use std::sync::Arc;

use nucleation::building::{palette_by_name, BuildingTool, SolidBrush};
use nucleation::voxelize::{voxelize_textured, MeshModel, MeshShape};
use nucleation::BlockState;
use serde_json::{json, Value};

use crate::domains::parse_p3;
use crate::registry::{OpRegistry, OpSpec};
use crate::session::WorkspaceKind;

/// Voxelize a `.glb`, `.gltf`, or `.obj` mesh file on disk into a `UniversalSchematic`.
pub(crate) fn voxelize_mesh_file(
    path: &Path,
    ws_name: &str,
    size: f32,
    palette_name: &str,
    solid_override: Option<&str>,
    shell: Option<f32>,
    offset: (i32, i32, i32),
) -> Result<(nucleation::UniversalSchematic, usize), String> {
    if !size.is_finite() || size <= 0.0 || size > 512.0 {
        return Err("`size`/`resolution` must be in (0, 512]".into());
    }
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let mut model = if ext == "obj" {
        let text = std::fs::read_to_string(path)
            .map_err(|e| format!("read {}: {e}", path.display()))?;
        MeshModel::from_obj_str(&text)?
    } else {
        let bytes =
            std::fs::read(path).map_err(|e| format!("read {}: {e}", path.display()))?;
        MeshModel::from_glb_bytes(&bytes)?
    };
    model.fit(size);
    let mut shape = MeshShape::new(model);
    let triangles = shape.triangle_count();
    if let Some(t) = shell {
        if t > 0.0 {
            shape = shape.with_shell(t);
        }
    }

    let mut generated = if let Some(blk) = solid_override {
        let bs = BlockState::from_block_string(blk)?;
        let mut s = nucleation::UniversalSchematic::new(ws_name.to_string());
        BuildingTool::new(&mut s).fill(&shape, &SolidBrush::new(bs));
        s
    } else {
        let palette = palette_by_name(palette_name)?;
        voxelize_textured(&shape, &palette, ws_name)
    };
    generated.metadata.mc_version = Some(nucleation::dataconverter::CANONICAL_DATA_VERSION);
    if offset != (0, 0, 0) {
        generated.translate(offset.0, offset.1, offset.2)?;
    }
    Ok((generated, triangles))
}

pub fn register(reg: &mut OpRegistry) {
    reg.register_domain(
        "voxelize",
        "Voxelize 3D triangle meshes (.glb, .obj) into textured or solid-block Minecraft schematics.",
    );

    reg.register(OpSpec {
        name: "voxelize.mesh",
        domain: "voxelize",
        summary: "Voxelize a `.glb` or `.obj` mesh file into the workspace with automatic texture-to-palette matching (or solid block fill) and optional hollow shell.",
        tags: &["voxelize", "mesh", "glb", "obj", "3d", "import"],
        mutates: true,
        long_running: true,
        args_schema: json!({
            "type": "object",
            "required": ["path"],
            "properties": {
                "path": { "type": "string", "description": "Path to .glb or .obj file on disk" },
                "size": { "type": "number", "default": 48.0, "description": "Target maximum dimension in blocks" },
                "palette": { "type": "string", "default": "solid", "description": "Palette preset (all|solid|structural|decorative|concrete|wool|terracotta|grayscale|wood)" },
                "block": { "type": "string", "description": "Optional solid block override (skips texture sampling)" },
                "shell": { "type": "number", "description": "Optional hollow shell thickness in blocks" },
                "offset": { "type": "array", "items": { "type": "integer" }, "minItems": 3, "maxItems": 3 },
                "replace_world": { "type": "boolean", "default": true }
            }
        }),
        ts_sig: "(args: { path: string; size?: number; palette?: string; block?: string; shell?: number; offset?: P3; replace_world?: boolean }): { triangles: number; blocks: number; bounds: any }",
        handler: Arc::new(|sessions, ws_id, args| {
            let path_str = args.get("path").and_then(Value::as_str).ok_or("missing `path`")?;
            let size = args.get("size").and_then(Value::as_f64).unwrap_or(48.0) as f32;
            if !size.is_finite() || size <= 0.0 || size > 512.0 {
                return Err("`size` must be in (0, 512]".into());
            }
            let palette_name = args.get("palette").and_then(Value::as_str).unwrap_or("solid");
            let solid_override = args.get("block").and_then(Value::as_str);
            let shell = args.get("shell").and_then(Value::as_f64).map(|v| v as f32);
            let offset = args
                .get("offset")
                .map(|v| parse_p3(v, "offset"))
                .transpose()?
                .unwrap_or((0, 0, 0));
            let replace_world = args
                .get("replace_world")
                .and_then(Value::as_bool)
                .unwrap_or(true);

            let (generated, triangles) = voxelize_mesh_file(
                Path::new(path_str),
                ws_id,
                size,
                palette_name,
                solid_override,
                shell,
                offset,
            )?;

            sessions.with_ws_mut(ws_id, |ws| {
                ws.kind = WorkspaceKind::Schematic;
                ws.hdl = None;
                if replace_world {
                    ws.schematic = generated;
                } else {
                    let blocks: Vec<_> = generated
                        .iter_blocks()
                        .filter(|(_, b)| b.name.as_str() != "minecraft:air")
                        .map(|(p, b)| ((p.x, p.y, p.z), b.to_string()))
                        .collect();
                    // Refuses an offset that would stretch the schematic past its size limit.
                    ws.put_many(blocks.iter().map(|(p, b)| (*p, b.as_str())))?;
                }
                let mut sum = ws.summary_json();
                if let Some(o) = sum.as_object_mut() {
                    o.insert("triangles".into(), json!(triangles));
                }
                Ok(sum)
            })
        }),
    });
}
