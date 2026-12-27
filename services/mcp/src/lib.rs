//! Interactive MCP 2026 server for Nucleation.
//!
//! Combines:
//! - **Fixed Nucleation Workfolder** (`~/.nucleation` by default: `state/`, `logs/`, `exports/`, `library/`, `config.json`, `daemon.json`)
//! - **Daemon CLI** (`daemon start|stop|restart|status|windows|logs|open|config`)
//! - **Code Execution with MCP** (`exec` tool via sandboxed QuickJS `rquickjs` bound to live `nuc.*` SDK)
//! - **Skills over MCP** (`io.modelcontextprotocol/skills`, SEP-2640: `skills/list`, `skills/get`, `skill://`)
//! - **MCP Tasks** (`io.modelcontextprotocol/tasks`, 2026 GA: `CreateTaskResult`, `tasks/get`, `tasks/update`, `tasks/cancel`)
//! - **Dual Exposure** (`--exposure compact` for lean 8-tool progressive discovery + `listChanged`, OR `--exposure flat` for `openai/mcpfs`)
//! - **Dual Transport** (stdio by default, `--http 127.0.0.1:PORT` for Streamable HTTP + `/events` SSE + Live Studio UI)

pub mod code_exec;
pub mod daemon;
pub mod domains;
mod index;
pub mod kitty;
pub mod protocol;
pub mod registry;
pub mod server;
pub mod session;
pub mod skills;
mod state_file;
pub mod tasks;
pub mod transport;
pub mod tray;
pub mod workfolder;

pub use protocol::ExposureMode;
pub use server::{McpServer, ServerConfig};
pub use workfolder::{DaemonInfo, WorkFolder, WorkFolderConfig};

const HELP: &str = "\
nucleation-mcp [COMMAND | OPTIONS]

Interactive MCP 2026 server, persistent Studio daemon, and workfolder manager for Nucleation.

DAEMON COMMANDS (also available via `nucleation-mcp daemon <CMD>`):
  daemon start [OPTS]     Start background HTTP + Studio UI + MCP daemon (default: 127.0.0.1:2565)
  daemon stop             Gracefully flush state and stop the running daemon
  daemon restart [OPTS]   Restart the daemon
  daemon status [--json]  Show daemon health, workfolder layout, and open windows
  daemon windows [--json] Show all open workspace windows and direct Studio URLs
  daemon logs [-n N] [-f] Tail or follow <workfolder>/logs/daemon.log
  daemon open [WORKSPACE] Open Studio Windows Overview (or a workspace) in browser
  daemon config [OPTS]    View or update <workfolder>/config.json defaults
  daemon update [OPTS]    Update binaries & Studio UI from GitHub Releases (--check / --version / --from-source)
  tray [OPTS]             Launch native macOS menu bar / Windows system tray companion (--start / --background)

DIRECT SERVER OPTIONS (stdio by default, or --http for foreground server):
  --http [ADDR]           Serve Streamable HTTP + SSE + Live UI on ADDR (default: 127.0.0.1:2565)
  --work-dir DIR          Fixed Nucleation workfolder (default: ~/.nucleation or $NUCLEATION_HOME)
  --state-dir DIR         Alias for --work-dir (legacy NUCLEATION_MCP_STATE_DIR also supported)
  --ephemeral             Run in memory only without reading/writing the fixed workfolder
  --ui-dir DIR            Directory containing built progressive web UI assets (auto-detected if omitted)
  --pack PATH             Minecraft resource pack ZIP for Studio and exports (fallback NUCLEATION_RESOURCE_PACK)
  --exposure MODE         Tool exposure mode: 'compact' (default) or 'flat'
  --toolsets D1,D2,...    Pre-enable specific domains as first-class tools in compact mode (e.g. hdl,sim)
  --help, -h              Show this help message";

/// CLI entrypoint shared by the standalone `nucleation-mcp` binary and `nucleation mcp`.
pub fn cli_main(args: impl Iterator<Item = String>) -> Result<(), String> {
    let args_vec: Vec<String> = args.collect();
    if let Some(first) = args_vec.first().map(String::as_str) {
        match first {
            "daemon" => {
                let sub = args_vec.get(1).map(String::as_str).unwrap_or("help");
                let rest = if args_vec.len() > 2 {
                    args_vec[2..].to_vec()
                } else {
                    Vec::new()
                };
                return daemon::run_daemon_cli(sub, rest);
            }
            "start" | "stop" | "restart" | "status" | "windows" | "logs" | "open" | "config"
            | "update" | "upgrade" => {
                return daemon::run_daemon_cli(first, args_vec[1..].to_vec());
            }
            "tray" => {
                return tray::run_tray_cli(args_vec[1..].to_vec());
            }
            _ => {}
        }
    }

    let mut exposure: Option<ExposureMode> = None;
    let mut http_addr: Option<String> = None;
    let mut initial_toolsets: Vec<String> = Vec::new();
    let mut ui_dir: Option<std::path::PathBuf> = None;
    let mut pack_path: Option<std::path::PathBuf> = None;
    let mut explicit_work_dir: Option<std::path::PathBuf> = None;
    let mut ephemeral = false;

    let mut it = args_vec.into_iter().peekable();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--help" | "-h" => {
                eprintln!("{HELP}");
                return Ok(());
            }
            "--exposure" => {
                let v = it.next().ok_or("--exposure requires 'compact' or 'flat'")?;
                exposure = Some(ExposureMode::parse(&v)?);
            }
            "--toolsets" => {
                let v = it.next().ok_or("--toolsets requires comma-separated domain names")?;
                for d in v.split(',').map(str::trim).filter(|s| !s.is_empty()) {
                    initial_toolsets.push(d.to_string());
                }
            }
            "--ui-dir" => {
                let v = it.next().ok_or("--ui-dir requires a directory path")?;
                ui_dir = Some(std::path::PathBuf::from(v));
            }
            "--pack" => {
                let v = it.next().ok_or("--pack requires a path to pack.zip")?;
                pack_path = Some(std::path::PathBuf::from(v));
            }
            "--work-dir" | "--state-dir" => {
                let v = it.next().ok_or("--work-dir requires a directory path")?;
                explicit_work_dir = Some(std::path::PathBuf::from(v));
            }
            "--ephemeral" => ephemeral = true,
            "--http" => {
                let addr = match it.peek() {
                    Some(next) if !next.starts_with('-') => it.next().unwrap(),
                    _ => "127.0.0.1:2565".to_string(),
                };
                http_addr = Some(addr);
            }
            other => return Err(format!("unknown nucleation mcp option {other:?}; pass --help")),
        }
    }

    let (work_folder, wf_cfg) = if ephemeral {
        (None, WorkFolderConfig::default())
    } else {
        let wf = WorkFolder::resolve(explicit_work_dir)?;
        wf.ensure_dirs()?;
        let cfg = wf.load_config()?;
        (Some(wf), cfg)
    };

    let exposure = match exposure {
        Some(e) => e,
        None => match wf_cfg.exposure.as_deref() {
            Some(s) => ExposureMode::parse(s)?,
            None => ExposureMode::Compact,
        },
    };
    let asked_for = initial_toolsets.clone();
    if initial_toolsets.is_empty() {
        initial_toolsets = wf_cfg.toolsets.clone();
    }
    if ui_dir.is_none() {
        ui_dir = wf_cfg.ui_dir.clone();
    }
    if pack_path.is_none() {
        pack_path = std::env::var_os("NUCLEATION_RESOURCE_PACK")
            .map(std::path::PathBuf::from)
            .filter(|p| p.is_file())
            .or(wf_cfg.pack_path.clone());
    }

    let state_dir = work_folder.as_ref().map(|wf| wf.state_dir());
    let mut server = McpServer::new(ServerConfig {
        exposure,
        initial_toolsets,
        state_dir,
    });
    if let Some(d) = asked_for.iter().find(|d| !server.registry.has_domain(d)) {
        return Err(format!("--toolsets: unknown domain {d:?}"));
    }
    server.sessions.resource_pack = pack_path.clone();

    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        // Room for deep operations called from a script, on top of the script's own stack.
        .thread_stack_size(8 * 1024 * 1024)
        .build()
        .map_err(|e| format!("tokio runtime init: {e}"))?;

    if let Some(addr_str) = http_addr {
        #[cfg(feature = "http")]
        {
            let addr: std::net::SocketAddr = addr_str
                .parse()
                .map_err(|e| format!("invalid --http address {addr_str:?}: {e}"))?;
            // Auto-detect installed or dev Studio UI directory if not passed explicitly
            if ui_dir.is_none() {
                let mut candidates: Vec<std::path::PathBuf> = Vec::new();
                if let Some(wf) = &work_folder {
                    candidates.push(wf.root().join("ui"));
                }
                if let Ok(exe) = std::env::current_exe() {
                    if let Some(parent) = exe.parent().and_then(|p| p.parent()) {
                        candidates.push(parent.join("ui"));
                    }
                }
                candidates.push(std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("ui/dist"));
                for candidate in candidates {
                    if candidate.join("index.html").is_file() {
                        ui_dir = Some(candidate);
                        break;
                    }
                }
            }
            let opts = transport::http::HttpOptions {
                ui_dir,
                pack_path,
                work_dir: work_folder.as_ref().map(|w| w.root().to_path_buf()),
                log_path: work_folder.as_ref().map(|w| w.daemon_log_path()),
                ..Default::default()
            };
            rt.block_on(transport::http::run_http_with_options(server, addr, opts))
        }
        #[cfg(not(feature = "http"))]
        {
            let _ = (addr_str, ui_dir, pack_path);
            Err("Streamable HTTP transport is compiled out; rebuild with feature `http` (or `mcp-http`)".into())
        }
    } else {
        let _ = (ui_dir, pack_path);
        rt.block_on(transport::stdio::run_stdio(server))
    }
}
