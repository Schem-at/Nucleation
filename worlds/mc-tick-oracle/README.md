<div align="center">

# mc-tick Vanilla Oracle World

**A 472-plot Minecraft world that is its own redstone & physics parity test suite.**

[Quickstart](#quickstart) · [Parity Scoreboard](#vanilla-262-parity-scoreboard) · [15 Categories](#dataset-categories) · [Showcase Schematics](#standalone-showcase-schematics) · [Opt-In 3D Rendering](#opt-in-3d-test-rendering) · [Insign Book Format](#insign-book-format) · [Seeded RNG](#bit-for-bit-seeded-rng-parity) · [Adding Plots](#adding-a-plot)

<picture>
  <source media="(prefers-reduced-motion: reduce)" srcset="../../docs/media/oracle/hero-cactus-minecart-test.png">
  <img src="../../docs/media/oracle/hero-cactus-minecart-test.gif" width="100%" alt="A minecart rolling down powered rails, breaking on a cactus, and dropping into a hopper driving a comparator, repeater, and redstone lamp, synchronized with its Insign test book">
</picture>

<sub>Rendered directly by Nucleation's 3D GPU tick renderer alongside its Insign book (`mc_cart_cactus_break`). Every block, entity, and signal is verified tick-by-tick against real Minecraft 26.2.</sub>

</div>

Every plot in this save is one self-contained build, a sign naming what it tests, and a chest holding one or more written books in [Insign](../../crates/nucleation/src/insign.rs). The book is the entire test — inputs, actions, expected states, and observation channels. **The exact same world drives both real Minecraft 26.2 and `mc-tick`**, so there is never a second copy of a test to drift out of sync, and Minecraft's own data fixers carry the world forward across game updates.

## Quickstart

```sh
# 1. Run all 472 oracle plots directly through the Nucleation CLI
nucleation test worlds/mc-tick-oracle

# 2. Run and render opt-in 3D GIFs/videos with custom camera angles
nucleation test worlds/mc-tick-oracle/showcase --render out/ --yaw 34 --pitch 28 --zoom 1.1

# 3. Export any (or all) plots to standalone self-testing .schem or .litematic files
nucleation port --format schem --out out/schems worlds/mc-tick-oracle

# 4. Run mc-tick against the recorded Minecraft 26.2 tick-by-tick oracle
cargo run --release -p mc-test --features jit --bin oracle-world -- run

# 5. Drive real Minecraft 26.2 headlessly and diff every plot on every tick
python3 tools/oracle-world/run_oracle.py

# 6. Export a playable save with /function oracle:all datapack
oracle-world export --plan plan.json --datapack worlds/mc-tick-oracle
```

<p align="center">
<img src="../../docs/media/oracle/cli-schematic-tests.gif" width="92%" alt="nucleation test running a folder of self-testing schematics showing passing and failing diagnostics">
<br><sub><code>nucleation test</code> discovers and runs standalone <code>.schem</code>/<code>.litematic</code> tests, <code>.snbt</code> + <code>.test.json</code> pairs, and Anvil oracle worlds in one pass.</sub>
</p>

## Vanilla 26.2 Parity Scoreboard

Measured tick-by-tick against real **Minecraft 26.2** (data version `4903`) over all **472 plots** (472/472 Insign books hold in Vanilla 26.2 with zero contradictions). See [PARITY.md](PARITY.md) for the complete plot matrix, [parity.html](parity.html) for the interactive per-tick explorer, and [ORACLE_REPORT.md](ORACLE_REPORT.md) for engineering notes.

| Engine | Exact Match (Every Tick) | Known Divergences | New Divergences | Not Run |
|---|---:|---:|---:|---:|
| **`interpreted`** | **471 / 472 (99.8%)** | 1 | **0** | 0 |
| **`compiled`** | **153 / 153 (100%)** | 0 | **0** | 319 |
| **`jit`** | **70 / 71 (98.6%)** | 1 | **0** | 401 |

`mc-tick` runs every plot, and its interpreter matches Minecraft on all but one: in `mob_chicken_egg_hopper` a hopper takes a new-laid egg one tick early. That one and a JIT-only difference are all that [`known-divergences.json`](known-divergences.json) still lists. Both are **real gaps** in the engine, and [ORACLE_REPORT.md](ORACLE_REPORT.md#open-divergences) says what vanilla does that `mc-tick` does not.

**The flagship cruiser flies in the real game.** `flagship_cruiser_round_trip` is the full 72-block ship of [`research/slimestone-cruiser`](../../research/slimestone-cruiser/README.md): interleaved slime and honey, obsidian docks and automatic return. In Minecraft 26.2 it goes 48 blocks out, docks, turns round and comes home whole with its minecart, and `mc-tick`'s interpreter matches it on all 1100 ticks. [The report](ORACLE_REPORT.md#the-flagship-cruiser-in-the-real-game) has the details.

**The flagship elevator runs in the real game too.** `flagship_elevator_multi_floor` calls the three-floor slime and honey elevator from the same folder to floors 1, 2, 0, 2, 1 and 0: every trip there is. In Minecraft 26.2 its 15-block car stops whole at each floor with its minecart aboard, and the interpreter matches all 1810 ticks. [Details](ORACLE_REPORT.md#the-flagship-elevator-in-the-real-game).

## What Lives in This Directory

| Path | Purpose |
|---|---|
| `level.dat`, `region/`, `entities/` | Deterministic Minecraft 1.21.11+ Anvil save generated from `crates/mc-test/src/oracle_world/` |
| `vanilla.json.gz` | Compressed tick-by-tick recording of what real Minecraft 26.2 did on every plot |
| `known-divergences.json` | Machine-checked ledger of exact cell/tick differences with mandatory root-cause explanations |
| `PARITY.md`, `parity.html` | Auto-generated Markdown table and interactive HTML per-tick parity dashboard |
| `ORACLE_REPORT.md` | Parity progression, engine architecture coverage, and root-cause analysis |
| `showcase/` | 6 curated, standalone self-testing `.schem` files exported from the oracle world |

The save is a pure function of the Rust catalog in [`crates/mc-test/src/oracle_world/`](../../crates/mc-test/src/oracle_world/): regenerating twice produces byte-for-byte identical region files, and `cargo test -p mc-test --features jit` fails if the committed save, `vanilla.json.gz`, or `known-divergences.json` ever drift.

## Dataset Categories

Plots sit on chunk-aligned `16×16` cells (up to `32` blocks tall, `y = 64..96`), laid out along `+X` with one colour-coded row along `+Z` per category. A plot more than 10 blocks deep gets a row of its own past the last category, so that adding one moves no other:

| Row | Category | Floor Colour | Plots | `interpreted` | `compiled` | `jit` | Representative Coverage |
|--:|---|---|--:|--:|--:|--:|---|
| 1 | **Dust & power** | Red | 20 | 20/20 | 12 | 8 | Decay, glass/glowstone/slab diodes, locational & 4-way order, dot/cross, dots out of a schematic, copper grates, target redirection |
| 2 | **Repeaters & comparators** | Orange | 41 | 41/41 | 39 | 8 | Locking mid-pulse, subtraction clocks/faders, cake/cauldron/composter/pot/anchor/lectern/frame/bulb reads, 1-2-3-4 race, comparator update detectors, hex comparator tables |
| 3 | **Torches** | Yellow | 12 | 12/12 | 12 | 11 | Burnout & recovery, short-circuit, strong-up, wall vs floor power, AND/XOR gates, vertical towers, RS-NOR latch |
| 4 | **Observers** | Lime | 19 | 19/19 | 15 | 5 | Chains, clocks, dust/water/fence/composter/noteblock/crafter/rail-shape detection, vertical wall instant-wire, bubble-column & powered-rail instant wires |
| 5 | **Pistons** | Light Blue | 59 | 59/59 | 4 | 4/5 | BUDs, diagonal QC, zero-tick & block spitting, 1/2/3-tick pulses, double extender, slime/honey flyers, glazed terracotta, instant repeaters, flying-machine docks, shuttles, multi-lane slime/honey flyers, elevators, obstacles, **the 72-block flagship cruiser and the three-floor flagship elevator**, zero-tick and long instant lines |
| 6 | **Containers & items** | Blue | 49 | 49/49 | 7 | — | Hopper ties/chains/locks/push-vs-pull, furnace feed, crafter recipes & disabled slots, chiseled bookshelf, jukebox, **seeded RNG**, shulker box placement & breaking, seeded cascades, shulker feed, loader & drain edge cases, **tiled sorters, two-speed unloading** |
| 7 | **Inputs, outputs & physics** | Purple | 33 | 33/33 | 15 | 6 | Copper bulbs, buttons, plates, tripwire, note blocks, scaffolding collapse & distance wire, concrete powder, lava/water basics, leaf distance wire, bell, moved target, bulbs moved on and off power |
| 8 | **Composite machines** | Pink | 20 | 20/20 | 16 | 10 | 2-bit adder, 3-bit bulb counter, 4-bit shift register & priority encoder, dropper elevator, Etho clock, monostable, cart station, hex decoder, peak hold, countdown ring, moving-bulb shift registers |
| 9 | **Rails & minecarts** | Brown | 45 | 45/45 | — | — | Curves, slopes, junctions, 3-car chains, cactus break, dispenser launches, off-rail ice/water/soul-sand, container drag, waterlogged rails, slime bounce, carts carried by and starting flyers, rails on lifts |
| 10 | **Sculk** | Cyan | 37 | 37/37 | — | — | Wool-isolated frequency filtering (piston/door/trapdoor/button/noteblock/lever), distance travel delay & power, cooldown deaf window, waterlogged sensor, dynamic wool occlusion, frequencies 2, 3, 9–13, amethyst relay, vibration priority |
| 11 | **Projectiles & Breeze** | Magenta | 34 | 34/34 | 15 | 1 | Arrow arcs, water/cobweb drag, target rings, buttons/plates/tripwire, honey/slime/door/slab collisions, `NoAI` Breeze deflection, wind charge bursts & candles, seeded wind charges, arrow- and wind-charge-started flyers |
| 12 | **Items, Mobs & Bodies** | Green | 29 | 28/29 | — | 3 | Blue-ice highways, bubble columns, honey alignment, carpet/slab/soul-sand hopper pickup, item merging, weighted plates, boats, armor stands, confined chicken, honey vs slime vs stone transport, riders of honey elevators |
| 13 | **Fluids & Falling Blocks** | Black | 30 | 30/30 | 4 | 1 | Infinite water, shortest path, downhill reset, waterlogged stairs/slabs/trapdoors, lava+water cobble/obsidian/stone, falling sand/anvil/cobweb/slime bounce, dispenser & piston waterlogging, chests, rails, scaffolding |
| 14 | **Doors & Contraptions** | White | 28 | 28/28 | 13 | 12 | 2×2 Jeb door, horizontal triple extender, vertical double extender, ABBA switch, ImpulseSV item sorter, shulker & cart unloaders, 4-to-1 MUX, two-way flyer, slime/honey curtain, flush sidestep, feed-tape ring, bulb ring drum |
| 15 | **TNT & Explosions** | Light Gray | 16 | 16/16 | 1 | 1 | 80-tick TNT fuse & obsidian shielding, water blast absorption, drop pit, explosion sculk freq 15, TNT minecart activator rail, water-current TNT push, seeded blast rays, TNT hop & chain ignition, TNT delivered by a flyer, launched by slime, dispensed under water |
| | **Total** | | **472** | **471/472** | **153/153** | **70/71** | |

## Standalone Showcase Schematics

[`showcase/`](showcase/) ships six self-contained `.schem` files (each carrying its embedded `NucleationTest` tag) exported directly from this world with `nucleation port --format schem`:

| File | Category | What It Proves |
|---|---|---|
| [`rails/mc_cart_cactus_break.schem`](showcase/rails/mc_cart_cactus_break.schem) | Rails & minecarts | Powered rail launches minecart into cactus; cart breaks and drops into hopper |
| [`projectiles/breeze_deflect_arrow_aim.schem`](showcase/projectiles/breeze_deflect_arrow_aim.schem) | Projectiles & Breeze | Free-standing `NoAI` Breeze deflects an incoming arrow cleanly into a target block |
| [`explosions/tnt_fuse_and_obsidian_shield.schem`](showcase/explosions/tnt_fuse_and_obsidian_shield.schem) | TNT & Explosions | Exact 80-tick TNT fuse blasts glass marker while obsidian shield protects behind |
| [`observers/wall_pillar_instant_wire.schem`](showcase/observers/wall_pillar_instant_wire.schem) | Observers | Vertical cobblestone wall instant-wire propagates a top toggle to a bottom observer in 1 tick |
| [`composites/comp_3bit_copper_bulb_counter.schem`](showcase/composites/comp_3bit_copper_bulb_counter.schem) | Composite machines | 3-stage copper bulb binary up-counter with typed `@io.count` (`unsigned:3`) port |
| [`containers/rng_seeded_dispenser_item_vel.schem`](showcase/containers/rng_seeded_dispenser_item_vel.schem) | Containers & items | Bit-for-bit seeded `LegacyRandomSource` (`#seed=42`) slot pick + 3D item trajectory |

Export all 472 plots into a standalone folder of `.schem` or `.litematic` files anytime:

```sh
nucleation port --format schem --out ./all-oracle-schems worlds/mc-tick-oracle
nucleation port --format litematic --filter sculk --out ./sculk-tests worlds/mc-tick-oracle
```

## Opt-In 3D Test Rendering

`nucleation test` supports clean, headless, system-agnostic opt-in 3D rendering for `.schem`, `.litematic`, `.snbt`+`.test.json`, and Anvil oracle worlds — using your resource pack (`--pack` or `NUCLEATION_PACK`) or Nucleation's built-in procedural block textures when no pack is provided:

```sh
# Render every executed test as an animated GIF with custom framing
nucleation test worlds/mc-tick-oracle/showcase \
  --render renders/ --render-format gif \
  --width 960 --height 540 --yaw 34 --pitch 28 --zoom 1.15 --fps 15

# Render only failing tests as MP4 with keyframed camera motion
nucleation test worlds/mc-tick-oracle \
  --render-failures failures/ --render-format mp4 \
  --camera 0:30,25,1.0 --camera 40:60,32,1.25 --overlay

# Emit structured JSON including the rendered path ("render": "renders/...")
nucleation test worlds/mc-tick-oracle/showcase --render renders/ --json
```

| Flag | Meaning |
|---|---|
| `--render <DIR>` / `--render-failures <DIR>` | Opt-in output directory for all tests or only failing tests |
| `--render-format gif\|mp4\|webm\|mov\|png` | Output container/image format (default `gif`) |
| `--pack <PACK.zip>` | Optional Minecraft resource pack (falls back to `NUCLEATION_PACK` or procedural textures) |
| `--width W` `--height H` `--yaw D` `--pitch D` `--zoom Z` | Resolution and camera angle/distance |
| `--tight` / `--sphere-fit` | Tight bounding-box framing or constant-scale turntable framing |
| `--camera T:YAW,PITCH,ZOOM[,PAN_X,PAN_Y,PAN_Z]` | Repeatable camera keyframes interpolated over simulation ticks |
| `--fps N` `--speed F` `--tick-ms MS` | Playback timing (`--hold-start-ms`, `--hold-end-ms`, `--poster-tick`, `--overlay`, `--transparent`) |

## Bit-for-Bit Seeded RNG Parity

`mc-tick` implements Minecraft Java's exact 48-bit LCG (`LegacyRandomSource` / `java.util.Random` + `MarsagliaPolarGaussian` + `triangle`) in [`crates/mc-tick/src/rng.rs`](../../crates/mc-tick/src/rng.rs).

- **Unseeded plots** use distribution means (deterministic, no jitter).
- **Seeded plots (`#seed=<N>`)** drive both `mc-tick` (`Simulation::set_rng_seed(seed)`) and `VanillaOracle.java` (`level.getRandom().setSeed(seed)` in isolation while all other plots sit at rest).
- **Exact, draw for draw:** slot picks through nine-slot, cascaded and interleaved droppers (`rng_dropper_*`), item throws in all six directions (`rng_dispenser_compass`, `rng_dropper_up_fountain`, `rng_seeded_dispenser_item_vel`), dispenser wind charges (`rng_dispenser_wind_charges`), composter odds (`rng_composter_odds`), and the 1352 rays of a TNT cart or TNT block blast through glass, planks, cobblestone, dirt and stone (`rng_tnt_cart_rays_*`, `rng_tnt_block_rays`).
- **Also exact:** the draws vanilla spends on door and piston sounds, on the place of a dropped block, and on shuffling the blocks an explosion hit (`rng_door_sound_draw`, `rng_piston_sound_draw`, `rng_piston_break_draws`, `rng_wind_burst_draws`), and the draw of a hopper that finds a container minecart above it (`rng_hopper_under_cart`).
- **Nothing at rest may draw.** An enabled hopper under a container minecart draws on every tick, and one such plot would shift every seeded plot. `VanillaOracle.java` stops if the resting world draws at all; keep such a hopper locked until its plot starts.
- **What a seed cannot fix:** every entity also has a random of its own, seeded from the clock. How a broken block's drop is thrown, the final spread of a dispensed projectile, and the way an item is squeezed out of a block differ from run to run in vanilla itself, so no plot watches them.
- **Entity ids** decide on which ticks a resting item looks about it (`(tickCount + id) % 4`). The driver lines them up with an isolated plot, so a seeded plot is also the right home for a test that follows a resting item.

## Insign Book Format

Each plot chest holds one or more written books (multi-book spillover uses consecutive chest slots automatically) containing Insign directives. Coordinates in `@` regions are relative to the chest; all other coordinates count from the plot box's low corner `[0,0,0]`:

```text
; mc-tick oracle plot
@plot=rc([-2,-1,-12],[10,2,-8])
#oracle.format=1
#id="mc_cart_cactus_break"
#name="Minecart broken by cactus"
#category="rails"
#tags=["minecart","cactus","hopper"]
#horizon=50
#watch=["blocks","signals","inventories","carts","items"]
#act.1={"tick":2,"use":[0,1,2]}
#check.1={"tick":46,"expect":"items","region":[[8,1,2],[8,1,2]],"items":{"minecraft:minecart":1}}
```

### Book Keys

| Key | Meaning | Default |
|---|---|---|
| `@plot` | Captured bounding box (`rc(low, high)` relative to chest); required | required |
| `@watch` | Sub-box compared against vanilla when smaller than `@plot` | `@plot` |
| `@io.<name>` | Typed port region (repeat to union cells; `#io.<name>:type`, `:data_type`) | none |
| `#oracle.format` | Schema version (`1`); unknown keys are hard errors | required |
| `#id` | Unique `[a-z0-9_]+` plot identifier | required |
| `#name`, `#category`, `#tags`, `#doc` | Human metadata and grouping | |
| `#origin` | World coordinates where the plot was authored (pins locational wire order) | |
| `#watch` | Channels compared: `blocks`, `signals`, `inventories`, `carts`, `items`, `projectiles`, `bodies` | first 4 |
| `#settle` | `in-world`, `placement`, or `quiet` | `in-world` |
| `#setup`, `#horizon` | Pre-tick-0 setup ticks and final recorded tick | `0`, last act/check |
| `#seed`, `#random_ticks` | Exact `LegacyRandomSource` seed and random tick speed | none, `0` |
| `#inert` | Scenery block IDs explicitly asserted inert | `[]` |
| `#act.N`, `#check.N`, `#event.N` | Timed player/entity actions and assertions | |

### Action Verbs

| Verb | Effect |
|---|---|
| `"use":[x,y,z]` | Empty-hand right-click (lever, button, door, trapdoor, fence gate, repeater, comparator, note block) |
| `"place":[x,y,z],"state":"..."` | Set a block state (omitted properties take Vanilla defaults) |
| `"break":[x,y,z]` | Replace block with `minecraft:air` |
| `"pulse":[x,y,z],"ticks":n` | Place `redstone_block` for `n` ticks, then remove |
| `"insert":{"at":[x,y,z],"slot":0,"id":"stone","count":1}` | Write stack directly into a container slot |
| `"drop":{"at":[x,y,z],"id":"stone","count":1}` | Spawn an item entity at rest (fractional coordinates allowed) |
| `"stand":[x,y,z]` | Spawn an armor stand in that cell |
| `"arrow":{"at":[x,y,z],"motion":[vx,vy,vz],"owner":[...]}` | Spawn a live arrow projectile |
| `"wind_charge":{"at":[x,y,z],"motion":[vx,vy,vz],"kind":"..."}` | Spawn a live `wind_charge` or `breeze_wind_charge` |
| `"set":{"a":3}` | Drive typed `@io.*` input ports to integer/boolean values |

## Adding a Plot

Catalog modules live in [`crates/mc-test/src/oracle_world/`](../../crates/mc-test/src/oracle_world/):

- `catalog.rs` & `edge_cases.rs` — core redstone, diodes, torches, observers, pistons, containers, sculk, composites
- `minecarts.rs`, `projectiles.rs`, `entities.rs`, `fluids.rs`, `machines.rs` — physics & contraptions
- `redstone_deep.rs`, `physics_deep.rs`, `explosions_sculk.rs`, `circuits_deep.rs` — deep edge cases, TNT, sculk, walls, circuits, seeded RNG
- `advanced_mechanics.rs` — more seeded RNG, update detectors, instant wires, shulker boxes, honey & slime transport, sculk frequencies, hex comparator logic, waterlogging
- `slimestone.rs` — shuttles, flyers, elevators, instant lines, door parts, shulker loaders, sorters, moving-bulb registers, carts and TNT on machines
- `cruiser.rs` — the flagship cruiser of `research/slimestone-cruiser`, from a copy of its layout (`flagship_cruiser.slime`)
- `elevator.rs` — the flagship elevator, likewise (`flagship_elevator.slime`)

Write assertions from what **real Minecraft** does (`run_oracle.py` checks every book against Vanilla before accepting anything):

```rust
Draft::new("my_plot", "diodes", "Short human title", [6, 2, 3])
    .doc("One sentence explaining what Vanilla does and why it is worth pinning.")
    .tags(&["repeater", "timing"])
    .row([0, 1, 1], "lever dust rep:east:2 lamp")
    .click([0, 1, 1], &[2, 10])
    .is(7, [3, 1, 1], "redstone_lamp[lit=true]")
    .horizon(20)
```

Then regenerate, verify against real Minecraft 26.2, and update the ledger & dashboard:

```sh
cargo run --release -p mc-test --features jit --bin oracle-world -- generate
python3 tools/oracle-world/run_oracle.py --accept
cargo test -p mc-test --features jit
```

## Upgrading Across Minecraft Versions

```sh
python3 tools/oracle-world/run_oracle.py --mc-version latest --upgrade
```

This upgrades a copy of the save through the new game's own data fixers, verifies that every chest book round-trips verbatim, reports any plots whose Vanilla behaviour changed between releases, and reruns every engine.
