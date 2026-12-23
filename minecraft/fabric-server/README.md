# Nucleation Tick Engine (Fabric 26.3 Server Mod)

Runs bound 3D regions of a Minecraft **26.3** Fabric server on Nucleation's native Rust `mc-tick` (`live-wire-plans`) + `mc-tick-jit` (Cranelift native machine-code JIT) physics/redstone engine while preserving vanilla tick-exact behavior.

## Execution Tiers (Automatic)

1. **Tier 2 (`CraneliftJIT`)** — Pure logic redstone (repeaters, comparators, torches, wires, lamps, levers, buttons, static containers) automatically compiles into native x86_64/ARM64 machine code via Cranelift.
2. **Tier 1 (`LiveCompiled`)** — Complex redstone + pistons + observers + crafters + hoppers automatically runs through `mc-tick`'s hybrid `CompiledTickEngine` with dynamic bailout and re-entry.
3. **Tier 0 (`Dynamic`)** — Entity-rich contraptions (Breeze + player-owned Arrows + Wind Charges, minecarts, item entities) run in full vanilla-exact `mc-tick` simulation with live player look/position syncing.

## Building

### 1. Build the native Rust JNI library

From the repository root:

```bash
cargo build --release -p mc-tick-jni
```

This produces:
- Linux (`x86_64`): `target/release/libmc_tick_jni.so`
- macOS (`arm64`): `target/release/libmc_tick_jni.dylib`
- Windows (`x86_64`): `target/release/mc_tick_jni.dll`

### 2. Build the Fabric 26.3 server mod JAR

```bash
cd fabric-mod
gradle build
```

Output JAR: `fabric-mod/build/libs/nucleation-tick-0.1.0.jar`

## Installing on a Fabric 26.3 Server

1. Copy `nucleation-tick-0.1.0.jar` into `<server>/mods/`.
2. Copy `libmc_tick_jni.so` (matching the server OS/arch, e.g. `x86_64-unknown-linux-gnu`) into:
   `<server>/config/nucleation/libmc_tick_jni.so`
   *(Alternatively pass `-Dnucleation.native.path=/path/to/libmc_tick_jni.so` to the JVM).*

## Commands (`/nucleation`, OP level 2)

| Command | Description |
| --- | --- |
| `/nucleation bind [name]` | Bind your current WorldEdit selection (`//pos1` & `//pos2`). |
| `/nucleation bind <name> <x1 y1 z1> <x2 y2 z2>` | Bind an explicit coordinate box. |
| `/nucleation rate <N> [name]` | Run `N` engine ticks per server tick (rates `> 8` run on a background async worker so server stays at 20 TPS). |
| `/nucleation flush <ticks> [name]` | Set visual/map flush interval in server ticks (default `1` = 20 Hz updates to clients and maps). |
| `/nucleation budget <ms> [name]` | Cap visual flush time per server tick (default `12 ms`; `0` = unlimited) to prevent MSPT spikes. |
| `/nucleation visual <all\|nodust\|display\|map> [name]` | Filter visual block classes (`nodust` skips dust flickers; `display` flushes only displays/lamps/pistons/levers; `map` flushes only top-surface map blocks + levers/buttons). Simulation stays 100% vanilla tick-exact. |
| `/nucleation visual skip <wire\|diodes\|torches\|internal\|maponly> <true\|false> [name]` | Toggle individual visual skip flags. |
| `/nucleation sync [name]` | Force-flush all deferred visual block & comparator changes immediately. |
| `/nucleation warp <ticks> [name]` | Non-blocking async warp streaming live 20 Hz block/map updates; announces completion in chat. |
| `/nucleation warp quiescent [maxTicks] [name]` | Async warp until the contraption settles (quiescent) and flush final net deltas. |
| `/nucleation stop [name]` | Cancel an active async warp cleanly. |
| `/nucleation status [name]` | Show execution tier, live TPS, JIT code bytes, compiled plans, and net deltas. |
| `/nucleation pause [name]` / `/nucleation resume [name]` | Pause or resume region ticking. |
| `/nucleation jit <true\|false> [name]` | Toggle Tier 2 Cranelift native JIT compilation. |
| `/nucleation fastwire <true\|false> [name]` | Toggle opt-in fast wire-network collapsing. |
| `/nucleation unbind [name\|all]` | Flush final state, hand pending ticks back to vanilla `ServerLevel`, and unbind. |
