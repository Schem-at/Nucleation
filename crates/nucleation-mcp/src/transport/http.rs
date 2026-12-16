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

use crate::protocol::{JsonRpcRequest, JsonRpcResponse, ERR_PARSE};
use crate::server::{CallContext, McpServer};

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

fn parse_query(query: Option<&str>) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    let Some(q) = query else {
        return map;
    };
    for pair in q.split('&') {
        if let Some((k, v)) = pair.split_once('=') {
            if !k.is_empty() {
                map.insert(k.to_string(), v.to_string());
            }
        } else if !pair.is_empty() {
            map.insert(pair.to_string(), "1".to_string());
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
                "activeTasks": server.tasks.active_count()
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
        (Method::GET, p) if p.starts_with("/api/workspaces/") => {
            let rest = &p["/api/workspaces/".len()..];
            let segs: Vec<&str> = rest.split('/').filter(|s| !s.is_empty()).collect();
            let live = query
                .get("live")
                .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
            match segs.as_slice() {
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
                            .snapshot_cells()
                            .get(&(x, y, z))
                            .cloned()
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
                    if fmt.eq_ignore_ascii_case("glb") {
                        #[cfg(feature = "mesh")]
                        {
                            let res = server
                                .sessions
                                .with_ws(id, |w| w.chunk_schematic(cx, cy, cz, live))
                                .and_then(|schem| {
                                    let source =
                                        nucleation::meshing::ResourcePackSource::builtin_procedural(
                                        );
                                    let mesh = schem
                                        .to_mesh(&source, &nucleation::meshing::MeshConfig::default())
                                        .map_err(|e| format!("chunk mesh error: {e:?}"))?;
                                    mesh.to_glb()
                                        .map_err(|e| format!("chunk glb error: {e:?}"))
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
    let opts = Arc::new(opts);
    eprintln!(
        "nucleation-mcp Streamable HTTP listening on http://{addr}/mcp (UI: http://{addr}/, events: http://{addr}/events, health: http://{addr}/health)"
    );
    if let Some(dir) = &opts.ui_dir {
        eprintln!("  UI assets : {}", dir.display());
    }
    if let Some(pack) = &opts.pack_path {
        eprintln!("  Pack zip  : {}", pack.display());
    }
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
