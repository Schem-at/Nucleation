# CPU benchmark and reusable circuit tooling

The benchmark drives development of Nucleation's Rust planner. The library should accept a circuit, constraints, and designer-defined components. Programs, machine registers, instruction decoding, and display conventions belong in examples. A design only counts as a working CPU after its physical redstone executes a program with branches and observable results. An emulator alone cannot pass that test.

## Current run

- [x] Record the starting point at `0ecd9835` on `hdl-routing`. The constrained 3D compiler accepts combinational BLIF. The older sequential path uses a separate PLA and flip-flop bank.
- [x] Assign independent experiments for placement, routing, and flip-flop geometry to the three Rex helpers. Use Astra subagents for component composition, characterization, and processor design.
- [ ] Verify 8-bit fetch, decode, arithmetic, branch, output, and halt with the Rust block simulator. Check every edge against independently computed machine state.
- [ ] Verify additional programs and 16-bit operation after the 8-bit result. Evaluate pipelining using completed instructions per game tick, including stalls and flushes.
- [ ] Export settled schematics, load them back, and repeat the hardware checks. Document the clock, reset, program-loading workflow, resource costs, and limits.

## Planner priorities

- [ ] Preserve the input graph, signal identity, and hierarchy through synthesis. Support user-defined parameterized components with checked ports, bus widths, and repeatable instance names. Exercise one generator at multiple sizes.
- [ ] Expose measured input-to-output behavior for arbitrary circuits. Keep propagation, quiescence, glitches, and unobserved arcs separate. Record rising and falling delays in game ticks.
- [ ] Add branch-specific routed timing. Attribute the repeaters actually traversed to each destination. Separate estimates from observations and identify the path controlling a design.
- [ ] Evaluate multiple deterministic placements, orientations, and routing orders for the same pin map. Give users speed and density objectives, a bounded search, and comparable candidate metrics. Preserve the old plan as a baseline.
- [ ] Test graph ordering, clustering, and route congestion on circuits with different connectivity. Check fanout, obstacles, stairs, repeater strength, and electrical isolation. Record rejected experiments too.
- [ ] Bring edge-triggered storage into the 3D planner. Cut feedback at state elements, reserve D, Q and clock access, balance clock arrival and guard hold time. Place registers from connectivity without specifying logic floors.
- [ ] Validate a counter, an accumulator, and a CPU under a fixed clock. Reject unsupported clock domains or unroutable cases explicitly.
- [ ] Improve incremental placement, negotiated congestion, bus routing, branch sharing, and alternative transport forms. Reuse existing Design, routing and pnr-core functionality where applicable.
- [ ] Explore alternative technology mappings and arithmetic architectures under identical external constraints. Compare timing, volume, blocks, route success, and Rust planning cost.
- [ ] Integrate electrical checks and branch timing with typed physical contracts. Add setup, hold, pulse-width, and skew checks where the available data supports them.

## Reusable tooling beyond the first CPU

- [ ] Build a library of characterized components, including user-supplied schematics. Make register files, memory arrays, ROM and display tiles applications of parameterized composition.
- [ ] Compare instruction, RTL, gate and block execution with deterministic checkpoints, first-divergence reports and trace export. Use generic probes and waveforms in the library. Keep disassembly and ISA-specific debugging with the example.
- [ ] Profile simulation on long programs. Measure simulated TPS, game ticks per instruction, host instructions simulated per second, and time per frame. Investigate activity-driven acceleration against the reference engine.
- [ ] Add an assembler and reproducible program images for the example processor. Test different programs, reset, overflow, and memory traffic.
- [ ] Exercise a persistent redstone screen through a documented peripheral interface. Begin with patterns and compare every physical pixel to a reference image.
- [ ] Run Mandelbrot as software using signed fixed-point arithmetic with widened intermediate results. Compare rendered pixels to an independent implementation. Track size, precision, escape limit, cycles, and wall time.
- [ ] Validate representative circuits and runs in vanilla Java. Keep Rust and Java evidence separate.

## Evidence

The initial vertical Kogge–Stone has 4,934 blocks and a 28 × 83 × 52 envelope. Carry-in at A = 255 and B = 0 settles in 46 game ticks. The ordinary 8-bit addition fixture uses 4,710 blocks and 76 ticks for that transition. These are individual transitions, not maximum propagation delays.
