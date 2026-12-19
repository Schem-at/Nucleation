---
name: mc-tick-debug
description: Drive physical levers, locate dead nets and check clocked circuits with mc-tick.
---

# Debugging redstone with mc-tick

These calls use JS Exec in the current workspace.

1. Load with `nuc.sim.load({settle_ticks:200})`. Increase the budget for a long signal chain. Toggle real inputs with `nuc.sim.poke({pos})` or `nuc.sim.set_bus({pins,value,settle_ticks:0})`. Keep pin arrays in least-significant-bit order.
2. Register `nuc.sim.watch({name:"alu_y",pins})` before an edge. For combinational truth tables call `nuc.sim.step_until({quiescent:true,max_ticks:500})` and check `met`. For clocks, step with `nuc.sim.step({ticks:1})` through capture and release. Sample at the receiver as well as the source. Record first transition, final transition and pulse width for both polarities. Test alternating words, isolated bits, all bits switching, and back-to-back writes.
3. Find the first receiver that disagrees with the expected word. `nuc.sim.trace_net({label:"wb_0"})` reports powered and unpowered labeled cells. Confirm their order against the route waypoints. At branches check the side tap independently. At descents check the flat lead, conductive support, headroom and remaining dust strength.
4. For a CPU trace, compare the PC, decoded controls, operands, result, flags and write enables at each boundary. Check wrong-path stores and writes after taken branches. Allow time for late flag transitions before committing the next PC. A steady final value can hide a bad pulse.
5. Render a selected live state with `nuc.export.render({path:"debug.png",live_sim:true})`. For a runnable fault example, read `skill://redstone-hdl/examples/branch-and-timing.js` into an empty HDL workspace.

## Diagnose a physical pulse

After sim.load, use sim.pulse to launch one or more lever buses together. This example assumes the pin arrays come from the loaded Mul32-Sync schematic. Each probe can have a different expected arrival tick.

```js
return nuc.sim.pulse({
    drives: [
        {pins:p.a, value:3}, {pins:p.b, value:7}, {pins:p.en, value:1}
    ],
    probes: [
        {name:"launch", pins:p.a, value:3, rise:0},
        {name:"product", pins:p.y, value:21, rise:150}
    ],
    warmup:180, width:6, horizon:180, vcd:true
});
```

Drive and probe buses are least-significant bit first. Each supports 1–64 physical pins. In JS, split wide buses into words of at most 32 bits to avoid numeric precision loss. The optional idle word defaults to zero. Warmup drives idle before launch. The input returns to idle at width and the simulator advances to horizon. Both edges are sampled after the input change at that tick. The last sample must include the expected falling edge. Use a longer horizon to catch echoes. Each probe reports first_error as [relative tick, XOR mask], a first-edge window, skew, per-lane [rise, fall) intervals and masks for missing, unexpected, shifted, split, distorted and still-open pulses. A null fall means the capture ended active. For a zero product, verify the quiet trace and use a nonzero vector to measure latency. For back-to-back transactions use sim.sequence with one sample per game tick and compare the entire delayed word stream.
