# Nucleation Client Companion (Fabric 26.3)

An **optional, lightweight Fabric 26.3 client mod** (`~27 KB`) that pairs with [`nucleation-tick`](../fabric-server/README.md) and **G4mespeed** to give every bound Nucleation region its own isolated client-side tick clock.

## Why Install It?

Vanilla clients already work out-of-the-box with Nucleation (custom shaders, 2× HiDPI glass HUD, 3D pinned panels, probes, oscilloscope, and placement ghosts all run server-side via the built-in resource pack).

However, when you slow down a single region (e.g. `/nuc tps 2`) while G4mespeed is installed on the client, vanilla Minecraft only has **one** global client `DeltaTracker` — so slowing down the client clock for smooth piston animations inside a region would normally also slow down dropped items and entities outside in the vanilla world.

`nucleation-client` fixes this cleanly:
- Receives lightweight per-region tick-rate sync packets from `nucleation-tick`.
- Runs an **independent local client tick clock per region** so pistons, entities, and pitch-shifted sounds inside a slow-motion region glide smoothly while everything outside the box stays at full **20 TPS**.
- Hooks automatically into **G4mespeed (`>= 1.6.1`)** if installed (not required).

## Requirements & Installation

- **Minecraft:** `26.3` (Java `25`)
- **Required:** Fabric Loader `>= 0.18.0`, Fabric API
- **Suggested:** G4mespeed `>= 1.6.1`

1. Download `nucleation-client-<version>.jar` from **[GitHub Releases](https://github.com/Schem-at/Nucleation/releases)**.
2. Drop it into your Minecraft client's `mods/` folder (e.g. Prism Launcher instance `mods/`).
3. Join any server running `nucleation-tick` — the server automatically detects the companion mod and enables per-region client tick clocks.

## Building from Source

```bash
cd minecraft
./gradlew :fabric-client:build --no-daemon
```

Output JAR: `minecraft/fabric-client/build/libs/nucleation-client-*.jar`
