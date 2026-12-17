import { parseSchematicInWorker, type SchematicViewer, type WorldModel } from "@openschematic/renderer";
import { getChunkBlocks, getExportUrl } from "./api";
import type { BlockPatchEntry, WorkspaceEvent, WorkspaceSummary } from "./types";

// Limit both the JSON working set and concurrent HTTP requests. Large terrain
// replacements are cheaper as one packed download than many section payloads.
const MAX_PATCH_SECTIONS = 64;
const SECTION_CONCURRENCY = 4;

export type TerrainListener = (event: WorkspaceEvent | null) => void;
export interface TerrainProgress {
  stage: "Fetching" | "Decoding" | "Meshing";
  percent?: number;
}

interface Callbacks {
  progress: (value: TerrainProgress | null) => void;
  resetClip: () => void;
  error: (message: string | null) => void;
  applied: (blocks: number, chunks: number, ms: number) => void;
}

// A snapshot is a barrier. Keep at most one replacement and coalesce subsequent
// absolute block writes by coordinate while a download, worker or GPU pass runs.
export function streamTerrain(
  viewer: SchematicViewer,
  workspace: WorkspaceSummary,
  live: boolean,
  ui: Callbacks,
) {
  const controller = new AbortController();
  const { signal } = controller;
  const pending = new Map<string, BlockPatchEntry>();
  const dirty = new Map<string, [number, number, number]>();
  let refreshSections = false;
  let source: WorldModel | undefined;
  let changed = 0;
  let snapshot = true;
  let empty = workspace.blocks === 0 && !live;
  let needsFraming = true;
  let busy = false;
  let failed = false;
  let timer: number | undefined;
  let revision = workspace.revision;

  let transfer: AbortController | undefined;
  let lastDelta = -1;

  async function replace(signal: AbortSignal) {
    if (empty) {
      source = undefined;
      viewer.clearWorld();
      needsFraming = true;
      return;
    }
    ui.progress({ stage: "Fetching" });
    // Litematic preserves signed region origins, including live piston coordinates.
    const url = getExportUrl(workspace.id, "litematic") + (live ? "&live=1" : "");
    const response = await fetch(url, { signal, cache: "no-store" });
    if (!response.ok) throw new Error("Terrain download failed (HTTP " + response.status + ")");
    const bytes = new Uint8Array(await response.arrayBuffer());
    signal.throwIfAborted();
    ui.progress({ stage: "Decoding" });
    const world = await parseSchematicInWorker(bytes, workspace.id, "terrain.litematic", {
      signal,
      onProgress: ({ cellsRead, totalCells }) => {
        if (totalCells) ui.progress({ stage: "Decoding", percent: Math.floor(100 * cellsRead / totalCells) });
      },
    });
    signal.throwIfAborted();
    source = world.model;
    if (!world.model.blockCount) {
      viewer.clearWorld();
      needsFraming = true;
      return;
    }
    const large = world.model.blockCount >= 50_000;
    viewer.streamingInitialLoad = large;
    viewer.setDistanceDetail(large);
    viewer.cooperativeCancelA = large && globalThis.crossOriginIsolated;
    viewer.compactFaces = large && !viewer.smoothLighting;
    viewer.workerBackPressure = large;
    viewer.workStealEnabled = large;
    viewer.meshWorkerCount = large ? Math.min(4, Math.max(1, (navigator.hardwareConcurrency || 4) - 2)) : 2;
    ui.progress({ stage: "Meshing", percent: 0 });
    viewer.onLoadProgress = (f) => ui.progress({ stage: "Meshing", percent: Math.floor(100 * f) });
    ui.resetClip();
    viewer.loadWorldModel(world, needsFraming);
    needsFraming = false;
    await viewer.whenLoaded();
  }

  async function applyEdits(edits: BlockPatchEntry[], signal: AbortSignal) {
    signal.throwIfAborted();
    if (!edits.length) return;
    await viewer.applySimulationDiff({
      setBlocks: edits.map(({ x, y, z, name, properties }) => ({
        x, y, z, name: name ?? "minecraft:air", properties: properties ?? {},
      })),
    });
    // While slicing the viewer edits a clipped copy, not its source.
    if (!signal.aborted && source) {
      for (const b of edits) source.setBlock(b.x, b.y, b.z, b.name ?? "minecraft:air", b.properties ?? {});
    }
  }

  // For a localized fill, replace just the affected sections. Infer removals
  // from the existing compact model instead of storing a million string keys.
  async function fetchSections(sections: [number, number, number][], signal: AbortSignal) {
    // The renderer exposes a point two blocks ahead of the eye, along the view axis.
    const { position } = viewer.getThrowVector();
    const distance = (c: number[]) => Math.hypot(...c.map((v, i) => v * 16 + 8 - position[i]));
    sections.sort((a, b) => distance(a) - distance(b));
    const requested = revision;
    for (let offset = 0; offset < sections.length; offset += SECTION_CONCURRENCY) {
      const edits: BlockPatchEntry[] = [];
      const batch = sections.slice(offset, offset + SECTION_CONCURRENCY);
      const results = await Promise.all(batch.map(([x, y, z]) =>
        getChunkBlocks(workspace.id, x, y, z, live, signal),
      ));
      signal.throwIfAborted();
      if (!live && results.some(r => r.revision !== requested)) {
        reload();
        return;
      }
      for (const { chunk: [cx, cy, cz], blocks } of results) {
        const occupied = new Uint8Array(4096);
        for (const block of blocks) {
          occupied[((block.y & 15) << 8) | ((block.z & 15) << 4) | (block.x & 15)] = 1;
          edits.push(block);
        }
        for (let i = 0; i < occupied.length; i++) {
          if (occupied[i]) continue;
          const x = cx * 16 + (i & 15), y = cy * 16 + (i >> 8), z = cz * 16 + ((i >> 4) & 15);
          if (source?.getBlock(x, y, z)) edits.push({ x, y, z, name: null });
        }
      }
      // Display near sections while the rest are still pending, and bound
      // the peak decoded working set to SECTION_CONCURRENCY sections.
      await applyEdits(edits, signal);
    }
  }

  async function drain() {
    if (busy || signal.aborted) return;
    busy = true;
    try {
      while (!signal.aborted && (snapshot || pending.size || refreshSections)) {
        const started = performance.now();
        const sections = Array.from(dirty.values());
        const count = changed;
        const localized = refreshSections;
        const edits = Array.from(pending.values());
        if (localized && sections.length > MAX_PATCH_SECTIONS) snapshot = true;
        dirty.clear();
        refreshSections = false;
        changed = 0;
        pending.clear();
        transfer = new AbortController();
        const current = transfer.signal;
        if (snapshot) {
          snapshot = false;
          await replace(current);
          if (!source?.blockCount && (pending.size || refreshSections)) reload();
          if (signal.aborted) return;
          viewer.onLoadProgress = null;
          ui.progress(null);
        } else {
          if (localized) await fetchSections(sections, current);
          else await applyEdits(edits, current);
          if (current.aborted || snapshot) continue;
        }
        if (sections.length && !signal.aborted) ui.applied(count, sections.length, performance.now() - started);
      }
    } catch (err) {
      if (signal.aborted) return;
      if (transfer?.signal.aborted && snapshot) return;
      viewer.onLoadProgress = null;
      ui.progress(null);
      failed = true;
      ui.error(err instanceof Error ? err.message : String(err));
    } finally {
      transfer = undefined;
      busy = false;
      if (!failed && snapshot) schedule();
    }
  }

  function schedule() {
    if (busy || timer !== undefined || signal.aborted) return;
    timer = window.setTimeout(() => {
      timer = undefined;
      void drain();
    }, 16);
  }

  function reload() {
    failed = false;
    ui.error(null);
    snapshot = true;
    transfer?.abort();
    empty = false;
    pending.clear();
    schedule();
  }

  const receive: TerrainListener = (event) => {
    if (!event) return reload(); // SSE reconnected after a gap
    if (!("id" in event) || event.id !== workspace.id) return;
    if (event.event === "snapshot_restored") {
      revision = event.rev;
      lastDelta = -1;
      return reload();
    }
    if (event.event === "mutated" && !live) {
      if (event.rev > revision + 1) reload();
      revision = Math.max(revision, event.rev);
    }
    if (event.event !== "blocks_delta" || (event.source === "sim") !== live) return;
    if (!live) {
      if (event.rev < revision || event.rev <= lastDelta) return;
      lastDelta = revision = event.rev;
    }
    changed += event.changed_blocks;
    for (const chunk of event.dirty_chunks) dirty.set(chunk.join(","), chunk);
    // Let the first packed download finish during continuous editing.
    // Absolute edits that arrive during that transfer replay after it.
    if (failed || (!busy && !source?.blockCount) || event.blocks === 0 || !event.dirty_chunks.length) {
      reload();
      empty = event.blocks === 0;
    } else if (event.truncated || !event.set_blocks?.length || pending.size > 4096) {
      refreshSections = true;
      schedule();
    } else {
      for (const block of event.set_blocks) pending.set([block.x, block.y, block.z].join(","), block);
      schedule();
    }
  };

  ui.error(null);
  void drain();
  return {
    receive,
    reload,
    // Undo/redo and missed SSE messages may only appear in the metadata poll.
    reconcile(next: number) {
      if (next > revision && !live) {
        lastDelta = -1;
        revision = next;
        reload();
      }
    },
    dispose() {
      controller.abort();
      transfer?.abort();
      window.clearTimeout(timer);
      viewer.onLoadProgress = null;
      viewer.clearWorld();
    },
  };
}
