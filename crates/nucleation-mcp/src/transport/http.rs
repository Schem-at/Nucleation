//! Streamable HTTP MCP transport (`nucleation mcp --http 127.0.0.1:PORT`) powered by `hyper` 1.x.
//!
//! Endpoints:
//! - `POST /mcp`   : JSON-RPC 2.0 request -> JSON response (with `Mcp-Session-Id` & `X-Agent-Id`)
//! - `GET /mcp`    : SSE stream (`text/event-stream`) delivering MCP notifications (`tools/list_changed`)
//! - `DELETE /mcp` : clean session teardown
//! - `GET /events` : SSE stream of live `WorkspaceEvent`s (`blocks_delta`, `tool_call_completed`, `note_posted`, `sim_stepped`)
//! - `GET /health` : health + workspace/task summary JSON
//! - `GET /api/workspaces` : all in-memory schematics/workspaces
//! - `GET /api/workspaces/{id}` : detailed summary + pins + lineage
//! - `GET /api/workspaces/{id}/chunks` : occupied 16×16×16 chunks + SHA-256 hashes (supports `?live=1`)
//! - `GET /api/workspaces/{id}/chunks/{cx}/{cy}/{cz}` : progressive single-chunk blocks JSON (formatted for `SchematicViewer`) or `?format=glb`
//! - `GET /api/workspaces/{id}/lineage` : upstream dependencies & downstream consumers
//! - `GET /api/workspaces/{id}/export` : download workspace as `.schem` or `.litematic` (`?format=schem|litematic&live=0|1`)
//! - `POST /api/workspaces/import` : upload `.schem`/`.litematic`/`.schematic`/`.nbt` or `.glb`/`.gltf`/`.obj` (`?name=...&format=...&resolution=48`)
//! - `GET /api/workspaces/{id}/drc` : HDL crosstalk DRC report + pin map
//! - `GET /api/workspaces/{id}/screenshot` : isometric PNG screenshot (`?width=800&height=600&live=0|1`)
//! - `GET /api/history` : multi-agent toolcall history (`?limit=100&workspace=...&agent=...`)
//! - `GET /api/stats` : live server, per-agent, and per-workspace stats
//! - `GET /api/notes` : cross-project coordination note board (`?workspace=...&topic=...&limit=50`)

use std::collections::BTreeMap;
use std::convert::Infallible;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};

/// Options for the HTTP + Progressive Live UI server.
#[derive(Clone, Debug, Default)]
pub struct HttpOptions {
    pub ui_dir: Option<PathBuf>,
    pub pack_path: Option<PathBuf>,
}

fn content_type_for_path(path: &Path) -> &'static str {
    match path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .as_deref()
    {
        Some("html") => "text/html; charset=utf-8",
        Some("js" | "mjs") => "application/javascript; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("json") => "application/json",
        Some("wasm") => "application/wasm",
        Some("svg") => "image/svg+xml",
        Some("png") => "image/png",
        Some("webp") => "image/webp",
        Some("zip") => "application/zip",
        Some("wgsl") => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}

fn serve_static_ui(ui_dir: &Path, req_path: &str) -> Option<Response<HttpBody>> {
    let rel = req_path.trim_start_matches('/');
    let rel = if rel.is_empty() { "index.html" } else { rel };
    // Prevent directory traversal
    if rel.split('/').any(|seg| seg == ".." || seg.contains('\\')) {
        return None;
    }
    let candidate = ui_dir.join(rel);
    let file_path = if candidate.is_file() {
        candidate
    } else if !rel.contains('.') {
        ui_dir.join("index.html")
    } else {
        return None;
    };
    let bytes = std::fs::read(&file_path).ok()?;
    let mime = content_type_for_path(&file_path);
    Some(binary_response(StatusCode::OK, mime, bytes))
}

use bytes::Bytes;
use http::{header, Method, Request, Response, StatusCode};
use http_body_util::{BodyExt, Full};
use hyper::body::{Body, Frame, Incoming};
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper_util::rt::TokioIo;
use serde_json::json;
use tokio::net::TcpListener;
use tokio::sync::mpsc;
use uuid::Uuid;

use crate::domains::{export, hdl, voxelize};
use crate::protocol::{JsonRpcRequest, JsonRpcResponse, ERR_PARSE};
use crate::server::{CallContext, McpServer};
use crate::session::{
    compute_cell_delta, Workspace, WorkspaceEvent, INLINE_PATCH_LIMIT,
};

const MAX_IMPORT_BYTES: usize = 64 * 1024 * 1024;

/// Lightweight SSE body backed by an unbounded Tokio channel.
struct SseBody {
    rx: mpsc::UnboundedReceiver<Bytes>,
}

impl Body for SseBody {
    type Data = Bytes;
    type Error = Infallible;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Self::Data>, Self::Error>>> {
        match self.rx.poll_recv(cx) {
            Poll::Ready(Some(chunk)) => Poll::Ready(Some(Ok(Frame::data(chunk)))),
            Poll::Ready(None) => Poll::Ready(None),
            Poll::Pending => Poll::Pending,
        }
    }
}

enum HttpBody {
    Full(Full<Bytes>),
    Sse(SseBody),
}

impl Body for HttpBody {
    type Data = Bytes;
    type Error = Infallible;

    fn poll_frame(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Self::Data>, Self::Error>>> {
        match self.get_mut() {
            Self::Full(f) => Pin::new(f).poll_frame(cx),
            Self::Sse(s) => Pin::new(s).poll_frame(cx),
        }
    }

    fn is_end_stream(&self) -> bool {
        match self {
            Self::Full(f) => f.is_end_stream(),
            Self::Sse(s) => s.is_end_stream(),
        }
    }

    fn size_hint(&self) -> hyper::body::SizeHint {
        match self {
            Self::Full(f) => f.size_hint(),
            Self::Sse(s) => s.size_hint(),
        }
    }
}

fn json_response(status: StatusCode, body: String, session_id: Option<&str>) -> Response<HttpBody> {
    let mut b = Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*")
        .header("Access-Control-Expose-Headers", "Mcp-Session-Id");
    if let Some(sid) = session_id {
        b = b.header("Mcp-Session-Id", sid);
    }
    b.body(HttpBody::Full(Full::new(Bytes::from(body)))).unwrap()
}

fn sse_response(rx: mpsc::UnboundedReceiver<Bytes>) -> Response<HttpBody> {
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "text/event-stream")
        .header(header::CACHE_CONTROL, "no-cache")
        .header(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*")
        .body(HttpBody::Sse(SseBody { rx }))
        .unwrap()
}

fn percent_decode(input: &str, plus_as_space: bool) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' if plus_as_space => {
                out.push(b' ');
                i += 1;
            }
            b'%' if i + 2 < bytes.len() => {
                let hi = (bytes[i + 1] as char).to_digit(16);
                let lo = (bytes[i + 2] as char).to_digit(16);
                if let (Some(h), Some(l)) = (hi, lo) {
                    out.push(((h << 4) | l) as u8);
                    i += 3;
                } else {
                    out.push(bytes[i]);
                    i += 1;
                }
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn parse_query(query: Option<&str>) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    let Some(q) = query else {
        return map;
    };
    for pair in q.split('&') {
        if let Some((k, v)) = pair.split_once('=') {
            if !k.is_empty() {
                map.insert(percent_decode(k, true), percent_decode(v, true));
            }
        } else if !pair.is_empty() {
            map.insert(percent_decode(pair, true), "1".to_string());
        }
    }
    map
}

fn binary_response(status: StatusCode, content_type: &str, bytes: Vec<u8>) -> Response<HttpBody> {
    Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, content_type)
        .header(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*")
        .body(HttpBody::Full(Full::new(Bytes::from(bytes))))
        .unwrap()
}

async fn read_body_limited(
    mut body: Incoming,
    max_bytes: usize,
) -> Result<Vec<u8>, (StatusCode, String)> {
    let mut out = Vec::new();
    while let Some(frame_res) = body.frame().await {
        let frame = frame_res
            .map_err(|e| (StatusCode::BAD_REQUEST, format!("body read error: {e}")))?;
        if let Ok(data) = frame.into_data() {
            if out.len().saturating_add(data.len()) > max_bytes {
                return Err((
                    StatusCode::PAYLOAD_TOO_LARGE,
                    format!("request body exceeds {max_bytes} byte limit"),
                ));
            }
            out.extend_from_slice(&data);
        }
    }
    Ok(out)
}

async fn handle_http(
    server: McpServer,
    opts: Arc<HttpOptions>,
    req: Request<Incoming>,
) -> Result<Response<HttpBody>, Infallible> {
    let method = req.method().clone();
    let path = req.uri().path().to_string();
    let query = parse_query(req.uri().query());

    if method == Method::OPTIONS {
        return Ok(Response::builder()
            .status(StatusCode::NO_CONTENT)
            .header(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*")
            .header(header::ACCESS_CONTROL_ALLOW_METHODS, "GET, POST, DELETE, OPTIONS")
            .header(
                header::ACCESS_CONTROL_ALLOW_HEADERS,
                "Content-Type, Mcp-Session-Id, X-Agent-Id",
            )
            .body(HttpBody::Full(Full::new(Bytes::new())))
            .unwrap());
    }

    match (method, path.as_str()) {
        (Method::GET, "/health") => {
            let body = json!({
                "status": "ok",
                "server": "nucleation-mcp",
                "version": env!("CARGO_PKG_VERSION"),
                "workspaces": server.sessions.count(),
                "activeTasks": server.tasks.active_count(),
                "stateDir": server.sessions.state_dir().map(|p| p.display().to_string())
            })
            .to_string();
            Ok(json_response(StatusCode::OK, body, None))
        }
        (Method::POST, "/mcp") => {
            let sid = req
                .headers()
                .get("mcp-session-id")
                .and_then(|v| v.to_str().ok())
                .map(ToOwned::to_owned)
                .unwrap_or_else(|| format!("sess_{}", Uuid::new_v4().simple()));
            let agent_id = req
                .headers()
                .get("x-agent-id")
                .and_then(|v| v.to_str().ok())
                .map(ToOwned::to_owned)
                .unwrap_or_else(|| sid.clone());
            let ctx = CallContext {
                agent_id,
                session_id: Some(sid.clone()),
            };
            let collected = match req.into_body().collect().await {
                Ok(c) => c.to_bytes(),
                Err(e) => {
                    let err = JsonRpcResponse::err(
                        serde_json::Value::Null,
                        ERR_PARSE,
                        format!("body read error: {e}"),
                        None,
                    );
                    return Ok(json_response(
                        StatusCode::BAD_REQUEST,
                        serde_json::to_string(&err).unwrap(),
                        Some(&sid),
                    ));
                }
            };
            match serde_json::from_slice::<JsonRpcRequest>(&collected) {
                Ok(rpc) => match server.handle_request_with_context(rpc, ctx).await {
                    Some(resp) => Ok(json_response(
                        StatusCode::OK,
                        serde_json::to_string(&resp).unwrap(),
                        Some(&sid),
                    )),
                    None => Ok(Response::builder()
                        .status(StatusCode::ACCEPTED)
                        .header("Mcp-Session-Id", &sid)
                        .header(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*")
                        .body(HttpBody::Full(Full::new(Bytes::new())))
                        .unwrap()),
                },
                Err(e) => {
                    let err = JsonRpcResponse::err(
                        serde_json::Value::Null,
                        ERR_PARSE,
                        format!("JSON-RPC parse error: {e}"),
                        None,
                    );
                    Ok(json_response(
                        StatusCode::BAD_REQUEST,
                        serde_json::to_string(&err).unwrap(),
                        Some(&sid),
                    ))
                }
            }
        }
        (Method::GET, "/mcp") => {
            let (tx, rx) = mpsc::unbounded_channel();
            let mut nrx = server.subscribe_notifications();
            let _ = tx.send(Bytes::from(": connected to nucleation-mcp\n\n"));
            tokio::spawn(async move {
                while let Ok(note) = nrx.recv().await {
                    if let Ok(data) = serde_json::to_string(&note) {
                        let frame = format!("event: message\ndata: {data}\n\n");
                        if tx.send(Bytes::from(frame)).is_err() {
                            break;
                        }
                    }
                }
            });
            Ok(sse_response(rx))
        }
        (Method::DELETE, "/mcp") => Ok(json_response(
            StatusCode::OK,
            json!({ "closed": true }).to_string(),
            None,
        )),
        (Method::GET, "/events") => {
            // Live progressive workspace & multi-agent event stream for web UI + GPUI viewers!
            let (tx, rx) = mpsc::unbounded_channel();
            let mut erx = server.sessions.subscribe();
            let _ = tx.send(Bytes::from(": nucleation workspace event stream\n\n"));
            tokio::spawn(async move {
                while let Ok(ev) = erx.recv().await {
                    if let Ok(data) = serde_json::to_string(&ev) {
                        let frame = format!("event: workspace\ndata: {data}\n\n");
                        if tx.send(Bytes::from(frame)).is_err() {
                            break;
                        }
                    }
                }
            });
            Ok(sse_response(rx))
        }
        (Method::GET, "/api/workspaces") => {
            let body = json!({ "workspaces": server.sessions.list() }).to_string();
            Ok(json_response(StatusCode::OK, body, None))
        }
        (Method::GET, "/api/stats") => {
            let body = server.sessions.stats_json().to_string();
            Ok(json_response(StatusCode::OK, body, None))
        }
        (Method::GET, "/api/history") => {
            let limit = query
                .get("limit")
                .and_then(|s| s.parse::<usize>().ok())
                .unwrap_or(100);
            let ws = query.get("workspace").map(String::as_str);
            let agent = query.get("agent").map(String::as_str);
            let body = server.sessions.history_json(limit, ws, agent).to_string();
            Ok(json_response(StatusCode::OK, body, None))
        }
        (Method::GET, "/api/notes") => {
            let limit = query
                .get("limit")
                .and_then(|s| s.parse::<usize>().ok())
                .unwrap_or(50);
            let ws = query.get("workspace").map(String::as_str);
            let topic = query.get("topic").map(String::as_str);
            let body = server.sessions.list_notes(ws, topic, limit).to_string();
            Ok(json_response(StatusCode::OK, body, None))
        }
        (Method::GET, "/api/pack.zip") => {
            if let Some(pack_path) = &opts.pack_path {
                match std::fs::read(pack_path) {
                    Ok(bytes) => Ok(binary_response(StatusCode::OK, "application/zip", bytes)),
                    Err(e) => Ok(json_response(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        json!({ "error": format!("read pack {}: {e}", pack_path.display()) })
                            .to_string(),
                        None,
                    )),
                }
            } else {
                Ok(json_response(
                    StatusCode::NOT_FOUND,
                    json!({ "error": "no resource pack configured; pass --pack /path/to/pack.zip or set NUCLEATION_RESOURCE_PACK" }).to_string(),
                    None,
                ))
            }
        }
        (Method::POST, "/api/workspaces/import") => {
            let body_bytes = match read_body_limited(req.into_body(), MAX_IMPORT_BYTES).await {
                Ok(b) => b,
                Err((status, msg)) => {
                    return Ok(json_response(
                        status,
                        json!({ "error": msg }).to_string(),
                        None,
                    ));
                }
            };
            if body_bytes.is_empty() {
                return Ok(json_response(
                    StatusCode::BAD_REQUEST,
                    json!({ "error": "empty import request body" }).to_string(),
                    None,
                ));
            }
            let raw_name = query
                .get("name")
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "imported".to_string());
            let fmt = query
                .get("format")
                .map(|s| s.trim().trim_start_matches('.').to_ascii_lowercase())
                .filter(|s| !s.is_empty())
                .or_else(|| {
                    Path::new(&raw_name)
                        .extension()
                        .and_then(|e| e.to_str())
                        .map(|s| s.to_ascii_lowercase())
                })
                .unwrap_or_else(|| "schem".to_string());

            let stripped_name = if !fmt.is_empty() {
                let suffix = format!(".{fmt}");
                if raw_name.to_ascii_lowercase().ends_with(&suffix) && raw_name.len() > suffix.len()
                {
                    raw_name[..raw_name.len() - suffix.len()].to_string()
                } else {
                    raw_name
                }
            } else {
                raw_name
            };
            let clean_name: String = stripped_name
                .chars()
                .map(|c| match c {
                    '/' | '\\' | '\r' | '\n' => '_',
                    other => other,
                })
                .collect();
            let base_name = if clean_name.is_empty() {
                "imported".to_string()
            } else {
                clean_name
            };

            let resolution = query
                .get("resolution")
                .and_then(|s| s.parse::<f32>().ok())
                .unwrap_or(48.0);
            let palette = query
                .get("palette")
                .cloned()
                .unwrap_or_else(|| "solid".to_string());

            let name_for_worker = base_name.clone();
            let fmt_for_worker = fmt.clone();
            let decoded_res = tokio::task::spawn_blocking(move || match fmt_for_worker.as_str() {
                "schem" | "litematic" | "schematic" | "nbt" | "snbt" | "mcstructure" => {
                    let mgr = nucleation::formats::manager::get_manager();
                    let guard = mgr.lock().map_err(|e| e.to_string())?;
                    guard
                        .read(&body_bytes)
                        .map_err(|e| format!("decode {fmt_for_worker}: {e:?}"))
                }
                "glb" | "gltf" | "obj" => {
                    let tmp_path = std::env::temp_dir().join(format!(
                        "nucleation_import_{}.{fmt_for_worker}",
                        Uuid::new_v4().simple()
                    ));
                    std::fs::write(&tmp_path, &body_bytes)
                        .map_err(|e| format!("write temp mesh: {e}"))?;
                    let vox_res = voxelize::voxelize_mesh_file(
                        &tmp_path,
                        &name_for_worker,
                        resolution,
                        &palette,
                        None,
                        None,
                        (0, 0, 0),
                    );
                    let _ = std::fs::remove_file(&tmp_path);
                    vox_res.map(|(schem, _)| schem)
                }
                other => Err(format!(
                    "unsupported import format {other:?}; expected schem|litematic|schematic|nbt|glb|gltf|obj"
                )),
            })
            .await;

            let schem = match decoded_res {
                Ok(Ok(s)) => s,
                Ok(Err(e)) => {
                    return Ok(json_response(
                        StatusCode::BAD_REQUEST,
                        json!({ "error": e }).to_string(),
                        None,
                    ));
                }
                Err(e) => {
                    return Ok(json_response(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        json!({ "error": format!("import worker failed: {e}") }).to_string(),
                        None,
                    ));
                }
            };

            let ws = Workspace::from_schematic(base_name, schem);
            let cells = ws.snapshot_cells();
            let (ws_id, summary) = server.sessions.insert_unique(ws);
            let blocks = summary.get("blocks").and_then(serde_json::Value::as_u64).unwrap_or(0) as usize;
            let bounds = summary.get("bounds").cloned().unwrap_or(serde_json::Value::Null);

            let delta = compute_cell_delta(&BTreeMap::new(), &cells, INLINE_PATCH_LIMIT);
            server.sessions.emit(WorkspaceEvent::BlocksDelta {
                id: ws_id.clone(),
                rev: 0,
                op: format!("import.{fmt}"),
                source: "import".to_string(),
                blocks,
                changed_blocks: delta.changed_blocks,
                dirty_chunks: delta.dirty_chunks,
                truncated: delta.truncated,
                set_blocks: delta.set_blocks,
            });

            Ok(json_response(
                StatusCode::OK,
                json!({
                    "id": ws_id,
                    "kind": "schematic",
                    "blocks": blocks,
                    "bounds": bounds
                })
                .to_string(),
                None,
            ))
        }
        (Method::GET, p) if p.starts_with("/api/workspaces/") => {
            let rest = &p["/api/workspaces/".len()..];
            let segs: Vec<String> = rest
                .split('/')
                .filter(|s| !s.is_empty())
                .map(|s| percent_decode(s, false))
                .collect();
            let seg_refs: Vec<&str> = segs.iter().map(String::as_str).collect();
            let live = query
                .get("live")
                .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
            match seg_refs.as_slice() {
                [id] => match server.sessions.with_ws(id, |w| {
                    Ok(json!({
                        "summary": w.summary_json(),
                        "pins": w.pins_json()
                    }))
                }) {
                    Ok(mut v) => {
                        if let Ok(lin) = server.sessions.lineage_json(id) {
                            if let Some(o) = v.as_object_mut() {
                                o.insert("lineage".into(), lin);
                            }
                        }
                        Ok(json_response(StatusCode::OK, v.to_string(), None))
                    }
                    Err(e) => Ok(json_response(
                        StatusCode::NOT_FOUND,
                        json!({ "error": e }).to_string(),
                        None,
                    )),
                },
                [id, "lineage"] => match server.sessions.lineage_json(id) {
                    Ok(v) => Ok(json_response(StatusCode::OK, v.to_string(), None)),
                    Err(e) => Ok(json_response(
                        StatusCode::NOT_FOUND,
                        json!({ "error": e }).to_string(),
                        None,
                    )),
                },
                [id, "export"] => {
                    let format = query
                        .get("format")
                        .map(String::as_str)
                        .unwrap_or("schem")
                        .to_string();
                    if server.sessions.with_ws(id, |_| Ok(())).is_err() {
                        return Ok(json_response(
                            StatusCode::NOT_FOUND,
                            json!({ "error": format!("unknown workspace {id:?}") }).to_string(),
                            None,
                        ));
                    }
                    let sessions = server.sessions.clone();
                    let ws_id = (*id).to_string();
                    let exp_res = tokio::task::spawn_blocking(move || {
                        export::export_schematic_bytes(&sessions, &ws_id, &format, live)
                    })
                    .await;
                    match exp_res {
                        Ok(Ok((bytes, ext))) => {
                            let safe_id: String = id
                                .chars()
                                .filter(|c| !matches!(c, '"' | '\r' | '\n' | '/' | '\\'))
                                .collect();
                            let filename = format!(
                                "{}.{ext}",
                                if safe_id.is_empty() { "workspace" } else { &safe_id }
                            );
                            Ok(Response::builder()
                                .status(StatusCode::OK)
                                .header(header::CONTENT_TYPE, "application/octet-stream")
                                .header(
                                    header::CONTENT_DISPOSITION,
                                    format!("attachment; filename=\"{filename}\""),
                                )
                                .header(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*")
                                .header("Access-Control-Expose-Headers", "Content-Disposition")
                                .body(HttpBody::Full(Full::new(Bytes::from(bytes))))
                                .unwrap())
                        }
                        Ok(Err(e)) => Ok(json_response(
                            StatusCode::BAD_REQUEST,
                            json!({ "error": e }).to_string(),
                            None,
                        )),
                        Err(e) => Ok(json_response(
                            StatusCode::INTERNAL_SERVER_ERROR,
                            json!({ "error": format!("export worker failed: {e}") }).to_string(),
                            None,
                        )),
                    }
                }
                [id, "drc"] => {
                    let limit = query
                        .get("limit")
                        .and_then(|s| s.parse::<usize>().ok())
                        .unwrap_or(200);
                    let include_internal = query
                        .get("include_internal")
                        .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
                    match server
                        .sessions
                        .with_ws(id, |w| Ok(hdl::drc_report_for_http(w, limit, include_internal)))
                    {
                        Ok(v) => Ok(json_response(StatusCode::OK, v.to_string(), None)),
                        Err(e) => Ok(json_response(
                            StatusCode::NOT_FOUND,
                            json!({ "error": e }).to_string(),
                            None,
                        )),
                    }
                }
                [id, "screenshot"] => {
                    if server.sessions.with_ws(id, |_| Ok(())).is_err() {
                        return Ok(json_response(
                            StatusCode::NOT_FOUND,
                            json!({ "error": format!("unknown workspace {id:?}") }).to_string(),
                            None,
                        ));
                    }
                    #[cfg(not(feature = "render"))]
                    {
                        let _ = live;
                        Ok(json_response(
                            StatusCode::NOT_IMPLEMENTED,
                            json!({
                                "error": "screenshot rendering disabled; rebuild nucleation-mcp with feature `render`"
                            })
                            .to_string(),
                            None,
                        ))
                    }
                    #[cfg(feature = "render")]
                    {
                        let width = query
                            .get("width")
                            .and_then(|s| s.parse::<u32>().ok())
                            .unwrap_or(800);
                        let height = query
                            .get("height")
                            .and_then(|s| s.parse::<u32>().ok())
                            .unwrap_or(600);
                        let yaw = query
                            .get("yaw")
                            .and_then(|s| s.parse::<f32>().ok())
                            .unwrap_or(35.0);
                        let pitch = query
                            .get("pitch")
                            .and_then(|s| s.parse::<f32>().ok())
                            .unwrap_or(30.0);
                        let zoom = query
                            .get("zoom")
                            .and_then(|s| s.parse::<f32>().ok())
                            .unwrap_or(1.05);
                        let transparent = query
                            .get("transparent")
                            .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
                        let sessions = server.sessions.clone();
                        let ws_id = (*id).to_string();
                        let pack_path = opts.pack_path.clone();
                        let render_res = tokio::task::spawn_blocking(move || {
                            let params = export::ScreenshotParams {
                                width,
                                height,
                                yaw,
                                pitch,
                                zoom,
                                tight: true,
                                transparent,
                                live_sim: live,
                                strict_live: false,
                                pack_path: pack_path.as_deref(),
                            };
                            export::render_workspace_png(&sessions, &ws_id, &params)
                        })
                        .await;
                        match render_res {
                            Ok(Ok(png)) => Ok(Response::builder()
                                .status(StatusCode::OK)
                                .header(header::CONTENT_TYPE, "image/png")
                                .header(header::CACHE_CONTROL, "no-store")
                                .header(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*")
                                .body(HttpBody::Full(Full::new(Bytes::from(png))))
                                .unwrap()),
                            Ok(Err(e)) => Ok(json_response(
                                StatusCode::BAD_REQUEST,
                                json!({ "error": e }).to_string(),
                                None,
                            )),
                            Err(e) => Ok(json_response(
                                StatusCode::INTERNAL_SERVER_ERROR,
                                json!({ "error": format!("screenshot worker failed: {e}") })
                                    .to_string(),
                                None,
                            )),
                        }
                    }
                }
                [id, "block"] => {
                    let (Ok(x), Ok(y), Ok(z)) = (
                        query.get("x").map(String::as_str).unwrap_or("").parse::<i32>(),
                        query.get("y").map(String::as_str).unwrap_or("").parse::<i32>(),
                        query.get("z").map(String::as_str).unwrap_or("").parse::<i32>(),
                    ) else {
                        return Ok(json_response(
                            StatusCode::BAD_REQUEST,
                            json!({ "error": "block query requires integer x, y, z" }).to_string(),
                            None,
                        ));
                    };
                    match server.sessions.with_ws(id, |w| {
                        let net = w
                            .hdl
                            .as_ref()
                            .and_then(|h| h.router.tile.build.labels.get(&(x, y, z)).cloned());
                        if live {
                            if let Some(s) = &w.sim {
                                let state = s.block(x, y, z).to_string();
                                return Ok(json!({
                                    "pos": [x, y, z],
                                    "live": true,
                                    "state": state,
                                    "power": s.power(x, y, z),
                                    "powered": s.powered(x, y, z),
                                    "lit": s.lit(x, y, z),
                                    "bit": s.read_bit(x, y, z),
                                    "net": net
                                }));
                            }
                        }
                        let state = w
                            .cell_state(x, y, z, false)
                            .unwrap_or_else(|| "minecraft:air".to_string());
                        Ok(json!({
                            "pos": [x, y, z],
                            "live": false,
                            "state": state,
                            "net": net
                        }))
                    }) {
                        Ok(v) => Ok(json_response(StatusCode::OK, v.to_string(), None)),
                        Err(e) => Ok(json_response(
                            StatusCode::NOT_FOUND,
                            json!({ "error": e }).to_string(),
                            None,
                        )),
                    }
                }
                [id, "chunks"] => match server.sessions.with_ws(id, |w| Ok(w.chunks_index_json(live))) {
                    Ok(v) => Ok(json_response(StatusCode::OK, v.to_string(), None)),
                    Err(e) => Ok(json_response(
                        StatusCode::NOT_FOUND,
                        json!({ "error": e }).to_string(),
                        None,
                    )),
                },
                [id, "chunks", cx_s, cy_s, cz_s] => {
                    let (Ok(cx), Ok(cy), Ok(cz)) = (
                        cx_s.parse::<i32>(),
                        cy_s.parse::<i32>(),
                        cz_s.parse::<i32>(),
                    ) else {
                        return Ok(json_response(
                            StatusCode::BAD_REQUEST,
                            json!({ "error": "chunk coordinates cx/cy/cz must be integers" })
                                .to_string(),
                            None,
                        ));
                    };
                    let fmt = query.get("format").map(String::as_str).unwrap_or("json");
                    if fmt.eq_ignore_ascii_case("binary"){
                        return Ok(match server.sessions.with_ws(id,|w|Ok(w.chunk_binary([cx,cy,cz],live))){
                            Ok(data)=>binary_response(StatusCode::OK,"application/octet-stream",data),
                            Err(e)=>json_response(StatusCode::NOT_FOUND,json!({"error":e}).to_string(),None)
                        })
                    }
                    if fmt.eq_ignore_ascii_case("glb") {
                        #[cfg(feature = "mesh")]
                        {
                            let pack_path=opts.pack_path.as_deref();
                            let pack_key=pack_path.map(|p| {
                                let meta=std::fs::metadata(p).ok();
                                format!("{p:?}/{:?}/{:?}",meta.as_ref().and_then(|m|m.modified().ok()),meta.map(|m|m.len()))
                            }).unwrap_or_default();
                            let res = server
                                .sessions
                                .with_ws(id, |w| {
                                    // The chunk mesher uses no neighbouring sections.
                                    // Include signed coordinates in the key (vertices are world-space).
                                    let cache=server.sessions.state_dir().filter(|_|!live).map(|dir|{
                                        use sha2::{Digest,Sha256};
                                        let data=w.chunk_binary([cx,cy,cz],false);
                                        let hash=Sha256::new().chain_update(&pack_key).chain_update(&data[12..]).finalize();
                                        dir.join("mesh-cache-v1").join(format!("{cx}_{cy}_{cz}_{hash:x}.glb"))
                                    });
                                    Ok((cache,w.chunk_schematic(cx, cy, cz, live)?))
                                })
                                .and_then(|(cache,schem)| {
                                    if let Some(data)=cache.as_ref().and_then(|path|std::fs::read(path).ok()){
                                        return Ok(data)
                                    }
                                    let source=match pack_path {
                                        Some(p)=>nucleation::meshing::ResourcePackSource::from_file(p).map_err(|e|format!("load pack: {e:?}"))?,
                                        None=>nucleation::meshing::ResourcePackSource::builtin_procedural()
                                    };
                                    let mesh = schem
                                        .to_mesh(&source, &nucleation::meshing::MeshConfig::default())
                                        .map_err(|e| format!("chunk mesh error: {e:?}"))?;
                                    let data=mesh.to_glb().map_err(|e| format!("chunk glb error: {e:?}"))?;
                                    if let Some(path)=cache{
                                        let dir=path.parent().unwrap();
                                        let tmp=dir.join(uuid::Uuid::new_v4().to_string());
                                        if std::fs::create_dir_all(dir).and_then(|_|std::fs::write(&tmp,&data)).and_then(|_|std::fs::rename(&tmp,path)).is_err(){
                                            let _=std::fs::remove_file(tmp);
                                        }
                                    }
                                    Ok(data)
                                });
                            match res {
                                Ok(bytes) => {
                                    Ok(binary_response(StatusCode::OK, "model/gltf-binary", bytes))
                                }
                                Err(e) => Ok(json_response(
                                    StatusCode::BAD_REQUEST,
                                    json!({ "error": e }).to_string(),
                                    None,
                                )),
                            }
                        }
                        #[cfg(not(feature = "mesh"))]
                        {
                            Ok(json_response(
                                StatusCode::NOT_IMPLEMENTED,
                                json!({ "error": "mesh feature disabled" }).to_string(),
                                None,
                            ))
                        }
                    } else {
                        match server
                            .sessions
                            .with_ws(id, |w| Ok(w.chunk_blocks_json(cx, cy, cz, live)))
                        {
                            Ok(v) => Ok(json_response(StatusCode::OK, v.to_string(), None)),
                            Err(e) => Ok(json_response(
                                StatusCode::NOT_FOUND,
                                json!({ "error": e }).to_string(),
                                None,
                            )),
                        }
                    }
                }
                _ => Ok(json_response(
                    StatusCode::NOT_FOUND,
                    json!({ "error": "unknown /api/workspaces route" }).to_string(),
                    None,
                )),
            }
        }
        (Method::GET, p) if opts.ui_dir.is_some() => {
            if let Some(resp) = serve_static_ui(opts.ui_dir.as_deref().unwrap(), p) {
                Ok(resp)
            } else {
                Ok(json_response(
                    StatusCode::NOT_FOUND,
                    json!({ "error": "not found" }).to_string(),
                    None,
                ))
            }
        }
        _ => Ok(json_response(
            StatusCode::NOT_FOUND,
            json!({ "error": "not found; expected /mcp, /events, /health, or /api/{workspaces,stats,history,notes}" })
                .to_string(),
            None,
        )),
    }
}

/// Bind and serve `server` over Streamable HTTP at `addr` with default options.
pub async fn run_http(server: McpServer, addr: SocketAddr) -> Result<(), String> {
    run_http_with_options(server, addr, HttpOptions::default()).await
}

/// Bind and serve `server` over Streamable HTTP + Progressive Live UI at `addr`.
pub async fn run_http_with_options(
    server: McpServer,
    addr: SocketAddr,
    opts: HttpOptions,
) -> Result<(), String> {
    let listener = TcpListener::bind(addr)
        .await
        .map_err(|e| format!("bind {addr}: {e}"))?;
    let local = listener.local_addr().unwrap_or(addr);
    eprintln!(
        "nucleation-mcp Streamable HTTP listening on http://{local}/mcp (UI: http://{local}/, events: http://{local}/events, health: http://{local}/health)"
    );
    if let Some(dir) = &opts.ui_dir {
        eprintln!("  UI assets : {}", dir.display());
    }
    if let Some(pack) = &opts.pack_path {
        eprintln!("  Pack zip  : {}", pack.display());
    }
    if let Some(state_dir) = server.sessions.state_dir() {
        eprintln!("  State dir : {}", state_dir.display());
    }
    serve_listener(server, listener, opts).await
}

/// Serve `server` over an already-bound `TcpListener` (useful for tests with ephemeral port `127.0.0.1:0`).
pub async fn serve_listener(
    mut server: McpServer,
    listener: TcpListener,
    opts: HttpOptions,
) -> Result<(), String> {
    server.sessions.resource_pack = opts.pack_path.clone();
    let opts = Arc::new(opts);
    loop {
        let (stream, _) = listener
            .accept()
            .await
            .map_err(|e| format!("accept error: {e}"))?;
        let io = TokioIo::new(stream);
        let srv = server.clone();
        let o = opts.clone();
        tokio::spawn(async move {
            let service = service_fn(move |req| handle_http(srv.clone(), o.clone(), req));
            if let Err(e) = http1::Builder::new().serve_connection(io, service).await {
                eprintln!("nucleation-mcp http connection error: {e}");
            }
        });
    }
}
