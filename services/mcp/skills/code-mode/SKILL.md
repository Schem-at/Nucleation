---
name: code-mode
description: Write compact, atomic sandboxed JavaScript (`exec`) scripts against Nucleation's live in-process `nuc` SDK to orchestrate multi-bit wiring, loops, and multi-cycle simulations in one turn.
---

# Code Execution with Nucleation MCP (`exec`)

Instead of spending 20 round-trip tool calls placing tiles, wiring 8–32 parallel bits, and stepping a simulation cycle by cycle, write a short JavaScript program executed inside Nucleation's sandboxed QuickJS runtime via `exec`.

## Discover the SDK On Demand
Read `nucleation://sdk/nuc.d.ts` or call `catalog({ action: "sdk", domain: "hdl" })` to get exact TypeScript signatures for any domain.

## Guarantees
- **Direct in-process execution:** `nuc.hdl.*`, `nuc.sim.*`, `nuc.schematic.*`, `nuc.export.*`, `nuc.blockpedia.*`, `nuc.collab.*` call the Rust engines directly with zero serialization overhead between steps.
- **Atomic by default (`atomic: true`):** Any thrown error or block collision automatically rolls the workspace back to its exact pre-script state.
- **No context bloat:** Filter large results in JS and `return` only the compact summary you need.

## Studio controls
Use `nuc.ui.define` to attach a persistent panel to the current workspace. Discover the schema with `catalog({action:"describe",ops:["ui.define"]})`. Actions are QuickJS bodies with validated `params`. The browser only renders the form. Return scalar values keyed by output ID.

```js
return nuc.ui.define({
  id: "column", title: "Column",
  controls: [{id: "h", kind: "range", label: "Height", min: 1, max: 48, default: 12}],
  actions: [{id: "grow", label: "Rebuild", mode: "build",
    code: "nuc.schematic.fill({min:[0,0,0],max:[0,params.h-1,0],state:'stone'});"}]
});
```

Use `ui.build({id:"column",action:"grow",values:{h:8}})` for a schematic scene object. The action begins with an empty local schematic and may use `schematic.fill`, `schematic.set_blocks` and `building.shape`. For live circuits choose `mode:"simulation"` and `ui.simulate`. Use `nuc.sim.set_bus`, `step_until` and `read_bus` in the handler. Live simulation steps cannot be undone. Controls support bits, range, number, toggle, select, text and color. Outputs support bits, flag and value.

## Multi-Agent Cross-Workspace Composition
Multiple agents can work on separate workspaces in parallel and compose them:
1. Module agents build their subcircuit, optionally publish explicit module ports with `nuc.hdl.export_port(...)`, snapshot (`workspace(action="snapshot", label="v1")`), and announce readiness with `nuc.collab.post_note({ topic: "ready", snapshot: "v1", body: "..." })`.
2. An integrator agent discovers ready modules via `nuc.collab.list_notes({ topic: "ready" })`, instantiates them with `nuc.hdl.place_workspace({ name, source_workspace, snapshot, origin })` (or `nuc.schematic.paste_workspace`), routes between their translated pins, and tracks upstream staleness via `nuc.collab.lineage({})`.

See `skill://code-mode/examples/dataloop.js` for a complete 8-bit accumulator dataloop built, DRC-checked, and live-simulated in one script.
