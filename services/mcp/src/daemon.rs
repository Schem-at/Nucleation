//! Background daemon lifecycle CLI and terminal Windows Overview.
//!
//! Commands (available as `nucleation-mcp daemon <cmd>` or `nucleation-mcp <cmd>`):
//! - `start`   — launch detached HTTP + Studio + MCP daemon (or `--foreground`)
//! - `stop`    — gracefully flush state and stop the running daemon
//! - `restart` — stop then start
//! - `status`  — show daemon PID, URL, workfolder paths, and live workspace overview
//! - `windows` — terminal overview of all open Studio workspace windows + direct URLs
//! - `logs`    — view or follow `<workfolder>/logs/daemon.log`
//! - `open`    — open Studio Overview (or a specific workspace window) in the browser
//! - `config`  — view or update persistent defaults in `<workfolder>/config.json`

use std::fs::OpenOptions;
use std::io::{Read, Seek, SeekFrom, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::workfolder::{DaemonInfo, WorkFolder, WorkFolderConfig};

const DAEMON_HELP: &str = "\
nucleation-mcp daemon <COMMAND> [OPTIONS]

Manage the persistent Nucleation MCP + Studio background daemon backed by a
fixed workfolder (default: ~/.nucleation, or NUCLEATION_HOME / --work-dir).

COMMANDS:
  start [OPTIONS]     Start the background daemon (idempotent if already healthy)
  stop                Gracefully flush state and stop the running daemon
  restart [OPTIONS]   Restart the daemon
  status [--json]     Show daemon health, workfolder layout, and open windows
  windows [--json]    List all open workspace windows with direct Studio URLs
  logs [-n N] [-f]    Show (or follow with -f) the daemon log file
  open [WORKSPACE]    Open Studio Overview (or a specific workspace window) in browser
  config [OPTIONS]    Inspect or update persistent defaults in <workfolder>/config.json
  update [OPTIONS]    Update binaries & Studio UI from GitHub Releases (or --check / --from-source)

COMMON OPTIONS:
  --work-dir DIR      Fixed Nucleation workfolder (default: ~/.nucleation or $NUCLEATION_HOME)
  --addr ADDR         Bind address for HTTP + Studio UI (default: 127.0.0.1:2565)
  --pack PATH         Minecraft resource pack ZIP
  --ui-dir DIR        Built Studio web UI directory
  --exposure MODE     MCP tool exposure ('compact' or 'flat')
  --toolsets D1,D2    Pre-enabled domains in compact mode
  --foreground        Run daemon in the foreground instead of detaching
  --open              Open Studio Overview in browser once started
  --check             With `update`, only check GitHub Releases without installing
  --version TAG       With `update`, install a specific GitHub Release tag (default: latest)
  --from-source       With `update`, rebuild from source instead of downloading a release bundle
  --json              Emit machine-readable JSON (status, windows, config, update --check)";

/// Shared CLI options for daemon subcommands.
#[derive(Debug, Default)]
pub struct DaemonCliOpts {
    pub work_dir: Option<PathBuf>,
    pub addr: Option<String>,
    pub pack_path: Option<PathBuf>,
    pub ui_dir: Option<PathBuf>,
    pub exposure: Option<String>,
    pub toolsets: Vec<String>,
    pub foreground: bool,
    pub open_browser: bool,
    pub json_output: bool,
    pub log_lines: usize,
    pub follow: bool,
    pub positional: Vec<String>,
    // config setters
    pub set_addr: Option<String>,
    pub set_pack: Option<PathBuf>,
    pub set_ui_dir: Option<PathBuf>,
    pub set_exposure: Option<String>,
    pub clear_pack: bool,
    // update options
    pub check_only: bool,
    pub version: Option<String>,
    pub from_source: bool,
}

/// Dispatch `nucleation-mcp daemon <cmd> ...` or top-level shortcut commands.
pub fn run_daemon_cli(cmd: &str, args: Vec<String>) -> Result<(), String> {
    if cmd == "--help" || cmd == "-h" || cmd == "help" {
        println!("{DAEMON_HELP}");
        return Ok(());
    }
    let opts = parse_daemon_opts(args)?;
    let wf = WorkFolder::resolve(opts.work_dir.clone())?;

    match cmd {
        "start" => cmd_start(&wf, &opts),
        "stop" => cmd_stop(&wf),
        "restart" => {
            let _ = cmd_stop(&wf);
            cmd_start(&wf, &opts)
        }
        "status" => cmd_status(&wf, opts.json_output),
        "windows" | "ls" => cmd_windows(&wf, &opts),
        "logs" => cmd_logs(&wf, opts.log_lines, opts.follow),
        "open" => cmd_open(&wf, opts.positional.first().map(String::as_str)),
        "config" => cmd_config(&wf, &opts),
        "update" | "upgrade" => cmd_update(&wf, &opts),
        "tray" => {
            let mut tray_args = Vec::new();
            if let Some(wd) = opts.work_dir {
                tray_args.push("--work-dir".into());
                tray_args.push(wd.display().to_string());
            }
            crate::tray::run_tray_cli(tray_args)
        }
        other => Err(format!(
            "unknown daemon command {other:?}; run `nucleation-mcp daemon --help`"
        )),
    }
}

fn parse_daemon_opts(args: Vec<String>) -> Result<DaemonCliOpts, String> {
    let mut o = DaemonCliOpts {
        log_lines: 60,
        ..Default::default()
    };
    let mut it = args.into_iter().peekable();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--help" | "-h" => {
                println!("{DAEMON_HELP}");
                std::process::exit(0);
            }
            "--work-dir" | "--state-dir" => {
                let v = it.next().ok_or("--work-dir requires a directory path")?;
                o.work_dir = Some(PathBuf::from(v));
            }
            "--addr" | "--http" => {
                let v = it.next().ok_or("--addr requires HOST:PORT")?;
                o.addr = Some(v);
            }
            "--pack" => {
                let v = it.next().ok_or("--pack requires a path")?;
                o.pack_path = Some(PathBuf::from(v));
            }
            "--ui-dir" => {
                let v = it.next().ok_or("--ui-dir requires a directory path")?;
                o.ui_dir = Some(PathBuf::from(v));
            }
            "--exposure" => {
                let v = it.next().ok_or("--exposure requires 'compact' or 'flat'")?;
                o.exposure = Some(v);
            }
            "--toolsets" => {
                let v = it.next().ok_or("--toolsets requires comma-separated domains")?;
                for d in v.split(',').map(str::trim).filter(|s| !s.is_empty()) {
                    o.toolsets.push(d.to_string());
                }
            }
            "--foreground" | "-F" => o.foreground = true,
            "--open" => o.open_browser = true,
            "--json" => o.json_output = true,
            "-f" | "--follow" => o.follow = true,
            "-n" | "--lines" => {
                let v = it.next().ok_or("-n requires a line count")?;
                o.log_lines = v
                    .parse::<usize>()
                    .map_err(|_| format!("invalid line count {v:?}"))?;
            }
            "--set-addr" => {
                o.set_addr = Some(it.next().ok_or("--set-addr requires HOST:PORT")?);
            }
            "--set-pack" => {
                o.set_pack = Some(PathBuf::from(it.next().ok_or("--set-pack requires a path")?));
            }
            "--clear-pack" => o.clear_pack = true,
            "--set-ui-dir" => {
                o.set_ui_dir = Some(PathBuf::from(
                    it.next().ok_or("--set-ui-dir requires a directory")?,
                ));
            }
            "--set-exposure" => {
                let v = it.next().ok_or("--set-exposure requires 'compact' or 'flat'")?;
                crate::ExposureMode::parse(&v)?;
                o.set_exposure = Some(v);
            }
            "--check" => o.check_only = true,
            "--version" => {
                o.version = Some(it.next().ok_or("--version requires a release tag")?);
            }
            "--from-source" => o.from_source = true,
            other if other.starts_with('-') => {
                return Err(format!("unknown daemon option {other:?}; pass --help"));
            }
            pos => o.positional.push(pos.to_string()),
        }
    }
    Ok(o)
}

fn resolved_addr(cfg: &WorkFolderConfig, opts: &DaemonCliOpts) -> String {
    opts.addr
        .clone()
        .or_else(|| cfg.addr.clone())
        .unwrap_or_else(|| "127.0.0.1:2565".to_string())
}

fn cmd_start(wf: &WorkFolder, opts: &DaemonCliOpts) -> Result<(), String> {
    wf.ensure_dirs()?;
    let cfg = wf.load_config()?;

    // Check if an existing daemon for this workfolder is already healthy.
    if let Some(info) = wf.read_daemon_info() {
        if is_pid_alive(info.pid) && http_get_json(&info.addr, "/health").is_ok() {
            println!("nucleation daemon already running");
            print_daemon_summary(&info);
            if opts.open_browser {
                open_url(&format!("{}?view=overview", info.url))?;
            }
            return Ok(());
        }
        if is_daemon_listening(&info) {
            return Err(format!(
                "nucleation daemon (pid {}) is running but not answering on {}; it may be busy. Try again, or run `nucleation-mcp daemon stop`",
                info.pid, info.addr
            ));
        }
        wf.remove_daemon_info();
    }

    let addr = resolved_addr(&cfg, opts);
    // Validate bind address syntax early.
    let _: SocketAddr = addr
        .parse()
        .map_err(|e| format!("invalid daemon --addr {addr:?}: {e}"))?;

    let exposure = opts
        .exposure
        .clone()
        .or(cfg.exposure.clone())
        .unwrap_or_else(|| "compact".to_string());
    let pack = opts.pack_path.clone().or(cfg.pack_path.clone());
    let ui_dir = opts.ui_dir.clone().or(cfg.ui_dir.clone());
    let toolsets = if opts.toolsets.is_empty() {
        cfg.toolsets.clone()
    } else {
        opts.toolsets.clone()
    };

    if opts.foreground {
        let mut fg_args = vec![
            "--http".to_string(),
            addr,
            "--work-dir".to_string(),
            wf.root().display().to_string(),
            "--exposure".to_string(),
            exposure,
        ];
        if !toolsets.is_empty() {
            fg_args.push("--toolsets".into());
            fg_args.push(toolsets.join(","));
        }
        if let Some(p) = pack {
            fg_args.push("--pack".into());
            fg_args.push(p.display().to_string());
        }
        if let Some(u) = ui_dir {
            fg_args.push("--ui-dir".into());
            fg_args.push(u.display().to_string());
        }
        return crate::cli_main(fg_args.into_iter());
    }

    let exe = std::env::current_exe()
        .map_err(|e| format!("resolve current executable: {e}"))?;
    let log_path = wf.daemon_log_path();
    let log_out = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log_path)
        .map_err(|e| format!("open daemon log {}: {e}", log_path.display()))?;
    let log_err = log_out
        .try_clone()
        .map_err(|e| format!("clone daemon log handle: {e}"))?;

    let mut cmd = Command::new(&exe);
    // Support both standalone `nucleation-mcp` and `nucleation mcp` binaries.
    if exe
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n == "nucleation" || n == "nucleation.exe")
    {
        cmd.arg("mcp");
    }
    cmd.arg("--http")
        .arg(&addr)
        .arg("--work-dir")
        .arg(wf.root())
        .arg("--exposure")
        .arg(&exposure)
        .stdin(Stdio::null())
        .stdout(Stdio::from(log_out))
        .stderr(Stdio::from(log_err));

    if !toolsets.is_empty() {
        cmd.arg("--toolsets").arg(toolsets.join(","));
    }
    if let Some(p) = &pack {
        cmd.arg("--pack").arg(p);
    }
    if let Some(u) = &ui_dir {
        cmd.arg("--ui-dir").arg(u);
    }
    configure_detached(&mut cmd);

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("spawn daemon {}: {e}", exe.display()))?;
    let child_pid = child.id();

    let deadline = Instant::now() + Duration::from_secs(12);
    while Instant::now() < deadline {
        if let Ok(Some(status)) = child.try_wait() {
            let tail = read_tail(&log_path, 20).unwrap_or_default();
            return Err(format!(
                "daemon exited prematurely ({status}); recent log ({}):\n{tail}",
                log_path.display()
            ));
        }
        if let Ok(health) = http_get_json(&addr, "/health") {
            // Only accept the readiness probe if it came from the process we just
            // spawned; otherwise another server may already be occupying `addr`.
            if health.get("pid").and_then(Value::as_u64) == Some(u64::from(child_pid)) {
                let info = wf.read_daemon_info().unwrap_or(DaemonInfo {
                    pid: child_pid,
                    addr: addr.clone(),
                    url: format!("http://{addr}/"),
                    mcp_url: format!("http://{addr}/mcp"),
                    work_dir: wf.root().to_path_buf(),
                    state_dir: wf.state_dir(),
                    log_path: log_path.clone(),
                    started_at_ms: crate::session::now_unix_ms(),
                    version: env!("CARGO_PKG_VERSION").to_string(),
                });
                println!("nucleation daemon started");
                print_daemon_summary(&info);
                if opts.open_browser {
                    open_url(&format!("{}?view=overview", info.url))?;
                }
                return Ok(());
            }
        }
        std::thread::sleep(Duration::from_millis(100));
    }

    Err(format!(
        "daemon (pid {child_pid}) did not become healthy on http://{addr}/health within 12s; check {}",
        log_path.display()
    ))
}

fn cmd_stop(wf: &WorkFolder) -> Result<(), String> {
    let Some(info) = wf.read_daemon_info() else {
        println!("nucleation daemon is not running (workfolder: {})", wf.root().display());
        return Ok(());
    };

    // The pid alone proves nothing: after a crash or reboot another program may
    // have it, and we are about to send that pid a signal.
    if !is_daemon_listening(&info) {
        wf.remove_daemon_info();
        println!(
            "removed stale daemon.json (no daemon with pid {} on {})",
            info.pid, info.addr
        );
        return Ok(());
    }

    // 1. Ask the daemon to persist state and shut down gracefully over HTTP.
    let _ = http_request_local(&info.addr, "POST", "/api/daemon/shutdown");

    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if !is_pid_alive(info.pid) {
            wf.remove_daemon_info();
            println!("nucleation daemon stopped (pid {})", info.pid);
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(80));
    }

    // 2. Fallback to SIGTERM / taskkill.
    terminate_pid(info.pid);
    let kill_deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < kill_deadline {
        if !is_pid_alive(info.pid) {
            break;
        }
        std::thread::sleep(Duration::from_millis(80));
    }
    if is_pid_alive(info.pid) {
        return Err(format!("could not stop nucleation daemon (pid {})", info.pid));
    }
    wf.remove_daemon_info();
    println!("nucleation daemon stopped (pid {})", info.pid);
    Ok(())
}

fn cmd_status(wf: &WorkFolder, as_json: bool) -> Result<(), String> {
    let info = wf.read_daemon_info();
    let live_health = info
        .as_ref()
        .filter(|i| is_pid_alive(i.pid))
        .and_then(|i| http_get_json(&i.addr, "/api/daemon").ok());
    let live_workspaces = info
        .as_ref()
        .filter(|_| live_health.is_some())
        .and_then(|i| http_get_json(&i.addr, "/api/workspaces").ok())
        .and_then(|v| v.get("workspaces").and_then(Value::as_array).cloned())
        .unwrap_or_default();

    let running = live_health.is_some();
    if as_json {
        let out = json!({
            "running": running,
            "workDir": wf.root().display().to_string(),
            "stateDir": wf.state_dir().display().to_string(),
            "exportsDir": wf.exports_dir().display().to_string(),
            "libraryDir": wf.library_dir().display().to_string(),
            "logPath": wf.daemon_log_path().display().to_string(),
            "daemon": live_health,
            "windows": live_workspaces
        });
        println!(
            "{}",
            serde_json::to_string_pretty(&out).map_err(|e| e.to_string())?
        );
        return Ok(());
    }

    if let (Some(info), Some(daemon)) = (info, live_health) {
        let uptime_s = daemon
            .get("uptimeMs")
            .and_then(Value::as_u64)
            .unwrap_or(0)
            / 1000;
        println!("nucleation daemon: RUNNING (uptime {})", fmt_uptime(uptime_s));
        print_daemon_summary(&info);
        println!("  Exports    : {}", wf.exports_dir().display());
        println!("  Library    : {}", wf.library_dir().display());
        println!();
        print_windows_table(&info.url, &live_workspaces);
    } else if let Some(info) = wf.read_daemon_info().filter(is_daemon_listening) {
        println!("nucleation daemon: NOT RESPONDING (it may be busy)");
        print_daemon_summary(&info);
    } else {
        if wf.daemon_info_path().exists() {
            wf.remove_daemon_info();
        }
        println!("nucleation daemon: STOPPED");
        println!("  Workfolder : {}", wf.root().display());
        println!("  State      : {}", wf.state_dir().display());
        println!("  Exports    : {}", wf.exports_dir().display());
        println!("  Library    : {}", wf.library_dir().display());
        println!("  Logs       : {}", wf.daemon_log_path().display());
        println!("\nStart with: nucleation-mcp daemon start");
    }
    Ok(())
}

fn cmd_windows(wf: &WorkFolder, opts: &DaemonCliOpts) -> Result<(), String> {
    let info = require_running_daemon(wf)?;
    if opts.open_browser {
        let target = opts.positional.first().map(String::as_str);
        return cmd_open(wf, target);
    }
    let data = http_get_json(&info.addr, "/api/workspaces")?;
    let workspaces = data
        .get("workspaces")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();

    if opts.json_output {
        let items: Vec<Value> = workspaces
            .into_iter()
            .map(|mut w| {
                if let Some(id) = w.get("id").and_then(Value::as_str).map(ToOwned::to_owned) {
                    if let Some(obj) = w.as_object_mut() {
                        obj.insert(
                            "windowUrl".into(),
                            json!(format!("{}?workspace={}", info.url, url_encode_simple(&id))),
                        );
                    }
                }
                w
            })
            .collect();
        println!(
            "{}",
            serde_json::to_string_pretty(&json!({
                "overviewUrl": format!("{}?view=overview", info.url),
                "count": items.len(),
                "windows": items
            }))
            .map_err(|e| e.to_string())?
        );
        return Ok(());
    }

    println!("Overview UI: {}?view=overview", info.url);
    println!();
    print_windows_table(&info.url, &workspaces);
    Ok(())
}

fn cmd_logs(wf: &WorkFolder, lines: usize, follow: bool) -> Result<(), String> {
    let path = wf.daemon_log_path();
    if !path.is_file() {
        return Err(format!("no daemon log yet at {}", path.display()));
    }
    let initial = read_tail(&path, lines)?;
    print!("{initial}");
    let _ = std::io::stdout().flush();
    if !follow {
        return Ok(());
    }

    let mut file = std::fs::File::open(&path)
        .map_err(|e| format!("open {}: {e}", path.display()))?;
    let mut pos = file
        .seek(SeekFrom::End(0))
        .map_err(|e| format!("seek {}: {e}", path.display()))?;
    let mut buf = Vec::new();
    loop {
        buf.clear();
        file.seek(SeekFrom::Start(pos))
            .map_err(|e| format!("seek {}: {e}", path.display()))?;
        let n = file
            .read_to_end(&mut buf)
            .map_err(|e| format!("read {}: {e}", path.display()))?;
        if n > 0 {
            pos += n as u64;
            let _ = std::io::stdout().write_all(&buf);
            let _ = std::io::stdout().flush();
        }
        std::thread::sleep(Duration::from_millis(250));
    }
}

fn cmd_open(wf: &WorkFolder, workspace: Option<&str>) -> Result<(), String> {
    let info = require_running_daemon(wf)?;
    let url = match workspace {
        Some(ws) if !ws.is_empty() => format!("{}?workspace={}", info.url, url_encode_simple(ws)),
        _ => format!("{}?view=overview", info.url),
    };
    println!("Opening {url}");
    open_url(&url)
}

fn cmd_config(wf: &WorkFolder, opts: &DaemonCliOpts) -> Result<(), String> {
    wf.ensure_dirs()?;
    let mut cfg = wf.load_config()?;
    let mut mutated = false;

    if let Some(addr) = &opts.set_addr {
        let _: SocketAddr = addr
            .parse()
            .map_err(|e| format!("invalid --set-addr {addr:?}: {e}"))?;
        cfg.addr = Some(addr.clone());
        mutated = true;
    }
    if let Some(pack) = &opts.set_pack {
        cfg.pack_path = Some(pack.clone());
        mutated = true;
    }
    if opts.clear_pack {
        cfg.pack_path = None;
        mutated = true;
    }
    if let Some(ui) = &opts.set_ui_dir {
        cfg.ui_dir = Some(ui.clone());
        mutated = true;
    }
    if let Some(exp) = &opts.set_exposure {
        cfg.exposure = Some(exp.clone());
        mutated = true;
    }

    if mutated {
        wf.save_config(&cfg)?;
    }

    if opts.json_output {
        println!(
            "{}",
            serde_json::to_string_pretty(&json!({
                "workDir": wf.root().display().to_string(),
                "configPath": wf.config_path().display().to_string(),
                "config": cfg
            }))
            .map_err(|e| e.to_string())?
        );
    } else {
        println!("Workfolder : {}", wf.root().display());
        println!("Config     : {}", wf.config_path().display());
        println!(
            "  addr     : {}",
            cfg.addr.as_deref().unwrap_or("127.0.0.1:2565 (default)")
        );
        println!(
            "  pack     : {}",
            cfg.pack_path
                .as_ref()
                .map(|p| p.display().to_string())
                .unwrap_or_else(|| "(unset)".into())
        );
        println!(
            "  ui_dir   : {}",
            cfg.ui_dir
                .as_ref()
                .map(|p| p.display().to_string())
                .unwrap_or_else(|| "(auto-detect)".into())
        );
        println!(
            "  exposure : {}",
            cfg.exposure.as_deref().unwrap_or("compact (default)")
        );
    }
    Ok(())
}

fn require_running_daemon(wf: &WorkFolder) -> Result<DaemonInfo, String> {
    let info = wf.read_daemon_info().ok_or_else(|| {
        format!(
            "no running nucleation daemon found in {}; run `nucleation-mcp daemon start`",
            wf.root().display()
        )
    })?;
    if !is_pid_alive(info.pid) || http_get_json(&info.addr, "/health").is_err() {
        if is_daemon_listening(&info) {
            return Err(format!(
                "nucleation daemon (pid {}) is running but not answering on {}; it may be busy",
                info.pid, info.addr
            ));
        }
        wf.remove_daemon_info();
        return Err(format!(
            "nucleation daemon (pid {}) is no longer running; run `nucleation-mcp daemon start`",
            info.pid
        ));
    }
    Ok(info)
}

fn print_daemon_summary(info: &DaemonInfo) {
    println!("  PID        : {}", info.pid);
    println!("  Studio UI  : {}?view=overview", info.url);
    println!("  MCP HTTP   : {}", info.mcp_url);
    println!("  Workfolder : {}", info.work_dir.display());
    println!("  State dir  : {}", info.state_dir.display());
    println!("  Logs       : {}", info.log_path.display());
}

fn print_windows_table(base_url: &str, workspaces: &[Value]) {
    if workspaces.is_empty() {
        println!("Windows (0 open workspaces)");
        return;
    }
    println!("Windows ({} open):", workspaces.len());
    println!(
        "  {:<24} {:<10} {:>9} {:<14} {:>5} {:<9} URL",
        "WORKSPACE", "KIND", "BLOCKS", "DIMS", "REV", "SIM"
    );
    for ws in workspaces {
        let id = ws.get("id").and_then(Value::as_str).unwrap_or("?");
        let kind = ws.get("kind").and_then(Value::as_str).unwrap_or("?");
        let blocks = ws.get("blocks").and_then(Value::as_u64).unwrap_or(0);
        let rev = ws.get("revision").and_then(Value::as_u64).unwrap_or(0);
        let dims = ws
            .get("bounds")
            .and_then(|b| {
                let lo = b.get("min")?.as_array()?;
                let hi = b.get("max")?.as_array()?;
                let dx = hi.first()?.as_i64()? - lo.first()?.as_i64()? + 1;
                let dy = hi.get(1)?.as_i64()? - lo.get(1)?.as_i64()? + 1;
                let dz = hi.get(2)?.as_i64()? - lo.get(2)?.as_i64()? + 1;
                Some(format!("{dx}x{dy}x{dz}"))
            })
            .unwrap_or_else(|| "-".into());
        let sim = if ws.get("simLoaded").and_then(Value::as_bool).unwrap_or(false) {
            let t = ws.get("simTick").and_then(Value::as_u64).unwrap_or(0);
            format!("t={t}")
        } else {
            "-".into()
        };
        let url = format!("{base_url}?workspace={}", url_encode_simple(id));
        println!(
            "  {:<24} {:<10} {:>9} {:<14} {:>5} {:<9} {}",
            id, kind, blocks, dims, rev, sim, url
        );
    }
}

fn fmt_uptime(secs: u64) -> String {
    if secs < 60 {
        format!("{secs}s")
    } else if secs < 3600 {
        format!("{}m {}s", secs / 60, secs % 60)
    } else {
        format!("{}h {}m", secs / 3600, (secs % 3600) / 60)
    }
}

fn url_encode_simple(s: &str) -> String {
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

fn read_tail(path: &std::path::Path, max_lines: usize) -> Result<String, String> {
    let raw = std::fs::read_to_string(path)
        .map_err(|e| format!("read {}: {e}", path.display()))?;
    let all: Vec<&str> = raw.lines().collect();
    let start = all.len().saturating_sub(max_lines);
    let mut out = all[start..].join("\n");
    if !out.is_empty() {
        out.push('\n');
    }
    Ok(out)
}

/// Minimal dependency-free local HTTP/1.1 request helper for daemon control.
pub fn http_request_local(addr: &str, method: &str, path: &str) -> Result<(u16, String), String> {
    let sock: SocketAddr = addr
        .parse()
        .map_err(|e| format!("parse addr {addr:?}: {e}"))?;
    let mut stream = TcpStream::connect_timeout(&sock, Duration::from_millis(800))
        .map_err(|e| format!("connect {addr}: {e}"))?;
    let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));

    let req = format!(
        "{method} {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\nContent-Length: 0\r\n\r\n"
    );
    stream
        .write_all(req.as_bytes())
        .map_err(|e| format!("write request: {e}"))?;

    let mut raw = Vec::new();
    stream
        .read_to_end(&mut raw)
        .map_err(|e| format!("read response: {e}"))?;
    let text = String::from_utf8_lossy(&raw);
    let Some((head, body)) = text.split_once("\r\n\r\n") else {
        return Err("malformed HTTP response".into());
    };
    let status = head
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|c| c.parse::<u16>().ok())
        .unwrap_or(0);
    Ok((status, body.to_string()))
}

fn http_get_json(addr: &str, path: &str) -> Result<Value, String> {
    let (status, body) = http_request_local(addr, "GET", path)?;
    if !(200..300).contains(&status) {
        return Err(format!("GET {path} returned HTTP {status}: {body}"));
    }
    serde_json::from_str(&body).map_err(|e| format!("parse JSON from {path}: {e}"))
}

fn is_pid_alive(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    #[cfg(unix)]
    {
        Command::new("kill")
            .arg("-0")
            .arg(pid.to_string())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    }
    #[cfg(windows)]
    {
        Command::new("tasklist")
            .args(["/FI", &format!("PID eq {pid}")])
            .output()
            .is_ok_and(|o| String::from_utf8_lossy(&o.stdout).contains(&pid.to_string()))
    }
}

/// Whether the recorded daemon still exists: its pid is alive and something
/// accepts connections on its address. True for one too busy to answer.
fn is_daemon_listening(info: &DaemonInfo) -> bool {
    is_pid_alive(info.pid)
        && info.addr.parse::<SocketAddr>().is_ok_and(|addr| {
            TcpStream::connect_timeout(&addr, Duration::from_millis(800)).is_ok()
        })
}

fn terminate_pid(pid: u32) {
    #[cfg(unix)]
    {
        let _ = Command::new("kill")
            .arg("-TERM")
            .arg(pid.to_string())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    #[cfg(windows)]
    {
        let _ = Command::new("taskkill")
            .args(["/PID", &pid.to_string(), "/F"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
}

fn open_url(url: &str) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    let status = Command::new("open").arg(url).status();
    #[cfg(target_os = "linux")]
    let status = Command::new("xdg-open").arg(url).status();
    #[cfg(target_os = "windows")]
    let status = Command::new("cmd").args(["/C", "start", "", url]).status();
    status
        .map_err(|e| format!("launch browser: {e}"))?
        .success()
        .then_some(())
        .ok_or_else(|| format!("browser command failed for {url}"))
}

const RELEASE_REPO: &str = "Schem-at/Nucleation";

fn platform_asset_name() -> Result<String, String> {
    let os = match std::env::consts::OS {
        "macos" => "macos",
        "linux" => "linux",
        "windows" => "windows",
        other => return Err(format!("unsupported OS for release bundle: {other}")),
    };
    let arch = match std::env::consts::ARCH {
        "aarch64" => "aarch64",
        "x86_64" => "x86_64",
        other => return Err(format!("unsupported architecture for release bundle: {other}")),
    };
    let ext = if os == "windows" { "zip" } else { "tar.gz" };
    Ok(format!("nucleation-mcp-{os}-{arch}.{ext}"))
}

fn fetch_release_json(version: Option<&str>) -> Result<Value, String> {
    let url = match version {
        Some(tag) if !tag.is_empty() && tag != "latest" => {
            format!("https://api.github.com/repos/{RELEASE_REPO}/releases/tags/{tag}")
        }
        _ => format!("https://api.github.com/repos/{RELEASE_REPO}/releases/latest"),
    };
    #[cfg(not(windows))]
    let out = Command::new("curl")
        .args([
            "-fsSL",
            "-H",
            "Accept: application/vnd.github+json",
            "-H",
            "User-Agent: nucleation-mcp-updater",
            &url,
        ])
        .output()
        .map_err(|e| format!("run curl for {url}: {e}"))?;
    #[cfg(windows)]
    let out = Command::new("powershell")
        .args([
            "-NoProfile",
            "-Command",
            &format!(
                "$ProgressPreference='SilentlyContinue'; (Invoke-WebRequest -Uri '{url}' -Headers @{{'User-Agent'='nucleation-mcp-updater'}} -UseBasicParsing).Content"
            ),
        ])
        .output()
        .map_err(|e| format!("run powershell for {url}: {e}"))?;

    if !out.status.success() {
        return Err(format!(
            "GitHub Releases lookup failed for {url}: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    serde_json::from_slice(&out.stdout).map_err(|e| format!("parse GitHub Release JSON: {e}"))
}

pub(crate) fn read_installed_version(wf: &WorkFolder) -> String {
    std::fs::read_to_string(wf.root().join("version.txt"))
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| format!("v{}", env!("CARGO_PKG_VERSION")))
}

/// Query GitHub Releases for the latest (or specified) release metadata and compare
/// against the locally installed version in `<workfolder>/version.txt`.
pub fn check_github_release(wf: &WorkFolder, version: Option<&str>) -> Result<Value, String> {
    let installed = read_installed_version(wf);
    let asset_name = platform_asset_name()?;
    let release = fetch_release_json(version)?;
    let tag = release
        .get("tag_name")
        .and_then(Value::as_str)
        .ok_or("GitHub Release missing tag_name")?
        .to_string();
    let html_url = release
        .get("html_url")
        .and_then(Value::as_str)
        .unwrap_or("");
    let download_url = release
        .get("assets")
        .and_then(Value::as_array)
        .and_then(|arr| {
            arr.iter().find(|a| {
                a.get("name")
                    .and_then(Value::as_str)
                    .is_some_and(|n| n == asset_name)
            })
        })
        .and_then(|a| a.get("browser_download_url").and_then(Value::as_str))
        .map(ToOwned::to_owned);
    let up_to_date = installed == tag;
    Ok(json!({
        "installed": installed,
        "latest": tag,
        "upToDate": up_to_date,
        "asset": asset_name,
        "prebuiltAvailable": download_url.is_some(),
        "downloadUrl": download_url,
        "releaseUrl": html_url
    }))
}

fn cmd_update(wf: &WorkFolder, opts: &DaemonCliOpts) -> Result<(), String> {
    wf.ensure_dirs()?;
    let info = check_github_release(wf, opts.version.as_deref())?;
    let installed = info["installed"].as_str().unwrap_or("");
    let tag = info["latest"].as_str().unwrap_or("").to_string();
    let html_url = info["releaseUrl"].as_str().unwrap_or("");
    let asset_name = info["asset"].as_str().unwrap_or("").to_string();
    let download_url = info["downloadUrl"].as_str().map(ToOwned::to_owned);
    let up_to_date = info["upToDate"].as_bool().unwrap_or(false);

    if opts.check_only {
        if opts.json_output {
            println!(
                "{}",
                serde_json::to_string_pretty(&info).map_err(|e| e.to_string())?
            );
        } else {
            println!("Installed : {installed}");
            println!("Latest    : {tag} ({html_url})");
            println!(
                "Prebuilt  : {} ({asset_name})",
                if download_url.is_some() {
                    "available"
                } else {
                    "not attached to this release; will fall back to --from-source"
                }
            );
            if up_to_date {
                println!("Status    : up to date");
            } else {
                println!("Status    : update available — run `nucleation-mcp update`");
            }
        }
        return Ok(());
    }

    // Remember whether the daemon was running so we can restart it cleanly afterward.
    let prev_running = wf
        .read_daemon_info()
        .filter(|i| is_pid_alive(i.pid) && http_get_json(&i.addr, "/health").is_ok());

    if prev_running.is_some() {
        println!("Stopping running daemon before updating to {tag}...");
        let _ = cmd_stop(wf);
    }

    // Fast path: download and unpack prebuilt release bundle directly.
    if !opts.from_source {
        if let Some(url) = download_url {
            println!("Downloading {asset_name} ({tag}) from GitHub Releases...");
            install_release_archive(wf, &url, &asset_name, &tag)?;
            println!("Updated Nucleation to {tag} in {}", wf.root().display());
            if let Some(prev) = prev_running {
                println!("Restarting daemon on {}...", prev.addr);
                let restart_opts = DaemonCliOpts {
                    work_dir: Some(wf.root().to_path_buf()),
                    addr: Some(prev.addr),
                    ..Default::default()
                };
                cmd_start(wf, &restart_opts)?;
            }
            return Ok(());
        }
        println!(
            "No prebuilt {asset_name} attached to release {tag}; falling back to installer script..."
        );
    }

    // Fallback / --from-source: delegate to installed or remote install script.
    run_platform_installer(wf, &tag, opts.from_source)?;
    let _ = std::fs::write(wf.root().join("version.txt"), format!("{tag}\n"));

    if let Some(prev) = prev_running {
        println!("Restarting daemon on {}...", prev.addr);
        let restart_opts = DaemonCliOpts {
            work_dir: Some(wf.root().to_path_buf()),
            addr: Some(prev.addr),
            ..Default::default()
        };
        cmd_start(wf, &restart_opts)?;
    }
    Ok(())
}

fn install_release_archive(
    wf: &WorkFolder,
    url: &str,
    asset_name: &str,
    tag: &str,
) -> Result<(), String> {
    let tmp = std::env::temp_dir().join(format!(
        "nucleation-update-{}",
        uuid::Uuid::new_v4().simple()
    ));
    std::fs::create_dir_all(&tmp).map_err(|e| format!("create temp dir: {e}"))?;
    let archive_path = tmp.join(asset_name);

    let result = (|| -> Result<(), String> {
        #[cfg(not(windows))]
        {
            let st = Command::new("curl")
                .args(["-fsSL", "--retry", "2", "-o"])
                .arg(&archive_path)
                .arg(url)
                .status()
                .map_err(|e| format!("download {url}: {e}"))?;
            if !st.success() {
                return Err(format!("download failed for {url}"));
            }
            let st = Command::new("tar")
                .arg("-xzf")
                .arg(&archive_path)
                .arg("-C")
                .arg(&tmp)
                .status()
                .map_err(|e| format!("extract tar.gz: {e}"))?;
            if !st.success() {
                return Err("tar extraction failed".into());
            }
        }
        #[cfg(windows)]
        {
            let st = Command::new("powershell")
                .args([
                    "-NoProfile",
                    "-Command",
                    &format!(
                        "$ProgressPreference='SilentlyContinue'; Invoke-WebRequest -Uri '{url}' -OutFile '{}' -UseBasicParsing; Expand-Archive -Path '{}' -DestinationPath '{}' -Force",
                        archive_path.display(),
                        archive_path.display(),
                        tmp.display()
                    ),
                ])
                .status()
                .map_err(|e| format!("download/extract zip: {e}"))?;
            if !st.success() {
                return Err(format!("download/extract failed for {url}"));
            }
        }

        let bin_dir = wf.root().join("bin");
        std::fs::create_dir_all(&bin_dir).map_err(|e| format!("create bin dir: {e}"))?;
        let exe_ext = if cfg!(windows) { ".exe" } else { "" };

        for name in ["nucleation-mcp", "nucleation"] {
            let file = format!("{name}{exe_ext}");
            let src = tmp.join(&file);
            if src.is_file() {
                let dst = bin_dir.join(&file);
                // On Windows a running exe cannot be overwritten in-place, but it CAN be renamed aside.
                if cfg!(windows) && dst.exists() {
                    let old = bin_dir.join(format!("{name}.old{exe_ext}"));
                    let _ = std::fs::remove_file(&old);
                    let _ = std::fs::rename(&dst, &old);
                }
                // Copy beside the target, then rename: writing into the binary that
                // is running this update fails (Linux) or kills it (macOS).
                let staged = bin_dir.join(format!("{name}.new{exe_ext}"));
                std::fs::copy(&src, &staged)
                    .map_err(|e| format!("install {}: {e}", staged.display()))?;
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    let _ =
                        std::fs::set_permissions(&staged, std::fs::Permissions::from_mode(0o755));
                }
                std::fs::rename(&staged, &dst)
                    .map_err(|e| format!("install {}: {e}", dst.display()))?;
            }
        }

        let extracted_ui = tmp.join("ui");
        if extracted_ui.join("index.html").is_file() {
            let ui_dir = wf.root().join("ui");
            let _ = std::fs::remove_dir_all(&ui_dir);
            copy_dir_recursive(&extracted_ui, &ui_dir)?;
        }

        std::fs::write(wf.root().join("version.txt"), format!("{tag}\n"))
            .map_err(|e| format!("write version.txt: {e}"))?;
        Ok(())
    })();

    let _ = std::fs::remove_dir_all(&tmp);
    result
}

fn copy_dir_recursive(src: &std::path::Path, dst: &std::path::Path) -> Result<(), String> {
    std::fs::create_dir_all(dst).map_err(|e| format!("create {}: {e}", dst.display()))?;
    for entry in std::fs::read_dir(src).map_err(|e| format!("read {}: {e}", src.display()))? {
        let entry = entry.map_err(|e| e.to_string())?;
        let target = dst.join(entry.file_name());
        if entry.path().is_dir() {
            copy_dir_recursive(&entry.path(), &target)?;
        } else {
            std::fs::copy(entry.path(), &target)
                .map_err(|e| format!("copy {}: {e}", target.display()))?;
        }
    }
    Ok(())
}

fn run_platform_installer(wf: &WorkFolder, tag: &str, from_source: bool) -> Result<(), String> {
    #[cfg(not(windows))]
    {
        let local_script = wf.root().join("install.sh");
        let script = if local_script.is_file() {
            local_script
        } else {
            let tmp = std::env::temp_dir().join(format!(
                "nucleation-install-{}.sh",
                uuid::Uuid::new_v4().simple()
            ));
            let url = format!("https://raw.githubusercontent.com/{RELEASE_REPO}/master/deploy/install/install.sh");
            let st = Command::new("curl")
                .args(["-fsSL", "-o"])
                .arg(&tmp)
                .arg(&url)
                .status()
                .map_err(|e| format!("fetch install.sh: {e}"))?;
            if !st.success() {
                return Err(format!("failed to download {url}"));
            }
            tmp
        };
        let mut cmd = Command::new("bash");
        cmd.arg(&script)
            .arg("--work-dir")
            .arg(wf.root())
            .arg("--version")
            .arg(tag)
            .arg("--no-path");
        if from_source {
            cmd.arg("--from-source");
        }
        let st = cmd.status().map_err(|e| format!("run install.sh: {e}"))?;
        if !st.success() {
            return Err("install.sh exited with non-zero status".into());
        }
        Ok(())
    }
    #[cfg(windows)]
    {
        let local_script = wf.root().join("install.ps1");
        let script = if local_script.is_file() {
            local_script
        } else {
            let tmp = std::env::temp_dir().join(format!(
                "nucleation-install-{}.ps1",
                uuid::Uuid::new_v4().simple()
            ));
            let url = format!("https://raw.githubusercontent.com/{RELEASE_REPO}/master/deploy/install/install.ps1");
            let st = Command::new("powershell")
                .args([
                    "-NoProfile",
                    "-Command",
                    &format!("Invoke-WebRequest -Uri '{url}' -OutFile '{}' -UseBasicParsing", tmp.display()),
                ])
                .status()
                .map_err(|e| format!("fetch install.ps1: {e}"))?;
            if !st.success() {
                return Err(format!("failed to download {url}"));
            }
            tmp
        };
        let mut cmd = Command::new("powershell");
        cmd.args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-File"])
            .arg(&script)
            .arg("-WorkDir")
            .arg(wf.root())
            .arg("-Version")
            .arg(tag)
            .arg("-NoPath");
        if from_source {
            cmd.arg("-FromSource");
        }
        let st = cmd.status().map_err(|e| format!("run install.ps1: {e}"))?;
        if !st.success() {
            return Err("install.ps1 exited with non-zero status".into());
        }
        Ok(())
    }
}

/// Detach a child process into its own session / process group so closing the
/// launching terminal or subshell never sends SIGHUP/SIGTERM to the background
/// daemon or tray companion (and hides the console window on Windows).
pub(crate) fn configure_detached(cmd: &mut Command) {
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // SAFETY: `setsid` is async-signal-safe per POSIX.1-2008.
        unsafe {
            cmd.pre_exec(|| {
                extern "C" {
                    fn setsid() -> i32;
                }
                let _ = setsid();
                Ok(())
            });
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW);
    }
}
