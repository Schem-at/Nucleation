<div align="center">

# `nucleation-mcp`

**An MCP 2026-07-28 server and live 3D Studio for Nucleation.**<br>
Agents build, route, simulate and export schematics while you watch the same workspace in the browser.

[Install](#install--uninstall-macos-linux-windows) · [Quickstart](#quickstart) · [Client setup](#client-setup-one-liners) · [Endpoints](#http-workbench--streaming-endpoints) · [Building tools](#smooth-building-tools) · [Scenes and exports](#static-scenes-and-textured-exports)

<img src="../../docs/media/studio-scene.png" width="900" alt="The Studio showing a ringed planet beside sliders for its radius, rings and tilt">

<sub>The Studio with <a href="examples/panels/orbit.js"><code>orbit.js</code></a> loaded. The panel on the right was defined by the script.</sub>

</div>

```mermaid
flowchart LR
  A["Claude Code, Codex, Antigravity"] -- "MCP: stdio or HTTP /mcp" --> S["nucleation-mcp"]
  B["Studio in the browser"] -- "HTTP + SSE /events" --> S
  S --> W["Workspaces: schematic, HDL board, simulation"]
  W --> F[".schem, .litematic, .glb, .usdz"]
```

## What it looks like

### Drive hardware from a panel

[`byte-stack.js`](examples/hdl/byte-stack.js) routes a 32-bit bus, then publishes switches for each byte. **Drive word** runs the circuit in `mc-tick` and reports the tick the word arrived.

<p align="center">
<img src="../../docs/media/studio-bus.png" width="900" alt="The Studio driving a 32-bit redstone bus, with byte switches and a readback">
<br><sub>All 32 bits arrive together, six game ticks after the levers move.</sub>
</p>

### Build with the whole library

The `nuc.*` tools cover SDFs, voxelizing, recoloring, repeat detection and more.

<p align="center">
<img src="../../docs/media/core-pillars.png" width="860" alt="An SDF Mandelbulb, a voxelized duck, a recolored torus knot and an extended viaduct">
<br><sub>Rendered with the same engine the server uses.</sub>
</p>

## Features
- **[Workspace controls](examples/panels/README.md)** let agents define custom Studio panels with `nuc.ui.define`. Use bit editors, sliders, selectors and presets to drive mc-tick or rebuild a scene object. Try the [lamp bench](examples/panels/bus.js) and [orbital workshop](examples/panels/orbit.js) in the Playground.
- **Physical layout and timing.** Preview a macro netlist with `hdl.plan_layout` and install the winning candidate on an empty board with `hdl.apply_layout`. Use `hdl.plan_bus` to inspect delay, skew and detours before `hdl.route_bus`. Use `hdl.vertical_bus` for matched glass rises and spiral drops. The [32-bit example](examples/hdl/byte-stack.js) runs in JS Exec on a fresh HDL workspace. Its panel compares actual receiver values one game tick before the expected edge and at the edge. See the [planning reference](skills/redstone-hdl/REFERENCE.md#planning-before-placement) for constraints and pin groups.
- **100% Data-Driven Redstone HDL:** Register dynamic procedural JS tile generators (`hdl.register_generator` / `hdl.generate`), place arbitrary inline block tiles or schematic files on disk (`hdl.place_tile`), route 3D buses (`hdl.route_bus`, `hdl.route_path`, `hdl.glow_riser_up`, `hdl.spiral_drop_down`), compose workspaces (`hdl.export_port`, `hdl.place_workspace`, `hdl.sync_workspace`), and verify with 3D crosstalk DRC (`hdl.drc`) and `TimingBudget` (`hdl.timing`).
- **Code Execution with MCP (`exec`):** Sandboxed QuickJS runtime (`rquickjs`) bound directly to `nuc.scene.*`, `nuc.terrain.*`, `nuc.spatial.*`, `nuc.hdl.*`, `nuc.sim.*`, `nuc.sdf.*`, `nuc.building.*`, `nuc.voxelize.*`, `nuc.schematic.*`, `nuc.collab.*`, `nuc.export.*`, `nuc.render.*`, `nuc.blockpedia.*` with atomic rollback on error.
- **Skills over MCP (`io.modelcontextprotocol/skills`, SEP-2640)** & **Async MCP Tasks (`io.modelcontextprotocol/tasks`, 2026 GA)**.
- **Dual Exposure:** `--exposure compact` (8 lean tools + progressive `catalog` discovery) or `--exposure flat` (ideal for `openai/mcpfs`).
- **Workspace Persistence (`--state-dir`):** Atomically saves workspaces, dynamic JS generators, HDL boards, schematics, named checkpoints, cross-workspace dependencies, and coordination notes to `<state-dir>/session.json` and automatically restores them on restart. Several servers can share a state directory, such as the daemon and an agent's own stdio server: each save adds its changes to what the others wrote. If two servers changed the same workspace, the other one's version is kept as `<id>-conflict-<writer>`. A running server does not see the others' changes until it restarts.
- **Progressive Live 3D Web UI (`@openschematic/renderer`):** Streams 16×16×16 chunk deltas over SSE `/events` directly into `SchematicViewer.applySimulationDiff`, with interactive `mc-tick` stepping, 3D block picking/poking, checkpoint time-scrubbing, cross-project lineage sync, DRC inspection, schematic/mesh import & export, and a live JS/SDF playground.

## Install & Uninstall (macOS, Linux, Windows)

Everything is stored in one fixed Nucleation workfolder (`~/.nucleation` by default, or `$NUCLEATION_HOME` / `--work-dir DIR`): `bin/`, `ui/`, `state/session.json`, `logs/daemon.log`, `exports/`, `library/`, `config.json`, and `daemon.json`.

**macOS & Linux:**
```sh
# From this repo (builds release binaries + Studio UI, updates PATH, saves config.json):
./deploy/install/install.sh --start --tray
# Or install as a native OS background service (launchd + menu bar icon on macOS, systemd --user on Linux):
./deploy/install/install.sh --service
# Uninstall (preserves workspaces/exports/library by default; pass --purge to wipe everything):
~/.nucleation/uninstall.sh
```

**Windows (PowerShell):**
```powershell
# From this repo (updates User PATH & NUCLEATION_HOME without Administrator):
.\deploy\install\install.ps1 -Start -Tray
# Or register user-logon Scheduled Tasks (daemon + system tray icon):
.\deploy\install\install.ps1 -Service
# Uninstall (preserves user data by default; pass -Purge to wipe everything):
& "$env:USERPROFILE\.nucleation\uninstall.ps1"
```

## Daemon CLI, Menu Bar / Tray Icon & Windows Overview
```sh
nucleation-mcp tray --start -d       # macOS menu bar icon / Windows system tray icon (+ start daemon)
nucleation-mcp daemon start --open   # start background daemon + open Studio Windows Overview
nucleation-mcp daemon status         # health, PID, workfolder paths, and open windows table
nucleation-mcp daemon windows        # list all workspaces with direct Studio URLs
nucleation-mcp daemon logs -f        # stream ~/.nucleation/logs/daemon.log
nucleation-mcp daemon config --set-pack /path/to/pack.zip
nucleation-mcp update --check        # check GitHub Releases for a newer version
nucleation-mcp update                # download latest GitHub Release bundle & restart daemon
nucleation-mcp daemon restart        # flush state & restart
nucleation-mcp daemon stop           # graceful flush & shutdown
```

`update` downloads and unpacks the release before it stops the daemon. If the new version cannot be installed or does not start, the old one is put back and started again.

The native macOS menu bar (`NSStatusItem`, monochrome Retina template icon, no Dock icon) and Windows system tray companion shows live daemon state, installed version, uptime, open windows submenu, one-click Studio/Settings/Workfolder/Logs access, copy MCP endpoint, GitHub Release update check & install, and start/stop/restart controls.

## Quickstart

The server refuses requests whose `Host` or `Origin` is not this machine. To reach it under another name, or from a page on another site, list the trusted host names in `NUCLEATION_MCP_ALLOWED_HOSTS` (comma-separated).

### 1. Streamable HTTP + Progressive Live Studio UI (Port `2565`)
```sh
cargo run -p nucleation-mcp --release -- --http 127.0.0.1:2565 \
  --work-dir ~/.nucleation \
  --pack /path/to/minecraft/pack.zip
```
Pass `--ephemeral` for an in-memory throwaway server without touching `~/.nucleation`. You can also set `NUCLEATION_HOME` (or legacy `NUCLEATION_MCP_STATE_DIR`) and `NUCLEATION_RESOURCE_PACK`.

### HTTP Workbench & Streaming Endpoints
- **Studio Windows Overview:** `GET http://127.0.0.1:2565/?view=overview`
- **Studio Settings:** `GET http://127.0.0.1:2565/?view=settings`
- **Studio 3D Viewport:** `GET http://127.0.0.1:2565/?workspace={id}`
- **Daemon metadata, settings & updates:** `GET /api/daemon`, `GET/POST /api/daemon/config`, `GET /api/daemon/update-check`, `POST /api/daemon/shutdown`
- **Create / close workspace window:** `POST /api/workspaces`, `DELETE /api/workspaces/{id}`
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

### Studio terrain loading

Studio fetches a single compressed Litematic for the selected workspace, preserving region origins for picking and live edits. A worker decodes the palette directly into 16³ sections. At 50,000 blocks or more the renderer streams meshes to the GPU, with progress reported separately for fetching, decoding and meshing.

The viewport queues SSE edits during loading and merges repeated writes to the same cell. When a patch is too large for inline SSE delivery, Studio fetches up to 64 affected sections in batches of four, nearest the camera first. Each completed batch is shown immediately. Large scenes use distance-based level of detail for display. The model and exports keep the original blocks. Larger changes, snapshot restores and reconnects refresh the packed world. Switching projects or simulation modes cancels the previous download and decoder.

Run `npm run typecheck` and `npm run build` in `services/mcp/ui` to update the served assets. To check the loading path, open a large project with the browser network panel visible. Expect one `export?format=litematic` request for the initial terrain and no per-section requests until edits arrive.

## Client Setup One-Liners

### Claude Code
Shared multi-agent HTTP server:
```sh
claude mcp add --transport http nucleation http://127.0.0.1:2565/mcp
```
Or standalone stdio with persistent state:
```sh
claude mcp add nucleation -- cargo run -q -p nucleation-mcp --manifest-path /path/to/Nucleation/Cargo.toml -- --state-dir ~/.nucleation-mcp-state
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
(For standalone stdio in Antigravity, set `"command": "cargo"` and `"args": ["run", "-q", "-p", "nucleation-mcp", "--manifest-path", "/path/to/Nucleation/Cargo.toml", "--", "--state-dir", "/path/to/state"]`.)

## Rebuilding the Studio UI
```sh
cd services/mcp/ui
npm install
npm run build
```
The Rust HTTP server auto-detects `services/mcp/ui/dist` (or pass `--ui-dir <PATH>`).

## Smooth building tools

In a schematic workspace, run this example with the `exec` tool. Coordinates
refer to block centres. Give the palette a full block and the variants that
may be used for its surface. The first full block is the default material.
A shaded or gradient brush chooses among the full blocks with known colours.

```js
const palette = ["stone_bricks", "stone_brick_slab", "stone_brick_stairs"];
const dome = nuc.building.shape({
  shape: "sphere", center: [0, 12, 0], radius: 10, hollow: 2, palette,
  brush: { kind: "shaded", rgb: [144, 142, 136], light_dir: [1, 2, 1] }
});
const rail = nuc.building.shape({
  shape: "spline", points: [[-24, 3, 0], [-12, 9, 4], [0, 12, 0], [18, 8, -5]],
  radius: 1.6, palette
});
const brace = nuc.building.shape({
  shape: "diagonal", start: [8, 0, 0], end: [18, 8, -5], radius: 1.4, palette
});
return [dome.fitted, rail.fitted, brace.fitted];
```

The fitter compares 64 samples per boundary cell with full blocks, top and
bottom slabs, and oriented straight, inner and outer stairs. It only selects
matching variants in the palette. For example, `oak_planks` pairs with
`oak_slab` and `oak_stairs`. Minecraft has no vertical slabs. A shallow
horizontal curve will still show some stepping, and Minecraft may recompute
stair corners when neighbouring blocks update.

For spheres, ellipsoids, lines and Bézier curves, an explicit ID array or a
named `decorative` or `all` palette enables detail automatically. Set
`smooth: false` for cubes. Use `smooth: true` to opt in with other presets.
A preset without matching partial blocks keeps full blocks. Path thickness
is a diameter when `radius` is omitted. A spline passes through its controls.
The Rust helpers are `nucleation::building::contour::{fit, catmull_rom}`.

### Turning a profile into a solid

`building.shape` accepts `revolve` with 2–256 pairs of [height, radius]. Heights
increase strictly along the axis through `center` and can be negative. The
default centre is the origin and the default axis is +Y. End disks close
the profile. Keep two radii equal for a cylinder, change them for a taper
or use a zero end radius for a point. Radii range from 0 to 1024 blocks.

```js
return nuc.building.shape({
  shape: "revolve", center: [0, 0, 0], axis: [0, 1, 0],
  profile: [[-0.5, 13.2], [18, 13.2], [29, 8.5], [45, 8.5], [52, 0]],
  hollow: 2, smooth: true,
  palette: ["smooth_quartz", "smooth_quartz_slab", "smooth_quartz_stairs"]
});
```

The Rust shape `nucleation::building::Revolve` exposes `signed_distance` in
blocks. The shell thickness is measured perpendicular to the nearest surface,
including the caps. Use intermediate stations to approximate a curved profile.
The fitting pass uses the same palette and brush rules as the sphere example.

## Terrain and clearance

All boxes use inclusive `min` and `max` triples. Surface queries use the
highest non-air cell in each column, so sample terrain before adding roofs.

| Operation | Inputs and behaviour |
| --- | --- |
| `terrain.sample` | `x, z` return height, material, unit normal and slope in degrees. Missing columns return nulls. |
| `terrain.heightmap` | A box and optional `step` return rows along Z, columns along X. |
| `terrain.conform` | Fill from the surface to `target_y` or the next terrace of height `step` relative to the box bottom. Empty columns stay empty. |
| `terrain.carve_spline` | Excavate a tunnel through `points` with the given `radius`. |
| `building.extrude_path` | Sweep a round brush along a `spline`, `polyline` or `bezier` with `points` and `radius`. |
| `building.scatter` | Place `block` above surfaces inside a box with repeatable `seed` and `density` from 0 to 1. |
| `building.facade` | Use a one-block-deep vertical box with `block`, `window`, `bay` and `floor_height`. |
| `spatial.clearance` | Count occupied cells in a box and return up to `limit` examples. |

## Static scenes and textured exports

The following example lifts existing blocks from an inclusive box, then
creates a second instance. Run it on a schematic containing a car at the
specified coordinates. The extracted object's local origin is the box minimum.

```js
nuc.scene.extract({name: "Car", min: [4, 1, 6], max: [7, 3, 13], pivot: [1.5, 0, 3.5]});
nuc.scene.group({name: "Traffic", offset: [0, 0, 0]});
nuc.scene.update({name: "Car", parent: "Traffic"});
nuc.scene.object({name: "Car 2", prefab: "Car", parent: "Traffic", offset: [4, 1, 20]});
nuc.scene.camera({name: "Street", position: [16, 6, 32], target: [6, 2, 12], fov: 45});
return nuc.scene.list();
```

- `scene.object` also accepts local `blocks: [{pos, state}]` or a
  `source_workspace` and optional checkpoint `snapshot`. Instances share
  the source block map in memory. Updates support integer translation,
  local pivot, parent and visibility. Group visibility applies to descendants.
- Later visible objects cover earlier ones. Hiding or removing one restores
  the underlying cells. Hide objects before editing covered base cells.
  Objects store block states. Extraction excludes block entities and named
  regions to protect their data. Use `scene.remove` with `recursive: true`
  to remove a subtree. `scene.flatten` bakes the visible layers and discards
  the object definitions. Ordinary schematic exports already use the visible
  composition without changing the workspace.
- Use `export.mesh` with `path`, `split_by: "object"` and `full_geometry: true`
  to export a single GLB with named parent nodes, local pivots, independent
  geometry and static cameras. No animation tracks are generated. Set
  `preserve_hierarchy: false` to place objects at world offsets. Other split
  modes are `region`, `chunk` with `chunk_size` from 1 to 512, and `none`.
  Object mode requires the static workspace. USDZ uses the flat mesh.
- Supply a Minecraft resource pack ZIP via `pack`, `--pack` or
  `NUCLEATION_RESOURCE_PACK` in that priority order. Native GLBs embed the
  atlas and retain opaque, masked and blended materials. The procedural
  fallback is a preview with limited block models. Mesh controls include
  `greedy`, `ao`, `ao_intensity`, `biome`, `atlas_max_size`,
  `cull_hidden_faces` and `cull_occluded_blocks`. Full geometry disables
  greedy merging and both culling flags. GLB `emission` multiplies existing
  emissive factors by a value from 0 to 1.

## Editing, collaboration and section transport

An atomic batch or atomic JavaScript edit commits one revision, undo entry
and combined block delta. Failed workspace edits roll back, including bad
step references. File writes and other external effects are outside the
workspace transaction. Pass `next_cursor` back as `cursor` with the same
box for the next `schematic.query_box` page. Restart after a revision change.

Use `collab.reserve({name, agent, min, max})` to protect infrastructure.
Include the same `agent` in authorized edit arguments. Release with
`{name, agent, release: true}`. These are cooperative labels, not identity
checks. `collab.merge` requires a `source_workspace` and the target's
`expected_revision`. It accepts an optional `snapshot`, `offset`, `agent`
and `dry_run`. The default `report` policy applies nothing if any conflict
exists. `skip` keeps occupied cells. `overwrite` can replace ordinary cells.
Both preserve other agents' reservations and visible objects. Results
include the total conflict count and up to 64 examples.

`GET /api/workspaces/{id}/chunks/{cx}/{cy}/{cz}?format=binary` returns
`NCS1`, a little-endian u64 revision, a little-endian u32 palette byte
length, UTF-8 JSON pairs of block name and properties, then little-endian
u16 triples of start, length and zero-based palette index. X varies fastest,
then Z and Y. Missing runs are air. JSON is still the default. With
`--state-dir`, static `format=glb` requests cache meshes in `mesh-cache-v1`
by section contents, signed coordinates and pack metadata. This disposable
directory can be cleared to reclaim space. Live simulation bypasses it.
