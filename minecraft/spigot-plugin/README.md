<div align="center">

# Nucleation for Paper and Spigot

**Run individual 3D regions of a Paper / Spigot 1.21+ server at their own tick rate, from slow motion to thousands of TPS, while everything else stays at 20.**

[Install](#requirements--installation) · [Permissions](#permissions--luckperms-integration) · [PlotSquared](#plotsquared-v7-integration) · [Quickstart](#quickstart-in-game) · [Commands](#command-reference) · [Config](#configuration-pluginsnucleationtickconfigyml) · [Build](#building-from-source)

<img src="../../docs/media/mctick-sim.gif" width="720" alt="A 6x6 sliding piston door closing and reopening one game tick at a time, with a bar chart of blocks changed on each tick">

</div>

- **All-in-one plugin JAR** — bundles `:common` and `libmc_tick_jni` native libraries for Linux (`x86_64`), macOS (`arm64`), and Windows (`x86_64`) with zero manual `.so`/`.dylib` setup.
- **Full redstone & contraption toolkit** — vanilla tick-exact redstone/pistons/hoppers/minecarts/items, custom GLSL region shaders, unlimited multimeter probes + floating 3D oscilloscope, checkpoints & time-travel scrubbing, map display tick-warp sync, seed fuzzing, and genetic optimization.
- **Omni-Wand, Auto-Bus and in-world building** — the same bus router, SDF, voxelizer, recolor and auto-stack tools as the Fabric mod, plus the [web workbench](../README.md#web-workbench).
- **Optional WorldEdit / FAWE, PlotSquared v7 & LuckPerms integration** — auto-detects WorldEdit/FAWE selections, enforces PlotSquared plot ownership & auto-unbinds on `/plot clear`/`delete`, and reads LuckPerms granular permissions + per-rank numeric caps (zero hard dependencies).

> Looking for the Fabric 26.3 server/client mods or an overview of all Minecraft modules? See [`minecraft/fabric-server/README.md`](../fabric-server/README.md), [`minecraft/fabric-client/README.md`](../fabric-client/README.md), and [`minecraft/README.md`](../README.md).

---

## What It Looks Like

### Every region has its own clock

<p align="center">
<img src="../../docs/media/region-clocks.webp" width="820" alt="The same piston door in two regions, one at 5 TPS and one at 20 TPS">
<br><sub>Rendered from mc-tick, not captured in game.</sub>
</p>

### Build from formulas

`/nuc sdf <preset>` previews any of these as a ghost you can aim and confirm. [More building commands](../README.md#build-in-the-world).

<p align="center">
<img src="../../docs/media/sdf-presets.png" width="820" alt="The 12 SDF presets, from gyroid to pillars">
</p>

### Route a bus

`/nuc bus` connects two rows of pins and matches the delay of every lane. [Auto-Bus guide](../README.md#auto-bus-router).

<p align="center">
<img src="../../docs/media/autobus-route.gif" width="720" alt="An 8-bit redstone bus placed lane by lane around a tower, then lighting eight lamps">
</p>

---

## Requirements & Installation

- **Server:** Paper, Purpur, or Spigot **`1.21+`** (API `1.21`, Java **`21+`**)
- **Optional:** WorldEdit / FastAsyncWorldEdit, **PlotSquared v7**, **LuckPerms** (all `softdepend`, zero hard dependencies)

### Install

> [!NOTE]
> These docs track `master`. The Omni-Wand, Auto-Bus router, core building commands and web workbench are newer than the v0.22.0 release; until a later release is published, [build from source](#building-from-source) to get them.

1. Download `nucleation-tick-spigot-<version>.jar` from **[GitHub Releases](https://github.com/Schem-at/Nucleation/releases)**.
2. Drop it into `<server>/plugins/`.
3. Restart the server. On startup you should see `NucleationTick` load the bundled native `mc-tick` + Cranelift JIT library and start the optional built-in shader/HUD resource pack server.

---

## Permissions & LuckPerms Integration

Nucleation exposes a hierarchical permission tree compatible with **LuckPerms** (and any Bukkit permissions plugin). Granting `nucleation.admin` automatically grants every child node.

| Permission | Default | Description |
|---|---|---|
| `nucleation.admin` | `op` | Full access to all `/nuc` commands, `/nuc unbind all`, and bypasses plot & rank caps |
| `nucleation.use` | `op` | Base access to `/nuc`, `help`, `list`, `status`, `hud`, `wand`, `palette`, `blockinfo` |
| `nucleation.bind` | `op` | Bind, rebind, and unbind simulation regions (`/nuc bind`, `/nuc rebind`, `/nuc unbind`) |
| `nucleation.speed` | `op` | Control time and trigger blocks (`tps`, `rate`, `pause`, `resume`, `step`, `warp`, `stop`, `use`) |
| `nucleation.debug` | `op` | Probes, scope, breakpoints, checkpoints and scrubbing, shaders, visual filters and engine flags, plus `export`, `diff`, `inspect` and `drc` |
| `nucleation.paste` | `op` | Anything that places or saves blocks: `paste`/`load`, `save`, ghost controls, `sdf`, `shape`, `voxelize`, `recolor`, `normalize`, `stack`, `bus` |
| `nucleation.lab` | `op` | Multi-threaded seed fuzzing and genetic optimizer (`/nuc fuzz`, `/nuc evolve`) |
| `nucleation.update` | `op` | Check and apply GitHub Release / CI updates (`/nuc update`) and receive join update alerts |
| `nucleation.bypass.plot` | `op` | Bypass PlotSquared plot ownership and boundary restrictions |
| `nucleation.bypass.limits` | `op` | Bypass per-rank region count, TPS, volume, and warp limits |

### Dynamic Per-Rank Limits (LuckPerms Meta or Permission Nodes)

When **LuckPerms** is installed, Nucleation automatically reads per-rank numeric caps from either **LuckPerms meta** (recommended) or numeric permission suffixes (highest value wins across inherited groups):

| Limit | LuckPerms Meta Key | Alternative Permission Node | `config.yml` Fallback |
|---|---|---|---|
| Max active regions owned | `nucleation.max-regions` | `nucleation.limit.regions.<N>` | `limits.default-max-regions` (`2`) |
| Max target TPS | `nucleation.max-tps` | `nucleation.limit.tps.<N>` | `limits.default-max-tps` (`200`) |
| Max region volume (blocks) | `nucleation.max-volume` | `nucleation.limit.volume.<N>` | `limits.default-max-volume` (`131072`) |
| Max single `/nuc warp` ticks | `nucleation.max-warp` | `nucleation.limit.warp.<N>` | `limits.default-max-warp` (`100000`) |

Example LuckPerms setup for a creative redstone server:
```text
# Builders: up to 2 regions inside their own plot, up to 1,000 TPS & 64k blocks
/lp group builder permission set nucleation.use true
/lp group builder permission set nucleation.bind true
/lp group builder permission set nucleation.speed true
/lp group builder permission set nucleation.debug true
/lp group builder meta set nucleation.max-regions 2
/lp group builder meta set nucleation.max-tps 1000
/lp group builder meta set nucleation.max-volume 65536
/lp group builder meta set nucleation.max-warp 50000

# Engineers / VIP: larger builds, faster TPS, plus fuzzing & evolve lab
/lp group engineer parent add builder
/lp group engineer permission set nucleation.lab true
/lp group engineer meta set nucleation.max-regions 6
/lp group engineer meta set nucleation.max-tps 20000
/lp group engineer meta set nucleation.max-volume 1048576
```

---

## PlotSquared v7 Integration

When **PlotSquared v7** is installed, Nucleation hooks cleanly via reflection (no extra jars or addons needed):

- **One-command plot bind:** Run `/nuc bind` or `/nuc bind plot [name]` while standing in your plot (supports merged plots!) to automatically bind the plot bounds without needing a WorldEdit selection.
- **Plot boundary & ownership protection:** Players can only bind, rebind, unbind, or control regions inside plots where they are an owner, trusted, or (configurable) member. Admins or players with `nucleation.bypass.plot` can bypass this check. Every column of the region is checked against the plots, so roads and other players' plots inside a selection are found however small they are. If PlotSquared cannot be asked, the action is refused.
- **Automatic cleanup on plot events:** Clearing (`/plot clear`), deleting (`/plot delete`), or unlinking (`/plot unlink`) a plot automatically unbinds any overlapping Nucleation regions so no stale native simulation state is left behind.

---

## Quickstart (In-Game)

All commands use **`/nuc`** (alias `/nucleation`). Run `/nuc` with no arguments for the interactive clickable chat menu.

```text
# 1. Bind a region (WorldEdit/FAWE selection or explicit coordinates)
//pos1
//pos2
/nuc bind my_door
# or: /nuc bind my_door 0 64 0 32 96 32

# 2. Accelerate, slow down, or warp
/nuc rate 0.25             # 0.25× slow-motion (5 TPS)
/nuc rate 200              # 200× speed (4,000 TPS) while the server stays at 20 TPS
/nuc warp 50000            # non-blocking background warp with live updates
/nuc warp idle             # warp until the contraption settles

# 3. Inspect with HUD, shaders, probes & oscilloscope
/nuc hud                   # toggle live ActionBar telemetry
/nuc shader frame          # switch GLSL boundary shader style
/nuc probe wand            # click blocks to attach live oscilloscope channels
/nuc scope                 # spawn floating 3D multi-channel oscilloscope
```

---

## Command Reference

When `[region]` is omitted, commands automatically target the region you are inside or nearest to.

### Regions & Time Control
| Command | Description |
|---|---|
| `/nuc` · `/nuc help` | Open clickable region menu or quick guide |
| `/nuc list` (alias `regions`) · `/nuc status [region]` | List bound regions or inspect live TPS, tier, JIT size, and deltas |
| `/nuc bind [plot] [name] [x1 y1 z1 x2 y2 z2]` · `/nuc rebind [region]` | Bind WorldEdit/FAWE selection, current PlotSquared plot, or coordinates; re-snapshot world blocks |
| `/nuc unbind [region\|all]` | Flush final blocks & pending ticks back to vanilla and unbind |
| `/nuc tps <0.2..2000000\|reset> [region]` · `/nuc rate <0.05..100000> [region]` | Set target TPS directly or via speed multiplier (`1` = 20 TPS, `0.25` = 5 TPS, `200` = 4,000 TPS) |
| `/nuc pause [region]` · `/nuc resume [region]` · `/nuc step [ticks] [region]` | Freeze, resume, or single-step exact ticks |
| `/nuc warp <ticks\|idle> [region]` · `/nuc stop [region]` | Run background async warp or cancel it |
| `/nuc use <x y z> [region]` | Trigger a lever/button/door interaction inside a region |
| `/nuc save [region]` (alias `checkpoint`) · `/nuc rewind [region]` (alias `reset`) | Instant in-memory snapshot & rewind |
| `/nuc record [on\|off\|clear] [region]` · `/nuc back [ticks]` · `/nuc fwd [ticks]` · `/nuc scrub <frame>` | Record and scrub backward/forward through tick history |

### Visuals, Shaders, Probes & Analysis
| Command | Description |
|---|---|
| `/nuc hud [compact\|cockpit\|debug\|probes\|timing\|boss\|off]` · `/nuc hud widget <w> [on\|off]` | Composable HUD presets (default `compact`) and individual widget toggles |
| `/nuc hud pin [here\|face <dir>\|preset <p>\|widget <w> [on\|off]\|scale <f>\|off] [region]` | Pin & customize composable 3D `TextDisplay` panels on region surfaces or world space |
| `/nuc break <ch> [rising\|falling\|gt <n>\|lt <n>\|eq <n>] [region]` · `/nuc break arm\|clear` | Hardware debugger breakpoint: auto-records history & pauses on exact trigger tick |
| `/nuc update [check\|apply\|ci]` | Check GitHub Releases (or CI artifacts with token) and stage update in `plugins/update/` |
| `/nuc visual <all\|nodust\|display\|map> [region]` | Filter visual block updates for massive builds (simulation stays 100% vanilla-exact) |
| `/nuc sync [region]` · `/nuc flush <ticks>` · `/nuc budget <ms>` | Force sync or tune visual flush interval & per-tick ms budget |
| `/nuc shader <field\|frame\|grid\|corners\|wavefront\|heatmap\|activity\|off\|pack> [region]` | Configure GLSL region shader style or resend resource pack |
| `/nuc probe [wand\|add <label>\|bus <label> [bits]\|list\|remove <ch>\|clear]` | Attach unlimited probes or auto-probe a multi-bit redstone bus |
| `/nuc scope [off\|export\|trigger <ch> <rising\|falling\|gt\|lt\|eq>\|arm]` | Control floating 3D oscilloscope, hardware triggers, and `.vcd` export |
| `/nuc fuzz <quick\|seeds N\|locationality WxHxL\|spam csv\|replay seed> [door\|storage\|shulker\|farm]` | Multi-threaded seed & reliability fuzzing |
| `/nuc evolve [gens] [pop] [fast\|door\|storage\|shulker\|repair]` · `/nuc evolve apply [region]` | Genetic timing/layout optimizer with one-click apply |

### Omni-Wand, Building and Routing

<p align="center">
<img src="../../docs/media/omni-wand-dock.png" width="820" alt="The five Omni-Wand modes with their in-game models, controls, and the glass toolbar shown above the hotbar">
</p>

| Command | Description |
|---|---|
| `/nuc wand [bus\|path\|probe\|stack\|inspect]` | Give yourself the Omni-Wand, or switch its mode. **`F`** / **`Shift+F`** cycles modes in hand |
| `/nuc bus [wand\|go\|pin src\|dst <pos>\|swap\|list\|clear\|undo]` (aliases `route`, `autobus`) | Pick pins and route a multi-bit redstone bus |
| `/nuc bus wp [list\|add [pos]\|pop\|clear]` · `/nuc bus set <block\|equalize\|margin\|refresh\|staircap\|paintfloor\|antitwist\|analog\|bridge> <value>` | Waypoints and [router settings](../README.md#auto-bus-router) |
| `/nuc sdf [list\|<preset\|expression>] [radius] [material]` · `/nuc shape <type> [radius] [height] [hollow] [material]` | Generate SDF and parametric shapes |
| `/nuc voxelize <file> [size] [palette] [shell]` | Turn a `.glb`, `.gltf` or `.obj` into blocks |
| `/nuc stack [detect] [region]` · `/nuc stack resize [index] <units>` | Detect repeating structure and change its length |
| `/nuc palette <from> <to> [steps] [palette] [distinct]` · `/nuc recolor <palette> [structures\|all\|tint:#hex] [region]` | OKLab block gradients and in-place recoloring |
| `/nuc drc [region]` · `/nuc inspect [region]` · `/nuc diff <a> [b] [preset]` | Design-rule check, statistics, structural diff |
| `/nuc export <file> [format] [region]` · `/nuc save <file> [format] [region]` | Write `schem`, `litematic`, `nbt`, `snbt`, `mcstructure`, `glb` or `usdz` |
| `/nuc blockinfo [id]` · `/nuc normalize [canonical\|registry_safe] [region]` | Block lookup and palette cleanup |

### Schematic Ghosts
| Command | Description |
|---|---|
| `/nuc paste <file>` (alias `load`) | Preview a schematic from `plugins/Nucleation/schematics/` or the plugin's own `schematics/` folder |
| `/nuc rotate` · `lock` · `nudge <dx dy dz>` · `confirm` · `cancel` · `undo` | Place the ghost, or revert the last placement |

### Differences from Fabric
- Engine flags sit at the top level here (`/nuc jit true`); on Fabric they live under `/nuc set`.
- Remote workers, the sidebar HUD preset and `follow` for flying machines are Fabric only.
- `/nuc use`, `/nuc rebind`, `/nuc checkpoint` and `/nuc reset` are Spigot only.

### Engine Flags
- `/nuc jit <true|false> [region]` — toggle Tier 2 Cranelift native JIT
- `/nuc fastwire <true|false> [region]` — toggle fast redstone wire collapsing
- `/nuc stretch <true|false> [region]` — stretch fast (`>20 TPS`) boundary pulses onto 20 TPS vanilla buses
- `/nuc autocompile <true|false> [region]` — toggle automatic tier promotion after edits
- `/nuc keeploaded <true|false> [region]` — keep region chunks force-loaded

---

## Configuration (`plugins/NucleationTick/config.yml`)

```yaml
max-region-volume: 128000000
max-warp-ticks: 10000000
default-flush-budget-ms: 12
default-visual-mode: all       # all | nodust | display | map
default-shader-style: frame    # field | frame | grid | corners | wavefront | heatmap | off

history:                       # limits on the recorded tick history of each region
  max-frames: 4096             # 0 = the engine's limit of 4096
  max-memory-mb: 512           # 0 = no limit

shader-pack:
  enabled: true                # false leaves the HTTP API below running, on the same port
  port: 0                      # 0 = Minecraft port - 1
  public-host: ""              # set public IP/domain if behind NAT or reverse proxy
  url: ""                      # optional external pack URL override

plotsquared:
  enabled: true
  enforce-plot-bounds: true     # require bound regions to stay inside plots the player can build in
  allow-members: true           # allow plot members (not just owners/trusted) to control regions
  auto-bind-current-plot: true  # allow `/nuc bind` or `/nuc bind plot` without a WorldEdit selection
  auto-unbind-on-clear: true    # auto-unbind regions when a plot is cleared, deleted, or unlinked

limits:
  default-max-regions: 2        # overridden per-rank via LuckPerms meta `nucleation.max-regions`
  default-max-tps: 200.0        # overridden per-rank via LuckPerms meta `nucleation.max-tps`
  default-max-volume: 131072    # overridden per-rank via LuckPerms meta `nucleation.max-volume`
  default-max-warp: 100000      # overridden per-rank via LuckPerms meta `nucleation.max-warp`

api:
  enabled: true
  token: ""                    # Bearer token; when blank, only localhost can connect
  allow-remote: false
```

---

## Building from Source

```bash
# 1. Build native Rust JNI library (from repo root)
cargo build --release -p mc-tick-jni

# 2. Build Paper/Spigot plugin JAR (automatically bundles :common & natives)
cd minecraft
./gradlew :spigot-plugin:build --no-daemon
```

Output JAR: `minecraft/spigot-plugin/build/libs/nucleation-tick-spigot-*.jar`
