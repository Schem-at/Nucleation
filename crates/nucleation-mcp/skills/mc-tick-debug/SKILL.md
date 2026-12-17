---
name: mc-tick-debug
description: Simulate, step, poke levers/buses, trace dead nets, and verify clocked redstone circuits in Nucleation's vanilla-accurate mc-tick engine.
---

# Vanilla-Accurate `mc-tick` Debugging Workflow

1. **Load the current workspace into `mc-tick`:**
   `sim({ workspace, action: "load", settle_ticks: 200 })`
   Wait for initial torch/comparator settling before poking inputs.
2. **Drive inputs safely (lever discipline):**
   - Always toggle levers with `sim.poke` (`action: "use"`) or `sim.set_bus` (which toggles only differing bits and settles). Never overwrite a lever's `powered=` property directly.
3. **Clocked circuits vs combinational circuits:**
   - Combinational circuits: use `sim({ action: "step_until", quiescent: true, max_ticks: 500 })`.
   - Clocked / oscillating circuits: use fixed `sim({ action: "step", ticks: PERIOD })` increments!
   - For long simulations (> 2,000 ticks), opt into MCP Tasks (`io.modelcontextprotocol/tasks`) so the run executes asynchronously in the background.
4. **Fast fault isolation when an output reads wrong:**
   - Call `sim({ action: "trace_net", label: "my_wire" })` to see the exact first unpowered cell along any labeled net (instantly catches broken corners, glass-floor downward drops, or missing repeaters!).
   - Register named bus watches (`sim({ action: "watch", name: "alu_y", pins: [...] })`) so every `step` reports compact bus hex values.
5. **Visual check when needed:**
   - `export({ workspace, kind: "png", path: "debug.png", live_sim: true })` renders the *live* glowing simulation state (lit lamps, powered dust, active repeaters).
