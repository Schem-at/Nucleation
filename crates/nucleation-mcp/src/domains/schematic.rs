//! `schematic.*` domain — direct voxel/schematic loading, block editing, cuboid fill,
//! paginated box/slice queries, palette stats, and workspace diffing.

use std::collections::BTreeMap;
use std::sync::Arc;

use serde_json::{json, Value};

use crate::domains::parse_p3;
use crate::registry::{OpRegistry, OpSpec};
use crate::session::{now_unix_ms, WorkspaceDependency, WorkspaceKind};

pub fn register(reg: &mut OpRegistry) {
    reg.register_domain(
        "schematic",
        "Direct UniversalSchematic voxel editing: load files, set/fill blocks, query boxes & Y-slices, inspect palette, and diff workspaces.",
    );

    reg.register(OpSpec {
        name: "schematic.load",
        domain: "schematic",
        summary: "Load an existing schematic file (.schem, .litematic, .snbt, etc.) into the workspace.",
        tags: &["schematic", "load", "file", "import"],
        mutates: true,
        long_running: false,
        args_schema: json!({
            "type": "object",
            "required": ["path"],
            "properties": {
                "path": { "type": "string" }
            }
        }),
        ts_sig: "(args: { path: string }): { blocks: number; bounds: any }",
        handler: Arc::new(|sessions, ws_id, args| {
            let path = args.get("path").and_then(Value::as_str).ok_or("missing `path`")?;
            let bytes = std::fs::read(path).map_err(|e| format!("read {path}: {e}"))?;
            let schem = {
                let mgr = nucleation::formats::manager::get_manager();
                let guard = mgr.lock().map_err(|e| e.to_string())?;
                guard
                    .read(&bytes)
                    .map_err(|e| format!("decode {path}: {e:?}"))?
            };
            sessions.with_ws_mut(ws_id, |ws| {
                ws.schematic = schem;
                ws.kind = WorkspaceKind::Schematic;
                ws.hdl = None;
                Ok(ws.summary_json())
            })
        }),
    });

    reg.register(OpSpec {
        name: "schematic.set_blocks",
        domain: "schematic",
        summary: "Set one or more block states directly (`blocks: [{ pos: [x,y,z], state }]`).",
        tags: &["schematic", "set", "blocks", "edit"],
        mutates: true,
        long_running: false,
        args_schema: json!({
            "type": "object",
            "required": ["blocks"],
            "properties": {
                "blocks": {
                    "type": "array",
                    "items": {
                        "type": "object",
                        "required": ["pos", "state"],
                        "properties": {
                            "pos": { "type": "array", "items": { "type": "integer" }, "minItems": 3, "maxItems": 3 },
                            "state": { "type": "string" }
                        }
                    }
                }
            }
        }),
        ts_sig: "(args: { blocks: Array<{ pos: P3; state: string }> }): { updated: number }",
        handler: Arc::new(|sessions, ws_id, args| {
            let arr = args
                .get("blocks")
                .and_then(Value::as_array)
                .ok_or("missing `blocks` array")?;
            let mut parsed = Vec::with_capacity(arr.len());
            for (i, item) in arr.iter().enumerate() {
                let p = parse_p3(
                    item.get("pos").ok_or_else(|| format!("blocks[{i}] missing pos"))?,
                    "pos",
                )?;
                let st = item
                    .get("state")
                    .and_then(Value::as_str)
                    .ok_or_else(|| format!("blocks[{i}] missing state"))?
                    .to_string();
                parsed.push((p, st));
            }
            sessions.with_ws_mut(ws_id, |ws| {
                let count = parsed.len();
                if ws.kind == WorkspaceKind::Hdl {
                    let hdl = ws.hdl.as_mut().ok_or("missing HDL state")?;
                    for ((x, y, z), st) in parsed {
                        if st == "minecraft:air" {
                            hdl.router.tile.build.cells.remove(&(x, y, z));
                        } else {
                            hdl.router.tile.build.cells.insert((x, y, z), st);
                        }
                    }
                } else {
                    for ((x, y, z), st) in parsed {
                        ws.schematic
                            .set_block_from_string(x, y, z, &st)
                            .map_err(|e| format!("set ({x},{y},{z})={st}: {e}"))?;
                    }
                }
                Ok(json!({ "updated": count }))
            })
        }),
    });

    reg.register(OpSpec {
        name: "schematic.fill",
        domain: "schematic",
        summary: "Fill an inclusive 3D cuboid `min..=max` with `state`.",
        tags: &["schematic", "fill", "cuboid", "edit"],
        mutates: true,
        long_running: false,
        args_schema: json!({
            "type": "object",
            "required": ["min", "max", "state"],
            "properties": {
                "min": { "type": "array", "items": { "type": "integer" }, "minItems": 3, "maxItems": 3 },
                "max": { "type": "array", "items": { "type": "integer" }, "minItems": 3, "maxItems": 3 },
                "state": { "type": "string" }
            }
        }),
        ts_sig: "(args: { min: P3; max: P3; state: string }): { filled: number }",
        handler: Arc::new(|sessions, ws_id, args| {
            let a = parse_p3(args.get("min").ok_or("missing `min`")?, "min")?;
            let b = parse_p3(args.get("max").ok_or("missing `max`")?, "max")?;
            let st = args.get("state").and_then(Value::as_str).ok_or("missing `state`")?;
            let lo = (a.0.min(b.0), a.1.min(b.1), a.2.min(b.2));
            let hi = (a.0.max(b.0), a.1.max(b.1), a.2.max(b.2));
            let vol = (hi.0 - lo.0 + 1) as i64 * (hi.1 - lo.1 + 1) as i64 * (hi.2 - lo.2 + 1) as i64;
            if vol > 500_000 {
                return Err(format!("cuboid volume {vol} exceeds 500,000-block safety cap"));
            }
            sessions.with_ws_mut(ws_id, |ws| {
                let mut n = 0usize;
                for x in lo.0..=hi.0 {
                    for y in lo.1..=hi.1 {
                        for z in lo.2..=hi.2 {
                            if ws.kind == WorkspaceKind::Hdl {
                                let hdl = ws.hdl.as_mut().ok_or("missing HDL state")?;
                                if st == "minecraft:air" {
                                    hdl.router.tile.build.cells.remove(&(x, y, z));
                                } else {
                                    hdl.router.tile.build.cells.insert((x, y, z), st.to_string());
                                }
                            } else {
                                ws.schematic
                                    .set_block_from_string(x, y, z, st)
                                    .map_err(|e| format!("fill ({x},{y},{z}): {e}"))?;
                            }
                            n += 1;
                        }
                    }
                }
                Ok(json!({ "filled": n }))
            })
        }),
    });

    reg.register(OpSpec {
        name: "schematic.slice",
        domain: "schematic",
        summary: "Return paginated non-air blocks on a horizontal Y layer (optionally filtered by X/Z bounds).",
        tags: &["schematic", "slice", "inspect", "query"],
        mutates: false,
        long_running: false,
        args_schema: json!({
            "type": "object",
            "required": ["y"],
            "properties": {
                "y": { "type": "integer" },
                "limit": { "type": "integer", "default": 200 }
            }
        }),
        ts_sig: "(args: { y: number; limit?: number }): { y: number; total_on_layer: number; blocks: any[] }",
        handler: Arc::new(|sessions, ws_id, args| {
            let y_target = args.get("y").and_then(Value::as_i64).ok_or("missing `y`")? as i32;
            let limit = args.get("limit").and_then(Value::as_u64).unwrap_or(200) as usize;
            sessions.with_ws(ws_id, |ws| {
                let build = ws.materialized_build();
                let mut total = 0usize;
                let mut blocks = Vec::new();
                for (&(x, y, z), st) in &build.cells {
                    if y == y_target {
                        total += 1;
                        if blocks.len() < limit {
                            blocks.push(json!({
                                "pos": [x, y, z],
                                "state": st,
                                "label": build.labels.get(&(x, y, z))
                            }));
                        }
                    }
                }
                Ok(json!({
                    "y": y_target,
                    "total_on_layer": total,
                    "returned": blocks.len(),
                    "blocks": blocks
                }))
            })
        }),
    });

    reg.register(OpSpec {
        name: "schematic.query_box",
        domain: "schematic",
        summary: "Return paginated non-air blocks inside an inclusive 3D bounding box `min..=max`.",
        tags: &["schematic", "box", "region", "query"],
        mutates: false,
        long_running: false,
        args_schema: json!({
            "type": "object",
            "required": ["min", "max"],
            "properties": {
                "min": { "type": "array", "items": { "type": "integer" }, "minItems": 3, "maxItems": 3 },
                "max": { "type": "array", "items": { "type": "integer" }, "minItems": 3, "maxItems": 3 },
                "limit": { "type": "integer", "default": 200 }
            }
        }),
        ts_sig: "(args: { min: P3; max: P3; limit?: number }): { total_in_box: number; blocks: any[] }",
        handler: Arc::new(|sessions, ws_id, args| {
            let a = parse_p3(args.get("min").ok_or("missing `min`")?, "min")?;
            let b = parse_p3(args.get("max").ok_or("missing `max`")?, "max")?;
            let limit = args.get("limit").and_then(Value::as_u64).unwrap_or(200) as usize;
            let lo = (a.0.min(b.0), a.1.min(b.1), a.2.min(b.2));
            let hi = (a.0.max(b.0), a.1.max(b.1), a.2.max(b.2));
            sessions.with_ws(ws_id, |ws| {
                let build = ws.materialized_build();
                let mut total = 0usize;
                let mut blocks = Vec::new();
                for (&(x, y, z), st) in &build.cells {
                    if x >= lo.0 && x <= hi.0 && y >= lo.1 && y <= hi.1 && z >= lo.2 && z <= hi.2 {
                        total += 1;
                        if blocks.len() < limit {
                            blocks.push(json!({
                                "pos": [x, y, z],
                                "state": st,
                                "label": build.labels.get(&(x, y, z))
                            }));
                        }
                    }
                }
                Ok(json!({
                    "total_in_box": total,
                    "returned": blocks.len(),
                    "blocks": blocks
                }))
            })
        }),
    });

    reg.register(OpSpec {
        name: "schematic.palette",
        domain: "schematic",
        summary: "Return top block types and counts across the workspace.",
        tags: &["schematic", "palette", "stats", "materials"],
        mutates: false,
        long_running: false,
        args_schema: json!({
            "type": "object",
            "properties": {
                "top_n": { "type": "integer", "default": 25 }
            }
        }),
        ts_sig: "(args?: { top_n?: number }): { total_blocks: number; unique_blocks: number; top: any[] }",
        handler: Arc::new(|sessions, ws_id, args| {
            let top_n = args.get("top_n").and_then(Value::as_u64).unwrap_or(25) as usize;
            sessions.with_ws(ws_id, |ws| {
                let build = ws.materialized_build();
                let mut counts: BTreeMap<String, usize> = BTreeMap::new();
                for st in build.cells.values() {
                    let base = st.split('[').next().unwrap_or(st).to_string();
                    *counts.entry(base).or_insert(0) += 1;
                }
                let unique = counts.len();
                let mut pairs: Vec<(String, usize)> = counts.into_iter().collect();
                pairs.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
                let top: Vec<Value> = pairs
                    .into_iter()
                    .take(top_n)
                    .map(|(block, count)| json!({ "block": block, "count": count }))
                    .collect();
                Ok(json!({
                    "total_blocks": build.cells.len(),
                    "unique_blocks": unique,
                    "top": top
                }))
            })
        }),
    });

    reg.register(OpSpec {
        name: "schematic.diff",
        domain: "schematic",
        summary: "Diff the workspace against another workspace (`other_workspace`) and report added/removed/changed block counts.",
        tags: &["schematic", "diff", "compare"],
        mutates: false,
        long_running: false,
        args_schema: json!({
            "type": "object",
            "required": ["other_workspace"],
            "properties": {
                "other_workspace": { "type": "string" },
                "sample_limit": { "type": "integer", "default": 30 }
            }
        }),
        ts_sig: "(args: { other_workspace: string; sample_limit?: number }): { identical: boolean; added: number; removed: number; changed: number; samples: any[] }",
        handler: Arc::new(|sessions, ws_id, args| {
            let other = args
                .get("other_workspace")
                .and_then(Value::as_str)
                .ok_or("missing `other_workspace`")?;
            let limit = args.get("sample_limit").and_then(Value::as_u64).unwrap_or(30) as usize;
            sessions.with_two_ws(ws_id, other, |wa, wb| {
                let ba = wa.materialized_build();
                let bb = wb.materialized_build();
                let mut added = 0usize;
                let mut removed = 0usize;
                let mut changed = 0usize;
                let mut samples = Vec::new();
                for (p, sa) in &ba.cells {
                    match bb.cells.get(p) {
                        None => {
                            removed += 1;
                            if samples.len() < limit {
                                samples.push(json!({ "kind": "removed", "pos": [p.0, p.1, p.2], "a": sa }));
                            }
                        }
                        Some(sb) if sb != sa => {
                            changed += 1;
                            if samples.len() < limit {
                                samples.push(json!({ "kind": "changed", "pos": [p.0, p.1, p.2], "a": sa, "b": sb }));
                            }
                        }
                        _ => {}
                    }
                }
                for (p, sb) in &bb.cells {
                    if !ba.cells.contains_key(p) {
                        added += 1;
                        if samples.len() < limit {
                            samples.push(json!({ "kind": "added", "pos": [p.0, p.1, p.2], "b": sb }));
                        }
                    }
                }
                Ok(json!({
                    "identical": added == 0 && removed == 0 && changed == 0,
                    "added": added,
                    "removed": removed,
                    "changed": changed,
                    "samples": samples
                }))
            })
        }),
    });

    reg.register(OpSpec {
        name: "schematic.paste_workspace",
        domain: "schematic",
        summary: "Paste another workspace (live or pinned snapshot) into this workspace at `offset` and record lineage.",
        tags: &["schematic", "paste", "compose", "workspace", "multi-agent"],
        mutates: true,
        long_running: false,
        args_schema: json!({
            "type": "object",
            "required": ["source_workspace"],
            "properties": {
                "source_workspace": { "type": "string" },
                "snapshot": { "type": "string" },
                "offset": { "type": "array", "items": { "type": "integer" }, "minItems": 3, "maxItems": 3 },
                "skip_air": { "type": "boolean", "default": true }
            }
        }),
        ts_sig: "(args: { source_workspace: string; snapshot?: string; offset?: P3; skip_air?: boolean }): { pasted: number; source_workspace: string; source_revision: number }",
        handler: Arc::new(|sessions, ws_id, args| {
            let src_ws = args
                .get("source_workspace")
                .and_then(Value::as_str)
                .ok_or("missing `source_workspace`")?
                .to_string();
            if src_ws == ws_id {
                return Err("cannot paste a workspace into itself".into());
            }
            let snap_label = args
                .get("snapshot")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            let offset = args
                .get("offset")
                .map(|v| parse_p3(v, "offset"))
                .transpose()?
                .unwrap_or((0, 0, 0));
            let skip_air = args.get("skip_air").and_then(Value::as_bool).unwrap_or(true);

            let (tile, src_rev, _) =
                sessions.extract_workspace_tile(&src_ws, snap_label.as_deref(), Some(false))?;

            sessions.with_ws_mut(ws_id, |ws| {
                let mut pasted = 0usize;
                for (&(x, y, z), st) in &tile.build.cells {
                    if skip_air && st == "minecraft:air" {
                        continue;
                    }
                    let tx = x + offset.0;
                    let ty = y + offset.1;
                    let tz = z + offset.2;
                    if ws.kind == WorkspaceKind::Hdl {
                        let hdl = ws.hdl.as_mut().ok_or("missing HDL state")?;
                        hdl.router
                            .tile
                            .build
                            .cells
                            .insert((tx, ty, tz), st.clone());
                    } else {
                        ws.schematic
                            .set_block_from_string(tx, ty, tz, st)
                            .map_err(|e| format!("paste ({tx},{ty},{tz})={st}: {e}"))?;
                    }
                    pasted += 1;
                }
                ws.dependencies.push(WorkspaceDependency {
                    source_workspace: src_ws.clone(),
                    source_snapshot: snap_label.clone(),
                    source_revision: src_rev,
                    instance_name: format!("paste_{src_ws}"),
                    origin: [offset.0, offset.1, offset.2],
                    embedded_at_ms: now_unix_ms(),
                });
                Ok(json!({
                    "pasted": pasted,
                    "source_workspace": src_ws,
                    "source_snapshot": snap_label,
                    "source_revision": src_rev,
                    "offset": [offset.0, offset.1, offset.2]
                }))
            })
        }),
    });
}
