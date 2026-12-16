---
name: redstone-hdl
description: Build, place, bus-route, DRC-check, and time-budget 3D physical redstone circuits in Nucleation using BoardRouter, procedural HDL tiles, and 2x1 glowstone risers.
---

# Nucleation Redstone HDL Workflow

Use this workflow when designing or modifying physical redstone circuits (ALUs, registers, dataloops, caches, CPUs) inside a Nucleation MCP workspace.

## Core Rules (Proven on RV32IM v7)
1. **Always start an HDL workspace:** `workspace({ action: "create", id: "my_circuit", kind: "hdl" })`.
2. **Place procedural tiles first, then read their exact world pin coordinates** from the returned `inputs` and `outputs` maps (or `inspect({ workspace, kind: "pins" })`). Never hardcode pin offsets when you can read them directly.
3. **Prefer `exec` (Code Mode) or `batch` (`atomic: true`)** for multi-bit placement and wiring. Atomic execution automatically rolls back the workspace if any block collides.
4. **Deterministic Routing Geometry:**
   - Stacked multi-bit buses use **2-block Y pitch** (`y = 2*bit`) with **14-block strength-exact repeater spacing** (`DEFAULT_SPAN = 14`).
   - For vertical climbs, prefer compact 2×1 **`hdl.glow_riser_up`** (packs at pitch 2!). For downward drops, use **`hdl.spiral_drop_down`**.
   - Never drop straight down from a wire sitting on `minecraft:glass`; step 1 horizontal block onto opaque `FLOOR` first, or use `hdl.route_path` which inserts `FLOOR` automatically on downward transitions.
   - Never stack two downward stairs with `ΔY = 2` at the same `(X, Z)`: stagger downward drops by 4 blocks per bit along the travel axis so upper `FLOOR` blocks never cut lower dust.
   - `PipelineReg.clk` expects `DUST` (not a repeater) at the final pin cell (`last_dust: true`) so it drives both branches of its internal rising-edge pulse former.
5. **Always verify before simulating:**
   - Run `hdl.drc` -> confirm `crosstalk_pairs == 0`.
   - Run `hdl.timing` -> inspect critical path delay (`max_delay_gt`) before choosing an `Oscillator` period.

See `skill://redstone-hdl/REFERENCE.md` for full tile parameters and pin conventions.
