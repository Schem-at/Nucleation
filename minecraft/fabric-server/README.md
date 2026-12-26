# Nucleation Tick Engine — Fabric 26.3 Server Mod

**Run individual 3D regions of a live Minecraft 26.3 Fabric server from 0.2 TPS slow-motion up to 100,000+ TPS** on Nucleation's native Rust `mc-tick` + **Cranelift JIT** engine, while the rest of the server stays untouched at 20 TPS.

- **Vanilla tick-exact** redstone, pistons, observers, hoppers, comparators, containers, minecarts, items, arrows, wind charges, and flying machines.
- **All-in-one JAR** — ships with bundled `libmc_tick_jni` native libraries for Linux (`x86_64`, `arm64`), macOS (`arm64`), and Windows (`x86_64`).
- **Built-in 2× HiDPI glass HUD & custom shaders** — modular `HudKit` presets (`compact`, `cockpit`, `debug`, `sidebar`, `boss`), 3D surface-pinned telemetry panels, unlimited redstone multimeter probes + floating 3D oscilloscope, and bright 3D schematic placement ghosts.
- **Optional G4mespeed & remote compute offloading** — integrates natively with G4mespeed (plus optional [`nucleation-client`](../fabric-client/README.md)) and can offload heavy regions to standalone [`nucleation-worker`](../../services/worker/README.md) daemons.

> Looking for the Paper/Spigot plugin or an overview of all Minecraft modules? See [`minecraft/spigot-plugin/README.md`](../spigot-plugin/README.md) and [`minecraft/README.md`](../README.md).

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
1. Download `nucleation-tick-<version>.jar` from **[GitHub Releases](https://github.com/Schem-at/Nucleation/releases)**.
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

> The **Omni-Wand**, its **Glass Dock**, the Core library commands (`/nuc sdf`, `shape`, `voxelize`, `export`, `palette`, `recolor`, `autostack`, `diff`, `drc`) and the HTTP API work the same on Fabric and Spigot. They are described in [`minecraft/README.md`](../README.md#omni-wand--glass-dock).

### Regions, Placement Ghosts & Flying Machines
| Command | Description |
|---|---|
| `/nuc` | Interactive clickable region dashboard in chat |
| `/nuc list` · `/nuc status [name]` | List all bound regions or inspect TPS, execution tier, JIT bytes, and bottleneck |
| `/nuc bind [name]` · `/nuc bind <name> <from> <to>` | Bind your WorldEdit selection or explicit coordinates |
| `/nuc unbind [name\|all]` | Flush final blocks & pending ticks back to vanilla and unbind |
| `/nuc paste <file>` (alias `/nuc load`) | Aim & preview `.schem`, `.litematic`, or `.snbt` files placed in `config/nucleation/schematics/` (or WorldEdit schematics) |
| `/nuc confirm` · `/nuc rotate` · `/nuc lock` · `/nuc nudge <dx dy dz>` · `/nuc cancel` · `/nuc undo` | Place, rotate, lock, nudge, cancel, or undo the 3D ghost |
| `/nuc follow <true\|false> [name]` | Auto-expand & shift region bounds to track flying machines |

### Speed, Warping, Checkpoints & Time-Travel Scrubbing
| Command | Description |
|---|---|
| `/nuc tps <0.2..2000000\|reset> [name]` | Set target TPS directly (fractional slow-mo or ultra-fast) |
| `/nuc rate <multiplier> [name]` | Set raw tick multiplier (`0.1` = 2 TPS, `200` = 4,000 TPS) |
| `/nuc pause [name]` · `/nuc resume [name]` · `/nuc step [ticks] [name]` | Freeze, resume, or step exact gameticks |
| `/nuc warp <ticks\|quiescent> [name]` · `/nuc stop [name]` | Background async warp with live 20 Hz updates; `quiescent` stops when settled |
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
| `/nuc flush <ticks>` · `/nuc budget <ms>` · `/nuc sync [name]` | Tune visual flush cadence/budget or force immediate full sync |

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

### Remote Compute Workers (`nucleation-worker`)
| Command | Description |
|---|---|
| `/nuc worker connect <host:port> [token]` | Connect to a standalone [`nucleation-worker`](../../services/worker/README.md) daemon |
| `/nuc worker migrate <name> <remote\|local>` | Live-migrate a region between local JNI and the remote worker |
| `/nuc worker status` | Show remote CPU cores, RTT, active regions, and total sim ticks served |
| `/nuc worker local` · `/nuc worker disconnect` | Keep local default or migrate all remote regions home and disconnect |

### Engine Flags
- `/nuc jit <true|false> [name]` — toggle Tier 2 Cranelift native machine-code JIT
- `/nuc fastwire <true|false> [name]` — toggle opt-in fast redstone wire-network collapsing
- `/nuc stretch <true|false> [name]` — stretch fast (`>20 TPS`) boundary pulses onto 20 TPS vanilla buses
- `/nuc autocompile <true|false> [name]` — toggle automatic tier promotion after edits
- `/nuc keeploaded <true|false> [name]` — keep region chunks force-loaded

---

## Automatic Execution Tiers

1. **Tier 2 (`CraneliftJIT`)** — Pure logic networks (repeaters, comparators, torches, wires, lamps, levers, buttons, static containers) compile automatically to native `x86_64` / `aarch64` machine code.
2. **Tier 1 (`LiveCompiled`)** — Complex redstone + pistons + observers + crafters + hoppers run on `mc-tick`'s hybrid compiled engine with seamless bailout/re-entry.
3. **Tier 0 (`Dynamic`)** — Entity-rich contraptions (minecarts, items, arrows, wind charges, Breeze) run in full vanilla-exact `mc-tick` with live player syncing and boundary hand-off.

---

## Configuration

Created automatically at `<server>/config/nucleation/config.json`:
- Built-in HTTP resource-pack server (`packEnabled`, `packPort`, `packPublicHost`, `packUrl`) serving GLSL shaders and 2× HiDPI `HudKit` sprites automatically to joining players.
- Optional **LuckPerms Fabric** default rank limits (`defaultMaxRegions`, `defaultMaxTps`, `defaultMaxVolume`, `defaultMaxWarp`), dynamically overridable per group via LuckPerms meta (`nucleation.max-tps`, `nucleation.max-volume`, `nucleation.max-warp`, `nucleation.max-regions`) or permission suffixes (`nucleation.limit.tps.<N>`, etc.). Bypassed by `nucleation.admin` / `nucleation.bypass.limits` or OP level 2 when LuckPerms is absent.
- Optional startup remote worker (`workerEndpoint`, `workerToken`, `workerDefault`, or env vars `NUCLEATION_WORKER_ENDPOINT`, `NUCLEATION_WORKER_TOKEN`, `NUCLEATION_WORKER_DEFAULT`).
- Persisted regions & 3D pinned HUDs are saved automatically per world in `nucleation-regions.json`.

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
