# WARP.md

This file provides guidance to WARP (warp.dev) when working with code in this repository.

# Nucleation

Nucleation is a high-performance Minecraft schematic engine written in Rust with bindings for WebAssembly (JavaScript/TypeScript), Python, and FFI (C/PHP).

## Commands

### Build
- **Rust (Core):** `cargo build --release`
- **Rust (with Simulation):** `cargo build --release --features simulation`
- **Services:** `cargo build --release -p nucleation-cli -p nucleation-mcp -p nucleation-worker`
- **Minecraft plugins:** `cd minecraft && ./gradlew build` (JDK 25)
- **WASM/JS:** `./tools/package-npm.sh` (assembles `dist/npm`)
- **Python:** `pip install bindings/python` (nanobind extension; set NUCLEATION_FEATURES to widen features)
- **C/FFI:** `cargo build --release --features bridge` + headers in `bindings/c`

### Test
- **Core Tests:** `cargo test`
- **Simulation Tests:** `cargo test --features simulation`
- **WASM Tests:** `node crates/nucleation/tests/node_wasm_test.js`
- **Workspace Tests:** `cargo test --workspace`
- **Minecraft Tests:** `cd minecraft && ./gradlew test`
- **Specific Integration Test:** `cargo test --lib --features simulation typed_executor::insign_io`

### Code Quality
- **Format:** `cargo fmt`
- **Tiered checks:** `tools/dev.sh fast` while iterating, `tools/dev.sh pre-land` before handing over (see `docs/DEV.md`)
- **Pre-Push Verification:** `./pre-push.sh` (Runs formatting, builds, tests, and version checks)

## Code Architecture

### Core Abstractions
- **`UniversalSchematic` (`crates/nucleation/src/universal_schematic/`):** The central struct representing a schematic, independent of the source format (Litematic, Schem, etc.). It holds block data, entities, and metadata.
- **`SchematicBuilder` (`crates/nucleation/src/schematic_builder/`):** A fluent API for procedurally generating schematics. It supports ASCII-art style templates and compositional design.
- **`Region` / `DefinitionRegion`:** key structures for handling voxel data and boolean operations on regions.

### Modules & Structure
- **`crates/nucleation/src/formats/`:** Contains parsers and serializers for specific file formats (`litematic`, `schematic`, `nbt`).
- **`crates/nucleation/src/simulation/`:** wrappers around the `mchprs` crates to provide redstone simulation capabilities. Enabled via the `simulation` feature.
- **`crates/nucleation/src/bridge/`:** the single annotated-Rust template every language binding is generated from (see `crates/nucleation/src/bridge/PORTING.md`).
- **`bindings/`:** generated bindings for C/C++/JS/Kotlin/Python/PHP — never hand-edit; run `./tools/gen-bindings.sh`.

### Simulation (MCHPRS)
The simulation feature relies on a forked version of MCHPRS (Minecraft High Performance Redstone Server) crates (`mchprs_world`, `mchprs_redstone`, etc.), specified as git dependencies in `crates/nucleation/Cargo.toml`. This engine allows for accurate redstone circuit simulation within schematics.

### Language Bindings
The project is designed to maintain feature parity across languages.
- **Rust:** The source of truth.
- **WASM:** Exposes `SchematicParser`, `SchematicBuilder`, and `SimulationWorld` to JS.
- **Python:** Exposes similar classes via the `nucleation` module.

### Development Notes
- **Version Consistency:** The versions in `crates/nucleation/Cargo.toml`, `bindings/python/pyproject.toml` and `bindings/npm/package.json` must match. The `./pre-push.sh` script verifies this.
- **WASM Output:** `tools/package-npm.sh` assembles the WASM package in `dist/npm`.
