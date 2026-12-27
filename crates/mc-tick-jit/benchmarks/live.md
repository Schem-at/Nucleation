# Speeding up live redstone

Measured 18 December 2026 on an Apple M2 Max, macOS arm64, Rust 1.93.1, release with LTO off. [Raw elapsed times](live.csv) · [Implementation and controls](../README.md#full-tick-simulation-with-local-wiring-plans).

Both columns run the full mc-tick scheduler with the same diode-priority fix. The fast path specializes local dust connections. Timing includes input changes and simulation. It excludes schematic loading, initial settling, output assertions, and MCP transport. CPU-21 includes clock sampling. RTPS is simulated redstone ticks per wall-clock second, computed as game ticks divided by twice the elapsed seconds. An ordinary real-time world runs at 10 RTPS.

| Circuit | Cases | Total game ticks | Before ms/case | Planned ms/case | Speedup | Before RTPS | Planned RTPS |
|---|---:|---:|---:|---:|---:|---:|---:|
| CPU-21 | 1 | 1,427 | 518.095 | 413.003 | 1.25× | 1,377 | 1,728 |
| Piston bank | 1 | 1,536 | 110.861 | 78.892 | 1.41× | 6,928 | 9,735 |
| MNIST-NN | 22 | 11,234 | 199.574 | 176.229 | 1.13× | 1,279 | 1,449 |
| dff | 256 | 3,894 | 0.085 | 0.055 | 1.54× | 89,222 | 137,848 |
| register4 | 256 | 7,254 | 0.328 | 0.209 | 1.57× | 43,228 | 67,924 |
| counter4 | 256 | 23,616 | 1.557 | 1.006 | 1.55× | 29,627 | 45,869 |
| accumulator4 | 256 | 33,890 | 2.112 | 1.453 | 1.45× | 31,344 | 45,540 |
| adder4_cells | 512 | 24,034 | 0.592 | 0.418 | 1.42× | 39,668 | 56,209 |
| mult4x4_stacked | 256 | 52,954 | 8.702 | 6.406 | 1.36× | 11,886 | 16,146 |
| alu8 | 128 | 16,308 | 27.756 | 19.766 | 1.40× | 2,295 | 3,223 |
| kogge_stone_32bit | 32 | 5,494 | 75.110 | 52.817 | 1.42× | 1,143 | 1,625 |

The CPU and piston bank use six paired runs with alternating order in one binary. The remaining boards use three runs per build in order A, B, B, A, A, B, where B enables the feature. Values are ratios of median elapsed times. These are local measurements on a shared machine. The separate [native readout benchmarks](report.html) skip intermediate ticks and measure a different operation.

## Repeated piston-door cycles

The new runner reuses transitions learned by running the physical circuit in mc-tick. It checks the simulation state, the requested click and the time to the next observation. The first encounter runs ordinary simulation. The fast path installs a previously verified successor with the clock, scheduled work, piston motion, hopper timestamps, torch history and random stream advanced. The runner is opt-in and separate from the machine-code JIT.

Each test starts both simulators identically and cycles continuously without resetting. Both have local wiring plans enabled. **The batch columns include every cold miss.** The warm columns are medians after four cycles. The final column repeats the experiment with a separate call and a checkpoint comparison every single game tick. Verification and file loading are outside timers. [Raw paired runs](transitions.csv).

| Door | Ticks per cycle | 55 ordinary cycles | 55 with reuse | Overall gain | Warm cycle before → after | Warm gain | Warm gain observing every tick |
|---|---:|---:|---:|---:|---:|---:|---:|
| 4×4 vault | 70 | 38.62 ms | 1.08 ms | 35.8× | 676 → 3.46 µs | 195× | 14.0× |
| 6×6 sliding | 95 | 127.37 ms | 2.54 ms | 50.2× | 2,296 → 4.04 µs | 568× | 15.5× |
| 3×3 hipster | 320 | 414.96 ms | 15.35 ms | 27.0× | 7,265 → 11.33 µs | 641× | 5.9× |
| Record 55 with 24 entities | 400 | 135.60 ms | 129.39 ms | Bypass | No hits | — | — |

These tests include the time between strokes. The earlier door table below measures only active strokes. For the three cacheable doors the benchmark compared complete checkpoints after **each** of 110 strokes, then ran 14 fresh cycles per door checking every tick. Record 55 checks blocks, bodies and moving pistons and takes no fast path. Variations in its elapsed time are noise. No fresh, unseen redstone input gets the warm speedup.

The vault and slider each needed two misses. The hipster needed four because its inventory changes between cycles. A one-slot dropper has only one choice, but each draw still advances the RNG. Any random draw with other possible outcomes requires matching the original RNG state. A changed click, pending event or cooldown can cause a miss. Mutable access via the runner clears its history. Active entities, custom behaviors, random ticking and event recording bypass reuse. Storage is capped at 512 transitions and 16 MiB of voxel arrays, plus dynamic checkpoint data.

Run from the repo root with `DOOR_CONTINUOUS=55 CARGO_PROFILE_RELEASE_LTO=false cargo bench --locked -p nucleation --bench door_plans --features live-wire-plans`. Times use paired calls in alternating order. The per-tick comparison is capped at 14 cycles. The first four are excluded only from warm medians.

### Using the runner

In Rust use `let mut runner = sim.transitions();` then `runner.advance(Some(lever), 30)` to use a lever and run 30 game ticks. Pass `None` to advance without a click. Observe state with `runner.simulation()`. Use one-tick requests for frame-by-frame updates. Use ordinary mc-tick for ordered event logs.

The MCP operation `sim.test_cycles` works from a private in-world copy of a loaded schematic. It clicks once before every interval, then samples the requested blocks. Coordinates are workspace coordinates. It leaves live simulation state untouched. For example, the local copper 3×3 export uses the following arguments after import. Set `reuse` to false for a reference pass. The result includes all samples and hit, miss and bypass counts. Elapsed time covers simulation and sampling.

```json
{"pos":[2,4,8],"probes":[[8,4,6]],"intervals":[60,60],"cycles":100,"warmup":10,"reuse":true}
```

## Piston doors

The [door harness](../../nucleation/benches/door_plans.rs) ran 101 paired cycles per door after ten warmups. Both paths use the same release binary, alternate which runs first, and start each pair from the saved state with a cold cache. Each cycle includes two clicks. The timer runs from each click through the last block change of that stroke. The gap between strokes and trailing idle time still run outside the timer. [Raw stroke times in nanoseconds](doors.csv).

| Door | Close + reopen game ticks | Before ms | Planned ms | Before RTPS | Planned RTPS | Plans built / evicted |
|---|---:|---:|---:|---:|---:|---:|
| 3×3 hipster | 16 + 47 | 8.335 | 7.055 | 3,779 | 4,465 | 1,089 / 907 |
| 4×4 vault | 11 + 11 | 0.761 | 0.685 | 14,459 | 16,061 | 240 / 221 |
| 6×6 sliding | 16 + 14 | 2.457 | 2.256 | 6,106 | 6,648 | 508 / 455 |
| 3×3 record door 55 | 38 + 39 | 0.976 | 0.981 | 39,440 | 39,262 | 0 / 0 |

Every timed cycle checked collision across each closed panel cell, clearance on reopening and restoration of the full block layout. The vault check spans all three layers. The separate tick-by-tick comparison covered 885 game ticks, 16,403 ordered writes and 491,792 delivered updates across the four doors. It also checked in-flight piston blocks, comparator levels, inventory events, bodies, items and carts. Door 55 uses 24 entity bodies including minecarts with intentional NaN velocity components, compared by their exact bits. It made no eligible dust queries and saw no measurable benefit. The engine simulated its entity physics on both paths.

Reproduce with `CARGO_PROFILE_RELEASE_LTO=false cargo bench --locked -p nucleation --bench door_plans --features live-wire-plans`.

## Correctness and recomputation

- **CPU-21-Sieve** ran 440 preparation ticks followed by 1,427 measured ticks. The first rising edge was at execution tick 28. All 20 edges arrived, registers ended at B7 and 65 and lamp bytes at 48 and 9A. A separate lockstep pass compared the worlds after each tick, 607,777 ordered writes, 26,873,214 ordered updates, comparator strengths, recorded inventory and entity events, bodies, carts and items. Its 15,105,792-byte table built 35,757 plans, with zero geometry evictions during this workload.
- **Piston bank** ran 32 sticky pistons for 128 alternating 12-tick intervals. Each pushed or pulled a redstone block at one end of 12 dust, with an entity on a weighted plate at the other. All 4,096 endpoint checks alternated between levels 4 and 1. Each run built 8,576 plans and evicted 8,224 in a 92,700-byte table. Separate tests compare ordered updates on a moving source and weighted plate changes against uncached simulation.
- **MNIST-NN** ran ten examples, four fixed patterns and eight seeded vectors. Each build checked all 1,319 probes against the compiled circuit. The eight smaller boards checked logic against expected results, including each clock phase for sequential circuits. All boards took the same total game ticks in both configurations.
- **Edit tests** exercise 20,000 deterministic edits, changing comparator outputs under unchanged blocks, swapping rule tables with colliding state IDs, resizing, cloning and disabling the cache. Large worlds, boundaries, custom rules and experimental dust retain their existing paths.

## Reproduction

Run from the repository root with the CPU-21 schematic at `target/cpu.schem` and the local MNIST export in `target/fixture`. The CPU harness assumes the same CPU-21 diode-priority correction on both paths.

```sh
export CARGO_PROFILE_RELEASE_LTO=false
cargo test --locked --release -p mc-tick --features live-wire-plans
cargo test --locked --release -p mc-tick --features live-wire-plans \
  --test live_wire piston_bank_throughput -- --ignored --nocapture
cargo build --locked --release --lib -p nucleation --features mc-tick,mc-tick/live-wire-plans
rustc --edition=2021 -O -L dependency=target/release/deps \
  --extern nucleation=target/release/libnucleation.rlib \
  crates/mc-tick-jit/benchmarks/cpu21_live.rs -o target/cpu21_live
target/cpu21_live target/cpu.schem check
target/cpu21_live target/cpu.schem
cargo build --release --locked -p mc-tick-jit --examples
cp target/release/examples/mnist target/mnist-ref
cp target/release/examples/systems target/systems-ref
cargo build --release --locked -p mc-tick-jit --examples --features mc-tick/live-wire-plans
cp target/release/examples/mnist target/mnist-final
cp target/release/examples/systems target/systems-final
for mode in ref final final ref ref final
do
  target/mnist-$mode target/fixture 12 100
  target/systems-$mode redstone-eda/showcase
done
```

Use the MNIST `reference` line and the systems `tick_us` column for live timings. Each already averages over cases. The CSV reports milliseconds. A CPU or piston case is one whole measured run.
