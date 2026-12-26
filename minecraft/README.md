<div align="center">

# Nucleation for Minecraft

**Run one 3D region of a live server at 0.2 TPS or thousands of TPS while everything else stays at 20.**<br>
Fabric 26.3 · Paper / Spigot 1.21+ · optional Fabric client companion

[Install](#quick-install) · [Quickstart](#60-second-quickstart) · [Omni-Wand](#omni-wand) · [Auto-Bus](#auto-bus-router) · [Workbench](#web-workbench) · [Commands](#command-reference) · [Config](#configuration) · [Build](#building-from-source)

<img src="../docs/media/mctick-sim.gif" width="760" alt="A 6x6 sliding piston door closing and reopening one game tick at a time, with a bar chart of blocks changed on each tick">

<sub>A 6×6 sliding door stepped through <a href="../crates/mc-tick/README.md">mc-tick</a>, the engine every bound region runs on.</sub>

</div>

- **Vanilla-accurate ticks.** Redstone, pistons, observers, hoppers, comparators, containers, minecarts, items, arrows and flying machines, checked against captures of the real game.
- **Nothing extra to install.** Release JARs bundle the native engine for Linux `x86_64`, macOS `arm64` and Windows `x86_64`. On other platforms, [build it from source](#building-from-source).
- **Debugging in the world.** Glass HUD, 3D pinned panels, probes, a floating oscilloscope, hardware breakpoints and time-travel scrubbing.
- **Building in the world.** SDF shapes, mesh voxelizing, OKLab recoloring, auto-stacking, and a multi-bit redstone bus router, all from `/nuc` or the Omni-Wand.

---

## Modules

| Module | Artifact | Platform | Purpose |
|---|---|---|---|
| [`fabric-server/`](fabric-server/README.md) | `nucleation-tick-<version>.jar` | Fabric **26.3**, Java 25 | Tick engine, full `/nuc` suite, HUD, shaders, ghosts, G4mespeed bridge, remote worker client |
| [`spigot-plugin/`](spigot-plugin/README.md) | `nucleation-tick-spigot-<version>.jar` | Paper / Spigot **1.21+**, Java 21+ | The same engine and core tools, plus PlotSquared v7 and LuckPerms integration |
| [`fabric-client/`](fabric-client/README.md) | `nucleation-client-<version>.jar` | Fabric **26.3** client, optional | Per-region client clocks so slow motion inside a region never slows the world outside it |
| [`common/`](common/) | bundled | Java 21 | Shared backends, HUD sprites, wand state, presets and the web workbench |
| [`gametest/`](gametest/README.md) | dev harness | Fabric GameTest | Captures vanilla behaviour to compare against `mc-tick` |

---

## Quick Install

Download JARs from **[GitHub Releases](https://github.com/Schem-at/Nucleation/releases)**.

> [!NOTE]
> These docs track `master`. The Omni-Wand, Auto-Bus router, core building commands and web workbench are newer than the v0.22.0 release; until a later release is published, [build from source](#building-from-source) to get them. Releases up to v0.22.0 name the Fabric JAR `nucleation-tick-fabric-v*.jar`.

**Fabric 26.3 server**
1. Install **Fabric Loader** and **Fabric API**. **WorldEdit** (for `//pos1` / `//pos2` selections) and **G4mespeed** are optional.
2. Drop `nucleation-tick-<version>.jar` into `<server>/mods/` and start the server.

**Paper / Spigot server**
1. Drop `nucleation-tick-spigot-<version>.jar` into `<server>/plugins/` and restart.
2. **WorldEdit / FAWE**, **PlotSquared v7** and **LuckPerms** are detected if present. None are required.

**Client companion (optional).** Vanilla clients already get the HUD, shaders, probes and ghosts through the server's resource pack. Add `nucleation-client-<version>.jar` to your client `mods/` for smooth per-region slow motion.

---

## 60-Second Quickstart

Everything lives under **`/nuc`** (alias `/nucleation`). Run it bare for a clickable menu.

```text
# 1. Bind a region: WorldEdit selection, explicit corners, or a pasted schematic
/nuc bind my_door
/nuc bind my_door 0 64 0 32 96 32
/nuc paste my_door.litematic      # aim the 3D ghost, then /nuc rotate, /nuc confirm

# 2. Control time
/nuc tps 2                        # slow motion
/nuc tps 4000                     # 200x, while the server stays at 20 TPS
/nuc pause
/nuc step 5                       # exactly five game ticks
/nuc warp idle                    # run until the contraption settles

# 3. See what it is doing
/nuc hud cockpit                  # glass dock with speed, scope and probes
/nuc probe wand                   # click dust to attach oscilloscope channels
/nuc scope                        # floating 3D logic analyzer
```

`/nuc tps` sets a target from 0.2 to 2,000,000 TPS. The rate you reach depends on the build and the machine; the HUD shows actual against target. With G4mespeed installed on Fabric, `/tps` and the speed hotkeys control the region you are standing in.

---

## Omni-Wand

<div align="center">
<img src="../docs/media/omni-wand-dock.png" width="860" alt="The five Omni-Wand modes with their in-game models, controls, and the glass toolbar shown above the hotbar">
</div>

`/nuc wand` gives you one tool with five modes. Press **`F`** for the next mode and **`Shift+F`** for the previous one. `/nuc wand <bus|path|probe|stack|inspect>` jumps straight to a mode.

| Mode | Controls |
|---|---|
| **Bus** | Left-click adds a source pin, right-click adds a destination. Hold Shift to scan a whole row of pins. Right-click air to route. |
| **Waypoints** | Left-click adds a waypoint, right-click removes the last one, Shift+right-click picks the bus block. |
| **Probe** | Click toggles a probe on a block. Shift+click sets a breakpoint. |
| **Auto-Stack** | Left-click sets corner 1, right-click corner 2. Right-click air to detect the repeating unit. |
| **Inspect** | Left-click shows block info. Right-click inspects the region and runs the design-rule check. |

The dock above your hotbar shows the active mode and its settings. Clients without the resource pack see a plain-text version.

---

## Auto-Bus Router

<div align="center">
<img src="../docs/media/autobus-route.gif" width="760" alt="An 8-bit color-coded redstone bus being placed lane by lane around an obstacle, then carrying a signal to eight lamps">
</div>

Pick source and destination pins, and Nucleation routes every bit, places repeaters, and matches the lanes' delay so the bits arrive together. When something blocks the direct path of a wide bus, add a waypoint or two: without them, some lanes may not find a way around.

```text
/nuc wand bus                     # click sources, then destinations
/nuc bus set block wool           # one wool color per lane
/nuc bus wp add                   # steer around an obstacle
/nuc bus go                       # route, check and show a ghost preview
/nuc confirm                      # place it; /nuc undo takes it back
```

| Setting | Default | Range | What it changes |
|---|---|---|---|
| `block` | `minecraft:smooth_stone` | any block, or `wool`, `concrete`, `terracotta`, `rainbow` | Support block under the dust |
| `equalize` | `true` | `true` / `false` | Match delay across all lanes |
| `margin` | `8` | 2–32 | How far the search may leave the pins' bounding box |
| `refresh` | `13` | 4–14 | Longest dust run before a repeater |
| `staircap` | `4` | 1–12 | Longest run of consecutive stair steps |
| `paintfloor` | `auto` | `auto` / `on` / `off` | Swap plain solid blocks under a lane for the `block` setting. `auto` does this only for `wool`, `concrete`, `terracotta` and `rainbow` |
| `antitwist` | `off` | `on` / `off` | Reverse the destination pins when the bus is crossed, so it runs flat |
| `analog` | `off` | `on` / `off` | Carry exact signal strengths, 0–15, with comparators |
| `bridge` | `on` | `on` / `off` | Let lanes go over, under and up; `off` keeps them between the pins' heights |

Change them with `/nuc bus set <setting> <value>`, and list pins, waypoints and settings with `/nuc bus list` and `/nuc bus settings`. The settings panel has buttons for each of these.

**Analog mode.** By default, repeaters boost every lane to 15, which suits on/off signals. With `analog` on, comparators hold each lane at the strength it started with, so a bus can carry hex digits. `hex`, `comparator` and `ss` are accepted as names for the same setting. Analog lanes climb by stair steps only, not by torch ladders or glass towers.

**Crossed pins.** If the pins are crossed and `antitwist` is off, the router keeps your pairing, crosses the lanes in 3D, and offers **Swap D** and **Anti-Twist ON** buttons in chat.

**When a route fails.** Each pin that caused the failure gets a red label with the reason, such as `✖ D0: …`, and if no lane could be routed, chat lists those pins with **TP** buttons. Players with the server resource pack also see a pulsing red X-ray bezel around the block. The markers clear when you change a pin or route again.

---

## Web Workbench

<div align="center">
<img src="../docs/media/workbench-studio.png" width="860" alt="The web workbench with a region list, live simulation telemetry, a tick scrubber and an oscilloscope">
<br><sub>Shown with demo regions. The scope trace comes from a real mc-tick run of the bus above.</sub>
</div>

Both server builds host a browser workbench on the resource-pack port: `http://<server>:<port>/workbench`. Unless you set a port, it is the Minecraft port minus one, so `25564` on a default server. It has tabs for simulation, SDF and shapes, voxelizing and export, palettes and auto-stack, and Auto-Bus with DRC.

The **Auto-Bus & DRC** tab edits the same settings as `/nuc bus set`:

| Control | What it does |
|---|---|
| Carrier Block, Paint Floor, Margin, Refresh, Stair Cap | The settings above |
| Equalize Delay, Anti-Twist, Analog Mode, 3D Bridges & 0-tick Glass Towers | The on/off settings above |
| Player | Whose wand to change; blank means the first player online |
| **Sync to In-Game Wand** | Save the settings to that player's wand |
| **Route Ghost Preview** | Save, then route between the pins they picked; finish in game with `/nuc confirm` or `/nuc cancel` |
| **Copy /nuc bus set** | Copy the settings as commands |

Scripts can do the same with `POST /api/v1/core/bus/config`; add `"routeNow": true` to preview.

Only localhost can use the API until you configure a token (`apiToken` on Fabric, `api.token` on Spigot). Then open the workbench with `?token=<token>`.

---

## Command Reference

`[name]` is optional almost everywhere: commands target the region you are in, looking at, or nearest to. The tables show Fabric syntax; the [Spigot README](spigot-plugin/README.md#command-reference) lists the differences.

### Regions and schematics
| Command | What it does |
|---|---|
| `/nuc list` · `/nuc status [name]` | List regions, or show TPS, execution tier and bottleneck |
| `/nuc bind [name] [<from> <to>]` | Bind a WorldEdit selection or explicit box |
| `/nuc unbind [name\|all]` | Write final blocks and pending ticks back to vanilla |
| `/nuc paste <file> [name] [pos]` (alias `load`) | Preview a `.schem`, `.litematic`, `.nbt`, `.snbt`, `.schematic` or `.mcstructure` as a 3D ghost |
| `/nuc rotate` · `lock` · `nudge <dx dy dz>` · `confirm` · `cancel` · `undo` | Place the ghost, or revert the last placement |
| `/nuc save <file> [format] [region]` | Save a region to a schematic file |
| `/nuc export <file> [format] [region]` | Export `schem`, `litematic`, `nbt`, `snbt`, `mcstructure`, `glb` or `usdz` |

### Time
| Command | What it does |
|---|---|
| `/nuc tps <0.2..2000000\|reset> [name]` · `/nuc rate <multiplier> [name]` | Set speed as TPS, or as ticks per server tick |
| `/nuc pause` · `resume` · `step [1..10000]` | Freeze, resume, or step exact ticks |
| `/nuc warp <ticks\|idle>` · `/nuc stop` | Fast-forward in the background, or cancel |
| `/nuc save` · `/nuc rewind` | Checkpoint and restore in memory |
| `/nuc record [on\|off\|clear]` · `back [n]` · `fwd [n]` · `scrub <frame>` | Record ticks and move through them |

### HUD, shaders and visuals
| Command | What it does |
|---|---|
| `/nuc hud [compact\|minimal\|cockpit\|perf\|debug\|probes\|timing\|sidebar\|boss\|off]` | Choose a HUD preset |
| `/nuc hud widget <name> [on\|off]` | Toggle one widget |
| `/nuc hud pin [here\|face <dir>\|preset <p>\|scale <x>\|off]` · `pins` · `unpin` | Pin 3D panels to a region or to a point in the world |
| `/nuc shader [field\|frame\|grid\|corners\|wavefront\|heatmap\|off]` | Region boundary style |
| `/nuc visual <all\|nodust\|display\|map>` · `/nuc sync` | Skip heavy visual updates; the simulation is unaffected |

### Debugging and reliability
| Command | What it does |
|---|---|
| `/nuc probe [wand\|add <label>\|bus <label> [bits]\|rename\|remove\|clear\|list]` | Attach probes, including a whole bus at once |
| `/nuc scope [off\|arm\|export\|trigger …]` | Floating oscilloscope with triggers and `.vcd` export |
| `/nuc break [here\|<ch> [rising\|falling\|gt\|lt\|eq]\|arm\|clear]` | Pause on the exact tick a condition is met |
| `/nuc debug [name]` | Probes, scope, breakpoints and scrubber in one panel |
| `/nuc fuzz [quick\|seeds <N>\|locationality …\|spam …\|replay <seed>]` | Search for seed, position and timing failures |
| `/nuc evolve [generations] [population] [preset]` · `evolve apply` | Search for better timings, then apply the result |

### Building
| Command | What it does |
|---|---|
| `/nuc sdf [list\|<preset\|expression>] [radius] [material]` | Generate a shape from a signed distance field. Presets: `gyroid`, `torus`, `torus_knot`, `terrain`, `arch`, `dome`, `island`, `cave`, `helix`, `wave`, `mandelbulb`, `pillars` |
| `/nuc shape <type> [radius] [height] [hollow] [material]` | Sphere, ellipsoid, cylinder, cone, torus, pyramid, disk, box, line or bezier |
| `/nuc voxelize <file> [size] [palette] [shell]` | Turn a `.glb`, `.gltf` or `.obj` into blocks |
| `/nuc palette <from> <to> [steps] [palette] [distinct]` | Build an OKLab gradient of blocks |
| `/nuc recolor <palette> [structures\|all\|tint:#hex] [region]` | Recolor a region in place |
| `/nuc stack [detect] [region]` · `/nuc stack resize [index] <units>` | Find repeating structure and change its length |
| `/nuc blockinfo [id]` · `/nuc normalize [canonical\|registry_safe] [region]` | Look up a block, or clean a palette |

### Routing and checks
| Command | What it does |
|---|---|
| `/nuc bus [wand\|go\|pin src\|dst <pos>\|swap\|list\|clear\|undo]` (aliases `route`, `autobus`) | Pick pins and route a bus |
| `/nuc bus wp [list\|add [pos]\|pop\|clear]` · `/nuc bus set <setting> <value>` | Waypoints and router settings |
| `/nuc drc [region]` | Redstone design-rule check |
| `/nuc inspect [region]` · `/nuc diff <a> [b] [preset]` | Block statistics, or a structural diff overlay |

### Engine and workers
| Command | What it does |
|---|---|
| `/nuc set <jit\|autocompile\|fastwire\|follow\|stretch\|keeploaded> <true\|false> [name]` | Engine flags; `follow` tracks flying machines |
| `/nuc set flush <1..200>` · `set budget <ms>` · `set reload` · `set outline [seconds]` | Visual cadence, time budget, re-read from the world, show the border |
| `/nuc worker connect <host:port> [token]` · `status` · `migrate <name> <remote\|local>` · `local` · `disconnect` | Run regions on a separate [`nucleation-worker`](../services/worker/README.md) (Fabric only) |
| `/nuc update [check\|apply]` | Check for or install a new release |

---

## Execution Tiers

Nucleation promotes each region automatically with zero user configuration:

1. **Tier 2 (`CraneliftJIT`)** — Pure logic & wire/diode networks compile directly to native x86_64/ARM64 machine code via Cranelift.
2. **Tier 1 (`LiveCompiled`)** — Redstone + pistons + observers + crafters + hoppers run in `mc-tick`'s hybrid compiled engine with seamless bailout/re-entry.
3. **Tier 0 (`Dynamic`)** — Entity-heavy contraptions (minecarts, items, arrows, wind charges, Breeze) run in full vanilla-exact `mc-tick` with boundary hand-off into vanilla chunks and adjacent regions.

---

## Configuration

On Fabric, server config lives at `<server>/config/nucleation/config.json` (created on first run). The Paper/Spigot plugin uses [`plugins/NucleationTick/config.yml`](spigot-plugin/README.md#configuration-pluginsnucleationtickconfigyml). Key Fabric options:
- Built-in HTTP server: `packEnabled`, `packPort`, `packPublicHost`, `packUrl`. It sends the GLSL shaders, HUD sprites and wand models to joining clients, and hosts the [web workbench](#web-workbench).
- Live API access: `apiEnabled`, `apiToken`, `apiAllowRemote`.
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
