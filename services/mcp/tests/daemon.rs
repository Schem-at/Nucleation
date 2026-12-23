//! Integration tests for fixed WorkFolder persistence, `/api/daemon`,
//! `POST`/`DELETE /api/workspaces`, graceful `POST /api/daemon/shutdown`,
//! and the `nucleation-mcp daemon` CLI (`start`, `status`, `windows`, `config`, `stop`).

use std::net::TcpListener as StdTcpListener;
use std::process::Command;

use nucleation_mcp::{
    daemon::http_request_local,
    transport::http::{serve_listener, HttpOptions},
    McpServer, ServerConfig, WorkFolder,
};
use serde_json::Value;
use tokio::net::TcpListener;

#[tokio::test]
async fn daemon_http_endpoints_and_graceful_shutdown_persist_workfolder() {
    let tmp = std::env::temp_dir().join(format!(
        "nucleation-daemon-http-{}",
        uuid::Uuid::new_v4().simple()
    ));
    let wf = WorkFolder::new(&tmp);
    wf.ensure_dirs().unwrap();

    let server = McpServer::new(ServerConfig {
        state_dir: Some(wf.state_dir()),
        ..Default::default()
    });

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (shutdown_tx, _rx) = tokio::sync::watch::channel(false);
    let opts = HttpOptions {
        work_dir: Some(wf.root().to_path_buf()),
        log_path: Some(wf.daemon_log_path()),
        shutdown_tx: Some(shutdown_tx),
        ..Default::default()
    };

    let srv_handle = tokio::spawn(serve_listener(server, listener, opts));
    let addr_str = addr.to_string();

    // 1. /health reports pid + workDir
    let (status, body) = tokio::task::spawn_blocking({
        let a = addr_str.clone();
        move || http_request_local(&a, "GET", "/health")
    })
    .await
    .unwrap()
    .unwrap();
    assert_eq!(status, 200);
    let health: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(health["status"], "ok");
    assert_eq!(health["workDir"], wf.root().display().to_string());

    // 2. /api/daemon reports canonical workfolder subdirectories
    let (status, body) = tokio::task::spawn_blocking({
        let a = addr_str.clone();
        move || http_request_local(&a, "GET", "/api/daemon")
    })
    .await
    .unwrap()
    .unwrap();
    assert_eq!(status, 200);
    let daemon: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(daemon["exportsDir"], wf.exports_dir().display().to_string());
    assert_eq!(daemon["libraryDir"], wf.library_dir().display().to_string());
    assert_eq!(daemon["canShutdown"], true);
    assert!(daemon["installedVersion"].as_str().is_some_and(|s| !s.is_empty()));

    // 2b. GET /api/daemon/config and POST /api/daemon/config persist settings + validate input
    let (status, body) = tokio::task::spawn_blocking({
        let a = addr_str.clone();
        move || http_request_local(&a, "GET", "/api/daemon/config")
    })
    .await
    .unwrap()
    .unwrap();
    assert_eq!(status, 200, "{body}");
    let cfg_get: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(cfg_get["persistent"], true);

    let post_cfg = |a: String, payload: &'static str| {
        tokio::task::spawn_blocking(move || {
            use std::io::{Read, Write};
            let mut s = std::net::TcpStream::connect(&a).unwrap();
            let req = format!(
                "POST /api/daemon/config HTTP/1.1\r\nHost: {a}\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{payload}",
                payload.len()
            );
            s.write_all(req.as_bytes()).unwrap();
            let mut buf = String::new();
            s.read_to_string(&mut buf).unwrap();
            buf
        })
    };

    let ok_save = post_cfg(
        addr_str.clone(),
        r#"{"addr":"127.0.0.1:2599","exposure":"flat","toolsets":["core","hdl"]}"#,
    )
    .await
    .unwrap();
    assert!(ok_save.starts_with("HTTP/1.1 200"), "{ok_save}");
    let saved_cfg = wf.load_config().unwrap();
    assert_eq!(saved_cfg.addr.as_deref(), Some("127.0.0.1:2599"));
    assert_eq!(saved_cfg.exposure.as_deref(), Some("flat"));
    assert_eq!(saved_cfg.toolsets, vec!["core".to_string(), "hdl".to_string()]);

    let bad_save = post_cfg(addr_str.clone(), r#"{"addr":"not-an-addr"}"#)
        .await
        .unwrap();
    assert!(bad_save.starts_with("HTTP/1.1 400"), "{bad_save}");

    let bad_exp = post_cfg(addr_str.clone(), r#"{"exposure":"bogus"}"#)
        .await
        .unwrap();
    assert!(bad_exp.starts_with("HTTP/1.1 400"), "{bad_exp}");

    // 3. POST /api/workspaces creates a window, DELETE closes it
    let created_resp = tokio::task::spawn_blocking({
        let a = addr_str.clone();
        move || {
            use std::io::{Read, Write};
            let mut s = std::net::TcpStream::connect(&a).unwrap();
            let payload = r#"{"id":"win_alpha","kind":"hdl","description":"test window"}"#;
            let req = format!(
                "POST /api/workspaces HTTP/1.1\r\nHost: {a}\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{payload}",
                payload.len()
            );
            s.write_all(req.as_bytes()).unwrap();
            let mut buf = String::new();
            s.read_to_string(&mut buf).unwrap();
            buf
        }
    })
    .await
    .unwrap();
    assert!(created_resp.starts_with("HTTP/1.1 201"), "{created_resp}");
    assert!(wf.state_dir().join("session.json").is_file());

    let (status, body) = tokio::task::spawn_blocking({
        let a = addr_str.clone();
        move || http_request_local(&a, "DELETE", "/api/workspaces/win_alpha")
    })
    .await
    .unwrap()
    .unwrap();
    assert_eq!(status, 200, "{body}");

    // 4. POST /api/daemon/shutdown cleanly stops serve_listener
    let (status, _) = tokio::task::spawn_blocking({
        let a = addr_str.clone();
        move || http_request_local(&a, "POST", "/api/daemon/shutdown")
    })
    .await
    .unwrap()
    .unwrap();
    assert_eq!(status, 200);

    tokio::time::timeout(std::time::Duration::from_secs(3), srv_handle)
        .await
        .expect("server did not shut down cleanly")
        .unwrap()
        .unwrap();

    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn daemon_cli_start_status_windows_config_and_stop() {
    let bin = env!("CARGO_BIN_EXE_nucleation-mcp");
    let tmp = std::env::temp_dir().join(format!(
        "nucleation-daemon-cli-{}",
        uuid::Uuid::new_v4().simple()
    ));
    // Grab a free ephemeral port on localhost.
    let port = {
        let probe = StdTcpListener::bind("127.0.0.1:0").unwrap();
        probe.local_addr().unwrap().port()
    };
    let addr = format!("127.0.0.1:{port}");
    let wd = tmp.display().to_string();

    // 1. config --set-addr
    let out = Command::new(bin)
        .args(["daemon", "config", "--work-dir", &wd, "--set-addr", &addr, "--json"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let cfg: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(cfg["config"]["addr"], addr);

    // 2. daemon start (uses saved addr from config.json!)
    let out = Command::new(bin)
        .args(["daemon", "start", "--work-dir", &wd])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(tmp.join("daemon.json").is_file());
    assert!(tmp.join("logs/daemon.log").is_file());

    // 3. daemon status --json
    let out = Command::new(bin)
        .args(["daemon", "status", "--work-dir", &wd, "--json"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let st: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(st["running"], true, "{st}");
    assert_eq!(st["workDir"], wd);

    // 4. daemon windows --json
    let out = Command::new(bin)
        .args(["daemon", "windows", "--work-dir", &wd, "--json"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let wins: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(wins["count"], 0);
    assert!(wins["overviewUrl"]
        .as_str()
        .unwrap()
        .contains("?view=overview"));

    // 5. daemon stop
    let out = Command::new(bin)
        .args(["daemon", "stop", "--work-dir", &wd])
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert!(!tmp.join("daemon.json").exists());

    // 6. tray --help works without launching a GUI loop
    let out = Command::new(bin).args(["tray", "--help"]).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let help = String::from_utf8_lossy(&out.stdout);
    assert!(help.contains("nucleation-mcp tray"), "{help}");

    // 7. daemon start fails fast when another listener already holds the target port
    let occupied = StdTcpListener::bind("127.0.0.1:0").unwrap();
    let busy_addr = occupied.local_addr().unwrap().to_string();
    let out = Command::new(bin)
        .args(["daemon", "start", "--work-dir", &wd, "--addr", &busy_addr])
        .output()
        .unwrap();
    assert!(
        !out.status.success(),
        "expected daemon start to fail when port is occupied; stdout: {}",
        String::from_utf8_lossy(&out.stdout)
    );
    drop(occupied);

    let _ = std::fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn workfolder_library_js_auto_discovers_custom_register_in_hdl_synth() {
    use nucleation_mcp::protocol::JsonRpcRequest;

    let tmp = std::env::temp_dir().join(format!(
        "nucleation-library-synth-{}",
        uuid::Uuid::new_v4().simple()
    ));
    let wf = WorkFolder::new(&tmp);
    wf.ensure_dirs().unwrap();

    // Drop a minimal custom register generator into `<workfolder>/library/register.js`.
    std::fs::write(
        wf.library_dir().join("register.js"),
        r#"
const width = Math.max(1, Number((params.inputs && params.inputs.d) || params.width || 1));
const cells = [];
const put = (x, y, z, state) => cells.push({ pos: [x, y, z], state });
const d = [];
const q = [];
for (let b = 0; b < width; b++) {
  const x = b * 2;
  put(x, 0, 0, "minecraft:smooth_stone");
  put(x, 0, 1, "minecraft:smooth_stone");
  put(x, 0, 2, "minecraft:smooth_stone");
  put(x, 1, 0, "minecraft:lever[face=floor,facing=south,powered=false]");
  put(x, 1, 1, "minecraft:repeater[facing=north,delay=1,locked=false,powered=false]");
  put(x, 1, 2, "minecraft:redstone_wire");
  d.push([x, 1, 0]);
  q.push([x, 1, 2]);
}
return { cells, inputs: { d }, outputs: { q } };
"#,
    )
    .unwrap();

    let server = McpServer::new(ServerConfig {
        state_dir: Some(wf.state_dir()),
        ..Default::default()
    });
    assert_eq!(server.sessions.library_dir(), Some(wf.library_dir()));

    let call = |id: u64, name: &str, arguments: Value| {
        let srv = &server;
        let name = name.to_string();
        async move {
            let resp = srv
                .handle_request(JsonRpcRequest {
                    jsonrpc: "2.0".into(),
                    id: Some(serde_json::json!(id)),
                    method: "tools/call".into(),
                    params: Some(serde_json::json!({ "name": name, "arguments": arguments })),
                })
                .await
                .unwrap();
            let res = resp.result.expect("missing result");
            assert_ne!(res.get("isError").and_then(Value::as_bool), Some(true), "{res}");
            res.get("structuredContent").cloned().expect("structuredContent")
        }
    };

    call(
        1,
        "workspace",
        serde_json::json!({ "action": "create", "id": "lib_synth_ws", "kind": "hdl" }),
    )
    .await;

    let blif = "\
.model reg2
.inputs d[0] d[1]
.outputs q[0] q[1]
.latch d[0] q[0] 0
.latch d[1] q[1] 0
.end
";
    let body = call(
        2,
        "run",
        serde_json::json!({
            "workspace": "lib_synth_ws",
            "op": "hdl.plan_synth",
            "args": { "blif": blif, "policy": "custom_only" }
        }),
    )
    .await;
    assert_eq!(body["allowed"], true, "{body}");
    assert_eq!(body["uses_default_synthesis"], false, "{body}");
    assert_eq!(body["custom_instances"].as_array().map(Vec::len), Some(1), "{body}");
    assert_eq!(body["default_synthesized"].as_array().map(Vec::len), Some(0), "{body}");
    assert_eq!(body["drc_clean"], true, "{body}");

    let _ = std::fs::remove_dir_all(&tmp);
}
