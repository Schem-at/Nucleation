//! `export.*` domain — save schematics (`.schem`, `.litematic`, `.snbt`, ...),
//! export 3D meshes (`.glb`, `.usdz`), GPU render PNGs (static or live `mc-tick` state),
//! and optional Kitty Graphics Protocol framing.

use std::path::Path;
use std::sync::Arc;

#[cfg(feature = "render")]
use base64::Engine as _;
use serde_json::{json, Value};

#[cfg(feature = "render")]
use crate::kitty;
use crate::registry::{OpRegistry, OpSpec};
use crate::session::SessionManager;

fn materialize_for_export(
    sessions: &SessionManager,
    ws_id: &str,
    live_sim: bool,
    strict_live: bool,
) -> Result<nucleation::UniversalSchematic, String> {
    sessions.with_ws(ws_id, |ws| {
        if live_sim {
            if let Some(sim) = ws.sim.as_ref() {
                return sim.to_live_schematic(&ws.id);
            }
            if strict_live {
                return Err("live_sim=true requested, but no simulation is loaded".into());
            }
        }
        ws.materialized_schematic()
    })
}

/// Encode a workspace schematic to `.schem` (Sponge), `.litematic`, `.nbt`, `.snbt`, or `.mcstructure` bytes.
#[cfg(feature = "http")]
pub(crate) fn export_schematic_bytes(
    sessions: &SessionManager,
    ws_id: &str,
    format: &str,
    live_sim: bool,
) -> Result<(Vec<u8>, &'static str), String> {
    let ext = match format.to_ascii_lowercase().as_str() {
        "" | "schem" | "sponge" => "schem",
        "litematic" => "litematic",
        "nbt" => "nbt",
        "snbt" => "snbt",
        "mcstructure" => "mcstructure",
        other => {
            return Err(format!(
                "unsupported export format {other:?}; expected 'schem' or 'litematic'"
            ));
        }
    };
    let schem = materialize_for_export(sessions, ws_id, live_sim, false)?;
    let encoded = {
        let mgr = nucleation::formats::manager::get_manager();
        let guard = mgr.lock().map_err(|e| e.to_string())?;
        guard
            .write_auto(&format!("export.{ext}"), &schem, None)
            .map_err(|e| format!("encode .{ext}: {e:?}"))?
    };
    Ok((encoded, ext))
}

#[cfg(feature = "render")]
pub(crate) struct ScreenshotParams<'a> {
    pub width: u32,
    pub height: u32,
    pub yaw: f32,
    pub pitch: f32,
    pub zoom: f32,
    pub tight: bool,
    pub transparent: bool,
    pub live_sim: bool,
    pub strict_live: bool,
    pub pack_path: Option<&'a Path>,
}

/// Render a workspace (or its live simulation state) into an isometric PNG byte buffer.
#[cfg(feature = "render")]
pub(crate) fn render_workspace_png(
    sessions: &SessionManager,
    ws_id: &str,
    params: &ScreenshotParams<'_>,
) -> Result<Vec<u8>, String> {
    let mut cfg = nucleation::rendering::RenderConfig::isometric();
    cfg.width = params.width.clamp(64, 4096);
    cfg.height = params.height.clamp(64, 4096);
    cfg.yaw = params.yaw;
    cfg.pitch = params.pitch;
    cfg.zoom = params.zoom;
    cfg.sphere_fit = !params.tight;
    if params.transparent {
        cfg.background = Some([0.0, 0.0, 0.0, 0.0]);
    }

    let schem = materialize_for_export(sessions, ws_id, params.live_sim, params.strict_live)?;
    let source = match params.pack_path {
        Some(p) => nucleation::meshing::ResourcePackSource::from_file(p)
            .map_err(|e| format!("load pack {}: {e:?}", p.display()))?,
        None => nucleation::meshing::ResourcePackSource::builtin_procedural(),
    };
    let mesh = schem
        .to_mesh(&source, &nucleation::meshing::MeshConfig::default())
        .map_err(|e| format!("meshing: {e:?}"))?;
    nucleation::rendering::render_meshes_png(&[mesh], &cfg, None)
        .map_err(|e| format!("render png: {e}"))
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
            let schem = materialize_for_export(sessions, ws_id, live_sim, true)?;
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
        summary: "Export a textured GLB or USDZ. GLB supports static cameras, full geometry and splits by object (hierarchy and pivots), region or chunk.",
        tags: &["export", "mesh", "glb", "usdz", "3d"],
        mutates: false,
        long_running: true,
        args_schema: json!({
            "type": "object",
            "required": ["path"],
            "properties": {
                "path": { "type": "string" },
                "format": { "type": "string", "enum": ["glb", "usdz"] },
                "split_by":{"enum":["none","object","region","chunk"]},"chunk_size":{"type":"integer"},
                "greedy":{"type":"boolean"},"ao":{"type":"boolean"},"ao_intensity":{"type":"number"},
                "full_geometry":{"type":"boolean"},"cull_hidden_faces":{"type":"boolean"},"cull_occluded_blocks":{"type":"boolean"},
                "biome":{"type":"string"},"atlas_max_size":{"type":"integer"},"emission":{"type":"number"},
                "preserve_hierarchy":{"type":"boolean"},
                "pack": { "type": "string" },
                "live_sim": { "type": "boolean", "default": false }
            }
        }),
        ts_sig: "(args: { path: string; format?: 'glb'|'usdz'; split_by?: 'object'|'region'|'chunk'|'none'; pack?: string; [k:string]:any; live_sim?: boolean }): { path: string; format: string; bytes: number }",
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
                let pack_path = args.get("pack").and_then(Value::as_str).or_else(||sessions.resource_pack.as_deref().and_then(Path::to_str));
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
                let (schem,scene)={
                    let _guard=sessions.edit_lock.lock();
                    (materialize_for_export(sessions,ws_id,live_sim,true)?,sessions.with_ws(ws_id,|w|Ok(w.scene.clone()))?)
                };
                if live_sim&&args["split_by"]=="object"{return Err("object layers require the static workspace".into())}
                let source = match pack_path {
                    Some(p) => nucleation::meshing::ResourcePackSource::from_file(p)
                        .map_err(|e| format!("load pack {p}: {e:?}"))?,
                    None => nucleation::meshing::ResourcePackSource::builtin_procedural(),
                };
                let cfg=super::mesh::config(args)?;
                let encoded=match fmt.as_str(){
                    "glb" if args.get("split_by").is_some()||!scene.cameras.is_empty()||args.get("emission").is_some()=>super::mesh::compose(schem,&scene,&source,&cfg,args)?,
                    "glb"=>schem.to_mesh(&source,&cfg).map_err(|e|format!("mesh: {e:?}"))?.to_glb().map_err(|e|format!("glb: {e:?}"))?,
                    "usdz" if args.get("split_by").is_none() && args.get("emission").is_none()=>schem.to_mesh(&source,&cfg).map_err(|e|format!("mesh: {e:?}"))?.to_usdz().map_err(|e|format!("usdz: {e:?}"))?,
                    _=>return Err("expected glb or usdz (split_by and emission require glb)".into())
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
                    "pack": pack_path.unwrap_or("procedural preview"),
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
                let pack_path = args.get("pack").and_then(Value::as_str).map(Path::new).or(sessions.resource_pack.as_deref());
                let inline_png = args.get("inline_png").and_then(Value::as_bool).unwrap_or(false);
                let kitty_flag = args.get("kitty").and_then(Value::as_bool).unwrap_or(false);
                let kitty_tty = args.get("kitty_tty").and_then(Value::as_str);

                let width = args.get("width").and_then(Value::as_u64).unwrap_or(1280) as u32;
                let height = args.get("height").and_then(Value::as_u64).unwrap_or(720) as u32;
                let params = ScreenshotParams {
                    width,
                    height,
                    yaw: args.get("yaw").and_then(Value::as_f64).unwrap_or(35.0) as f32,
                    pitch: args.get("pitch").and_then(Value::as_f64).unwrap_or(30.0) as f32,
                    zoom: args.get("zoom").and_then(Value::as_f64).unwrap_or(1.05) as f32,
                    tight: args.get("tight").and_then(Value::as_bool).unwrap_or(true),
                    transparent: args.get("transparent").and_then(Value::as_bool).unwrap_or(false),
                    live_sim,
                    strict_live: true,
                    pack_path,
                };
                let png = render_workspace_png(sessions, ws_id, &params)?;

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
                    "width": width,
                    "height": height,
                    "live_sim": live_sim,
                    "httpEndpoint": format!(
                        "/api/workspaces/{ws_id}/screenshot?width={width}&height={height}&live={}",
                        if live_sim { 1 } else { 0 }
                    )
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

    reg.register_domain(
        "render",
        "Render isometric PNG screenshots of workspaces (also served directly via HTTP GET /api/workspaces/{id}/screenshot?width=800&height=600&live=0|1).",
    );

    reg.register(OpSpec {
        name: "render.screenshot",
        domain: "render",
        summary: "Render an isometric PNG screenshot of the workspace (or live mc-tick state) and return its HTTP endpoint `/api/workspaces/{id}/screenshot` plus optional inline PNG.",
        tags: &["render", "screenshot", "png", "isometric", "http", "image"],
        mutates: false,
        long_running: true,
        args_schema: json!({
            "type": "object",
            "properties": {
                "width": { "type": "integer", "default": 800 },
                "height": { "type": "integer", "default": 600 },
                "live": { "type": "boolean", "default": false, "description": "Render live mc-tick simulation state when loaded" },
                "yaw": { "type": "number", "default": 35.0 },
                "pitch": { "type": "number", "default": 30.0 },
                "zoom": { "type": "number", "default": 1.05 },
                "transparent": { "type": "boolean", "default": false },
                "pack": { "type": "string" },
                "path": { "type": "string", "description": "Optional output PNG path on disk" },
                "inline_png": { "type": "boolean", "default": true, "description": "Include base64 PNG image in MCP tool result" }
            }
        }),
        ts_sig: "(args?: { width?: number; height?: number; live?: boolean; yaw?: number; pitch?: number; zoom?: number; transparent?: boolean; pack?: string; path?: string; inline_png?: boolean }): { workspace: string; httpEndpoint: string; bytes: number; width: number; height: number; live: boolean }",
        handler: Arc::new(|sessions, ws_id, args| {
            #[cfg(not(feature = "render"))]
            {
                let _ = (sessions, ws_id, args);
                return Err("render.screenshot requires building nucleation-mcp with feature `render`".into());
            }
            #[cfg(feature = "render")]
            {
                let width = args.get("width").and_then(Value::as_u64).unwrap_or(800) as u32;
                let height = args.get("height").and_then(Value::as_u64).unwrap_or(600) as u32;
                let live = args
                    .get("live")
                    .or_else(|| args.get("live_sim"))
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let path = args.get("path").and_then(Value::as_str);
                let inline_png = args.get("inline_png").and_then(Value::as_bool).unwrap_or(true);
                let pack_path = args.get("pack").and_then(Value::as_str).map(Path::new).or(sessions.resource_pack.as_deref());
                let params = ScreenshotParams {
                    width,
                    height,
                    yaw: args.get("yaw").and_then(Value::as_f64).unwrap_or(35.0) as f32,
                    pitch: args.get("pitch").and_then(Value::as_f64).unwrap_or(30.0) as f32,
                    zoom: args.get("zoom").and_then(Value::as_f64).unwrap_or(1.05) as f32,
                    tight: true,
                    transparent: args.get("transparent").and_then(Value::as_bool).unwrap_or(false),
                    live_sim: live,
                    strict_live: false,
                    pack_path,
                };
                let png = render_workspace_png(sessions, ws_id, &params)?;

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
                    "workspace": ws_id,
                    "httpEndpoint": format!(
                        "/api/workspaces/{ws_id}/screenshot?width={width}&height={height}&live={}",
                        if live { 1 } else { 0 }
                    ),
                    "path": path,
                    "bytes": png.len(),
                    "width": width,
                    "height": height,
                    "live": live
                });
                if inline_png {
                    out["__inline_png_b64"] =
                        json!(base64::engine::general_purpose::STANDARD.encode(&png));
                }
                Ok(out)
            }
        }),
    });
}
