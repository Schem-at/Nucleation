import { useCallback, useEffect, useRef, useState } from "react";
import {
  createSnapshot,
  createWorkspace,
  deleteWorkspace,
  exportWorkspace,
  getDaemonStatus,
  getHistory,
  getLineage,
  getNotes,
  getStats,
  importWorkspace,
  listWorkspaces,
  redoWorkspace,
  restoreSnapshot,
  setSimBus,
  simLoad,
  simPoke,
  simSettle,
  simStep,
  subscribeEvents,
  syncDependency,
  undoWorkspace,
} from "./api";
import { InspectorDock, type DockTab } from "./components/InspectorDock";
import { NucleationMark } from "./components/NucleationMark";
import { ProgressiveViewport } from "./components/ProgressiveViewport";
import { SettingsView } from "./components/SettingsView";
import { WindowsOverview } from "./components/WindowsOverview";
import { WorkspaceSidebar } from "./components/WorkspaceSidebar";
import { WorkspacePanels } from "./components/WorkspacePanels";
import type {
  DaemonStatus,
  LineageResponse,
  ProjectNote,
  ServerStats,
  ToolCallRecord,
  WorkspaceSummary,
} from "./types";
import type { TerrainListener } from "./terrain";

type MobileSheet = "none" | "projects" | "playground" | "history" | "stats" | "notes";

function getInitialTheme(): "light" | "dark" {
  try {
    const saved = localStorage.getItem("nucleation-mcp-theme");
    if (saved === "light" || saved === "dark") return saved;
  } catch {
    // ignore storage errors
  }
  return window.matchMedia?.("(prefers-color-scheme: dark)").matches ? "dark" : "light";
}

export function App() {
  const [theme, setTheme] = useState<"light" | "dark">(getInitialTheme);
  const [dockCollapsed, setDockCollapsed] = useState(false);
  const [dockTab, setDockTab] = useState<DockTab>("history");
  const [mobileSheet, setMobileSheet] = useState<MobileSheet>("none");
  const [connected, setConnected] = useState(false);
  const [workspaces, setWorkspaces] = useState<WorkspaceSummary[]>([]);
  const [selectedId, setSelectedId] = useState<string | null>(() => new URLSearchParams(location.search).get("workspace"));
  const [viewMode, setViewMode] = useState<"workspace" | "overview" | "settings">(() => {
    const params = new URLSearchParams(location.search);
    const v = params.get("view");
    if (v === "overview") return "overview";
    if (v === "settings") return "settings";
    return "workspace";
  });
  const [daemon, setDaemon] = useState<DaemonStatus | null>(null);
  const [panelsOpen, setPanelsOpen] = useState(() => window.innerWidth > 1080);
  const [liveMode, setLiveMode] = useState(false);
  const [lineage, setLineage] = useState<LineageResponse | null>(null);
  const [history, setHistory] = useState<ToolCallRecord[]>([]);
  const [stats, setStats] = useState<ServerStats | null>(null);
  const [notes, setNotes] = useState<ProjectNote[]>([]);
  const terrainListener = useRef<TerrainListener | null>(null);
  const [watchesByWs, setWatchesByWs] = useState<
    Record<string, Record<string, { value: number; hex: string; width: number }>>
  >({});
  const [toast, setToast] = useState<{ kind: "ok" | "err"; text: string } | null>(null);
  const [importResolution, setImportResolution] = useState<number>(48);
  const [importing, setImporting] = useState(false);
  const [followActive, setFollowActive] = useState(false);
  const [wsSort, setWsSort] = useState<"recent" | "name">("recent");
  const [nowMs, setNowMs] = useState(() => Date.now());
  const followActiveRef = useRef(false);
  const toastTimerRef = useRef<number | null>(null);
  const mobileImportRef = useRef<HTMLInputElement | null>(null);

  useEffect(() => {
    followActiveRef.current = followActive;
  }, [followActive]);

  useEffect(() => {
    const t = window.setInterval(() => setNowMs(Date.now()), 2000);
    return () => window.clearInterval(t);
  }, []);

  const showToast = useCallback((kind: "ok" | "err", text: string) => {
    setToast({ kind, text });
    if (toastTimerRef.current !== null) window.clearTimeout(toastTimerRef.current);
    toastTimerRef.current = window.setTimeout(() => setToast(null), 3200);
  }, []);

  useEffect(() => {
    return () => {
      if (toastTimerRef.current !== null) window.clearTimeout(toastTimerRef.current);
    };
  }, []);

  useEffect(() => {
    document.documentElement.setAttribute("data-theme", theme);
    try {
      localStorage.setItem("nucleation-mcp-theme", theme);
    } catch {
      // ignore
    }
  }, [theme]);

  const refreshMetadata = useCallback(async () => {
    try {
      const [wsList, hist, noteList, daemonInfo] = await Promise.all([
        listWorkspaces(),
        getHistory(150),
        getNotes(100),
        getDaemonStatus().catch(() => null),
      ]);
      setWorkspaces(wsList);
      setHistory(hist);
      setNotes(noteList);
      if (daemonInfo) setDaemon(daemonInfo);
      setSelectedId((prev) => {
        if (prev && wsList.some((w) => w.id === prev)) return prev;
        const sorted = [...wsList].sort((a, b) => b.updatedAtMs - a.updatedAtMs);
        return sorted[0]?.id ?? null;
      });
    } catch {
      // server may still be booting
    }
  }, []);

  useEffect(() => {
    let stopped = false;
    let timer: number;
    async function poll() {
      if (!document.hidden) {
        await refreshMetadata();
        // /stats also walks every workspace. Give the terrain request priority.
        if (stopped) return;
        timer = window.setTimeout(async () => {
          if (!document.hidden) await getStats().then(setStats).catch(() => {});
          if (!stopped) timer = window.setTimeout(poll, 10000);
        }, 5000);
      } else if (!stopped) {
        timer = window.setTimeout(poll, 5000);
      }
    }
    void poll();
    return () => { stopped = true; window.clearTimeout(timer); };
  }, [refreshMetadata]);

  const selectedWs = workspaces.find((w) => w.id === selectedId) ?? null;

  useEffect(() => {
    if (!selectedId) {
      setLineage(null);
      return;
    }
    void getLineage(selectedId)
      .then(setLineage)
      .catch(() => setLineage(null));
  }, [selectedId, selectedWs?.revision, workspaces.length]);

  useEffect(() => {
    let opened = false;
    return subscribeEvents(
      (ev) => {
        // Deliver every patch, even if React batches multiple SSE events into one render.
        terrainListener.current?.(ev);
        if (ev.event === "tool_call_completed") {
          setHistory((prev) => [ev.record, ...prev].slice(0, 200));
          if (ev.record.workspace) {
            const wsTarget = ev.record.workspace;
            const ts = ev.record.timestamp_ms || Date.now();
            setWorkspaces((prev) =>
              prev.map((w) => (w.id === wsTarget ? { ...w, updatedAtMs: Math.max(w.updatedAtMs, ts) } : w)),
            );
            if (followActiveRef.current && ev.record.tool !== "inspect") {
              setSelectedId(wsTarget);
            }
          }
        } else if (ev.event === "note_posted") {
          setNotes((prev) => [ev.note, ...prev].slice(0, 150));
        } else if (ev.event === "sim_stepped") {
          setWatchesByWs((prev) => ({ ...prev, [ev.id]: ev.watches }));
          setWorkspaces((prev) =>
            prev.map((w) =>
              w.id === ev.id
                ? { ...w, updatedAtMs: Date.now(), sim: { ...w.sim, loaded: true, tick: ev.tick } }
                : w,
            ),
          );
          if (followActiveRef.current) setSelectedId(ev.id);
        } else if (ev.event === "mutated") {
          if (/^(ui\.|exec|batch|undo|redo)/.test(ev.op)) void refreshMetadata();
          setWorkspaces((prev) =>
            prev.map((w) =>
              w.id === ev.id
                ? {
                    ...w,
                    updatedAtMs: Date.now(),
                    revision: ev.rev,
                    blocks: ev.blocks,
                    sim: { ...w.sim, dirty: true },
                  }
                : w,
            ),
          );
          if (followActiveRef.current) setSelectedId(ev.id);
        } else if (
          ev.event === "workspace_created" ||
          ev.event === "workspace_closed" ||
          ev.event === "snapshot_restored"
        ) {
          if (followActiveRef.current && ev.event === "workspace_created") {
            setSelectedId(ev.id);
          }
          void refreshMetadata();
        }
      },
      (connected) => {
        setConnected(connected);
        if (connected && opened) terrainListener.current?.(null);
        if (connected) opened = true;
      },
    );
  }, [refreshMetadata]);

  useEffect(() => {
    if (liveMode && !selectedWs?.sim.loaded) {
      setLiveMode(false);
    }
  }, [liveMode, selectedWs?.sim.loaded]);

  const handleSelectWorkspace = (id: string) => {
    setSelectedId(id);
    setMobileSheet("none");
  };

  const handleRestoreSnapshot = async (wsId: string, label: string) => {
    try {
      await restoreSnapshot(wsId, label);
      await refreshMetadata();
      showToast("ok", `Restored ${wsId}@${label}`);
    } catch (err) {
      showToast("err", err instanceof Error ? err.message : String(err));
    }
  };

  const handleCreateSnapshot = async (wsId: string, label: string) => {
    try {
      await createSnapshot(wsId, label);
      await refreshMetadata();
      showToast("ok", `Saved checkpoint @${label}`);
    } catch (err) {
      showToast("err", err instanceof Error ? err.message : String(err));
    }
  };

  const handleSyncDependency = async (wsId: string, instanceName: string) => {
    try {
      await syncDependency(wsId, instanceName);
      await refreshMetadata();
      showToast("ok", `Synced ${instanceName} in ${wsId}`);
    } catch (err) {
      showToast("err", err instanceof Error ? err.message : String(err));
    }
  };

  const handleUndo = async () => {
    if (!selectedId) return;
    try {
      await undoWorkspace(selectedId);
      await refreshMetadata();
      showToast("ok", `Undo on ${selectedId}`);
    } catch (err) {
      showToast("err", err instanceof Error ? err.message : String(err));
    }
  };

  const handleRedo = async () => {
    if (!selectedId) return;
    try {
      await redoWorkspace(selectedId);
      await refreshMetadata();
      showToast("ok", `Redo on ${selectedId}`);
    } catch (err) {
      showToast("err", err instanceof Error ? err.message : String(err));
    }
  };

  const handleSimLoad = async () => {
    if (!selectedId) return;
    try {
      await simLoad(selectedId, 40);
      await refreshMetadata();
      showToast("ok", `Loaded ${selectedId} into mc-tick`);
    } catch (err) {
      showToast("err", err instanceof Error ? err.message : String(err));
    }
  };

  const handleSimStep = async (ticks: number) => {
    if (!selectedId) return;
    try {
      await simStep(selectedId, ticks);
      await refreshMetadata();
    } catch (err) {
      showToast("err", err instanceof Error ? err.message : String(err));
    }
  };

  const handleSimSettle = async () => {
    if (!selectedId) return;
    try {
      const res = await simSettle(selectedId, 500);
      await refreshMetadata();
      const runTicks = typeof res.ticks_run === "number" ? res.ticks_run : 0;
      showToast("ok", `Settled in ${runTicks}t`);
    } catch (err) {
      showToast("err", err instanceof Error ? err.message : String(err));
    }
  };

  const handleSimPoke = async (pos: [number, number, number]) => {
    if (!selectedId) return;
    try {
      await simPoke(selectedId, pos);
      await simStep(selectedId, 2);
      await refreshMetadata();
      showToast("ok", `Poked [${pos.join(", ")}]`);
    } catch (err) {
      showToast("err", err instanceof Error ? err.message : String(err));
    }
  };

  const handleSetSimBus = async (
    busName: string,
    pins: [number, number, number][],
    value: number,
  ) => {
    if (!selectedId) return;
    try {
      await setSimBus(selectedId, pins, value, 40);
      await refreshMetadata();
      showToast("ok", `Set ${busName} = ${value} (0x${value.toString(16)})`);
    } catch (err) {
      showToast("err", err instanceof Error ? err.message : String(err));
    }
  };

  const handleImportFile = async (file: File) => {
    if (importing) return;
    setImporting(true);
    try {
      const res = await importWorkspace(file, importResolution);
      await refreshMetadata();
      setSelectedId(res.id);
      setMobileSheet("none");
      showToast("ok", `Imported ${res.id} (${res.blocks.toLocaleString()} blks)`);
    } catch (err) {
      showToast("err", err instanceof Error ? err.message : String(err));
    } finally {
      setImporting(false);
    }
  };

  const handleExportWorkspace = async (wsId: string, format: "schem" | "litematic") => {
    try {
      await exportWorkspace(wsId, format);
      showToast("ok", `Exported ${wsId}.${format}`);
    } catch (err) {
      showToast("err", err instanceof Error ? err.message : String(err));
    }
  };

  const handleWorkspaceMutated = async (id: string) => {
    setSelectedId(id);
    await refreshMetadata();
  };

  const handleOpenWindow = (id: string) => {
    setSelectedId(id);
    setViewMode("workspace");
    try {
      const url = new URL(window.location.href);
      url.searchParams.delete("view");
      url.searchParams.set("workspace", id);
      window.history.replaceState(null, "", url.toString());
    } catch {
      // ignore
    }
  };

  const handleSwitchView = (next: "workspace" | "overview" | "settings") => {
    setViewMode(next);
    try {
      const url = new URL(window.location.href);
      if (next === "overview" || next === "settings") {
        url.searchParams.set("view", next);
      } else {
        url.searchParams.delete("view");
        if (selectedId) url.searchParams.set("workspace", selectedId);
      }
      window.history.replaceState(null, "", url.toString());
    } catch {
      // ignore
    }
  };

  const handleCreateWindow = async (id: string, kind: "hdl" | "schematic") => {
    try {
      const created = await createWorkspace(id, kind);
      await refreshMetadata();
      showToast("ok", `Created ${created.id} (${kind})`);
      handleOpenWindow(created.id);
    } catch (err) {
      showToast("err", err instanceof Error ? err.message : String(err));
    }
  };

  const handleDeleteWindow = async (id: string) => {
    try {
      await deleteWorkspace(id);
      await refreshMetadata();
      showToast("ok", `Closed window ${id}`);
    } catch (err) {
      showToast("err", err instanceof Error ? err.message : String(err));
    }
  };

  const handleCopyPath = (label: string, text: string) => {
    void navigator.clipboard?.writeText(text).then(
      () => showToast("ok", `Copied ${label}`),
      () => showToast("ok", `${label}: ${text}`),
    );
  };

  const latestActivity = history.find((r) => Boolean(r.workspace)) ?? history[0] ?? null;
  const activityByWs: Record<string, ToolCallRecord> = {};
  for (const r of history) {
    if (r.workspace && !activityByWs[r.workspace]) {
      activityByWs[r.workspace] = r;
    }
  }
  const latestActivityAgeSec = latestActivity
    ? Math.max(0, Math.floor((nowMs - latestActivity.timestamp_ms) / 1000))
    : null;
  const latestIsHot = latestActivityAgeSec !== null && latestActivityAgeSec <= 15;

  const sheetTitle: Record<Exclude<MobileSheet, "none">, string> = {
    projects: `WORKSPACES (${workspaces.length})`,
    playground: "PLAYGROUND",
    history: `HISTORY (${history.length})`,
    stats: "TELEMETRY & AGENTS",
    notes: `COMMS BOARD (${notes.length})`,
  };

  return (
    <div className={`nuc-shell ${dockCollapsed ? "dock-collapsed" : ""}`}>
      <header className="nuc-topbar">
        <div className="nuc-brand">
          <NucleationMark size={28} />
          <div className="nuc-wordmark">
            <span className="nuc-wordmark-title">Nucleation</span>
            <span className="nuc-wordmark-sub">MCP Studio</span>
          </div>
          <div className="nuc-seg" style={{ marginLeft: 8 }}>
            <button
              type="button"
              className={`nuc-seg-btn ${viewMode === "overview" ? "active" : ""}`}
              onClick={() => handleSwitchView("overview")}
              title="Windows Overview — all open workspaces, live previews, and daemon workfolder"
            >
              Windows ({workspaces.length})
            </button>
            <button
              type="button"
              className={`nuc-seg-btn ${viewMode === "workspace" ? "active" : ""}`}
              onClick={() => handleSwitchView("workspace")}
              title="3D Workspace Viewport"
            >
              Viewport
            </button>
            <button
              type="button"
              className={`nuc-seg-btn ${viewMode === "settings" ? "active" : ""}`}
              onClick={() => handleSwitchView("settings")}
              title="Daemon Settings, Workfolder & Updates"
            >
              Settings
            </button>
          </div>
          {selectedWs && (
            <button
              className="nuc-mobile-ws-pill"
              onClick={() => setMobileSheet((s) => (s === "projects" ? "none" : "projects"))}
              title="Switch workspace"
            >
              {latestIsHot && latestActivity?.workspace === selectedWs.id && (
                <span className="nuc-dot live" />
              )}
              <span style={{ overflow: "hidden", textOverflow: "ellipsis" }}>{selectedWs.id}</span>
              <span>▾</span>
            </button>
          )}
        </div>

        <div className="nuc-topbar-right">
          {!!selectedWs?.panelVersions?.length && (
            <button className={`nuc-btn ${panelsOpen ? "active" : ""}`} aria-expanded={panelsOpen}
              onClick={() => setPanelsOpen(!panelsOpen)}>Controls</button>
          )}
          {toast && (
            <span className={`nuc-tag ${toast.kind === "ok" ? "positive" : "negative"}`}>
              {toast.text}
            </span>
          )}

          <button
            type="button"
            className={`nuc-btn ${followActive ? "active" : ""}`}
            onClick={() => setFollowActive((v) => !v)}
            title="Automatically switch viewport to whichever workspace an agent is actively editing"
          >
            <span className={`nuc-dot ${followActive ? "live" : ""}`} />
            <span className="nuc-desktop-only">{followActive ? "Following" : "Follow"}</span>
            <span className="nuc-mobile-only">{followActive ? "Auto" : "Follow"}</span>
          </button>

          {stats && (
            <div className="nuc-stat-strip">
              <span>
                <strong>{stats.workspacesCount}</strong> ws
              </span>
              <span>
                <strong>{stats.totalBlocksInMemory.toLocaleString()}</strong> blks
              </span>
              <span>
                <strong>{stats.agents.length}</strong> agents
              </span>
              <span>
                <strong>{stats.toolCalls.total}</strong> calls
              </span>
            </div>
          )}

          <span className={`nuc-tag ${connected ? "positive" : "negative"}`}>
            <span className={`nuc-dot ${connected ? "live" : "offline"}`} />
            <span className="nuc-desktop-only">{connected ? "SSE LIVE" : "OFFLINE"}</span>
          </span>

          <button
            className="nuc-btn"
            onClick={() => setTheme((t) => (t === "light" ? "dark" : "light"))}
            title={`Switch to ${theme === "light" ? "dark" : "light"} theme`}
          >
            {theme === "light" ? "Dark" : "Light"}
          </button>
        </div>
      </header>

      {/* Mobile Live Activity Ticker — shows what agents are working on right now */}
      {latestActivity && (
        <div className={`nuc-mobile-activity-bar ${latestIsHot ? "hot" : ""}`}>
          <button
            type="button"
            className="nuc-mobile-activity-main"
            onClick={() => {
              if (latestActivity.workspace) handleSelectWorkspace(latestActivity.workspace);
            }}
            title={
              latestActivity.workspace
                ? `Jump to ${latestActivity.workspace}`
                : "Latest MCP activity"
            }
          >
            <span className={`nuc-dot ${latestIsHot ? "live" : "accent"}`} />
            <span className="nuc-mobile-activity-ws">
              {latestActivity.workspace ?? "server"}
            </span>
            <span className="nuc-mobile-activity-op">
              {latestActivity.op ?? latestActivity.tool}
            </span>
            <span className="nuc-mobile-activity-age">
              {latestActivityAgeSec !== null && latestActivityAgeSec < 60
                ? `${latestActivityAgeSec}s`
                : latestActivityAgeSec !== null
                  ? `${Math.floor(latestActivityAgeSec / 60)}m`
                  : ""}
            </span>
          </button>
          <span className="nuc-mobile-activity-agent">@{latestActivity.agent_id}</span>
        </div>
      )}

      {viewMode === "overview" ? (
        <WindowsOverview
          daemon={daemon}
          workspaces={workspaces}
          selectedId={selectedId}
          activityByWs={activityByWs}
          nowMs={nowMs}
          importing={importing}
          onOpenWindow={handleOpenWindow}
          onCreateWindow={handleCreateWindow}
          onDeleteWindow={handleDeleteWindow}
          onExportWorkspace={handleExportWorkspace}
          onImportFile={handleImportFile}
          onRefresh={() => void refreshMetadata()}
          onCopyPath={handleCopyPath}
        />
      ) : viewMode === "settings" ? (
        <SettingsView
          daemon={daemon}
          onCopy={handleCopyPath}
          onToast={showToast}
          onRefresh={() => void refreshMetadata()}
        />
      ) : (
        <>
          <WorkspaceSidebar
            workspaces={workspaces}
            selectedId={selectedId}
            lineage={lineage}
            activityByWs={activityByWs}
            nowMs={nowMs}
            sortMode={wsSort}
            onSortModeChange={setWsSort}
            importResolution={importResolution}
            importing={importing}
            onImportResolutionChange={setImportResolution}
            onImportFile={handleImportFile}
            onExportWorkspace={handleExportWorkspace}
            onSelect={handleSelectWorkspace}
            onRestoreSnapshot={handleRestoreSnapshot}
            onCreateSnapshot={handleCreateSnapshot}
            onSyncDependency={handleSyncDependency}
          />

          <ProgressiveViewport
            workspace={selectedWs}
            liveMode={liveMode}
            theme={theme}
            importResolution={importResolution}
            importing={importing}
            onToggleLiveMode={setLiveMode}
            onUndo={handleUndo}
            onRedo={handleRedo}
            onSimLoad={handleSimLoad}
            onSimStep={handleSimStep}
            onSimSettle={handleSimSettle}
            onSimPoke={handleSimPoke}
            onSetSimBus={handleSetSimBus}
            onImportFile={handleImportFile}
            onExportWorkspace={handleExportWorkspace}
            terrainListener={terrainListener}
            watches={selectedId ? (watchesByWs[selectedId] ?? {}) : {}}
          />

          {!!selectedWs?.panelVersions?.length && (
            <WorkspacePanels
              key={selectedWs.id}
              workspace={selectedWs.id}
              versions={selectedWs.panelVersions.join(",")}
              open={panelsOpen}
              onClose={() => setPanelsOpen(false)}
              onComplete={async (mode) => {
                await refreshMetadata();
                setLiveMode(mode === "simulation");
              }}
            />
          )}
          <InspectorDock
            activeTab={dockTab}
            onTabChange={setDockTab}
            collapsed={dockCollapsed}
            onToggleCollapsed={() => setDockCollapsed((c) => !c)}
            history={history}
            stats={stats}
            notes={notes}
            workspaces={workspaces}
            selectedWorkspaceId={selectedId}
            onSelectWorkspace={handleSelectWorkspace}
            onWorkspaceMutated={handleWorkspaceMutated}
          />
        </>
      )}

      {/* Mobile Slide-Up Sheet */}
      {mobileSheet !== "none" && (
        <div
          className="nuc-mobile-sheet-backdrop"
          onClick={(e) => {
            if (e.target === e.currentTarget) setMobileSheet("none");
          }}
        >
          <div className="nuc-mobile-sheet">
            <div className="nuc-mobile-sheet-head">
              <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
                <span className="nuc-label">{sheetTitle[mobileSheet]}</span>
                {mobileSheet === "projects" && (
                  <>
                    <div className="nuc-seg">
                      <button
                        type="button"
                        className={`nuc-seg-btn ${wsSort === "recent" ? "active" : ""}`}
                        style={{ height: 22, padding: "0 7px", fontSize: 10 }}
                        onClick={() => setWsSort("recent")}
                      >
                        Recent
                      </button>
                      <button
                        type="button"
                        className={`nuc-seg-btn ${wsSort === "name" ? "active" : ""}`}
                        style={{ height: 22, padding: "0 7px", fontSize: 10 }}
                        onClick={() => setWsSort("name")}
                      >
                        A-Z
                      </button>
                    </div>
                    <button
                      type="button"
                      className="nuc-btn"
                      style={{ height: 24, padding: "0 8px", fontSize: 10.5 }}
                      disabled={importing}
                      onClick={() => mobileImportRef.current?.click()}
                    >
                      {importing ? "…" : "Import"}
                    </button>
                    <input
                      ref={mobileImportRef}
                      type="file"
                      accept=".schem,.litematic,.schematic,.glb,.obj"
                      style={{ display: "none" }}
                      onChange={(e) => {
                        const f = e.target.files?.[0];
                        e.target.value = "";
                        if (f) void handleImportFile(f);
                      }}
                    />
                  </>
                )}
                {(mobileSheet === "history" || mobileSheet === "stats") && (
                  <div className="nuc-seg">
                    <button
                      type="button"
                      className={`nuc-seg-btn ${mobileSheet === "history" ? "active" : ""}`}
                      style={{ height: 22, padding: "0 7px", fontSize: 10 }}
                      onClick={() => setMobileSheet("history")}
                    >
                      History
                    </button>
                    <button
                      type="button"
                      className={`nuc-seg-btn ${mobileSheet === "stats" ? "active" : ""}`}
                      style={{ height: 22, padding: "0 7px", fontSize: 10 }}
                      onClick={() => setMobileSheet("stats")}
                    >
                      Stats
                    </button>
                  </div>
                )}
              </div>
              <button
                className="nuc-btn"
                style={{ height: 28, padding: "0 10px" }}
                onClick={() => setMobileSheet("none")}
              >
                Done
              </button>
            </div>
            <div className="nuc-mobile-sheet-body">
              {mobileSheet === "projects" ? (
                <WorkspaceSidebar
                  workspaces={workspaces}
                  selectedId={selectedId}
                  lineage={lineage}
                  activityByWs={activityByWs}
                  nowMs={nowMs}
                  sortMode={wsSort}
                  onSortModeChange={setWsSort}
                  importResolution={importResolution}
                  importing={importing}
                  onImportResolutionChange={setImportResolution}
                  onImportFile={handleImportFile}
                  onExportWorkspace={handleExportWorkspace}
                  onSelect={handleSelectWorkspace}
                  onRestoreSnapshot={handleRestoreSnapshot}
                  onCreateSnapshot={handleCreateSnapshot}
                  onSyncDependency={handleSyncDependency}
                />
              ) : (
                <InspectorDock
                  activeTab={mobileSheet}
                  collapsed={false}
                  onToggleCollapsed={() => setMobileSheet("none")}
                  history={history}
                  stats={stats}
                  notes={notes}
                  workspaces={workspaces}
                  selectedWorkspaceId={selectedId}
                  onSelectWorkspace={handleSelectWorkspace}
                  onWorkspaceMutated={handleWorkspaceMutated}
                />
              )}
            </div>
          </div>
        </div>
      )}

      {/* Mobile Bottom Navigation */}
      <nav className="nuc-mobile-nav" aria-label="Mobile navigation">
        <button
          className={`nuc-mobile-nav-btn ${mobileSheet === "none" ? "active" : ""}`}
          onClick={() => setMobileSheet("none")}
        >
          <span>Stage</span>
          <span className="nuc-mobile-nav-count">3D</span>
        </button>
        <button
          className={`nuc-mobile-nav-btn ${mobileSheet === "projects" ? "active" : ""}`}
          onClick={() => setMobileSheet((s) => (s === "projects" ? "none" : "projects"))}
        >
          <span>Projects</span>
          <span className="nuc-mobile-nav-count">{workspaces.length}</span>
        </button>
        <button
          className={`nuc-mobile-nav-btn ${mobileSheet === "playground" ? "active" : ""}`}
          onClick={() => setMobileSheet((s) => (s === "playground" ? "none" : "playground"))}
        >
          <span>Play</span>
          <span className="nuc-mobile-nav-count">SDF/JS</span>
        </button>
        <button
          className={`nuc-mobile-nav-btn ${mobileSheet === "history" || mobileSheet === "stats" ? "active" : ""}`}
          onClick={() =>
            setMobileSheet((s) => (s === "history" || s === "stats" ? "none" : "history"))
          }
        >
          <span>Logs</span>
          <span className="nuc-mobile-nav-count">{history.length}</span>
        </button>
        <button
          className={`nuc-mobile-nav-btn ${mobileSheet === "notes" ? "active" : ""}`}
          onClick={() => setMobileSheet((s) => (s === "notes" ? "none" : "notes"))}
        >
          <span>Comms</span>
          <span className="nuc-mobile-nav-count">{notes.length}</span>
        </button>
      </nav>
    </div>
  );
}
