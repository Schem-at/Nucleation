//! `export.*` domain — save schematics (`.schem`, `.litematic`, `.snbt`, ...),
//! export 3D meshes (`.glb`, `.usdz`), GPU render PNGs (static or live `mc-tick` state),
//! and optional Kitty Graphics Protocol framing.

use std::path::Path;
use std::sync::Arc;

use base64::Engine as _;
use serde_json::{json, Value};

use crate::kitty;
use crate::registry::{OpRegistry, OpSpec};
use crate::session::SessionManager;

fn materialize_for_export(
    sessions: &SessionManager,
    ws_id: &str,
    live_sim: bool,
) -> Result<nucleation::UniversalSchematic, String> {
    sessions.with_ws(ws_id, |ws| {
        if live_sim {
            let sim = ws
                .sim
                .as_ref()
                .ok_or("live_sim=true requested, but no simulation is loaded")?;
            sim.to_live_schematic(&ws.id)
        } else {
            ws.materialized_schematic()
        }
    })
}

pub fn register(reg: &mut OpRegistry) {
    reg.register_domain(
        "export",
        "Export workspaces to Minecraft schematic files (.schem, .litematic, .snbt), 3D meshes (.glb, .usdz), GPU PNG renders, and Kitty Graphics Protocol frames.",
    );

    reg.register(OpSpec {
        name: "export.schematic",
        domain: "export",
        summary: "Write the workspace (or its live mc-tick simulation state) to a schematic file (.litematic, .schem, .snbt, etc.).",
        tags: &["export", "save", "schem", "litematic", "snbt"],
        mutates: false,
        long_running: false,
        args_schema: json!({
            "type": "object",
            "required": ["path"],
            "properties": {
                "path": { "type": "string" },
                "format": { "type": "string", "description": "Optional explicit format override (e.g. 'litematic', 'sponge', 'snbt')" },
                "live_sim": { "type": "boolean", "default": false }
            }
        }),
        ts_sig: "(args: { path: string; format?: string; live_sim?: boolean }): { path: string; bytes: number; blocks: number }",
        handler: Arc::new(|sessions, ws_id, args| {
            let path = args.get("path").and_then(Value::as_str).ok_or("missing `path`")?;
            let fmt = args.get("format").and_then(Value::as_str);
            let live_sim = args.get("live_sim").and_then(Value::as_bool).unwrap_or(false);
            let schem = materialize_for_export(sessions, ws_id, live_sim)?;
            let blocks = schem
                .iter_blocks()
                .filter(|(_, s)| s.name.as_str() != "minecraft:air")
                .count();
            if let Some(parent) = Path::new(path).parent() {
                if !parent.as_os_str().is_empty() {
                    std::fs::create_dir_all(parent)
                        .map_err(|e| format!("mkdir {}: {e}", parent.display()))?;
                }
            }
            let encoded = {
                let mgr = nucleation::formats::manager::get_manager();
                let guard = mgr.lock().map_err(|e| e.to_string())?;
                match fmt {
                    Some(f) => guard.write(f, &schem, None),
                    None => guard.write_auto(path, &schem, None),
                }
                .map_err(|e| format!("encode schematic {path}: {e:?}"))?
            };
            std::fs::write(path, &encoded).map_err(|e| format!("write {path}: {e}"))?;
            Ok(json!({
                "path": path,
                "bytes": encoded.len(),
                "blocks": blocks,
                "live_sim": live_sim
            }))
        }),
    });

    reg.register(OpSpec {
        name: "export.mesh",
        domain: "export",
        summary: "Mesh the workspace to a 3D binary glTF (.glb) or Apple Quick Look (.usdz) file.",
        tags: &["export", "mesh", "glb", "usdz", "3d"],
        mutates: false,
        long_running: true,
        args_schema: json!({
            "type": "object",
            "required": ["path"],
            "properties": {
                "path": { "type": "string" },
                "format": { "type": "string", "enum": ["glb", "usdz"] },
                "pack": { "type": "string" },
                "live_sim": { "type": "boolean", "default": false }
            }
        }),
        ts_sig: "(args: { path: string; format?: 'glb'|'usdz'; pack?: string; live_sim?: boolean }): { path: string; format: string; bytes: number }",
        handler: Arc::new(|sessions, ws_id, args| {
            #[cfg(not(feature = "mesh"))]
            {
                let _ = (sessions, ws_id, args);
                return Err("export.mesh requires building nucleation-mcp with feature `mesh`".into());
            }
            #[cfg(feature = "mesh")]
            {
                let path = args.get("path").and_then(Value::as_str).ok_or("missing `path`")?;
                let live_sim = args.get("live_sim").and_then(Value::as_bool).unwrap_or(false);
                let pack_path = args.get("pack").and_then(Value::as_str);
                let fmt = args
                    .get("format")
                    .and_then(Value::as_str)
                    .map(|s| s.to_ascii_lowercase())
                    .unwrap_or_else(|| {
                        Path::new(path)
                            .extension()
                            .and_then(|e| e.to_str())
                            .unwrap_or("glb")
                            .to_ascii_lowercase()
                    });
                let schem = materialize_for_export(sessions, ws_id, live_sim)?;
                let source = match pack_path {
                    Some(p) => nucleation::meshing::ResourcePackSource::from_file(p)
                        .map_err(|e| format!("load pack {p}: {e:?}"))?,
                    None => nucleation::meshing::ResourcePackSource::builtin_procedural(),
                };
                let mesh = schem
                    .to_mesh(&source, &nucleation::meshing::MeshConfig::default())
                    .map_err(|e| format!("meshing: {e:?}"))?;
                let encoded = match fmt.as_str() {
                    "usdz" => mesh.to_usdz().map_err(|e| format!("encode usdz: {e:?}"))?,
                    _ => mesh.to_glb().map_err(|e| format!("encode glb: {e:?}"))?,
                };
                if let Some(parent) = Path::new(path).parent() {
                    if !parent.as_os_str().is_empty() {
                        std::fs::create_dir_all(parent)
                            .map_err(|e| format!("mkdir {}: {e}", parent.display()))?;
                    }
                }
                std::fs::write(path, &encoded).map_err(|e| format!("write {path}: {e}"))?;
                Ok(json!({
                    "path": path,
                    "format": fmt,
                    "bytes": encoded.len(),
                    "live_sim": live_sim
                }))
            }
        }),
    });

    reg.register(OpSpec {
        name: "export.render",
        domain: "export",
        summary: "Render the workspace (or live mc-tick state) to a PNG via Nucleation's wgpu renderer, with optional Kitty Graphics Protocol output or inline base64.",
        tags: &["export", "render", "png", "image", "kitty", "gpu"],
        mutates: false,
        long_running: true,
        args_schema: json!({
            "type": "object",
            "properties": {
                "path": { "type": "string", "description": "Optional output PNG path on disk" },
                "width": { "type": "integer", "default": 1280 },
                "height": { "type": "integer", "default": 720 },
                "yaw": { "type": "number", "default": 35.0 },
                "pitch": { "type": "number", "default": 30.0 },
                "zoom": { "type": "number", "default": 1.05 },
                "tight": { "type": "boolean", "default": true },
                "transparent": { "type": "boolean", "default": false },
                "live_sim": { "type": "boolean", "default": false },
                "pack": { "type": "string" },
                "inline_png": { "type": "boolean", "default": false, "description": "If true, include base64 PNG in the MCP response" },
                "kitty": { "type": "boolean", "default": false, "description": "If true, encode Kitty Graphics Protocol APC payload (or write to `kitty_tty`)" },
                "kitty_tty": { "type": "string", "description": "Optional TTY path (e.g. '/dev/tty') to write the Kitty image directly" }
            }
        }),
        ts_sig: "(args?: { path?: string; width?: number; height?: number; yaw?: number; pitch?: number; zoom?: number; tight?: boolean; transparent?: boolean; live_sim?: boolean; inline_png?: boolean; kitty?: boolean; kitty_tty?: string }): { path?: string; bytes: number; width: number; height: number }",
        handler: Arc::new(|sessions, ws_id, args| {
            #[cfg(not(feature = "render"))]
            {
                let _ = (sessions, ws_id, args);
                return Err("export.render requires building nucleation-mcp with feature `render`".into());
            }
            #[cfg(feature = "render")]
            {
                let path = args.get("path").and_then(Value::as_str);
                let live_sim = args.get("live_sim").and_then(Value::as_bool).unwrap_or(false);
                let pack_path = args.get("pack").and_then(Value::as_str);
                let inline_png = args.get("inline_png").and_then(Value::as_bool).unwrap_or(false);
                let kitty_flag = args.get("kitty").and_then(Value::as_bool).unwrap_or(false);
                let kitty_tty = args.get("kitty_tty").and_then(Value::as_str);

                let mut cfg = nucleation::rendering::RenderConfig::isometric();
                cfg.width = args.get("width").and_then(Value::as_u64).unwrap_or(1280) as u32;
                cfg.height = args.get("height").and_then(Value::as_u64).unwrap_or(720) as u32;
                cfg.yaw = args.get("yaw").and_then(Value::as_f64).unwrap_or(35.0) as f32;
                cfg.pitch = args.get("pitch").and_then(Value::as_f64).unwrap_or(30.0) as f32;
                cfg.zoom = args.get("zoom").and_then(Value::as_f64).unwrap_or(1.05) as f32;
                let tight = args.get("tight").and_then(Value::as_bool).unwrap_or(true);
                cfg.sphere_fit = !tight;
                if args.get("transparent").and_then(Value::as_bool).unwrap_or(false) {
                    cfg.background = Some([0.0, 0.0, 0.0, 0.0]);
                }

                let schem = materialize_for_export(sessions, ws_id, live_sim)?;
                let source = match pack_path {
                    Some(p) => nucleation::meshing::ResourcePackSource::from_file(p)
                        .map_err(|e| format!("load pack {p}: {e:?}"))?,
                    None => nucleation::meshing::ResourcePackSource::builtin_procedural(),
                };
                let mesh = schem
                    .to_mesh(&source, &nucleation::meshing::MeshConfig::default())
                    .map_err(|e| format!("meshing: {e:?}"))?;
                let png = nucleation::rendering::render_meshes_png(&[mesh], &cfg, None)
                    .map_err(|e| format!("render png: {e}"))?;

                if let Some(p) = path {
                    if let Some(parent) = Path::new(p).parent() {
                        if !parent.as_os_str().is_empty() {
                            std::fs::create_dir_all(parent)
                                .map_err(|e| format!("mkdir {}: {e}", parent.display()))?;
                        }
                    }
                    std::fs::write(p, &png).map_err(|e| format!("write {p}: {e}"))?;
                }

                let mut out = json!({
                    "path": path,
                    "bytes": png.len(),
                    "width": cfg.width,
                    "height": cfg.height,
                    "live_sim": live_sim
                });
                if let Some(tty) = kitty_tty {
                    let written = kitty::write_png_to_tty(&png, tty)?;
                    out["kitty_tty"] = json!({ "tty": tty, "bytes_written": written });
                } else if kitty_flag {
                    out["kitty_escape"] = json!(kitty::encode_png(&png));
                }
                if inline_png {
                    out["__inline_png_b64"] =
                        json!(base64::engine::general_purpose::STANDARD.encode(&png));
                }
                Ok(out)
            }
        }),
    });
}
