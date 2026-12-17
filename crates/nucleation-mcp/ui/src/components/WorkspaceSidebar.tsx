import { useRef, useState } from "react";
import type { LineageResponse, ToolCallRecord, WorkspaceSummary } from "../types";

interface WorkspaceSidebarProps {
  workspaces: WorkspaceSummary[];
  selectedId: string | null;
  lineage: LineageResponse | null;
  activityByWs: Record<string, ToolCallRecord>;
  nowMs: number;
  sortMode: "recent" | "name";
  onSortModeChange: (mode: "recent" | "name") => void;
  importResolution: number;
  importing: boolean;
  onImportResolutionChange: (res: number) => void;
  onImportFile: (file: File) => Promise<void>;
  onExportWorkspace: (workspaceId: string, format: "schem" | "litematic") => Promise<void>;
  onSelect: (id: string) => void;
  onRestoreSnapshot: (workspaceId: string, label: string) => Promise<void>;
  onCreateSnapshot: (workspaceId: string, label: string) => Promise<void>;
  onSyncDependency: (workspaceId: string, instanceName: string) => Promise<void>;
}

const MESH_RES_OPTIONS = [24, 32, 48, 64, 96] as const;

function fmtAge(tsMs: number, nowMs: number): string {
  const sec = Math.max(0, Math.floor((nowMs - tsMs) / 1000));
  if (sec < 5) return "just now";
  if (sec < 60) return `${sec}s ago`;
  const min = Math.floor(sec / 60);
  if (min < 60) return `${min}m ago`;
  const hr = Math.floor(min / 60);
  return `${hr}h ago`;
}

export function WorkspaceSidebar({
  workspaces,
  selectedId,
  lineage,
  activityByWs,
  nowMs,
  sortMode,
  onSortModeChange,
  importResolution,
  importing,
  onImportResolutionChange,
  onImportFile,
  onExportWorkspace,
  onSelect,
  onRestoreSnapshot,
  onCreateSnapshot,
  onSyncDependency,
}: WorkspaceSidebarProps) {
  const [busyKey, setBusyKey] = useState<string | null>(null);
  const fileInputRef = useRef<HTMLInputElement | null>(null);
  const maxBlocks = Math.max(1, ...workspaces.map((w) => w.blocks));

  const sortedWorkspaces = [...workspaces].sort((a, b) => {
    if (sortMode === "name") return a.id.localeCompare(b.id);
    const ta = Math.max(a.updatedAtMs, activityByWs[a.id]?.timestamp_ms ?? 0);
    const tb = Math.max(b.updatedAtMs, activityByWs[b.id]?.timestamp_ms ?? 0);
    if (tb !== ta) return tb - ta;
    return a.id.localeCompare(b.id);
  });

  async function runBusy(key: string, fn: () => Promise<void>) {
    if (busyKey) return;
    setBusyKey(key);
    try {
      await fn();
    } finally {
      setBusyKey(null);
    }
  }

  return (
    <aside className="nuc-rail">
      <div className="nuc-rail-head">
        <div className="nuc-rail-head-title">
          <span className="nuc-label">WORKSPACES</span>
          <span className="nuc-tag">{workspaces.length}</span>
          <button
            type="button"
            className="nuc-tag nuc-tag-btn"
            onClick={() => onSortModeChange(sortMode === "recent" ? "name" : "recent")}
            title="Toggle sort order (Recent activity vs Alphabetical)"
          >
            {sortMode === "recent" ? "Recent" : "A-Z"}
          </button>
        </div>
        <div className="nuc-rail-import">
          <select
            className="nuc-input nuc-res-select"
            value={importResolution}
            onChange={(e) => onImportResolutionChange(Number(e.target.value) || 48)}
            title="Mesh voxelization resolution (.glb / .obj)"
            aria-label="Mesh voxelization resolution"
          >
            {MESH_RES_OPTIONS.map((r) => (
              <option key={r} value={r}>
                {r}³
              </option>
            ))}
          </select>
          <button
            type="button"
            className="nuc-btn"
            style={{ height: 24, padding: "0 8px", fontSize: 10.5 }}
            disabled={importing}
            onClick={() => fileInputRef.current?.click()}
            title="Import .schem, .litematic, .schematic, .glb, or .obj"
          >
            {importing ? "…" : "Import"}
          </button>
          <input
            ref={fileInputRef}
            type="file"
            accept=".schem,.litematic,.schematic,.glb,.obj"
            style={{ display: "none" }}
            onChange={(e) => {
              const f = e.target.files?.[0];
              e.target.value = "";
              if (f) void onImportFile(f);
            }}
          />
        </div>
      </div>

      <div className="nuc-rail-list">
        {workspaces.length === 0 && (
          <div style={{ padding: "18px 8px", color: "var(--faint)", fontSize: 11.5 }}>
            No workspaces loaded yet.
          </div>
        )}

        {sortedWorkspaces.map((ws) => {
          const active = ws.id === selectedId;
          const pct = Math.max(3, Math.round((ws.blocks / maxBlocks) * 100));
          const snapBusy = busyKey === `snap:${ws.id}`;
          const lastAct = activityByWs[ws.id];
          const lastTs = Math.max(ws.updatedAtMs, lastAct?.timestamp_ms ?? 0);
          const ageSec = Math.max(0, Math.floor((nowMs - lastTs) / 1000));
          const isHot = ageSec <= 15;
          return (
            <div
              key={ws.id}
              role="button"
              tabIndex={0}
              className={`nuc-ws-card ${active ? "active" : ""} ${isHot ? "hot" : ""}`}
              onClick={() => onSelect(ws.id)}
              onKeyDown={(e) => {
                if (e.key === "Enter" || e.key === " ") {
                  e.preventDefault();
                  onSelect(ws.id);
                }
              }}
            >
              <div className="nuc-ws-head">
                <span className="nuc-ws-id">{ws.id}</span>
                <div style={{ display: "flex", alignItems: "center", gap: 4, flexShrink: 0 }}>
                  {isHot ? (
                    <span className="nuc-tag positive">
                      <span className="nuc-dot live" />
                      LIVE
                    </span>
                  ) : (
                    <span className="nuc-ws-age">{fmtAge(lastTs, nowMs)}</span>
                  )}
                  <span className={`nuc-tag ${ws.kind === "hdl" ? "accent" : ""}`}>
                    {ws.kind.toUpperCase()}
                  </span>
                </div>
              </div>

              <div className="nuc-ws-metrics">
                <span>{ws.blocks.toLocaleString()} blks</span>
                <span>{ws.chunks} ch</span>
                <span>r{ws.revision}</span>
                {(lastAct?.agent_id ?? ws.ownerAgent) && (
                  <span style={{ color: "var(--accent-ink)" }}>
                    @{lastAct?.agent_id ?? ws.ownerAgent}
                  </span>
                )}
              </div>

              {lastAct && (
                <div className="nuc-ws-last-op">
                  <span>{lastAct.op ?? lastAct.tool}</span>
                  {lastAct.dirty_chunks > 0 && (
                    <span style={{ color: "var(--accent-ink)" }}>· {lastAct.dirty_chunks}ch</span>
                  )}
                </div>
              )}

              {ws.description && <div className="nuc-ws-desc">{ws.description}</div>}

              <div className="nuc-ws-bar">
                <div className="nuc-ws-bar-fill" style={{ width: `${pct}%` }} />
              </div>

              <div className="nuc-ws-tags">
                {ws.sim.loaded && (
                  <span className={`nuc-tag ${ws.sim.dirty ? "amber" : "signal"}`}>
                    <span className={`nuc-dot ${ws.sim.dirty ? "" : "signal"}`} />
                    t={ws.sim.tick ?? 0}
                    {ws.sim.dirty ? " stale" : ""}
                  </span>
                )}
                {ws.checkpoints.map((cp) => {
                  const cpKey = `restore:${ws.id}:${cp}`;
                  const restoring = busyKey === cpKey;
                  return (
                    <button
                      key={cp}
                      type="button"
                      className="nuc-tag nuc-tag-btn"
                      disabled={busyKey !== null}
                      title={`Restore checkpoint @${cp} on ${ws.id}`}
                      onClick={(e) => {
                        e.stopPropagation();
                        void runBusy(cpKey, () => onRestoreSnapshot(ws.id, cp));
                      }}
                    >
                      {restoring ? "…" : `@${cp}`}
                    </button>
                  );
                })}
                {active && (
                  <>
                    <button
                      type="button"
                      className="nuc-tag nuc-tag-btn accent"
                      disabled={busyKey !== null}
                      title={`Save checkpoint @r${ws.revision}`}
                      onClick={(e) => {
                        e.stopPropagation();
                        const base = `r${ws.revision}`;
                        const label = ws.checkpoints.includes(base)
                          ? `${base}_${Date.now() % 1000}`
                          : base;
                        void runBusy(`snap:${ws.id}`, () => onCreateSnapshot(ws.id, label));
                      }}
                    >
                      {snapBusy ? "…" : "+Snap"}
                    </button>
                    {ws.blocks > 0 && (
                      <>
                        <button
                          type="button"
                          className="nuc-tag nuc-tag-btn"
                          disabled={busyKey !== null}
                          title={`Download ${ws.id}.schem`}
                          onClick={(e) => {
                            e.stopPropagation();
                            void runBusy(`exp:${ws.id}:schem`, () =>
                              onExportWorkspace(ws.id, "schem"),
                            );
                          }}
                        >
                          {busyKey === `exp:${ws.id}:schem` ? "…" : ".schem"}
                        </button>
                        <button
                          type="button"
                          className="nuc-tag nuc-tag-btn"
                          disabled={busyKey !== null}
                          title={`Download ${ws.id}.litematic`}
                          onClick={(e) => {
                            e.stopPropagation();
                            void runBusy(`exp:${ws.id}:litematic`, () =>
                              onExportWorkspace(ws.id, "litematic"),
                            );
                          }}
                        >
                          {busyKey === `exp:${ws.id}:litematic` ? "…" : ".litematic"}
                        </button>
                      </>
                    )}
                  </>
                )}
                {ws.dependencies.length > 0 && (
                  <span className="nuc-tag positive">{ws.dependencies.length} linked</span>
                )}
              </div>
            </div>
          );
        })}
      </div>

      {lineage && (lineage.dependsOn.length > 0 || lineage.usedBy.length > 0) && (
        <div className="nuc-lineage">
          <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between" }}>
            <span className="nuc-label">LINEAGE GRAPH</span>
            <span style={{ fontSize: 10.5, color: "var(--faint)" }}>{lineage.workspace}</span>
          </div>

          {lineage.dependsOn.length > 0 && (
            <div className="nuc-lineage-section">
              <div style={{ fontSize: 10.5, color: "var(--faint)" }}>UPSTREAM MODULES</div>
              {lineage.dependsOn.map((dep, i) => {
                const syncKey = `sync:${lineage.workspace}:${dep.instanceName}`;
                const syncing = busyKey === syncKey;
                return (
                  <div
                    key={`${dep.sourceWorkspace}-${dep.instanceName}-${i}`}
                    className="nuc-lineage-row"
                  >
                    <button
                      type="button"
                      className="nuc-lineage-item"
                      onClick={() => onSelect(dep.sourceWorkspace)}
                      title={`Open ${dep.sourceWorkspace}`}
                    >
                      <span
                        style={{
                          overflow: "hidden",
                          textOverflow: "ellipsis",
                          whiteSpace: "nowrap",
                        }}
                      >
                        {dep.instanceName} ← <strong>{dep.sourceWorkspace}</strong>
                        {dep.sourceSnapshot ? `@${dep.sourceSnapshot}` : ""}
                      </span>
                      <span className={`nuc-tag ${dep.stale ? "signal" : "positive"}`}>
                        {dep.stale
                          ? `r${dep.embeddedRevision}→${dep.latestRevision ?? "?"}`
                          : `r${dep.embeddedRevision}`}
                      </span>
                    </button>
                    {dep.stale && (
                      <button
                        type="button"
                        className="nuc-btn signal-active nuc-lineage-sync-btn"
                        disabled={busyKey !== null}
                        title={`Pull latest ${dep.sourceWorkspace} into ${dep.instanceName}`}
                        onClick={() =>
                          void runBusy(syncKey, () =>
                            onSyncDependency(lineage.workspace, dep.instanceName),
                          )
                        }
                      >
                        {syncing ? "…" : "Sync"}
                      </button>
                    )}
                  </div>
                );
              })}
            </div>
          )}

          {lineage.usedBy.length > 0 && (
            <div className="nuc-lineage-section">
              <div style={{ fontSize: 10.5, color: "var(--faint)" }}>CONSUMED BY</div>
              {lineage.usedBy.map((u, i) => (
                <button
                  key={`${u.targetWorkspace}-${u.instanceName}-${i}`}
                  type="button"
                  className="nuc-lineage-item"
                  onClick={() => onSelect(u.targetWorkspace)}
                  title={`Open ${u.targetWorkspace}`}
                >
                  <span
                    style={{ overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }}
                  >
                    <strong>{u.targetWorkspace}</strong>.{u.instanceName}
                  </span>
                  <span className={`nuc-tag ${u.stale ? "amber" : "positive"}`}>
                    {u.stale ? "OUTDATED" : "SYNCED"}
                  </span>
                </button>
              ))}
            </div>
          )}
        </div>
      )}
    </aside>
  );
}
