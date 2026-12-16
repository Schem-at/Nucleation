# `nucleation-mcp`

Interactive **MCP 2026-07-28** server & progressive live 3D studio for Nucleation (Redstone HDL, `mc-tick` simulation, SDF worldgen, parametric shapes/brushes, mesh voxelization, multi-agent composition, and `@openschematic/renderer` live streaming).

## Features
- **100% Data-Driven Redstone HDL:** Register dynamic procedural JS tile generators (`hdl.register_generator` / `hdl.generate`), place arbitrary inline block tiles or schematic files on disk (`hdl.place_tile`), route 3D buses (`hdl.route_bus`, `hdl.route_path`, `hdl.glow_riser_up`, `hdl.spiral_drop_down`), compose workspaces (`hdl.export_port`, `hdl.place_workspace`, `hdl.sync_workspace`), and verify with 3D crosstalk DRC (`hdl.drc`) and `TimingBudget` (`hdl.timing`).
- **Code Execution with MCP (`exec`):** Sandboxed QuickJS runtime (`rquickjs`) bound directly to `nuc.hdl.*`, `nuc.sim.*`, `nuc.sdf.*`, `nuc.building.*`, `nuc.voxelize.*`, `nuc.schematic.*`, `nuc.collab.*`, `nuc.export.*`, `nuc.render.*`, `nuc.blockpedia.*` with atomic rollback on error.
- **Skills over MCP (`io.modelcontextprotocol/skills`, SEP-2640)** & **Async MCP Tasks (`io.modelcontextprotocol/tasks`, 2026 GA)**.
- **Dual Exposure:** `--exposure compact` (8 lean tools + progressive `catalog` discovery) or `--exposure flat` (ideal for `openai/mcpfs`).
- **Workspace Persistence (`--state-dir`):** Atomically saves workspaces, dynamic JS generators, HDL boards, schematics, named checkpoints, cross-workspace dependencies, and coordination notes to `<state-dir>/session.json` and automatically restores them on restart.
- **Progressive Live 3D Web UI (`@openschematic/renderer`):** Streams 16×16×16 chunk deltas over SSE `/events` directly into `SchematicViewer.applySimulationDiff`, with interactive `mc-tick` stepping, 3D block picking/poking, checkpoint time-scrubbing, cross-project lineage sync, DRC inspection, schematic/mesh import & export, and a live JS/SDF playground.

## Quickstart

### 1. Streamable HTTP + Progressive Live Studio UI (Port `2565`)
```sh
cargo run -p nucleation-mcp --release -- --http 0.0.0.0:2565 \
  --state-dir ~/.nucleation-mcp-state \
  --pack /path/to/minecraft/pack.zip
```
You can also set `NUCLEATION_MCP_STATE_DIR` (fallback when `--state-dir` is omitted) and `NUCLEATION_RESOURCE_PACK` (fallback when `--pack` is omitted).

### HTTP Workbench & Streaming Endpoints
- **Studio UI (desktop & mobile):** `GET http://127.0.0.1:2565/`
- **MCP Streamable HTTP endpoint:** `POST/GET/DELETE http://127.0.0.1:2565/mcp` (pass `X-Agent-Id: <name>` to tag multi-agent calls)
- **Live SSE event stream:** `GET http://127.0.0.1:2565/events`
- **Health & state summary:** `GET http://127.0.0.1:2565/health`
- **Export schematic (`.schem` / `.litematic`):** `GET /api/workspaces/{id}/export?format=schem|litematic&live=0|1`
  - Returns `application/octet-stream` with `Content-Disposition: attachment; filename="{id}.{ext}"`.
- **Import schematic or 3D mesh:** `POST /api/workspaces/import?name={name}&format={ext}&resolution={res}`
  - Raw request body up to 64 MB; supports `.schem`, `.litematic`, `.schematic`, `.nbt` (direct load) and `.glb`, `.gltf`, `.obj` (voxelized at `resolution`, default `48`).
  - Emits `workspace_created` + `blocks_delta` SSE events and returns `{ id, kind, blocks, bounds }`.
- **HDL Crosstalk DRC & pin map:** `GET /api/workspaces/{id}/drc`
  - Returns `{ workspace, clean, issueCount, issues: [{ pos, kind, detail }], pins: { inputs, outputs } }`.
- **Isometric PNG screenshot:** `GET /api/workspaces/{id}/screenshot?width=800&height=600&live=0|1`
  - Returns `image/png` (requires the `render` feature; returns HTTP 501 JSON when compiled without `render`). Also discoverable by MCP agents via `render.screenshot`.

## Client Setup One-Liners

### Claude Code
Shared multi-agent HTTP server:
```sh
claude mcp add --transport http nucleation http://127.0.0.1:2565/mcp
```
Or standalone stdio with persistent state:
```sh
claude mcp add nucleation -- cargo run -q -p nucleation-mcp --manifest-path /path/to/Nucleation-ticksim/Cargo.toml -- --state-dir ~/.nucleation-mcp-state
```

### Codex (`~/.codex/config.toml`)
```sh
codex mcp add nucleation --url http://127.0.0.1:2565/mcp
```
Or paste into `~/.codex/config.toml` (with explicit agent attribution):
```toml
[mcp_servers.nucleation]
url = "http://127.0.0.1:2565/mcp"
http_headers = { "X-Agent-Id" = "codex" }
```

### Antigravity (`~/.gemini/antigravity/mcp_config.json`)
```json
{
  "mcpServers": {
    "nucleation": {
      "serverUrl": "http://127.0.0.1:2565/mcp",
      "headers": { "X-Agent-Id": "antigravity" }
    }
  }
}
```
(For standalone stdio in Antigravity, set `"command": "cargo"` and `"args": ["run", "-q", "-p", "nucleation-mcp", "--manifest-path", "/path/to/Nucleation-ticksim/Cargo.toml", "--", "--state-dir", "/path/to/state"]`.)

## Rebuilding the Studio UI
```sh
cd crates/nucleation-mcp/ui
npm install
npm run build
```
The Rust HTTP server auto-detects `crates/nucleation-mcp/ui/dist` (or pass `--ui-dir <PATH>`).
