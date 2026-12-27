# mc-tick Against Vanilla Minecraft 26.2

Tick-by-tick parity audit of `mc-tick` against real **Minecraft 26.2** (data version `4903`) over all **330 plots** of the oracle world ([README.md](README.md)). See [PARITY.md](PARITY.md) for the complete per-plot table and [parity.html](parity.html) for the interactive tick-level diff viewer.

## Parity Progression

| Metric | Baseline (`af65dbcf`) | Sprint Integration | Corpus v2 (284) | Current Dataset (330) |
|---|---:|---:|---:|---:|
| Books holding in real Vanilla 26.2 | 140 / 140 | 140 / 140 | 284 / 284 | **330 / 330 (100%)** |
| Plots runnable by `mc-tick` | 138 / 140 | 138 / 140 | 284 / 284 | **330 / 330 (100%)** |
| `interpreted` exact match (every tick) | 99 / 138 (71.7%) | 138 / 138 (100%) | 279 / 284 (98.2%) | **327 / 330 (99.1%)** |
| `compiled` exact match (every tick) | 22 / 22 (100%) | 22 / 22 (100%) | 50 / 50 (100%) | **58 / 58 (100.0%)** |
| `jit` exact match (every tick) | 25 / 27 (92.6%) | 26 / 26 (100%) | 37 / 37 (100%) | **47 / 47 (100.0%)** |
| Refused plots | 4 | 2 | **0** | **0** |
| Real simulator divergences | 41 | 0 | 0 | **0** |
| Vanilla server-harness artifacts | 0 | 0 | 5 | **3** |

## What Was Proven & Fixed Across the 330-Plot Expansion

Expanding from 140 → 330 plots surfaced and permanently resolved real engine gaps across every major subsystem of Minecraft physics and redstone:

- **Redstone & Containers:** Copper grates (all 8 variants), repeater right-click delay cycling (`1..=4`), all 20 MC 26.2 note block instruments, decorated pot 1-slot comparator read, double-chest comparator poke on both halves, hopper-to-composter filling + 20-gt `7→8` maturation + bone-meal extraction, static `item_frame` / `glow_item_frame` entities + comparator reading, piston non-solid tool-free item drops, chiseled bookshelf hopper slots, jukebox hopper insert/extract + playing redstone lock, and stacked QC-coupled dropper tower `D_CORE` routing in `compiled_tick`.
- **Minecarts & Entities:** Waterlogged rails (`0.2` max speed, `0.95` water drag), slime-block cart & item restitution (`0.8`), armor stand push impulses, ascending-rail support pop-off vs `PoweredRail::on_placed`, damaged-cart sleep prevention (`cart_physics_rest_gen`), native saved `minecraft:tnt_minecart` loading, and exact `MinecartTNT.tick()` fuse-before-pre-move-activator-rail timing.
- **Projectiles, Breeze & Candles:** Swept arrow segment-vs-box tripwire checks, `3/16` hinged door colliders + `Door::on_shape_update` half-mirroring, `14/16` honey block arrow collider, pre-move waterlogged-slab fluid surface height (`8/9`), all 17 candles + wind-charge extinguish, free-standing `NoAI` Breeze deflection, and player/breeze wind-charge bursts.
- **TNT & Explosions:** `TntBlock` `PendingSpawn::IgnitedTnt` drained ahead of the entity pass so primed TNT ticks on its ignition tick (exact 80-tick fuse), water blast absorption, obsidian blast containment, explosion sculk frequency `15`, and water-current TNT drift.
- **Fluids & Falling Blocks:** Full lava flow + cobblestone/obsidian/stone reactions, waterlogged stairs/slabs/trapdoors, falling anvil/sand/gravel/concrete powder, cobweb falling-block slowdown, and soul-sand/magma bubble columns.
- **Bit-for-Bit Seeded RNG:** Wired `#seed=<N>` end-to-end into `oracle-world export` and `VanillaOracle.java` (`level.getRandom().setSeed(seed)` while all other plots rest), proving `mc-tick`'s `JavaRandom` matches Vanilla 26.2's `LegacyRandomSource` draw-for-draw on multi-slot dropper selection (`rng_seeded_dropper_slots`) and `DefaultDispenseItemBehavior.spawnItem` 3D item trajectories (`rng_seeded_dispenser_item_vel`).

## Remaining Ledger Entries (3 Vanilla Server-Harness Artifacts, 0 Engine Bugs)

Every entry in [`known-divergences.json`](known-divergences.json) is a proven artifact of running 330 plots inside one shared Vanilla server world rather than a simulator bug:

| Plot | Engine | Root Cause |
|---|---|---|
| `mob_chicken_egg_hopper` | `interpreted` | `VanillaOracle.java` ticks `REST_TICKS=40` (plus chunk-load ticks) before tick 0, advancing the chicken's `EggLayTime` before recording begins. |
| `phys_item_magma_vs_soul_column` | `interpreted` | Vanilla's global `ENTITY_COUNTER % 4` item resting phase differs from an isolated plot's entity ID, causing a 2-tick `0.015`-block floor pop offset. |
| `phys_wind_charge_chain_openables` | `interpreted` | Same global `ENTITY_COUNTER % 4` resting phase wakes the falling iron ingot 1 tick earlier in Vanilla. |

---

## Historical Baseline (`af65dbcf`, prior to parity fixes)

The original 140-plot audit on `af65dbcf` discovered 39 interpreted divergences, 4 refused plots (`comparator_reads_frame`, `lava_flow`, `powder_solidifies`, `powder_touched`), and 2 JIT divergences (`observer_dust@jit`, `torch_burnout@jit`) across redstone clocks/burnout, comparator block readings, furnaces/crafters, falling blocks, water draining/flushing, minecart container drag, sculk sensors, and tripwire. **Every single one of those 45 baseline issues is now fixed and verified tick-for-tick against Minecraft 26.2.**
