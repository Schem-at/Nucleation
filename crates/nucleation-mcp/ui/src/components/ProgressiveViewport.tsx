import { useCallback, useEffect, useRef, useState } from "react";
import {
  SchematicViewer,
  WorldModel,
  type PickResult,
  type RendererBlockChange,
} from "@openschematic/renderer";
import {
  fetchResourcePack,
  getChunkBlocks,
  getChunksIndex,
  getWorkspaceDrc,
  inspectBlock,
} from "../api";
import type {
  BlockPatchEntry,
  BlockProbeResult,
  DrcResponse,
  WorkspaceEvent,
  WorkspaceSummary,
} from "../types";
import { HdlInspectorPanel } from "./HdlInspectorPanel";

interface ProgressiveViewportProps {
  workspace: WorkspaceSummary | null;
  liveMode: boolean;
  theme: "light" | "dark";
  importResolution: number;
  importing: boolean;
  onToggleLiveMode: (live: boolean) => void;
  onUndo: () => Promise<void>;
  onRedo: () => Promise<void>;
  onSimLoad: () => Promise<void>;
  onSimStep: (ticks: number) => Promise<void>;
  onSimSettle: () => Promise<void>;
  onSimPoke: (pos: [number, number, number]) => Promise<void>;
  onSetSimBus: (busName: string, pins: [number, number, number][], value: number) => Promise<void>;
  onImportFile: (file: File) => Promise<void>;
  onExportWorkspace: (workspaceId: string, format: "schem" | "litematic") => Promise<void>;
  latestEvent: WorkspaceEvent | null;
  watches: Record<string, { value: number; hex: string; width: number }>;
}

const CHUNK_BATCH_CONCURRENCY = 4;

// Linear-light clear colours matching OpenSchematic's sRGB stage conversion:
// Light: #f4f4f0 warm drafting paper | Dark: #101111 obsidian stage
const STAGE_BG_LIGHT: readonly [number, number, number, number] = [0.904, 0.904, 0.871, 1];
const STAGE_BG_DARK: readonly [number, number, number, number] = [0.005, 0.0055, 0.0055, 1];

function toRendererChanges(entries: BlockPatchEntry[]): RendererBlockChange[] {
  return entries.map((e) => ({
    x: e.x,
    y: e.y,
    z: e.z,
    name: e.name ?? "minecraft:air",
    properties: e.properties ?? {},
  }));
}

function splitStateName(state: string): { base: string; props: string | null } {
  const idx = state.indexOf("[");
  if (idx === -1) return { base: state.replace(/^minecraft:/, ""), props: null };
  return {
    base: state.slice(0, idx).replace(/^minecraft:/, ""),
    props: state.slice(idx + 1, state.endsWith("]") ? -1 : undefined),
  };
}

export function ProgressiveViewport({
  workspace,
  liveMode,
  theme,
  importResolution,
  importing,
  onToggleLiveMode,
  onUndo,
  onRedo,
  onSimLoad,
  onSimStep,
  onSimSettle,
  onSimPoke,
  onSetSimBus,
  onImportFile,
  onExportWorkspace,
  latestEvent,
  watches,
}: ProgressiveViewportProps) {
  const canvasRef = useRef<HTMLCanvasElement | null>(null);
  const viewerRef = useRef<SchematicViewer | null>(null);
  const chunkKeysRef = useRef<Map<string, Set<string>>>(new Map());
  const loadTokenRef = useRef(0);
  const pulseTimerRef = useRef<number | null>(null);
  const pointerDownRef = useRef<{ x: number; y: number; button: number } | null>(null);
  const dragDepthRef = useRef(0);
  const exportMenuRef = useRef<HTMLDivElement | null>(null);

  const [backend, setBackend] = useState<string>("init");
  const [packStatus, setPackStatus] = useState<"loading" | "ready" | "missing" | "error">("loading");
  const [packError, setPackError] = useState<string | null>(null);
  const [streamProgress, setStreamProgress] = useState<{ loaded: number; total: number } | null>(null);
  const [deltaStats, setDeltaStats] = useState({
    count: 0,
    lastBlocks: 0,
    lastChunks: 0,
    lastMs: 0,
  });
  const [deltaPulse, setDeltaPulse] = useState(false);
  const [gridVisible, setGridVisible] = useState(true);
  const [isometric, setIsometric] = useState(false);
  const [ySlice, setYSlice] = useState<number | null>(null);
  const [mobileToolsOpen, setMobileToolsOpen] = useState(false);
  const [exportMenuOpen, setExportMenuOpen] = useState(false);
  const [dragOver, setDragOver] = useState(false);
  const [actionBusy, setActionBusy] = useState<string | null>(null);
  const [probe, setProbe] = useState<BlockProbeResult | null>(null);
  const [probeLoading, setProbeLoading] = useState(false);
  const [hdlPanelOpen, setHdlPanelOpen] = useState(false);
  const [drc, setDrc] = useState<DrcResponse | null>(null);
  const [drcLoading, setDrcLoading] = useState(false);
  const [drcError, setDrcError] = useState<string | null>(null);

  const triggerPulse = () => {
    setDeltaPulse(true);
    if (pulseTimerRef.current !== null) window.clearTimeout(pulseTimerRef.current);
    pulseTimerRef.current = window.setTimeout(() => setDeltaPulse(false), 650);
  };

  async function runAction(tag: string, fn: () => Promise<void>) {
    if (actionBusy) return;
    setActionBusy(tag);
    try {
      await fn();
    } finally {
      setActionBusy(null);
    }
  }

  // Initialize shared @openschematic/renderer SchematicViewer once
  useEffect(() => {
    const canvas = canvasRef.current;
    if (!canvas) return;
    let disposed = false;

    const viewer = new SchematicViewer(canvas);
    viewerRef.current = viewer;
    viewer.setBackground(theme === "dark" ? STAGE_BG_DARK : STAGE_BG_LIGHT);
    viewer.setGridVisible(true);

    void (async () => {
      try {
        await viewer.whenReady();
        if (disposed) return;
        setBackend(String(viewer.activeBackend ?? "ready"));
        const packBuf = await fetchResourcePack();
        if (disposed) return;
        if (!packBuf) {
          setPackStatus("missing");
        } else {
          await viewer.loadResourcePack(packBuf, []);
          if (!disposed) setPackStatus("ready");
        }
      } catch (err) {
        if (!disposed) {
          setPackStatus("error");
          setPackError(err instanceof Error ? err.message : String(err));
        }
      }
    })();

    return () => {
      disposed = true;
      if (pulseTimerRef.current !== null) window.clearTimeout(pulseTimerRef.current);
      viewerRef.current = null;
      viewer.dispose();
    };
  }, []);

  // Keep WebGPU/WebGL2 stage clear colour seamlessly matched to active light/dark theme
  useEffect(() => {
    viewerRef.current?.setBackground(theme === "dark" ? STAGE_BG_DARK : STAGE_BG_LIGHT);
  }, [theme]);

  useEffect(() => {
    viewerRef.current?.setGridVisible(gridVisible);
  }, [gridVisible]);

  useEffect(() => {
    viewerRef.current?.setIsometricView(isometric);
  }, [isometric]);

  useEffect(() => {
    const viewer = viewerRef.current;
    if (!viewer) return;
    if (ySlice === null || !workspace?.bounds) {
      viewer.clearClipBounds();
      return;
    }
    const [minX, minY, minZ] = workspace.bounds.min;
    const [maxX, , maxZ] = workspace.bounds.max;
    viewer.setClipBounds([minX - 1, minY - 1, minZ - 1], [maxX + 2, ySlice + 1, maxZ + 2]);
  }, [ySlice, workspace?.bounds]);

  // Clear stale block probe, 3D cursor outline, and export menu when switching workspace
  useEffect(() => {
    setProbe(null);
    viewerRef.current?.showCursorForPick(null);
    setExportMenuOpen(false);
    setDrc(null);
    setDrcError(null);
  }, [workspace?.id]);

  // Close export popover when clicking outside
  useEffect(() => {
    if (!exportMenuOpen) return;
    const onPointerDown = (e: PointerEvent) => {
      if (exportMenuRef.current && !exportMenuRef.current.contains(e.target as Node)) {
        setExportMenuOpen(false);
      }
    };
    window.addEventListener("pointerdown", onPointerDown);
    return () => window.removeEventListener("pointerdown", onPointerDown);
  }, [exportMenuOpen]);

  // Fetch HDL DRC & pin map whenever active workspace or revision updates
  const refreshDrc = useCallback(async (wsId: string) => {
    setDrcLoading(true);
    setDrcError(null);
    try {
      const res = await getWorkspaceDrc(wsId);
      setDrc(res);
    } catch (err) {
      setDrc(null);
      setDrcError(err instanceof Error ? err.message : String(err));
    } finally {
      setDrcLoading(false);
    }
  }, []);

  useEffect(() => {
    if (!workspace?.id) {
      setDrc(null);
      setDrcError(null);
      setHdlPanelOpen(false);
      return;
    }
    let cancelled = false;
    setDrcLoading(true);
    setDrcError(null);
    void getWorkspaceDrc(workspace.id)
      .then((res) => {
        if (!cancelled) {
          setDrc(res);
          const hasPins =
            Object.keys(res.pins.inputs).length > 0 || Object.keys(res.pins.outputs).length > 0;
          if (workspace.kind !== "hdl" && !hasPins && res.issueCount === 0) {
            setHdlPanelOpen(false);
          }
        }
      })
      .catch((err) => {
        if (!cancelled) {
          setDrc(null);
          if (workspace.kind === "hdl") {
            setDrcError(err instanceof Error ? err.message : String(err));
          } else {
            setHdlPanelOpen(false);
          }
        }
      })
      .finally(() => {
        if (!cancelled) setDrcLoading(false);
      });
    return () => {
      cancelled = true;
    };
  }, [workspace?.id, workspace?.revision, workspace?.kind]);

  // Refresh open probe when live mode flips or simulation ticks
  useEffect(() => {
    if (!probe || !workspace) return;
    let cancelled = false;
    void inspectBlock(workspace.id, probe.pos, liveMode)
      .then((res) => {
        if (!cancelled) setProbe(res);
      })
      .catch(() => {});
    return () => {
      cancelled = true;
    };
  }, [liveMode, workspace?.sim.tick, workspace?.revision]);

  // Progressive initial chunk-by-chunk load
  useEffect(() => {
    const viewer = viewerRef.current;
    if (!viewer || packStatus !== "ready" || !workspace) return;

    const token = ++loadTokenRef.current;
    chunkKeysRef.current.clear();
    setYSlice(null);

    void (async () => {
      const idx = await getChunksIndex(workspace.id, liveMode);
      if (loadTokenRef.current !== token) return;
      if (idx.chunks.length === 0) {
        viewer.clearWorld();
        setStreamProgress(null);
        return;
      }

      setStreamProgress({ loaded: 0, total: idx.chunks.length });
      let loadedCount = 0;
      let initializedWorld = false;

      for (let i = 0; i < idx.chunks.length; i += CHUNK_BATCH_CONCURRENCY) {
        const batch = idx.chunks.slice(i, i + CHUNK_BATCH_CONCURRENCY);
        const fetched = await Promise.all(
          batch.map((c) => getChunkBlocks(workspace.id, c.chunk[0], c.chunk[1], c.chunk[2], liveMode)),
        );
        if (loadTokenRef.current !== token) return;

        if (!initializedWorld) {
          const model = new WorldModel();
          for (const ch of fetched) {
            const key = ch.chunk.join(",");
            const occupied = new Set<string>();
            for (const b of ch.blocks) {
              if (b.name) {
                model.setBlock(b.x, b.y, b.z, b.name, b.properties ?? {});
                occupied.add(`${b.x},${b.y},${b.z}`);
              }
            }
            chunkKeysRef.current.set(key, occupied);
          }
          viewer.loadWorldModel({ model, blockEntities: [], entities: [] }, true);
          initializedWorld = true;
        } else {
          const edits: RendererBlockChange[] = [];
          for (const ch of fetched) {
            const key = ch.chunk.join(",");
            const occupied = new Set<string>();
            for (const b of ch.blocks) {
              if (b.name) {
                edits.push({ x: b.x, y: b.y, z: b.z, name: b.name, properties: b.properties ?? {} });
                occupied.add(`${b.x},${b.y},${b.z}`);
              }
            }
            chunkKeysRef.current.set(key, occupied);
          }
          if (edits.length > 0) {
            await viewer.applySimulationDiff({ setBlocks: edits });
          }
        }

        loadedCount += batch.length;
        setStreamProgress({ loaded: loadedCount, total: idx.chunks.length });
      }
      if (loadTokenRef.current === token) {
        viewer.reframe();
        setStreamProgress(null);
      }
    })();
  }, [workspace?.id, liveMode, packStatus]);

  // Apply real-time incremental BlocksDelta patches directly into SchematicViewer
  useEffect(() => {
    const viewer = viewerRef.current;
    if (!viewer || packStatus !== "ready" || !workspace || !latestEvent) return;

    if (latestEvent.event === "snapshot_restored" && latestEvent.id === workspace.id) {
      const token = ++loadTokenRef.current;
      void (async () => {
        const idx = await getChunksIndex(workspace.id, liveMode);
        if (loadTokenRef.current !== token) return;
        const model = new WorldModel();
        chunkKeysRef.current.clear();
        for (let i = 0; i < idx.chunks.length; i += CHUNK_BATCH_CONCURRENCY) {
          const batch = idx.chunks.slice(i, i + CHUNK_BATCH_CONCURRENCY);
          const fetched = await Promise.all(
            batch.map((c) => getChunkBlocks(workspace.id, c.chunk[0], c.chunk[1], c.chunk[2], liveMode)),
          );
          if (loadTokenRef.current !== token) return;
          for (const ch of fetched) {
            const occupied = new Set<string>();
            for (const b of ch.blocks) {
              if (b.name) {
                model.setBlock(b.x, b.y, b.z, b.name, b.properties ?? {});
                occupied.add(`${b.x},${b.y},${b.z}`);
              }
            }
            chunkKeysRef.current.set(ch.chunk.join(","), occupied);
          }
        }
        viewer.loadWorldModel({ model, blockEntities: [], entities: [] }, false);
      })();
      return;
    }

    if (latestEvent.event !== "blocks_delta" || latestEvent.id !== workspace.id) return;
    if (liveMode && latestEvent.source === "edit" && workspace.sim.loaded) return;
    if (!liveMode && latestEvent.source === "sim") return;

    const started = performance.now();

    if (!latestEvent.truncated && latestEvent.set_blocks && latestEvent.set_blocks.length > 0) {
      const changes = toRendererChanges(latestEvent.set_blocks);
      for (const b of changes) {
        const ck = `${Math.floor(b.x / 16)},${Math.floor(b.y / 16)},${Math.floor(b.z / 16)}`;
        let set = chunkKeysRef.current.get(ck);
        if (!set) {
          set = new Set();
          chunkKeysRef.current.set(ck, set);
        }
        const pk = `${b.x},${b.y},${b.z}`;
        if (b.name === "minecraft:air") set.delete(pk);
        else set.add(pk);
      }
      void viewer.applySimulationDiff({ setBlocks: changes }).then(() => {
        setDeltaStats((prev) => ({
          count: prev.count + 1,
          lastBlocks: changes.length,
          lastChunks: latestEvent.dirty_chunks.length,
          lastMs: Math.max(1, Math.round(performance.now() - started)),
        }));
        triggerPulse();
      });
    } else if (latestEvent.dirty_chunks.length > 0) {
      const dirty = latestEvent.dirty_chunks;
      const wsId = workspace.id;
      const useLive = liveMode;
      void (async () => {
        let applied = 0;
        for (let i = 0; i < dirty.length; i += CHUNK_BATCH_CONCURRENCY) {
          const slice = dirty.slice(i, i + CHUNK_BATCH_CONCURRENCY);
          const fetched = await Promise.all(
            slice.map(([cx, cy, cz]) => getChunkBlocks(wsId, cx, cy, cz, useLive)),
          );
          const edits: RendererBlockChange[] = [];
          for (const ch of fetched) {
            const key = ch.chunk.join(",");
            const prevKeys = chunkKeysRef.current.get(key) ?? new Set<string>();
            const nextKeys = new Set<string>();
            for (const b of ch.blocks) {
              if (b.name) {
                const pk = `${b.x},${b.y},${b.z}`;
                nextKeys.add(pk);
                edits.push({ x: b.x, y: b.y, z: b.z, name: b.name, properties: b.properties ?? {} });
              }
            }
            for (const oldPk of prevKeys) {
              if (!nextKeys.has(oldPk)) {
                const [ox, oy, oz] = oldPk.split(",").map(Number);
                edits.push({ x: ox, y: oy, z: oz, name: "minecraft:air" });
              }
            }
            chunkKeysRef.current.set(key, nextKeys);
          }
          if (edits.length > 0) {
            applied += edits.length;
            await viewer.applySimulationDiff({ setBlocks: edits });
          }
        }
        setDeltaStats((prev) => ({
          count: prev.count + 1,
          lastBlocks: applied,
          lastChunks: dirty.length,
          lastMs: Math.max(1, Math.round(performance.now() - started)),
        }));
        triggerPulse();
      })();
    }
  }, [latestEvent, workspace, liveMode, packStatus]);

  async function handleLocalPackUpload(file: File) {
    const viewer = viewerRef.current;
    if (!viewer) return;
    try {
      setPackStatus("loading");
      setPackError(null);
      const buf = await file.arrayBuffer();
      await viewer.loadResourcePack(buf, []);
      setPackStatus("ready");
    } catch (err) {
      setPackStatus("error");
      setPackError(err instanceof Error ? err.message : String(err));
    }
  }

  function clearProbe() {
    setProbe(null);
    viewerRef.current?.showCursorForPick(null);
  }

  function inspectCoord(pos: [number, number, number], pick?: PickResult) {
    if (!workspace) return;
    const cursorPick: PickResult = pick ?? {
      type: "block",
      position: pos,
      normal: [0, 1, 0],
    };
    viewerRef.current?.showCursorForPick(cursorPick);
    setProbeLoading(true);
    void inspectBlock(workspace.id, pos, liveMode)
      .then((res) => setProbe(res))
      .catch(() => {
        setProbe({
          pos,
          live: liveMode,
          state: pick?.block?.name ?? "minecraft:air",
          net: null,
        });
      })
      .finally(() => setProbeLoading(false));
  }

  function handleCanvasPointerDown(e: React.PointerEvent<HTMLCanvasElement>) {
    if (e.button !== 0) return;
    pointerDownRef.current = { x: e.clientX, y: e.clientY, button: e.button };
  }

  function handleCanvasPointerUp(e: React.PointerEvent<HTMLCanvasElement>) {
    const down = pointerDownRef.current;
    pointerDownRef.current = null;
    if (!down || e.button !== 0 || !workspace || packStatus !== "ready") return;
    const dist = Math.hypot(e.clientX - down.x, e.clientY - down.y);
    if (dist > 5) return; // User orbited/panned camera

    const hit = viewerRef.current?.pick(e.clientX, e.clientY);
    if (!hit || hit.type !== "block") {
      clearProbe();
      return;
    }

    const pos: [number, number, number] = [
      Math.floor(hit.position[0]),
      Math.floor(hit.position[1]),
      Math.floor(hit.position[2]),
    ];
    inspectCoord(pos, hit);
  }

  function handleStageDragEnter(e: React.DragEvent<HTMLElement>) {
    if (!e.dataTransfer.types.includes("Files")) return;
    e.preventDefault();
    dragDepthRef.current += 1;
    setDragOver(true);
  }

  function handleStageDragOver(e: React.DragEvent<HTMLElement>) {
    if (!e.dataTransfer.types.includes("Files")) return;
    e.preventDefault();
    e.dataTransfer.dropEffect = "copy";
  }

  function handleStageDragLeave(e: React.DragEvent<HTMLElement>) {
    if (!e.dataTransfer.types.includes("Files")) return;
    e.preventDefault();
    dragDepthRef.current = Math.max(0, dragDepthRef.current - 1);
    if (dragDepthRef.current === 0) {
      setDragOver(false);
    }
  }

  function handleStageDrop(e: React.DragEvent<HTMLElement>) {
    e.preventDefault();
    dragDepthRef.current = 0;
    setDragOver(false);
    const file = e.dataTransfer.files?.[0];
    if (!file) return;
    if (file.name.toLowerCase().endsWith(".zip") && packStatus === "missing") {
      void handleLocalPackUpload(file);
      return;
    }
    void onImportFile(file);
  }

  async function handlePokeProbe() {
    if (!probe || !workspace) return;
    await runAction("poke", async () => {
      await onSimPoke(probe.pos);
      const updated = await inspectBlock(workspace.id, probe.pos, true);
      setProbe(updated);
    });
  }

  async function handleSetBus(busName: string, pins: [number, number, number][], value: number) {
    await runAction(`bus:${busName}`, async () => {
      await onSetSimBus(busName, pins, value);
    });
  }

  async function handleExport(format: "schem" | "litematic") {
    if (!workspace) return;
    setExportMenuOpen(false);
    setMobileToolsOpen(false);
    await runAction(`export:${format}`, async () => {
      await onExportWorkspace(workspace.id, format);
    });
  }

  const minY = workspace?.bounds?.min[1] ?? 0;
  const maxY = workspace?.bounds?.max[1] ?? 16;
  const dims = workspace?.bounds?.size;
  const hasUndoRedo = Boolean(workspace && (workspace.undoDepth > 0 || workspace.redoDepth > 0));
  const probeParsed = probe ? splitStateName(probe.state) : null;
  const hasDrcPinsOrIssues = Boolean(
    drc &&
      (drc.issueCount > 0 ||
        Object.keys(drc.pins.inputs).length > 0 ||
        Object.keys(drc.pins.outputs).length > 0),
  );
  const showHdlButton = Boolean(workspace && (workspace.kind === "hdl" || hasDrcPinsOrIssues));

  return (
    <main
      className="nuc-stage"
      onDragEnter={handleStageDragEnter}
      onDragOver={handleStageDragOver}
      onDragLeave={handleStageDragLeave}
      onDrop={handleStageDrop}
    >
      <canvas
        ref={canvasRef}
        className="nuc-canvas"
        onPointerDown={handleCanvasPointerDown}
        onPointerUp={handleCanvasPointerUp}
      />

      {/* Top Floating Instrument Bar */}
      <div className="nuc-stage-top">
        <div className="nuc-stage-top-left">
          <div className="nuc-floating-bar">
            <div className="nuc-seg" role="group" aria-label="View mode">
              <button
                className={`nuc-seg-btn ${!liveMode ? "active" : ""}`}
                onClick={() => onToggleLiveMode(false)}
              >
                <span className="nuc-desktop-only">GEOMETRY</span>
                <span className="nuc-mobile-only">GEO</span>
              </button>
              <button
                className={`nuc-seg-btn ${liveMode ? "signal-active" : ""}`}
                disabled={!workspace || workspace.blocks === 0 || actionBusy === "sim-load"}
                title={
                  workspace?.sim.loaded
                    ? "Inspect live mc-tick powered redstone state"
                    : "Load this workspace into mc-tick live simulation"
                }
                onClick={() => {
                  if (!workspace) return;
                  if (workspace.sim.loaded && !workspace.sim.dirty) {
                    onToggleLiveMode(true);
                  } else {
                    void runAction("sim-load", async () => {
                      await onSimLoad();
                      onToggleLiveMode(true);
                    });
                  }
                }}
              >
                {workspace?.sim.loaded && <span className="nuc-dot signal" />}
                {actionBusy === "sim-load" ? (
                  "…"
                ) : (
                  <>
                    <span className="nuc-desktop-only">
                      {workspace?.sim.loaded ? `MC-TICK t=${workspace.sim.tick ?? 0}` : "MC-TICK"}
                    </span>
                    <span className="nuc-mobile-only">
                      {workspace?.sim.loaded ? `SIM ${workspace.sim.tick ?? 0}t` : "SIM"}
                    </span>
                  </>
                )}
              </button>
            </div>

            {hasUndoRedo && (
              <div className="nuc-stage-desktop-controls">
                <div className="nuc-divider" />
                <button
                  className="nuc-btn icon-only"
                  disabled={!workspace || workspace.undoDepth === 0 || actionBusy !== null}
                  title={`Undo (${workspace?.undoDepth ?? 0})`}
                  onClick={() => void runAction("undo", onUndo)}
                >
                  ↶
                </button>
                <button
                  className="nuc-btn icon-only"
                  disabled={!workspace || workspace.redoDepth === 0 || actionBusy !== null}
                  title={`Redo (${workspace?.redoDepth ?? 0})`}
                  onClick={() => void runAction("redo", onRedo)}
                >
                  ↷
                </button>
              </div>
            )}

            {showHdlButton && (
              <>
                <div className="nuc-divider" />
                <button
                  type="button"
                  className={`nuc-btn ${hdlPanelOpen ? "active" : ""}`}
                  onClick={() => setHdlPanelOpen((v) => !v)}
                  aria-expanded={hdlPanelOpen}
                  title="Inspect HDL pins, DRC issues, and drive input buses"
                >
                  {drc && (
                    <span className={`nuc-dot ${drc.clean ? "live" : "offline"}`} />
                  )}
                  <span className="nuc-desktop-only">Pins / DRC</span>
                  <span className="nuc-mobile-only">Pins</span>
                  {drc && !drc.clean && drc.issueCount > 0 && (
                    <span className="nuc-btn-badge negative">{drc.issueCount}</span>
                  )}
                </button>
              </>
            )}

            <div className="nuc-stage-desktop-controls">
              <div className="nuc-divider" />
              <button className="nuc-btn" onClick={() => viewerRef.current?.reframe()}>
                Reframe
              </button>
              <button
                className={`nuc-btn ${gridVisible ? "active" : ""}`}
                onClick={() => setGridVisible((v) => !v)}
              >
                Grid
              </button>
              <button
                className={`nuc-btn ${isometric ? "active" : ""}`}
                onClick={() => setIsometric((v) => !v)}
              >
                {isometric ? "Iso" : "Persp"}
              </button>
            </div>
          </div>

          {/* Interactive mc-tick Transport Strip */}
          {liveMode && workspace?.sim.loaded && (
            <div className="nuc-floating-bar nuc-sim-bar">
              <span className="nuc-label" style={{ paddingLeft: 3 }}>
                STEP
              </span>
              <button
                className="nuc-btn"
                disabled={actionBusy !== null}
                onClick={() => void runAction("step1", () => onSimStep(1))}
              >
                +1t
              </button>
              <button
                className="nuc-btn"
                disabled={actionBusy !== null}
                onClick={() => void runAction("step10", () => onSimStep(10))}
              >
                +10t
              </button>
              <button
                className="nuc-btn"
                disabled={actionBusy !== null}
                onClick={() => void runAction("step40", () => onSimStep(40))}
              >
                +40t
              </button>
              <button
                className="nuc-btn signal-active"
                disabled={actionBusy !== null}
                onClick={() => void runAction("settle", onSimSettle)}
              >
                {actionBusy === "settle" ? "…" : "Settle"}
              </button>
              {workspace.sim.dirty && (
                <button
                  className="nuc-btn active"
                  disabled={actionBusy !== null}
                  title="Reload edited geometry into mc-tick"
                  onClick={() => void runAction("sim-load", onSimLoad)}
                >
                  Reload
                </button>
              )}
            </div>
          )}

          {/* Solid Floating HDL Pins & DRC Inspector Panel */}
          {hdlPanelOpen && workspace && (
            <HdlInspectorPanel
              drc={drc}
              loading={drcLoading}
              error={drcError}
              canWriteBus={Boolean(liveMode && workspace.sim.loaded)}
              busyKey={actionBusy}
              watches={watches}
              onRefresh={() => void refreshDrc(workspace.id)}
              onClose={() => setHdlPanelOpen(false)}
              onInspectCoord={(pos) => inspectCoord(pos)}
              onSetBus={handleSetBus}
            />
          )}
        </div>

        <div className="nuc-floating-bar">
          <div className="nuc-stage-desktop-controls">
            {workspace?.bounds && (
              <>
                <span className="nuc-label">Y-SLICE</span>
                <input
                  type="range"
                  className="nuc-range"
                  min={minY}
                  max={maxY}
                  value={ySlice ?? maxY}
                  onChange={(e) => {
                    const v = Number(e.target.value);
                    setYSlice(v >= maxY ? null : v);
                  }}
                />
                <span style={{ fontSize: 11, minWidth: 34, textAlign: "right", color: "var(--muted)" }}>
                  {ySlice === null ? "ALL" : `≤${ySlice}`}
                </span>
                <div className="nuc-divider" />
              </>
            )}

            {workspace && (
              <>
                <div className="nuc-export-wrap" ref={exportMenuRef}>
                  <button
                    type="button"
                    className={`nuc-btn ${exportMenuOpen ? "active" : ""}`}
                    disabled={workspace.blocks === 0 || actionBusy?.startsWith("export:")}
                    onClick={() => setExportMenuOpen((v) => !v)}
                    aria-expanded={exportMenuOpen}
                    title={`Export ${workspace.id} as .schem or .litematic`}
                  >
                    {actionBusy?.startsWith("export:") ? "Exporting…" : "Export ▾"}
                  </button>
                  {exportMenuOpen && (
                    <div className="nuc-export-menu" role="menu">
                      <button
                        type="button"
                        className="nuc-export-item"
                        role="menuitem"
                        onClick={() => void handleExport("schem")}
                      >
                        <strong>.schem</strong>
                        <span>Sponge Schematic</span>
                      </button>
                      <button
                        type="button"
                        className="nuc-export-item"
                        role="menuitem"
                        onClick={() => void handleExport("litematic")}
                      >
                        <strong>.litematic</strong>
                        <span>Litematica</span>
                      </button>
                    </div>
                  )}
                </div>
                <div className="nuc-divider" />
              </>
            )}
          </div>

          {importing && (
            <>
              <span className="nuc-tag accent">IMPORTING…</span>
              <div className="nuc-divider" />
            </>
          )}

          {streamProgress && (
            <>
              <div className="nuc-progress">
                <div
                  className="nuc-progress-fill"
                  style={{ width: `${Math.round((streamProgress.loaded / streamProgress.total) * 100)}%` }}
                />
              </div>
              <span style={{ fontSize: 10.5, color: "var(--muted)" }}>
                {streamProgress.loaded}/{streamProgress.total}
              </span>
              <div className="nuc-divider" />
            </>
          )}

          <span className="nuc-tag accent nuc-desktop-only">{backend.toUpperCase()}</span>
          <button
            className="nuc-btn nuc-mobile-tools-btn"
            onClick={() => viewerRef.current?.reframe()}
            title="Reframe camera"
          >
            Fit
          </button>
          <button
            className={`nuc-btn nuc-mobile-tools-btn ${mobileToolsOpen ? "active" : ""}`}
            onClick={() => setMobileToolsOpen((v) => !v)}
            aria-expanded={mobileToolsOpen}
          >
            View
          </button>
        </div>
      </div>

      {/* Block Probe Card (Click any block in 3D stage to inspect & poke) */}
      {probe && probeParsed && (
        <div className="nuc-probe-card" role="region" aria-label="Block probe">
          <div className="nuc-probe-head">
            <span className="nuc-label">
              PROBE [{probe.pos[0]}, {probe.pos[1]}, {probe.pos[2]}]
            </span>
            <button
              type="button"
              className="nuc-btn icon-only"
              style={{ height: 22, width: 22 }}
              onClick={clearProbe}
              title="Close probe"
            >
              ×
            </button>
          </div>
          <div className="nuc-probe-state">
            <strong>{probeParsed.base}</strong>
            {probeLoading && <span className="nuc-tag">…</span>}
          </div>
          {probeParsed.props && <div className="nuc-probe-props">[{probeParsed.props}]</div>}
          <div className="nuc-probe-tags">
            {probe.net && <span className="nuc-tag accent">net: {probe.net}</span>}
            {probe.live && (
              <>
                <span className={`nuc-tag ${(probe.power ?? 0) > 0 || probe.powered ? "signal" : ""}`}>
                  PWR {probe.power ?? 0}
                </span>
                {probe.lit && <span className="nuc-tag amber">LIT</span>}
                {probe.bit !== undefined && (
                  <span className={`nuc-tag ${probe.bit ? "positive" : ""}`}>
                    BIT {probe.bit ? "1" : "0"}
                  </span>
                )}
              </>
            )}
          </div>
          {liveMode && workspace?.sim.loaded && (
            <div className="nuc-probe-actions">
              <button
                type="button"
                className="nuc-btn signal-active"
                style={{ width: "100%" }}
                disabled={actionBusy !== null}
                onClick={() => void handlePokeProbe()}
              >
                {actionBusy === "poke" ? "Poking…" : "Poke / Toggle Block"}
              </button>
            </div>
          )}
        </div>
      )}

      {/* Mobile Compact View Popover (Grid, Iso/Persp, Y-Slice, Export, Backend) */}
      {mobileToolsOpen && (
        <div className="nuc-mobile-tools-pop">
          <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between" }}>
            <span className="nuc-label">VIEW CONTROLS</span>
            <span className="nuc-tag accent">{backend.toUpperCase()}</span>
          </div>
          <div style={{ display: "grid", gridTemplateColumns: "1fr 1fr", gap: 6 }}>
            <button
              className={`nuc-btn ${gridVisible ? "active" : ""}`}
              onClick={() => setGridVisible((v) => !v)}
            >
              Grid: {gridVisible ? "On" : "Off"}
            </button>
            <button
              className={`nuc-btn ${isometric ? "active" : ""}`}
              onClick={() => setIsometric((v) => !v)}
            >
              {isometric ? "Isometric" : "Perspective"}
            </button>
          </div>
          {hasUndoRedo && (
            <div style={{ display: "grid", gridTemplateColumns: "1fr 1fr", gap: 6 }}>
              <button
                className="nuc-btn"
                disabled={!workspace || workspace.undoDepth === 0 || actionBusy !== null}
                onClick={() => void runAction("undo", onUndo)}
              >
                ↶ Undo ({workspace?.undoDepth ?? 0})
              </button>
              <button
                className="nuc-btn"
                disabled={!workspace || workspace.redoDepth === 0 || actionBusy !== null}
                onClick={() => void runAction("redo", onRedo)}
              >
                ↷ Redo ({workspace?.redoDepth ?? 0})
              </button>
            </div>
          )}
          {workspace?.bounds && (
            <div style={{ display: "flex", flexDirection: "column", gap: 4 }}>
              <div style={{ display: "flex", justifyContent: "space-between", fontSize: 11 }}>
                <span className="nuc-label">Y-SLICE</span>
                <span style={{ color: "var(--ink)" }}>{ySlice === null ? "ALL" : `Y ≤ ${ySlice}`}</span>
              </div>
              <input
                type="range"
                className="nuc-range"
                style={{ width: "100%" }}
                min={minY}
                max={maxY}
                value={ySlice ?? maxY}
                onChange={(e) => {
                  const v = Number(e.target.value);
                  setYSlice(v >= maxY ? null : v);
                }}
              />
            </div>
          )}
          {workspace && (
            <div style={{ display: "flex", flexDirection: "column", gap: 4 }}>
              <span className="nuc-label">EXPORT</span>
              <div style={{ display: "grid", gridTemplateColumns: "1fr 1fr", gap: 6 }}>
                <button
                  type="button"
                  className="nuc-btn"
                  disabled={workspace.blocks === 0 || actionBusy !== null}
                  onClick={() => void handleExport("schem")}
                >
                  .schem
                </button>
                <button
                  type="button"
                  className="nuc-btn"
                  disabled={workspace.blocks === 0 || actionBusy !== null}
                  onClick={() => void handleExport("litematic")}
                >
                  .litematic
                </button>
              </div>
            </div>
          )}
        </div>
      )}

      {/* Drag-and-Drop Solid Stage Import Overlay */}
      {dragOver && (
        <div className="nuc-drop-overlay" aria-live="polite">
          <div className="nuc-drop-card">
            <div className="nuc-label" style={{ color: "var(--accent-ink)", marginBottom: 4 }}>
              STAGE IMPORT · DROP FILE
            </div>
            <div className="nuc-empty-title">
              Drop .schem, .litematic, .glb, or .obj to open / voxelize
            </div>
            <div className="nuc-empty-copy">
              Schematics open directly into RAM. Mesh models (<code>.glb</code> / <code>.obj</code>) voxelize at
              resolution <code>{importResolution}</code>.
            </div>
          </div>
        </div>
      )}

      {/* Empty / Resource Pack States */}
      {packStatus === "missing" && (
        <div className="nuc-stage-center">
          <div className="nuc-empty-card">
            <div className="nuc-label" style={{ marginBottom: 4 }}>
              RESOURCE PACK REQUIRED
            </div>
            <div className="nuc-empty-title">Attach a Minecraft pack.zip</div>
            <div className="nuc-empty-copy">
              Start the server with <code>--pack /path/to/pack.zip</code> or drop a vanilla resource pack archive below
              to render live block &amp; redstone models.
            </div>
            <div style={{ marginTop: 14 }}>
              <label className="nuc-btn solid" style={{ cursor: "pointer" }}>
                Select pack.zip…
                <input
                  type="file"
                  accept=".zip"
                  style={{ display: "none" }}
                  onChange={(e) => {
                    const f = e.target.files?.[0];
                    if (f) void handleLocalPackUpload(f);
                  }}
                />
              </label>
            </div>
          </div>
        </div>
      )}

      {packStatus === "error" && (
        <div className="nuc-stage-center">
          <div className="nuc-empty-card">
            <div className="nuc-label" style={{ color: "var(--negative)", marginBottom: 4 }}>
              RENDERER ERROR
            </div>
            <div className="nuc-empty-title">Graphics backend failed to initialize</div>
            <div className="nuc-empty-copy" style={{ fontFamily: "var(--font-mono)", fontSize: 11.5 }}>
              {packError}
            </div>
          </div>
        </div>
      )}

      {packStatus === "ready" && !workspace && (
        <div className="nuc-stage-center">
          <div className="nuc-empty-card">
            <div className="nuc-label" style={{ marginBottom: 4 }}>
              DRAFTING STAGE · STANDBY
            </div>
            <div className="nuc-empty-title">Waiting for workspaces in memory</div>
            <div className="nuc-empty-copy">
              Connect agents to <code>POST /mcp</code>, drop a <code>.schem</code> / <code>.litematic</code> /{" "}
              <code>.glb</code> / <code>.obj</code> file here, or open <code>04 PLAYGROUND</code> below to generate
              an SDF world or QuickJS redstone circuit live.
            </div>
          </div>
        </div>
      )}

      {/* Bottom Floating Telemetry & Logic Analyzer Watches */}
      <div className="nuc-stage-bottom">
        <div className="nuc-telemetry">
          {workspace ? (
            <>
              <strong>{workspace.id}</strong>
              <span>r{workspace.revision}</span>
              {dims && (
                <span>
                  {dims[0]}×{dims[1]}×{dims[2]}
                </span>
              )}
              <span>{workspace.blocks.toLocaleString()} blocks</span>
              <span>{workspace.chunks} chunks</span>
              <span className={`nuc-delta-chip ${deltaPulse ? "pulse" : ""}`}>
                <span className={`nuc-dot ${deltaPulse ? "accent" : ""}`} />
                {deltaStats.count === 0
                  ? "0 deltas"
                  : `${deltaStats.count} Δ · +${deltaStats.lastBlocks}b / ${deltaStats.lastChunks}ch · ${deltaStats.lastMs}ms`}
              </span>
            </>
          ) : (
            <span>@openschematic/renderer · ready</span>
          )}
        </div>

        {Object.keys(watches).length > 0 && (
          <div className="nuc-watches">
            {Object.entries(watches).map(([name, w]) => {
              const bits = Math.min(Math.max(w.width, 1), 16);
              return (
                <div key={name} className="nuc-watch-card">
                  <div className="nuc-watch-head">
                    <span className="nuc-watch-name">{name}</span>
                    <span className="nuc-watch-val">
                      {w.value} <span style={{ color: "var(--faint)", fontWeight: 500 }}>{w.hex}</span>
                    </span>
                  </div>
                  <div className="nuc-bit-strip" title={`MSB → LSB (${w.width}-bit)`}>
                    {Array.from({ length: bits }, (_, idx) => {
                      const bitPos = bits - 1 - idx;
                      const on = ((w.value >> bitPos) & 1) === 1;
                      return <span key={idx} className={`nuc-bit ${on ? "on" : ""}`} />;
                    })}
                  </div>
                </div>
              );
            })}
          </div>
        )}
      </div>
    </main>
  );
}
