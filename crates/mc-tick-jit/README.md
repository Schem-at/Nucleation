# mc-tick-jit

**Compiles settled and single-clock redstone to native machine code with Cranelift.** It is the `CraneliftJIT` tier behind the [Minecraft server mods](../../minecraft/README.md#execution-tiers) and the `sim.compile_*` operations in the [MCP server](../../services/mcp/README.md).

[Live wiring plans](#full-tick-simulation-with-local-wiring-plans) · [Clocked mode](#clocked-mode) · [Measurements](#measurements) · [MCP usage](#mcp-usage) · [How it works](#how-it-works)

<p align="center">
<img src="../../docs/media/typed-executor.png" width="760" alt="An 8-bit lamp bus driven to 42 and then to 178">
<br><sub>The idea: treat a settled circuit as a function from input levers to output strengths. This picture is from the <a href="../../docs/features/redstone-simulation.md">typed circuit executor</a>, which works the same way without native code.</sub>
</p>

| | Tick by tick | Compiled |
|---|---:|---:|
| 264,794-block digit classifier, per image | 221.8 ms | 1.25 µs in batches of 32 |
| 32-bit Kogge-Stone adder, live simulation | 75.1 ms | 52.8 ms with local wiring plans |

<p align="center">
<img src="../../docs/media/kogge-stone-adder32.png" width="860" alt="A 32-bit Kogge-Stone adder in redstone">
<br><sub>The <a href="../../benchmarks/schematics/combinational/kogge_stone_adder32.schem">32-bit Kogge-Stone adder</a> from the second row.</sub>
</p>

The first row skips intermediate ticks, and the second keeps them all. [Measurements](#measurements) and the [live benchmark](benchmarks/live.md) have the method and limits.

```mermaid
flowchart LR
  A["Settled mc-tick world"] --> B["Trace dust and power sources"]
  B --> C["Signal graph: max, subtract, compare, invert"]
  C --> D["Portable Rust evaluator"]
  C --> E["Cranelift kernels: scalar or SIMD"]
  D --> F["Signal strengths at each probe"]
  E --> F
```

## Compiling combinational and clocked redstone

The compiler works from a loaded mc-tick world. Use `Circuit` for final signal strengths on independent inputs and `Clocked` for a sequence of inputs on a single-clock register circuit. Both use the physical layout. MNIST needs no training weights, labels, or prediction table.

See the [cross-system measurements](benchmarks/report.html) and [raw runs](benchmarks/runs.csv). The original MNIST timings below used a different Rust toolchain.

## Full tick simulation with local wiring plans

Use the [live benchmark and reproduction guide](benchmarks/live.md) when the board depends on update order, pulses, moving blocks or entities. This path accelerates ordinary `sim.step` and `sim.step_until`. Nucleation and its HDL verifier enable local plans with their `mc-tick` feature. The standalone mc-tick crate keeps `live-wire-plans` selectable for reference runs.

Each eligible dust cell lazily compiles its local connections into a 32-bit mask. A shared Rust kernel reads the selected dust levels and calls the vanilla power rules on candidate faces, including strong power through solids. Only topology is cached. The existing scheduler still processes pistons, comparators, inventory changes, moving entities, observers, and all block notifications. A change to wiring, conductivity or possible sources invalidates at most 25 nearby entries. The next query rebuilds an evicted entry. Ordinary wire strength changes and analog output updates need no rebuild.

The table uses four bytes per world cell and is allocated on demand. Worlds over 8,388,608 cells, edge queries without a two-block margin, and unsupported rule implementations use normal reads. Resizing, changing rule tables, or copying a world starts a fresh cache. A plan never holds a pointer into world storage.

In Rust use `sim.world_mut().set_live_wire_plans(false)` for a reference run, or inspect `sim.world().live_wire_plan_stats()`. In MCP call `sim.wire_plans` after `sim.load` with `{}` for counters, `{"enabled":false}` to disable and free the table, or `{"enabled":true}` to resume. This operation preserves the current clock and state. Counters cover the current allocation. A new load follows the build default. Changes to Studio geometry still require `sim.load`.

The native snapshot modes below have separate handles and contracts. Local plans work directly on the live simulation and use no machine-code generator.

## Clocked mode

The compiler discovers side-locked repeaters and checks whether their lock signals can be derived from the external clock alone. It builds one native program for each clock level. A locked repeater supplies its previous value, and an open repeater acts as a Boolean gate. Each phase computes all next values from the same previous state, then commits them together. This permits feedback paths broken by a held register in each phase. The initial values come from the settled clock-low world.

In Rust, call `Clocked::compile(&sim, &data_pins, clock, &probes)`. Call `phase(high, &data, &mut out)` for one settled level, `cycle(&data, &mut out)` for low then high, and `reset()` to restore the captured state. In MCP, use the following two operations. Each handle has private state. Data bits and probes are in caller order.

* `sim.compile_clocked` accepts `inputs` (data levers), `clock` (one separate low lever), and `probes`. The result includes the handle and storage element count. A master-slave flip-flop contains two storage elements.
* `sim.run_clocked` accepts `handle`, `rows` and optional `reset`. It settles low, high, then low again per data row, returning the final hex strengths. The next request continues from that state. To clock a counter with no data levers, send one empty string per cycle. Set `reset` to true to replay from the captured state. The server validates the entire batch before advancing it.

For instance, these calls use the saved counter with its minimum corner at (0,0,0). Add the workspace offset to each pin if needed.

```json
{"workspace":"demo","op":"sim.compile_clocked","args":{"inputs":[],"clock":[46,1,7],"probes":[[48,1,10],[48,1,23],[48,1,36],[48,1,49]]}}
```

```json
{"workspace":"demo","op":"sim.run_clocked","args":{"handle":"<handle>","rows":["","",""],"reset":true}}
```

Bit zero is the first probe. Treat any nonzero hex digit as on. These cycles read 1, 2 and 3. Both modes operate on a private snapshot. Compiling a new plan replaces the previous handle.

The model assumes stable data and long clock phases. It cannot predict clock skew, races, pulse widths, transient outputs or arbitrary oscillators. Use mc-tick for timing, data-controlled locks, unsupported components, and live block updates. The compiler does not prove a physical circuit will settle. Check the intended clock sequence in mc-tick before relying on compiled values.

Run `cargo run --locked --release -p mc-tick-jit --example systems` from the repository root. This checks eight saved boards in [`research/redstone-eda/showcase`](../../research/redstone-eda/showcase/). The two library cells get the same supported lever connections as their Python test harness. The remaining schematics are used as saved.

## Run the MNIST-NN benchmark

From the repository root, put the exported `MNIST-NN.schem`, `ports.json`, and `examples.json` together in a directory. The commands below use `target/fixture`. The example expects the 144-pixel Sponge v3 export with ten examples in digit order. The files are local test inputs and are excluded from Git.

```sh
export CARGO_PROFILE_RELEASE_LTO=false
cargo test --locked --release -p mc-tick-jit
cargo test --locked --release -p mc-tick-jit --no-default-features
cargo run --locked --release -p mc-tick-jit --example mnist -- target/fixture 22 60000
cargo build --locked --release -p nucleation-mcp --no-default-features --features redstone-jit,code-js,http
python3 crates/mc-tick-jit/examples/stdio_mnist.py target/release/nucleation-mcp target/fixture research/redstone-eda/showcase
```

The Python demo launches a private in-memory stdio server. It checks predictions for ten repeated examples, verifies that the first input remains unchanged, checks malformed requests, and tests handle invalidation. It does not connect to a running Studio server.

## Parity with Minecraft

The [oracle world](../../worlds/mc-tick-oracle/README.md) runs 471 builds in
both Minecraft 26.2 and this repository's engines, and compares every tick. The
`jit` engine takes 71 of them and matches on 70. The miss is the flagship cruiser: the JIT
flies it out exactly, then leaves it at the far dock
([why](../../worlds/mc-tick-oracle/ORACLE_REPORT.md#far-docks-jit-only)). Dust strength isn't compared,
because the compiled graph never writes it back. The other builds need entities,
actions other than a right-click, or parts the compiler rejects.

```sh
cargo run --release -p mc-test --features jit --bin oracle-world -- run
```

## Measurements

Apple M2 Max, macOS arm64, release without LTO, Nucleation v0.18.0 base. Medians of three runs, with 264,794 occupied blocks, 144 levers and 1,319 ordered probes. The circuit compiled to 32,926 operations.

| Method | Time per image | What it measures |
| --- | ---: | --- |
| mc-tick | 221.805 ms | Toggle changed levers and run to quiescence |
| Portable signal graph | 60.523 µs | Interpret the precomputed operations |
| Native scalar | 15.412 µs | Evaluate one assignment at a time |
| Native SIMD | 1.249 µs | Average per input in batches of 32 |

The native scalar code runs 3.9× faster than the portable graph. SIMD processes 16 assignments at once and reaches about 801,000 images/s at this batch size. Timing includes packing the inputs and gathering all probe strengths. The SIMD median is a throughput measurement. A single input occupies one lane and still runs the whole kernel.

Loading and settling the board took about 496 ms. Once loaded, graph extraction took 77 ms. Cranelift took a further 95 ms for the 320,780-byte SIMD kernel set, or 119 ms for scalar. The corresponding native timings above exclude that one-time cost. Compared with interpreting the same graph, SIMD breaks even at roughly 1,600 images in full batches on this machine.

The reference ran 16,584 game ticks over 32 inputs, or about 1,168 redstone ticks/s. One redstone tick equals two game ticks. The JIT skips intermediate transitions, so converting its results to ticks/s would be misleading. The existing experimental per-world wire cache was slower in a separate paired test with 22 inputs and remains disabled.

The reference cases cover ten labeled digits, all off, all on, two alternating patterns, and 18 seeded pseudorandom grids. Each of the 42,208 probe values was checked against mc-tick, including all 150 hidden neurons, scores, winners and lamps. This tests implementation agreement. It does not measure classifier accuracy on the MNIST dataset. Warm timings cycle through these inputs for 60,000 evaluations per backend.

The separate MCP test requested just the ten winner lamps. A single call carrying 1,000 images (the ten examples repeated 100 times) took a median of 2.26 ms round trip over local stdio after compilation. The fixture schematic SHA-256 was `857fa8c79be91068b22f511c49027fad7028c3b730300ec7983cb5f536d91a45`.

## MCP usage

The standard `nucleation-mcp` build and the CLI's `mcp` and `mcp-http` features include native compilation. Use `--no-default-features --features code-js,http,live-wire-plans` on the server package for live ticks and repeated-cycle tests without Cranelift. Native compilation runs only when requested.

1. Load a schematic into a workspace and call `sim.load` with enough settling time to get `quiescent: true`.
2. Call `sim.compile_settled` with ordered `inputs` and `probes` arrays of workspace coordinates. Declare every lever exactly once. SIMD defaults to true. Set `simd` to false for a scalar kernel.
3. Pass the returned `handle` and an array of binary strings to `sim.eval_settled`. One character encodes one lever in input order. Each output string contains one hexadecimal strength per probe, from `0` to `f`. Rows are independent.

For example, for a lever at (0,1,0) beside a lamp at (1,1,0), send these arguments to the MCP `run` tool, substituting the returned handle.

```json
{"workspace":"demo","op":"sim.compile_settled","args":{"inputs":[[0,1,0]],"probes":[[1,1,0]]}}
```

```json
{"workspace":"demo","op":"sim.eval_settled","args":{"handle":"<handle>","rows":["0","1"]}}
```

The expected `strengths` array is `["0","f"]`. The server caches one compiled readout per simulation. Reloading, recompiling, or poking invalidates the previous handle. Workspace edits require a fresh `sim.load`. Snapshotting briefly borrows the workspace. Tracing, compilation, and batch execution run outside the workspace lock. The cache is transient.

Requests are capped at 8,192 inputs and 8,192 probes, 4,096 rows per batch, 2,000,000 combined input and output characters, and 150 million operation evaluations. Compilation also limits world size, dust traversal and program length. Split large batches as needed.

## How it works

The [MCHPRS Redpiler design](https://github.com/MCHPR/MCHPRS/blob/master/docs/Redpiler.md) inspired the use of a circuit graph. This implementation uses mc-tick power queries and generates machine code with Cranelift.

1. Copy a settled vanilla world. Turn variable sources off in that private copy. Test individual candidate sources using mc-tick's directional power rules, including conduction through solids.
2. Search backward from each relevant dust tap. Each dust step loses one strength unit. Sources more than 14 steps away contribute zero. Keep the shortest path from each source.
3. Topologically order the requested logic. Lower it to maximum, saturating subtraction, comparison, Boolean restoration and inversion. Fold constants and share identical operations.
4. Emit straight-line kernels in groups of up to 512 operations. Keep intermediates local unless a later group or probe needs them. The SIMD version uses byte lanes and saturating subtraction. No schematic data is interpreted as executable instructions.
5. Call the finalized kernels and gather probe strengths. The JIT owns the code and frees executable memory when dropped. The portable Rust evaluator works with native features disabled.

Supported devices include levers, dust, torches, repeaters, compare and subtract comparators, direct composter inputs, redstone blocks, lamps and a limited set of passive materials. The compiler rejects through-block composter reads and unresolved feedback. Only clocked mode accepts repeater locks. A special case in the adder is a subtract comparator feeding its own side through lossy dust. At a stable point its output is positive exactly when its rear input exceeds the external side input. The compiler uses that identity only for a Boolean repeater tap at zero dust loss. It still rejects an analog probe on the loop.
