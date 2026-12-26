<div align="center">

<img src="docs/media/readme-hero.png" width="100%" alt="Nucleation: build, simulate and route Minecraft redstone">

**A Minecraft schematic engine, vanilla-accurate tick simulator and redstone router, written in Rust.**<br>
Use it as a library in seven languages, a command-line tool, a Fabric or Paper/Spigot mod, or an MCP server for agents.

[![GitHub Release](https://img.shields.io/github/v/release/Schem-at/Nucleation)](https://github.com/Schem-at/Nucleation/releases)
[![Crates.io](https://img.shields.io/crates/v/nucleation.svg)](https://crates.io/crates/nucleation)
[![npm](https://img.shields.io/npm/v/nucleation.svg)](https://www.npmjs.com/package/nucleation)
[![PyPI](https://img.shields.io/pypi/v/nucleation.svg)](https://pypi.org/project/nucleation)
[![Dev Tiers](https://github.com/Schem-at/Nucleation/actions/workflows/dev-tiers.yml/badge.svg)](https://github.com/Schem-at/Nucleation/actions/workflows/dev-tiers.yml)
[![Docs](https://github.com/Schem-at/Nucleation/actions/workflows/docs.yml/badge.svg)](https://schem-at.github.io/Nucleation/)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)

**[Showcase](#showcase)** · **[What it does](#what-nucleation-does)** · **[Architecture](#architecture)** · **[Quickstart](#quickstart)** · **[Minecraft mods](minecraft/README.md)** · **[MCP server](services/mcp/README.md)** · **[Guides](#guides)** · **[Docs site](https://schem-at.github.io/Nucleation/)**

</div>

## Showcase

Every image here was rendered by Nucleation or captured from its own interface.

### Step redstone one tick at a time

<div align="center">
<img src="docs/media/mctick-sim.gif" width="760" alt="A 6x6 sliding piston door closing and reopening one game tick at a time, with a bar chart of blocks changed on each tick">
<br><sub>A 6×6 sliding door in <a href="crates/mc-tick/README.md"><code>mc-tick</code></a>. The bars count blocks changed on each game tick.</sub>
</div>

### Route a whole bus around an obstacle

<div align="center">
<img src="docs/media/autobus-route.gif" width="760" alt="An 8-bit color-coded redstone bus being placed lane by lane around an obstacle, then carrying a signal to eight lamps">
<br><sub>Eight bits steered past a tower by two waypoints. The <a href="minecraft/README.md#auto-bus-router">Auto-Bus router</a> placed 848 blocks and matched every lane's delay, so all eight lamps light on the same tick.</sub>
</div>

### Generate, voxelize, recolor, extend

<div align="center">
<img src="docs/media/core-pillars.png" width="900" alt="Four renders: an SDF Mandelbulb, a voxelized duck, a torus knot before and after recoloring, and a two-bay viaduct extended to six bays">
</div>

### Work inside Minecraft

<div align="center">
<img src="docs/media/omni-wand-dock.png" width="900" alt="The five Omni-Wand modes with their in-game models, controls, and the glass toolbar shown above the hotbar">
<br><sub>The <a href="minecraft/README.md#omni-wand">Omni-Wand</a>: one tool, five modes. Press <kbd>F</kbd> to switch.</sub>
</div>

### Or from the browser

<div align="center">
<img src="docs/media/workbench-studio.png" width="900" alt="The web workbench with a region list, live simulation telemetry, a tick scrubber and an oscilloscope">
<br><sub>The <a href="minecraft/README.md#web-workbench">web workbench</a> served by the Minecraft mods, shown with demo regions.</sub>
</div>

More builds, each with its code, are in the **[gallery](docs/gallery.md)**.

## What Nucleation Does

| | Pillar | What you get |
|---|---|---|
| 🧊 | **[Core geometry](docs/features/sdf-and-fields.md)** | Read and write `.schem`, `.litematic`, `.nbt`, `.mcstructure` and more. Build with SDF expressions, shapes and brushes, voxelize GLB/OBJ meshes, recolor in OKLab, detect and extend repeating structure |
| ⏱️ | **[Tick simulator](crates/mc-tick/README.md)** | `mc-tick` runs redstone, pistons, fluids and entities in vanilla phase order, checked against captures of the real game. [`mc-tick-jit`](crates/mc-tick-jit/README.md) compiles eligible circuits to native code with Cranelift |
| 🔀 | **[Auto-Bus router](minecraft/README.md#auto-bus-router)** | Multi-bit redstone buses routed around obstacles with repeater insertion, delay matching, waypoints and a design-rule check |
| ⛏️ | **[Minecraft mods](minecraft/README.md)** | Fabric 26.3 and Paper/Spigot 1.21+: per-region tick rates, the Omni-Wand, HUD, probes, oscilloscope, breakpoints and a web workbench |
| 🤖 | **[MCP server and Studio](services/mcp/README.md)** | Agents build, route and simulate in shared workspaces while you watch in a live 3D browser Studio |
| 📦 | **[Seven languages](docs/features/bindings-and-languages.md)** | Rust, Python, JavaScript/TypeScript, Kotlin/JVM, PHP, C and C++ from one API definition |

## Architecture

```mermaid
flowchart TB
  mods["Fabric and Paper/Spigot mods"]
  tools["nucleation CLI, MCP server and Studio"]
  sdk["Python, JS, Kotlin, PHP, C, C++"]
  worker["nucleation-worker (optional)"]
  jni["mc-tick-jni"]
  core["nucleation: formats, SDF, voxelizer, palettes, rendering"]
  jit["mc-tick-jit (Cranelift)"]
  tick["mc-tick"]
  route["nucleation-routing + pnr-core"]
  mods -. "TCP" .-> worker
  mods --> jni
  worker --> jni
  tools --> core
  sdk --> core
  jni --> jit
  jni --> core
  jit --> tick
  core --> tick
  core --> route
```

## Quickstart

### Rust

```bash
cargo add nucleation
```

```rust
use nucleation::UniversalSchematic;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut stack = UniversalSchematic::new("stack".into());
    stack.fill_cuboid_str((-3, 0, -3), (3, 0, 3), "minecraft:polished_deepslate");
    stack.fill_cuboid_str((-2, 1, -2), (2, 1, 2), "minecraft:light_blue_concrete");
    stack.set_block_from_string(0, 2, 0, "minecraft:emerald_block")?;

    std::fs::write("stack.schem", stack.to_schematic()?)?;
    Ok(())
}
```

<details>
<summary><b>Python and JavaScript</b></summary>

```bash
pip install nucleation     # CPython 3.12+
npm install nucleation     # Node 18+ or a bundler
```

```python
from nucleation import Schematic

stack = Schematic.create("stack")
stack.fill_cuboid(-3, 0, -3, 3, 0, 3, "minecraft:polished_deepslate")
stack.set_block(0, 1, 0, "minecraft:emerald_block")
stack.save_to_file("stack.schem")
```

```js
import { writeFileSync } from "node:fs";
import { Schematic } from "nucleation";

const stack = Schematic.create("stack");
stack.fillCuboid(-3, 0, -3, 3, 0, 3, "minecraft:polished_deepslate");
stack.setBlock(0, 1, 0, "minecraft:emerald_block");
writeFileSync("stack.schem", Buffer.from(stack.toSchematicB64(), "base64"));
```

Kotlin/JVM, PHP, C and C++ ship as archives on [Releases](https://github.com/Schem-at/Nucleation/releases). See [bindings and languages](docs/features/bindings-and-languages.md).

</details>

### Command line

```bash
git clone https://github.com/Schem-at/Nucleation && cd Nucleation
cargo install --locked --path services/cli

DOOR=crates/mc-tick/tests/corpus/litematics/6x6_sliding_door.litematic

nucleation info $DOOR                                   # size, palette, metadata
nucleation convert $DOOR -o door.schem                  # change format
nucleation sdf --expr 'smin(torus(p, 9, 3), sphere(p, 6), 3)' \
  --block minecraft:prismarine -o ring.schem            # formula to blocks
nucleation render ring.schem -o ring.png                # headless render
nucleation render $DOOR -o door.gif \
  --ticks 48 --use 4:9,3,0 --use 27:9,3,0               # flip the lever, film it
```

Rendering uses the textures of your newest installed Minecraft; pass `--pack` or set `NUCLEATION_PACK` to choose a resource pack. [Scenes and video](docs/cli-scenes-and-video.md) covers cameras, overlays and formats.

### Minecraft server

1. Get the JAR for your server from [Releases](https://github.com/Schem-at/Nucleation/releases), or [build from source](minecraft/README.md#building-from-source) for the newest features:
   - **Fabric 26.3**: `nucleation-tick-<version>.jar` in `mods/`, with Fabric API
   - **Paper / Spigot 1.21+**: `nucleation-tick-spigot-<version>.jar` in `plugins/`
2. In game:

```text
/nuc bind my_door 0 64 0 32 96 32   # or select with WorldEdit and run /nuc bind my_door
/nuc tps 2                          # slow this region down; the server stays at 20 TPS
/nuc hud cockpit                    # live telemetry
/nuc wand                           # the Omni-Wand
```

The [Minecraft guide](minecraft/README.md) has the full command reference. Heavy regions can run on another machine with [`nucleation-worker`](services/worker/README.md).

### MCP server and Studio

```bash
git clone https://github.com/Schem-at/Nucleation && cd Nucleation
./deploy/install/install.sh --start          # Windows: .\deploy\install\install.ps1 -Start
claude mcp add --transport http nucleation http://127.0.0.1:2565/mcp
```

Then open `http://127.0.0.1:2565/?view=overview` to watch workspaces live. [Other clients and options](services/mcp/README.md#client-setup-one-liners).

## Guides

| Topic | Guides |
|---|---|
| **Schematics** | [Basics](docs/features/basics.md) · [Formats and I/O](docs/features/formats-and-io.md) · [Regions and transforms](docs/features/regions-and-transforms.md) · [Block entities and NBT](docs/features/block-entities-nbt.md) · [Versions and translation](docs/features/versions-and-translation.md) · [Provenance](docs/features/schematic-provenance.md) · [Normalization and content policies](docs/features/transformation-policies.md) |
| **Building** | [SDF and fields](docs/features/sdf-and-fields.md) · [Shapes and brushes](docs/features/shapes-and-brushes.md) · [Palettes and color](docs/features/palettes-and-color.md) · [Voxelizing models](docs/features/voxelize.md) · [Composition](docs/features/composition.md) · [Geodata](docs/features/geo.md) |
| **Simulation** | [Tick simulation](docs/features/tick-simulation.md) · [Mechanics notes](docs/features/tick-simulation-mechanics.md) · [Redstone circuits](docs/features/redstone-simulation.md) |
| **Rendering** | [Meshing and rendering](docs/features/meshing-and-rendering.md) · [CLI scenes and video](docs/cli-scenes-and-video.md) · [Animating a build](docs/features/animation.md) |
| **Worlds and data** | [Streaming and worlds](docs/features/streaming-and-worlds.md) · [World segmentation](docs/features/world-segmentation.md) · [Analysis: diff, fingerprint, auto-stack](docs/features/analysis.md) · [Block database](docs/features/block-database.md) · [Storage backends](docs/features/storage.md) |
| **Languages** | [Bindings](docs/features/bindings-and-languages.md) · [Lua and JS scripting](docs/features/scripting.md) · [Documentation index](docs/README.md) |

## Redstone EDA

Electronic design automation for redstone lives in
[`research/redstone-eda/`](research/redstone-eda/README.md) (with the Rust compiler
and P&R libraries in [`crates/nucleation-hdl`](crates/nucleation-hdl/) and
[`crates/nucleation-routing`](crates/nucleation-routing/)): **Verilog in, exhaustively
sim-verified `.schem` out.**

<div align="center">
<a href="research/redstone-eda/README.md"><img src="research/redstone-eda/docs/img/kogge_stone_32bit.png" width="900" alt="A 32-bit Kogge-Stone prefix adder in redstone, 154,152 blocks, emitted by the HDL compiler"></a>
</div>

An HDL compiler (combinational *and* sequential — `always @(posedge clk)`
becomes a characterized DFF bank plus a clock spine), a verified
comparator-cell library, place-and-route (`crates/pnr-core` +
`crates/nucleation-routing`, with DRC/LVS/STA on a generated `Routing`
bridge), an interactive compositor with a
[browser app](apps/eda-studio/README.md), and 18 baked-at-rest artifacts
totalling 221,785 blocks and 2,660 verification checks — up to the 32-bit
Kogge-Stone adder above.

Nothing is trusted because it looks right: every artifact is proven in
[mc-tick](crates/mc-tick), the vanilla-accurate tick simulator, before it is
saved, and is saved settled so what you paste is what was proven.

## Repository Layout

| Directory | Contents |
|---|---|
| [`crates/`](crates/) | Publishable & embeddable Rust libraries: `nucleation` (core schematic engine), `blockpedia-core`, `mc-tick` (`#![forbid(unsafe_code)]` vanilla-accurate tick simulator), `mc-tick-jit` (Cranelift native JIT), `mc-tick-trace`, `mc-test`, `mc-lab` (fuzzer & genetic optimizer), `mc-tick-jni`, `pnr-core`, `nucleation-routing`, `nucleation-hdl` |
| [`services/`](services/) | Standalone Rust binaries & daemons: [`cli`](services/cli/) (`nucleation` CLI/TUI), [`mcp`](services/mcp/README.md) (MCP 2026 server + Studio UI), and [`worker`](services/worker/README.md) (`nucleation-worker` remote TCP compute daemon with `/healthz`, `/readyz`, `/metrics`) |
| [`minecraft/`](minecraft/README.md) | Unified Gradle multi-project: [`common`](minecraft/common/) (shared pure-Java `RegionBackend`, pipelined `RemoteWorkerBackend`, 2× HiDPI `HudSpriteAssets`), [`fabric-server`](minecraft/fabric-server/README.md) (`nucleation-tick`), [`fabric-client`](minecraft/fabric-client/README.md) (`nucleation-client` G4mespeed per-region clock companion), [`spigot-plugin`](minecraft/spigot-plugin/README.md), and [`gametest`](minecraft/gametest/README.md) |
| [`bindings/`](bindings/) | Diplomat-generated FFI & language SDKs (`c`, `cpp`, `js`, `npm`, `kotlin`, `php`, `python`) |
| [`apps/`](apps/) | Web & WebAssembly applications (`eda-studio`, `door-cert`, `flying-ga`, `schematic-atlas`, `sim-lab-wasm`, `web`) |
| [`deploy/`](deploy/) | Containers ([`docker/`](deploy/docker/)), Kubernetes manifests ([`k8s/nucleation-worker.yaml`](deploy/k8s/nucleation-worker.yaml)), systemd unit ([`systemd/`](deploy/systemd/)), and installers ([`install/`](deploy/install/)) |
| [`research/`](research/) | Prototypes, EDA corpus, reference circuits, and design notes (`redstone-eda`, `circuit-adapters`, `computational-schematics`, `samples`, `notes`) |
| [`docs/`](docs/) & [`tools/`](tools/) | Material for MkDocs documentation site (`docs/overrides/`) and developer/benchmark tooling (`tools/tick/`, `tools/docs/`, `tools/mc-data/`) |

## Development

**Start here: [`docs/DEV.md`](docs/DEV.md) — the iteration recipe.** The crate
builds under many feature combinations, and each one recompiles all 159
dependencies into its own artifacts; picking features ad hoc is what turned
edit-check loops into hour-long ones. `docs/DEV.md` has the canonical feature
set, the tier table, and the disk-hygiene rules.

```bash
brew install sccache                # optional: used automatically when on PATH
tools/dev.sh fast [crate]           # the loop — seconds
tools/dev.sh pre-land               # tests + wasm32 + studio + smoke — minutes
tools/dev.sh full                   # the merge gate — exhaustive, all features
tools/doctor.sh                     # "why is my loop slow?" / disk hygiene

cargo test                          # core suite (default-members = crates/nucleation)
./tools/gen-bindings.sh             # regenerate bindings (diplomat-tool fork)
./crates/nucleation/examples/bridge_smoke/js/run.sh   # end-to-end smoke per language
```

`.github/workflows/dev-tiers.yml` runs those same tiers on push and PR with
sccache and target caching. The release/manual CI matrix regenerates bindings
and fails on drift, exercises every built wheel and the assembled JAR, and
smoke-tests all seven language bindings.

The documentation site is built with Material for MkDocs. Preview it with:

```bash
python -m venv .venv
.venv/bin/pip install -r requirements-docs.txt
.venv/bin/mkdocs serve
```

See the [release notes](RELEASE_NOTES.md) for what changed in each version.

## License

MIT. See [LICENSE](LICENSE).
