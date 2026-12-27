# Performance benchmarks

Nucleation keeps three complementary benchmark layers. They deliberately do
not share one headline number because they answer different questions.

## Public Python API

The wheel targets CPython 3.12+ (stable ABI) and builds with CMake and
nanobind. A self-contained environment, independent of the system Python:

```bash
uv venv -p 3.12 .venv-bench          # uv downloads 3.12 if it is missing
uv pip install -p .venv-bench/bin/python build mcschematic
.venv-bench/bin/python -m build --wheel bindings/python --outdir target/python-wheels
uv pip install -p .venv-bench/bin/python target/python-wheels/nucleation-*.whl
```

Comparable operations against `mcschematic`:

```bash
python benches/bench_python.py --warmups 3 --iterations 21
```

Nucleation-specific editor and simulation workflows:

```bash
python benches/bench_realistic_python.py --warmups 3 --iterations 21
python benches/bench_realistic_python.py --filter redstone
```

The realistic suite covers deterministic sparse placement, named regions,
barrel signal and jukebox record shorthands, content-bearing block
replacement, `{simulate=true}` placement, and schematic-to-tick-engine piston
simulation. It also compares repeated convenience placement with
`set_blocks_simulated`, which selects one local active component and amortizes
its construction across an ordered sequence. Simple deterministic placement
components may be handled by the generic resolver pipeline without constructing
the tick engine; interactive neighbours force the correctness fallback. Every
scenario performs a correctness smoke check before timing;
an invalid or inert workload fails instead of publishing a fast number.

Both scripts accept `--json PATH` for machine-readable results. Run them from
an otherwise idle host against a freshly built wheel. Do not compare results
from different machines or power modes as if they were a regression series.
On virtual machines, pin both runs to one CPU (`taskset -c 3 python ...`):
migrations between vCPUs make whole runs bimodal (2-3x apart), which swamps
the differences being measured.

## Rust schematic core

```bash
cargo bench --bench block_placement
cargo bench --bench block_placement -- realistic_sparse_placement
cargo bench --bench block_placement -- content_shorthands
cargo bench --bench block_placement -- chest_batch_phases
```

These Criterion benchmarks remove the Python boundary and isolate palette,
region, block-state parsing, block-entity, fill, transformation, copy, and
export costs. `chest_batch_phases` compares the batch API
(`UniversalSchematic::set_blocks_from_string`) with the per-call loop in
`set_block_chest_nbt`.

## Mesh voxelization

```bash
cargo bench --features voxelize --bench voxelize_bench
NUCLEATION_BENCH_LARGE=1 cargo bench --features voxelize --bench voxelize_bench
```

Solid and shell fills of a generated 5,000 triangle UV sphere at 32 and 64
voxels, plus the textured `BoxTextured.glb` cube at the same sizes. Size 128
is behind `NUCLEATION_BENCH_LARGE=1`. Every case rebuilds the mask and the
surface field per iteration (`MeshShape::clone_uncached`), so the numbers are
cold fill times, not cache hit times.

## Simulation movies

```bash
cargo bench --features rendering,mc-tick --bench tick_movie
cargo bench --features rendering,mc-tick --bench tick_movie -- capture   # a subset
TICK_BENCH_ITERS=9 cargo bench --features rendering,mc-tick --bench tick_movie
```

`capture/*` records a circuit with `TickMovie::capture`: simulating, finding
what changed on each tick, and meshing. The `24MiB_pack` case adds textures the
scene does not use, and `big_floor_400t` a large floor that never changes;
neither should cost much. `render/*` draws frames and needs a GPU adapter. Each
row ends in a hash of the result, which an optimization must not change.

The `cruiser` cases fly the machine in `research/slimestone-cruiser/` 48 blocks
out (`leg`) and home again (`trip`), and are skipped where that file is missing.
Every block of it passes through many cells, so they show whether the cost of a
recording follows the number of different blocks or the distance they travel.

## Baselines and regression checks

Criterion compares against a named baseline recorded on the same machine:

```bash
git switch main && tools/bench.sh save main
git switch my-branch && tools/bench.sh compare main
tools/bench.sh compare main block_placement region_bench   # a subset
```

`tools/bench.sh` runs every root bench with the features they need
(`voxelize`, `scripting`) and passes `--save-baseline` / `--baseline` through.
Criterion then reports each case as improved, regressed or unchanged with a
confidence interval. Results are only comparable for the same machine, power
mode and toolchain; never compare numbers across machines as a regression
series.

`block_placement` runs 60 samples in an 8 s window, so every case gets a
stable estimate without Criterion extending the window. Cases that would only
read a cached value (`Region::count_blocks`, `is_empty`) are deliberately not
benchmarked; `region_bench/rescan_content` times the scan that maintains
those caches instead.

## Redstone tick engine

```bash
cargo bench -p mc-tick --bench tick
cargo bench -p mc-tick --bench tick -- --test
```

The engine suite uses real fixtures: a 32-bit adder, a 6x6 piston door, a
flying machine, and BB. It separates construction/settling, idle and active
ticks, complete solve time, search-style batches, and timeline-recording
overhead. Each active fixture asserts that it really moved or computed the
expected result before Criterion records timings.

### Door throughput in Rust

```bash
cargo bench --locked --bench tick_doors
```

This standalone benchmark calls `mc_tick::Simulation` directly. It reports
the median and 5th and 95th percentiles of run times in microseconds,
plus nanoseconds per tick and TPS computed from the median. The default
is 301 samples after 15 warmups. Set `DOOR_SAMPLES` to a positive odd
number to change the sample count.

The primary rows time only `Simulation::run`. Rows marked `+ input` also
include synchronous work in `use_block`. Recording is disabled. Loading,
settling, checkpoint restoration and correctness checks are outside the
timers. The 3×3 and 6×6 samples run through the last recorded block change
in their 200- and 40-tick observation windows, respectively. Those windows
measure activity and carry no claim about doorway clearance.

The 99 uses an external save under `$DOOR_CORPUS/Regular` (default corpus
`../door-corpus`) and skips when absent. A verification
pass checks the stationary panel, aperture collision and block reset for
two cycles. Active time pairs 46 closing ticks and 101 opening ticks,
excluding the intervening 154 ticks. Replay includes all four inputs and
all 800 ticks, including idle time. Use the active row for engine comparisons.

If present under the same corpus root, the three 209 builds use seed 8 and
40 warmup ticks. The untimed check reproduces the first cycle with inputs
at boundaries 0 and 3,000. It requires the final uninterrupted quartz panel
from tick 47 and collision clearance from 3,745 ticks after the second input.
Each timed sample restores the appropriate checkpoint and measures the
47 or 3,745 calls to advance the engine. This excludes the long idle gap
and all collision and panel queries. See the [headless verifier](../../../minecraft/gametest/README.md)
for the independent comparison to both Java cycles.

Set `DOOR_LONG_SAMPLES=3` to add complete 312b, 432, 493 and 608 openings
and closures plus the verified 364b closure. This option has a separate odd
sample count because each opening can take seconds. It uses 40 warmup ticks,
seed zero, inputs before ticks 1 and 5,001 and checkpoint restoration outside
the timers. Verify the counts and passability transitions separately with
`NUCLEATION_LONG_DOOR_TESTS=1 cargo test --release --locked --no-default-features --features mc-tick --test glass_replay --test door_608`.
