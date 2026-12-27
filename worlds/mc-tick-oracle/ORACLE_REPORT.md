# mc-tick Against Vanilla Minecraft 26.2

Tick-by-tick parity audit of `mc-tick` against real **Minecraft 26.2** (data version `4903`) over all **469 plots** of the oracle world ([README.md](README.md)). See [PARITY.md](PARITY.md) for the complete per-plot table and [parity.html](parity.html) for the interactive tick-level diff viewer.

## Parity Progression

| Metric | Baseline (`af65dbcf`) | Sprint Integration | Corpus v2 (284) | Corpus v3 (330) | Corpus v4 (418) | Current Dataset (469) |
|---|---:|---:|---:|---:|---:|---:|
| Books holding in real Vanilla 26.2 | 140 / 140 | 140 / 140 | 284 / 284 | 330 / 330 | 418 / 418 | **469 / 469 (100%)** |
| Plots runnable by `mc-tick` | 138 / 140 | 138 / 140 | 284 / 284 | 330 / 330 | 417 / 418 | **468 / 469** |
| `interpreted` exact match (every tick) | 99 / 138 (71.7%) | 138 / 138 (100%) | 279 / 284 (98.2%) | 327 / 330 (99.1%) | 387 / 418 (92.6%) | **434 / 469 (92.5%)** |
| `compiled` exact match (every tick) | 22 / 22 (100%) | 22 / 22 (100%) | 50 / 50 (100%) | 58 / 58 (100%) | 66 / 67 (98.5%) | **144 / 152 (94.7%)** |
| `jit` exact match (every tick) | 25 / 27 (92.6%) | 26 / 26 (100%) | 37 / 37 (100%) | 47 / 47 (100%) | 48 / 48 (100%) | **69 / 69 (100%)** |
| Refused plots | 4 | 2 | 0 | 0 | 1 | **1** |
| Real simulator divergences | 41 | 0 | 0 | 0 | 29 | **33** |
| Vanilla server-harness artifacts | 0 | 0 | 5 | 3 | 1 | **1** |

The divergence row counts the `interpreted` engine. Three more plots differ on `compiled` alone.

The match rate fell from 330 plots to 418 because the corpus got harder, and has held since. Of the 418 plots of corpus v4, 389 are now exact, two more than before: `mc-tick` has learned the hop of lit TNT. Their books, coordinates and vanilla recordings are unchanged, byte for byte. The `compiled` and `jit` engines now take on small builds too, so they are measured on 152 and 69 plots.

## What Was Proven & Fixed Across the 330-Plot Expansion (Corpus v3)

Expanding from 140 → 330 plots surfaced and permanently resolved real engine gaps across every major subsystem of Minecraft physics and redstone:

- **Redstone & Containers:** Copper grates (all 8 variants), repeater right-click delay cycling (`1..=4`), all 20 MC 26.2 note block instruments, decorated pot 1-slot comparator read, double-chest comparator poke on both halves, hopper-to-composter filling + 20-gt `7→8` maturation + bone-meal extraction, static `item_frame` / `glow_item_frame` entities + comparator reading, piston non-solid tool-free item drops, chiseled bookshelf hopper slots, jukebox hopper insert/extract + playing redstone lock, and stacked QC-coupled dropper tower `D_CORE` routing in `compiled_tick`.
- **Minecarts & Entities:** Waterlogged rails (`0.2` max speed, `0.95` water drag), slime-block cart & item restitution (`0.8`), armor stand push impulses, ascending-rail support pop-off vs `PoweredRail::on_placed`, damaged-cart sleep prevention (`cart_physics_rest_gen`), native saved `minecraft:tnt_minecart` loading, and exact `MinecartTNT.tick()` fuse-before-pre-move-activator-rail timing.
- **Projectiles, Breeze & Candles:** Swept arrow segment-vs-box tripwire checks, `3/16` hinged door colliders + `Door::on_shape_update` half-mirroring, `14/16` honey block arrow collider, pre-move waterlogged-slab fluid surface height (`8/9`), all 17 candles + wind-charge extinguish, free-standing `NoAI` Breeze deflection, and player/breeze wind-charge bursts.
- **TNT & Explosions:** `TntBlock` `PendingSpawn::IgnitedTnt` drained ahead of the entity pass so primed TNT ticks on its ignition tick (exact 80-tick fuse), water blast absorption, obsidian blast containment, explosion sculk frequency `15`, and water-current TNT drift.
- **Fluids & Falling Blocks:** Full lava flow + cobblestone/obsidian/stone reactions, waterlogged stairs/slabs/trapdoors, falling anvil/sand/gravel/concrete powder, cobweb falling-block slowdown, and soul-sand/magma bubble columns.
- **Bit-for-Bit Seeded RNG:** Wired `#seed=<N>` end-to-end into `oracle-world export` and `VanillaOracle.java` (`level.getRandom().setSeed(seed)` while all other plots rest), proving `mc-tick`'s `JavaRandom` matches Vanilla 26.2's `LegacyRandomSource` draw-for-draw on multi-slot dropper selection (`rng_seeded_dropper_slots`) and `DefaultDispenseItemBehavior.spawnItem` 3D item trajectories (`rng_seeded_dispenser_item_vel`).

## What the 88 Advanced Plots Cover

- **Seeded RNG (18 plots):** dropper cascades and interleaved droppers, throws in every direction, wind charges, composter odds, and blast rays through five materials. The TNT *cart* blasts match block for block, so the ray march and its 1352 draws are right; what is off for a TNT *block* is only what comes before them.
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

## Harness Fix: A Resting World Must Not Draw

A seeded plot starts from its seed only if nothing else uses the level random. `HopperBlockEntity.getEntityContainer` does, once per tick for every enabled hopper under a container minecart, moving or not. The first draft of `shulker_cart_unloader` shifted every seeded plot in the world that way. Its hopper is now locked until the test starts, `VanillaOracle.java` refuses to run if the resting world draws, and `rng_hopper_under_cart` pins the draw itself.

## Harness Fix: Entity Ids

An item at rest only looks about it when `(tickCount + id) % 4 == 0`, and ids come from one counter shared by the whole server. `VanillaOracle.java` now lines the counter up before each entity it adds, as if the plot were alone. That retired two of the three artifacts of the 330-plot ledger (`phys_item_magma_vs_soul_column`, `phys_wind_charge_chain_openables`), which now match on every tick.

## Open Divergences

34 plots fail on the interpreted engine for reasons in `mc-tick`, one of them refused, and three more only on the compiled one. There are fewer root causes than that. The reasons below are the ones in [`known-divergences.json`](known-divergences.json), which also lists every cell and tick.

### Seeded random draw order

| Plot | Root cause |
|---|---|
| `rng_piston_break_draws` | pop_item takes five draws from the level random; Block.popResource takes three, for the position. The throw comes from the item entity's own unseeded random. The piston's sound draw is missing as well (see rng_piston_sound_draw) |
| `rng_piston_sound_draw` | mc-tick draws nothing for a piston's sound; vanilla takes one nextFloat from the level random for its pitch on each stroke, which moves every later draw |
| `rng_door_sound_draw` | mc-tick draws nothing for a door's sound; vanilla takes one nextFloat from the level random for its pitch, which moves every later draw by one |
| `rng_wind_burst_draws` | mc-tick skips the shuffle of the blocks a burst hit: ServerExplosion.interactWithBlocks runs Util.shuffle with the level random, one nextInt for each block but one. Replaying Java's generator with a shuffle of 61 positions per burst gives vanilla's slot picks, and without it mc-tick's. Any explosion that breaks or triggers blocks does the same |
| `rng_hopper_under_cart` | mc-tick draws nothing here: HopperBlockEntity.getEntityContainer takes one nextInt(number of carts) from the level random each time an enabled hopper looks for a container minecart above it, even with a single empty cart. One draw a tick, replayed through Java's generator, gives vanilla's slot picks, and none gives mc-tick's |

### TNT

| Plot | Root cause |
|---|---|
| `tnt_chain_random_fuse` | mc-tick destroys TNT caught in a blast; TntBlock.wasExploded must light it instead, with a fuse of nextInt(fuse / 4) + fuse / 8 (10 to 29 ticks) |
| `tnt_dispensed_into_water` | mc-tick's dispenser throws TNT out as an item; DispenseItemBehavior for TNT spawns a PrimedTnt in the cell in front, with the constructor's hop and an 80-tick fuse |
| `tnt_slime_catapult` | on the first tick of the stroke lit TNT falls one step of gravity (0.04) into the slime block that has just started to move, where vanilla still rests it on that block; the launch is right and stays 0.04 low until the TNT lands |

### Sculk vibrations never emitted

| Plot | Root cause |
|---|---|
| `sculk_freq2_item_lands` | mc-tick emits no vibration for this: HIT_GROUND (2) when an item lands. Items tagged as dampening vibrations, wool among them, stay silent |
| `sculk_freq2_falling_sand` | mc-tick emits no vibration for this: HIT_GROUND (2) when a falling block lands |
| `sculk_freq3_arrow_then_2` | mc-tick emits no vibration for this: PROJECTILE_SHOOT (3) on an arrow's first tick and PROJECTILE_LAND (2) when it sticks |
| `sculk_freq11_composter` | mc-tick emits no vibration for this: BLOCK_CHANGE (11) when a hopper raises a composter's level |
| `sculk_freq11_jukebox` | mc-tick emits no vibration for this: BLOCK_CHANGE (11) when a hopper puts a record in a jukebox |
| `sculk_freq12_water_taken` | mc-tick emits no vibration for this: FLUID_PICKUP (12) when a dispenser fills a bucket |
| `sculk_freq13_water_placed` | mc-tick emits no vibration for this: FLUID_PLACE (13) when a dispenser empties a bucket |
| `sculk_freq13_shulker_placed` | mc-tick emits no vibration for this: BLOCK_PLACE (13) when a dispenser sets down a shulker box |

### Entities on moving blocks

| Plot | Root cause |
|---|---|
| `honey_carries_items` | two gaps: moveStuckEntities is not applied to items, so honey does not carry them; and an item resting on a block a piston takes away falls at once, where vanilla leaves it until its next every-fourth-tick look |
| `honey_carries_stands` | two gaps: moveStuckEntities is not applied to armor stands, so honey does not carry them; and an armor stand whose floor a piston takes away hangs in the air instead of falling |
| `flyer_honey_cargo` | mc-tick runs PistonMovingBlockEntity.moveStuckEntities only for carts (and lit TNT): an item on moving honey must be carried 0.5 a tick, where mc-tick lets it slide off |
| `slime_lift_items` | an item riding honey or stone pushed upward sinks into the block in mc-tick instead of being raised with it and set down on top; the slime launch beside it is exact |
| `elevator_honey_deck_rider` | an armor stand on a deck that a piston moves up or down is not woken: after each stroke it stays 0.010 above the honey, and when the deck sinks it hangs in the air instead of falling after it (as in honey_carries_stands) |
| `stand_between_slime_and_honey` | mc-tick only displaces an armor stand that a moving slime block hits; PistonMovingBlockEntity.moveCollidedEntities also sets its velocity to 1 along the push, which carries it half a block further on the next tick |

### Comparators

| Plot | Root cause |
|---|---|
| `cud_observer_latch` | mc-tick never runs the hasAnalogOutputSignal half of Level.markAndNotifyBlock: a block set down with a comparator reading (cake, composter) must call updateNeighbourForOutputSignal, which reaches comparators through one solid block. The comparator stays stale until something else wakes it |
| `cud_piston_moves_composter` | mc-tick never runs the hasAnalogOutputSignal half of Level.markAndNotifyBlock: a block set down with a comparator reading (cake, composter) must call updateNeighbourForOutputSignal, which reaches comparators through one solid block. The comparator stays stale until something else wakes it; here the block arrives by piston |
| `comparator_click_mode` | mc-tick's Comparator has no on_used: a right click must toggle compare/subtract and re-read the output (ComparatorBlock.useWithoutItem) |

### Waterlogging and dispenser buckets

| Plot | Root cause |
|---|---|
| `dispenser_waterlogs_slab` | mc-tick's dispenser empties a water bucket only into air: a waterloggable block in front must take the water (LiquidBlockContainer.placeLiquid) and leave an empty bucket, where mc-tick throws the bucket out |
| `dispenser_drains_slab` | mc-tick refuses it: an empty bucket fired at a waterlogged block (SimpleWaterloggedBlock.pickupBlock) panics as unmeasured. Vanilla sets waterlogged=false and fills the bucket |
| `waterlogged_chest_works` | mc-tick's waterlogged chest does not schedule its water when a neighbour changes (ChestBlock.updateShape), so nothing flows out of it |
| `waterlogged_rail_washed_off` | mc-tick's waterlogged rail does not schedule its water when a neighbour changes (BaseRailBlock.updateShape), so nothing flows until the rail breaks |

### Block and item rules

| Plot | Root cause |
|---|---|
| `lever_on_piston` | mc-tick never re-checks a lever's support: LeverBlock.updateShape must drop it when the face behind stops being sturdy, as the side of an extending piston does |
| `target_pushed_while_lit` | mc-tick has no TargetBlock.onPlace: a target that arrives with power and no pending tick must reset to 0 at once; mc-tick leaves it lit for good |
| `shulker_refuses_shulker` | mc-tick lets a hopper and a dropper put a shulker box into a shulker box; ShulkerBoxBlockEntity.canPlaceItemThroughFace refuses any item that does not fit inside container items |
| `rng_dispenser_down_shaft` | merge_neighbours keeps the ticking stack when both counts are equal; ItemEntity.tryToMerge keeps the other one, so the merged stack must lie where the newer item was. Every throw before that is bit-exact |
| `sorter_double_speed_merge` | mc-tick decides which hoppers are worth ticking before the block entity pass (hot_tickers in sim/phases.rs): one with nothing in or beside it is skipped even if a hopper ticked earlier in the same pass fills its neighbour, so it takes the item one tick late |

### Dust shapes, compiled engine only

| Plot | Root cause |
|---|---|
| `shulker_feed_and_drain@compiled` | compiled engine only: a dust saved with arms its neighbours do not justify is straightened by RedStoneWireBlock.updateShape at the first change beside it, but the compiled dust keeps its saved arms whenever it writes a new power. Power and timing are right, and the interpreted engine is exact |
| `shulker_loader_threshold@compiled` | compiled engine only: a dust saved with arms its neighbours do not justify is straightened by RedStoneWireBlock.updateShape at the first change beside it, but the compiled dust keeps its saved arms whenever it writes a new power. Power and timing are right, and the interpreted engine is exact |
| `shulker_pack_and_ship@compiled` | compiled engine only: a dust saved with arms its neighbours do not justify is straightened by RedStoneWireBlock.updateShape at the first change beside it, but the compiled dust keeps its saved arms whenever it writes a new power. Power and timing are right, and the interpreted engine is exact |

### Harness artifact, not an engine gap

| Plot | Root cause |
|---|---|
| `mob_chicken_egg_hopper` | VanillaOracle ticks REST_TICKS=40 before tick 0, laying the EggLayTime=20 egg before recording starts |

---

## Historical Baseline (`af65dbcf`, prior to parity fixes)

The original 140-plot audit on `af65dbcf` discovered 39 interpreted divergences, 4 refused plots (`comparator_reads_frame`, `lava_flow`, `powder_solidifies`, `powder_touched`), and 2 JIT divergences (`observer_dust@jit`, `torch_burnout@jit`) across redstone clocks/burnout, comparator block readings, furnaces/crafters, falling blocks, water draining/flushing, minecart container drag, sculk sensors, and tripwire. **Every single one of those 45 baseline issues is now fixed and verified tick-for-tick against Minecraft 26.2.**
