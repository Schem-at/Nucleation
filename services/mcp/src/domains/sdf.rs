//! `sdf.*` domain — native Nucleation SDF expression / FieldGraph voxelization with
//! `VoxelPipeline` (slope/depth/height/curvature/noise material layers, fluids, and surface scatter).

use std::sync::Arc;

use nucleation::building::FillMode;
use nucleation::sdf::{
    auto_bounds, face_mask, Channel, Condition, Field, FluidLayer, Material, MaterialLayer,
    SampleBounds, ScatterFace, ScatterRule, VoxelPipeline,
};
use nucleation::BlockState;
use serde_json::{json, Value};

use crate::domains::parse_p3;
use crate::registry::{OpRegistry, OpSpec};
use crate::session::WorkspaceKind;

fn parse_block(s: &str) -> Result<BlockState, String> {
    BlockState::from_block_string(s).map_err(|e| format!("invalid block {s:?}: {e}"))
}

fn parse_channel(v: &Value) -> Result<Channel, String> {
    if let Some(s) = v.as_str() {
        return match s.to_ascii_lowercase().as_str() {
            "x" | "world_x" => Ok(Channel::WorldX),
            "y" | "world_y" => Ok(Channel::WorldY),
            "z" | "world_z" => Ok(Channel::WorldZ),
            "distance" | "dist" | "d" => Ok(Channel::Distance),
            "depth" | "depth_below_surface" => Ok(Channel::DepthBelowSurface),
            "slope" => Ok(Channel::Slope),
            "normal_y" | "ny" => Ok(Channel::NormalY),
            "curvature" | "curv" => Ok(Channel::Curvature),
            other => Err(format!("unknown channel {other:?}")),
        };
    }
    if let Some(expr) = v.get("expr").and_then(Value::as_str) {
        let f = Field::expr(expr).map_err(|e| format!("channel field expr error: {e}"))?;
        return Ok(Channel::Field(f));
    }
    Err("channel must be a string (y|slope|depth|curvature|distance|x|z) or { expr }".into())
}

fn parse_leaf_material(v: &Value) -> Result<Material, String> {
    if let Some(s) = v.as_str() {
        return Ok(Material::Solid(parse_block(s)?));
    }
    if let Some(b) = v.get("block").and_then(Value::as_str) {
        return Ok(Material::Solid(parse_block(b)?));
    }
    if let Some(arr) = v.get("weighted").and_then(Value::as_array) {
        let mut entries = Vec::with_capacity(arr.len());
        let mut total = 0.0f32;
        for item in arr {
            let b = item
                .get("block")
                .and_then(Value::as_str)
                .ok_or("weighted entry requires `block`")?;
            let w = item.get("weight").and_then(Value::as_f64).unwrap_or(1.0) as f32;
            if w <= 0.0 || !w.is_finite() {
                return Err("weighted entry weight must be > 0".into());
            }
            entries.push((parse_block(b)?, w));
            total += w;
        }
        if entries.is_empty() {
            return Err("weighted material requires at least one entry".into());
        }
        let seed = v.get("seed").and_then(Value::as_i64).unwrap_or(1) as i32;
        return Ok(Material::Weighted {
            entries,
            total_weight: total,
            seed,
        });
    }
    if let Some(ramp) = v.get("ramp") {
        let ch = parse_channel(ramp.get("channel").ok_or("ramp requires `channel`")?)?;
        let lo = ramp.get("lo").and_then(Value::as_f64).unwrap_or(0.0) as f32;
        let hi = ramp.get("hi").and_then(Value::as_f64).unwrap_or(1.0) as f32;
        let dither = ramp.get("dither").and_then(Value::as_bool).unwrap_or(true);
        let blks_arr = ramp
            .get("blocks")
            .and_then(Value::as_array)
            .ok_or("ramp requires `blocks` string array")?;
        let mut blocks = Vec::with_capacity(blks_arr.len());
        for b in blks_arr {
            let s = b.as_str().ok_or("ramp.blocks entries must be strings")?;
            blocks.push(parse_block(s)?);
        }
        if blocks.is_empty() {
            return Err("ramp.blocks cannot be empty".into());
        }
        return Ok(Material::ChannelRamp {
            channel: ch,
            lo,
            hi,
            blocks,
            dither,
        });
    }
    Err("material must be a block string or object with `block`, `weighted`, `ramp`, or `layers`".into())
}

fn parse_condition_from_layer(obj: &Value) -> Result<Condition, String> {
    let mut conds: Vec<Condition> = Vec::new();
    let f32_opt = |k: &str| obj.get(k).and_then(Value::as_f64).map(|x| x as f32);
    let i32_opt = |k: &str| obj.get(k).and_then(Value::as_i64).map(|x| x as i32);

    if f32_opt("min_y").is_some() || f32_opt("max_y").is_some() {
        conds.push(Condition::y_range(f32_opt("min_y"), f32_opt("max_y")));
    }
    if i32_opt("min_depth").is_some() || i32_opt("max_depth").is_some() {
        conds.push(Condition::depth_below_surface(
            i32_opt("min_depth"),
            i32_opt("max_depth"),
        ));
    }
    if f32_opt("min_slope").is_some() || f32_opt("max_slope").is_some() {
        conds.push(Condition::slope_range(
            f32_opt("min_slope"),
            f32_opt("max_slope"),
        ));
    }
    if f32_opt("min_curvature").is_some() || f32_opt("max_curvature").is_some() {
        conds.push(Condition::curvature_range(
            f32_opt("min_curvature"),
            f32_opt("max_curvature"),
        ));
    }
    if f32_opt("min_distance").is_some() || f32_opt("max_distance").is_some() {
        conds.push(Condition::distance_range(
            f32_opt("min_distance"),
            f32_opt("max_distance"),
        ));
    }
    if obj.get("exposed_top").and_then(Value::as_bool) == Some(true) {
        conds.push(Condition::exposed_face(face_mask::TOP, true));
    }
    if obj.get("exposed_bottom").and_then(Value::as_bool) == Some(true) {
        conds.push(Condition::exposed_face(face_mask::BOTTOM, true));
    }
    if obj.get("exposed_side").and_then(Value::as_bool) == Some(true) {
        conds.push(Condition::exposed_face(face_mask::SIDE, false));
    }
    if let Some(expr) = obj.get("field_expr").and_then(Value::as_str) {
        let f = Field::expr(expr).map_err(|e| format!("layer field_expr error: {e}"))?;
        conds.push(Condition::field_range(
            f,
            f32_opt("field_min"),
            f32_opt("field_max"),
        ));
    }
    if let Some(prob) = f32_opt("chance") {
        let seed = i32_opt("seed").unwrap_or(17);
        conds.push(
            Condition::chance(prob, seed).map_err(|e| format!("invalid chance condition: {e}"))?,
        );
    }

    Ok(match conds.len() {
        0 => Condition::Always,
        1 => conds.into_iter().next().unwrap(),
        _ => Condition::And(conds),
    })
}

fn parse_material(v: &Value) -> Result<Material, String> {
    if let Some(layers_arr) = v.get("layers").and_then(Value::as_array) {
        let mut layers = Vec::with_capacity(layers_arr.len());
        for l in layers_arr {
            let cond = parse_condition_from_layer(l)?;
            let mat = parse_leaf_material(l)?;
            layers.push(MaterialLayer {
                condition: cond,
                material: mat,
            });
        }
        let default = match v.get("default") {
            Some(d) => Some(parse_leaf_material(d)?),
            None => Some(Material::Solid(BlockState::new("minecraft:stone"))),
        };
        return Ok(Material::layered(layers, default));
    }
    parse_leaf_material(v)
}

fn parse_scatter_face(s: &str) -> Result<ScatterFace, String> {
    match s.to_ascii_lowercase().as_str() {
        "top" | "up" => Ok(ScatterFace::Top),
        "bottom" | "down" => Ok(ScatterFace::Bottom),
        "north" => Ok(ScatterFace::North),
        "south" => Ok(ScatterFace::South),
        "east" => Ok(ScatterFace::East),
        "west" => Ok(ScatterFace::West),
        other => Err(format!("invalid scatter face {other:?}")),
    }
}

pub fn register(reg: &mut OpRegistry) {
    reg.register_domain(
        "sdf",
        "Native Nucleation SDF / scalar-field voxel world generation: infix SDF expressions, FieldGraph JSON, slope/depth/height/noise material stacks, fluids, and surface scatter.",
    );

    reg.register(OpSpec {
        name: "sdf.generate",
        domain: "sdf",
        summary: "Evaluate a Nucleation SDF expression or FieldGraph JSON with layered materials, fluids, and scatter into the workspace (progressive chunk-delta friendly).",
        tags: &["sdf", "worldgen", "terrain", "procedural", "voxel", "field", "noise"],
        mutates: true,
        long_running: true,
        args_schema: json!({
            "type": "object",
            "properties": {
                "expr": { "type": "string", "description": "Nucleation SDF infix expression (negative = solid), e.g. using sphere, box, torus, capsule, fbm, ridged, worley, smin, smax" },
                "graph": { "type": "string", "description": "Alternative serialized FieldGraph JSON string" },
                "bounds": {
                    "type": "object",
                    "required": ["min", "max"],
                    "properties": {
                        "min": { "type": "array", "items": { "type": "integer" }, "minItems": 3, "maxItems": 3 },
                        "max": { "type": "array", "items": { "type": "integer" }, "minItems": 3, "maxItems": 3 }
                    }
                },
                "mode": { "type": "string", "enum": ["replace_world", "apply", "keep_existing"], "default": "replace_world" },
                "material": { "description": "Block string, or an object with one of `block`, `weighted`, `ramp` or `layers` (+ `default`)" },
                "fluids": { "type": "array", "items": { "type": "object" } },
                "scatter": { "type": "array", "items": { "type": "object" } }
            }
        }),
        ts_sig: "(args: { expr?: string; graph?: string; bounds?: { min: P3; max: P3 }; mode?: 'replace_world'|'apply'|'keep_existing'; material?: any; fluids?: any[]; scatter?: any[] }): { blocks: number; bounds: any }",
        handler: Arc::new(|sessions, ws_id, args| {
            let field = if let Some(expr) = args.get("expr").and_then(Value::as_str) {
                Field::expr(expr).map_err(|e| format!("SDF expr error: {e}"))?
            } else if let Some(graph) = args.get("graph").and_then(Value::as_str) {
                Field::from_json(graph).map_err(|e| format!("SDF graph JSON error: {e}"))?
            } else {
                return Err("sdf.generate requires either `expr` or `graph`".into());
            };

            let bounds = if let Some(b) = args.get("bounds") {
                let lo = parse_p3(b.get("min").ok_or("bounds missing `min`")?, "bounds.min")?;
                let hi = parse_p3(b.get("max").ok_or("bounds missing `max`")?, "bounds.max")?;
                SampleBounds::new([lo.0, lo.1, lo.2], [hi.0, hi.1, hi.2])?
            } else {
                auto_bounds(&field)?
            };

            let material = match args.get("material") {
                Some(m) => parse_material(m)?,
                None => Material::Solid(BlockState::new("minecraft:stone")),
            };

            let mode = args
                .get("mode")
                .and_then(Value::as_str)
                .unwrap_or("replace_world");

            let mut pipeline = VoxelPipeline::new(field, material);
            if mode == "keep_existing" {
                pipeline.fill_mode = FillMode::KeepExisting;
            }

            if let Some(fluids) = args.get("fluids").and_then(Value::as_array) {
                for fl in fluids {
                    let blk = fl
                        .get("block")
                        .and_then(Value::as_str)
                        .unwrap_or("minecraft:water");
                    let layer = if let Some(expr) = fl.get("expr").and_then(Value::as_str) {
                        let ff = Field::expr(expr).map_err(|e| format!("fluid expr error: {e}"))?;
                        FluidLayer::new(ff, blk)
                    } else if let Some(lvl) = fl.get("level").and_then(Value::as_f64) {
                        FluidLayer::level(lvl as f32, blk)
                            .map_err(|e| format!("fluid level error: {e}"))?
                    } else {
                        return Err("fluid layer requires `level` or `expr`".into());
                    };
                    pipeline = pipeline.with_fluid(layer);
                }
            }

            if let Some(scatters) = args.get("scatter").and_then(Value::as_array) {
                for sc in scatters {
                    let face = parse_scatter_face(
                        sc.get("face").and_then(Value::as_str).unwrap_or("top"),
                    )?;
                    let density = sc.get("density").and_then(Value::as_f64).unwrap_or(0.25) as f32;
                    let seed = sc.get("seed").and_then(Value::as_i64).unwrap_or(42) as i32;
                    let blks_arr = sc
                        .get("blocks")
                        .and_then(Value::as_array)
                        .ok_or("scatter rule requires `blocks` array")?;
                    let mut blocks = Vec::with_capacity(blks_arr.len());
                    for item in blks_arr {
                        if let Some(s) = item.as_str() {
                            blocks.push((parse_block(s)?, 1.0f32));
                        } else {
                            let s = item
                                .get("block")
                                .and_then(Value::as_str)
                                .ok_or("scatter block entry requires `block`")?;
                            let w = item.get("weight").and_then(Value::as_f64).unwrap_or(1.0) as f32;
                            blocks.push((parse_block(s)?, w));
                        }
                    }
                    let mut rule = ScatterRule::new(face, density, blocks, seed)
                        .map_err(|e| format!("scatter rule error: {e}"))?;
                    rule.condition = parse_condition_from_layer(sc)?;
                    if let Some(on_b) = sc.get("on_block").and_then(Value::as_str) {
                        rule.on_block = Some(on_b.to_string());
                    }
                    if let Some(hmin) = sc.get("height_min").and_then(Value::as_u64) {
                        rule.height_min = hmin as u32;
                    }
                    if let Some(hmax) = sc.get("height_max").and_then(Value::as_u64) {
                        rule.height_max = hmax as u32;
                    }
                    pipeline = pipeline.with_scatter(rule);
                }
            }

            let compiled = pipeline.compile().map_err(|e| format!("SDF compile error: {e}"))?;

            sessions.with_ws_mut(ws_id, |ws| {
                ws.kind = WorkspaceKind::Schematic;
                ws.hdl = None;
                if mode == "replace_world" {
                    let mut fresh = nucleation::UniversalSchematic::new(ws.id.clone());
                    fresh.metadata.mc_version =
                        Some(nucleation::dataconverter::CANONICAL_DATA_VERSION);
                    compiled.apply_to_schematic(&mut fresh, bounds);
                    ws.schematic = fresh;
                } else {
                    compiled.apply_to_schematic(&mut ws.schematic, bounds);
                }
                Ok(ws.summary_json())
            })
        }),
    });
}
