/// <reference types="vite/client" />
import busPanel from "../../../examples/panels/bus.js?raw";
import orbitPanel from "../../../examples/panels/orbit.js?raw";
import { useState } from "react";
import { createWorkspace, execScript, postNote, runSdf } from "../api";
import type { ProjectNote, ServerStats, ToolCallRecord, WorkspaceSummary } from "../types";

export type DockTab = "history" | "stats" | "notes" | "playground";

interface InspectorDockProps {
  activeTab?: DockTab;
  onTabChange?: (tab: DockTab) => void;
  collapsed: boolean;
  onToggleCollapsed: () => void;
  history: ToolCallRecord[];
  stats: ServerStats | null;
  notes: ProjectNote[];
  workspaces: WorkspaceSummary[];
  selectedWorkspaceId: string | null;
  onSelectWorkspace: (id: string) => void;
  onWorkspaceMutated: (id: string) => Promise<void>;
}

const SDF_PRESET_ISLAND = `max(
  y - (4 + 4.5 * fbm(vec3(x, 0, z), 0.06, 42, 4) - 0.018 * (x * x + z * z)),
  -y - (10 - 0.025 * (x * x + z * z) + 2.5 * fbm(p, 0.09, 7, 3))
)`;

const JS_PRESET_TORUS = `// Sculpted flame-gradient torus via native BuildingTool
const res = nuc.building.shape({
  shape: "torus",
  center: [0, 12, 0],
  major_radius: 12,
  minor_radius: 3.2,
  brush: {
    kind: "gradient",
    from: [-12, 8, 0],
    to: [12, 16, 0],
    from_rgb: [217, 72, 22],
    to_rgb: [255, 214, 102]
  }
});
return { blocks: res.blocks, bounds: res.bounds };`;

const JS_PRESET_XOR = `// Register a dynamic N-bit XOR generator, instantiate 8-bit XOR, check DRC & simulate 0x5A ^ 0x3C = 0x66
nuc.hdl.register_generator({
  name: "xor_unit",
  description: "N-bit 2Y-pitch comparator-subtract XOR",
  code: \`
    const width = params.width || 8;
    const cells = [], a = [], b = [], yPins = [];
    const put = (x, y, z, st) => cells.push(cell(x, y, z, st));
    const onGlass = (x, y, z, st) => { put(x, y - 1, z, "minecraft:glass"); put(x, y, z, st); };
    const DUST = "minecraft:redstone_wire[east=none,north=none,power=0,south=none,west=none]";
    for (let i = 0; i < width; i++) {
      const y = 2 * i + 1;
      onGlass(0, y, 0, "minecraft:lever[face=floor,facing=east,powered=false]");
      onGlass(1, y, 0, "minecraft:repeater[facing=west,delay=1,locked=false,powered=false]");
      for (let x = 2; x <= 6; x++) onGlass(x, y, 0, DUST);
      onGlass(7, y, 0, "minecraft:repeater[facing=west,delay=1,locked=false,powered=false]");
      onGlass(8, y, 0, "minecraft:comparator[facing=west,mode=subtract,powered=false]");
      onGlass(9, y, 0, DUST);
      onGlass(0, y, 6, "minecraft:lever[face=floor,facing=east,powered=false]");
      onGlass(1, y, 6, "minecraft:repeater[facing=west,delay=1,locked=false,powered=false]");
      for (let x = 2; x <= 6; x++) onGlass(x, y, 6, DUST);
      onGlass(7, y, 6, "minecraft:repeater[facing=west,delay=1,locked=false,powered=false]");
      onGlass(8, y, 6, "minecraft:comparator[facing=west,mode=subtract,powered=false]");
      onGlass(9, y, 6, DUST);
      onGlass(2, y, 1, "minecraft:repeater[facing=north,delay=1,locked=false,powered=false]");
      put(2, y, 2, "minecraft:orange_concrete");
      put(3, y, 2, "minecraft:redstone_wall_torch[facing=east,lit=true]");
      onGlass(4, y, 2, DUST);
      onGlass(2, y, 5, "minecraft:repeater[facing=south,delay=1,locked=false,powered=false]");
      put(2, y, 4, "minecraft:orange_concrete");
      put(3, y, 4, "minecraft:redstone_wall_torch[facing=east,lit=true]");
      onGlass(4, y, 4, DUST);
      onGlass(4, y, 3, DUST);
      onGlass(5, y, 3, "minecraft:repeater[facing=west,delay=1,locked=false,powered=false]");
      put(6, y, 3, "minecraft:orange_concrete");
      put(7, y, 3, "minecraft:redstone_wall_torch[facing=east,lit=true]");
      onGlass(8, y, 3, DUST);
      onGlass(8, y, 2, DUST);
      onGlass(8, y, 1, "minecraft:repeater[facing=south,delay=1,locked=false,powered=false]");
      onGlass(8, y, 4, DUST);
      onGlass(8, y, 5, "minecraft:repeater[facing=north,delay=1,locked=false,powered=false]");
      for (let z = 0; z <= 6; z++) onGlass(10, y, z, DUST);
      onGlass(11, y, 0, "minecraft:repeater[facing=west,delay=1,locked=false,powered=false]");
      onGlass(12, y, 0, DUST);
      a.push([0, y, 0]); b.push([0, y, 6]); yPins.push([12, y, 0]);
    }
    return { cells, inputs: { a, b }, outputs: { y: yPins } };
  \`
});
const xor = nuc.hdl.generate({ generator: "xor_unit", name: "xor8", params: { width: 8 }, origin: [0, 0, 0] });
const drc = nuc.hdl.drc({});
nuc.sim.load({ settle_ticks: 80 });
nuc.sim.watch({ name: "a", pins: xor.inputs.a });
nuc.sim.watch({ name: "b", pins: xor.inputs.b });
nuc.sim.watch({ name: "y", pins: xor.outputs.y });
nuc.sim.set_bus({ pins: xor.inputs.a, value: 0x5A, settle_ticks: 40 });
nuc.sim.set_bus({ pins: xor.inputs.b, value: 0x3C, settle_ticks: 80 });
const out = nuc.sim.read_bus({ pins: xor.outputs.y });
return { drcClean: drc.clean, xor: out.value, hex: out.hex };`;

const JS_PRESET_DATALOOP = `// Data-driven 8-bit RepeaterLatch + XOR closed feedback dataloop, DRC check, and live mc-tick run
nuc.hdl.register_generator({
  name: "repeater_latch",
  description: "N-bit 2Y-pitch repeater-lock latch",
  code: \`
    const width = params.width || 8;
    const cells = [], d = [], q = [];
    const put = (x, y, z, st) => cells.push(cell(x, y, z, st));
    const onGlass = (x, y, z, st) => { put(x, y - 1, z, "minecraft:glass"); put(x, y, z, st); };
    for (let i = 0; i < width; i++) {
      const y = 2 * i + 1;
      onGlass(0, y, 0, "minecraft:lever[face=floor,facing=east,powered=false]");
      onGlass(1, y, 0, "minecraft:repeater[facing=west,delay=4,locked=false,powered=false]");
      onGlass(2, y, 0, "minecraft:redstone_wire[east=side,north=none,power=0,south=none,west=side]");
      onGlass(3, y, 0, "minecraft:repeater[facing=west,delay=4,locked=false,powered=false]");
      onGlass(4, y, 0, "minecraft:repeater[facing=west,delay=1,locked=false,powered=false]");
      onGlass(5, y, 0, "minecraft:redstone_wire[east=side,north=none,power=0,south=none,west=side]");
      onGlass(4, y, 1, "minecraft:repeater[facing=south,delay=1,locked=false,powered=false]");
      d.push([0, y, 0]); q.push([5, y, 0]);
    }
    onGlass(0, 1, 2, "minecraft:lever[face=floor,facing=east,powered=false]");
    onGlass(1, 1, 2, "minecraft:repeater[facing=west,delay=1,locked=false,powered=false]");
    put(2, 1, 2, "minecraft:orange_concrete");
    put(3, 1, 2, "minecraft:redstone_wall_torch[facing=east,lit=true]");
    for (let i = 0; i < width; i++) {
      const y = 2 * i + 1;
      put(4, y - 1, 2, i === 0 ? "minecraft:glass" : "minecraft:glowstone");
      put(4, y, 2, "minecraft:redstone_wire[east=none,north=side,power=0,south=side,west=none]");
      if (i + 1 < width) {
        put(4, y, 3, "minecraft:glowstone");
        put(4, y + 1, 3, "minecraft:redstone_wire[east=none,north=side,power=0,south=side,west=none]");
      }
    }
    return { cells, inputs: { d, en: [[0, 1, 2]] }, outputs: { q } };
  \`
});
nuc.hdl.register_generator({
  name: "xor_unit",
  description: "N-bit 2Y-pitch comparator-subtract XOR",
  code: \`
    const width = params.width || 8;
    const cells = [], a = [], b = [], yPins = [];
    const put = (x, y, z, st) => cells.push(cell(x, y, z, st));
    const onGlass = (x, y, z, st) => { put(x, y - 1, z, "minecraft:glass"); put(x, y, z, st); };
    const DUST = "minecraft:redstone_wire[east=none,north=none,power=0,south=none,west=none]";
    for (let i = 0; i < width; i++) {
      const y = 2 * i + 1;
      onGlass(0, y, 0, "minecraft:lever[face=floor,facing=east,powered=false]");
      onGlass(1, y, 0, "minecraft:repeater[facing=west,delay=1,locked=false,powered=false]");
      for (let x = 2; x <= 6; x++) onGlass(x, y, 0, DUST);
      onGlass(7, y, 0, "minecraft:repeater[facing=west,delay=1,locked=false,powered=false]");
      onGlass(8, y, 0, "minecraft:comparator[facing=west,mode=subtract,powered=false]");
      onGlass(9, y, 0, DUST);
      onGlass(0, y, 6, "minecraft:lever[face=floor,facing=east,powered=false]");
      onGlass(1, y, 6, "minecraft:repeater[facing=west,delay=1,locked=false,powered=false]");
      for (let x = 2; x <= 6; x++) onGlass(x, y, 6, DUST);
      onGlass(7, y, 6, "minecraft:repeater[facing=west,delay=1,locked=false,powered=false]");
      onGlass(8, y, 6, "minecraft:comparator[facing=west,mode=subtract,powered=false]");
      onGlass(9, y, 6, DUST);
      onGlass(2, y, 1, "minecraft:repeater[facing=north,delay=1,locked=false,powered=false]");
      put(2, y, 2, "minecraft:orange_concrete");
      put(3, y, 2, "minecraft:redstone_wall_torch[facing=east,lit=true]");
      onGlass(4, y, 2, DUST);
      onGlass(2, y, 5, "minecraft:repeater[facing=south,delay=1,locked=false,powered=false]");
      put(2, y, 4, "minecraft:orange_concrete");
      put(3, y, 4, "minecraft:redstone_wall_torch[facing=east,lit=true]");
      onGlass(4, y, 4, DUST);
      onGlass(4, y, 3, DUST);
      onGlass(5, y, 3, "minecraft:repeater[facing=west,delay=1,locked=false,powered=false]");
      put(6, y, 3, "minecraft:orange_concrete");
      put(7, y, 3, "minecraft:redstone_wall_torch[facing=east,lit=true]");
      onGlass(8, y, 3, DUST);
      onGlass(8, y, 2, DUST);
      onGlass(8, y, 1, "minecraft:repeater[facing=south,delay=1,locked=false,powered=false]");
      onGlass(8, y, 4, DUST);
      onGlass(8, y, 5, "minecraft:repeater[facing=north,delay=1,locked=false,powered=false]");
      for (let z = 0; z <= 6; z++) onGlass(10, y, z, DUST);
      onGlass(11, y, 0, "minecraft:repeater[facing=west,delay=1,locked=false,powered=false]");
      onGlass(12, y, 0, DUST);
      a.push([0, y, 0]); b.push([0, y, 6]); yPins.push([12, y, 0]);
    }
    return { cells, inputs: { a, b }, outputs: { y: yPins } };
  \`
});

const reg = nuc.hdl.generate({ generator: "repeater_latch", name: "acc", params: { width: 8 }, origin: [0, 0, 0] });
const xor = nuc.hdl.generate({ generator: "xor_unit", name: "alu", params: { width: 8 }, origin: [10, 0, 0] });
nuc.hdl.route_bus({ prefix: "q_to_a", from: reg.outputs.q, to: xor.inputs.a, x_stub_out: 2 });
nuc.hdl.route_bus({ prefix: "y_to_d", from: xor.outputs.y, to: reg.inputs.d, z_lane: -4, x_stub_out: 2, x_stub_in: -3 });

const drc = nuc.hdl.drc({});
nuc.sim.load({ settle_ticks: 120 });
nuc.sim.watch({ name: "acc", pins: reg.outputs.q });

const masks = [0x55, 0x33, 0x0F];
const sequence = [];
for (const m of masks) {
  nuc.sim.set_bus({ pins: xor.inputs.b, value: m, settle_ticks: 80 });
  nuc.sim.poke({ pos: reg.inputs.en[0], action: "use" });
  nuc.sim.step({ ticks: 8 });
  nuc.sim.poke({ pos: reg.inputs.en[0], action: "use" });
  nuc.sim.step({ ticks: 80 });
  sequence.push(nuc.sim.read_bus({ pins: reg.outputs.q }).hex);
}
return { drcClean: drc.clean, issues: drc.crosstalk_pairs, sequence };`;

function fmtTime(ms: number): string {
  const d = new Date(ms);
  return d.toLocaleTimeString([], {
    hour12: false,
    hour: "2-digit",
    minute: "2-digit",
    second: "2-digit",
  });
}

function fmtUptime(ms: number): string {
  const s = Math.floor(ms / 1000);
  const m = Math.floor(s / 60);
  const h = Math.floor(m / 60);
  if (h > 0) return `${h}h ${m % 60}m`;
  if (m > 0) return `${m}m ${s % 60}s`;
  return `${s}s`;
}

export function InspectorDock({
  activeTab,
  onTabChange,
  collapsed,
  onToggleCollapsed,
  history,
  stats,
  notes,
  workspaces,
  selectedWorkspaceId,
  onSelectWorkspace,
  onWorkspaceMutated,
}: InspectorDockProps) {
  const [internalTab, setInternalTab] = useState<DockTab>("history");
  const tab = activeTab ?? internalTab;
  const setTab = (next: DockTab) => {
    setInternalTab(next);
    onTabChange?.(next);
  };
  const [agentFilter, setAgentFilter] = useState("");
  const [wsFilter, setWsFilter] = useState("");
  const [noteBody, setNoteBody] = useState("");
  const [noteTopic, setNoteTopic] = useState("contract");
  const [noteSending, setNoteSending] = useState(false);

  // Playground state
  const [newPanelWorkspace, setNewPanelWorkspace] = useState(false);
  const [pgMode, setPgMode] = useState<"sdf" | "exec">("sdf");
  const [pgCode, setPgCode] = useState(SDF_PRESET_ISLAND);
  const [pgHalfExtent, setPgHalfExtent] = useState(24);
  const [pgWaterLevel, setPgWaterLevel] = useState<string>("2");
  const [pgRunning, setPgRunning] = useState(false);
  const [pgOutput, setPgOutput] = useState<{ ok: boolean; text: string; ms: number } | null>(null);

  const uniqueAgents = Array.from(new Set(history.map((h) => h.agent_id))).sort();
  const filteredHistory = history.filter(
    (r) =>
      (!agentFilter || r.agent_id === agentFilter) &&
      (!wsFilter || r.workspace === wsFilter),
  );

  const toolEntries = stats
    ? Object.entries(stats.toolCalls.byTool).sort((a, b) => b[1] - a[1])
    : [];
  const maxToolCount = Math.max(1, ...toolEntries.map(([, c]) => c));

  async function submitNote(e: React.FormEvent) {
    e.preventDefault();
    if (!noteBody.trim()) return;
    setNoteSending(true);
    try {
      await postNote({
        workspace: selectedWorkspaceId ?? "*",
        author: "operator",
        topic: noteTopic,
        body: noteBody.trim(),
      });
      setNoteBody("");
    } finally {
      setNoteSending(false);
    }
  }

  async function runPlayground() {
    if (pgRunning || !pgCode.trim()) return;
    setPgRunning(true);
    const t0 = performance.now();
    try {
      let targetWs = selectedWorkspaceId;
      if (pgMode === "exec" && newPanelWorkspace) {
        targetWs = "panel-" + Date.now().toString(36);
        await createWorkspace(targetWs, "schematic", "Created from Studio Playground");
        setNewPanelWorkspace(false);
      } else if (!targetWs) {
        const autoId = pgMode === "sdf" ? "playground_sdf" : "playground_hdl";
        const kind = pgMode === "sdf" ? "schematic" : "hdl";
        if (!workspaces.some((w) => w.id === autoId)) {
          await createWorkspace(autoId, kind, "Created from Studio Playground");
        }
        targetWs = autoId;
      }

      let result: unknown;
      if (pgMode === "sdf") {
        const r = Math.max(8, Math.min(48, pgHalfExtent));
        const parsedWater = pgWaterLevel.trim() === "" ? null : Number(pgWaterLevel);
        result = await runSdf(targetWs, {
          expr: pgCode.trim(),
          bounds: { min: [-r, -14, -r], max: [r, 18, r] },
          layers: [
            { block: "minecraft:grass_block", depth: 1 },
            { block: "minecraft:dirt", depth: 2 },
            { block: "minecraft:stone", depth: 6 },
            { block: "minecraft:deepslate" },
          ],
          fluid:
            parsedWater !== null && Number.isFinite(parsedWater)
              ? { level: Math.round(parsedWater), block: "minecraft:water" }
              : undefined,
          clear: true,
        });
      } else {
        result = await execScript(targetWs, pgCode);
      }

      await onWorkspaceMutated(targetWs);
      setPgOutput({
        ok: true,
        text: JSON.stringify(result, null, 2),
        ms: Math.max(1, Math.round(performance.now() - t0)),
      });
    } catch (err) {
      setPgOutput({
        ok: false,
        text: err instanceof Error ? err.message : String(err),
        ms: Math.max(1, Math.round(performance.now() - t0)),
      });
    } finally {
      setPgRunning(false);
    }
  }

  return (
    <section className="nuc-dock">
      <div className="nuc-dock-bar">
        <div className="nuc-tabs">
          <button
            className={`nuc-tab ${tab === "history" && !collapsed ? "active" : ""}`}
            onClick={() => {
              setTab("history");
              if (collapsed) onToggleCollapsed();
            }}
          >
            <span className="nuc-tab-idx">01</span>
            HISTORY
            <span className="nuc-tag">{history.length}</span>
          </button>
          <button
            className={`nuc-tab ${tab === "stats" && !collapsed ? "active" : ""}`}
            onClick={() => {
              setTab("stats");
              if (collapsed) onToggleCollapsed();
            }}
          >
            <span className="nuc-tab-idx">02</span>
            TELEMETRY &amp; AGENTS
          </button>
          <button
            className={`nuc-tab ${tab === "notes" && !collapsed ? "active" : ""}`}
            onClick={() => {
              setTab("notes");
              if (collapsed) onToggleCollapsed();
            }}
          >
            <span className="nuc-tab-idx">03</span>
            COMMS BOARD
            <span className="nuc-tag">{notes.length}</span>
          </button>
          <button
            className={`nuc-tab ${tab === "playground" && !collapsed ? "active" : ""}`}
            onClick={() => {
              setTab("playground");
              if (collapsed) onToggleCollapsed();
            }}
          >
            <span className="nuc-tab-idx">04</span>
            PLAYGROUND
          </button>
        </div>

        <div style={{ display: "flex", alignItems: "center", gap: 6 }}>
          {!collapsed && tab === "history" && (
            <>
              <select
                className="nuc-input"
                value={agentFilter}
                onChange={(e) => setAgentFilter(e.target.value)}
              >
                <option value="">All agents</option>
                {uniqueAgents.map((a) => (
                  <option key={a} value={a}>
                    @{a}
                  </option>
                ))}
              </select>
              <select
                className="nuc-input"
                value={wsFilter}
                onChange={(e) => setWsFilter(e.target.value)}
              >
                <option value="">All workspaces</option>
                {workspaces.map((w) => (
                  <option key={w.id} value={w.id}>
                    {w.id}
                  </option>
                ))}
              </select>
            </>
          )}
          <button
            className="nuc-btn"
            style={{ height: 24, padding: "0 8px", fontSize: 10.5 }}
            onClick={onToggleCollapsed}
          >
            {collapsed ? "Expand ↑" : "Collapse ↓"}
          </button>
        </div>
      </div>

      {!collapsed && (
        <div className="nuc-dock-body">
          {tab === "history" && (
            <>
              <table className="nuc-table nuc-desktop-history-table">
                <thead>
                  <tr>
                    <th>Time</th>
                    <th>Agent</th>
                    <th>Workspace</th>
                    <th>Operation</th>
                    <th>Status</th>
                    <th>Rev</th>
                    <th>Chunks Δ</th>
                    <th style={{ textAlign: "right" }}>Latency</th>
                  </tr>
                </thead>
                <tbody>
                  {filteredHistory.length === 0 && (
                    <tr>
                      <td colSpan={8} style={{ color: "var(--faint)", padding: "18px 8px" }}>
                        No tool calls recorded yet.
                      </td>
                    </tr>
                  )}
                  {filteredHistory.map((r) => (
                    <tr key={r.id}>
                      <td style={{ color: "var(--faint)" }}>{fmtTime(r.timestamp_ms)}</td>
                      <td style={{ color: "var(--accent-ink)", fontWeight: 500 }}>@{r.agent_id}</td>
                      <td>
                        {r.workspace ? (
                          <button
                            className="nuc-btn"
                            style={{ height: 22, padding: "0 7px", fontSize: 11 }}
                            onClick={() => onSelectWorkspace(r.workspace!)}
                          >
                            {r.workspace}
                          </button>
                        ) : (
                          <span style={{ color: "var(--faint)" }}>—</span>
                        )}
                      </td>
                      <td>
                        <strong style={{ color: "var(--ink)", fontWeight: 600 }}>{r.tool}</strong>
                        {r.op && <span style={{ color: "var(--muted)" }}> · {r.op}</span>}
                        {r.error && (
                          <div style={{ color: "var(--negative)", fontSize: 10.5, marginTop: 2 }}>
                            {r.error}
                          </div>
                        )}
                      </td>
                      <td>
                        <span className={`nuc-tag ${r.ok ? "positive" : "negative"}`}>
                          {r.ok ? "OK" : "ERR"}
                        </span>
                      </td>
                      <td>
                        {r.rev_before != null && r.rev_after != null
                          ? r.rev_before === r.rev_after
                            ? `r${r.rev_after}`
                            : `r${r.rev_before}→r${r.rev_after}`
                          : "—"}
                      </td>
                      <td>
                        {r.dirty_chunks > 0 ? (
                          <span className="nuc-tag accent">{r.dirty_chunks} ch</span>
                        ) : (
                          "—"
                        )}
                      </td>
                      <td style={{ textAlign: "right", color: "var(--ink)" }}>{r.duration_ms} ms</td>
                    </tr>
                  ))}
                </tbody>
              </table>

              <div className="nuc-mobile-history-list">
                <div style={{ display: "grid", gridTemplateColumns: "1fr 1fr", gap: 6, marginBottom: 4 }}>
                  <select
                    className="nuc-input"
                    value={agentFilter}
                    onChange={(e) => setAgentFilter(e.target.value)}
                  >
                    <option value="">All agents</option>
                    {uniqueAgents.map((a) => (
                      <option key={a} value={a}>
                        @{a}
                      </option>
                    ))}
                  </select>
                  <select
                    className="nuc-input"
                    value={wsFilter}
                    onChange={(e) => setWsFilter(e.target.value)}
                  >
                    <option value="">All workspaces</option>
                    {workspaces.map((w) => (
                      <option key={w.id} value={w.id}>
                        {w.id}
                      </option>
                    ))}
                  </select>
                </div>
                {filteredHistory.length === 0 && (
                  <div style={{ color: "var(--faint)", padding: "14px 4px" }}>
                    No tool calls recorded yet.
                  </div>
                )}
                {filteredHistory.map((r) => (
                  <div key={r.id} className="nuc-history-card">
                    <div className="nuc-history-card-top">
                      <div>
                        <strong style={{ color: "var(--ink)" }}>{r.tool}</strong>
                        {r.op && <span style={{ color: "var(--muted)" }}> · {r.op}</span>}
                      </div>
                      <span className={`nuc-tag ${r.ok ? "positive" : "negative"}`}>
                        {r.ok ? `${r.duration_ms}ms` : "ERR"}
                      </span>
                    </div>
                    <div className="nuc-history-card-meta">
                      <span style={{ color: "var(--accent-ink)" }}>@{r.agent_id}</span>
                      {r.workspace && (
                        <button
                          className="nuc-btn"
                          style={{ height: 22, padding: "0 6px", fontSize: 10.5 }}
                          onClick={() => onSelectWorkspace(r.workspace!)}
                        >
                          {r.workspace}
                        </button>
                      )}
                      {r.dirty_chunks > 0 && <span className="nuc-tag accent">{r.dirty_chunks} ch</span>}
                      <span style={{ marginLeft: "auto", color: "var(--faint)" }}>
                        {fmtTime(r.timestamp_ms)}
                      </span>
                    </div>
                    {r.error && (
                      <div style={{ color: "var(--negative)", fontSize: 11, marginTop: 4 }}>{r.error}</div>
                    )}
                  </div>
                ))}
              </div>
            </>
          )}

          {tab === "stats" && stats && (
            <div>
              <div className="nuc-kpi-grid">
                <div className="nuc-kpi">
                  <div className="nuc-label">WORKSPACES</div>
                  <div className="nuc-kpi-val">{stats.workspacesCount}</div>
                </div>
                <div className="nuc-kpi">
                  <div className="nuc-label">BLOCKS IN RAM</div>
                  <div className="nuc-kpi-val">{stats.totalBlocksInMemory.toLocaleString()}</div>
                </div>
                <div className="nuc-kpi">
                  <div className="nuc-label">16³ CHUNKS</div>
                  <div className="nuc-kpi-val">{stats.totalChunksInMemory}</div>
                </div>
                <div className="nuc-kpi">
                  <div className="nuc-label">MCP CALLS</div>
                  <div className="nuc-kpi-val">
                    {stats.toolCalls.total}
                    {stats.toolCalls.errors > 0 && (
                      <span style={{ fontSize: 11, color: "var(--negative)", marginLeft: 6 }}>
                        ({stats.toolCalls.errors} err)
                      </span>
                    )}
                  </div>
                </div>
                <div className="nuc-kpi">
                  <div className="nuc-label">AVG LATENCY</div>
                  <div className="nuc-kpi-val">{stats.toolCalls.avgDurationMs.toFixed(1)} ms</div>
                </div>
                <div className="nuc-kpi">
                  <div className="nuc-label">UPTIME</div>
                  <div className="nuc-kpi-val">{fmtUptime(stats.uptimeMs)}</div>
                </div>
              </div>

              <div className="nuc-stats-cols">
                <div>
                  <div className="nuc-label" style={{ marginBottom: 6 }}>
                    ACTIVE AGENTS ({stats.agents.length})
                  </div>
                  <table className="nuc-table">
                    <thead>
                      <tr>
                        <th>Agent</th>
                        <th>Calls</th>
                        <th>Errors</th>
                        <th>Last Workspace</th>
                      </tr>
                    </thead>
                    <tbody>
                      {stats.agents.map((a) => (
                        <tr key={a.agentId}>
                          <td style={{ color: "var(--accent-ink)", fontWeight: 600 }}>@{a.agentId}</td>
                          <td style={{ color: "var(--ink)" }}>{a.calls}</td>
                          <td style={{ color: a.errors > 0 ? "var(--negative)" : "var(--faint)" }}>
                            {a.errors}
                          </td>
                          <td>{a.lastWorkspace ?? "—"}</td>
                        </tr>
                      ))}
                    </tbody>
                  </table>
                </div>

                <div>
                  <div className="nuc-label" style={{ marginBottom: 6 }}>
                    TOOL DISTRIBUTION
                  </div>
                  {toolEntries.map(([tool, count]) => (
                    <div key={tool} className="nuc-bar-row">
                      <span style={{ color: "var(--ink)", overflow: "hidden", textOverflow: "ellipsis" }}>
                        {tool}
                      </span>
                      <div className="nuc-bar-track">
                        <div
                          className="nuc-bar-fill"
                          style={{ width: `${Math.round((count / maxToolCount) * 100)}%` }}
                        />
                      </div>
                      <span style={{ textAlign: "right", color: "var(--muted)" }}>{count}</span>
                    </div>
                  ))}
                </div>
              </div>
            </div>
          )}

          {tab === "notes" && (
            <div className="nuc-notes-grid">
              <div style={{ overflowY: "auto" }}>
                {notes.length === 0 && (
                  <div style={{ color: "var(--faint)", padding: "12px 4px" }}>
                    No cross-project notes yet. Agents coordinate pin contracts and snapshots via{" "}
                    <code>collab.post_note</code>.
                  </div>
                )}
                {notes.map((n) => (
                  <div key={n.id} className="nuc-note-card">
                    <div
                      style={{
                        display: "flex",
                        alignItems: "center",
                        justifyContent: "space-between",
                        gap: 8,
                      }}
                    >
                      <div style={{ display: "flex", alignItems: "center", gap: 6, flexWrap: "wrap" }}>
                        <span style={{ color: "var(--accent-ink)", fontWeight: 600 }}>@{n.author}</span>
                        <button
                          className="nuc-btn"
                          style={{ height: 20, padding: "0 6px", fontSize: 10.5 }}
                          onClick={() => n.workspace !== "*" && onSelectWorkspace(n.workspace)}
                        >
                          {n.workspace}
                        </button>
                        <span className="nuc-tag accent">{n.topic}</span>
                        {n.status && (
                          <span
                            className={`nuc-tag ${
                              n.status === "verified" ? "positive" : "amber"
                            }`}
                          >
                            {n.status}
                          </span>
                        )}
                        {n.snapshot && <span className="nuc-tag">@{n.snapshot}</span>}
                      </div>
                      <span style={{ fontSize: 10.5, color: "var(--faint)" }}>
                        {fmtTime(n.timestamp_ms)}
                      </span>
                    </div>
                    <div className="nuc-note-body">{n.body}</div>
                  </div>
                ))}
              </div>

              <form className="nuc-note-composer" onSubmit={submitNote}>
                <div className="nuc-label">POST TO {selectedWorkspaceId ?? "GLOBAL"}</div>
                <select
                  className="nuc-input"
                  value={noteTopic}
                  onChange={(e) => setNoteTopic(e.target.value)}
                >
                  <option value="contract">contract</option>
                  <option value="ready">ready</option>
                  <option value="request">request</option>
                  <option value="status">status</option>
                </select>
                <textarea
                  className="nuc-input"
                  rows={3}
                  style={{ fontFamily: "var(--font-sans)", resize: "vertical" }}
                  placeholder="Share pin layout, request a change, or coordinate across agents..."
                  value={noteBody}
                  onChange={(e) => setNoteBody(e.target.value)}
                />
                <button
                  className="nuc-btn solid"
                  type="submit"
                  disabled={noteSending || !noteBody.trim()}
                >
                  {noteSending ? "Posting…" : "Post Note"}
                </button>
              </form>
            </div>
          )}

          {tab === "playground" && (
            <div className="nuc-pg-grid">
              <div className="nuc-pg-editor-col">
                <div className="nuc-pg-toolbar">
                  <div className="nuc-seg" role="group" aria-label="Playground mode">
                    <button
                      type="button"
                      className={`nuc-seg-btn ${pgMode === "sdf" ? "active" : ""}`}
                      onClick={() => setPgMode("sdf")}
                    >
                      SDF EXPR
                    </button>
                    <button
                      type="button"
                      className={`nuc-seg-btn ${pgMode === "exec" ? "active" : ""}`}
                      onClick={() => setPgMode("exec")}
                    >
                      JS EXEC
                    </button>
                  </div>

                  <button
                    type="button"
                    className="nuc-btn"
                    style={{ height: 24, fontSize: 10.5 }}
                    onClick={() => {
                      setPgMode("sdf");
                      setPgCode(SDF_PRESET_ISLAND);
                    }}
                  >
                    Island
                  </button>
                  <button
                    type="button"
                    className="nuc-btn"
                    style={{ height: 24, fontSize: 10.5 }}
                    onClick={() => {
                      setPgMode("exec");
                      setNewPanelWorkspace(false);
                      setPgCode(JS_PRESET_TORUS);
                    }}
                  >
                    Torus
                  </button>
                  <button
                    type="button"
                    className="nuc-btn"
                    style={{ height: 24, fontSize: 10.5 }}
                    onClick={() => {
                      setPgMode("exec");
                      setNewPanelWorkspace(false);
                      setPgCode(JS_PRESET_XOR);
                    }}
                  >
                    8-bit XOR
                  </button>
                  <button
                    type="button"
                    className="nuc-btn"
                    style={{ height: 24, fontSize: 10.5 }}
                    onClick={() => {
                      setPgMode("exec");
                      setNewPanelWorkspace(false);
                      setPgCode(JS_PRESET_DATALOOP);
                    }}
                  >
                    Dataloop
                  </button>

                  {[["Bus UI", busPanel], ["Orbit UI", orbitPanel]].map(([label, source]) => (
                    <button key={label} type="button" className="nuc-btn"
                      title="Load a controls example in the editor"
                      style={{ height: 24, fontSize: 10.5 }}
                      onClick={() => {
                        setPgMode("exec");
                        setPgCode(source);
                        setNewPanelWorkspace(true);
                      }}>
                      {label}
                    </button>
                  ))}

                  {pgMode === "sdf" && (
                    <>
                      <label className="nuc-pg-mini-field">
                        <span>R</span>
                        <input
                          type="number"
                          className="nuc-input"
                          style={{ width: 52, padding: "2px 6px" }}
                          min={8}
                          max={48}
                          value={pgHalfExtent}
                          onChange={(e) => setPgHalfExtent(Number(e.target.value) || 24)}
                        />
                      </label>
                      <label className="nuc-pg-mini-field">
                        <span>Water Y</span>
                        <input
                          type="text"
                          className="nuc-input"
                          style={{ width: 46, padding: "2px 6px" }}
                          placeholder="off"
                          value={pgWaterLevel}
                          onChange={(e) => setPgWaterLevel(e.target.value)}
                        />
                      </label>
                    </>
                  )}

                  {pgMode === "exec" && (
                    <label className="nuc-pg-mini-field">
                      <input type="checkbox" checked={newPanelWorkspace}
                        onChange={(e) => setNewPanelWorkspace(e.target.checked)} />
                      New schematic
                    </label>
                  )}
                  {!(pgMode === "exec" && newPanelWorkspace) && (
                    <span className="nuc-tag" style={{ marginLeft: "auto" }}>
                      ws: {selectedWorkspaceId ?? (pgMode === "sdf" ? "playground_sdf" : "playground_hdl")}
                    </span>
                  )}
                  <button
                    type="button"
                    className="nuc-btn solid"
                    style={{ height: 26 }}
                    disabled={pgRunning}
                    title="Run (Cmd/Ctrl + Enter)"
                    onClick={() => void runPlayground()}
                  >
                    {pgRunning ? "Running…" : "Run ⌘↵"}
                  </button>
                </div>

                <textarea
                  className="nuc-input nuc-pg-textarea"
                  spellCheck={false}
                  value={pgCode}
                  onChange={(e) => setPgCode(e.target.value)}
                  onKeyDown={(e) => {
                    if ((e.metaKey || e.ctrlKey) && e.key === "Enter") {
                      e.preventDefault();
                      void runPlayground();
                    }
                  }}
                />
              </div>

              <div className="nuc-pg-out-col">
                <div className="nuc-pg-out-head">
                  <span className="nuc-label">RESULT</span>
                  {pgOutput && (
                    <span className={`nuc-tag ${pgOutput.ok ? "positive" : "negative"}`}>
                      {pgOutput.ok ? "OK" : "ERR"} · {pgOutput.ms}ms
                    </span>
                  )}
                </div>
                <pre className={`nuc-pg-pre ${pgOutput && !pgOutput.ok ? "err" : ""}`}>
                  {pgOutput
                    ? pgOutput.text
                    : "Run an SDF expression or QuickJS `nuc.*` script.\nChanges stream live into the 3D stage above."}
                </pre>
              </div>
            </div>
          )}
        </div>
      )}
    </section>
  );
}
