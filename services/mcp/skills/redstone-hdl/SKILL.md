---
name: redstone-hdl
description: Plan redstone layouts, route grouped buses, match vertical delays and test physical timing in Nucleation.
---

# Nucleation Redstone HDL Workflow

Use this workflow when designing, importing, or composing physical redstone circuits inside a Nucleation MCP workspace. `nucleation-mcp` is **100% data-driven**: all components are placed either from **dynamic JS generators**, **inline block lists**, **schematic files on disk**, or **other workspaces**.

## Core Rules
1. **Use an HDL workspace for named ports, layout and timing.** A schematic workspace suits bulk block builds and parametric controls. To start HDL use `workspace({ action: "create", id: "my_circuit", kind: "hdl" })`.
2. **Author or import tiles in a data-driven way:**
   - **Dynamic JS generators:** register reusable parametric tile generators with `hdl.register_generator({ name, description, params_schema, code })` (persisted automatically in `--state-dir`), then instantiate them with `hdl.generate({ generator, name, params, origin, rotate_y?, mirror_x?, mirror_z? })`.
   - **Direct inline or schematic-file tiles:** place an inline `cells` array or any `.schem`/`.litematic`/`.nbt` file on disk via `hdl.place_tile({ name, cells | path, normalize_origin?, inputs?, outputs?, origin, rotate_y?, mirror_x?, mirror_z? })`.
   - **Cross-workspace composition:** build subcircuits in their own workspaces, export ports with `hdl.export_port({ name, direction, pins | from_instance })`, and instantiate them via `hdl.place_workspace`.
3. **Read exact world pin coordinates** from the returned `inputs` and `outputs` maps (or `inspect({ workspace, kind: "pins" })`). Never hardcode world pin offsets when you can read them directly.
4. **Prefer `exec` (Code Mode) or `batch` (`atomic: true`)** for multi-bit placement and wiring. Atomic execution automatically rolls back the workspace if any block collides.
5. **Deterministic Routing Geometry:**
   - For reusable macros, compare `hdl.plan_layout` candidates before `hdl.apply_layout`. Budget actual dimensions and interconnect delay. Put high-fanout controls and feedback paths in the plan before filling the remaining space.
   - Read port coordinates first. Try a two-block Y pitch for flat data slices. Leave extra space at byte boundaries for carry, decoding and crossings. One measured 32-bit layout used four groups of eight with pitch 2 and group pitch 19. Keep this configurable.
   - Size memory by address bits, data width and access pattern separately. Use `hdl.plan_memory` before `hdl.place_memory`. Choose `rom` for fixed data, `ram` for writes or `decoder` for selection alone. See `examples/memory.js` for a working panel.
   - For addressed storage, start with a rectangular array. Route a central stack of straight address lines, mirror the arms, and sense both faces of the solid supports. Reserve taps before placing refresh repeaters. Try alternating two column heights when it saves space. Use a continuously staggered bank when it fits the ports better. Compare layouts with the same read ports and write semantics.
   - Hold write disabled throughout address changes. Test both directions across every refresh boundary. Measure overlap, missing selections and the last change. Check the farthest write rail by filling every word with ones, clearing to zero and reading back in reverse. See the mirrored decoder and register bank examples in REFERENCE.md.
   - Preview `hdl.plan_bus` before `hdl.route_bus`. Use `max_skew_gt:0` for simultaneous receivers and check the full path through the destination. Use solid concrete for ordinary supports. Color code flat data lanes, register rails and clocks with concrete. Reserve glass for a functional reason such as a glass tower, one-way dust step, isolation from a nearby component or preserving the diagonal climb of a wire underneath. Inspect wire connections independently of material. A connected wire should have visible arms even before simulation. Reserve branch cells in `hdl.route_path` with `taps`. A repeater in the trunk can power the end while starving the branch. Count source dust strength and the downstream run to the next driver.
   - Use solid stairs for ordinary climbs, glass ladders for compact one-way rises and solid spirals for drops. Use `hdl.vertical_bus` for matched lanes of different heights. Avoid cascaded torch pairs for transport. Keep inversions where the logic needs them. Leave a flat dust step after a repeater before a descent.
   - For especially tight upward lanes, try compact 2×1 **`hdl.glow_riser_up`** (packs at pitch 2!). For downward drops, use **`hdl.spiral_drop_down`**.
   - Never drop straight down from a wire sitting on `minecraft:glass`; step 1 horizontal block onto opaque `FLOOR` first, or use `hdl.route_path` which inserts `FLOOR` automatically on downward transitions.
   - Never stack two downward stairs with `ΔY = 2` at the same `(X, Z)`: stagger downward drops by 4 blocks per bit along the travel axis so upper `FLOOR` blocks never cut lower dust.
   - Set `last_dust: true` on `hdl.route_path` whenever a target pin cell must remain `DUST` driven by a repeater 1 block prior.
6. **Avoid terminal delay in combinational gates.**
   - For a straight isolated feed into a block used only by a torch, use dust when the preceding wire has at least strength 2 on every active input. The last dust consumes one strength. At strength 1, keep the repeater.
   - Preserve directional isolation, strong-power loads, clock or pulse shaping, locking, delay balancing and ports. Do not replace a repeater based on distance alone.
   - Run `hdl.audit_repeaters` on a small test copy with all inputs driven. Review the proposed positions, update the generator, then repeat the truth table and transition tests. The audit compares settled states and cannot prove pulse equivalence.
7. **Verify the finished placement:**
   - Run `hdl.drc` -> confirm `crosstalk_pairs == 0`.
   - Inspect `hdl.timing` for slow routed segments. Test both edges in mc-tick at the actual receiver, including write locks, carry and late zero flags. Sample before, during and after the clock edge. Check forwarding and write cancellation before shortening a CPU clock.
   - In a fresh HDL workspace run `skill://redstone-hdl/examples/branch-and-timing.js` with JS Exec. After 6 gt the end mask is 3 and the tap mask is 2. At 12 gt they are 7 and 6. The missing low tap is a geometry fault. The late high tap is a timing fault.

See `skill://redstone-hdl/REFERENCE.md` for full data-driven tile, generator, and routing signatures.


## Clocked paths

- Check both the fastest feedback path and the slowest logic path. A register can capture new data twice if the next word arrives before its lock closes. A slow flag can miss a write even when the data bus is synchronized.
- Match the actual unlock and relock times across the word. The Rust PipelineReg builder offers with_matched_clock(). Read the resulting clock and stall ports because widening the fanout moves them. Keep short low pulses on delay-1 stages. Extending the delay to the full pulse width can suppress an edge.
- Use hdl.measure_register on a fresh, cleared register with direct data levers. Check both polarities, per-bit lock windows and receiver margins. Test stall plus flush, consecutive transfers, and changing data while locked independently. An interconnect delay alone cannot certify a clock period.
