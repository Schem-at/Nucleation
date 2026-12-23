import { decodeSection } from "./section";
import type {
  BlockProbeResult,
  ChunkBlocksResponse,
  ChunksIndexResponse,
  DaemonConfig,
  DaemonConfigResponse,
  DaemonConfigSaveResponse,
  DaemonStatus,
  DrcResponse,
  LineageResponse,
  ProjectNote,
  ServerStats,
  ToolCallRecord,
  UpdateCheckResponse,
  WorkspaceEvent,
  WorkspaceImportResponse,
  WorkspaceSummary,
} from "./types";

async function fetchJson<T>(url: string, init?: RequestInit): Promise<T> {
  const resp = await fetch(url, init);
  if (!resp.ok) {
    const txt = await resp.text().catch(() => resp.statusText);
    throw new Error(`${resp.status}: ${txt}`);
  }
  return (await resp.json()) as T;
}

export async function mcpCall<T = Record<string, unknown>>(
  tool: string,
  args: Record<string, unknown>,
  agentId = "operator",
): Promise<T> {
  const resp = await fetchJson<{
    result?: {
      structuredContent?: T & { error?: string };
      content?: Array<{ text?: string }>;
      isError?: boolean;
    };
    error?: { message: string };
  }>("/mcp", {
    method: "POST",
    headers: {
      "Content-Type": "application/json",
      "X-Agent-Id": agentId,
    },
    body: JSON.stringify({
      jsonrpc: "2.0",
      id: Date.now() + Math.floor(Math.random() * 1000),
      method: "tools/call",
      params: {
        name: tool,
        arguments: args,
      },
    }),
  });
  if (resp.error) throw new Error(resp.error.message);
  if (resp.result?.isError) {
    const errText =
      resp.result.structuredContent?.error ??
      resp.result.content?.[0]?.text ??
      `MCP tool ${tool} failed`;
    throw new Error(errText);
  }
  return (resp.result?.structuredContent ?? {}) as T;
}

export async function listWorkspaces(): Promise<WorkspaceSummary[]> {
  const data = await fetchJson<{ workspaces: WorkspaceSummary[] }>("/api/workspaces");
  return data.workspaces;
}

export async function getDaemonStatus(): Promise<DaemonStatus> {
  return fetchJson<DaemonStatus>("/api/daemon");
}

export async function getDaemonConfig(): Promise<DaemonConfigResponse> {
  return fetchJson<DaemonConfigResponse>("/api/daemon/config");
}

export async function saveDaemonConfig(config: DaemonConfig): Promise<DaemonConfigSaveResponse> {
  return fetchJson<DaemonConfigSaveResponse>("/api/daemon/config", {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify(config),
  });
}

export async function checkDaemonUpdate(): Promise<UpdateCheckResponse> {
  return fetchJson<UpdateCheckResponse>("/api/daemon/update-check");
}

export async function shutdownDaemon(): Promise<{ status: string; pid: number }> {
  return fetchJson<{ status: string; pid: number }>("/api/daemon/shutdown", {
    method: "POST",
  });
}

export async function restartDaemon(): Promise<{ status: string; pid: number }> {
  return fetchJson<{ status: string; pid: number }>("/api/daemon/restart", {
    method: "POST",
  });
}

export async function deleteWorkspace(workspaceId: string): Promise<{ closed: string }> {
  return fetchJson<{ closed: string }>(
    `/api/workspaces/${encodeURIComponent(workspaceId)}`,
    { method: "DELETE" },
  );
}

export async function getLineage(workspaceId: string): Promise<LineageResponse> {
  return fetchJson<LineageResponse>(`/api/workspaces/${encodeURIComponent(workspaceId)}/lineage`);
}

export async function getChunksIndex(workspaceId: string, live: boolean): Promise<ChunksIndexResponse> {
  const qs = live ? "?live=1" : "";
  return fetchJson<ChunksIndexResponse>(`/api/workspaces/${encodeURIComponent(workspaceId)}/chunks${qs}`);
}

export async function getChunkBlocks(
  workspaceId: string,
  cx: number,
  cy: number,
  cz: number,
  live: boolean,
  signal?: AbortSignal,
): Promise<ChunkBlocksResponse> {
  const path = `/api/workspaces/${encodeURIComponent(workspaceId)}/chunks/${cx}/${cy}/${cz}`;
  const response = await fetch(path + "?format=binary" + (live ? "&live=1" : ""), { signal, cache: "no-store" });
  if (!response.ok) throw new Error("Section download failed (HTTP " + response.status + ")");
  // Older servers ignore unrecognized formats and send the JSON equivalent.
  if (response.headers.get("content-type")?.includes("json")) return response.json();
  return decodeSection(await response.arrayBuffer(), workspaceId, [cx, cy, cz]);
}

export async function inspectBlock(
  workspaceId: string,
  pos: [number, number, number],
  live: boolean,
): Promise<BlockProbeResult> {
  const [x, y, z] = pos;
  const qs = `x=${x}&y=${y}&z=${z}&live=${live ? "1" : "0"}`;
  return fetchJson<BlockProbeResult>(
    `/api/workspaces/${encodeURIComponent(workspaceId)}/block?${qs}`,
  );
}

export async function getWorkspaceDrc(workspaceId: string): Promise<DrcResponse> {
  return fetchJson<DrcResponse>(`/api/workspaces/${encodeURIComponent(workspaceId)}/drc`);
}

export const SUPPORTED_IMPORT_EXTENSIONS = ["schem", "litematic", "schematic", "glb", "obj"] as const;
export type SupportedImportFormat = (typeof SUPPORTED_IMPORT_EXTENSIONS)[number];

export function parseImportFileMeta(fileName: string): {
  name: string;
  format: SupportedImportFormat;
  isMesh: boolean;
} | null {
  const dotIdx = fileName.lastIndexOf(".");
  if (dotIdx < 0) return null;
  const ext = fileName.slice(dotIdx + 1).toLowerCase();
  if (!(SUPPORTED_IMPORT_EXTENSIONS as readonly string[]).includes(ext)) {
    return null;
  }
  const stem = fileName
    .slice(0, dotIdx)
    .trim()
    .replace(/[^a-zA-Z0-9_-]+/g, "_")
    .replace(/^_+|_+$/g, "");
  const format = ext as SupportedImportFormat;
  return {
    name: stem || "imported",
    format,
    isMesh: format === "glb" || format === "obj",
  };
}

export async function importWorkspace(
  file: File,
  resolution = 48,
): Promise<WorkspaceImportResponse> {
  const meta = parseImportFileMeta(file.name);
  if (!meta) {
    throw new Error("Unsupported file format. Use .schem, .litematic, .schematic, .glb, or .obj.");
  }
  const qs = new URLSearchParams({
    name: meta.name,
    format: meta.format,
    resolution: String(Math.max(8, Math.min(256, Math.round(resolution || 48)))),
  });
  const body = await file.arrayBuffer();
  return fetchJson<WorkspaceImportResponse>(`/api/workspaces/import?${qs.toString()}`, {
    method: "POST",
    headers: {
      "Content-Type": "application/octet-stream",
    },
    body,
  });
}

export function getExportUrl(workspaceId: string, format: "schem" | "litematic"): string {
  return `/api/workspaces/${encodeURIComponent(workspaceId)}/export?format=${format}`;
}

export async function exportWorkspace(
  workspaceId: string,
  format: "schem" | "litematic",
): Promise<void> {
  const url = getExportUrl(workspaceId, format);
  const resp = await fetch(url);
  if (!resp.ok) {
    const txt = await resp.text().catch(() => resp.statusText);
    throw new Error(`Export failed (${resp.status}): ${txt}`);
  }
  const blob = await resp.blob();
  const objUrl = URL.createObjectURL(blob);
  const a = document.createElement("a");
  a.href = objUrl;
  a.download = `${workspaceId}.${format}`;
  document.body.appendChild(a);
  a.click();
  a.remove();
  window.setTimeout(() => URL.revokeObjectURL(objUrl), 2500);
}

export async function getStats(): Promise<ServerStats> {
  return fetchJson<ServerStats>("/api/stats");
}

export async function getHistory(limit = 150): Promise<ToolCallRecord[]> {
  const data = await fetchJson<{ history: ToolCallRecord[] }>(`/api/history?limit=${limit}`);
  return data.history;
}

export async function getNotes(limit = 100): Promise<ProjectNote[]> {
  const data = await fetchJson<{ notes: ProjectNote[] }>(`/api/notes?limit=${limit}`);
  return data.notes;
}

export async function postNote(payload: {
  workspace: string;
  author: string;
  topic: string;
  status?: string;
  snapshot?: string;
  body: string;
}): Promise<ProjectNote> {
  return mcpCall<ProjectNote>(
    "workspace",
    {
      action: "post_note",
      id: payload.workspace,
      author: payload.author || "operator",
      topic: payload.topic || "note",
      status: payload.status || undefined,
      snapshot: payload.snapshot || undefined,
      body: payload.body,
    },
    payload.author || "operator",
  );
}

export async function createWorkspace(id: string, kind: "hdl" | "schematic", description?: string): Promise<WorkspaceSummary> {
  return mcpCall<WorkspaceSummary>("workspace", { action: "create", id, kind, description });
}

export async function restoreSnapshot(workspaceId: string, label: string) {
  return mcpCall("workspace", { action: "restore", id: workspaceId, label });
}

export async function createSnapshot(workspaceId: string, label: string) {
  return mcpCall("workspace", { action: "snapshot", id: workspaceId, label });
}

export async function undoWorkspace(workspaceId: string) {
  return mcpCall("workspace", { action: "undo", id: workspaceId });
}

export async function redoWorkspace(workspaceId: string) {
  return mcpCall("workspace", { action: "redo", id: workspaceId });
}

export async function syncDependency(workspaceId: string, instance: string) {
  return mcpCall("run", {
    workspace: workspaceId,
    op: "hdl.sync_workspace",
    args: { instance },
  });
}

export async function simLoad(workspaceId: string, settleTicks = 40) {
  return mcpCall("run", {
    workspace: workspaceId,
    op: "sim.load",
    args: { settle_ticks: settleTicks },
  });
}

export async function simStep(workspaceId: string, ticks: number) {
  return mcpCall("run", {
    workspace: workspaceId,
    op: "sim.step",
    args: { ticks },
  });
}

export async function simSettle(workspaceId: string, maxTicks = 500) {
  return mcpCall("run", {
    workspace: workspaceId,
    op: "sim.step_until",
    args: { quiescent: true, max_ticks: maxTicks },
  });
}

export async function simPoke(workspaceId: string, pos: [number, number, number]) {
  return mcpCall("run", {
    workspace: workspaceId,
    op: "sim.poke",
    args: { pos, action: "use" },
  });
}

export async function setSimBus(
  workspaceId: string,
  pins: [number, number, number][],
  value: number,
  settleTicks = 40,
) {
  return mcpCall("run", {
    workspace: workspaceId,
    op: "sim.set_bus",
    args: { pins, value, settle_ticks: settleTicks },
  });
}

export async function runSdf(
  workspaceId: string,
  payload: {
    expr: string;
    bounds: { min: [number, number, number]; max: [number, number, number] };
    layers?: Array<{ block: string; depth?: number }>;
    fluid?: { level: number; block: string };
    clear?: boolean;
  },
) {
  return mcpCall("run", {
    workspace: workspaceId,
    op: "sdf.generate",
    args: {
      clear: true,
      ...payload,
    },
  });
}

export async function execScript(workspaceId: string, code: string) {
  return mcpCall("exec", { workspace: workspaceId, code });
}

export async function fetchResourcePack(): Promise<ArrayBuffer | null> {
  const resp = await fetch("/api/pack.zip");
  if (resp.status === 404) return null;
  if (!resp.ok) throw new Error(`pack.zip HTTP ${resp.status}`);
  return resp.arrayBuffer();
}

export function subscribeEvents(
  onEvent: (ev: WorkspaceEvent) => void,
  onStatus: (connected: boolean) => void,
): () => void {
  const es = new EventSource("/events");
  es.onopen = () => onStatus(true);
  es.onerror = () => onStatus(false);
  es.addEventListener("workspace", (msg) => {
    try {
      const parsed = JSON.parse((msg as MessageEvent).data) as WorkspaceEvent;
      onEvent(parsed);
    } catch {
      // ignore malformed event frame
    }
  });
  return () => {
    es.close();
    onStatus(false);
  };
}
