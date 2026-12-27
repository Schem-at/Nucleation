//! Fixed Nucleation workfolder layout (`~/.nucleation` by default).
//!
//! Centralizes all persistent Nucleation MCP & daemon state in one predictable
//! folder so every CLI invocation, MCP stdio session, and background daemon
//! shares the same workspaces, logs, exports, and reusable hardware library:
//!
//! ```text
//! ~/.nucleation/
//! ├── config.json        # persistent defaults (addr, pack, exposure, ui_dir)
//! ├── daemon.json        # live daemon metadata (pid, addr, url, started_at_ms)
//! ├── state/
//! │   └── session.json   # workspaces, checkpoints, generators, notes, history
//! ├── logs/
//! │   └── daemon.log     # background daemon stdout/stderr log
//! ├── exports/           # default folder for schematics & renders
//! └── library/           # reusable custom hardware tiles & packages
//! ```

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};

/// Persistent user configuration stored at `<workfolder>/config.json`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct WorkFolderConfig {
    /// Default HTTP bind address (e.g. `"127.0.0.1:2565"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub addr: Option<String>,
    /// Default Minecraft resource pack ZIP path.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pack_path: Option<PathBuf>,
    /// Default built Studio web UI directory.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ui_dir: Option<PathBuf>,
    /// Default MCP tool exposure mode (`"compact"` or `"flat"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exposure: Option<String>,
    /// Default pre-enabled toolsets in compact mode.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub toolsets: Vec<String>,
}

/// Live daemon metadata written atomically to `<workfolder>/daemon.json`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DaemonInfo {
    pub pid: u32,
    pub addr: String,
    pub url: String,
    pub mcp_url: String,
    pub work_dir: PathBuf,
    pub state_dir: PathBuf,
    pub log_path: PathBuf,
    pub started_at_ms: u64,
    pub version: String,
}

/// Resolved Nucleation workfolder with canonical subdirectories.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkFolder {
    root: PathBuf,
}

impl WorkFolder {
    /// Create a [`WorkFolder`] rooted at an explicit path.
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    /// Resolve the active workfolder using deterministic precedence:
    /// 1. Explicit CLI `--work-dir` / `--state-dir`
    /// 2. `NUCLEATION_HOME` environment variable
    /// 3. Legacy `NUCLEATION_MCP_STATE_DIR` environment variable
    /// 4. `~/.nucleation` (`$HOME/.nucleation` or `%USERPROFILE%\.nucleation`)
    pub fn resolve(explicit: Option<PathBuf>) -> Result<Self, String> {
        if let Some(dir) = explicit {
            return Ok(Self::new(expand_tilde(dir)));
        }
        for key in ["NUCLEATION_HOME", "NUCLEATION_MCP_STATE_DIR"] {
            if let Ok(val) = std::env::var(key) {
                let trimmed = val.trim();
                if !trimmed.is_empty() {
                    return Ok(Self::new(expand_tilde(PathBuf::from(trimmed))));
                }
            }
        }
        let home = home_dir().ok_or_else(|| {
            "unable to determine home directory; pass --work-dir DIR or set NUCLEATION_HOME"
                .to_string()
        })?;
        Ok(Self::new(home.join(".nucleation")))
    }

    /// Root workfolder path (e.g. `/Users/<user>/.nucleation`).
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Directory containing persistent `session.json` and chunk caches.
    pub fn state_dir(&self) -> PathBuf {
        self.root.join("state")
    }

    /// Directory containing daemon logs.
    pub fn logs_dir(&self) -> PathBuf {
        self.root.join("logs")
    }

    /// Canonical background daemon log file (`<root>/logs/daemon.log`).
    pub fn daemon_log_path(&self) -> PathBuf {
        self.logs_dir().join("daemon.log")
    }

    /// Default directory for exported schematics, renders, and bundles.
    pub fn exports_dir(&self) -> PathBuf {
        self.root.join("exports")
    }

    /// Directory for reusable custom hardware tiles / libraries.
    pub fn library_dir(&self) -> PathBuf {
        self.root.join("library")
    }

    /// Persistent configuration file (`<root>/config.json`).
    pub fn config_path(&self) -> PathBuf {
        self.root.join("config.json")
    }

    /// Live daemon discovery file (`<root>/daemon.json`).
    pub fn daemon_info_path(&self) -> PathBuf {
        self.root.join("daemon.json")
    }

    /// Create all canonical subdirectories and transparently migrate a legacy
    /// `<root>/session.json` into `<root>/state/session.json` if needed.
    pub fn ensure_dirs(&self) -> Result<(), String> {
        for dir in [
            self.root.clone(),
            self.state_dir(),
            self.logs_dir(),
            self.exports_dir(),
            self.library_dir(),
        ] {
            std::fs::create_dir_all(&dir)
                .map_err(|e| format!("create workfolder dir {}: {e}", dir.display()))?;
        }
        let legacy_session = self.root.join("session.json");
        let target_session = self.state_dir().join("session.json");
        if legacy_session.is_file() && !target_session.exists() {
            let _ = std::fs::copy(&legacy_session, &target_session);
        }
        Ok(())
    }

    /// Load `<root>/config.json`, returning defaults if it does not yet exist.
    pub fn load_config(&self) -> Result<WorkFolderConfig, String> {
        let path = self.config_path();
        if !path.is_file() {
            return Ok(WorkFolderConfig::default());
        }
        let raw = std::fs::read_to_string(&path)
            .map_err(|e| format!("read {}: {e}", path.display()))?;
        serde_json::from_str(&raw).map_err(|e| format!("parse {}: {e}", path.display()))
    }

    /// Atomically write `<root>/config.json`.
    pub fn save_config(&self, cfg: &WorkFolderConfig) -> Result<(), String> {
        self.ensure_dirs()?;
        let body = serde_json::to_string_pretty(cfg)
            .map_err(|e| format!("serialize config: {e}"))?;
        atomic_write(&self.config_path(), body.as_bytes())
    }

    /// Read `<root>/daemon.json` if present and valid.
    pub fn read_daemon_info(&self) -> Option<DaemonInfo> {
        let raw = std::fs::read_to_string(self.daemon_info_path()).ok()?;
        serde_json::from_str(&raw).ok()
    }

    /// Atomically write `<root>/daemon.json`.
    pub fn write_daemon_info(&self, info: &DaemonInfo) -> Result<(), String> {
        self.ensure_dirs()?;
        let body = serde_json::to_string_pretty(info)
            .map_err(|e| format!("serialize daemon.json: {e}"))?;
        atomic_write(&self.daemon_info_path(), body.as_bytes())
    }

    /// Remove `<root>/daemon.json` if present.
    pub fn remove_daemon_info(&self) {
        let _ = std::fs::remove_file(self.daemon_info_path());
    }

    /// Resolve a user-supplied export path: plain filenames or relative paths
    /// without `./` or `../` are placed inside `<root>/exports/`.
    pub fn resolve_export_path(&self, raw: &str) -> PathBuf {
        let p = Path::new(raw);
        if p.is_absolute() || raw.starts_with("./") || raw.starts_with("../") {
            p.to_path_buf()
        } else {
            self.exports_dir().join(p)
        }
    }
}

/// Replaces a file so that a reader, or a crash, sees the old content or the new, never
/// a part. The temporary name is unique, so that two writers cannot mix theirs.
pub(crate) fn atomic_write(path: &Path, bytes: &[u8]) -> Result<(), String> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let seq = NEXT.fetch_add(1, Ordering::Relaxed);
    let tmp = path.with_extension(format!("tmp.{}.{seq}", std::process::id()));
    std::fs::write(&tmp, bytes)
        .map_err(|e| format!("write {}: {e}", tmp.display()))
        .and_then(|()| {
            std::fs::rename(&tmp, path)
                .map_err(|e| format!("rename {} -> {}: {e}", tmp.display(), path.display()))
        })
        .inspect_err(|_| {
            let _ = std::fs::remove_file(&tmp);
        })
}

fn home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

fn expand_tilde(path: PathBuf) -> PathBuf {
    if let Some(s) = path.to_str() {
        if s == "~" {
            if let Some(h) = home_dir() {
                return h;
            }
        } else if let Some(rest) = s.strip_prefix("~/") {
            if let Some(h) = home_dir() {
                return h.join(rest);
            }
        }
    }
    path
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workfolder_layout_and_config_roundtrip() {
        let tmp = std::env::temp_dir().join(format!(
            "nucleation-wf-test-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let wf = WorkFolder::new(&tmp);
        wf.ensure_dirs().unwrap();
        assert!(wf.state_dir().is_dir());
        assert!(wf.logs_dir().is_dir());
        assert!(wf.exports_dir().is_dir());
        assert!(wf.library_dir().is_dir());

        let cfg = WorkFolderConfig {
            addr: Some("127.0.0.1:2565".into()),
            pack_path: Some(PathBuf::from("/tmp/pack.zip")),
            ui_dir: None,
            exposure: Some("compact".into()),
            toolsets: vec!["hdl".into(), "sim".into()],
        };
        wf.save_config(&cfg).unwrap();
        assert_eq!(wf.load_config().unwrap(), cfg);

        assert_eq!(
            wf.resolve_export_path("adder.schem"),
            wf.exports_dir().join("adder.schem")
        );
        assert_eq!(
            wf.resolve_export_path("/tmp/out.schem"),
            PathBuf::from("/tmp/out.schem")
        );

        let _ = std::fs::remove_dir_all(&tmp);
    }
}
