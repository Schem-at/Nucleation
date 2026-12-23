# Nucleation Tick Engine — Paper / Spigot Plugin

**Run individual 3D regions of a live Paper / Spigot 1.21+ server from 0.05× slow-motion up to 100,000× speed** on Nucleation's native Rust `mc-tick` + **Cranelift JIT** engine, while the rest of the server stays at 20 TPS.

- **All-in-one plugin JAR** — bundles `:common` and `libmc_tick_jni` native libraries for Linux (`x86_64`, `arm64`), macOS (`arm64`), and Windows (`x86_64`) with zero manual `.so`/`.dylib` setup.
- **Full redstone & contraption toolkit** — vanilla tick-exact redstone/pistons/hoppers/minecarts/items, custom GLSL region shaders, unlimited multimeter probes + floating 3D oscilloscope, checkpoints & time-travel scrubbing, map display tick-warp sync, seed fuzzing, and genetic optimization.
- **Optional WorldEdit / FastAsyncWorldEdit integration** — auto-detects WorldEdit & FAWE selections for `/nuc bind`.

> Looking for the Fabric 26.3 server/client mods or an overview of all Minecraft modules? See [`minecraft/fabric-server/README.md`](../fabric-server/README.md), [`minecraft/fabric-client/README.md`](../fabric-client/README.md), and [`minecraft/README.md`](../README.md).

---

## Requirements & Installation

- **Server:** Paper, Purpur, or Spigot **`1.21+`** (API `1.21`, Java **`21+`**)
- **Optional:** WorldEdit or FastAsyncWorldEdit (`softdepend`)

### Install
1. Download `nucleation-tick-spigot-v*.jar` from **[GitHub Releases](https://github.com/Schem-at/Nucleation/releases)**.
2. Drop it into `<server>/plugins/`.
3. Restart the server. On startup you should see `NucleationTick` load the bundled native `mc-tick` + Cranelift JIT library and start the optional built-in shader/HUD resource pack server.

---

## Permissions

| Permission | Default | Description |
|---|---|---|
| `nucleation.admin` | `op` | Full access to `/nuc` / `/nucleation` commands, regions, probes, oscilloscope, and fuzzing |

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
| `/nuc bind <name> [x1 y1 z1 x2 y2 z2]` · `/nuc rebind [region]` | Bind WorldEdit/FAWE selection or coordinates; re-snapshot world blocks |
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

### Engine Flags
- `/nuc jit <true|false> [region]` — toggle Tier 2 Cranelift native JIT
- `/nuc fastwire <true|false> [region]` — toggle fast redstone wire collapsing
- `/nuc stretch <true|false> [region]` — stretch fast (`>20 TPS`) boundary pulses onto 20 TPS vanilla buses
- `/nuc autocompile <true|false> [region]` — toggle automatic tier promotion after edits
- `/nuc keeploaded <true|false> [region]` — keep region chunks force-loaded

---

## Configuration (`plugins/NucleationTick/config.yml`)

```yaml
max-region-volume: 16777216
max-warp-ticks: 10000000
default-flush-budget-ms: 12
default-visual-mode: all       # all | nodust | display | map
default-shader-style: frame    # field | frame | grid | corners | off

shader-pack:
  enabled: true
  port: 0                      # 0 = auto-pick free port
  public-host: ""              # set public IP/domain if behind NAT or reverse proxy
  url: ""                      # optional external pack URL override

api:
  enabled: true
  token: ""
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
