<div align="center">

# Nucleation for Fabric Servers

**Run individual 3D regions of a Minecraft 26.3 server at their own tick rate, from 0.2 TPS slow motion to thousands of TPS, while everything else stays at 20.**

[Install](#requirements--installation) · [Quickstart](#60-second-quickstart) · [Commands](#command-reference) · [Tiers](#execution-tiers) · [Config](#configuration) · [Build](#building-from-source) · [All modules](../README.md)

<img src="../../docs/media/mctick-sim.gif" width="720" alt="A 6x6 sliding piston door closing and reopening one game tick at a time, with a bar chart of blocks changed on each tick">

</div>

- **Vanilla tick-exact** redstone, pistons, observers, hoppers, comparators, containers, minecarts, items, arrows, wind charges, and flying machines.
- **Omni-Wand, Auto-Bus and in-world building** — one tool for bus routing, waypoints, probes, auto-stack and inspection, plus SDF, voxelizer and recolor commands.
- **[Web workbench](../README.md#web-workbench)** — live telemetry, oscilloscope and building tools in the browser, served by the mod.
- **All-in-one JAR** — ships with bundled `libmc_tick_jni` native libraries for Linux (`x86_64`), macOS (`arm64`), and Windows (`x86_64`).
- **Built-in 2× HiDPI glass HUD & custom shaders** — modular `HudKit` presets (`compact`, `cockpit`, `debug`, `sidebar`, `boss`), 3D surface-pinned telemetry panels, unlimited redstone multimeter probes + floating 3D oscilloscope, and bright 3D schematic placement ghosts.
- **Optional G4mespeed & remote compute offloading** — integrates natively with G4mespeed (plus optional [`nucleation-client`](../fabric-client/README.md)) and can offload heavy regions to standalone [`nucleation-worker`](../../services/worker/README.md) daemons.

> Looking for the Paper/Spigot plugin or an overview of all Minecraft modules? See [`minecraft/spigot-plugin/README.md`](../spigot-plugin/README.md) and [`minecraft/README.md`](../README.md).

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

- **Minecraft:** `26.3` (Java `25`)
- **Required:** Fabric Loader `>= 0.18.0`, Fabric API
- **Optional:**
  - **LuckPerms (Fabric)** — enables granular per-subcommand permissions (`nucleation.use`, `bind`, `speed`, `debug`, `lab`, `paste`, `worker`, `update`) and dynamic per-rank numeric caps via LuckPerms meta; falls back seamlessly to vanilla OP level 2 when absent
  - **WorldEdit** — enables `/nuc bind` directly from your `//pos1` / `//pos2` selection
  - **G4mespeed** — enables native per-region speed hotkeys and `/tps` routing inside bound regions
  - **[`nucleation-client`](../fabric-client/README.md)** — optional client mod for per-region isolated smooth slow-motion animations

### Install

> [!NOTE]
> These docs track `master`. The Omni-Wand, Auto-Bus router, core building commands and web workbench are newer than the v0.22.0 release; until a later release is published, [build from source](#building-from-source) to get them.

1. Download `nucleation-tick-<version>.jar` (named `nucleation-tick-fabric-v*.jar` up to v0.22.0) from **[GitHub Releases](https://github.com/Schem-at/Nucleation/releases)**.
2. Drop it into `<server>/mods/`.
3. Start the server and check for:
   ```text
   [nucleation-tick] Loaded native mc-tick + Cranelift JIT backend from jar:/natives/...
   ```
   *(To override the bundled native library, pass `-Dnucleation.native.path=/path/to/libmc_tick_jni.so`.)*

---

## 60-Second Quickstart

All commands use **`/nuc`** (alias `/nucleation`, OP level 2). Run `/nuc` with no arguments to open the interactive clickable menu in chat.

```text
# 1. Paste a schematic (.schem, .litematic, .snbt) with a live 3D ghost — or bind a WorldEdit selection
/nuc paste 6x6_sliding_door.snbt   # aim, /nuc rotate, /nuc lock, /nuc confirm (/nuc undo to revert)
# or: //pos1, //pos2, /nuc bind my_door

# 2. Control speed (0.2 TPS slow-mo up to 2,000,000 TPS)
/nuc tps 2                         # 0.1× slow-motion to watch every piston gametick
/nuc tps 4000                      # 200× speed while the rest of the server stays at 20 TPS
/nuc tps reset                     # back to 20 TPS (1×)

# 3. Turn on the 2× HiDPI glass HUD or pin a 3D panel onto the region
/nuc hud cockpit                   # slim adaptive glass pills + live 8-bar scope & cloud RTT
/nuc hud compact                   # minimal single pill above the hotbar
/nuc hud debug                     # right-edge Sidebar card + Cockpit bar together
/nuc hud pin                       # pin a 3D glass telemetry panel onto the nearest region face
```

---

## Command Reference

When `[name]` is omitted, commands target the region you are inside, looking at, or closest to.

### Regions, Placement Ghosts & Flying Machines
| Command | Description |
|---|---|
| `/nuc` | Interactive clickable region dashboard in chat |
| `/nuc list` · `/nuc status [name]` | List all bound regions or inspect TPS, execution tier, JIT bytes, and bottleneck |
| `/nuc bind [name]` · `/nuc bind <name> <from> <to>` | Bind your WorldEdit selection or explicit coordinates |
| `/nuc unbind [name\|all]` | Flush final blocks & pending ticks back to vanilla and unbind |
| `/nuc paste <file>` (alias `/nuc load`) | Aim & preview `.schem`, `.litematic`, or `.snbt` and other schematic files from `config/nucleation/structures/`, `config/worldedit/schematics/` or `<server>/schematics/` |
| `/nuc confirm` · `/nuc rotate` · `/nuc lock` · `/nuc nudge <dx dy dz>` · `/nuc cancel` · `/nuc undo` | Place, rotate, lock, nudge, cancel, or undo the 3D ghost |
| `/nuc set follow <true\|false> [name]` | Auto-expand & shift region bounds to track flying machines. `/nuc rewind` takes a moved region back to where it was saved and puts the terrain it crossed back; its tick history starts over at each move |

### Speed, Warping, Checkpoints & Time-Travel Scrubbing
| Command | Description |
|---|---|
| `/nuc tps <0.2..2000000\|reset> [name]` | Set target TPS directly (fractional slow-mo or ultra-fast) |
| `/nuc rate <multiplier> [name]` | Set raw tick multiplier (`0.1` = 2 TPS, `200` = 4,000 TPS) |
| `/nuc pause [name]` · `/nuc resume [name]` · `/nuc step [ticks] [name]` | Freeze, resume, or step exact gameticks |
| `/nuc warp <ticks\|idle> [name]` · `/nuc stop [name]` | Background async warp with live 20 Hz updates; `idle` stops when settled |
| `/nuc save [name]` · `/nuc rewind [name]` | Instant in-memory checkpoint & sub-millisecond rewind |
| `/nuc record <on\|off\|clear> [name]` | Record a ring buffer of tick frames for scrubbing |
| `/nuc back [ticks]` · `/nuc fwd [ticks]` · `/nuc scrub <frame>` | Scrub backward and forward through recorded ticks |

### HUD, 3D Pinned Panels, Shaders & Visual Filters
| Command | Description |
|---|---|
| `/nuc hud [compact\|cockpit\|debug\|probes\|timing\|sidebar\|boss\|off]` | Switch HUD preset (default `compact`) or open clickable HUD & widget controls |
| `/nuc hud widget <speed\|scope\|probes\|timing\|status> [on\|off]` | Toggle individual composable HUD widgets |
| `/nuc hud pin [here\|face <dir>\|preset <p>\|widget <w> [on\|off]\|scale <f>\|off] [name]` | Pin & customize composable 3D glass panels on a region face or in world space |
| `/nuc update [check\|apply\|ci]` | Check GitHub Releases (or GitHub Actions CI artifacts with token) and self-update into `mods/` |
| `/nuc shader <field\|frame\|grid\|corners\|wavefront\|heatmap\|off> [name]` | Switch custom GLSL region shader style (`/nuc shader pack` re-sends resource pack) |
| `/nuc shader activity [true\|false] [name]` | Toggle live redstone activity highlight voxels |
| `/nuc visual <all\|nodust\|display\|map> [name]` | Filter visual block updates for massive builds (simulation remains 100% vanilla-exact) |
| `/nuc visual skip <wire\|diodes\|torches\|internal\|maponly> <true\|false> [name]` | Fine-grained visual skip flags |
| `/nuc set flush <1..200> [name]` · `/nuc set budget <ms> [name]` · `/nuc sync [name]` | Tune visual flush cadence/budget or force immediate full sync |

### Multimeter Probes, Oscilloscope, Fuzzing & Genetic Optimizer
| Command | Description |
|---|---|
| `/nuc probe [pos]` · `/nuc probe add <label> [pos]` · `/nuc probe bus <label> [bits]` · `/nuc probe wand` | Attach individual probes, auto-probe a multi-bit bus, or grab the probe wand |
| `/nuc probe list` · `/nuc probe remove <ch>` · `/nuc probe clear` | Manage attached probe channels |
| `/nuc break <ch> [rising\|falling\|gt <n>\|lt <n>\|eq <n>] [name]` · `/nuc break arm\|clear` | Hardware breakpoint: auto-records history & pauses on the exact trigger tick with scrub controls |
| `/nuc scope [pos yaw]` · `/nuc scope off` | Spawn or hide the floating 3D multi-channel oscilloscope |
| `/nuc scope trigger <free\|ch rising\|falling\|gt\|lt\|eq [n] [single]>` · `/nuc scope arm` · `/nuc scope export` | Hardware-style trigger controls and `.vcd` waveform export (GTKWave / Surfer) |
| `/nuc fuzz quick [door\|storage\|shulker\|farm]` | Multi-threaded seed fuzzing to catch rare RNG/item-trajectory failures |
| `/nuc fuzz seeds <N>` · `locationality <WxHxL>` · `spam <delays>` · `replay <seed>` | Targeted reliability tests and deterministic seed replay |
| `/nuc evolve [gens] [pop] [fast\|door\|storage\|shulker\|repair]` · `/nuc evolve apply` | Evolutionary timing/layout optimizer with one-click world apply |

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

### Remote Compute Workers (`nucleation-worker`)
| Command | Description |
|---|---|
| `/nuc worker connect <host:port> [token]` | Connect to a standalone [`nucleation-worker`](../../services/worker/README.md) daemon |
| `/nuc worker migrate <name> <remote\|local>` | Live-migrate a region between local JNI and the remote worker |
| `/nuc worker status` | Show remote CPU cores, RTT, active regions, and total sim ticks served |
| `/nuc worker local` · `/nuc worker disconnect` | Keep local default or migrate all remote regions home and disconnect |

### Engine Flags
- `/nuc set jit <true|false> [name]` — toggle Tier 2 Cranelift native machine-code JIT
- `/nuc set fastwire <true|false> [name]` — toggle opt-in fast redstone wire-network collapsing
- `/nuc set stretch <true|false> [name]` — stretch fast (`>20 TPS`) boundary pulses onto 20 TPS vanilla buses
- `/nuc set autocompile <true|false> [name]` — toggle automatic tier promotion after edits
- `/nuc set keeploaded <true|false> [name]` — keep region chunks force-loaded
- `/nuc set reload [name]` · `/nuc set outline [seconds] [name]` — re-read blocks from the world, or flash the region border

---

## Execution Tiers

1. **Tier 2 (`CraneliftJIT`)** — Pure logic networks (repeaters, comparators, torches, wires, lamps, levers, buttons, static containers) compile automatically to native `x86_64` / `aarch64` machine code.
2. **Tier 1 (`LiveCompiled`)** — Complex redstone + pistons + observers + crafters + hoppers run on `mc-tick`'s hybrid compiled engine with seamless bailout/re-entry.
3. **Tier 0 (`Dynamic`)** — Entity-rich contraptions (minecarts, items, arrows, wind charges, Breeze) run in full vanilla-exact `mc-tick` with live player syncing and boundary hand-off.

---

## Configuration

Created automatically at `<server>/config/nucleation/config.json`:
- Built-in HTTP resource-pack server (`packEnabled`, `packPort`, `packPublicHost`, `packUrl`) serving GLSL shaders and 2× HiDPI `HudKit` sprites automatically to joining players. It also hosts the [web workbench](../README.md#web-workbench) and live API (`apiEnabled`, `apiToken`, `apiAllowRemote`), which keep running with the pack turned off.
- Tick history: `historyMaxFrames` (4096) and `historyMaxMemoryMb` (512) limit what `/nuc record` and breakpoints keep for each region. A long recording of a large region is cut short to fit.
- Optional **LuckPerms Fabric** default rank limits (`defaultMaxRegions`, `defaultMaxTps`, `defaultMaxVolume`, `defaultMaxWarp`), dynamically overridable per group via LuckPerms meta (`nucleation.max-tps`, `nucleation.max-volume`, `nucleation.max-warp`, `nucleation.max-regions`) or permission suffixes (`nucleation.limit.tps.<N>`, etc.). Bypassed by `nucleation.admin` / `nucleation.bypass.limits` or OP level 2 when LuckPerms is absent.
- Optional startup remote worker (`workerEndpoint`, `workerToken`, `workerDefault`, or env vars `NUCLEATION_WORKER_ENDPOINT`, `NUCLEATION_WORKER_TOKEN`, `NUCLEATION_WORKER_DEFAULT`).
- Persisted regions & 3D pinned HUDs are saved automatically per world in `nucleation-regions.json`. A restarted server continues each region from the blocks in the world, also one that was loaded from a `.snbt` file. The simulated entities of such a region are saved at shutdown, with these exceptions: arrows, wind charges, riders on riders, furnace minecart fuel, and the egg timer of chickens. After a crash the region goes on without its entities' contents.

---

## Building from Source

```bash
# 1. Build native Rust JNI library (from repo root)
cargo build --release -p mc-tick-jni

# 2. Build Fabric 26.3 server JAR (automatically bundles :common)
cd minecraft
./gradlew :fabric-server:build --no-daemon
```

Output JAR: `minecraft/fabric-server/build/libs/nucleation-tick-*.jar`
