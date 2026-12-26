<div align="center">

# Nucleation

**A Minecraft schematic & vanilla-exact tick simulation engine in Rust —
available as a Fabric/Paper server mod, seven-language SDK, CLI, Studio MCP,
and standalone remote compute worker.**

[![GitHub Release](https://img.shields.io/github/v/release/Schem-at/Nucleation)](https://github.com/Schem-at/Nucleation/releases)
[![Crates.io](https://img.shields.io/crates/v/nucleation.svg)](https://crates.io/crates/nucleation)
[![npm](https://img.shields.io/npm/v/nucleation.svg)](https://www.npmjs.com/package/nucleation)
[![PyPI](https://img.shields.io/pypi/v/nucleation.svg)](https://pypi.org/project/nucleation)
[![Dev Tiers](https://github.com/Schem-at/Nucleation/actions/workflows/dev-tiers.yml/badge.svg)](https://github.com/Schem-at/Nucleation/actions/workflows/dev-tiers.yml)
[![Docs](https://github.com/Schem-at/Nucleation/actions/workflows/docs.yml/badge.svg)](https://schem-at.github.io/Nucleation/)

<img src="https://raw.githubusercontent.com/Schem-at/Nucleation/master/docs/media/hero.gif" width="760" alt="A scorched animated 3x7 torus knot whose braided geometry and raised cellular surface flow in a seamless loop">

*Every frame of this 3x7 knot is a separately generated schematic: its braid
advances while a periodic cellular field flows along the curve, cutting raised
scorched plates over a molten core. It was built **and rendered** by nucleation
([Python source](crates/nucleation/examples/readme/hero/) · [frame 0 `.schem`](docs/downloads/readme/hero/scorched-3x7-frame-000.schem) · [SDFs and fields](docs/features/sdf-and-fields.md)).*

</div>

## Quick Start

### 1. Minecraft Server Mod & Plugin (Fabric 26.3 · Paper/Spigot)

Run individual 3D regions of a live Minecraft server from **0.2 TPS slow-motion** up to **100,000+ TPS** on Rust `mc-tick` + **Cranelift native JIT** while the rest of the server stays at 20 TPS — complete with 2× HiDPI glass HUDs, 3D surface-pinned telemetry panels, unlimited redstone probes + floating oscilloscope, 3D schematic placement ghosts, seed fuzzing, G4mespeed integration, and optional remote compute offloading.

1. Download the all-in-one JAR (bundled natives included — no manual `.so`/`.dylib` setup) from **[GitHub Releases](https://github.com/Schem-at/Nucleation/releases)**:
   - **Fabric 26.3 Server:** `nucleation-tick-fabric-v*.jar` → `mods/` ([Fabric Server README](minecraft/fabric-server/README.md))
   - **Fabric 26.3 Client *(optional)*:** `nucleation-client-fabric-v*.jar` → client `mods/` ([Fabric Client README](minecraft/fabric-client/README.md))
   - **Paper / Spigot 1.21+:** `nucleation-tick-spigot-v*.jar` → `plugins/` ([Spigot/Paper Plugin README](minecraft/spigot-plugin/README.md))
2. Jump in-game:
   ```text
   /nuc paste my_door.litematic   # aim 3D placement ghost, /nuc rotate, /nuc confirm
   /nuc tps 4000                  # run this region at 200× (or /nuc tps 2 for 0.1× slow-mo)
   /nuc hud cockpit               # slim 2× HiDPI glass cockpit + 8-bar scope (/nuc hud pin for 3D)
   /nuc probe wand                # click blocks to attach live oscilloscope channels
   ```

> **Minecraft overview:** [`minecraft/README.md`](minecraft/README.md) · **Fabric Server:** [`minecraft/fabric-server/README.md`](minecraft/fabric-server/README.md) · **Paper/Spigot:** [`minecraft/spigot-plugin/README.md`](minecraft/spigot-plugin/README.md) · **Client Mod:** [`minecraft/fabric-client/README.md`](minecraft/fabric-client/README.md) · **Remote Worker:** [`services/worker/README.md`](services/worker/README.md)

### 2. SDK & Libraries (Seven Languages)

```bash
cargo add nucleation        # Rust
npm  install nucleation     # JavaScript / TypeScript (Node ≥ 18 or a bundler)
pip  install nucleation     # Python (CPython 3.12+)
```

Kotlin/JVM, PHP, C, and C++ ship as archives on
[Releases](https://github.com/Schem-at/Nucleation/releases); see the
[quickstarts](docs/features/bindings-and-languages.md).

### 3. Studio MCP Server & CLI

Run the interactive 3D Studio + MCP server (`nucleation-mcp`) or CLI (`nucleation`) — see [`services/mcp/README.md`](services/mcp/README.md) or grab prebuilt bundles from [Releases](https://github.com/Schem-at/Nucleation/releases).

## Features

Every capability, with its own deep-dive doc:

- [Basics](docs/features/basics.md) — create, inspect, load, save, and download a complete example
- [Formats and I/O](docs/features/formats-and-io.md) — load, edit, and save every supported format
- [Regions, transforms, stamping](docs/features/regions-and-transforms.md) — deterministic multi-region builds, scoped rigid transforms, and reusable stamping
- [Shapes, brushes, masked fills](docs/features/shapes-and-brushes.md) — the building primitives
- [SDF shapes, terrain, and fields](docs/features/sdf-and-fields.md) — unified `Field` DAG, infix expression language, composable `Material` / `VoxelPipeline` (layers, tag seam dithering, fluids, scatter), CSE compiler, and `8×8×8` interval pruning
- [Palettes and color](docs/features/palettes-and-color.md) — turning colors into blocks
- [Voxelizing 3D models](docs/features/voxelize.md) — GLB/OBJ meshes, texture projection
- [Geodata](docs/features/geo.md) — elevation grids and OSM footprints
- [Composition](docs/features/composition.md) — stacking the primitives
- [Chunk iteration, streaming, worlds](docs/features/streaming-and-worlds.md) — constant-memory pipelines and world I/O
- [World segmentation](docs/features/world-segmentation.md) — a whole world into individual builds with provenance, deterministically
- [Embedded schematic provenance](docs/features/schematic-provenance.md) — standardized world, map, dimension, coordinates, and source identity inside each build
- [Transformation and content policies](docs/features/transformation-policies.md) — canonical palettes, material standards, entity/NBT rules, UUID rewriting, and registry-safe inspection
- [Block entities, entities, NBT](docs/features/block-entities-nbt.md) — SNBT round-trips
- [Redstone simulation](docs/features/redstone-simulation.md) — MCHPRS redpiler, typed circuit executors
- [Tick simulation](docs/features/tick-simulation.md) — vanilla-accurate tick loop, verified against captures from the game

  <img src="https://raw.githubusercontent.com/Schem-at/Nucleation/master/docs/media/tick-sim/subtick-wave.gif?v=2" width="470" alt="One game tick played in dispatch order: after a button press, the update cursor sweeps a 13x13 field of redstone dust in the engine's position-hash order">

- [Meshing and rendering](docs/features/meshing-and-rendering.md) — GLB/glTF/USDZ and the headless renderer
- [CLI scenes and video](docs/cli-scenes-and-video.md) — place blocks, run timed interactions, and film them with an animated camera
- [Animating a build](docs/features/animation.md) — assembly, layer printing, reveals along a curve
- [Analysis](docs/features/analysis.md) — diff, fingerprint, auto-stack
- [Versions and translation](docs/features/versions-and-translation.md) — data-version migration, Java <-> Bedrock
- [The block database](docs/features/block-database.md) — 1,286 blocks, facts and measured colors
- [Embedded scripting](docs/features/scripting.md) — Lua and JS against the full API
- [Pluggable storage](docs/features/storage.md) — mem, fs, SSH, S3, Redis, Postgres
- [Bindings and languages](docs/features/bindings-and-languages.md) — one generated API, seven languages

## Normalize imported schematics

Normalization is an explicit, versioned pipeline rather than an implicit part
of loading or saving. Dry-run the exact plan first, inspect its stable audit
report, then apply it atomically:

```python
from nucleation import Schematic, TransformPlan, inspect_transform, apply_transform

schematic = Schematic.open("incoming.schem")
plan = TransformPlan.registry_safe()

preview = inspect_transform(schematic, plan)  # never mutates schematic
if not preview.rejected and not preview.quarantined:
    report = apply_transform(schematic, plan)  # all passes commit, or none do
    schematic.save("normalized.schem")
```

Use `TransformPlan.canonical()` for lossless deterministic palette cleanup.
Use a custom plan for material conventions, text/NBT/item/entity rules, limits,
or UUID standardization. The complete [transformation-policy
guide](docs/features/transformation-policies.md) documents every field, default,
action, report, safety guarantee, Python helper, shared JSON contract, and the
storage-backed registry pipeline.

## The gallery

Ten more builds, each a short recipe that leans on the same handful of
primitives: a rainbow DNA helix and a trefoil knot, a Menger sponge, a fractal
tree, a gyroid, a Mandelbulb, a voxelized fox, a supershape, animated wave
interference, and type set in blocks.

<div align="center">
<a href="docs/gallery.md"><img src="https://raw.githubusercontent.com/Schem-at/Nucleation/master/docs/media/gallery-montage.png" width="900" alt="A gyroid, a trefoil knot, a voxelized fox, and a fractal tree, four of the gallery builds"></a>
</div>

Every one is a few dozen lines. Open the [gallery](docs/gallery.md) for all ten
with their code.

## Monorepo Structure

Nucleation is organized as a unified Rust + JVM + Web monorepo:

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

## Minecraft Mods, Plugins & Remote Workers

See **[`minecraft/README.md`](minecraft/README.md)** for full install instructions, HUD presets, the Omni-Wand and Glass Dock, the Core JNI and HTTP API, and the complete `/nuc` command reference, and **[`services/worker/README.md`](services/worker/README.md)** for running standalone remote compute workers.

Build all Minecraft artifacts (`:common`, Fabric server mod, Fabric client companion, and Spigot/Paper plugin) from one Gradle root:

```bash
cd minecraft && ./gradlew build --no-daemon
```

By default every bound region runs **in-process locally** via JNI (`LocalJniBackend`) with zero network overhead. To optionally offload heavy regions, million-tick warps, or multi-core fuzzing to a separate machine or Kubernetes cluster:

```bash
cargo run --release -p nucleation-worker -- --bind 0.0.0.0:25595 --metrics-bind 0.0.0.0:9090
# Or via Docker / Kubernetes:
docker build -f deploy/docker/Dockerfile.worker -t nucleation-worker .
kubectl apply -f deploy/k8s/nucleation-worker.yaml
```

Then connect live in-game with `/nuc worker connect <host:port> [token]` and `/nuc worker migrate <region> remote`.

## Redstone EDA

Electronic design automation for redstone lives in
[`research/redstone-eda/`](research/redstone-eda/README.md) (with the Rust compiler
and P&R libraries in [`crates/nucleation-hdl`](crates/nucleation-hdl/) and
[`crates/nucleation-routing`](crates/nucleation-routing/)): **Verilog in, exhaustively
sim-verified `.schem` out.**

<div align="center">
<a href="research/redstone-eda/README.md"><img src="https://raw.githubusercontent.com/Schem-at/Nucleation/master/research/redstone-eda/docs/img/kogge_stone_32bit.png" width="900" alt="A 32-bit Kogge-Stone prefix adder in redstone, 154,152 blocks, emitted by the HDL compiler"></a>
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



## Documentation & development

- [Documentation index](docs/README.md): per-language references and all
  feature guides ([shapes & brushes](docs/features/shapes-and-brushes.md),
  [palettes](docs/features/palettes-and-color.md), [SDF terrain](docs/features/sdf-and-fields.md),
  [scripting](docs/features/scripting.md),
  [block database](docs/features/block-database.md))
- [`docs/readme-snippets/`](docs/readme-snippets/): every snippet in the
  feature docs, with its verified output
- [Release notes](RELEASE_NOTES.md)

The public documentation site is built with Material for MkDocs. Preview it
locally with:

```bash
python -m venv .venv
.venv/bin/pip install -r requirements-docs.txt
.venv/bin/mkdocs serve
```

Pushes to `master` publish the same strict build to GitHub Pages through
`.github/workflows/docs.yml`.

Also in the box: layer-art templates (schematics from ASCII art).

**Start here: [`docs/DEV.md`](docs/DEV.md) — the iteration recipe.** The crate
builds under many feature combinations, and each one recompiles all 159
dependencies into its own artifacts; picking features ad hoc is what turned
edit-check loops into hour-long ones. `docs/DEV.md` has the canonical feature
set, the tier table, and the disk-hygiene rules.

```bash
brew install sccache                # recommended; used when installed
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

## License

MIT. See [LICENSE](LICENSE).
