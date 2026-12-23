import { useCallback, useEffect, useState } from "react";
import {
  checkDaemonUpdate,
  getDaemonConfig,
  restartDaemon,
  saveDaemonConfig,
  shutdownDaemon,
} from "../api";
import type {
  DaemonConfig,
  DaemonConfigResponse,
  DaemonStatus,
  UpdateCheckResponse,
} from "../types";
import "./SettingsView.css";

interface SettingsViewProps {
  daemon: DaemonStatus | null;
  onCopy: (label: string, text: string) => void;
  onToast: (kind: "ok" | "err", text: string) => void;
  onRefresh: () => void;
}

function formatUptime(ms: number): string {
  const sec = Math.max(0, Math.floor(ms / 1000));
  if (sec < 60) return `${sec}s`;
  const min = Math.floor(sec / 60);
  if (min < 60) return `${min}m ${sec % 60}s`;
  const hrs = Math.floor(min / 60);
  if (hrs < 24) return `${hrs}h ${min % 60}m`;
  const days = Math.floor(hrs / 24);
  return `${days}d ${hrs % 24}h`;
}

export function SettingsView({ daemon, onCopy, onToast, onRefresh }: SettingsViewProps) {
  const [cfgResp, setCfgResp] = useState<DaemonConfigResponse | null>(null);
  const [loadingCfg, setLoadingCfg] = useState(true);
  const [saving, setSaving] = useState(false);
  const [restartNotice, setRestartNotice] = useState(false);

  const [addr, setAddr] = useState("127.0.0.1:2565");
  const [exposure, setExposure] = useState("compact");
  const [toolsets, setToolsets] = useState("");
  const [packPath, setPackPath] = useState("");
  const [uiDir, setUiDir] = useState("");

  const [checkingUpdate, setCheckingUpdate] = useState(false);
  const [updateInfo, setUpdateInfo] = useState<UpdateCheckResponse | null>(null);
  const [updateError, setUpdateError] = useState<string | null>(null);

  const [confirmStop, setConfirmStop] = useState(false);
  const [stopping, setStopping] = useState(false);
  const [restarting, setRestarting] = useState(false);

  const applyConfigToForm = useCallback((cfg: DaemonConfig) => {
    setAddr(cfg.addr ?? "127.0.0.1:2565");
    setExposure(cfg.exposure ?? "compact");
    setToolsets((cfg.toolsets ?? []).join(", "));
    setPackPath(cfg.pack_path ?? "");
    setUiDir(cfg.ui_dir ?? "");
  }, []);

  const loadConfig = useCallback(async () => {
    setLoadingCfg(true);
    try {
      const resp = await getDaemonConfig();
      setCfgResp(resp);
      applyConfigToForm(resp.config);
    } catch (err) {
      onToast("err", err instanceof Error ? err.message : String(err));
    } finally {
      setLoadingCfg(false);
    }
  }, [applyConfigToForm, onToast]);

  useEffect(() => {
    void loadConfig();
  }, [loadConfig]);

  const handleSave = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!cfgResp?.persistent || saving) return;
    setSaving(true);
    try {
      const parsedToolsets = toolsets
        .split(",")
        .map((s) => s.trim())
        .filter(Boolean);
      const payload: DaemonConfig = {
        addr: addr.trim() || null,
        exposure: exposure.trim() || null,
        toolsets: parsedToolsets,
        pack_path: packPath.trim() || null,
        ui_dir: uiDir.trim() || null,
      };
      const res = await saveDaemonConfig(payload);
      setCfgResp((prev) =>
        prev ? { ...prev, config: res.config, configPath: res.configPath } : prev,
      );
      applyConfigToForm(res.config);
      setRestartNotice(res.restartRequired);
      onToast("ok", "Saved settings to config.json");
    } catch (err) {
      onToast("err", err instanceof Error ? err.message : String(err));
    } finally {
      setSaving(false);
    }
  };

  const handleCheckUpdate = async () => {
    if (checkingUpdate) return;
    setCheckingUpdate(true);
    setUpdateError(null);
    try {
      const res = await checkDaemonUpdate();
      setUpdateInfo(res);
      if (res.update_available) {
        onToast("ok", `Update available: ${res.latest}`);
      } else {
        onToast("ok", `Up to date (${res.installed})`);
      }
    } catch (err) {
      const msg = err instanceof Error ? err.message : String(err);
      setUpdateError(msg);
      onToast("err", msg);
    } finally {
      setCheckingUpdate(false);
    }
  };

  const handleRestart = async () => {
    if (restarting) return;
    setRestarting(true);
    try {
      await restartDaemon();
      setRestartNotice(false);
      onToast("ok", "Restarting daemon… reconnecting shortly");
      window.setTimeout(() => {
        onRefresh();
        void loadConfig();
        setRestarting(false);
      }, 2200);
    } catch (err) {
      onToast("err", err instanceof Error ? err.message : String(err));
      setRestarting(false);
    }
  };

  const handleShutdown = async () => {
    if (!confirmStop) {
      setConfirmStop(true);
      window.setTimeout(() => setConfirmStop(false), 5000);
      return;
    }
    setStopping(true);
    try {
      await shutdownDaemon();
      onToast("ok", "Daemon is flushing state and stopping…");
    } catch (err) {
      onToast("err", err instanceof Error ? err.message : String(err));
    } finally {
      setStopping(false);
      setConfirmStop(false);
    }
  };

  const versionLabel = daemon?.installedVersion || daemon?.version || "unknown";
  const paths: Array<{ label: string; value: string }> = [
    daemon?.mcpUrl ? { label: "MCP Endpoint", value: daemon.mcpUrl } : null,
    daemon?.workDir ? { label: "Workfolder", value: daemon.workDir } : null,
    cfgResp?.configPath ? { label: "Config", value: cfgResp.configPath } : null,
    daemon?.stateDir ? { label: "State", value: daemon.stateDir } : null,
    daemon?.exportsDir ? { label: "Exports", value: daemon.exportsDir } : null,
    daemon?.libraryDir ? { label: "Library", value: daemon.libraryDir } : null,
    daemon?.logPath ? { label: "Daemon Log", value: daemon.logPath } : null,
  ].filter((x): x is { label: string; value: string } => Boolean(x));

  return (
    <main className="nuc-settings-shell">
      <div className="nuc-settings-inner">
        {/* Status & Workfolder Card */}
        <section className="nuc-settings-card">
          <div className="nuc-settings-card-head">
            <div>
              <div className="nuc-settings-title">
                <span className={`nuc-dot ${daemon ? "live" : "offline"}`} />
                <span>Nucleation Daemon</span>
                <span className="nuc-tag positive">v{versionLabel.replace(/^v/, "")}</span>
              </div>
              <div className="nuc-settings-sub">
                Live runtime state, version, and fixed workfolder layout
              </div>
            </div>
            <div className="nuc-settings-actions-group">
              <button type="button" className="nuc-btn" onClick={onRefresh}>
                Refresh
              </button>
              {daemon?.canShutdown && cfgResp?.persistent && (
                <button
                  type="button"
                  className="nuc-btn"
                  disabled={restarting || stopping}
                  onClick={() => void handleRestart()}
                  title="Flush workspaces and restart the daemon with the current config.json"
                >
                  {restarting ? "Restarting…" : "Restart Daemon"}
                </button>
              )}
              {daemon?.canShutdown && (
                <button
                  type="button"
                  className={`nuc-btn ${confirmStop ? "active" : ""}`}
                  disabled={stopping || restarting}
                  onClick={() => void handleShutdown()}
                  title="Flush workspaces to state/session.json and shut down the daemon"
                >
                  {stopping
                    ? "Stopping…"
                    : confirmStop
                      ? "Click Again to Stop Daemon"
                      : "Stop Daemon"}
                </button>
              )}
            </div>
          </div>

          {daemon ? (
            <div className="nuc-settings-metrics">
              <span>
                PID <strong>{daemon.pid}</strong>
              </span>
              <span>
                Uptime <strong>{formatUptime(daemon.uptimeMs)}</strong>
              </span>
              <span>
                Windows <strong>{daemon.workspaces}</strong>
              </span>
              {daemon.addr && (
                <span>
                  Listening <strong>{daemon.addr}</strong>
                </span>
              )}
              <span>
                Active Tasks <strong>{daemon.activeTasks}</strong>
              </span>
            </div>
          ) : (
            <div className="nuc-settings-sub">Connecting to daemon status…</div>
          )}

          {paths.length > 0 && (
            <div className="nuc-settings-paths">
              {paths.map((p) => (
                <button
                  key={p.label}
                  type="button"
                  className="nuc-settings-path-row"
                  onClick={() => onCopy(p.label, p.value)}
                  title={`Click to copy ${p.label}: ${p.value}`}
                >
                  <span className="nuc-settings-path-label">{p.label}</span>
                  <span className="nuc-settings-path-val">{p.value}</span>
                </button>
              ))}
            </div>
          )}
        </section>

        {/* Persistent Workfolder Settings Form */}
        <section className="nuc-settings-card">
          <div className="nuc-settings-card-head">
            <div>
              <div className="nuc-settings-title">Workfolder Settings</div>
              <div className="nuc-settings-sub">
                Saved in{" "}
                <span className="nuc-settings-code">
                  {cfgResp?.configPath ?? "~/.nucleation/config.json"}
                </span>{" "}
                and loaded automatically on daemon start
              </div>
            </div>
            {!cfgResp?.persistent && !loadingCfg && (
              <span className="nuc-tag">Ephemeral session (read-only)</span>
            )}
          </div>

          {!cfgResp?.persistent && !loadingCfg && (
            <div className="nuc-settings-banner warn">
              <span>
                This server was started without a persistent workfolder. Launch with{" "}
                <span className="nuc-settings-code">nucleation-mcp daemon start</span> to persist
                settings in <span className="nuc-settings-code">~/.nucleation/config.json</span>.
              </span>
            </div>
          )}

          {restartNotice && (
            <div className="nuc-settings-banner ok">
              <span>
                Settings saved. Restart the daemon to apply new bind address, exposure, or
                resource pack settings.
              </span>
              <div className="nuc-settings-actions-group">
                {daemon?.canShutdown && cfgResp?.persistent && (
                  <button
                    type="button"
                    className="nuc-btn active"
                    disabled={restarting}
                    onClick={() => void handleRestart()}
                  >
                    {restarting ? "Restarting…" : "Restart Daemon Now"}
                  </button>
                )}
                <button
                  type="button"
                  className="nuc-btn"
                  onClick={() => onCopy("restart command", "nucleation-mcp daemon restart")}
                >
                  Copy Command
                </button>
              </div>
            </div>
          )}

          <form onSubmit={(e) => void handleSave(e)}>
            <div className="nuc-settings-grid">
              <div className="nuc-settings-field">
                <label htmlFor="nuc-cfg-addr">Default HTTP / Studio Address</label>
                <input
                  id="nuc-cfg-addr"
                  className="nuc-settings-input"
                  value={addr}
                  onChange={(e) => setAddr(e.target.value)}
                  placeholder="127.0.0.1:2565"
                  disabled={!cfgResp?.persistent || saving}
                />
                <span className="nuc-settings-hint">
                  HOST:PORT where Studio Web UI and /mcp listen (e.g. 127.0.0.1:2565)
                </span>
              </div>

              <div className="nuc-settings-field">
                <label htmlFor="nuc-cfg-exposure">MCP Tool Exposure</label>
                <select
                  id="nuc-cfg-exposure"
                  className="nuc-settings-select"
                  value={exposure}
                  onChange={(e) => setExposure(e.target.value)}
                  disabled={!cfgResp?.persistent || saving}
                >
                  <option value="compact">compact (recommended — low token overhead)</option>
                  <option value="flat">flat (expose every op as a top-level tool)</option>
                </select>
                <span className="nuc-settings-hint">
                  Controls how MCP tools are presented to connected coding agents
                </span>
              </div>

              <div className="nuc-settings-field full">
                <label htmlFor="nuc-cfg-toolsets">Enabled Toolsets (optional)</label>
                <input
                  id="nuc-cfg-toolsets"
                  className="nuc-settings-input"
                  value={toolsets}
                  onChange={(e) => setToolsets(e.target.value)}
                  placeholder="Leave blank for all (e.g. core,hdl,sim,render)"
                  disabled={!cfgResp?.persistent || saving}
                />
                <span className="nuc-settings-hint">
                  Comma-separated allowlist of toolsets; empty enables every built-in toolset
                </span>
              </div>

              <div className="nuc-settings-field full">
                <label htmlFor="nuc-cfg-pack">Minecraft Resource Pack ZIP (optional)</label>
                <input
                  id="nuc-cfg-pack"
                  className="nuc-settings-input"
                  value={packPath}
                  onChange={(e) => setPackPath(e.target.value)}
                  placeholder="/path/to/minecraft-resource-pack.zip"
                  disabled={!cfgResp?.persistent || saving}
                />
                <span className="nuc-settings-hint">
                  Used for accurate block textures in both the 3D viewport and headless renders
                </span>
              </div>

              <div className="nuc-settings-field full">
                <label htmlFor="nuc-cfg-ui">Studio Web UI Directory (optional)</label>
                <input
                  id="nuc-cfg-ui"
                  className="nuc-settings-input"
                  value={uiDir}
                  onChange={(e) => setUiDir(e.target.value)}
                  placeholder="Auto-detected from workfolder/ui"
                  disabled={!cfgResp?.persistent || saving}
                />
                <span className="nuc-settings-hint">
                  Override the static bundle served at the Studio root URL
                </span>
              </div>
            </div>

            <div className="nuc-settings-actions" style={{ marginTop: 14 }}>
              <div className="nuc-settings-actions-group">
                <button
                  type="submit"
                  className="nuc-btn active"
                  disabled={!cfgResp?.persistent || saving || loadingCfg}
                >
                  {saving ? "Saving…" : "Save Settings"}
                </button>
                <button
                  type="button"
                  className="nuc-btn"
                  disabled={saving || loadingCfg}
                  onClick={() => void loadConfig()}
                >
                  Reload
                </button>
              </div>
              <span className="nuc-settings-hint">
                CLI equivalent:{" "}
                <span className="nuc-settings-code">nucleation-mcp daemon config</span>
              </span>
            </div>
          </form>
        </section>

        {/* Updates & Menu Bar / Tray Companion Card */}
        <section className="nuc-settings-card">
          <div className="nuc-settings-card-head">
            <div>
              <div className="nuc-settings-title">Updates &amp; Menu Bar / Tray</div>
              <div className="nuc-settings-sub">
                Check GitHub Releases for newer Nucleation bundles or launch the native status icon
              </div>
            </div>
            <button
              type="button"
              className="nuc-btn"
              disabled={checkingUpdate}
              onClick={() => void handleCheckUpdate()}
            >
              {checkingUpdate ? "Checking GitHub…" : "Check for Updates"}
            </button>
          </div>

          {updateError && (
            <div className="nuc-settings-banner warn">
              <span>Update check failed: {updateError}</span>
            </div>
          )}

          {updateInfo && (
            <div className={`nuc-settings-banner ${updateInfo.update_available ? "warn" : "ok"}`}>
              <div>
                <strong>
                  {updateInfo.update_available
                    ? `Update available: ${updateInfo.latest}`
                    : `Up to date (${updateInfo.installed})`}
                </strong>{" "}
                — Installed <span className="nuc-settings-code">{updateInfo.installed}</span>, Latest{" "}
                <span className="nuc-settings-code">{updateInfo.latest}</span>
              </div>
              <div className="nuc-settings-actions-group">
                {updateInfo.release_url && (
                  <a
                    className="nuc-btn"
                    href={updateInfo.release_url}
                    target="_blank"
                    rel="noreferrer"
                    style={{ textDecoration: "none" }}
                  >
                    Release Notes
                  </a>
                )}
                <button
                  type="button"
                  className="nuc-btn"
                  onClick={() => onCopy("update command", "nucleation-mcp daemon update")}
                >
                  Copy Update Command
                </button>
              </div>
            </div>
          )}

          <div className="nuc-settings-actions">
            <span className="nuc-settings-sub">
              Native macOS menu bar / Windows tray icon:{" "}
              <span className="nuc-settings-code">nucleation-mcp tray --start --background</span>
            </span>
            <button
              type="button"
              className="nuc-btn"
              onClick={() =>
                onCopy("tray command", "nucleation-mcp tray --start --background")
              }
            >
              Copy Tray Command
            </button>
          </div>
        </section>
      </div>
    </main>
  );
}
