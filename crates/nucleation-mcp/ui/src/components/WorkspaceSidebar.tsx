import { useRef, useState } from "react";
import type { LineageResponse, WorkspaceSummary } from "../types";

interface WorkspaceSidebarProps {
  workspaces: WorkspaceSummary[];
  selectedId: string | null;
  lineage: LineageResponse | null;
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

export function WorkspaceSidebar({
  workspaces,
  selectedId,
  lineage,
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

        {workspaces.map((ws) => {
          const active = ws.id === selectedId;
          const pct = Math.max(3, Math.round((ws.blocks / maxBlocks) * 100));
          const snapBusy = busyKey === `snap:${ws.id}`;
          return (
            <div
              key={ws.id}
              role="button"
              tabIndex={0}
              className={`nuc-ws-card ${active ? "active" : ""}`}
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
                <span className={`nuc-tag ${ws.kind === "hdl" ? "accent" : ""}`}>
                  {ws.kind.toUpperCase()}
                </span>
              </div>

              <div className="nuc-ws-metrics">
                <span>{ws.blocks.toLocaleString()} blks</span>
                <span>{ws.chunks} ch</span>
                <span>r{ws.revision}</span>
                {ws.ownerAgent && (
                  <span style={{ color: "var(--accent-ink)" }}>@{ws.ownerAgent}</span>
                )}
              </div>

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
