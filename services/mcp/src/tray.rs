//! Native macOS menu bar & Windows system tray companion (`nucleation-mcp tray`).
//!
//! - **macOS**: monochrome Retina template `NSStatusItem` (adapts automatically to Light/Dark
//!   menu bar, runs as `ActivationPolicy::Accessory` with zero Dock icon).
//! - **Windows**: native `Shell_NotifyIconW` system tray icon with crystalline teal status badge
//!   and native context menu.
//! - **Live state**: polls the local Nucleation daemon every 3s in a background thread, keeping
//!   status, installed version, uptime, GitHub Release update status, and the `Open Windows ▸`
//!   submenu continuously up to date.

use std::path::PathBuf;
use std::process::{Command, Stdio};

use crate::workfolder::WorkFolder;

const TRAY_HELP: &str = "\
nucleation-mcp tray [OPTIONS]

Launch the native macOS menu bar / Windows system tray companion for Nucleation.

OPTIONS:
  --work-dir DIR      Fixed Nucleation workfolder (default: ~/.nucleation or $NUCLEATION_HOME)
  --start             Ensure the background daemon is started when the tray launches
  --background, -d    Detach the tray icon into the background and return immediately
  -h, --help          Show this help message";

/// Entry point for `nucleation-mcp tray` and `nucleation-mcp daemon tray`.
pub fn run_tray_cli(args: Vec<String>) -> Result<(), String> {
    let mut work_dir: Option<PathBuf> = None;
    let mut auto_start = false;
    let mut detach = false;

    let mut it = args.into_iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "-h" | "--help" => {
                println!("{TRAY_HELP}");
                return Ok(());
            }
            "--work-dir" | "--state-dir" => {
                let v = it.next().ok_or("--work-dir requires a directory path")?;
                work_dir = Some(PathBuf::from(v));
            }
            "--start" => auto_start = true,
            "--background" | "-d" => detach = true,
            other => return Err(format!("unknown tray option {other:?}; pass --help")),
        }
    }

    let wf = WorkFolder::resolve(work_dir)?;
    wf.ensure_dirs()?;

    if detach {
        let exe = std::env::current_exe().map_err(|e| format!("current_exe: {e}"))?;
        let mut cmd = Command::new(&exe);
        if exe
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n == "nucleation" || n == "nucleation.exe")
        {
            cmd.arg("mcp");
        }
        cmd.arg("tray").arg("--work-dir").arg(wf.root());
        if auto_start {
            cmd.arg("--start");
        }
        cmd.stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        crate::daemon::configure_detached(&mut cmd);
        let child = cmd
            .spawn()
            .map_err(|e| format!("spawn background tray: {e}"))?;
        println!(
            "nucleation tray started in background (pid {}, workfolder: {})",
            child.id(),
            wf.root().display()
        );
        return Ok(());
    }

    if auto_start {
        let _ = crate::daemon::run_daemon_cli(
            "start",
            vec!["--work-dir".into(), wf.root().display().to_string()],
        );
    }

    run_native_tray(wf)
}

/// Generate a crisp 44×44 RGBA geometric Nucleation hexagon crystal icon.
/// - `monochrome_template = true` (macOS): pure black + alpha template so macOS
///   automatically tints it for Light/Dark menu bars; solid center when running,
///   hollow outline when stopped.
/// - `monochrome_template = false` (Windows): crystalline teal (`#0d8a7e`) when
///   running with an emerald status dot, muted slate gray when stopped.
pub fn render_tray_icon_rgba(running: bool, monochrome_template: bool) -> (Vec<u8>, u32, u32) {
    const SIZE: usize = 44;
    let mut rgba = vec![0u8; SIZE * SIZE * 4];
    let cx = (SIZE as f32 - 1.0) * 0.5;
    let cy = (SIZE as f32 - 1.0) * 0.5;

    // Regular pointy-top hexagon signed distance field
    let hex_sdf = |px: f32, py: f32, r: f32| -> f32 {
        let ax = (px - cx).abs();
        let ay = (py - cy).abs();
        let k = 0.866_025_4_f32; // sqrt(3)/2
        (ax * k + ay * 0.5).max(ay) - r
    };

    // Inner diamond crystal SDF
    let diamond_sdf = |px: f32, py: f32, r: f32| -> f32 {
        (px - cx).abs() + (py - cy).abs() - r
    };

    let (base_r, base_g, base_b) = if monochrome_template {
        (0u8, 0u8, 0u8)
    } else if running {
        (13u8, 138u8, 126u8) // Nucleation crystalline teal #0d8a7e
    } else {
        (123u8, 125u8, 119u8) // muted slate #7b7d77
    };

    let dot_cx = 34.5f32;
    let dot_cy = 34.5f32;

    for y in 0..SIZE {
        for x in 0..SIZE {
            let px = x as f32;
            let py = y as f32;

            // Outer hexagon ring: radius 16.5, stroke width ~3.2 px
            let d_outer = hex_sdf(px, py, 16.5);
            let ring_dist = (d_outer + 1.6).abs() - 1.6;
            let ring_alpha = (0.75 - ring_dist).clamp(0.0, 1.0);

            // Inner crystal node (solid when running, subtle small dot when stopped)
            let d_inner = if running {
                diamond_sdf(px, py, 7.2)
            } else {
                diamond_sdf(px, py, 3.2)
            };
            let inner_alpha = if running {
                (0.75 - d_inner).clamp(0.0, 1.0)
            } else {
                ((0.75 - d_inner).clamp(0.0, 1.0)) * 0.45
            };

            let mut a = ring_alpha.max(inner_alpha);
            let mut r = base_r;
            let mut g = base_g;
            let mut b = base_b;

            // Non-template (Windows): crisp green live indicator dot in bottom-right corner
            if !monochrome_template && running {
                let dd = ((px - dot_cx).powi(2) + (py - dot_cy).powi(2)).sqrt();
                if dd < 6.8 {
                    // Subtle cutout halo around status dot
                    if dd < 5.0 {
                        let da = (5.0 - dd).clamp(0.0, 1.0);
                        r = 26;
                        g = 178;
                        b = 104;
                        a = da;
                    } else {
                        a *= ((dd - 5.0) / 1.8).clamp(0.0, 1.0);
                    }
                }
            }

            let idx = (y * SIZE + x) * 4;
            rgba[idx] = r;
            rgba[idx + 1] = g;
            rgba[idx + 2] = b;
            rgba[idx + 3] = (a * 255.0).round() as u8;
        }
    }
    (rgba, SIZE as u32, SIZE as u32)
}

#[cfg(not(all(feature = "tray", any(target_os = "macos", target_os = "windows"))))]
fn run_native_tray(wf: WorkFolder) -> Result<(), String> {
    let url = wf
        .read_daemon_info()
        .map(|i| format!("{}?view=overview", i.url))
        .unwrap_or_else(|| "http://127.0.0.1:2565/?view=overview".to_string());
    Err(format!(
        "native menu bar / tray icon is built for macOS and Windows (feature `tray`); on this platform use `nucleation-mcp daemon status`, `nucleation-mcp daemon windows`, or open {url}"
    ))
}

#[cfg(all(feature = "tray", any(target_os = "macos", target_os = "windows")))]
fn run_native_tray(wf: WorkFolder) -> Result<(), String> {
    use std::collections::HashMap;
    use std::sync::mpsc;
    use std::time::Duration;

    use serde_json::Value;
    use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem, Submenu};
    use tray_icon::{Icon, TrayIcon, TrayIconBuilder};
    use winit::application::ApplicationHandler;
    use winit::event::WindowEvent;
    use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
    use winit::window::WindowId;

    #[derive(Clone, Debug, PartialEq, Eq)]
    struct WindowEntry {
        id: String,
        kind: String,
        blocks: u64,
        sim_tick: Option<u64>,
    }

    #[derive(Clone, Debug, PartialEq, Eq)]
    enum UpdateNotice {
        None,
        Checking,
        UpToDate(String),
        Available { latest: String, prebuilt: bool },
        Updating(String),
        Error(String),
    }

    #[derive(Clone, Debug, PartialEq, Eq)]
    struct TraySnapshot {
        running: bool,
        pid: Option<u32>,
        version: String,
        url: String,
        mcp_url: String,
        uptime_secs: u64,
        windows: Vec<WindowEntry>,
        update: UpdateNotice,
    }

    #[derive(Debug)]
    enum TrayEvent {
        State(TraySnapshot),
        UpdateResult(UpdateNotice),
        Menu(MenuEvent),
    }

    fn poll_snapshot(wf: &WorkFolder, prev_update: &UpdateNotice) -> TraySnapshot {
        let installed = crate::daemon::read_installed_version(wf);
        let default_addr = wf
            .load_config()
            .ok()
            .and_then(|c| c.addr)
            .unwrap_or_else(|| "127.0.0.1:2565".to_string());
        let fallback_url = format!("http://{default_addr}/");
        let fallback_mcp = format!("http://{default_addr}/mcp");

        if let Some(info) = wf.read_daemon_info() {
            if let Ok((200, body)) = crate::daemon::http_request_local(&info.addr, "GET", "/api/daemon")
            {
                if let Ok(d) = serde_json::from_str::<Value>(&body) {
                    let version = d
                        .get("installedVersion")
                        .and_then(Value::as_str)
                        .map(ToOwned::to_owned)
                        .unwrap_or(installed);
                    let uptime_secs = d.get("uptimeMs").and_then(Value::as_u64).unwrap_or(0) / 1000;
                    let mut windows = Vec::new();
                    if let Ok((200, wbody)) =
                        crate::daemon::http_request_local(&info.addr, "GET", "/api/workspaces")
                    {
                        if let Ok(wv) = serde_json::from_str::<Value>(&wbody) {
                            if let Some(arr) = wv.get("workspaces").and_then(Value::as_array) {
                                for w in arr {
                                    let id = w
                                        .get("id")
                                        .and_then(Value::as_str)
                                        .unwrap_or("?")
                                        .to_string();
                                    let kind = w
                                        .get("kind")
                                        .and_then(Value::as_str)
                                        .unwrap_or("hdl")
                                        .to_uppercase();
                                    let blocks =
                                        w.get("blocks").and_then(Value::as_u64).unwrap_or(0);
                                    let sim_tick = w
                                        .get("sim")
                                        .and_then(|s| {
                                            s.get("loaded")
                                                .and_then(Value::as_bool)
                                                .filter(|&b| b)
                                                .map(|_| {
                                                    s.get("tick")
                                                        .and_then(Value::as_u64)
                                                        .unwrap_or(0)
                                                })
                                        });
                                    windows.push(WindowEntry {
                                        id,
                                        kind,
                                        blocks,
                                        sim_tick,
                                    });
                                }
                            }
                        }
                    }
                    return TraySnapshot {
                        running: true,
                        pid: Some(info.pid),
                        version,
                        url: info.url,
                        mcp_url: info.mcp_url,
                        uptime_secs,
                        windows,
                        update: prev_update.clone(),
                    };
                }
            }
        }

        TraySnapshot {
            running: false,
            pid: None,
            version: installed,
            url: fallback_url,
            mcp_url: fallback_mcp,
            uptime_secs: 0,
            windows: Vec::new(),
            update: prev_update.clone(),
        }
    }

    fn fmt_uptime(secs: u64) -> String {
        if secs < 60 {
            format!("{secs}s")
        } else if secs < 3600 {
            format!("{}m", secs / 60)
        } else {
            format!("{}h {}m", secs / 3600, (secs % 3600) / 60)
        }
    }

    fn build_icon(running: bool) -> Result<Icon, String> {
        let is_macos = cfg!(target_os = "macos");
        let (rgba, w, h) = render_tray_icon_rgba(running, is_macos);
        Icon::from_rgba(rgba, w, h).map_err(|e| format!("create tray icon: {e}"))
    }

    fn copy_to_clipboard(text: &str) {
        #[cfg(target_os = "macos")]
        {
            if let Ok(mut child) = Command::new("pbcopy").stdin(Stdio::piped()).spawn() {
                if let Some(mut stdin) = child.stdin.take() {
                    use std::io::Write;
                    let _ = stdin.write_all(text.as_bytes());
                }
                let _ = child.wait();
            }
        }
        #[cfg(target_os = "windows")]
        {
            if let Ok(mut child) = Command::new("clip").stdin(Stdio::piped()).spawn() {
                if let Some(mut stdin) = child.stdin.take() {
                    use std::io::Write;
                    let _ = stdin.write_all(text.as_bytes());
                }
                let _ = child.wait();
            }
        }
    }

    fn open_target(target: &str) {
        #[cfg(target_os = "macos")]
        let _ = Command::new("open").arg(target).spawn();
        #[cfg(target_os = "windows")]
        let _ = Command::new("cmd").args(["/C", "start", "", target]).spawn();
    }

    fn url_encode(s: &str) -> String {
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

    struct BuiltMenu {
        menu: Menu,
        window_ids: HashMap<String, String>,
    }

    fn build_menu(wf: &WorkFolder, snap: &TraySnapshot) -> BuiltMenu {
        let menu = Menu::new();
        let mut window_ids = HashMap::new();

        let status_label = if snap.running {
            let n = snap.windows.len();
            let noun = if n == 1 { "window" } else { "windows" };
            format!(
                "● Running · {} · {} {} · {}",
                snap.version,
                n,
                noun,
                fmt_uptime(snap.uptime_secs)
            )
        } else {
            format!("○ Stopped · {}", snap.version)
        };
        let _ = menu.append(&MenuItem::new(status_label, false, None));
        let _ = menu.append(&MenuItem::new(
            format!("  Workfolder: {}", wf.root().display()),
            false,
            None,
        ));

        match &snap.update {
            UpdateNotice::None => {}
            UpdateNotice::Checking => {
                let _ = menu.append(&MenuItem::new("  Checking GitHub Releases…", false, None));
            }
            UpdateNotice::UpToDate(tag) => {
                let _ = menu.append(&MenuItem::new(format!("  ✓ Up to date ({tag})"), false, None));
            }
            UpdateNotice::Available { latest, .. } => {
                let _ = menu.append(&MenuItem::with_id(
                    "install_update",
                    format!("⬆ Install Update ({latest})"),
                    true,
                    None,
                ));
            }
            UpdateNotice::Updating(tag) => {
                let _ = menu.append(&MenuItem::new(format!("  Updating to {tag}…"), false, None));
            }
            UpdateNotice::Error(msg) => {
                let short: String = msg.chars().take(48).collect();
                let _ = menu.append(&MenuItem::new(format!("  Update check: {short}"), false, None));
            }
        }

        let _ = menu.append(&PredefinedMenuItem::separator());
        let _ = menu.append(&MenuItem::with_id(
            "open_overview",
            "Open Studio Overview",
            true,
            None,
        ));

        let wins_sub = Submenu::new(
            format!("Open Windows ({})", snap.windows.len()),
            true,
        );
        if snap.windows.is_empty() {
            let _ = wins_sub.append(&MenuItem::new("(No open workspaces)", false, None));
        } else {
            for (idx, w) in snap.windows.iter().enumerate() {
                let item_id = format!("win:{idx}");
                let sim_tag = w
                    .sim_tick
                    .map(|t| format!(" · SIM t={t}"))
                    .unwrap_or_default();
                let label = format!("[{}] {} ({} blks{})", w.kind, w.id, w.blocks, sim_tag);
                let _ = wins_sub.append(&MenuItem::with_id(&item_id, label, true, None));
                window_ids.insert(item_id, w.id.clone());
            }
        }
        let _ = menu.append(&wins_sub);

        let _ = menu.append(&PredefinedMenuItem::separator());
        if snap.running {
            let _ = menu.append(&MenuItem::with_id("daemon_restart", "Restart Daemon", true, None));
            let _ = menu.append(&MenuItem::with_id("daemon_stop", "Stop Daemon", true, None));
        } else {
            let _ = menu.append(&MenuItem::with_id("daemon_start", "Start Daemon", true, None));
        }
        let _ = menu.append(&MenuItem::with_id(
            "check_updates",
            "Check for Updates…",
            true,
            None,
        ));

        let _ = menu.append(&PredefinedMenuItem::separator());
        let _ = menu.append(&MenuItem::with_id("open_settings", "Settings…", true, None));
        let _ = menu.append(&MenuItem::with_id(
            "open_workfolder",
            "Open Workfolder",
            true,
            None,
        ));
        let _ = menu.append(&MenuItem::with_id("open_logs", "Open Daemon Log", true, None));
        let _ = menu.append(&MenuItem::with_id(
            "copy_mcp_url",
            "Copy MCP Endpoint",
            true,
            None,
        ));

        let _ = menu.append(&PredefinedMenuItem::separator());
        let _ = menu.append(&MenuItem::with_id("quit_tray", "Quit Menu Bar Icon", true, None));
        if snap.running {
            let _ = menu.append(&MenuItem::with_id(
                "quit_all",
                "Quit & Stop Daemon",
                true,
                None,
            ));
        }

        BuiltMenu { menu, window_ids }
    }

    fn tooltip_for(snap: &TraySnapshot) -> String {
        if snap.running {
            format!(
                "Nucleation {} — Running ({} windows)",
                snap.version,
                snap.windows.len()
            )
        } else {
            format!("Nucleation {} — Stopped", snap.version)
        }
    }

    struct TrayApp {
        wf: WorkFolder,
        proxy: EventLoopProxy<TrayEvent>,
        wake_poll: mpsc::Sender<()>,
        tray: Option<TrayIcon>,
        snap: TraySnapshot,
        window_ids: HashMap<String, String>,
    }

    impl TrayApp {
        fn rebuild_ui(&mut self) {
            let built = build_menu(&self.wf, &self.snap);
            self.window_ids = built.window_ids;
            if let Some(tray) = &self.tray {
                tray.set_menu(Some(Box::new(built.menu)));
                let _ = tray.set_tooltip(Some(tooltip_for(&self.snap)));
                if let Ok(icon) = build_icon(self.snap.running) {
                    #[cfg(target_os = "macos")]
                    let _ = tray.set_icon_templated(Some(icon));
                    #[cfg(not(target_os = "macos"))]
                    let _ = tray.set_icon(Some(icon));
                }
            }
        }

        fn ensure_daemon_running_then_open(&self, suffix: String) {
            let wf = self.wf.clone();
            let wake = self.wake_poll.clone();
            let running = self.snap.running;
            let current_url = self.snap.url.clone();
            std::thread::spawn(move || {
                if !running {
                    let _ = crate::daemon::run_daemon_cli(
                        "start",
                        vec!["--work-dir".into(), wf.root().display().to_string()],
                    );
                    let _ = wake.send(());
                }
                let base = wf
                    .read_daemon_info()
                    .map(|i| i.url)
                    .unwrap_or(current_url);
                open_target(&format!("{base}{suffix}"));
            });
        }
    }

    impl ApplicationHandler<TrayEvent> for TrayApp {
        fn resumed(&mut self, _event_loop: &ActiveEventLoop) {
            if self.tray.is_some() {
                return;
            }
            let built = build_menu(&self.wf, &self.snap);
            self.window_ids = built.window_ids;
            let icon = build_icon(self.snap.running).expect("tray icon");
            let builder = TrayIconBuilder::new()
                .with_menu(Box::new(built.menu))
                .with_tooltip(tooltip_for(&self.snap));
            #[cfg(target_os = "macos")]
            let builder = builder.with_icon_templated(icon);
            #[cfg(not(target_os = "macos"))]
            let builder = builder.with_icon(icon);
            if let Ok(tray) = builder.build() {
                self.tray = Some(tray);
            }
        }

        fn window_event(&mut self, _el: &ActiveEventLoop, _id: WindowId, _ev: WindowEvent) {}

        fn user_event(&mut self, event_loop: &ActiveEventLoop, event: TrayEvent) {
            match event {
                TrayEvent::State(mut next) => {
                    next.update = self.snap.update.clone();
                    if next != self.snap {
                        self.snap = next;
                        self.rebuild_ui();
                    }
                }
                TrayEvent::UpdateResult(notice) => {
                    self.snap.update = notice;
                    self.rebuild_ui();
                }
                TrayEvent::Menu(ev) => {
                    let id = ev.id.0.as_str();
                    if let Some(ws_id) = self.window_ids.get(id).cloned() {
                        let url = format!("{}?workspace={}", self.snap.url, url_encode(&ws_id));
                        open_target(&url);
                        return;
                    }
                    match id {
                        "open_overview" => {
                            self.ensure_daemon_running_then_open("?view=overview".into());
                        }
                        "open_settings" => {
                            self.ensure_daemon_running_then_open("?view=settings".into());
                        }
                        "open_workfolder" => {
                            let _ = self.wf.ensure_dirs();
                            open_target(&self.wf.root().display().to_string());
                        }
                        "open_logs" => {
                            let _ = self.wf.ensure_dirs();
                            let log = self.wf.daemon_log_path();
                            if !log.exists() {
                                let _ = std::fs::write(&log, "");
                            }
                            open_target(&log.display().to_string());
                        }
                        "copy_mcp_url" => {
                            copy_to_clipboard(&self.snap.mcp_url);
                        }
                        "daemon_start" | "daemon_stop" | "daemon_restart" => {
                            let sub = match id {
                                "daemon_start" => "start",
                                "daemon_stop" => "stop",
                                _ => "restart",
                            };
                            let wf = self.wf.clone();
                            let wake = self.wake_poll.clone();
                            std::thread::spawn(move || {
                                let _ = crate::daemon::run_daemon_cli(
                                    sub,
                                    vec!["--work-dir".into(), wf.root().display().to_string()],
                                );
                                let _ = wake.send(());
                            });
                        }
                        "check_updates" => {
                            self.snap.update = UpdateNotice::Checking;
                            self.rebuild_ui();
                            let wf = self.wf.clone();
                            let proxy = self.proxy.clone();
                            std::thread::spawn(move || {
                                let notice = match crate::daemon::check_github_release(&wf, None) {
                                    Ok(v) => {
                                        let latest = v["latest"]
                                            .as_str()
                                            .unwrap_or("latest")
                                            .to_string();
                                        if v["upToDate"].as_bool().unwrap_or(false) {
                                            UpdateNotice::UpToDate(latest)
                                        } else {
                                            UpdateNotice::Available {
                                                latest,
                                                prebuilt: v["prebuiltAvailable"]
                                                    .as_bool()
                                                    .unwrap_or(false),
                                            }
                                        }
                                    }
                                    Err(e) => UpdateNotice::Error(e),
                                };
                                let _ = proxy.send_event(TrayEvent::UpdateResult(notice));
                            });
                        }
                        "install_update" => {
                            let tag = match &self.snap.update {
                                UpdateNotice::Available { latest, .. } => latest.clone(),
                                _ => "latest".into(),
                            };
                            self.snap.update = UpdateNotice::Updating(tag.clone());
                            self.rebuild_ui();
                            let wf = self.wf.clone();
                            let proxy = self.proxy.clone();
                            let wake = self.wake_poll.clone();
                            std::thread::spawn(move || {
                                let notice = match crate::daemon::run_daemon_cli(
                                    "update",
                                    vec![
                                        "--work-dir".into(),
                                        wf.root().display().to_string(),
                                        "--version".into(),
                                        tag.clone(),
                                    ],
                                ) {
                                    Ok(()) => UpdateNotice::UpToDate(tag),
                                    Err(e) => UpdateNotice::Error(e),
                                };
                                let _ = proxy.send_event(TrayEvent::UpdateResult(notice));
                                let _ = wake.send(());
                            });
                        }
                        "quit_tray" => {
                            self.tray.take();
                            event_loop.exit();
                        }
                        "quit_all" => {
                            let _ = crate::daemon::run_daemon_cli(
                                "stop",
                                vec!["--work-dir".into(), self.wf.root().display().to_string()],
                            );
                            self.tray.take();
                            event_loop.exit();
                        }
                        _ => {}
                    }
                }
            }
        }
    }

    let mut builder = EventLoop::<TrayEvent>::with_user_event();
    #[cfg(target_os = "macos")]
    {
        use winit::platform::macos::{ActivationPolicy, EventLoopBuilderExtMacOS};
        builder.with_activation_policy(ActivationPolicy::Accessory);
    }
    let event_loop = builder
        .build()
        .map_err(|e| format!("create tray event loop: {e}"))?;
    event_loop.set_control_flow(ControlFlow::Wait);

    let proxy = event_loop.create_proxy();
    let proxy_menu = proxy.clone();
    MenuEvent::set_event_handler(Some(std::sync::Arc::new(move |ev: MenuEvent| {
        let _ = proxy_menu.send_event(TrayEvent::Menu(ev));
    })));

    let (wake_tx, wake_rx) = mpsc::channel::<()>();
    let initial = poll_snapshot(&wf, &UpdateNotice::None);

    // Lightweight background poller (every 3s or immediately after any user action)
    let poll_wf = wf.clone();
    let poll_proxy = proxy.clone();
    std::thread::spawn(move || loop {
        let _ = wake_rx.recv_timeout(Duration::from_secs(3));
        let snap = poll_snapshot(&poll_wf, &UpdateNotice::None);
        if poll_proxy.send_event(TrayEvent::State(snap)).is_err() {
            break;
        }
    });

    let mut app = TrayApp {
        wf,
        proxy,
        wake_poll: wake_tx,
        tray: None,
        snap: initial,
        window_ids: HashMap::new(),
    };
    event_loop
        .run_app(&mut app)
        .map_err(|e| format!("tray event loop error: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tray_icon_renders_nonempty_rgba_for_both_states() {
        for (running, tmpl) in [(true, true), (false, true), (true, false), (false, false)] {
            let (rgba, w, h) = render_tray_icon_rgba(running, tmpl);
            assert_eq!((w, h), (44, 44));
            assert_eq!(rgba.len(), 44 * 44 * 4);
            let opaque_pixels = rgba.as_chunks::<4>().0.iter().filter(|p| p[3] > 200).count();
            assert!(
                opaque_pixels > 100,
                "expected visible icon pixels for running={running} tmpl={tmpl}, got {opaque_pixels}"
            );
        }
    }
}
