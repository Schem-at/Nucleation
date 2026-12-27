<div align="center">

# mc-tick

**A headless, vanilla-accurate Minecraft tick engine in Rust.**

[See it run](#see-it-run) · [What it covers](#what-it-covers) · [Validation](#how-it-is-verified) · [Using it](#using-it) · [Documentation](#documentation-map) · [Native JIT](../mc-tick-jit/README.md)

<img src="../../docs/media/mctick-sim.gif" width="760" alt="A 6x6 sliding piston door closing and reopening one game tick at a time, with a bar chart of blocks changed on each tick">

<sub>A 6×6 sliding door from this crate's <a href="tests/corpus/litematics/6x6_sliding_door.litematic">test corpus</a>. Each step is one mc-tick game tick; the bars count blocks changed on that tick.</sub>

</div>

Load a build, run it the way the game would — tick by tick, in the game's own
phase order, with pistons that push what vanilla pushes, comparators that read
what vanilla reads, and entities that move the way vanilla moves them — then
read the results as data.

The engine is headless and self-contained: no window, no game, no rendering.
Rendering a run is a separate nucleation feature that consumes this engine's
output; see [the user manual](../../docs/features/tick-simulation.md).

## See it run

### Redstone and pistons

<table>
<tr>
<td width="50%" align="center"><img src="../../docs/media/tick-sim/quickstart.gif" alt="A button press extends a sticky piston, which pushes a stone block and pulls it back"></td>
<td width="50%" align="center"><img src="../../docs/media/tick-sim/piston-shove.gif" alt="A sticky piston pushing a frozen fireball and leaving it displaced"></td>
</tr>
<tr>
<td align="center"><sub>A button, a sticky piston and one stone</sub></td>
<td align="center"><sub>Pistons displace entities by the exact vanilla distance</sub></td>
</tr>
</table>

### Order inside a tick

Every update is recorded in the order it was dispatched, so you can look inside a single tick.

<table>
<tr>
<td width="50%" align="center"><img src="../../docs/media/tick-sim/subtick-wave.gif" alt="Redstone updates sweeping a 13x13 dust field within one game tick"></td>
<td width="50%" align="center"><img src="../../docs/media/tick-sim/subtick-heat.png" alt="The same dust field colored by how many updates each cell received"></td>
</tr>
<tr>
<td align="center"><sub>One tick of dust updates, in dispatch order</sub></td>
<td align="center"><sub>Updates per cell for the same press</sub></td>
</tr>
</table>

### Items, fluids and entities

<table>
<tr>
<td width="33%" align="center"><img src="../../docs/media/tick-sim/items.gif" alt="A dropper throwing items that slide to rest"></td>
<td width="33%" align="center"><img src="../../docs/media/tick-sim/water.gif" alt="Water spreading ring by ring in a stone basin"></td>
<td width="33%" align="center"><img src="../../docs/media/tick-sim/hitbox.gif" alt="Three minecarts landing on a villager, in a boat, and through an armor stand"></td>
</tr>
<tr>
<td align="center"><sub>Items</sub></td>
<td align="center"><sub>Fluids</sub></td>
<td align="center"><sub>Hitboxes</sub></td>
</tr>
</table>

<p align="center">
<img src="../../docs/media/tick-sim/entity-cast.png" width="860" alt="Minecarts, a blaze, a villager, an armor stand, a boat and fireballs">
<br><sub>The entity types the engine models as machine parts.</sub>
</p>

The code for each scene is in the [user manual](../../docs/features/tick-simulation.md).

## What it covers

- **The tick loop**: vanilla's ten phases in order (scheduled block ticks,
  fluid ticks, block events, entities, block entities, …), with block events
  that chain within a tick and piston moves that complete two phases after the
  event that started them.
- **Redstone**: dust (locational, like the game), torches with burnout,
  repeaters with locking, comparators with stored output, observers,
  quasi-connectivity, buttons, levers, plates (including weighted plates and
  their analog levels), detector rails, note blocks, dispensers and droppers
  with inventories, hoppers, crafters, copper bulbs, and sculk sensors with
  their vibration frequencies.
- **Pistons**: push limits and immovables, sticky retraction and the
  short-pulse block drop, `moving_piston` collision semantics, and vanilla's
  actual `moveCollidedEntities` for how strokes displace entities.
- **Entities**: items, minecarts (rail physics, cart-cart collision, furnace
  cart rules), and a measured registry of frozen bodies used as machinery —
  fireballs, blazes, villagers, boats, armor stands, a `NoAI` Breeze.
  IEEE-754 velocities (NaN, ±Inf,
  denormals) are preserved exactly, with `Entity.load`'s version-dependent
  rules selected by the build's DataVersion.
- **Projectiles and explosions**: arrows, wind charges and their deflection off a
  Breeze; primed TNT with its 80-tick fuse, blast resistance and water
  absorption. Item drops from blocks destroyed by a blast are not modelled.
- **Fluids and falling blocks**: water and lava with their reactions, and falling
  sand, gravel, concrete powder, anvils and scaffolding.
- **Determinism**: seeded runs reproduce bit-for-bit via a faithful
  `java.util.Random`; unseeded runs use each distribution's mean.
- **Control**: step, run, run-until-quiescent, right-click, place blocks,
  checkpoint and restore.
- **Observability**: every block change with its tick; every neighbour/shape
  update with its intra-tick dispatch order and phase; entity positions;
  per-tick event summaries.

Anything the engine cannot model **refuses to load, by name** — a block, an
entity kind, or a modelled entity carrying state nobody has implemented. A
quietly wrong simulation is the one failure mode this tool does not permit.

## How it is verified

Behaviour is derived from the unobfuscated Minecraft server jar and validated
against traces captured from the real game running headless
([`minecraft/gametest/`](../../minecraft/gametest/README.md)). `cargo test -p mc-tick` replays those captures and diffs
the engine tick by tick; when the engine and a capture disagree, the capture
wins. Builds can also carry their own tests: a `.litematic` with an embedded
scenario descriptor runs under the `nucleation test` command with no Rust naming
it (see the [descriptor format](tests/cases/README.md) and the
[scenario builds](../nucleation/tests/scenarios/)).

```text
nucleation test crates/nucleation/tests/scenarios     # from the repository root
```

The broadest check is the [oracle world](../../worlds/mc-tick-oracle/README.md),
a Minecraft save with 471 builds in 15 categories. Each build's chest holds
a written book with its inputs and expected results, and the same book drives
both real Minecraft 26.2 and mc-tick. Every tick is compared.

<p align="center">
<img src="../../docs/media/oracle-world-map.png" width="860" alt="Isometric view of the oracle world: 15 rows of small redstone builds on coloured floor tiles, one row per category">
<br><sub>The whole oracle world, one row per category, with the flagship cruiser's plot at the bottom left. mc-tick matches Minecraft 26.2 on every tick of 469 of the 471 builds. The other two differ because of how the test is set up.</sub>
</p>

```text
nucleation test worlds/mc-tick-oracle                 # from the repository root
nucleation test worlds/mc-tick-oracle --filter breeze --render out/
```

The first command checks each book's assertions, and all 471 plots pass. The
[oracle tools](../../worlds/mc-tick-oracle/README.md#quickstart) do the stricter
tick-by-tick comparison. The second also
[films the matching builds](../../docs/cli-scenes-and-video.md#film-a-test-run).

The largest flying machine in it is the
[flagship cruiser](../../research/slimestone-cruiser/README.md#the-cruiser), 72 blocks
of slime and honey. It flew 48 blocks out and back on a real Minecraft 26.2 server,
and mc-tick matched every block, comparator and cart position on
[all 1,100 ticks](../../worlds/mc-tick-oracle/ORACLE_REPORT.md#the-flagship-cruiser-in-the-real-game).
A second build, a [three-floor elevator](../../research/slimestone-cruiser/README.md#the-elevator)
with a minecart aboard, makes every trip here but hasn't been checked in the game.

The flagship conformance target is the world-record 55-block 3x3 piston door —
a machine made of NaN minecarts, frozen fireballs and a blaze used as an entity
wall. The engine runs its full close-and-reopen cycle with zero divergent ticks
against a capture of real Minecraft doing the same.

## Using it

**From Python, JavaScript, PHP, C or Kotlin**: use nucleation's bindings — the
engine is exposed as `TickSimulation`. The
[user manual](../../docs/features/tick-simulation.md) is written against the
Python API and covers building scenes, running, reading state, and composing
with the renderer.

**From Rust**: the crate is deliberately low-ceremony inside nucleation's
workspace, but constructing a fully-wired `Simulation` takes several steps
(state interning, behaviour registration, physics/fluid/rail tables, entity
spawning, settle mode). The canonical setup is
`build_sim` in [`crates/mc-test/src/eval.rs`](../mc-test/src/eval.rs), and the
bridge ([`crates/nucleation/src/bridge/mc_tick.rs`](../nucleation/src/bridge/mc_tick.rs)) shows the same wiring
behind the `TickSimulation` API. Small self-contained tools live in
[`examples/`](examples/):

```text
cargo run -p mc-tick --example sim_summary -- path/to/build.snbt
```

## Documentation map

- [User manual](../../docs/features/tick-simulation.md) — the API, with
  runnable Python examples.
- [Mechanics notes](../../docs/features/tick-simulation-mechanics.md) — the
  measured behaviour underneath: version-gated NaN loading, entity hitboxes as
  mechanism, piston-entity displacement, plates and rails.
- [`docs/history/`](docs/history/) — the engineering record: the project
  charter, the roadmap as it evolved, and the record-door investigation that
  drove the entity work. Valuable, but it is history, not documentation.

### Diagnostic option lifetime

The `MC_TICK_TRACE_*` options and `MC_TICK_DEBUG_COMPARATOR` are sampled once
per process on first use. Set them before simulation; changing them requires a
new process. Public recording controls remain dynamic. `discard_recording()`
drops ordinary block, inventory, entity and timeline recording while preserving
simulation state and independent update recording; `record()` starts fresh logs.

### Scaffolding

Scaffolding is an active simulation component in every shared-engine caller.
Raw `InWorld` loading preserves saved states. Placement and shape notifications
schedule support recomputation for the next block tick; vertical stacks inherit
distance, horizontal neighbours add one, and flag-3 state changes notify
observers. All distance/bottom/waterlogged companions are registered. Waterlogged
scaffolding schedules and runs water spread through the existing fluid model.
Piston support checks use the moving head/base geometry at the current progress.

The committed `scaffolding12111` captures cover observer activation, retraction,
14 support configurations, vertical propagation, support removal/restoration,
and enclosed water spread. They compare every tick-end block, not complete
entity state or intra-tick update order. Newly unsupported scaffolding drops an
item. A scaffold already saved at distance 7 falls as a falling block when there
is ground below it. With no ground in the loaded box, the state is reported
through `unknown_report()` instead. General water shape
occlusion and moving partial-block support retain the engine's existing limits.
