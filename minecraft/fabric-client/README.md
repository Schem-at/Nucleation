<div align="center">

# Nucleation Client Companion

**Smooth per-region slow motion for Fabric 26.3 clients.** Optional, and only useful with the [server mod](../fabric-server/README.md).

[Why install it](#why-install-it) · [Install](#requirements--installation) · [Build](#building-from-source) · [All modules](../README.md)

<img src="../../docs/media/region-clocks.webp" width="820" alt="The same piston door in two regions, one at 5 TPS and one at 20 TPS, each on its own clock">

<sub>Two regions, two clocks. Rendered from mc-tick to show the idea, not captured in game.</sub>

</div>

An **optional, lightweight Fabric 26.3 client mod** that pairs with [`nucleation-tick`](../fabric-server/README.md) and **G4mespeed** to give every bound Nucleation region its own isolated client-side tick clock.

## Why Install It?

Vanilla clients already work out-of-the-box with Nucleation (custom shaders, 2× HiDPI glass HUD, 3D pinned panels, probes, oscilloscope, and placement ghosts all run server-side via the built-in resource pack).

However, when you slow down a single region (e.g. `/nuc tps 2`) while G4mespeed is installed on the client, vanilla Minecraft only has **one** global client `DeltaTracker` — so slowing down the client clock for smooth piston animations inside a region would normally also slow down dropped items and entities outside in the vanilla world.

`nucleation-client` fixes this cleanly:
- Receives lightweight per-region tick-rate sync packets from `nucleation-tick`.
- Runs an **independent local client tick clock per region** so pistons, entities, and pitch-shifted sounds inside a slow-motion region glide smoothly while everything outside the box stays at full **20 TPS**.
- Hooks automatically into **G4mespeed (`>= 1.6.1`)** if installed (not required).

```mermaid
flowchart LR
  S["nucleation-tick on the server"] -- "tick rate per region" --> C["nucleation-client"]
  C --> A["Inside region A: 2 TPS clock"]
  C --> B["Inside region B: 200 TPS clock"]
  C --> W["Everywhere else: normal 20 TPS clock"]
```

| | Without this mod | With it |
|---|---|---|
| Client clocks | One for the whole world | One per bound region |
| HUD, shaders, probes, scope, ghosts | Yes, from the server's resource pack | The same |
| Region at 2 TPS | Correct, but motion updates in steps, or slows everything if G4mespeed slows the client | Smooth, and only inside the region |
| Sounds in a slowed region | Normal pitch | Lowered with the region's speed, if G4mespeed's pitch setting is on |

## Requirements & Installation

- **Minecraft:** `26.3` (Java `25`)
- **Required:** Fabric Loader `>= 0.18.0`, Fabric API
- **Suggested:** G4mespeed `>= 1.6.1`

1. Download `nucleation-client-<version>.jar` from **[GitHub Releases](https://github.com/Schem-at/Nucleation/releases)**. Releases up to v0.22.0 do not include it; [build it from source](#building-from-source) until a later one is published.
2. Drop it into your Minecraft client's `mods/` folder (e.g. Prism Launcher instance `mods/`).
3. Join any server running `nucleation-tick` — the server automatically detects the companion mod and enables per-region client tick clocks.

## Building from Source

```bash
cd minecraft
./gradlew :fabric-client:build --no-daemon
```

Output JAR: `minecraft/fabric-client/build/libs/nucleation-client-*.jar`
