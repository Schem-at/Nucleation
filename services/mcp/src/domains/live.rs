//! Live Minecraft server bridge (`live.*`) — connects `nucleation-mcp` and
//! Studio directly to a running Fabric or Spigot/Paper server hosting the
//! Nucleation Tick Engine (`/api/v1/*`).
//!
//! Uses a zero-dependency HTTP/1.1 client over `std::net::TcpStream` so no
//! extra HTTP client crate is added to the workspace.

use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::time::Duration;

use serde_json::{json, Value};

use crate::registry::{OpRegistry, OpSpec};
use crate::session::SessionManager;

pub fn register(reg: &mut OpRegistry) {
    reg.register(OpSpec {
        name: "live.health",
        domain: "live",
        summary: "Check connectivity to a live Fabric or Spigot Nucleation Tick Engine server (/api/v1/health)",
        tags: &["live", "server", "health", "fabric", "spigot"],
        mutates: false,
        long_running: false,
        args_schema: json!({
            "type": "object",
            "properties": {
                "url": { "type": "string", "description": "Base server bridge URL, e.g. http://127.0.0.1:25596" },
                "token": { "type": "string", "description": "Optional Bearer token configured on the Minecraft server" }
            },
            "required": ["url"]
        }),
        ts_sig: "(args: { url: string; token?: string }): { ok: boolean; platform: string; version: string; regions: number; nativeLoaded: boolean }",
        handler: std::sync::Arc::new(handle_health),
    });

    reg.register(OpSpec {
        name: "live.regions",
        domain: "live",
        summary: "List all active bound Nucleation regions on a live Minecraft server with JIT tier, rate, tick count, and probe counts",
        tags: &["live", "server", "regions", "status"],
        mutates: false,
        long_running: false,
        args_schema: json!({
            "type": "object",
            "properties": {
                "url": { "type": "string", "description": "Base server bridge URL, e.g. http://127.0.0.1:25596" },
                "token": { "type": "string", "description": "Optional Bearer token" },
                "region": { "type": "string", "description": "Optional single region name to inspect" }
            },
            "required": ["url"]
        }),
        ts_sig: "(args: { url: string; token?: string; region?: string }): any",
        handler: std::sync::Arc::new(handle_regions),
    });

    reg.register(OpSpec {
        name: "live.probes",
        domain: "live",
        summary: "Read live 64-tick redstone oscilloscope waveforms and multimeter statistics from a bound server region",
        tags: &["live", "server", "probes", "oscilloscope", "waveform"],
        mutates: false,
        long_running: false,
        args_schema: json!({
            "type": "object",
            "properties": {
                "url": { "type": "string", "description": "Base server bridge URL, e.g. http://127.0.0.1:25596" },
                "region": { "type": "string", "description": "Bound region name" },
                "token": { "type": "string", "description": "Optional Bearer token" }
            },
            "required": ["url", "region"]
        }),
        ts_sig: "(args: { url: string; region: string; token?: string }): { region: string; count: number; simTick: number; channels: any[] }",
        handler: std::sync::Arc::new(handle_probes),
    });

    reg.register(OpSpec {
        name: "live.vcd",
        domain: "live",
        summary: "Export a standard IEEE 1364 .vcd waveform capture directly from a live Minecraft server region",
        tags: &["live", "server", "vcd", "waveform", "export"],
        mutates: false,
        long_running: false,
        args_schema: json!({
            "type": "object",
            "properties": {
                "url": { "type": "string", "description": "Base server bridge URL, e.g. http://127.0.0.1:25596" },
                "region": { "type": "string", "description": "Bound region name" },
                "token": { "type": "string", "description": "Optional Bearer token" }
            },
            "required": ["url", "region"]
        }),
        ts_sig: "(args: { url: string; region: string; token?: string }): { region: string; vcd: string; bytes: number }",
        handler: std::sync::Arc::new(handle_vcd),
    });

    reg.register(OpSpec {
        name: "live.action",
        domain: "live",
        summary: "Control a live bound region on Fabric/Spigot: step, warp, pause, resume, rate, checkpoint, rewind, sync, use_block, add_probe, remove_probe, rearm_trigger",
        tags: &["live", "server", "control", "step", "warp", "probe"],
        mutates: true,
        long_running: false,
        args_schema: json!({
            "type": "object",
            "properties": {
                "url": { "type": "string", "description": "Base server bridge URL, e.g. http://127.0.0.1:25596" },
                "region": { "type": "string", "description": "Bound region name" },
                "action": {
                    "type": "string",
                    "enum": ["step", "warp", "pause", "resume", "rate", "checkpoint", "rewind", "sync", "use_block", "add_probe", "remove_probe", "rearm_trigger"]
                },
                "ticks": { "type": "integer", "description": "Tick count for step or warp" },
                "rate": { "type": "integer", "description": "Tick rate multiplier for action=rate" },
                "stopOnQuiescent": { "type": "boolean", "description": "Stop early on quiescence (step/warp)" },
                "pos": { "type": "array", "minItems": 3, "maxItems": 3, "items": { "type": "integer" }, "description": "World [x,y,z] for use_block or add_probe" },
                "label": { "type": "string", "description": "Probe channel label for add_probe" },
                "channel": { "type": "integer", "description": "Probe channel ID for remove_probe" },
                "token": { "type": "string", "description": "Optional Bearer token" }
            },
            "required": ["url", "region", "action"]
        }),
        ts_sig: "(args: { url: string; region: string; action: string; [k: string]: any }): any",
        handler: std::sync::Arc::new(handle_action),
    });
}

fn req_str<'a>(args: &'a Value, key: &str) -> Result<&'a str, String> {
    args.get(key)
        .and_then(|v| v.as_str())
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| format!("missing required string argument `{key}`"))
}

fn opt_token(args: &Value) -> Option<&str> {
    args.get("token")
        .and_then(|v| v.as_str())
        .filter(|s| !s.trim().is_empty())
}

fn handle_health(_sm: &SessionManager, _sid: &str, args: &Value) -> Result<Value, String> {
    let url = req_str(args, "url")?;
    http_json("GET", url, "/api/v1/health", opt_token(args), None)
}

fn handle_regions(_sm: &SessionManager, _sid: &str, args: &Value) -> Result<Value, String> {
    let url = req_str(args, "url")?;
    let path = if let Some(region) = args.get("region").and_then(|v| v.as_str()).filter(|s| !s.is_empty()) {
        format!("/api/v1/regions/{}", percent_encode(region))
    } else {
        "/api/v1/regions".to_string()
    };
    http_json("GET", url, &path, opt_token(args), None)
}

fn handle_probes(_sm: &SessionManager, _sid: &str, args: &Value) -> Result<Value, String> {
    let url = req_str(args, "url")?;
    let region = req_str(args, "region")?;
    let path = format!("/api/v1/regions/{}/probes", percent_encode(region));
    http_json("GET", url, &path, opt_token(args), None)
}

fn handle_vcd(_sm: &SessionManager, _sid: &str, args: &Value) -> Result<Value, String> {
    let url = req_str(args, "url")?;
    let region = req_str(args, "region")?;
    let path = format!("/api/v1/regions/{}/vcd", percent_encode(region));
    let (status, body) = http_raw("GET", url, &path, opt_token(args), None)?;
    if !(200..300).contains(&status) {
        return Err(format!("live server HTTP {status}: {body}"));
    }
    Ok(json!({
        "region": region,
        "bytes": body.len(),
        "vcd": body,
    }))
}

fn handle_action(_sm: &SessionManager, _sid: &str, args: &Value) -> Result<Value, String> {
    let url = req_str(args, "url")?;
    let region = req_str(args, "region")?;
    let _action = req_str(args, "action")?;
    let mut payload = args.clone();
    if let Some(obj) = payload.as_object_mut() {
        obj.remove("url");
        obj.remove("region");
        obj.remove("token");
    }
    let body_str = serde_json::to_string(&payload).map_err(|e| e.to_string())?;
    let path = format!("/api/v1/regions/{}/action", percent_encode(region));
    http_json("POST", url, &path, opt_token(args), Some(&body_str))
}

fn http_json(
    method: &str,
    base_url: &str,
    path: &str,
    token: Option<&str>,
    body: Option<&str>,
) -> Result<Value, String> {
    let (status, text) = http_raw(method, base_url, path, token, body)?;
    let parsed: Value = serde_json::from_str(&text)
        .unwrap_or_else(|_| json!({ "ok": false, "status": status, "raw": text }));
    if !(200..300).contains(&status) {
        let msg = parsed
            .get("error")
            .and_then(|v| v.as_str())
            .unwrap_or(&text);
        return Err(format!("live server HTTP {status}: {msg}"));
    }
    Ok(parsed)
}

fn parse_http_url(raw: &str) -> Result<(String, u16, String), String> {
    let trimmed = raw.trim().trim_end_matches('/');
    let rest = trimmed
        .strip_prefix("http://")
        .ok_or_else(|| format!("only http:// URLs are supported by live bridge (got `{raw}`)"))?;
    let (authority, prefix) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, ""),
    };
    if authority.is_empty() {
        return Err(format!("missing host in URL `{raw}`"));
    }
    let (host, port) = if let Some(h) = authority.strip_prefix('[') {
        let end = h.find(']').ok_or_else(|| format!("invalid IPv6 host `{authority}`"))?;
        let host = &h[..end];
        let after = &h[end + 1..];
        let port = if let Some(p) = after.strip_prefix(':') {
            p.parse::<u16>().map_err(|_| format!("invalid port `{p}`"))?
        } else {
            80
        };
        (host.to_string(), port)
    } else if let Some((h, p)) = authority.rsplit_once(':') {
        let port = p.parse::<u16>().map_err(|_| format!("invalid port `{p}`"))?;
        (h.to_string(), port)
    } else {
        (authority.to_string(), 80)
    };
    Ok((host, port, prefix.to_string()))
}

fn http_raw(
    method: &str,
    base_url: &str,
    path: &str,
    token: Option<&str>,
    body: Option<&str>,
) -> Result<(u16, String), String> {
    let (host, port, prefix) = parse_http_url(base_url)?;
    let full_path = format!("{prefix}{path}");
    let addr = (host.as_str(), port)
        .to_socket_addrs()
        .map_err(|e| format!("resolve {host}:{port}: {e}"))?
        .next()
        .ok_or_else(|| format!("could not resolve {host}:{port}"))?;

    let mut stream = TcpStream::connect_timeout(&addr, Duration::from_secs(5))
        .map_err(|e| format!("connect {host}:{port}: {e}"))?;
    let _ = stream.set_read_timeout(Some(Duration::from_secs(20)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(10)));

    let body_bytes = body.map(|s| s.as_bytes()).unwrap_or(&[]);
    let mut req = format!(
        "{method} {full_path} HTTP/1.1\r\nHost: {host}:{port}\r\nConnection: close\r\nAccept: application/json, text/plain\r\n"
    );
    if let Some(tok) = token {
        req.push_str(&format!("Authorization: Bearer {tok}\r\n"));
    }
    if body.is_some() {
        req.push_str("Content-Type: application/json\r\n");
        req.push_str(&format!("Content-Length: {}\r\n", body_bytes.len()));
    }
    req.push_str("\r\n");

    let mut wire = Vec::with_capacity(req.len() + body_bytes.len());
    wire.extend_from_slice(req.as_bytes());
    wire.extend_from_slice(body_bytes);

    stream
        .write_all(&wire)
        .and_then(|_| stream.flush())
        .map_err(|e| format!("write request to {host}:{port}: {e}"))?;

    let mut raw = Vec::new();
    stream
        .read_to_end(&mut raw)
        .map_err(|e| format!("read response from {host}:{port}: {e}"))?;

    let split = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or_else(|| "malformed HTTP response (missing header separator)".to_string())?;
    let head = String::from_utf8_lossy(&raw[..split]);
    let mut lines = head.lines();
    let status_line = lines.next().unwrap_or("");
    let status = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse::<u16>().ok())
        .ok_or_else(|| format!("malformed HTTP status line `{status_line}`"))?;

    let is_chunked = lines.any(|l| {
        let lower = l.to_ascii_lowercase();
        lower.starts_with("transfer-encoding:") && lower.contains("chunked")
    });
    let payload = &raw[split + 4..];
    let decoded = if is_chunked {
        decode_chunked(payload)?
    } else {
        payload.to_vec()
    };
    Ok((status, String::from_utf8_lossy(&decoded).into_owned()))
}

fn decode_chunked(mut data: &[u8]) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    loop {
        let Some(pos) = data.windows(2).position(|w| w == b"\r\n") else {
            break;
        };
        let len_str = std::str::from_utf8(&data[..pos])
            .map_err(|_| "invalid chunked length header".to_string())?
            .split(';')
            .next()
            .unwrap_or("")
            .trim();
        let len = usize::from_str_radix(len_str, 16)
            .map_err(|_| format!("invalid chunk size `{len_str}`"))?;
        data = &data[pos + 2..];
        if len == 0 {
            break;
        }
        if data.len() < len {
            return Err("truncated chunked HTTP body".into());
        }
        out.extend_from_slice(&data[..len]);
        data = &data[len..];
        if data.starts_with(b"\r\n") {
            data = &data[2..];
        }
    }
    Ok(out)
}

fn percent_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    #[test]
    fn live_bridge_client_handles_get_post_and_bearer_auth() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let handle = std::thread::spawn(move || {
            for _ in 0..2 {
                let (mut sock, _) = listener.accept().unwrap();
                let mut req_bytes = Vec::new();
                let mut tmp = [0u8; 1024];
                loop {
                    let n = sock.read(&mut tmp).unwrap();
                    if n == 0 {
                        break;
                    }
                    req_bytes.extend_from_slice(&tmp[..n]);
                    if let Some(h_end) = req_bytes.windows(4).position(|w| w == b"\r\n\r\n") {
                        let head = String::from_utf8_lossy(&req_bytes[..h_end]);
                        let content_len = head
                            .lines()
                            .find_map(|l| {
                                let (k, v) = l.split_once(':')?;
                                k.eq_ignore_ascii_case("content-length")
                                    .then(|| v.trim().parse::<usize>().ok())
                                    .flatten()
                            })
                            .unwrap_or(0);
                        if req_bytes.len() >= h_end + 4 + content_len {
                            break;
                        }
                    }
                }
                let req = String::from_utf8_lossy(&req_bytes);
                let authorized = req.contains("Authorization: Bearer secret123");
                let (status, body) = if !authorized {
                    ("403 Forbidden", r#"{"ok":false,"error":"forbidden"}"#)
                } else if req.starts_with("GET /api/v1/health ") {
                    (
                        "200 OK",
                        r#"{"ok":true,"platform":"fabric","version":"0.20.0","regions":2}"#,
                    )
                } else if req.starts_with("POST /api/v1/regions/sudoku/action ") {
                    (
                        "200 OK",
                        r#"{"ok":true,"region":"sudoku","action":"step","ticksExecuted":10}"#,
                    )
                } else {
                    ("404 Not Found", r#"{"ok":false,"error":"not found"}"#)
                };
                let resp = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                sock.write_all(resp.as_bytes()).unwrap();
            }
        });

        let base = format!("http://127.0.0.1:{port}");
        let health = http_json("GET", &base, "/api/v1/health", Some("secret123"), None).unwrap();
        assert_eq!(health["ok"], true);
        assert_eq!(health["platform"], "fabric");
        assert_eq!(health["regions"], 2);

        let act = http_json(
            "POST",
            &base,
            "/api/v1/regions/sudoku/action",
            Some("secret123"),
            Some(r#"{"action":"step","ticks":10}"#),
        )
        .unwrap();
        assert_eq!(act["ticksExecuted"], 10);

        handle.join().unwrap();
    }
}
