---
name: redstone-hdl
description: Build, register dynamic JS tile generators, place schematic/inline tiles, bus-route, DRC-check, and time-budget 3D physical redstone circuits in Nucleation using BoardRouter and 2x1 glowstone risers.
---

# Nucleation Redstone HDL Workflow

Use this workflow when designing, importing, or composing physical redstone circuits inside a Nucleation MCP workspace. `nucleation-mcp` is **100% data-driven**: all components are placed either from **dynamic JS generators**, **inline block lists**, **schematic files on disk**, or **other workspaces**.

## Core Rules
1. **Always start an HDL workspace:** `workspace({ action: "create", id: "my_circuit", kind: "hdl" })`.
2. **Author or import tiles in a data-driven way:**
   - **Dynamic JS generators:** register reusable parametric tile generators with `hdl.register_generator({ name, description, params_schema, code })` (persisted automatically in `--state-dir`), then instantiate them with `hdl.generate({ generator, name, params, origin, rotate_y?, mirror_x?, mirror_z? })`.
   - **Direct inline or schematic-file tiles:** place an inline `cells` array or any `.schem`/`.litematic`/`.nbt` file on disk via `hdl.place_tile({ name, cells | path, normalize_origin?, inputs?, outputs?, origin, rotate_y?, mirror_x?, mirror_z? })`.
   - **Cross-workspace composition:** build subcircuits in their own workspaces, export ports with `hdl.export_port({ name, direction, pins | from_instance })`, and instantiate them via `hdl.place_workspace`.
3. **Read exact world pin coordinates** from the returned `inputs` and `outputs` maps (or `inspect({ workspace, kind: "pins" })`). Never hardcode world pin offsets when you can read them directly.
4. **Prefer `exec` (Code Mode) or `batch` (`atomic: true`)** for multi-bit placement and wiring. Atomic execution automatically rolls back the workspace if any block collides.
5. **Deterministic Routing Geometry:**
   - Stacked multi-bit buses use **2-block Y pitch** (`y = 2*bit + 1`) with **14-block strength-exact repeater spacing** (`DEFAULT_SPAN = 14`).
   - For vertical climbs, prefer compact 2×1 **`hdl.glow_riser_up`** (packs at pitch 2!). For downward drops, use **`hdl.spiral_drop_down`**.
   - Never drop straight down from a wire sitting on `minecraft:glass`; step 1 horizontal block onto opaque `FLOOR` first, or use `hdl.route_path` which inserts `FLOOR` automatically on downward transitions.
   - Never stack two downward stairs with `ΔY = 2` at the same `(X, Z)`: stagger downward drops by 4 blocks per bit along the travel axis so upper `FLOOR` blocks never cut lower dust.
   - Set `last_dust: true` on `hdl.route_path` whenever a target pin cell must remain `DUST` driven by a repeater 1 block prior.
6. **Always verify before simulating:**
   - Run `hdl.drc` -> confirm `crosstalk_pairs == 0`.
   - Run `hdl.timing` -> inspect critical path delay (`max_delay_gt`).

See `skill://redstone-hdl/REFERENCE.md` for full data-driven tile, generator, and routing signatures.
