//! Integration tests for fixed WorkFolder persistence, `/api/daemon`,
//! `POST`/`DELETE /api/workspaces`, graceful `POST /api/daemon/shutdown`,
//! and the `nucleation-mcp daemon` CLI (`start`, `status`, `windows`, `config`, `stop`).
#![cfg(feature = "http")]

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

/// Two servers on one workfolder, as when an agent runs next to the daemon.
#[test]
fn servers_sharing_a_workfolder_do_not_overwrite_each_other() {
    use nucleation_mcp::session::{SessionManager, WorkspaceKind};

    let tmp = std::env::temp_dir().join(format!(
        "nucleation-shared-state-{}",
        uuid::Uuid::new_v4().simple()
    ));
    let open = || SessionManager::new_with_state_dir(Some(tmp.clone()));
    let create = |s: &SessionManager, id: &str| {
        s.create(id, WorkspaceKind::Schematic, false, None, None).unwrap();
    };
    let place = |s: &SessionManager, id: &str, state: &str| {
        s.with_ws_mut(id, |ws| {
            ws.schematic.set_block(0, 0, 0, &nucleation::BlockState::new(state.to_string()));
            Ok(())
        })
        .unwrap();
        s.persist_state().unwrap();
    };

    let (first, second) = (open(), open());
    create(&first, "one");
    place(&first, "one", "minecraft:stone");
    create(&second, "two");
    place(&second, "two", "minecraft:dirt");
    // `first` has never heard of "two", and saving again must not remove it.
    place(&first, "one", "minecraft:glass");

    let restored = open();
    for (id, block) in [("one", "minecraft:glass"), ("two", "minecraft:dirt")] {
        let found = restored
            .with_ws(id, |ws| Ok(ws.schematic.get_block(0, 0, 0).map(|b| b.name.to_string())))
            .unwrap();
        assert_eq!(found.as_deref(), Some(block), "{id}");
    }
    let _ = std::fs::remove_dir_all(&tmp);
}

/// `nucleation-mcp update` with a `curl` that serves a release from disk.
#[cfg(unix)]
mod update {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};

    const TAG: &str = "v99.0.0";

    struct Fixture {
        dir: PathBuf,
        addr: String,
    }

    impl Fixture {
        /// A workfolder with a running daemon.
        fn new() -> Self {
            let dir = std::env::temp_dir().join(format!(
                "nucleation-update-test-{}",
                uuid::Uuid::new_v4().simple()
            ));
            for sub in ["fake", "bundle", "work"] {
                std::fs::create_dir_all(dir.join(sub)).unwrap();
            }
            let fake = dir.join("fake");
            write_script(
                &fake.join("curl"),
                &format!(
                    "out=\nwhile [ $# -gt 1 ]; do [ \"$1\" = -o ] && out=\"$2\"; shift; done\n\
                     case \"$1\" in\n\
                     */releases/latest) cat '{0}/release.json' ;;\n\
                     https://example.invalid/bundle) cp '{0}/bundle.tar.gz' \"$out\" ;;\n\
                     *) exit 22 ;;\nesac",
                    fake.display()
                ),
            );
            let port = StdTcpListener::bind("127.0.0.1:0")
                .unwrap()
                .local_addr()
                .unwrap()
                .port();
            let f = Self { dir, addr: format!("127.0.0.1:{port}") };
            let (ok, text) = f.run(&["daemon", "start", "--addr", &f.addr]);
            assert!(ok, "{text}");
            f
        }

        fn run(&self, args: &[&str]) -> (bool, String) {
            let path = std::env::var("PATH").unwrap();
            let out = Command::new(env!("CARGO_BIN_EXE_nucleation-mcp"))
                .args(args)
                .arg("--work-dir")
                .arg(self.dir.join("work"))
                .env("PATH", format!("{}:{path}", self.dir.join("fake").display()))
                .output()
                .unwrap();
            let text = [out.stdout, out.stderr].map(|b| String::from_utf8_lossy(&b).into_owned());
            (out.status.success(), text.join("\n"))
        }

        fn update(&self) -> (bool, String) {
            self.run(&["update"])
        }

        fn release(&self, assets: Value) {
            let release = serde_json::json!({
                "tag_name": TAG,
                "html_url": "https://example.invalid/",
                "assets": assets
            });
            std::fs::write(self.dir.join("fake/release.json"), release.to_string()).unwrap();
        }

        /// Publishes a release whose `nucleation-mcp` is this shell script.
        fn release_bundle(&self, script: &str) {
            let arch = std::env::consts::ARCH;
            let os = std::env::consts::OS;
            self.release(serde_json::json!([{
                "name": format!("nucleation-mcp-{os}-{arch}.tar.gz"),
                "browser_download_url": "https://example.invalid/bundle"
            }]));
            write_script(&self.dir.join("bundle/nucleation-mcp"), script);
            let ok = Command::new("tar")
                .arg("-czf")
                .arg(self.dir.join("fake/bundle.tar.gz"))
                .arg("-C")
                .arg(self.dir.join("bundle"))
                .arg(".")
                .status()
                .unwrap()
                .success();
            assert!(ok);
        }

        fn pid(&self) -> u64 {
            let (status, body) = http_request_local(&self.addr, "GET", "/health")
                .unwrap_or_else(|e| panic!("the daemon is not running: {e}"));
            assert_eq!(status, 200);
            serde_json::from_str::<Value>(&body).unwrap()["pid"].as_u64().unwrap()
        }

        fn installed(&self, file: &str) -> Option<String> {
            std::fs::read_to_string(self.dir.join("work").join(file)).ok()
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            self.run(&["daemon", "stop"]);
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    fn write_script(path: &Path, body: &str) {
        std::fs::write(path, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    fn working() -> String {
        format!("exec '{}' \"$@\"", env!("CARGO_BIN_EXE_nucleation-mcp"))
    }

    #[test]
    fn a_failed_download_does_not_touch_the_daemon() {
        let f = Fixture::new();
        let pid = f.pid();
        f.release_bundle("exit 0");
        std::fs::remove_file(f.dir.join("fake/bundle.tar.gz")).unwrap();
        let (ok, text) = f.update();
        assert!(!ok && text.contains("download failed"), "{text}");
        assert_eq!(f.pid(), pid);

        std::fs::write(f.dir.join("fake/bundle.tar.gz"), "not an archive").unwrap();
        let (ok, text) = f.update();
        assert!(!ok, "{text}");
        assert_eq!(f.pid(), pid);
    }

    #[test]
    fn a_failed_installation_restarts_the_daemon() {
        let f = Fixture::new();
        f.release_bundle(&working());
        // In the way of the directory.
        std::fs::write(f.dir.join("work/bin"), "").unwrap();
        let (ok, text) = f.update();
        assert!(!ok && text.contains("create bin dir"), "{text}");
        f.pid();
        assert_eq!(f.installed("version.txt"), None);
    }

    #[test]
    fn a_failed_installer_script_restarts_the_daemon() {
        let f = Fixture::new();
        f.release(serde_json::json!([]));
        std::fs::write(f.dir.join("work/install.sh"), "exit 1").unwrap();
        let (ok, text) = f.update();
        assert!(!ok && text.contains("install.sh exited"), "{text}");
        f.pid();
        assert_eq!(f.installed("version.txt"), None);
    }

    #[test]
    fn a_version_that_does_not_start_is_rolled_back() {
        let f = Fixture::new();
        f.release_bundle(&working());
        let (ok, text) = f.update();
        assert!(ok, "{text}");
        let good = f.installed("bin/nucleation-mcp");
        assert_eq!(f.installed("version.txt").as_deref(), Some("v99.0.0\n"));
        std::fs::write(f.dir.join("work/version.txt"), "v98\n").unwrap();

        f.release_bundle("exit 3");
        let (ok, text) = f.update();
        assert!(!ok && text.contains("previous version is running again"), "{text}");
        f.pid();
        assert_eq!(f.installed("bin/nucleation-mcp"), good);
        assert_eq!(f.installed("version.txt").as_deref(), Some("v98\n"));
    }
}
