# mc-tick Against Vanilla Minecraft 26.2

Tick-by-tick parity audit of `mc-tick` against real **Minecraft 26.2** (data version `4903`) over all **472 plots** of the oracle world ([README.md](README.md)). See [PARITY.md](PARITY.md) for the complete per-plot table and [parity.html](parity.html) for the interactive tick-level diff viewer.

## Parity Progression

| Metric | Baseline (`af65dbcf`) | Sprint Integration | Corpus v2 (284) | Corpus v3 (330) | Corpus v4 (418) | Corpus v5 (469) | Corpus v6 (471) | Current Dataset (472) |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| Books holding in real Vanilla 26.2 | 140 / 140 | 140 / 140 | 284 / 284 | 330 / 330 | 418 / 418 | 469 / 469 (100%) | 471 / 471 (100%) | **472 / 472 (100%)** |
| Plots runnable by `mc-tick` | 138 / 140 | 138 / 140 | 284 / 284 | 330 / 330 | 417 / 418 | 468 / 469 | 471 / 471 | **472 / 472** |
| `interpreted` exact match (every tick) | 99 / 138 (71.7%) | 138 / 138 (100%) | 279 / 284 (98.2%) | 327 / 330 (99.1%) | 387 / 418 (92.6%) | 434 / 469 (92.5%) | 463 / 471 (98.3%) | **471 / 472 (99.8%)** |
| `compiled` exact match (every tick) | 22 / 22 (100%) | 22 / 22 (100%) | 50 / 50 (100%) | 58 / 58 (100%) | 66 / 67 (98.5%) | 144 / 152 (94.7%) | 148 / 153 (96.7%) | **153 / 153 (100%)** |
| `jit` exact match (every tick) | 25 / 27 (92.6%) | 26 / 26 (100%) | 37 / 37 (100%) | 47 / 47 (100%) | 48 / 48 (100%) | 69 / 69 (100%) | 70 / 71 (98.6%) | **70 / 71 (98.6%)** |
| Refused plots | 4 | 2 | 0 | 0 | 1 | 1 | 0 | **0** |
| Real simulator divergences | 41 | 0 | 0 | 0 | 29 | 33 | 7 | **1** |
| Vanilla server-harness artifacts | 0 | 0 | 5 | 3 | 1 | 1 | 1 | **0** |

The divergence row counts the `interpreted` engine. One more plot differs, on `jit` alone.

The match rate fell from 330 plots to 418 because the corpus got harder, and held to 469. Since then `mc-tick` has closed every gap the ledger listed for those plots on its interpreted and compiled engines. The one left was hidden behind a fault of the harness. This round adds one plot, a whole elevator, and moves none of the others.

## What the Last Round Closed

In `mc-tick`, by commit `17aa11e8`:

| Area | Plots now exact |
|---|---|
| Dust saved in a shape its neighbours do not justify | `dust_saved_as_dot`, and on `compiled` also `shulker_feed_and_drain`, `shulker_loader_threshold`, `shulker_pack_and_ship` |
| Hoppers: the draw for a cart above, and an item handed on within one tick | `rng_hopper_under_cart`, `sorter_double_speed_merge` |
| Lit TNT out of a dispenser and on a moving block | `tnt_dispensed_into_water`, `tnt_slime_catapult` |
| An armor stand hit by slime | `stand_between_slime_and_honey` |

In the harness: `waterlogged_chest_works`, by [ground around the plots](#harness-fix-ground-around-the-plots).

## What the Round Before Closed

| Area | Plots now exact |
|---|---|
| Sculk: frequencies 2, 3, 11, 12 and 13 | `sculk_freq2_item_lands`, `sculk_freq2_falling_sand`, `sculk_freq3_arrow_then_2`, `sculk_freq11_composter`, `sculk_freq11_jukebox`, `sculk_freq12_water_taken`, `sculk_freq13_water_placed`, `sculk_freq13_shulker_placed` |
| Items and armor stands on honey, slime and moving decks | `honey_carries_items`, `honey_carries_stands`, `flyer_honey_cargo`, `slime_lift_items`, `elevator_honey_deck_rider` |
| Seeded draws: doors, pistons, dropped blocks, blasts, merging stacks | `rng_door_sound_draw`, `rng_piston_sound_draw`, `rng_piston_break_draws`, `rng_wind_burst_draws`, `rng_dispenser_down_shaft` |
| Comparators: clicks, and blocks that wake them when they arrive | `comparator_click_mode`, `cud_observer_latch`, `cud_piston_moves_composter` |
| Dispenser buckets and waterlogged rails | `dispenser_waterlogs_slab`, `dispenser_drains_slab` (was refused), `waterlogged_rail_washed_off` |
| Block rules, and TNT lit by a blast | `lever_on_piston`, `target_pushed_while_lit`, `shulker_refuses_shulker`, `tnt_chain_random_fuse` |

## The Flagship Cruiser in the Real Game

`flagship_cruiser_round_trip` is the whole of [`research/slimestone-cruiser`](../../research/slimestone-cruiser/README.md) at full size: 70×12×16 blocks across five chunks by two, watched on all 1100 ticks. Until now it had only flown in `mc-tick`. In a real 26.2 server:

- **It flies.** Let go of the lever and both lanes go 48 blocks out, one step every 10 ticks without a miss, on ticks 50 to 520.
- **It docks and turns round.** The obsidian stops it. The bulb, comparator and repeaters behind the dock send it home, one step every 10 ticks again, on ticks 580 to 1050.
- **It stays whole.** All 72 blocks are in place at the far dock on tick 542 and at home on tick 1094. The minecart rides the honey deck there and back and ends where it started.
- **`mc-tick`'s interpreter agrees** on every block, comparator and cart position, on every tick.

Two gaps came out of it, and one is closed:

- **Three dusts in the published file.** They are saved as unconnected dots, because `mc-tick` left them that way when the file was made. Vanilla turns them into lines at the first signal. The layout exactly as published was flown in vanilla too: it makes the same trip and differs from `mc-tick` in those three shapes alone. The plot has them straight from the start, and `dust_saved_as_dot` holds the gap in five blocks. `mc-tick` straightens such dust now.
- **The JIT leaves the ship at the far dock.** See [below](#far-docks-jit-only).

## The Flagship Elevator in the Real Game

`flagship_elevator_multi_floor` is the whole of the [elevator](../../research/slimestone-cruiser/README.md#the-elevator), 17×27×24 blocks exactly as published, watched for 1810 ticks. It too had only run in `mc-tick`. In a real 26.2 server:

- **It goes where it is called.** The buttons call it to floors 1, 2, 0, 2, 1 and 0, which is every trip between two floors, in both directions.
- **It stops whole.** After each trip all 15 blocks of the car are in place, its deck is gone from the floor it left, and only the bulb of the floor it stands at is lit.
- **The minecart rides along** on the honey deck and ends where it began.
- **`mc-tick`'s interpreter agrees** on every block, comparator and cart position, on every tick. That includes dusts the file saves as dots, which both turn into lines at the first signal. The compiled engine and the JIT do not take this build.

This is one tour with a call every 300 ticks. The calls made while the car is under way, which the elevator's own tests try, have still only run in `mc-tick`.

## What Was Proven & Fixed Across the 330-Plot Expansion (Corpus v3)

Expanding from 140 → 330 plots surfaced and permanently resolved real engine gaps across every major subsystem of Minecraft physics and redstone:

- **Redstone & Containers:** Copper grates (all 8 variants), repeater right-click delay cycling (`1..=4`), all 20 MC 26.2 note block instruments, decorated pot 1-slot comparator read, double-chest comparator poke on both halves, hopper-to-composter filling + 20-gt `7→8` maturation + bone-meal extraction, static `item_frame` / `glow_item_frame` entities + comparator reading, piston non-solid tool-free item drops, chiseled bookshelf hopper slots, jukebox hopper insert/extract + playing redstone lock, and stacked QC-coupled dropper tower `D_CORE` routing in `compiled_tick`.
- **Minecarts & Entities:** Waterlogged rails (`0.2` max speed, `0.95` water drag), slime-block cart & item restitution (`0.8`), armor stand push impulses, ascending-rail support pop-off vs `PoweredRail::on_placed`, damaged-cart sleep prevention (`cart_physics_rest_gen`), native saved `minecraft:tnt_minecart` loading, and exact `MinecartTNT.tick()` fuse-before-pre-move-activator-rail timing.
- **Projectiles, Breeze & Candles:** Swept arrow segment-vs-box tripwire checks, `3/16` hinged door colliders + `Door::on_shape_update` half-mirroring, `14/16` honey block arrow collider, pre-move waterlogged-slab fluid surface height (`8/9`), all 17 candles + wind-charge extinguish, free-standing `NoAI` Breeze deflection, and player/breeze wind-charge bursts.
- **TNT & Explosions:** `TntBlock` `PendingSpawn::IgnitedTnt` drained ahead of the entity pass so primed TNT ticks on its ignition tick (exact 80-tick fuse), water blast absorption, obsidian blast containment, explosion sculk frequency `15`, and water-current TNT drift.
- **Fluids & Falling Blocks:** Full lava flow + cobblestone/obsidian/stone reactions, waterlogged stairs/slabs/trapdoors, falling anvil/sand/gravel/concrete powder, cobweb falling-block slowdown, and soul-sand/magma bubble columns.
- **Bit-for-Bit Seeded RNG:** Wired `#seed=<N>` end-to-end into `oracle-world export` and `VanillaOracle.java` (`level.getRandom().setSeed(seed)` while all other plots rest), proving `mc-tick`'s `JavaRandom` matches Vanilla 26.2's `LegacyRandomSource` draw-for-draw on multi-slot dropper selection (`rng_seeded_dropper_slots`) and `DefaultDispenseItemBehavior.spawnItem` 3D item trajectories (`rng_seeded_dispenser_item_vel`).

## What the 88 Advanced Plots Cover

- **Seeded RNG (18 plots):** dropper cascades and interleaved droppers, throws in every direction, wind charges, composter odds, and blast rays through five materials. The blasts of TNT carts and TNT blocks match block for block, so the ray march and its 1352 draws are right.
- **Update detectors and instant wires (12):** comparators left stale by a removed block and the things that wake them, five-stage instant repeaters, dust uncut by a moving block, powered-rail and bubble-column wires.
- **Shulker boxes (7), honey, slime and flying machines (7).**
- **Sculk (25):** a rig that reads each frequency on a plain sensor and on calibrated ones tuned to it and beside it, plus range, priority, amethyst, wool and carpet, strong power and retuning in flight.
- **Hex comparator logic (8) and waterlogging, leaves, bell, target and lightning rod (11).**

Every one of these was played in vanilla before it was accepted, and those with a random in them were played several times to make sure vanilla agrees with itself.

## What the 51 Slimestone & Technical Plots Cover

- **Flying machines (17 plots):** docks and return stations worked by levers, blocks and a wind charge; lanes of slime and honey side by side, in step and out of it; a convoy, and a train that jams; the push limit; note block and arrow starts; glazed terracotta, torches, water, a roadblock and another machine in the way.
- **Elevators (5):** up and down on slime, call stations, two lanes, a rider on honey, and rails with carts on stone, honey and slime.
- **Instant wires and zero ticks (4):** a long repeater line, an inverter chain, which parts hear a zero tick, and one zero tick throwing three blocks.
- **Door parts (4):** slime and honey curtain, flush sidestep with sand, a feed-tape ring, and a slime floor that carries off a piston.
- **Shulker boxes (5), sorters and unloading speeds (4), and a seeded hopper under a cart (1).**
- **Copper bulbs (4):** a register on a moving tape, a ring drum, a ripple of observers, and bulbs moved on and off power.
- **Carts, stands and TNT (7):** a cart that starts a flyer and one that rides it, a stand between slime and honey, and TNT delivered, launched, pushed onto power and dispensed under water.

Some machines are here because they do *not* do what one would expect. `flyer_train_jams`, `flyer_arrow_start` (first lane), `door_slime_floor_takes_piston` and `bulb_observer_ripple` record what vanilla does with a design that looks right.

## Harness Fix: Ground Around the Plots

`mc-tick` used to run each plot on its own floor and nothing more. Water looks for a drop up to five blocks away, and found one at the edge of the box where the world has none: in `waterlogged_chest_works` it all ran that way. `Plot::grounded_structure` now lays the floor eight blocks further, wherever the world has a block there. No other plot changed.

## Harness Fix: Hens Wait Their Turn

A hen's `EggLayTime` runs from the moment she is loaded, and `VanillaOracle.java` lets the world rest and plays every seeded plot before hers, so the egg was always laid before recording began. The driver now stops each hen's clock as she loads and gives her saved time back when her plot starts. Both sides then lay on tick 60, and with the start aligned a real gap of one tick shows. See [below](#interpreted-engine).

## Harness Fix: A Resting World Must Not Draw

A seeded plot starts from its seed only if nothing else uses the level random. `HopperBlockEntity.getEntityContainer` does, once per tick for every enabled hopper under a container minecart, moving or not. The first draft of `shulker_cart_unloader` shifted every seeded plot in the world that way. Its hopper is now locked until the test starts, `VanillaOracle.java` refuses to run if the resting world draws, and `rng_hopper_under_cart` pins the draw itself.

## Harness Fix: Entity Ids

An item at rest only looks about it when `(tickCount + id) % 4 == 0`, and ids come from one counter shared by the whole server. `VanillaOracle.java` now lines the counter up before each entity it adds, as if the plot were alone. That retired two of the three artifacts of the 330-plot ledger (`phys_item_magma_vs_soul_column`, `phys_wind_charge_chain_openables`), which now match on every tick.

## Open Divergences

One plot differs on the interpreted engine and one only on `jit`. None is refused. The reasons below are the ones in [`known-divergences.json`](known-divergences.json), which also lists every cell and tick.

### Interpreted engine

| Plot | Root cause |
|---|---|
| `mob_chicken_egg_hopper` | mc-tick's hopper takes the egg in the tick it is laid, one tick early. The glass above stops the hopper's own suction, so the egg goes in by HopperBlockEntity.entityInside, which runs in the egg's own tick, and a new entity first ticks on the tick after |

### Far docks, JIT only

| Plot | Root cause |
|---|---|
| `flagship_cruiser_round_trip@jit` | the hybrid splits the build by where things stand at the start. The far dock's observer watches a cell that is still air and no piston is near, so it, its bulb and its comparator go to the static side, which never hears the ship land. Nothing sends the ship home from there; the way out is exact |

---

## Historical Baseline (`af65dbcf`, prior to parity fixes)

The original 140-plot audit on `af65dbcf` discovered 39 interpreted divergences, 4 refused plots (`comparator_reads_frame`, `lava_flow`, `powder_solidifies`, `powder_touched`), and 2 JIT divergences (`observer_dust@jit`, `torch_burnout@jit`) across redstone clocks/burnout, comparator block readings, furnaces/crafters, falling blocks, water draining/flushing, minecart container drag, sculk sensors, and tripwire. **Every single one of those 45 baseline issues is now fixed and verified tick-for-tick against Minecraft 26.2.**
