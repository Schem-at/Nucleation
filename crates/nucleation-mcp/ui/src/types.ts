export interface DaemonStatus {
  status: string;
  pid: number;
  version: string;
  installedVersion?: string;
  addr: string | null;
  url: string | null;
  mcpUrl: string | null;
  startedAtMs: number;
  uptimeMs: number;
  workDir: string | null;
  stateDir: string | null;
  exportsDir: string | null;
  libraryDir: string | null;
  logPath: string | null;
  workspaces: number;
  activeTasks: number;
  canShutdown: boolean;
}

export interface DaemonConfig {
  addr?: string | null;
  pack_path?: string | null;
  ui_dir?: string | null;
  exposure?: string | null;
  toolsets?: string[];
}

export interface DaemonConfigResponse {
  persistent: boolean;
  workDir: string | null;
  configPath: string | null;
  config: DaemonConfig;
}

export interface DaemonConfigSaveResponse {
  saved: boolean;
  restartRequired: boolean;
  configPath: string;
  config: DaemonConfig;
}

export interface UpdateCheckResponse {
  installed: string;
  latest: string;
  update_available: boolean;
  release_url?: string;
  asset?: string;
  asset_url?: string | null;
}

export interface WorkspaceBounds {
  min: [number, number, number];
  max: [number, number, number];
  size: [number, number, number];
}

export interface WorkspaceDependency {
  source_workspace?: string;
  sourceWorkspace?: string;
  source_snapshot?: string | null;
  sourceSnapshot?: string | null;
  source_revision?: number;
  embeddedRevision?: number;
  latestRevision?: number | null;
  stale?: boolean;
  instance_name?: string;
  instanceName?: string;
  origin: [number, number, number];
}

export interface WorkspaceSimSummary {
  loaded: boolean;
  dirty?: boolean;
  tick?: number;
  watches?: string[];
}

export interface WorkspaceSummary {
  id: string;
  panelVersions?: string[];
  kind: "hdl" | "schematic";
  revision: number;
  ownerAgent?: string | null;
  description?: string | null;
  createdAtMs: number;
  updatedAtMs: number;
  blocks: number;
  chunks: number;
  bounds: WorkspaceBounds | null;
  instances: string[];
  dependencies: WorkspaceDependency[];
  undoDepth: number;
  redoDepth: number;
  checkpoints: string[];
  sim: WorkspaceSimSummary;
}

export interface LineageResponse {
  workspace: string;
  revision: number;
  dependsOn: Array<{
    sourceWorkspace: string;
    sourceSnapshot: string | null;
    embeddedRevision: number;
    latestRevision: number | null;
    stale: boolean;
    instanceName: string;
    origin: [number, number, number];
  }>;
  usedBy: Array<{
    targetWorkspace: string;
    instanceName: string;
    embeddedRevision: number;
    stale: boolean;
    origin: [number, number, number];
  }>;
}

export interface BlockPatchEntry {
  x: number;
  y: number;
  z: number;
  name: string | null;
  properties?: Record<string, string>;
}

export interface ChunkIndexEntry {
  chunk: [number, number, number];
  blocks: number;
  hash: string;
}

export interface ChunksIndexResponse {
  workspace: string;
  revision: number;
  liveSim: boolean;
  chunkCount: number;
  totalBlocks: number;
  chunks: ChunkIndexEntry[];
}

export interface ChunkBlocksResponse {
  workspace: string;
  revision: number;
  chunk: [number, number, number];
  count: number;
  blocks: BlockPatchEntry[];
}

export interface ToolCallRecord {
  id: number;
  timestamp_ms: number;
  agent_id: string;
  session_id?: string | null;
  workspace?: string | null;
  tool: string;
  op?: string | null;
  duration_ms: number;
  ok: boolean;
  error?: string | null;
  rev_before?: number | null;
  rev_after?: number | null;
  blocks_after?: number | null;
  dirty_chunks: number;
}

export interface ProjectNote {
  id: number;
  timestamp_ms: number;
  workspace: string;
  author: string;
  topic: string;
  status?: string | null;
  snapshot?: string | null;
  body: string;
  meta?: unknown;
}

export interface ServerStats {
  uptimeMs: number;
  workspacesCount: number;
  totalBlocksInMemory: number;
  totalChunksInMemory: number;
  notesCount: number;
  toolCalls: {
    total: number;
    errors: number;
    avgDurationMs: number;
    byTool: Record<string, number>;
    byOp: Record<string, number>;
    byWorkspace: Record<string, { calls: number; errors: number }>;
  };
  agents: Array<{
    agentId: string;
    calls: number;
    errors: number;
    lastWorkspace: string | null;
    lastActiveMs: number;
  }>;
  workspaces: WorkspaceSummary[];
}

export type WorkspaceEvent =
  | { event: "workspace_created"; id: string; kind: "hdl" | "schematic" }
  | { event: "workspace_closed"; id: string }
  | {
      event: "mutated";
      id: string;
      rev: number;
      op: string;
      blocks: number;
      dirty_chunks: [number, number, number][];
      changed_blocks: number;
    }
  | {
      event: "blocks_delta";
      id: string;
      rev: number;
      op: string;
      source: "edit" | "sim" | string;
      blocks: number;
      changed_blocks: number;
      dirty_chunks: [number, number, number][];
      truncated: boolean;
      set_blocks?: BlockPatchEntry[];
    }
  | {
      event: "sim_stepped";
      id: string;
      tick: number;
      watches: Record<string, { value: number; hex: string; width: number }>;
      changed_blocks: number;
      dirty_chunks: [number, number, number][];
    }
  | { event: "snapshot_restored"; id: string; rev: number; label: string }
  | { event: "tool_call_completed"; record: ToolCallRecord }
  | { event: "note_posted"; note: ProjectNote };

export interface BlockProbeResult {
  pos: [number, number, number];
  live: boolean;
  state: string;
  power?: number;
  powered?: boolean;
  lit?: boolean;
  bit?: boolean;
  net?: string | null;
}

export interface DrcIssue {
  pos: [number, number, number];
  kind: string;
  detail: string;
}

export interface DrcResponse {
  workspace: string;
  clean: boolean;
  issueCount: number;
  issues: DrcIssue[];
  pins: {
    inputs: Record<string, [number, number, number][]>;
    outputs: Record<string, [number, number, number][]>;
  };
}

export interface WorkspaceImportResponse {
  id: string;
  kind: "hdl" | "schematic" | string;
  blocks: number;
  bounds: WorkspaceBounds | null;
}
