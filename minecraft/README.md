# Nucleation for Minecraft (Fabric & Paper/Spigot)

Run individual 3D regions of a live Minecraft server at **0.2 TPS slow-motion** or **100,000+ TPS** on Nucleation's native Rust `mc-tick` + **Cranelift JIT** engine — while the rest of the server stays untouched at 20 TPS.

- **Vanilla tick-exact** redstone, pistons, observers, hoppers, comparators, containers, minecarts, items, arrows, and flying machines.
- **Zero extra native setup** — release JARs bundle `libmc_tick_jni` for Linux (`x86_64`, `arm64`), macOS (`arm64`), and Windows (`x86_64`).
- **Interactive in-game cockpit** — 2× HiDPI glass HUD (`HudKit`), 3D surface-pinned telemetry panels, custom region shaders, unlimited redstone probes + floating oscilloscope, time-travel scrubbing, 3D schematic placement ghosts, seed fuzzing, and optional off-machine compute workers ([`nucleation-worker`](../services/worker/README.md)).

---

## Modules in This Directory

| Module | Artifact | Platform | Purpose |
|---|---|---|---|
| [`fabric-server/`](fabric-server/README.md) | `nucleation-tick-<version>.jar` | Fabric **26.3** (Java 25) | Full server-side tick engine, `/nuc` suite, HUD, shaders, probes, ghosts, G4mespeed bridge, Omni-Wand, Core library commands, remote worker client |
| [`fabric-client/`](fabric-client/README.md) | `nucleation-client-<version>.jar` | Fabric **26.3** (Client, optional) | Per-region local client tick clocks so slow-mo / warped regions animate smoothly without affecting vanilla areas outside the box |
| [`spigot-plugin/`](spigot-plugin/README.md) | `nucleation-tick-spigot-<version>.jar` | Paper / Spigot **1.21+** (Java 21+) | Paper/Spigot port with `:common`, PlotSquared v7 & LuckPerms integration, composable HUD, hardware debugger, shaders, probes, map sync, and fuzzing/evolve |
| [`common/`](common/) | *(bundled automatically)* | Java 21 | Shared `RegionBackend`, pipelined TCP `RemoteWorkerBackend`, Core JNI bridge, Omni-Wand modes, API access rules, Web Workbench page, and pure-Java 2× HiDPI `HudSpriteAssets` |
| [`gametest/`](gametest/README.md) | *(dev harness)* | Fabric GameTest | Automated vanilla-vs-`mc-tick` parity capture & verification suite |

---

## Quick Install

Download the latest JARs from **[GitHub Releases](https://github.com/Schem-at/Nucleation/releases)**.

### Fabric 26.3 Server
1. Install **Fabric Loader** + **Fabric API** (and optionally **WorldEdit** for `//pos1` / `//pos2` selections and **G4mespeed** for hotkey speed control).
2. Drop `nucleation-tick-<version>.jar` into `<server>/mods/`.
3. Start the server. On startup you should see:
   ```text
   [nucleation-tick] Loaded native mc-tick + Cranelift JIT backend from jar:/natives/...
   ```

### Optional Client Mod (Recommended for Slow-Mo & G4mespeed)
- Drop `nucleation-client-<version>.jar` into your Minecraft client's `mods/` folder.
- **Not required** — vanilla clients still get full shaders, 2× HiDPI glass HUD, probes, and placement ghosts via the server's built-in resource pack. Installing `nucleation-client` adds per-region isolated client tick clocks so G4mespeed slow-motion inside a region never slows down items or entities outside it.

### Paper / Spigot Server
1. Drop `nucleation-tick-spigot-<version>.jar` into `<server>/plugins/`.
2. Restart the server (**WorldEdit / FAWE**, **PlotSquared v7**, and **LuckPerms** are automatically detected if installed — zero hard dependencies).

---

## 60-Second Quickstart (In-Game)

All commands use **`/nuc`** (alias `/nucleation`, OP level 2) and show clickable chat pills when run without arguments (`/nuc`).

### 1. Bind a Region (or Paste a Schematic with a 3D Ghost)
```text
# Option A: Bind your WorldEdit selection
//pos1
//pos2
/nuc bind my_door

# Option B: Bind coordinates directly
/nuc bind my_door 0 64 0 32 96 32

# Option C: Aim & place any .schem, .litematic, or .snbt with a 3D hologram
/nuc paste 6x6_sliding_door.snbt
/nuc rotate            # rotate 90°
/nuc lock              # freeze position to inspect / nudge
/nuc confirm           # paste & auto-bind in one step (/nuc undo to revert)
```

### 2. Control Speed, Slow-Mo, and Warping
```text
/nuc tps 2             # 0.1× slow-motion (2 TPS) to inspect piston timings
/nuc tps 4000          # 200× speed (4,000 TPS) while the server stays at 20 TPS
/nuc tps reset         # back to normal 20 TPS (1×)
/nuc pause             # freeze region
/nuc step 5            # advance exactly 5 game ticks
/nuc warp 100000       # non-blocking async warp streaming live 20 Hz updates
/nuc warp quiescent    # warp until the contraption settles completely
/nuc stop              # cancel an active warp
```
> **G4mespeed users:** When standing inside a bound region, `/tps <rate>` and G4mespeed's speed hotkeys automatically control **that region alone** without changing the rest of the server.

### 3. Turn On the Glass HUD & 3D Pinned Panels
```text
/nuc hud compact       # minimal single pill above hotbar (stays out of the way)
/nuc hud cockpit       # adaptive 2× HiDPI glass dock + live 8-bar scope, probes & cloud RTT
/nuc hud debug         # full telemetry: right-edge Sidebar card + Cockpit bar together
/nuc hud sidebar       # clean translucent right-edge card (no red numbers)
/nuc hud boss          # top BossBar hold-up % meter
/nuc hud pin           # pin a 3D glass telemetry panel onto the region's surface
/nuc hud pin here      # pin a floating 3D panel right where you're standing
/nuc hud unpin         # remove pinned 3D panels
```

---

## Command Reference

Most subcommands automatically target the region you are standing in (or looking at / nearest), so `[name]` is optional.

### Regions & Placement
| Command | What it does |
|---|---|
| `/nuc` | Open the interactive clickable region menu in chat |
| `/nuc list` / `/nuc status [name]` | List all regions or inspect live TPS, tier, JIT size, and bottleneck |
| `/nuc bind [name]` / `/nuc bind <name> <from> <to>` | Bind a WorldEdit selection or explicit box |
| `/nuc unbind [name\|all]` | Flush final blocks & pending ticks back to vanilla and unbind |
| `/nuc paste <file>` (or `/nuc load <file>`) | Preview `.schem` / `.litematic` / `.snbt` with a 3D placement ghost |
| `/nuc confirm` · `/nuc rotate` · `/nuc lock` · `/nuc nudge <dx dy dz>` · `/nuc cancel` · `/nuc undo` | Control or undo the 3D placement ghost |
| `/nuc follow <true\|false> [name]` | Auto-expand/track region bounds for flying machines |

### Time, Checkpoints & Scrubbing
| Command | What it does |
|---|---|
| `/nuc tps <0.2..2000000\|reset> [name]` | Set target TPS directly (supports fractional slow-mo and high-speed) |
| `/nuc rate <ticksPerServerTick> [name]` | Set raw multiplier (`0.1` = 2 TPS, `200` = 4,000 TPS) |
| `/nuc pause [name]` / `/nuc resume [name]` / `/nuc step [ticks] [name]` | Pause, resume, or single-step exact ticks |
| `/nuc warp <ticks\|quiescent> [name]` / `/nuc stop [name]` | Run high-speed background warp or cancel it |
| `/nuc save [name]` / `/nuc rewind [name]` | Instant in-memory snapshot checkpoint & sub-millisecond rewind |
| `/nuc record <on\|off\|clear> [name]` | Record tick-by-tick ring buffer for time-travel scrubbing |
| `/nuc back [ticks]` / `/nuc fwd [ticks]` / `/nuc scrub <frame>` | Scrub backwards and forwards through recorded ticks |

### Multimeter Probes, Oscilloscope & Shaders
| Command | What it does |
|---|---|
| `/nuc probe [pos]` / `/nuc probe add <label> [pos]` | Attach a live redstone signal probe (unlimited channels) |
| `/nuc probe wand` | Give yourself the click-to-probe wand |
| `/nuc probe list` · `/nuc probe remove <ch>` · `/nuc probe clear` | Manage probes |
| `/nuc scope [pos yaw]` / `/nuc scope off` | Place or hide the floating 3D multi-channel oscilloscope |
| `/nuc scope trigger <free\|ch rising\|falling\|gt\|lt\|eq [n] [single]>` | Configure hardware-style oscilloscope triggers |
| `/nuc scope arm` / `/nuc scope export` | Re-arm single-shot trigger or export waveform to `.vcd` (GTKWave / Surfer) |
| `/nuc shader <field\|frame\|grid\|corners\|wavefront\|heatmap\|off> [name]` | Switch custom GLSL region shader style |
| `/nuc visual <all\|nodust\|display\|map> [name]` | Filter visual block updates for massive builds (simulation stays 100% exact) |

### Omni-Wand & Glass Dock
`/nuc wand [bus|path|probe|stack|inspect]` gives you one tool with five modes. While you hold it, press **F** for the next mode and **Shift+F** for the previous one. (`wp` is an alias for `path`.)

| Mode | Left-click | Right-click | Extra |
|---|---|---|---|
| **Bus** | Add a source pin | Add a destination pin | Shift+click scans a whole row of up to 32 pins; right-click air routes the bus |
| **Waypoints** | Add a waypoint the bus must pass through (up to 16) | Remove the last waypoint | Shift+right-click picks the clicked block as the bus support block |
| **Probe** | Toggle a probe | Toggle a probe | Shift+click sets a breakpoint that fires on a rising signal |
| **Auto-Stack** | First corner | Second corner | Right-click air detects the repeating pattern in the selection |
| **Inspect** | Block info | Inspect the region and run design-rule checks | |

A second row of glass slots, the **Glass Dock**, appears above your hotbar while you hold the wand. It highlights the active mode. In Bus and Waypoints modes it also shows the support block, whether lane delays are equalized, and the number of pins placed. Players without the resource pack see the same information as plain text.

| Command | What it does |
|---|---|
| `/nuc bus go` · `/nuc bus undo` · `/nuc bus clear` | Route between the pins, undo the last route, or drop all pins |
| `/nuc bus list` · `/nuc bus swap` · `/nuc bus pin <src\|dst> <x y z>` | List pins, reverse the destination order, or place a pin by coordinates |
| `/nuc bus wp <add [x y z]\|pop\|clear\|list>` | Edit waypoints |
| `/nuc bus config` · `/nuc bus set <block\|equalize\|margin\|refresh\|staircap> <value>` | Show or change routing options (`margin` 2–32, `refresh` 4–14, `staircap` 1–12) |

### Core Library Tools
These commands call the Nucleation Rust core through the bundled native library. Results that contain blocks appear as a placement ghost: `/nuc confirm` places it, `/nuc undo` reverts it.

| Command | What it does |
|---|---|
| `/nuc sdf <list\|preset\|expression> [radius] [material]` | Generate a shape from a signed distance field. Presets include `gyroid`, `torus_knot`, `terrain`, `island` and `mandelbulb` |
| `/nuc shape <type> <radius> [height] [hollow] [material]` | `sphere`, `ellipsoid`, `cylinder`, `cone`, `torus`, `pyramid`, `disk`, `box`, `line` or `bezier` |
| `/nuc voxelize <file.glb\|file.obj> [size] [palette] [shell]` | Turn a 3D model into blocks |
| `/nuc export <filename> [format] [region]` | Write `schem`, `litematic`, `nbt`, `snbt`, `mcstructure`, `glb` or `usdz` |
| `/nuc palette <from> <to> [steps] [palette] [distinct]` | Build a block gradient between two colors or blocks |
| `/nuc recolor <palette\|blocks> [structures\|all\|tint:#hex]` | Recolor a selection |
| `/nuc autostack [detect]` · `/nuc autostack resize [index] <units>` | Find the repeating unit of a build and resize it, for example to `16` or `8x4` |
| `/nuc diff <a> [b] [canonical\|exact\|palette]` | Compare two regions or files |
| `/nuc blockinfo [block]` · `/nuc inspect [region]` · `/nuc drc [region]` | Block facts, build statistics, and redstone design-rule checks |

### Reliability Fuzzing & Genetic Optimization
| Command | What it does |
|---|---|
| `/nuc fuzz quick [door\|storage\|shulker\|farm]` | Multi-threaded seed fuzzing to catch rare 1-in-a-million RNG failures |
| `/nuc fuzz seeds <N> [preset]` · `locationality <grid>` · `spam <delays>` · `replay <seed>` | Targeted reliability tests and deterministic failure replay |
| `/nuc evolve [generations] [pop] [fast\|door\|storage\|shulker\|repair]` · `/nuc evolve apply` | Evolutionary timing/layout optimizer with one-click apply |

### Remote Off-Machine Compute Workers
| Command | What it does |
|---|---|
| `/nuc worker connect <host:port> [token]` | Connect to a standalone [`nucleation-worker`](../services/worker/README.md) daemon |
| `/nuc worker migrate <name> <remote\|local>` | Live-migrate a region between local JNI and the remote worker |
| `/nuc worker status` | Inspect remote CPU cores, RTT, active regions, and total sim ticks served |
| `/nuc worker local` / `/nuc worker disconnect` | Switch default binds back to local JNI or migrate all regions home and disconnect |

---

## Core JNI and HTTP API

The native library exposes the Rust `nucleation` core as well as the tick engine. In Java, [`NucleationCoreBridge`](common/src/main/java/io/schemat/nucleation/tick/NucleationCoreBridge.java) is the entry point on both platforms. Call `isAvailable()` first: it returns `false` when the native library is not loaded. Blocks cross the boundary as a byte array that `NucleationBlockGrid` encodes and decodes, and structured results come back as JSON. A failure inside Rust is thrown as a Java exception.

| Group | Methods (each prefixed `native`) |
|---|---|
| Schematic files | `LoadSchematic`, `LoadSchematicBytes`, `SaveSchematic`, `ExportSchematicBytes`, `NormalizeGrid` |
| Procedural shapes | `GenerateSdf`, `GenerateShape` |
| 3D meshes | `VoxelizeMesh`, `VoxelizeMeshBytes`, `ExportMeshBytes` |
| Blocks and color | `BlockInfo`, `PaletteGradient`, `RecolorGrid` |
| Structure analysis | `DetectAutoStack`, `ResizeAutoStack`, `DiffGrids`, `InspectGrid` |
| Redstone routing | `RouteNet`, `RouteBus`, `RunDrc` |

The plugin's built-in web server offers the same features under `/api/v1/core/`:

| Request | Input |
|---|---|
| `GET capabilities` | None. Lists the presets, shapes, palettes and formats |
| `POST sdf` | JSON: `preset` or `expr`, plus `radius`, `material`, `player`, `ghost` |
| `POST shape` | JSON: `shape`, `radius`, `height`, `hollow`, `material`, `player`, `ghost` |
| `POST voxelize?ext=glb&size=32&palette=solid&shell=0&player=…` | The model file as the request body, up to 20 MB |
| `GET export?region=…&format=…` | None. Returns the file |
| `POST palette`, `POST autostack/detect`, `POST autostack/resize`, `POST drc` | JSON |

**Access.** Without a token, the API answers only programs on the same machine. Requests forwarded by a reverse proxy, or sent by a web page from another site, are refused. To use the API or Web Workbench through a proxy or from another machine, set a token (`apiToken` in the Fabric config, `api.token` on Spigot) and send it as `Authorization: Bearer <token>`.

---

## Automatic Execution Tiers

Nucleation promotes each region automatically with zero user configuration:

1. **Tier 2 (`CraneliftJIT`)** — Pure logic & wire/diode networks compile directly to native x86_64/ARM64 machine code via Cranelift.
2. **Tier 1 (`LiveCompiled`)** — Redstone + pistons + observers + crafters + hoppers run in `mc-tick`'s hybrid compiled engine with seamless bailout/re-entry.
3. **Tier 0 (`Dynamic`)** — Entity-heavy contraptions (minecarts, items, arrows, wind charges, Breeze) run in full vanilla-exact `mc-tick` with boundary hand-off into vanilla chunks and adjacent regions.

---

## Configuration

Server config lives at `<server>/config/nucleation/config.json` (auto-created on first run). Key options include:
- Built-in HTTP resource-pack server bind/public URL (serves custom GLSL shaders + 2× HiDPI HUD sprites automatically to joining clients).
- Optional startup remote worker settings (`workerEndpoint`, `workerToken`, `workerDefault`) — also configurable via `NUCLEATION_WORKER_ENDPOINT`, `NUCLEATION_WORKER_TOKEN`, and `NUCLEATION_WORKER_DEFAULT`.

---

## Building From Source

1. Build the native Rust JNI library for your platform (from repo root):
   ```bash
   cargo build --release -p mc-tick-jni
   ```
   Copy `target/release/libmc_tick_jni.{so,dylib,dll}` into `minecraft/fabric-server/natives/<linux-x86_64|linux-arm64|macos-arm64|windows-x86_64>/` if you want it bundled directly inside the JARs.
2. Build all Minecraft artifacts (`:common`, `:fabric-server`, `:fabric-client`, `:spigot-plugin`) from the unified Gradle workspace:
   ```bash
   cd minecraft && ./gradlew build --no-daemon
   ```
   Outputs:
   - `minecraft/fabric-server/build/libs/nucleation-tick-*.jar`
   - `minecraft/fabric-client/build/libs/nucleation-client-*.jar`
   - `minecraft/spigot-plugin/build/libs/nucleation-tick-spigot-*.jar`

   To also test the plugins' native calls with broken arguments, build the library and name it (use `.dylib` on macOS and `.dll` on Windows):
   ```bash
   cargo build -p mc-tick-jni
   cd minecraft && NUCLEATION_JNI_LIB="$PWD/../target/debug/libmc_tick_jni.so" ./gradlew test
   ```
