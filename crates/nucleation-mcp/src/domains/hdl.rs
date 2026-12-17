//! `hdl.*` domain — 100% data-driven 3D redstone hardware tiles, dynamic JS generators,
//! deterministic 3D `BoardRouter`, 2×1 `glow_riser_up` / `glass_tower_up` / `spiral_drop_down`,
//! crosstalk DRC, `TimingBudget`, and cross-workspace composition.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use nucleation_hdl::{
    hardware::Point,
    pla::{Build, DUST},
    routing::{check_crosstalk, mirror, BoardRouter, DEFAULT_SPAN},
    Tile,
};
use serde_json::{json, Value};

use crate::code_exec;
use crate::domains::{parse_dir, parse_p3, parse_p3_list};
use crate::registry::{OpRegistry, OpSpec};
use crate::session::{
    now_unix_ms, GeneratorDef, HdlBoardState, InstanceMeta, WorkspaceDependency, WorkspaceKind,
};

/// Run HDL crosstalk DRC formatted for the HTTP workbench endpoint `GET /api/workspaces/{id}/drc`.
/// For non-HDL workspaces, returns a clean report with empty issues and empty pins.
#[cfg(feature = "http")]
pub(crate) fn drc_report_for_http(
    ws: &crate::session::Workspace,
    limit: usize,
    include_internal: bool,
) -> Value {
    let pins_full = ws.pins_json();
    let pins = json!({
        "inputs": pins_full.get("inputs").cloned().unwrap_or_else(|| json!({})),
        "outputs": pins_full.get("outputs").cloned().unwrap_or_else(|| json!({}))
    });
    let Some(hdl) = &ws.hdl else {
        return json!({
            "workspace": ws.id,
            "clean": true,
            "issueCount": 0,
            "issues": [],
            "pins": pins
        });
    };

    let raw_issues = check_crosstalk(&hdl.router.tile);
    let mut pairs: BTreeSet<(String, String, String)> = BTreeSet::new();
    let mut formatted = Vec::new();
    for iss in &raw_issues {
        let kind = format!("{:?}", iss.kind);
        if !include_internal
            && (kind == "UnlabeledDust" || (iss.net.is_none() && iss.other_net.is_none()))
        {
            continue;
        }
        let na = iss.net.as_deref().unwrap_or("<tile>").to_string();
        let nb = iss.other_net.as_deref().unwrap_or("<tile>").to_string();
        let (a, b) = if na <= nb {
            (na.clone(), nb.clone())
        } else {
            (nb.clone(), na.clone())
        };
        if pairs.insert((kind.clone(), a, b)) && formatted.len() < limit {
            let detail = if iss.message.is_empty() {
                format!("{kind} between {na} and {nb}")
            } else {
                iss.message.clone()
            };
            formatted.push(json!({
                "pos": [iss.pos.0, iss.pos.1, iss.pos.2],
                "kind": kind,
                "detail": detail,
                "netA": na,
                "netB": nb,
                "otherPos": iss.other.map(|p| [p.0, p.1, p.2])
            }));
        }
    }

    json!({
        "workspace": ws.id,
        "clean": pairs.is_empty(),
        "issueCount": pairs.len(),
        "issues": formatted,
        "pins": pins
    })
}

fn ensure_hdl<'a>(
    ws: &'a mut crate::session::Workspace,
) -> Result<&'a mut HdlBoardState, String> {
    if ws.kind != WorkspaceKind::Hdl {
        return Err(format!(
            "workspace {:?} has kind {:?}; create an 'hdl' workspace for hdl.* ops",
            ws.id, ws.kind
        ));
    }
    Ok(ws.hdl.get_or_insert_with(HdlBoardState::default))
}

fn place_tile_and_record(
    hdl: &mut HdlBoardState,
    name: &str,
    kind: &str,
    tile: Tile,
    origin: Point,
    mirror_x: bool,
    mirror_z: bool,
) -> Result<Value, String> {
    if hdl.instances.contains_key(name) {
        return Err(format!("instance {name:?} already placed on this board"));
    }
    let (lo, hi) = if tile.build.cells.is_empty() {
        (origin, origin)
    } else {
        let (a, b) = tile.build.bounds();
        (
            (a.0 + origin.0, a.1 + origin.1, a.2 + origin.2),
            (b.0 + origin.0, b.1 + origin.1, b.2 + origin.2),
        )
    };
    let mut inputs = BTreeMap::new();
    for (k, pts) in &tile.inputs {
        inputs.insert(
            k.clone(),
            pts.iter()
                .map(|&(x, y, z)| [x + origin.0, y + origin.1, z + origin.2])
                .collect(),
        );
    }
    let mut outputs = BTreeMap::new();
    for (k, pts) in &tile.outputs {
        outputs.insert(
            k.clone(),
            pts.iter()
                .map(|&(x, y, z)| [x + origin.0, y + origin.1, z + origin.2])
                .collect(),
        );
    }
    let cell_count = tile.build.cells.len();
    let occupied_cells: Vec<[i32; 3]> = tile
        .build
        .cells
        .keys()
        .map(|&(x, y, z)| [x + origin.0, y + origin.1, z + origin.2])
        .collect();
    hdl.router
        .place(name, &tile, origin)
        .map_err(|e| format!("place {name} ({kind}) at {origin:?}: {e}"))?;

    let meta = InstanceMeta {
        name: name.to_string(),
        kind: kind.to_string(),
        origin: [origin.0, origin.1, origin.2],
        mirror_x,
        mirror_z,
        bounds: ([lo.0, lo.1, lo.2], [hi.0, hi.1, hi.2]),
        inputs: inputs.clone(),
        outputs: outputs.clone(),
        occupied_cells,
    };
    hdl.instances.insert(name.to_string(), meta);

    Ok(json!({
        "instance": name,
        "kind": kind,
        "origin": [origin.0, origin.1, origin.2],
        "blocks": cell_count,
        "bounds": { "min": [lo.0, lo.1, lo.2], "max": [hi.0, hi.1, hi.2] },
        "inputs": inputs,
        "outputs": outputs
    }))
}

fn parse_rotate_y(args: &Value) -> Result<i32, String> {
    let deg = args.get("rotate_y").and_then(Value::as_i64).unwrap_or(0) as i32;
    if deg % 90 != 0 {
        return Err(format!(
            "invalid `rotate_y` {deg}; expected 0, 90, 180, or 270"
        ));
    }
    Ok(deg.rem_euclid(360))
}

fn parse_placement_common(args: &Value) -> Result<(String, Point, i32, bool, bool), String> {
    let name = args
        .get("name")
        .and_then(Value::as_str)
        .ok_or("missing string `name`")?
        .to_string();
    let origin = args
        .get("origin")
        .map(|v| parse_p3(v, "origin"))
        .transpose()?
        .unwrap_or((0, 0, 0));
    let rot_y = parse_rotate_y(args)?;
    let mx = args.get("mirror_x").and_then(Value::as_bool).unwrap_or(false);
    let mz = args.get("mirror_z").and_then(Value::as_bool).unwrap_or(false);
    Ok((name, origin, rot_y, mx, mz))
}

fn parse_port_map(
    val: Option<&Value>,
    field: &str,
) -> Result<BTreeMap<String, Vec<Point>>, String> {
    let Some(v) = val else {
        return Ok(BTreeMap::new());
    };
    if v.is_null() {
        return Ok(BTreeMap::new());
    }
    let obj = v
        .as_object()
        .ok_or_else(|| format!("`{field}` must be an object mapping port names to P3[]"))?;
    let mut out = BTreeMap::new();
    for (k, arr) in obj {
        let pts = parse_p3_list(arr, &format!("{field}.{k}"))?;
        out.insert(k.clone(), pts);
    }
    Ok(out)
}

fn normalize_tile_origin(tile: &mut Tile) {
    if tile.build.cells.is_empty() {
        return;
    }
    let (min_p, _) = tile.build.bounds();
    if min_p == (0, 0, 0) {
        return;
    }
    let shift = |(x, y, z): Point| (x - min_p.0, y - min_p.1, z - min_p.2);
    tile.build.cells = std::mem::take(&mut tile.build.cells)
        .into_iter()
        .map(|(p, st)| (shift(p), st))
        .collect();
    tile.build.labels = std::mem::take(&mut tile.build.labels)
        .into_iter()
        .map(|(p, l)| (shift(p), l))
        .collect();
    tile.build.comparator_outputs = std::mem::take(&mut tile.build.comparator_outputs)
        .into_iter()
        .map(|(p, v)| (shift(p), v))
        .collect();
    for pts in tile
        .inputs
        .values_mut()
        .chain(tile.outputs.values_mut())
    {
        for p in pts.iter_mut() {
            *p = shift(*p);
        }
    }
}

fn rotate_dir_cw(dir: &str, turns: usize) -> &str {
    let dirs = ["north", "east", "south", "west"];
    match dirs.iter().position(|&d| d == dir) {
        Some(idx) => dirs[(idx + turns) % 4],
        None => dir,
    }
}

fn rotate_block_state_y(state: &str, turns: usize) -> String {
    let turns = turns % 4;
    if turns == 0 {
        return state.to_string();
    }
    let Some((prefix, rest)) = state.split_once('[') else {
        return state.to_string();
    };
    let Some(inner) = rest.strip_suffix(']') else {
        return state.to_string();
    };

    let mut props: BTreeMap<String, String> = BTreeMap::new();
    let mut cardinal_props: Vec<(String, String)> = Vec::new();
    for kv in inner.split(',') {
        let Some((k, v)) = kv.split_once('=') else {
            continue;
        };
        match k {
            "facing" => {
                props.insert(k.to_string(), rotate_dir_cw(v, turns).to_string());
            }
            "axis" => {
                let nv = if turns % 2 == 1 {
                    match v {
                        "x" => "z",
                        "z" => "x",
                        other => other,
                    }
                } else {
                    v
                };
                props.insert(k.to_string(), nv.to_string());
            }
            "rotation" => {
                let nv = v
                    .parse::<usize>()
                    .map(|r| ((r + turns * 4) % 16).to_string())
                    .unwrap_or_else(|_| v.to_string());
                props.insert(k.to_string(), nv);
            }
            "shape" => {
                let nv = if turns % 2 == 1 {
                    match v {
                        "inner_left" => "inner_right",
                        "inner_right" => "inner_left",
                        "outer_left" => "outer_right",
                        "outer_right" => "outer_left",
                        other => other,
                    }
                } else {
                    v
                };
                props.insert(k.to_string(), nv.to_string());
            }
            "north" | "east" | "south" | "west" => {
                cardinal_props.push((rotate_dir_cw(k, turns).to_string(), v.to_string()));
            }
            _ => {
                props.insert(k.to_string(), v.to_string());
            }
        }
    }
    for (k, v) in cardinal_props {
        props.insert(k, v);
    }
    let body: Vec<String> = props.into_iter().map(|(k, v)| format!("{k}={v}")).collect();
    format!("{prefix}[{}]", body.join(","))
}

fn rotate_tile_y(mut tile: Tile, degrees: i32) -> Result<Tile, String> {
    if degrees % 90 != 0 {
        return Err(format!(
            "invalid `rotate_y` {degrees}; expected 0, 90, 180, or 270"
        ));
    }
    let turns = (degrees.rem_euclid(360) / 90) as usize;
    if turns == 0 {
        return Ok(tile);
    }
    let rot_pt = |(mut x, y, mut z): Point| -> Point {
        for _ in 0..turns {
            let nx = -z;
            let nz = x;
            x = nx;
            z = nz;
        }
        (x, y, z)
    };
    tile.build.cells = tile
        .build
        .cells
        .into_iter()
        .map(|(p, st)| (rot_pt(p), rotate_block_state_y(&st, turns)))
        .collect();
    tile.build.labels = tile
        .build
        .labels
        .into_iter()
        .map(|(p, l)| (rot_pt(p), l))
        .collect();
    tile.build.comparator_outputs = tile
        .build
        .comparator_outputs
        .into_iter()
        .map(|(p, v)| (rot_pt(p), v))
        .collect();
    for pts in tile
        .inputs
        .values_mut()
        .chain(tile.outputs.values_mut())
    {
        for p in pts.iter_mut() {
            *p = rot_pt(*p);
        }
    }
    Ok(tile)
}

fn load_schematic_as_tile(
    path: &str,
    normalize_origin: bool,
    rotate_y: i32,
    mirror_x: bool,
    mirror_z: bool,
    inputs: BTreeMap<String, Vec<Point>>,
    outputs: BTreeMap<String, Vec<Point>>,
) -> Result<Tile, String> {
    let bytes = std::fs::read(path).map_err(|e| format!("read schematic {path:?}: {e}"))?;
    let mut schem = {
        let mgr = nucleation::formats::manager::get_manager();
        let guard = mgr.lock().map_err(|e| e.to_string())?;
        guard
            .read(&bytes)
            .map_err(|e| format!("decode schematic {path:?}: {e:?}"))?
    };
    if rotate_y != 0 {
        schem
            .rotate_y(rotate_y)
            .map_err(|e| format!("rotate schematic {path:?}: {e}"))?;
    }
    if mirror_x {
        schem.flip_x();
    }
    if mirror_z {
        schem.flip_z();
    }

    let mut build = Build::default();
    for (bp, bs) in schem.iter_blocks() {
        if bs.name.as_str() != "minecraft:air" {
            let p = (bp.x, bp.y, bp.z);
            build.cells.insert(p, bs.to_string());
            build.labels.insert(p, "internal".to_string());
        }
    }
    let mut tile = Tile {
        build,
        inputs: BTreeMap::new(),
        outputs: BTreeMap::new(),
    };
    if normalize_origin {
        normalize_tile_origin(&mut tile);
    }
    tile.inputs = inputs;
    tile.outputs = outputs;
    Ok(tile)
}

fn build_tile_from_inline(
    cells_val: &Value,
    normalize_origin: bool,
    rotate_y: i32,
    mirror_x: bool,
    mirror_z: bool,
    inputs: BTreeMap<String, Vec<Point>>,
    outputs: BTreeMap<String, Vec<Point>>,
) -> Result<Tile, String> {
    let arr = cells_val
        .as_array()
        .ok_or("`cells` must be an array of { pos: [x,y,z], state: string, label?: string }")?;
    let mut build = Build::default();
    for (i, entry) in arr.iter().enumerate() {
        let pos = parse_p3(
            entry
                .get("pos")
                .ok_or_else(|| format!("cells[{i}] missing `pos`"))?,
            &format!("cells[{i}].pos"),
        )?;
        let state = entry
            .get("state")
            .and_then(Value::as_str)
            .ok_or_else(|| format!("cells[{i}] missing string `state`"))?;
        if state.is_empty() || state == "minecraft:air" || state == "air" {
            continue;
        }
        let label = entry
            .get("label")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or("internal");
        build.cells.insert(pos, state.to_string());
        build.labels.insert(pos, label.to_string());
    }

    let mut tile = Tile {
        build,
        inputs,
        outputs,
    };
    if rotate_y != 0 {
        tile = rotate_tile_y(tile, rotate_y)?;
    }
    if mirror_x || mirror_z {
        tile = mirror(
            tile,
            if mirror_x { -1 } else { 1 },
            if mirror_z { -1 } else { 1 },
        );
    }
    if normalize_origin {
        normalize_tile_origin(&mut tile);
    }
    Ok(tile)
}

fn build_tile_from_spec(
    spec: &Value,
    rotate_y: i32,
    mirror_x: bool,
    mirror_z: bool,
) -> Result<(String, Tile), String> {
    let inputs = parse_port_map(spec.get("inputs"), "inputs")?;
    let outputs = parse_port_map(spec.get("outputs"), "outputs")?;

    if let Some(cells_val) = spec.get("cells").filter(|v| !v.is_null()) {
        let norm = spec
            .get("normalize_origin")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let tile = build_tile_from_inline(
            cells_val, norm, rotate_y, mirror_x, mirror_z, inputs, outputs,
        )?;
        Ok(("InlineTile".to_string(), tile))
    } else if let Some(path) = spec.get("path").and_then(Value::as_str) {
        let norm = spec
            .get("normalize_origin")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let tile = load_schematic_as_tile(
            path, norm, rotate_y, mirror_x, mirror_z, inputs, outputs,
        )?;
        let fname = std::path::Path::new(path)
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or(path);
        Ok((format!("SchematicTile({fname})"), tile))
    } else {
        Err("tile specification must provide either `cells` array or schematic file `path`".into())
    }
}

fn common_tile_schema(extra_props: Value) -> Value {
    let mut props = serde_json::Map::new();
    props.insert("name".into(), json!({ "type": "string" }));
    props.insert(
        "origin".into(),
        json!({ "type": "array", "items": { "type": "integer" }, "minItems": 3, "maxItems": 3 }),
    );
    props.insert(
        "rotate_y".into(),
        json!({ "type": "integer", "enum": [0, 90, 180, 270], "default": 0 }),
    );
    props.insert("mirror_x".into(), json!({ "type": "boolean" }));
    props.insert("mirror_z".into(), json!({ "type": "boolean" }));
    if let Some(map) = extra_props.as_object() {
        for (k, v) in map {
            props.insert(k.clone(), v.clone());
        }
    }
    json!({
        "type": "object",
        "required": ["name"],
        "properties": Value::Object(props)
    })
}

pub fn register(reg: &mut OpRegistry) {
    reg.register_domain(
        "hdl",
        "100% data-driven 3D redstone hardware tiles, dynamic JS generators, BoardRouter deterministic wiring, vertical risers/drops, crosstalk DRC, and TimingBudget.",
    );

    // ---- 1. Data-Driven Tiles & Dynamic Generators ----

    reg.register(OpSpec {
        name: "hdl.place_tile",
        domain: "hdl",
        summary: "Place any data-driven tile onto the HDL board from an inline `cells` list OR any schematic file `path` on disk, with optional `rotate_y`, `mirror_x`, `mirror_z`, `normalize_origin`, and declared `inputs`/`outputs` pins.",
        tags: &["tile", "place", "data-driven", "schematic", "cells", "component"],
        mutates: true,
        long_running: false,
        args_schema: common_tile_schema(json!({
            "cells": {
                "type": "array",
                "description": "Inline block cells [{ pos: [x,y,z], state: string, label?: string }]",
                "items": {
                    "type": "object",
                    "required": ["pos", "state"],
                    "properties": {
                        "pos": { "type": "array", "items": { "type": "integer" }, "minItems": 3, "maxItems": 3 },
                        "state": { "type": "string" },
                        "label": { "type": "string" }
                    }
                }
            },
            "path": { "type": "string", "description": "Generic schematic file path on disk (.schem, .litematic, .schematic, .nbt, .snbt)" },
            "normalize_origin": { "type": "boolean", "description": "Shift tile min corner to [0,0,0] before placing at origin (default: true for `path`, false for `cells`)" },
            "inputs": {
                "type": "object",
                "description": "Named input pin buses Record<string, P3[]> in tile-local coordinates",
                "additionalProperties": { "type": "array", "items": { "type": "array", "items": { "type": "integer" }, "minItems": 3, "maxItems": 3 } }
            },
            "outputs": {
                "type": "object",
                "description": "Named output pin buses Record<string, P3[]> in tile-local coordinates",
                "additionalProperties": { "type": "array", "items": { "type": "array", "items": { "type": "integer" }, "minItems": 3, "maxItems": 3 } }
            }
        })),
        ts_sig: "(args: { name: string; cells?: Array<{ pos: P3; state: string; label?: string }>; path?: string; normalize_origin?: boolean; inputs?: Record<string, P3[]>; outputs?: Record<string, P3[]>; origin?: P3; rotate_y?: 0|90|180|270; mirror_x?: boolean; mirror_z?: boolean }): PlacedTile",
        handler: Arc::new(|sessions, ws_id, args| {
            let (inst, origin, rot_y, mx, mz) = parse_placement_common(args)?;
            let (kind, tile) = build_tile_from_spec(args, rot_y, mx, mz)?;
            sessions.with_ws_mut(ws_id, |ws| {
                let hdl = ensure_hdl(ws)?;
                place_tile_and_record(hdl, &inst, &kind, tile, origin, mx, mz)
            })
        }),
    });

    reg.register(OpSpec {
        name: "hdl.register_generator",
        domain: "hdl",
        summary: "Register or update a dynamic procedural JS tile generator (persisted in `--state-dir`). Code receives `params` and `cell(x,y,z,state,label?)` and returns `{ cells, inputs?, outputs? }` or `{ path, inputs?, outputs? }`.",
        tags: &["generator", "register", "dynamic", "procedural", "js", "tile"],
        mutates: false,
        long_running: false,
        args_schema: json!({
            "type": "object",
            "required": ["name", "code"],
            "properties": {
                "name": { "type": "string", "description": "Unique generator identifier (e.g. 'repeater_latch', 'xor_unit')" },
                "description": { "type": "string", "default": "" },
                "params_schema": { "type": "object", "default": {} },
                "code": { "type": "string", "description": "JS body returning { cells, inputs?, outputs? } (or defining `function generate(params)`)" }
            }
        }),
        ts_sig: "(args: { name: string; description?: string; params_schema?: Record<string, any>; code: string }): { name: string; description: string; params_schema: any; updated_at_ms: number }",
        handler: Arc::new(|sessions, _ws_id, args| {
            let name = args
                .get("name")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or("missing non-empty string `name`")?
                .to_string();
            let code = args
                .get("code")
                .and_then(Value::as_str)
                .ok_or("missing string `code`")?
                .to_string();
            code_exec::validate_generator_js(&code)?;
            let description = args
                .get("description")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let params_schema = args
                .get("params_schema")
                .cloned()
                .unwrap_or_else(|| json!({}));
            let stored = sessions.register_generator(GeneratorDef {
                name,
                description,
                params_schema,
                code,
                updated_at_ms: 0,
            });
            Ok(json!({
                "name": stored.name,
                "description": stored.description,
                "params_schema": stored.params_schema,
                "updated_at_ms": stored.updated_at_ms
            }))
        }),
    });

    reg.register(OpSpec {
        name: "hdl.list_generators",
        domain: "hdl",
        summary: "List all registered dynamic procedural tile generators (`name`, `description`, `params_schema`, `updated_at_ms`).",
        tags: &["generator", "list", "catalog", "dynamic"],
        mutates: false,
        long_running: false,
        args_schema: json!({ "type": "object", "properties": {} }),
        ts_sig: "(args?: {}): { count: number; generators: Array<{ name: string; description: string; params_schema: any; updated_at_ms: number }> }",
        handler: Arc::new(|sessions, _ws_id, _args| {
            let list: Vec<Value> = sessions
                .list_generators()
                .into_iter()
                .map(|g| {
                    json!({
                        "name": g.name,
                        "description": g.description,
                        "params_schema": g.params_schema,
                        "updated_at_ms": g.updated_at_ms
                    })
                })
                .collect();
            Ok(json!({
                "count": list.len(),
                "generators": list
            }))
        }),
    });

    reg.register(OpSpec {
        name: "hdl.get_generator",
        domain: "hdl",
        summary: "Retrieve a registered dynamic generator's full definition including its JS `code`.",
        tags: &["generator", "get", "inspect", "dynamic"],
        mutates: false,
        long_running: false,
        args_schema: json!({
            "type": "object",
            "required": ["name"],
            "properties": {
                "name": { "type": "string" }
            }
        }),
        ts_sig: "(args: { name: string }): { name: string; description: string; params_schema: any; code: string; updated_at_ms: number }",
        handler: Arc::new(|sessions, _ws_id, args| {
            let name = args
                .get("name")
                .and_then(Value::as_str)
                .ok_or("missing string `name`")?;
            let gen = sessions
                .get_generator(name)
                .ok_or_else(|| format!("unknown generator {name:?}"))?;
            serde_json::to_value(gen).map_err(|e| e.to_string())
        }),
    });

    reg.register(OpSpec {
        name: "hdl.remove_generator",
        domain: "hdl",
        summary: "Remove a registered dynamic generator by name.",
        tags: &["generator", "remove", "delete", "dynamic"],
        mutates: false,
        long_running: false,
        args_schema: json!({
            "type": "object",
            "required": ["name"],
            "properties": {
                "name": { "type": "string" }
            }
        }),
        ts_sig: "(args: { name: string }): { removed: string }",
        handler: Arc::new(|sessions, _ws_id, args| {
            let name = args
                .get("name")
                .and_then(Value::as_str)
                .ok_or("missing string `name`")?;
            let removed = sessions.remove_generator(name)?;
            Ok(json!({ "removed": removed.name }))
        }),
    });

    reg.register(OpSpec {
        name: "hdl.generate",
        domain: "hdl",
        summary: "Instantiate a registered dynamic JS generator with `params` and place the generated tile onto the HDL board at `origin`.",
        tags: &["generator", "generate", "instantiate", "place", "dynamic", "tile"],
        mutates: true,
        long_running: false,
        args_schema: common_tile_schema(json!({
            "generator": { "type": "string", "description": "Name of a registered generator" },
            "params": { "type": "object", "default": {}, "description": "Parameters passed to the generator JS function" }
        })),
        ts_sig: "(args: { generator: string; name: string; params?: Record<string, any>; origin?: P3; rotate_y?: 0|90|180|270; mirror_x?: boolean; mirror_z?: boolean }): PlacedTile & { generator: string }",
        handler: Arc::new(|sessions, ws_id, args| {
            let gen_name = args
                .get("generator")
                .and_then(Value::as_str)
                .ok_or("missing string `generator`")?;
            let (inst, origin, rot_y, mx, mz) = parse_placement_common(args)?;
            let params = args.get("params").cloned().unwrap_or_else(|| json!({}));
            let gen = sessions
                .get_generator(gen_name)
                .ok_or_else(|| format!("unknown generator {gen_name:?}; register it first via `hdl.register_generator`"))?;
            let generated = code_exec::run_generator_js(&gen.code, &params)?;
            let (_, tile) = build_tile_from_spec(&generated, rot_y, mx, mz)?;
            let kind = format!("Generator({gen_name})");
            sessions.with_ws_mut(ws_id, |ws| {
                let hdl = ensure_hdl(ws)?;
                let mut placed =
                    place_tile_and_record(hdl, &inst, &kind, tile, origin, mx, mz)?;
                if let Some(obj) = placed.as_object_mut() {
                    obj.insert("generator".into(), json!(gen_name));
                }
                Ok(placed)
            })
        }),
    });

    // ---- 2. Deterministic BoardRouter Primitives ----

    reg.register(OpSpec {
        name: "hdl.route_path",
        domain: "hdl",
        summary: "Route a labeled 3D orthogonal/staircase redstone wire with strength-exact repeater insertion (`BoardRouter::path`).",
        tags: &["route", "wire", "path", "repeater", "board_router"],
        mutates: true,
        long_running: false,
        args_schema: json!({
            "type": "object",
            "required": ["label", "points"],
            "properties": {
                "label": { "type": "string" },
                "points": { "type": "array", "items": { "type": "array", "items": { "type": "integer" }, "minItems": 3, "maxItems": 3 } },
                "first": { "type": "boolean", "default": true },
                "last": { "type": "boolean", "default": true },
                "span": { "type": "integer", "minimum": 1, "maximum": 14, "default": 14 },
                "last_dust": { "type": "boolean", "default": false, "description": "Set true when the final pin cell must remain DUST driven by a repeater 1 block prior" }
            }
        }),
        ts_sig: "(args: { label: string; points: P3[]; first?: boolean; last?: boolean; span?: number; last_dust?: boolean }): NetTiming",
        handler: Arc::new(|sessions, ws_id, args| {
            let label = args
                .get("label")
                .and_then(Value::as_str)
                .ok_or("missing string `label`")?;
            let mut pts = parse_p3_list(args.get("points").ok_or("missing `points`")?, "points")?;
            if pts.len() < 2 {
                return Err("points must have at least 2 coordinates".into());
            }
            let first = args.get("first").and_then(Value::as_bool).unwrap_or(true);
            let last = args.get("last").and_then(Value::as_bool).unwrap_or(true);
            let span = args
                .get("span")
                .and_then(Value::as_u64)
                .unwrap_or(DEFAULT_SPAN as u64) as usize;
            let last_dust = args.get("last_dust").and_then(Value::as_bool).unwrap_or(false);

            sessions.with_ws_mut(ws_id, |ws| {
                let hdl = ensure_hdl(ws)?;
                let final_pin = *pts.last().unwrap();
                if last_dust {
                    // Stop 1 block before `final_pin` with a repeater pointing into `final_pin`, then replace `final_pin` with DUST.
                    let prev = pts[pts.len() - 2];
                    let dx = (final_pin.0 - prev.0).signum();
                    let dy = (final_pin.1 - prev.1).signum();
                    let dz = (final_pin.2 - prev.2).signum();
                    if dy != 0 || (dx.abs() + dz.abs()) != 1 {
                        return Err("last_dust requires a flat cardinal final segment into the pin".into());
                    }
                    let pre_pin = (final_pin.0 - dx, final_pin.1, final_pin.2 - dz);
                    *pts.last_mut().unwrap() = pre_pin;
                    pts.dedup();
                    let nt = hdl
                        .router
                        .path_with_span(label, &pts, first, true, span)
                        .map_err(|e| format!("route_path {label}: {e}"))?;
                    hdl.router
                        .replace(final_pin, DUST)
                        .map_err(|e| format!("replace final pin {final_pin:?}: {e}"))?;
                    return Ok(json!({
                        "label": label,
                        "repeaters": nt.repeaters,
                        "delay_gt": nt.delay_gt,
                        "length": nt.length
                    }));
                }
                let nt = hdl
                    .router
                    .path_with_span(label, &pts, first, last, span)
                    .map_err(|e| format!("route_path {label}: {e}"))?;
                Ok(json!({
                    "label": label,
                    "repeaters": nt.repeaters,
                    "delay_gt": nt.delay_gt,
                    "length": nt.length
                }))
            })
        }),
    });

    reg.register(OpSpec {
        name: "hdl.route_bus",
        domain: "hdl",
        summary: "Route a stacked multi-bit 2Y-pitch bus (`from[i] -> to[i]`) cleanly with optional intermediate `z_lane` or `x_out`/`x_in` offsets.",
        tags: &["bus", "route", "multi-bit", "stacked", "board_router"],
        mutates: true,
        long_running: false,
        args_schema: json!({
            "type": "object",
            "required": ["prefix", "from", "to"],
            "properties": {
                "prefix": { "type": "string" },
                "from": { "type": "array", "items": { "type": "array", "items": { "type": "integer" }, "minItems": 3, "maxItems": 3 } },
                "to": { "type": "array", "items": { "type": "array", "items": { "type": "integer" }, "minItems": 3, "maxItems": 3 } },
                "z_lane": { "type": "integer", "description": "Optional Z corridor to detour along (ideal for wraparound feedback buses)" },
                "x_stub_out": { "type": "integer", "default": 2, "description": "Signed X step out of each source pin before turning" },
                "x_stub_in": { "type": "integer", "default": -2, "description": "Signed X offset from each destination pin before final entry" },
                "span": { "type": "integer", "default": 14 }
            }
        }),
        ts_sig: "(args: { prefix: string; from: P3[]; to: P3[]; z_lane?: number; x_stub_out?: number; x_stub_in?: number; span?: number }): { bits: number; max_delay_gt: number; total_repeaters: number }",
        handler: Arc::new(|sessions, ws_id, args| {
            let prefix = args
                .get("prefix")
                .and_then(Value::as_str)
                .ok_or("missing string `prefix`")?;
            let from = parse_p3_list(args.get("from").ok_or("missing `from`")?, "from")?;
            let to = parse_p3_list(args.get("to").ok_or("missing `to`")?, "to")?;
            if from.len() != to.len() || from.is_empty() {
                return Err(format!(
                    "from ({}) and to ({}) must have equal non-zero bit width",
                    from.len(),
                    to.len()
                ));
            }
            let z_lane = args.get("z_lane").and_then(Value::as_i64).map(|v| v as i32);
            let x_stub_out = args.get("x_stub_out").and_then(Value::as_i64).unwrap_or(2) as i32;
            let x_stub_in = args.get("x_stub_in").and_then(Value::as_i64).unwrap_or(-2) as i32;
            let span = args
                .get("span")
                .and_then(Value::as_u64)
                .unwrap_or(DEFAULT_SPAN as u64) as usize;

            sessions.with_ws_mut(ws_id, |ws| {
                let hdl = ensure_hdl(ws)?;
                let mut max_delay = 0u32;
                let mut total_reps = 0usize;
                for (i, (&src, &dst)) in from.iter().zip(&to).enumerate() {
                    if src.1 != dst.1 {
                        return Err(format!(
                            "hdl.route_bus bit {i}: src Y ({}) != dst Y ({}); use hdl.route_path or vertical risers for level changes",
                            src.1, dst.1
                        ));
                    }
                    let y = src.1;
                    let mut pts = vec![src];
                    if let Some(zl) = z_lane {
                        pts.push((src.0 + x_stub_out, y, src.2));
                        pts.push((src.0 + x_stub_out, y, zl));
                        pts.push((dst.0 + x_stub_in, y, zl));
                        pts.push((dst.0 + x_stub_in, y, dst.2));
                    } else if src.2 != dst.2 {
                        let mid_x = src.0 + x_stub_out;
                        pts.push((mid_x, y, src.2));
                        pts.push((mid_x, y, dst.2));
                    }
                    pts.push(dst);
                    pts.dedup();
                    let nt = hdl
                        .router
                        .path_with_span(&format!("{prefix}_{i}"), &pts, true, true, span)
                        .map_err(|e| format!("route_bus {prefix}_{i}: {e}"))?;
                    max_delay = max_delay.max(nt.delay_gt);
                    total_reps += nt.repeaters;
                }
                Ok(json!({
                    "prefix": prefix,
                    "bits": from.len(),
                    "max_delay_gt": max_delay,
                    "total_repeaters": total_reps
                }))
            })
        }),
    });

    reg.register(OpSpec {
        name: "hdl.or_into",
        domain: "hdl",
        summary: "Merge a routed wire cleanly into an existing dust target cell via an isolated diode repeater.",
        tags: &["or", "merge", "wire", "board_router"],
        mutates: true,
        long_running: false,
        args_schema: json!({
            "type": "object",
            "required": ["label", "points", "target"],
            "properties": {
                "label": { "type": "string" },
                "points": { "type": "array", "items": { "type": "array", "items": { "type": "integer" }, "minItems": 3, "maxItems": 3 } },
                "target": { "type": "array", "items": { "type": "integer" }, "minItems": 3, "maxItems": 3 }
            }
        }),
        ts_sig: "(args: { label: string; points: P3[]; target: P3 }): NetTiming",
        handler: Arc::new(|sessions, ws_id, args| {
            let label = args.get("label").and_then(Value::as_str).ok_or("missing `label`")?;
            let pts = parse_p3_list(args.get("points").ok_or("missing `points`")?, "points")?;
            let target = parse_p3(args.get("target").ok_or("missing `target`")?, "target")?;
            sessions.with_ws_mut(ws_id, |ws| {
                let hdl = ensure_hdl(ws)?;
                let nt = hdl
                    .router
                    .or_into(label, &pts, target)
                    .map_err(|e| format!("or_into {label}: {e}"))?;
                Ok(json!({
                    "label": label,
                    "repeaters": nt.repeaters,
                    "delay_gt": nt.delay_gt,
                    "length": nt.length
                }))
            })
        }),
    });

    for (op_name, kind_tag, desc) in [
        (
            "hdl.glow_riser_up",
            "glow",
            "Build a compact 2×1 alternating glowstone/glass upward riser (packs at pitch 2!).",
        ),
        (
            "hdl.glass_tower_up",
            "glass",
            "Build a 3×2 glass+dust spiral upward tower.",
        ),
        (
            "hdl.spiral_drop_down",
            "spiral",
            "Build a 3×3 downward spiral drop tower.",
        ),
    ] {
        reg.register(OpSpec {
            name: op_name,
            domain: "hdl",
            summary: desc,
            tags: &["vertical", "riser", "tower", "drop", "board_router"],
            mutates: true,
            long_running: false,
            args_schema: json!({
                "type": "object",
                "required": ["label", "x", "z", "y_lo", "y_hi", "entry_from", "exit_to"],
                "properties": {
                    "label": { "type": "string" },
                    "x": { "type": "integer" },
                    "z": { "type": "integer" },
                    "y_lo": { "type": "integer" },
                    "y_hi": { "type": "integer" },
                    "entry_from": { "type": "string", "enum": ["north", "south", "east", "west"] },
                    "exit_to": { "type": "string", "enum": ["north", "south", "east", "west"] }
                }
            }),
            ts_sig: "(args: { label: string; x: number; z: number; y_lo: number; y_hi: number; entry_from: Dir; exit_to: Dir }): { entry: P3; exit: P3; repeaters: number; delay_gt: number }",
            handler: Arc::new(move |sessions, ws_id, args| {
                let label = args.get("label").and_then(Value::as_str).ok_or("missing `label`")?;
                let x = args.get("x").and_then(Value::as_i64).ok_or("missing `x`")? as i32;
                let z = args.get("z").and_then(Value::as_i64).ok_or("missing `z`")? as i32;
                let y_lo = args.get("y_lo").and_then(Value::as_i64).ok_or("missing `y_lo`")? as i32;
                let y_hi = args.get("y_hi").and_then(Value::as_i64).ok_or("missing `y_hi`")? as i32;
                let ef = parse_dir(args.get("entry_from").and_then(Value::as_str).ok_or("missing `entry_from`")?)?;
                let et = parse_dir(args.get("exit_to").and_then(Value::as_str).ok_or("missing `exit_to`")?)?;
                sessions.with_ws_mut(ws_id, |ws| {
                    let hdl = ensure_hdl(ws)?;
                    let ep = match kind_tag {
                        "glow" => hdl.router.glow_riser_up(label, x, z, y_lo, y_hi, ef, et),
                        "glass" => hdl.router.glass_tower_up(label, x, z, y_lo, y_hi, ef, et),
                        _ => hdl.router.spiral_drop_down(label, x, z, y_hi, y_lo, ef, et),
                    }
                    .map_err(|e| format!("{op_name} {label}: {e}"))?;
                    Ok(json!({
                        "label": label,
                        "entry": [ep.entry.0, ep.entry.1, ep.entry.2],
                        "exit": [ep.exit.0, ep.exit.1, ep.exit.2],
                        "repeaters": ep.repeaters,
                        "delay_gt": ep.delay_gt
                    }))
                })
            }),
        });
    }

    reg.register(OpSpec {
        name: "hdl.equalize_delay",
        domain: "hdl",
        summary: "Insert extra game ticks of delay along an existing straight wire run by adjusting repeater delays.",
        tags: &["timing", "delay", "clock", "equalize"],
        mutates: true,
        long_running: false,
        args_schema: json!({
            "type": "object",
            "required": ["start", "dx", "dz", "extra_gt"],
            "properties": {
                "start": { "type": "array", "items": { "type": "integer" }, "minItems": 3, "maxItems": 3 },
                "dx": { "type": "integer" },
                "dz": { "type": "integer" },
                "extra_gt": { "type": "integer", "minimum": 0 }
            }
        }),
        ts_sig: "(args: { start: P3; dx: number; dz: number; extra_gt: number }): { added_gt: number }",
        handler: Arc::new(|sessions, ws_id, args| {
            let start = parse_p3(args.get("start").ok_or("missing `start`")?, "start")?;
            let dx = args.get("dx").and_then(Value::as_i64).ok_or("missing `dx`")? as i32;
            let dz = args.get("dz").and_then(Value::as_i64).ok_or("missing `dz`")? as i32;
            let extra = args.get("extra_gt").and_then(Value::as_u64).ok_or("missing `extra_gt`")? as u32;
            sessions.with_ws_mut(ws_id, |ws| {
                let hdl = ensure_hdl(ws)?;
                let added = hdl
                    .router
                    .equalize_delay(start, dx, dz, extra)
                    .map_err(|e| format!("equalize_delay: {e}"))?;
                Ok(json!({ "added_gt": added }))
            })
        }),
    });

    reg.register(OpSpec {
        name: "hdl.put_block",
        domain: "hdl",
        summary: "Place or replace a single block state on the HDL board (`replace=true` overwrites existing cells).",
        tags: &["block", "edit", "hdl"],
        mutates: true,
        long_running: false,
        args_schema: json!({
            "type": "object",
            "required": ["pos", "state"],
            "properties": {
                "pos": { "type": "array", "items": { "type": "integer" }, "minItems": 3, "maxItems": 3 },
                "state": { "type": "string" },
                "replace": { "type": "boolean", "default": false },
                "with_glass_floor": { "type": "boolean", "default": false },
                "label": { "type": "string" }
            }
        }),
        ts_sig: "(args: { pos: P3; state: string; replace?: boolean; with_glass_floor?: boolean; label?: string }): { ok: boolean }",
        handler: Arc::new(|sessions, ws_id, args| {
            let pos = parse_p3(args.get("pos").ok_or("missing `pos`")?, "pos")?;
            let state = args.get("state").and_then(Value::as_str).ok_or("missing `state`")?;
            let replace = args.get("replace").and_then(Value::as_bool).unwrap_or(false);
            let glass = args.get("with_glass_floor").and_then(Value::as_bool).unwrap_or(false);
            let label = args.get("label").and_then(Value::as_str);
            sessions.with_ws_mut(ws_id, |ws| {
                let hdl = ensure_hdl(ws)?;
                if replace {
                    hdl.router.replace(pos, state).map_err(|e| e.to_string())?;
                } else if glass {
                    hdl.router.on(pos, state).map_err(|e| e.to_string())?;
                } else {
                    hdl.router.put(pos, state).map_err(|e| e.to_string())?;
                }
                if let Some(l) = label {
                    hdl.router.tile.build.labels.insert(pos, l.to_string());
                }
                Ok(json!({ "ok": true, "pos": [pos.0, pos.1, pos.2], "state": state }))
            })
        }),
    });

    reg.register(OpSpec {
        name: "hdl.add_input",
        domain: "hdl",
        summary: "Place a named input lever pin on the HDL board (ready for routing or sim.poke).",
        tags: &["input", "lever", "pin", "clock"],
        mutates: true,
        long_running: false,
        args_schema: json!({
            "type": "object",
            "required": ["name", "pos"],
            "properties": {
                "name": { "type": "string" },
                "pos": { "type": "array", "items": { "type": "integer" }, "minItems": 3, "maxItems": 3 }
            }
        }),
        ts_sig: "(args: { name: string; pos: P3 }): { name: string; pos: P3 }",
        handler: Arc::new(|sessions, ws_id, args| {
            let name = args.get("name").and_then(Value::as_str).ok_or("missing `name`")?;
            let pos = parse_p3(args.get("pos").ok_or("missing `pos`")?, "pos")?;
            sessions.with_ws_mut(ws_id, |ws| {
                let hdl = ensure_hdl(ws)?;
                hdl.router.input(name, pos).map_err(|e| e.to_string())?;
                Ok(json!({ "name": name, "pos": [pos.0, pos.1, pos.2] }))
            })
        }),
    });

    // ---- 3. DRC, Timing, Composition, and Pin Inspection ----

    reg.register(OpSpec {
        name: "hdl.drc",
        domain: "hdl",
        summary: "Run full 3D redstone crosstalk DRC (`HORIZ` + `DIAG_UP`) on the HDL board.",
        tags: &["drc", "crosstalk", "verify", "check"],
        mutates: false,
        long_running: false,
        args_schema: json!({
            "type": "object",
            "properties": {
                "limit": { "type": "integer", "default": 50 },
                "include_internal": { "type": "boolean", "default": false }
            }
        }),
        ts_sig: "(args?: { limit?: number; include_internal?: boolean }): { clean: boolean; crosstalk_pairs: number; issues: any[] }",
        handler: Arc::new(|sessions, ws_id, args| {
            let limit = args.get("limit").and_then(Value::as_u64).unwrap_or(50) as usize;
            sessions.with_ws(ws_id, |ws| {
                let Some(hdl) = &ws.hdl else {
                    return Err("workspace has no HDL board".into());
                };
                let include_internal = args
                    .get("include_internal")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let issues = check_crosstalk(&hdl.router.tile);
                let mut pairs: BTreeSet<(String, String, String)> = BTreeSet::new();
                let mut detailed = Vec::new();
                let mut internal_skipped = 0usize;
                for iss in &issues {
                    let kind = format!("{:?}", iss.kind);
                    if !include_internal
                        && (kind == "UnlabeledDust"
                            || (iss.net.is_none() && iss.other_net.is_none()))
                    {
                        internal_skipped += 1;
                        continue;
                    }
                    let na = iss.net.as_deref().unwrap_or("<tile>").to_string();
                    let nb = iss.other_net.as_deref().unwrap_or("<tile>").to_string();
                    let (a, b) = if na <= nb {
                        (na.clone(), nb.clone())
                    } else {
                        (nb.clone(), na.clone())
                    };
                    if pairs.insert((kind.clone(), a, b)) && detailed.len() < limit {
                        detailed.push(json!({
                            "kind": kind,
                            "net_a": na,
                            "pos_a": [iss.pos.0, iss.pos.1, iss.pos.2],
                            "net_b": nb,
                            "pos_b": iss.other.map(|p| [p.0, p.1, p.2]),
                            "message": iss.message
                        }));
                    }
                }
                Ok(json!({
                    "clean": pairs.is_empty(),
                    "crosstalk_pairs": pairs.len(),
                    "internal_tile_notices": internal_skipped,
                    "issues": detailed
                }))
            })
        }),
    });

    reg.register(OpSpec {
        name: "hdl.timing",
        domain: "hdl",
        summary: "Inspect cumulative `TimingBudget` critical paths, repeater counts, and wire lengths.",
        tags: &["timing", "sta", "critical_path", "delay"],
        mutates: false,
        long_running: false,
        args_schema: json!({
            "type": "object",
            "properties": {
                "top_n": { "type": "integer", "default": 10 }
            }
        }),
        ts_sig: "(args?: { top_n?: number }): { nets: number; total_repeaters: number; max_delay_gt: number; top_paths: any[] }",
        handler: Arc::new(|sessions, ws_id, args| {
            let top_n = args.get("top_n").and_then(Value::as_u64).unwrap_or(10) as usize;
            sessions.with_ws(ws_id, |ws| {
                let Some(hdl) = &ws.hdl else {
                    return Err("workspace has no HDL board".into());
                };
                let tb = &hdl.router.timing;
                let top: Vec<Value> = tb
                    .critical_paths(top_n)
                    .into_iter()
                    .map(|n| {
                        json!({
                            "name": n.name,
                            "delay_gt": n.delay_gt,
                            "repeaters": n.repeaters,
                            "torches": n.torches,
                            "length": n.length
                        })
                    })
                    .collect();
                Ok(json!({
                    "nets": tb.nets().len(),
                    "total_repeaters": tb.total_repeaters(),
                    "total_torches": tb.total_torches(),
                    "total_length": tb.total_length(),
                    "max_delay_gt": tb.max_delay_gt(),
                    "top_paths": top
                }))
            })
        }),
    });

    reg.register(OpSpec {
        name: "hdl.export_port",
        domain: "hdl",
        summary: "Export/publish a named module input or output port on any HDL or schematic-backed workspace (from direct `pins` coordinates or forwarded from a placed instance) so other workspaces can instantiate it via `hdl.place_workspace`.",
        tags: &["port", "export", "module", "interface", "compose"],
        mutates: true,
        long_running: false,
        args_schema: json!({
            "type": "object",
            "required": ["name", "direction"],
            "properties": {
                "name": { "type": "string", "description": "Public port name (e.g. \"a\", \"y\", \"clk\")" },
                "direction": { "type": "string", "enum": ["in", "out"] },
                "pins": { "type": "array", "items": { "type": "array", "items": { "type": "integer" }, "minItems": 3, "maxItems": 3 }, "description": "Direct raw pin coordinates on this workspace" },
                "from_instance": { "type": "string", "description": "Forward pins from an existing placed instance on this board" },
                "from_port": { "type": "string", "description": "Port name on `from_instance` (defaults to `name`)" }
            }
        }),
        ts_sig: "(args: { name: string; direction: 'in'|'out'; pins?: P3[]; from_instance?: string; from_port?: string }): { port: string; direction: string; width: number; pins: P3[] }",
        handler: Arc::new(|sessions, ws_id, args| {
            let port_name = args
                .get("name")
                .and_then(Value::as_str)
                .ok_or("missing string `name`")?
                .to_string();
            let dir = args
                .get("direction")
                .and_then(Value::as_str)
                .ok_or("missing `direction` ('in' or 'out')")?;
            let is_in = match dir.to_ascii_lowercase().as_str() {
                "in" | "input" => true,
                "out" | "output" => false,
                other => return Err(format!("invalid direction {other:?}; expected 'in' or 'out'")),
            };
            let explicit_pins = args
                .get("pins")
                .map(|v| parse_p3_list(v, "pins"))
                .transpose()?;
            let from_inst = args.get("from_instance").and_then(Value::as_str);
            let from_port = args
                .get("from_port")
                .and_then(Value::as_str)
                .unwrap_or(&port_name);

            sessions.with_ws_mut(ws_id, |ws| {
                // Works on both HDL boards and schematic-backed workspaces (storing exported ports in `ws.hdl`).
                let hdl = ws.hdl.get_or_insert_with(HdlBoardState::default);
                let pts: Vec<Point> = if let Some(p) = explicit_pins {
                    p
                } else if let Some(iname) = from_inst {
                    let meta = hdl
                        .instances
                        .get(iname)
                        .ok_or_else(|| format!("unknown instance {iname:?}"))?;
                    let src = if is_in {
                        meta.inputs.get(from_port).or_else(|| meta.outputs.get(from_port))
                    } else {
                        meta.outputs.get(from_port).or_else(|| meta.inputs.get(from_port))
                    }
                    .ok_or_else(|| format!("instance {iname:?} has no port {from_port:?}"))?;
                    src.iter().map(|p| (p[0], p[1], p[2])).collect()
                } else {
                    return Err("hdl.export_port requires either `pins` or `from_instance`".into());
                };
                let pins_json: Vec<[i32; 3]> = pts.iter().map(|&(x, y, z)| [x, y, z]).collect();
                if is_in {
                    hdl.router.tile.inputs.insert(port_name.clone(), pts);
                } else {
                    hdl.router.tile.outputs.insert(port_name.clone(), pts);
                }
                Ok(json!({
                    "port": port_name,
                    "direction": if is_in { "in" } else { "out" },
                    "width": pins_json.len(),
                    "pins": pins_json
                }))
            })
        }),
    });

    reg.register(OpSpec {
        name: "hdl.place_workspace",
        domain: "hdl",
        summary: "Instantiate another workspace (HDL or schematic, live or pinned snapshot) as a reusable child module tile at `origin`, with optional `inputs`/`outputs` declarations, `normalize_origin`, `rotate_y`, `mirror_x`/`mirror_z`, and cross-project lineage.",
        tags: &["compose", "workspace", "module", "subcircuit", "multi-agent", "tile"],
        mutates: true,
        long_running: false,
        args_schema: common_tile_schema(json!({
            "source_workspace": { "type": "string", "description": "ID of the source workspace to instantiate" },
            "snapshot": { "type": "string", "description": "Optional pinned checkpoint label on `source_workspace`" },
            "include_instance_ports": { "type": "boolean", "description": "Inherit placed child instance ports when source workspace has no explicit exported ports (default: true when explicit ports are empty)" },
            "normalize_origin": { "type": "boolean", "default": false, "description": "Shift extracted workspace min corner to [0,0,0] before attaching overrides and placing at `origin`" },
            "inputs": {
                "type": "object",
                "description": "Optional input pin declarations Record<string, P3[]> (ideal when placing a schematic workspace opened via workspace(open))",
                "additionalProperties": { "type": "array", "items": { "type": "array", "items": { "type": "integer" }, "minItems": 3, "maxItems": 3 } }
            },
            "outputs": {
                "type": "object",
                "description": "Optional output pin declarations Record<string, P3[]>",
                "additionalProperties": { "type": "array", "items": { "type": "array", "items": { "type": "integer" }, "minItems": 3, "maxItems": 3 } }
            }
        })),
        ts_sig: "(args: { name: string; source_workspace: string; snapshot?: string; origin?: P3; rotate_y?: 0|90|180|270; mirror_x?: boolean; mirror_z?: boolean; normalize_origin?: boolean; inputs?: Record<string, P3[]>; outputs?: Record<string, P3[]>; include_instance_ports?: boolean }): PlacedTile & { source_workspace: string; source_revision: number }",
        handler: Arc::new(|sessions, ws_id, args| {
            let (inst, origin, rot_y, mx, mz) = parse_placement_common(args)?;
            let src_ws = args
                .get("source_workspace")
                .and_then(Value::as_str)
                .ok_or("missing string `source_workspace`")?
                .to_string();
            if src_ws == ws_id {
                return Err("cannot instantiate a workspace inside itself".into());
            }
            let snap_label = args
                .get("snapshot")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            let include_inst_ports = args.get("include_instance_ports").and_then(Value::as_bool);
            let normalize_origin = args
                .get("normalize_origin")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let extra_inputs = parse_port_map(args.get("inputs"), "inputs")?;
            let extra_outputs = parse_port_map(args.get("outputs"), "outputs")?;

            let (mut tile, src_rev, kind_tag) =
                sessions.extract_workspace_tile(&src_ws, snap_label.as_deref(), include_inst_ports)?;

            if normalize_origin {
                normalize_tile_origin(&mut tile);
            }
            for (k, pts) in extra_inputs {
                tile.inputs.insert(k, pts);
            }
            for (k, pts) in extra_outputs {
                tile.outputs.insert(k, pts);
            }
            if rot_y != 0 {
                tile = rotate_tile_y(tile, rot_y)?;
            }
            if mx || mz {
                tile = mirror(tile, if mx { -1 } else { 1 }, if mz { -1 } else { 1 });
            }

            sessions.with_ws_mut(ws_id, |ws| {
                let hdl = ensure_hdl(ws)?;
                let mut placed =
                    place_tile_and_record(hdl, &inst, &kind_tag, tile, origin, mx, mz)?;
                ws.dependencies.push(WorkspaceDependency {
                    source_workspace: src_ws.clone(),
                    source_snapshot: snap_label.clone(),
                    source_revision: src_rev,
                    instance_name: inst.clone(),
                    origin: [origin.0, origin.1, origin.2],
                    embedded_at_ms: now_unix_ms(),
                });
                if let Some(obj) = placed.as_object_mut() {
                    obj.insert("source_workspace".into(), json!(src_ws));
                    obj.insert("source_snapshot".into(), json!(snap_label));
                    obj.insert("source_revision".into(), json!(src_rev));
                }
                Ok(placed)
            })
        }),
    });

    reg.register(OpSpec {
        name: "hdl.sync_workspace",
        domain: "hdl",
        summary: "Refresh a previously placed workspace instance in-place from the latest revision (or a new snapshot) of its source workspace, clearing staleness without disturbing external routed wires.",
        tags: &["compose", "sync", "stale", "workspace", "multi-agent", "update"],
        mutates: true,
        long_running: false,
        args_schema: json!({
            "type": "object",
            "required": ["instance"],
            "properties": {
                "instance": { "type": "string", "description": "Instance name previously placed via hdl.place_workspace" },
                "snapshot": { "type": "string", "description": "Optional new snapshot label on source workspace (omit for latest live revision)" },
                "include_instance_ports": { "type": "boolean" }
            }
        }),
        ts_sig: "(args: { instance: string; snapshot?: string; include_instance_ports?: boolean }): PlacedTile & { synced_from_rev: number; synced_to_rev: number }",
        handler: Arc::new(|sessions, ws_id, args| {
            let inst_name = args
                .get("instance")
                .and_then(Value::as_str)
                .ok_or("hdl.sync_workspace requires string `instance`")?
                .to_string();
            let snap_override = args
                .get("snapshot")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            let include_inst_ports = args.get("include_instance_ports").and_then(Value::as_bool);

            // 1. Read dependency & placement metadata
            let (src_ws, old_rev, origin, mx, mz) = sessions.with_ws(ws_id, |ws| {
                let dep = ws
                    .dependencies
                    .iter()
                    .find(|d| d.instance_name == inst_name)
                    .ok_or_else(|| format!("instance {inst_name:?} is not a workspace dependency"))?;
                let hdl = ws.hdl.as_ref().ok_or("workspace has no HDL board")?;
                let meta = hdl
                    .instances
                    .get(&inst_name)
                    .ok_or_else(|| format!("unknown instance {inst_name:?}"))?;
                Ok((
                    dep.source_workspace.clone(),
                    dep.source_revision,
                    (meta.origin[0], meta.origin[1], meta.origin[2]),
                    meta.mirror_x,
                    meta.mirror_z,
                ))
            })?;

            // 2. Extract fresh tile from source workspace
            let (mut tile, new_rev, kind_tag) =
                sessions.extract_workspace_tile(&src_ws, snap_override.as_deref(), include_inst_ports)?;
            if mx || mz {
                tile = mirror(tile, if mx { -1 } else { 1 }, if mz { -1 } else { 1 });
            }

            // 3. Atomically swap the instance's blocks & pins in-place
            sessions.with_ws_mut(ws_id, |ws| {
                let backup = ws.capture_snapshot();
                let res = (|| -> Result<Value, String> {
                    let hdl = ensure_hdl(ws)?;
                    let old_meta = hdl
                        .instances
                        .remove(&inst_name)
                        .ok_or_else(|| format!("unknown instance {inst_name:?}"))?;

                    // Remove exact cells previously placed by this instance (preserving external wires)
                    for [x, y, z] in &old_meta.occupied_cells {
                        hdl.router.tile.build.cells.remove(&(*x, *y, *z));
                        hdl.router.tile.build.labels.remove(&(*x, *y, *z));
                    }
                    // Also remove stale prefixed pins on the board
                    let pfx = format!("{inst_name}.");
                    hdl.router.tile.inputs.retain(|k, _| !k.starts_with(&pfx));
                    hdl.router.tile.outputs.retain(|k, _| !k.starts_with(&pfx));

                    let mut placed =
                        place_tile_and_record(hdl, &inst_name, &kind_tag, tile, origin, mx, mz)?;

                    // Update dependency record to new revision & snapshot
                    if let Some(dep) = ws
                        .dependencies
                        .iter_mut()
                        .find(|d| d.instance_name == inst_name)
                    {
                        dep.source_revision = new_rev;
                        dep.source_snapshot = snap_override.clone();
                        dep.embedded_at_ms = now_unix_ms();
                    }
                    if let Some(obj) = placed.as_object_mut() {
                        obj.insert("source_workspace".into(), json!(src_ws));
                        obj.insert("source_snapshot".into(), json!(snap_override));
                        obj.insert("synced_from_rev".into(), json!(old_rev));
                        obj.insert("synced_to_rev".into(), json!(new_rev));
                    }
                    Ok(placed)
                })();
                if res.is_err() {
                    ws.restore_snapshot(backup);
                }
                res
            })
        }),
    });

    reg.register(OpSpec {
        name: "hdl.pins",
        domain: "hdl",
        summary: "Return all named input/output pin coordinates and placed tile instances on the HDL board.",
        tags: &["pins", "ports", "instances", "inspect"],
        mutates: false,
        long_running: false,
        args_schema: json!({ "type": "object", "properties": {} }),
        ts_sig: "(args?: {}): { inputs: Record<string, P3[]>; outputs: Record<string, P3[]>; instances: Record<string, any> }",
        handler: Arc::new(|sessions, ws_id, _args| sessions.with_ws(ws_id, |ws| Ok(ws.pins_json()))),
    });

    // Keep unused import clean if BoardRouter isn't referenced directly outside HdlBoardState:
    let _ = std::marker::PhantomData::<BoardRouter>;
}
