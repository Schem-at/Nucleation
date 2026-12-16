//! Interactive MCP 2026 server for Nucleation.
//!
//! Combines:
//! - **Code Execution with MCP** (`exec` tool via sandboxed QuickJS `rquickjs` bound to live `nuc.*` SDK)
//! - **Skills over MCP** (`io.modelcontextprotocol/skills`, SEP-2640: `skills/list`, `skills/get`, `skill://`)
//! - **MCP Tasks** (`io.modelcontextprotocol/tasks`, 2026 GA: `CreateTaskResult`, `tasks/get`, `tasks/update`, `tasks/cancel`)
//! - **Dual Exposure** (`--exposure compact` for lean 8-tool progressive discovery + `listChanged`, OR `--exposure flat` for `openai/mcpfs`)
//! - **Dual Transport** (stdio by default, `--http 127.0.0.1:PORT` for Streamable HTTP + `/events` SSE hook for future live web viewer)

pub mod code_exec;
pub mod domains;
pub mod kitty;
pub mod protocol;
pub mod registry;
pub mod server;
pub mod session;
pub mod skills;
pub mod tasks;
pub mod transport;

pub use protocol::ExposureMode;
pub use server::{McpServer, ServerConfig};

const HELP: &str = "\
nucleation mcp [OPTIONS]

Interactive MCP 2026 server for Nucleation (Redstone HDL, mc-tick simulation, voxel editing,
Code Mode JS execution, Skills over MCP, and async MCP Tasks).

OPTIONS:
  --http [ADDR]           Serve Streamable HTTP + SSE + Live UI on ADDR (default: 127.0.0.1:2565) instead of stdio
  --state-dir DIR         Persist & auto-restore workspaces, checkpoints, and notes in DIR/session.json (fallback: NUCLEATION_MCP_STATE_DIR)
  --ui-dir DIR            Directory containing built progressive web UI assets (auto-detected if omitted)
  --pack PATH             Path to Minecraft resource pack .zip served at /api/pack.zip for live 3D textures
  --exposure MODE         Tool exposure mode: 'compact' (default, 8 core tools + discovery) or 'flat' (ideal for openai/mcpfs)
  --toolsets D1,D2,...    Pre-enable specific domains as first-class tools in compact mode (e.g. hdl,sim)
  --help, -h              Show this help message";

/// CLI entrypoint shared by the standalone `nucleation-mcp` binary and `nucleation mcp`.
pub fn cli_main(args: impl Iterator<Item = String>) -> Result<(), String> {
    let mut exposure = ExposureMode::Compact;
    let mut http_addr: Option<String> = None;
    let mut initial_toolsets: Vec<String> = Vec::new();
    let mut ui_dir: Option<std::path::PathBuf> = None;
    let mut pack_path: Option<std::path::PathBuf> = None;
    let mut state_dir: Option<std::path::PathBuf> = None;

    let mut it = args.peekable();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--help" | "-h" => {
                eprintln!("{HELP}");
                return Ok(());
            }
            "--exposure" => {
                let v = it.next().ok_or("--exposure requires 'compact' or 'flat'")?;
                exposure = ExposureMode::parse(&v)?;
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
            "--state-dir" => {
                let v = it.next().ok_or("--state-dir requires a directory path")?;
                state_dir = Some(std::path::PathBuf::from(v));
            }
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

    if state_dir.is_none() {
        if let Ok(env_dir) = std::env::var("NUCLEATION_MCP_STATE_DIR") {
            if !env_dir.trim().is_empty() {
                state_dir = Some(std::path::PathBuf::from(env_dir));
            }
        }
    }

    let server = McpServer::new(ServerConfig {
        exposure,
        initial_toolsets,
        state_dir,
    });

    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|e| format!("tokio runtime init: {e}"))?;

    if let Some(addr_str) = http_addr {
        #[cfg(feature = "http")]
        {
            let addr: std::net::SocketAddr = addr_str
                .parse()
                .map_err(|e| format!("invalid --http address {addr_str:?}: {e}"))?;
            // Auto-detect local built UI dir and resource pack env if not passed explicitly
            if ui_dir.is_none() {
                let candidate = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("ui/dist");
                if candidate.join("index.html").is_file() {
                    ui_dir = Some(candidate);
                }
            }
            if pack_path.is_none() {
                if let Ok(env_pack) = std::env::var("NUCLEATION_RESOURCE_PACK") {
                    let p = std::path::PathBuf::from(env_pack);
                    if p.is_file() {
                        pack_path = Some(p);
                    }
                }
            }
            let opts = transport::http::HttpOptions { ui_dir, pack_path };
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
