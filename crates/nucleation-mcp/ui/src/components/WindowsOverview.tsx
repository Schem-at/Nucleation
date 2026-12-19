import { useMemo, useRef, useState } from "react";
import type { DaemonStatus, ToolCallRecord, WorkspaceSummary } from "../types";
import "./WindowsOverview.css";

interface Props {
  daemon: DaemonStatus | null;
  workspaces: WorkspaceSummary[];
  selectedId: string | null;
  activityByWs: Record<string, ToolCallRecord>;
  nowMs: number;
  importing: boolean;
  onOpenWindow: (id: string) => void;
  onCreateWindow: (id: string, kind: "hdl" | "schematic") => Promise<void>;
  onDeleteWindow: (id: string) => Promise<void>;
  onExportWorkspace: (id: string, format: "schem" | "litematic") => void;
  onImportFile: (file: File) => void;
  onRefresh: () => void;
  onCopyPath: (label: string, path: string) => void;
}

type KindFilter = "all" | "hdl" | "schematic" | "sim";
type SortBy = "recent" | "blocks" | "name";

function fmtAge(ms: number, nowMs: number): string {
  const sec = Math.max(0, Math.floor((nowMs - ms) / 1000));
  if (sec < 5) return "just now";
  if (sec < 60) return `${sec}s ago`;
  const min = Math.floor(sec / 60);
  if (min < 60) return `${min}m ago`;
  const hr = Math.floor(min / 60);
  if (hr < 24) return `${hr}h ago`;
  return `${Math.floor(hr / 24)}d ago`;
}

function fmtUptime(ms: number): string {
  const sec = Math.floor(ms / 1000);
  if (sec < 60) return `${sec}s`;
  const min = Math.floor(sec / 60);
  if (min < 60) return `${min}m ${sec % 60}s`;
  return `${Math.floor(min / 60)}h ${min % 60}m`;
}

function PreviewThumb({ ws }: { ws: WorkspaceSummary }) {
  const [failed, setFailed] = useState(false);
  if (ws.blocks === 0 || failed) {
    const dims = ws.bounds
      ? `${ws.bounds.size[0]}×${ws.bounds.size[1]}×${ws.bounds.size[2]}`
      : "Empty canvas";
    return (
      <div className="nuc-window-preview-fallback">
        <span style={{ fontSize: 18, opacity: 0.55 }}>{ws.kind === "hdl" ? "⬡" : "▣"}</span>
        <span>{dims}</span>
        <span>{ws.blocks === 0 ? "No blocks placed yet" : `${ws.blocks.toLocaleString()} blocks`}</span>
      </div>
    );
  }
  const src = `/api/workspaces/${encodeURIComponent(ws.id)}/screenshot?width=440&height=260&live=${ws.sim.loaded ? 1 : 0}&rev=${ws.revision}`;
  return (
    <img
      src={src}
      alt={`${ws.id} preview`}
      loading="lazy"
      onError={() => setFailed(true)}
    />
  );
}

export function WindowsOverview({
  daemon,
  workspaces,
  selectedId,
  activityByWs,
  nowMs,
  importing,
  onOpenWindow,
  onCreateWindow,
  onDeleteWindow,
  onExportWorkspace,
  onImportFile,
  onRefresh,
  onCopyPath,
}: Props) {
  const [filter, setFilter] = useState<KindFilter>("all");
  const [sortBy, setSortBy] = useState<SortBy>("recent");
  const [query, setQuery] = useState("");
  const [newName, setNewName] = useState("");
  const [newKind, setNewKind] = useState<"hdl" | "schematic">("hdl");
  const [creating, setCreating] = useState(false);
  const [confirmDelete, setConfirmDelete] = useState<string | null>(null);
  const fileRef = useRef<HTMLInputElement | null>(null);

  const filtered = useMemo(() => {
    const q = query.trim().toLowerCase();
    return workspaces
      .filter((ws) => {
        if (filter === "hdl" && ws.kind !== "hdl") return false;
        if (filter === "schematic" && ws.kind !== "schematic") return false;
        if (filter === "sim" && !ws.sim.loaded) return false;
        if (!q) return true;
        return (
          ws.id.toLowerCase().includes(q) ||
          (ws.description ?? "").toLowerCase().includes(q) ||
          (ws.ownerAgent ?? "").toLowerCase().includes(q)
        );
      })
      .sort((a, b) => {
        if (sortBy === "blocks") return b.blocks - a.blocks;
        if (sortBy === "name") return a.id.localeCompare(b.id);
        return b.updatedAtMs - a.updatedAtMs;
      });
  }, [workspaces, filter, sortBy, query]);

  const handleCreate = async () => {
    if (creating) return;
    setCreating(true);
    try {
      const id = newName.trim() || `${newKind}_${workspaces.length + 1}`;
      await onCreateWindow(id, newKind);
      setNewName("");
    } finally {
      setCreating(false);
    }
  };

  return (
    <main className="nuc-overview-shell">
      {/* Daemon & Fixed Workfolder Banner */}
      <section className="nuc-daemon-banner">
        <div className="nuc-daemon-meta">
          <span className="nuc-tag positive">
            <span className="nuc-dot live" />
            DAEMON {daemon ? `PID ${daemon.pid}` : "LIVE"}
          </span>
          {daemon && (
            <>
              <span>uptime <strong>{fmtUptime(daemon.uptimeMs)}</strong></span>
              <span><strong>{workspaces.length}</strong> windows</span>
              {daemon.activeTasks > 0 && (
                <span><strong>{daemon.activeTasks}</strong> tasks</span>
              )}
              {daemon.workDir && (
                <button
                  type="button"
                  className="nuc-daemon-path-btn"
                  title={`Click to copy workfolder path: ${daemon.workDir}`}
                  onClick={() => onCopyPath("Workfolder", daemon.workDir!)}
                >
                  <span>WORKFOLDER</span>
                  <span>{daemon.workDir}</span>
                </button>
              )}
              {daemon.mcpUrl && (
                <button
                  type="button"
                  className="nuc-daemon-path-btn"
                  title={`Click to copy MCP endpoint: ${daemon.mcpUrl}`}
                  onClick={() => onCopyPath("MCP URL", daemon.mcpUrl!)}
                >
                  <span>MCP</span>
                  <span>{daemon.mcpUrl}</span>
                </button>
              )}
            </>
          )}
        </div>

        <div className="nuc-overview-create">
          <input
            type="text"
            className="nuc-overview-search"
            style={{ minWidth: 150 }}
            placeholder="New window name…"
            value={newName}
            onChange={(e) => setNewName(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === "Enter") void handleCreate();
            }}
          />
          <div className="nuc-seg">
            <button
              type="button"
              className={`nuc-seg-btn ${newKind === "hdl" ? "active" : ""}`}
              onClick={() => setNewKind("hdl")}
            >
              HDL
            </button>
            <button
              type="button"
              className={`nuc-seg-btn ${newKind === "schematic" ? "active" : ""}`}
              onClick={() => setNewKind("schematic")}
            >
              Schematic
            </button>
          </div>
          <button
            type="button"
            className="nuc-btn primary"
            disabled={creating}
            onClick={() => void handleCreate()}
          >
            {creating ? "Creating…" : "+ New Window"}
          </button>
          <button
            type="button"
            className="nuc-btn"
            disabled={importing}
            onClick={() => fileRef.current?.click()}
          >
            {importing ? "Importing…" : "Import"}
          </button>
          <button type="button" className="nuc-btn" onClick={onRefresh} title="Refresh windows">
            Refresh
          </button>
          <input
            ref={fileRef}
            type="file"
            accept=".schem,.litematic,.schematic,.glb,.obj"
            style={{ display: "none" }}
            onChange={(e) => {
              const f = e.target.files?.[0];
              if (f) onImportFile(f);
              e.target.value = "";
            }}
          />
        </div>
      </section>

      {/* Filter & Sort Toolbar */}
      <section className="nuc-overview-toolbar">
        <div className="nuc-overview-filters">
          <div className="nuc-seg">
            {(
              [
                ["all", `All (${workspaces.length})`],
                ["hdl", `HDL (${workspaces.filter((w) => w.kind === "hdl").length})`],
                ["schematic", `Schematic (${workspaces.filter((w) => w.kind === "schematic").length})`],
                ["sim", `Live Sim (${workspaces.filter((w) => w.sim.loaded).length})`],
              ] as const
            ).map(([k, label]) => (
              <button
                key={k}
                type="button"
                className={`nuc-seg-btn ${filter === k ? "active" : ""}`}
                onClick={() => setFilter(k)}
              >
                {label}
              </button>
            ))}
          </div>
          <input
            type="search"
            className="nuc-overview-search"
            placeholder="Filter windows by name, agent, note…"
            value={query}
            onChange={(e) => setQuery(e.target.value)}
          />
        </div>

        <div className="nuc-seg">
          {(
            [
              ["recent", "Recent"],
              ["blocks", "Largest"],
              ["name", "A–Z"],
            ] as const
          ).map(([k, label]) => (
            <button
              key={k}
              type="button"
              className={`nuc-seg-btn ${sortBy === k ? "active" : ""}`}
              onClick={() => setSortBy(k)}
            >
              {label}
            </button>
          ))}
        </div>
      </section>

      {/* Windows Grid */}
      {filtered.length === 0 ? (
        <div className="nuc-overview-empty">
          <strong style={{ color: "var(--ink)", fontFamily: "var(--font-mono)" }}>
            {workspaces.length === 0 ? "No workspace windows open yet" : "No windows match your filter"}
          </strong>
          <span>
            Create an HDL or Schematic window above, import a `.schem`/`.litematic`/`.glb`, or
            connect an MCP agent to <code>{daemon?.mcpUrl ?? "/mcp"}</code>.
          </span>
        </div>
      ) : (
        <section className="nuc-overview-grid">
          {filtered.map((ws) => {
            const act = activityByWs[ws.id];
            const isHot = act ? nowMs - act.timestamp_ms <= 15_000 : false;
            const dims = ws.bounds
              ? `${ws.bounds.size[0]}×${ws.bounds.size[1]}×${ws.bounds.size[2]}`
              : "—";
            return (
              <article
                key={ws.id}
                className={`nuc-window-card ${ws.id === selectedId ? "selected" : ""} ${isHot ? "hot" : ""}`}
              >
                <div
                  className="nuc-window-preview"
                  onClick={() => onOpenWindow(ws.id)}
                  title={`Open ${ws.id} in 3D viewport`}
                >
                  <PreviewThumb ws={ws} />
                  <div className="nuc-window-preview-badges">
                    <span className="nuc-tag">
                      {ws.kind.toUpperCase()}
                    </span>
                    <div style={{ display: "flex", gap: 4 }}>
                      {ws.sim.loaded && (
                        <span className="nuc-tag" style={{ background: "var(--signal-soft)", color: "var(--signal-ink)", borderColor: "var(--signal)" }}>
                          SIM t={ws.sim.tick ?? 0}
                        </span>
                      )}
                      {!!ws.panelVersions?.length && (
                        <span className="nuc-tag positive">
                          {ws.panelVersions.length} panel{ws.panelVersions.length === 1 ? "" : "s"}
                        </span>
                      )}
                    </div>
                  </div>
                </div>

                <div className="nuc-window-body">
                  <div className="nuc-window-head">
                    <span className="nuc-window-title" onClick={() => onOpenWindow(ws.id)}>
                      {ws.id}
                    </span>
                    <span className="nuc-window-age">{fmtAge(ws.updatedAtMs, nowMs)}</span>
                  </div>

                  {ws.description && <p className="nuc-window-desc">{ws.description}</p>}

                  <div className="nuc-window-metrics">
                    <span><strong>{ws.blocks.toLocaleString()}</strong> blks</span>
                    <span><strong>{dims}</strong></span>
                    <span><strong>r{ws.revision}</strong></span>
                    {ws.checkpoints.length > 0 && (
                      <span><strong>{ws.checkpoints.length}</strong> snaps</span>
                    )}
                    {ws.dependencies.length > 0 && (
                      <span><strong>{ws.dependencies.length}</strong> deps</span>
                    )}
                  </div>

                  {act && (
                    <div className="nuc-window-activity">
                      <span className={`nuc-dot ${isHot ? "live" : ""}`} />
                      <span>@{act.agent_id}</span>
                      <span>·</span>
                      <span>{act.op ?? act.tool}</span>
                      <span style={{ marginLeft: "auto" }}>{fmtAge(act.timestamp_ms, nowMs)}</span>
                    </div>
                  )}
                </div>

                <div className="nuc-window-actions">
                  <div className="nuc-window-actions-group">
                    <button
                      type="button"
                      className="nuc-btn primary"
                      onClick={() => onOpenWindow(ws.id)}
                    >
                      Open
                    </button>
                    <button
                      type="button"
                      className="nuc-btn"
                      onClick={() =>
                        window.open(`/?workspace=${encodeURIComponent(ws.id)}`, "_blank", "noopener")
                      }
                      title="Open this workspace in a separate browser window/tab"
                    >
                      Pop out ↗
                    </button>
                  </div>
                  <div className="nuc-window-actions-group">
                    <button
                      type="button"
                      className="nuc-btn"
                      onClick={() => onExportWorkspace(ws.id, "schem")}
                      title="Export .schem"
                    >
                      Export
                    </button>
                    {confirmDelete === ws.id ? (
                      <button
                        type="button"
                        className="nuc-btn"
                        style={{ color: "var(--negative)", borderColor: "var(--negative)" }}
                        onClick={() => {
                          setConfirmDelete(null);
                          void onDeleteWindow(ws.id);
                        }}
                      >
                        Confirm
                      </button>
                    ) : (
                      <button
                        type="button"
                        className="nuc-btn"
                        onClick={() => setConfirmDelete(ws.id)}
                        title="Close & remove workspace"
                      >
                        ×
                      </button>
                    )}
                  </div>
                </div>
              </article>
            );
          })}
        </section>
      )}
    </main>
  );
}
