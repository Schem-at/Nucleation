# Tick simulation

`TickSimulation` loads a schematic into the `mc-tick` engine and advances it in
the game's phase order. Blocks, scheduled ticks, fluids, pistons, and entities
change headlessly. The resulting state remains queryable as data.

This is separate from the MCHPRS
[redstone simulator](redstone-simulation.md), which compiles a circuit for fast
logic evaluation. The tick engine retains update order and timing. A piston door
can depend on which opposed piston receives its notification first.

### Acceleration options in the source build

Nucleation's `mc-tick` feature and the HDL verifier enable local dust wiring
plans automatically. Signal values are read live. Moving blocks invalidate
nearby plans. To compare with ordinary power queries, call
`sim.world_mut().set_live_wire_plans(false)` in Rust or
`sim.wire_plans` with `{"enabled":false}` in MCP.

For repeated tests, `sim.transitions()` creates an exclusive Rust runner.
Each `advance(Some(lever), ticks)` clicks once and advances to the next
observation. Use `advance(None, 1)` for the next frame. Reuse needs a matching
state and input. Recording or active entities keep the normal tick path.
In Studio, `sim.test_cycles` samples probes on a private copy of a saved
schematic and reports hits, misses and bypasses.

The standard native MCP build also includes `sim.compile_settled` and
`sim.compile_clocked` for supported fixed circuits. The resulting private
programs evaluate settled signals. Use live ticks to measure delays, races
or intermediate movement. See the [compiler guide](https://github.com/Schem-at/Nucleation/blob/master/crates/mc-tick-jit/README.md)
and [door benchmarks](https://github.com/Schem-at/Nucleation/blob/master/crates/mc-tick-jit/benchmarks/live.md).

The boundary between simulation and rendering stays explicit:

- `TickSimulation` consumes a schematic and produces queryable state. It opens
  no window and requires no rendering feature.
- The renderer consumes a schematic and produces pixels. It has no tick model.
  A simulation snapshot supplies the schematic between them. See
  [rendering a run](#rendering-a-run).

The engine is checked against captures from headless Minecraft. When a capture
and the implementation disagree, the capture is the reference. Version-gated
entity loading, displacement laws, and measured hitboxes are documented in the
[mechanics notes](tick-simulation-mechanics.md).

The widest check is the [oracle world](https://github.com/Schem-at/Nucleation/blob/master/worlds/mc-tick-oracle/README.md):
330 small builds in one Minecraft save, run by both Minecraft 26.2 and mc-tick
and compared on every tick. 327 match exactly. The other three are
[side effects of running every build in one server](https://github.com/Schem-at/Nucleation/blob/master/worlds/mc-tick-oracle/ORACLE_REPORT.md).

<img src="https://raw.githubusercontent.com/Schem-at/Nucleation/master/docs/media/oracle-world-map.png" width="820" alt="Isometric view of the oracle world: 15 rows of small redstone builds on coloured floor tiles, one row per category">

## Loading a simulation from Rust

Use the Git release for the `mc-tick` feature. The crates.io package omits
the workspace tick engine. No bridge or rendering features are required.

```toml
[dependencies]
nucleation = { git = "https://github.com/Schem-at/Nucleation", tag = "v0.18.0", features = ["mc-tick"] }
```

```rust
use nucleation::tick::{from_schematic, LoadError, Pos, Simulation, TickSettleMode};
use nucleation::UniversalSchematic;

fn load(saved: &UniversalSchematic, world_min: Pos) -> Result<Simulation, LoadError> {
    let mut sim = from_schematic(saved, TickSettleMode::InWorld, world_min, &[])?;
    sim.discard_recording(); // Optional when only the current state matters.
    Ok(sim)
}
```

`TickSimulation.from_schematic` calls this same function. The schematic's
minimum corner becomes local `(0, 0, 0)`. Pass the world coordinates of that
corner for dust ordering and entity physics. Keep the source data version on
the schematic so minecart motion and rider placement follow the saved game.
For a crop rebased to zero, use its original world minimum.

`InWorld` trusts saved states. `Quiet` runs placement callbacks.
`Placement` also settles neighbors. The last argument accepts a slice of
extra block descriptors to register for later placement. A failed load
returns `LoadError` with the reason. Unsupported entities refuse the whole
build. Simulation changes are recorded by default.

## Try it live: interactive 3D `mc-tick` + Nucleation mesher lab

This sandbox runs **Nucleation's actual Rust mesher (`MeshResult`)** and
**`mc-tick` tick engine (`TickSimulation`)** live in WebAssembly inside an
interactive Three.js viewport:

- **Click directly on 3D blocks** in **Interact** mode to flip levers, press
  buttons, or cycle repeater delays (`1 → 2 → 3 → 4`).
- **Build or edit in 3D**: pick any redstone block from the hotbar to place it
  on a block face (redstone dust connects automatically through `mc-tick`), or
  use **Break** / `Shift+Click` to mine blocks.
- **Play in real time** (`2–20 TPS`) with smooth piston animation, step tick by
  tick, drop any `.schem` / `.litematic` / `.nbt` schematic onto the canvas, or
  load your own Minecraft resource pack `.zip` / `client.jar`.

<div class="sdf-studio" data-tick-studio>
  <noscript>
    <p>Enable JavaScript to run the live WebAssembly mc-tick redstone simulator.</p>
  </noscript>
</div>

## Quick start: build a scene, press the button

The examples on this page are Python (`pip install nucleation`). The same API
exists in JavaScript (camelCase, `BigInt` seeds, bytes in place of file paths),
PHP, C and Kotlin: see [bindings](bindings-and-languages.md).

```python
import json
from nucleation import Schematic, TickSimulation, TickSettleMode

# button -> dust -> sticky piston -> stone block
scene = Schematic.create("piston_demo")
for x in range(6):
    scene.set_block(x, 0, 0, "minecraft:smooth_stone")
scene.set_block(0, 1, 0, "minecraft:oak_button[face=floor,facing=east,powered=false]")
scene.set_block(1, 1, 0, "minecraft:redstone_wire{simulate=true}")   # placed through the
scene.set_block(2, 1, 0, "minecraft:redstone_wire{simulate=true}")   # engine; see below
scene.set_block(3, 1, 0, "minecraft:sticky_piston[facing=east,extended=false]")
scene.set_block(4, 1, 0, "minecraft:stone")

sim = TickSimulation.from_schematic(scene, TickSettleMode.Placement, 0, 0, 0, "")

sim.use_block(0, 1, 0)          # press the button
sim.run(10)
print(sim.get_block(4, 1, 0))   # minecraft:piston_head[facing=east,...]
print(sim.get_block(5, 1, 0))   # minecraft:stone: pushed one cell east

sim.run_until_quiescent(200)    # button pops, sticky piston pulls the block home
print(sim.get_block(4, 1, 0))   # minecraft:stone
print(sim.tick_count(), sim.changes_count())   # 32 30
```

Every block change carries its tick:

```python
for c in json.loads(sim.changes_json())[:3]:
    print(c["tick"], c["pos"], c["from"], "->", c["to"])
# 0 [0, 1, 0] minecraft:oak_button[...powered=false] -> ...powered=true
# 0 [1, 1, 0] minecraft:redstone_wire[...power=0]    -> ...power=15
# 0 [2, 1, 0] minecraft:redstone_wire[...power=0]    -> ...power=14
```

<img src="https://raw.githubusercontent.com/Schem-at/Nucleation/master/docs/media/tick-sim/quickstart.gif?v=3" width="560" alt="The scene above: each set_block call lands one block, then the button is pressed, the sticky piston pushes the stone one cell east, and pulls it back when the button pops">

That is the code above, animated: the `set_block` loop assembling the scene one
block at a time, then the simulation running: press, push, button pop,
retract. The wires were placed with a `{simulate=true}` tag, so the schematic
stores them already connected (`east=side`, `west=side`) instead of as bare
defaults. That tag is the next section.

## Placing through the engine

Writing full state strings: every wire connection, every `powered` flag: is
exact but tedious. The `{simulate=true}` brace tag hands the placement to the
tick engine instead: the schematic is treated as a world, and the block is
placed the way a hand would place it. Its state derives from the
neighbourhood, its `onPlace` runs, and whatever the placement genuinely
triggers is written back into the schematic:

```python
scene = Schematic.create("tagged")
for x in range(4):
    scene.set_block(x, 0, 0, "minecraft:smooth_stone")
scene.set_block(0, 1, 0, "minecraft:redstone_block")

scene.set_block(1, 1, 0, "minecraft:redstone_wire{simulate=true}")
# stored: redstone_wire[east=side,north=none,power=15,south=none,west=side]

scene.set_block(2, 1, 0, "minecraft:redstone_wire{simulate=true}")
# stored: power=14, connected west; the first wire's shape updated too
```

The tag is not a connectivity heuristic: it is the real engine reacting, so
it covers whatever a placement covers. A repeater placed in front of power
comes back `powered=true`. And a piston placed where it is powered **really
extends**:

```python
scene.set_block(1, 1, 0, "minecraft:piston[facing=east,extended=false]{simulate=true}")
# stored: piston[extended=true,facing=east], with a piston_head in the next cell
```

To store the piston retracted, place it unpowered or omit the
tag. The world runs to quiescence after placement, capped at 255 ticks. A
repeater delay or piston stroke finishes before write-back.

Details worth knowing: the tag must stand alone in the braces (combine it with
`signal=` and the call is refused rather than half-honoured). By default the
engine selects the active component around the edit, loads a four-block halo
as environmental context, and confines the write-back to that component's
effect window. A continuous stone floor does not join independent circuits,
and unrelated parts of a large map do not add simulation cost.

Use `{simulate=world}` when the edit must deliberately participate in the
entire loaded schematic. The batch equivalent is explicit too:

```python
scene.set_blocks_simulated_full_world(positions, "minecraft:redstone_wire")
```

Full-world mode requires every block in the schematic to be supported and its
setup cost scales with the complete bounding volume.

### Many simulated placements

Repeated `{simulate=true}` calls are convenient but each call has to convert
and wire the schematic as a new simulated world. When placing the same state at
many positions, use the sequential batch form instead:

```python
positions = []
for x in range(1, 10):
    positions.extend((x, 1, 0))

scene.set_blocks_simulated(positions, "minecraft:redstone_wire")
```

The positions are still hand-placed in order and the selected component
settles after each one, so later placements see the states produced by earlier
ones. The final wire connections, power, piston changes, and broken blocks are
written back at the end. Structure conversion, state interning, behaviour
registration, and physics tables are built once for the whole sequence.

Simulation is not constant-time in the size of the affected circuit. For a
selected local component/context volume of `C` cells and placements that
dispatch `U₁ … Uₙ` updates, the default batch has approximately
`O(C + ΣUᵢ)` work and is constant with respect to unrelated map volume.
Separate convenience calls repeat setup, approximately `O(nC + ΣUᵢ)`.
Full-world mode substitutes the complete bounding volume `V` for `C`. A long
dust line or piston cascade can therefore take longer than an isolated button:
the observable propagation is the work the simulator exists to preserve.

### Placement resolvers

The local API first asks a deterministic placement resolver whether the final
state can be proven without constructing a tick engine. This is one generic
pipeline behind `simulate`, not a separate wire API:

1. Passive blocks with no active neighbour resolve as their plain write.
2. A simple planar dust/redstone-block component resolves connection shapes and
   power with a direct graph relaxation.
3. If the component contains a lamp, observer, diode, piston, inventory,
   vertical dust, scheduled work, or any unrecognised interaction, resolution
   declines and the normal local event engine runs.

The third rule is important: a shortcut is an optimization only when it can
prove equivalence. It must never silently discard a neighbour side effect.
Additional block families can add resolvers to the same internal dispatch
without changing Python or the other bindings.

## Loading a real build

```python
schem = Schematic.load_from_file("my_machine.litematic")
sim = TickSimulation.from_schematic(schem, TickSettleMode.InWorld, 0, 0, 0, "")

sim.use_block(9, 2, 19)         # right-click its button
sim.run_until_quiescent(400)
```

The arguments after the schematic: a settle mode, a world origin (x, y, z), and
`extra_states`.

**Settle mode** answers "how did this build come to exist?" and is the most
consequential choice on this page:

| mode | models | use for |
|---|---|---|
| `InWorld` | the chunk was already loaded; saved state is trusted | a machine recorded where it stood: doors, latched memory |
| `Placement` | block-by-block placement with shape updates, like a structure paste | a build arriving in a world; observers pulse, derived state recomputes |
| `Quiet` | placement without the update storm | circuits assembled programmatically |

A machine saved at rest and loaded `InWorld` stays at rest; the same file under
`Placement` fires every observer in it because a real paste does the same.
If a loaded build acts busy before you touch it, check this argument first.

**Origin** is where the build sits in the world. Vanilla's redstone update
order is *locational* (it hashes absolute positions), so two copies of one
build at different origins can order their updates differently. Pass the
coordinates the build really lived at when exactness matters.

**`extra_states`** pre-registers block states you plan to `place_block` later,
as a semicolon-separated list of descriptors. The engine wires behaviour only
for states it has seen; placing an unregistered state is a no-op.

Before trusting a file you did not save yourself:

```python
TickSimulation.block_entity_audit_json(schem)
# {"present":1,"missing_total":0,"missing":[],"summary":""}
```

Some exporters silently drop block entities; a comparator without its stored
output reads 0, and there is no error to catch: only this audit.

**Entities load too.** Items, minecarts, and the measured frozen-body kinds
(fireballs, blazes, villagers, boats, armor stands) come in with exact
positions and bit-exact IEEE-754 velocities: NaN included, which community
machines rely on as glue. Anything the engine cannot model **refuses to load,
by name**, rather than running a quietly wrong world. The loading rules and
what each kind actually does are in the
[mechanics notes](tick-simulation-mechanics.md#entities).

### Measuring sustained clearance

For an upload, first recover the original minimum with
`schematic.simulation_origin()` in Rust or `json.loads(schematic.simulation_origin_json())`
in Python. See [Measuring exported structures](measurement-formats.md) for
the coordinate rules and for files that lack an origin. Validate the control,
initial panel and aperture independently. Arbitrary empty space does not count
as a door.

```rust
use nucleation::tick::{measure_aperture, Bounds, Pos, Simulation};

fn open(sim: &mut Simulation, lever: Pos, aperture: Bounds) -> Result<Option<u64>, String> {
    sim.use_block(lever);
    let measurement = measure_aperture(sim, aperture, 400, 5)?;
    Ok(measurement.stable_clear_tick)
}
```

Pass inclusive **local** block bounds. The observer accounts for moving
collision shapes extending from adjacent cells and ignores entities. A clear
aperture must be obstructed once before an opening counts. Tick 1 is the end
of the first step after the input. The helper advances all 400 ticks. A clear
interval must last through the end of the observation window and be at least
five ticks long. A brief gap can set `first_clear_tick` without qualifying.
Choose a budget long enough to catch a second obstruction and verify a complete
reset separately. For a scripted schedule use `ApertureWatch::new(&sim, bounds, 5)`,
call `observe(&sim)` exactly once after each step and inspect `reading()`.

```python
sim.run_checked(40)  # Warm up before timing the input.
sim.use_block(*lever)
reading = json.loads(sim.measure_aperture_json(*corner_a, *corner_b, 400, 5))
print(reading["stable_clear_tick"])  # None if the observation window ended without clearance.
```

Loading can succeed before an unsupported interaction becomes active.
Rust callers can match the re-exported `nucleation::tick::StopReason` and
inspect `sim.refusal()` for details on `StopReason::Unsupported`. Binding
callers should use `run_checked` and surface `last_error_detail()`. Legacy
`step` and `run` keep their signatures. Check `refusal_detail()` before using
their results. Restore a pre-refusal checkpoint or reload before retrying.

### Locating an open door in a Java world

The `locate_door` example scans occupied overworld cells, follows connected
blocks from levers and buttons and looks for a square hole bounded on all four
sides. Supply the frame area (width times height, excluding the control) and
the side of the opening. For example, the 7×7 door with a 15×24 frame uses

```sh
cargo run --release --example locate_door -- "$WORLD_ZIP" 360 7
```

Each output line describes a candidate with inclusive world coordinates in
`door.min`, `door.max`, `door.aperture` and `door.input`. A flat build surrounded
by air works best. The helper also accepts a single ZIP inside the archive.
For import use the bytes of the inner world ZIP. The 8,000,000-cell simulation
limit still applies to the crop.

For the external 99 4×4 v5 save (Java 1.20.4), the following runs a complete
cycle with the same initial idle period and input schedule as the headless
capture. The bounding-box minimum is the world origin and the control
coordinates passed to `use_block` are local.

```python
from pathlib import Path
from nucleation import Schematic, TickSettleMode, TickSimulation

world = Path("../door-corpus/Regular/99 4x4 v5 [1.19+]_")
schem = Schematic.from_world_zip_bounded(world.read_bytes(), 29, 12, -86, 39, 20, -85)
sim = TickSimulation.from_schematic(schem, TickSettleMode.InWorld, 29, 12, -86, "")
sim.run(40)
sim.use_block(1, 8, 0)  # world lever at (30, 20, -86)
sim.run(46)             # all 16 doorway cells contain stationary quartz
sim.run(154)
sim.use_block(1, 8, 0)
sim.run(100)
assert sim.has_block_collision(3, 2, 1, 6, 5, 1)  # piston still intrudes
sim.step()
assert not sim.has_block_collision(3, 2, 1, 6, 5, 1)
sim.run(99)
```

The first all-air frame is one tick early on this door.
`has_block_collision` checks the inclusive box between two local block
positions against the simulation's physics tables, including neighbouring
piston motion. It excludes entity collisions. Both corners must be inside
the simulation. The [capture instructions](https://github.com/Schem-at/Nucleation/blob/master/minecraft/gametest/README.md#saved-door-captures)
explain how to compare every frame. A successful crop only proves that the
world can be read. Inspect `TickSimulation.last_error_detail()` when a
mechanic or an entity prevents simulation.

## Driving the clock

```python
sim.step()                       # one game tick
sim.run(80)                      # eighty
sim.run_until_quiescent(300)     # until nothing is pending, or the budget runs out
sim.is_quiescent()               # nothing scheduled, nothing queued
sim.tick_count()
```

`run_until_quiescent` returns whether the world actually settled. A machine
that never settles: a clock, a piston tape: exhausts its budget, which is
information rather than an error. Quiescent stretches are fast-forwarded, so
waiting out a long timer costs almost nothing.

Interact mid-run:

```python
sim.use_block(x, y, z)                       # right-click with an empty hand
sim.place_block(x, y, z, "minecraft:air")    # write a state (air breaks a block)
```

Levers, buttons and note blocks respond to `use_block`. To pulse a signal,
place `minecraft:redstone_block`, run a couple of ticks, place `minecraft:air`
over it.

## Reading state

Point queries return strings; structured data crosses the bindings as JSON.

```python
sim.get_block(x, y, z)     # "minecraft:sticky_piston[extended=true,facing=east]"
```

| call | gives you |
|---|---|
| `world_snapshot_json()` | every non-air block: `{"pos": [x,y,z], "state": …}` |
| `changes_json()` | every block change so far: tick, position, from, to |
| `changes_json_from(start)` | block changes from zero-based index `start` onwards |
| `changes_count()` | how many, without materialising them |
| `events_summary_json()` | per tick: block changes, piston events, redstone events |
| `item_entities_json()` | item entities, minecarts, frozen bodies: riders included |
| `motion_semantics()` | which `Entity.load` rule this run is using |

Snapshots omit air: absence means air, so diff two snapshots over the union
of their keys.

For live playback, read each change once. Repeatedly decoding the entire
history makes each frame more expensive as the log grows. Keep a cursor in
units of changes, since a single tick can produce many entries.

```python
cursor = 0
for _ in range(40):
    sim.step()
    changes = json.loads(sim.changes_json_from(cursor))
    cursor += len(changes)
    # Apply these changes to the displayed world in order.
```

Reset the cursor when you clear the log or start a new timeline. Restoring
a checkpoint rewinds the simulation but keeps the ordinary change log.
If you only need the final state, call `sim.run(40)` and query it once.
For a local comparison, run `node tools/benchmark_tick_changes.mjs path/to/nucleation.wasm`
with a build that includes `bridge,mc-tick`. It checks that both read methods
return the same ordered changes on the 6×6 door.

For search loops that cannot afford JSON there are scalar queries
(`non_air_count()`, `non_air_center_x()`, `non_air_min_x()`,
`non_air_max_x()`), and `eval_flight_batch` evaluates many flying-machine
candidates in one call.

### The sub-tick view

The engine can record every neighbour and shape update it delivers: the
dispatch-by-dispatch order *inside* a tick, which no snapshot can show:

```python
sim.record_updates(True)         # switch on before the stimulus, not after
sim.use_block(0, 1, 0)
sim.run(40)
heat = json.loads(sim.updates_heat_json(0, 40))   # per tick, per cell: counts
wave = json.loads(sim.updates_wave_json(2))       # one tick, in dispatch order
```

Each record carries the tick, an intra-tick sequence number, the position, the
update kind, the tick *phase* it was delivered in, and the block state at
dispatch time. The phase legend rides in the payload (`heat["phases"]`).
Prefer these views over raw `updates_json()`: one door cycle can be a hundred
thousand raw updates.

To see what "inside a tick" means, take a 13x13 carpet of redstone dust with a
button in the middle and press it. The button's press and the entire power
cascade: 11,784 update dispatches: happen inside game tick 0. This animation
is that *one tick*, played back in dispatch order:

<img src="https://raw.githubusercontent.com/Schem-at/Nucleation/master/docs/media/tick-sim/subtick-wave.gif?v=2" width="470" alt="One game tick played in dispatch order: the update cursor sweeping a 13x13 dust field after a button press, in position-hash order rather than a tidy radial bloom">

The bright cursor is the engine delivering updates. Notice it does not bloom
outward from the button: dust hands out its updates in a position-hashed
order, the same locational ordering vanilla uses (and the reason the world
origin argument exists). The same run's totals, per cell:

<img src="https://raw.githubusercontent.com/Schem-at/Nucleation/master/docs/media/tick-sim/subtick-heat.png?v=2" width="470" alt="Total dispatches per cell for the press: the field is hottest near the button and cools toward the corners">

## Small scenes

Three scenes, each a handful of lines, each exercising a different part of the
engine, then two from the oracle world.

### Water

Water is fully simulated: sources, flowing levels, falling columns, the
5-tick fluid cadence, the slope search toward holes. A source in a walled
basin fills it ring by ring:

```python
bowl = Schematic.create("bowl")
for x in range(11):
    for z in range(11):
        bowl.set_block(x, 0, z, "minecraft:smooth_stone")
        if x in (0, 10) or z in (0, 10):
            bowl.set_block(x, 1, z, "minecraft:smooth_stone")
bowl.set_block(5, 1, 5, "minecraft:water")

sim = TickSimulation.from_schematic(bowl, TickSettleMode.Placement, 0, 0, 0, "")
sim.run(60)
sum(1 for c in json.loads(sim.world_snapshot_json())
    if "water" in c["state"])                      # 77
```

<img src="https://raw.githubusercontent.com/Schem-at/Nucleation/master/docs/media/tick-sim/water.gif" width="560" alt="A water source placed in the middle of a walled stone basin spreading outward ring by ring until the basin is covered">

Settle mode matters here too, instructively: the same file under `InWorld`
keeps its single still source: a saved world at rest has no fluid ticks
pending, and the engine trusts that. Under `Placement` the source is freshly
placed, schedules its first tick, and floods the basin.

### Entity hitboxes

Entity dimensions are measured out of the game's own registry and are load
bearing: drop a minecart onto three different bodies and it lands at three
different heights.

```python
scene = Schematic.create("drop_test")
for x in range(7):
    for z in range(7):
        scene.set_block(x, 0, z, "minecraft:smooth_stone")
for z, body in [(1, "villager"), (3, "oak_boat"), (5, "armor_stand")]:
    scene.add_entity_from_snbt(f'{{id: "minecraft:{body}", Pos: [3.5d, 1.0d, {z}.5d]}}')
    scene.add_entity_from_snbt(f'{{id: "minecraft:minecart", Pos: [3.5d, 4.5d, {z}.5d]}}')

sim = TickSimulation.from_schematic(scene, TickSettleMode.InWorld, 0, 0, 0, "")
sim.run(40)
for cart in json.loads(sim.item_entities_json())["minecarts"]:
    print(cart["pos"][2], cart["pos"][1])
# 1.5  2.950000047683716: on the villager's head: 1.0 + 1.95f, in f32
# 3.5  1.5625: resting in the oak boat
# 5.5  1: straight through the armor stand to the floor
```

<img src="https://raw.githubusercontent.com/Schem-at/Nucleation/master/docs/media/tick-sim/hitbox.gif" width="560" alt="Three minecarts dropped at once: one lands on a villager's head, one rests in an oak boat, one falls straight through an armor stand to the floor">

The armor stand is a `LivingEntity` and still stops nothing: vanilla's
vehicle-collision predicate is what the engine implements, measured body by
body, not the "living things are solid" folklore. The eighth decimal on the
villager lane is real too: vanilla sizes a villager as `1.95F`, a float, and
the engine lands exactly there.

### Items

Item entities fly, fall, drag, land and merge. A dropper full of redstone,
a button, and sixty ticks:

```python
scene = Schematic.create("dropper_demo")
for x in range(7):
    for z in range(5):
        scene.set_block(x, 0, z, "minecraft:smooth_stone")
scene.set_block(1, 1, 2, "minecraft:dropper[facing=east,triggered=false]")
scene.set_block_entity(1, 1, 2, "minecraft:dropper",
    '{Items: [{Slot: 0b, id: "minecraft:redstone", count: 8}]}')
scene.set_block(0, 1, 2, "minecraft:oak_button[face=wall,facing=west,powered=false]")

sim = TickSimulation.from_schematic(scene, TickSettleMode.InWorld, 0, 0, 0, "")
sim.use_block(0, 1, 2)
sim.run(60)
json.loads(sim.item_entities_json())["items"]
# [{"item": "minecraft:redstone", "pos": [4.98, 1.0, 2.5], ...}]
```

<img src="https://raw.githubusercontent.com/Schem-at/Nucleation/master/docs/media/tick-sim/items.gif" width="560" alt="A dropper ejecting items on each button press; they arc out, fall, and slide to rest on the stone floor">

Unseeded, the ejection uses the distribution's mean, so this scene lands the
item in the same spot every run; seed the RNG and it draws vanilla's actual
spread instead.

### Projectiles

A Breeze deflects arrows and wind charges. This arrow bounces off one, flies back
past where it was fired, and drops short of the target block, so the lamp stays
off. Minecraft 26.2 does the same.

<img src="https://raw.githubusercontent.com/Schem-at/Nucleation/master/docs/media/breeze-deflect-arrow.gif" width="640" alt="An arrow flies at a Breeze in a glass pen, bounces back the way it came, and sticks in the wall below a target block">

The Breeze must carry `NoAI:1b` and be at rest. A Breeze that would have to think
refuses to load.

### TNT

Lit TNT becomes an entity with an 80-tick fuse. The blast destroys the glass beside
it and leaves the obsidian, stone and lamp alone.

<img src="https://raw.githubusercontent.com/Schem-at/Nucleation/master/docs/media/tnt-obsidian-shield.gif" width="640" alt="TNT beside a glass block disappears when lit; at tick 83 the blast removes the glass and leaves the obsidian, stone and lamp in place">

This is a cutaway. In the oracle world the bay is sealed, so its roof and front wall
were replaced here with invisible, blast-proof barrier blocks. The renderer doesn't
draw lit TNT yet, so the block vanishes at tick 4 while its fuse burns.

Both are plots in the oracle world, and also ship as
[standalone schematics](https://github.com/Schem-at/Nucleation/tree/master/worlds/mc-tick-oracle/showcase).
[Film a test run](../cli-scenes-and-video.md#film-a-test-run) shows how to render them.

## Checkpoints

```python
saved = sim.checkpoint()
# ... try something ...
sim.restore(saved)
```

Cheap enough to sit inside a search loop. Measuring a door's reset time means
trying "toggle, wait N, toggle" for growing N: a checkpoint per trial makes
that nearly free. The same trick amortises setup in batch evaluation: wire an
empty world once, checkpoint, then restore-and-place per candidate.

## Determinism

Runs are deterministic. Behaviours that jitter in vanilla: dispenser
trajectories, drop velocities: use each distribution's mean unless seeded:

```python
sim.set_rng_seed(12345)
```

Seeded, they draw from a bit-exact `java.util.Random` in vanilla's own draw
order, so a seeded run reproduces vanilla exactly, bit for bit.

## Rendering a run

Rendering is its own feature: [meshing and rendering](meshing-and-rendering.md).
It operates on schematics rather than simulations. The bridge between the two
is the snapshot: ask the simulation for its world at any moment, pour that
into a fresh schematic, and hand it to the renderer. The simulator never
draws; the renderer never ticks.

```python
from nucleation import RenderConfig, Renderer, ResourcePack

def snapshot_schematic(sim, name):
    frame = Schematic.create(name)
    for cell in json.loads(sim.world_snapshot_json()):
        x, y, z = cell["pos"]
        frame.set_block(x, y, z, cell["state"])
    return frame

pack = ResourcePack.from_bytes(open("client.jar", "rb").read())
cfg = RenderConfig.create(960, 540)
cfg.set_isometric()

sim = TickSimulation.from_schematic(scene, TickSettleMode.Placement, 0, 0, 0, "")
sim.use_block(0, 1, 0)
for i in range(12):
    sim.run(2)
    Renderer.render_to_file_with_pack(
        snapshot_schematic(sim, f"t{sim.tick_count()}"), pack, cfg,
        f"frame_{i:03}.png")
```

Twelve PNGs, one every two ticks; `ffmpeg -i frame_%03d.png out.mp4` turns
them into a clip. Any resource pack works: the vanilla client jar included.
This is the loop above, exactly as written:

<img src="https://raw.githubusercontent.com/Schem-at/Nucleation/master/docs/media/tick-sim/render-a-run.gif" width="560" alt="The twelve snapshot frames as a flipbook: the piston scene stepping through its press-extend-retract cycle, two ticks per frame">

For polished animations: smooth piston interpolation, entities drawn as their
real models, side-by-side comparison against a captured vanilla trace: there
is a Rust pipeline in `examples/render_simulation_video.rs`. It consumes a
block-change trace and an entity-position log, both of which
`examples/scenario_inspect.rs` dumps from an engine run (`--dump-trace`,
`--dump-entities`).

To film a test instead, `nucleation test --render out/` replays its own actions and
writes a GIF or video. See [Film a test run](../cli-scenes-and-video.md#film-a-test-run).

## Self-testing builds

A `.litematic` can carry its own scenario: press this, expect that: in an
embedded descriptor, and `cargo test --test litematic_cases` picks it up with
no code naming the build. A scenario can pin a build at rest, assert the fill
of a cell box after a press, or require the world to return bit-identical
after a full cycle. The vocabulary and workflow are in
[`tests/scenarios/README.md`](https://github.com/Schem-at/Nucleation/blob/master/crates/nucleation/tests/scenarios/README.md); the engine's
own conformance suite runs the same way, diffed tick-for-tick against
captures of real Minecraft.

## Performance

Order of magnitude, small flying machine over 80 ticks: ~4,700 evals/sec per
browser wasm worker, ~6,500 via `eval_flight_batch` on node, ~700 per Python
process (~2,800 with `Pool(8)`). Quiescent machines fast-forward to roughly
30,000 evals/sec. Construction cost is amortised by the checkpoint-restore
pattern above.

## Limits

Stated plainly, because the alternative is discovering them as a wrong answer:

- **Mobs and players**: no AI, no pathing, no player physics. Mobs exist as
  measured frozen hitboxes, matching how record machines use them. A mob carrying velocity refuses to load.
- **Item stack sizes** come from a built-in list of items that stack to 16 or 1.
  Everything else counts as 64, including items with a custom stack size.
- **Boats and armor stands** can float, fall and be pushed. Nobody can steer a boat.
- **Explosions** don't drop items from the blocks they destroy. Without a seed,
  each blast ray uses its average strength.
- **A rider's velocity** reads as zero where vanilla reports a constant
  −0.0784.
- **Unimplemented things refuse to load** and name themselves: blocks, entity
  kinds, and modelled kinds carrying state nobody has implemented yet.

## Gotchas

- **A schematic is not always a valid world state.** Run
  `block_entity_audit_json` before suspecting the engine.
- **JSON flattens NaN.** Machines that depend on non-finite velocities survive
  SNBT round trips (`gametest_snbt` / `from_snbt`) but not a JSON hop. Details
  in [the mechanics notes](tick-simulation-mechanics.md#nan-velocities-and-the-version-gate).
- **A comparator emits what it stored**, not what its block state claims.
- **Riders nest.** `item_entities_json()` counts them; the top level of a
  saved entity list under-reports.
- **Settle mode and origin matter.** See [Loading](#loading-a-real-build).

## Where to look next

- [Mechanics notes](tick-simulation-mechanics.md): the measured behaviour
  underneath this API: entity loading rules, piston displacement laws, the
  components that read entities.
- [`crates/mc-tick/README.md`](https://github.com/Schem-at/Nucleation/blob/master/crates/mc-tick/README.md): the engine
  crate itself: coverage, verification, Rust usage.
- [`crates/mc-tick/docs/history/`](https://github.com/Schem-at/Nucleation/tree/master/crates/mc-tick/docs/history): the
  engineering record, including the record-door investigation.
