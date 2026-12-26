# mc-tick against vanilla

mc-tick on `integration/mac-mini-sprint`, compared tick by tick with Minecraft
26.2 (data version 4903) over the 140 plots of this world. [PARITY.md](PARITY.md)
has the result of every plot on every engine, and `parity.html` the same with
details.

| | Baseline (`af65dbcf`) | Integrated (`integration/mac-mini-sprint`) |
|---|---:|---:|
| Books that hold in vanilla 26.2 | 140 of 140 | **140 of 140** |
| Plots mc-tick can run | 138 of 140 | **138 of 140** |
| Interpreted plots matching vanilla on every tick | 99 of 138 | **138 of 138 (100%)** |
| Compiled plots matching vanilla on every tick | 22 of 22 | **22 of 22 (100%)** |
| JIT plots matching vanilla on every tick | 25 of 27 | **26 of 26 (100%)** |
| Known divergences remaining (refused only) | 43 | **2** (`comparator_reads_frame`, `lava_flow`) |

All 39 interpreted divergences and both JIT divergences (`observer_dust@jit`,
`torch_burnout@jit`) discovered in the `af65dbcf` baseline below were resolved
and verified tick-for-tick against real Minecraft 26.2.

---

## Historical Baseline (`af65dbcf`, prior to parity fixes)

The sections below document the 39 interpreted + 2 JIT divergences originally
discovered on `af65dbcf` before the parity pass. Every item under **Wrong
results** and **Compiled engines against the interpreter** now passes cleanly
on every tick.

To see any of these in full, run `python3 tools/oracle-world/run_oracle.py`. To
look at one plot alone: `oracle-world run --only <plot>`.

Observations are recordings. A cause is marked as read from the code, or as a
guess. Nothing in `crates/mc-tick` was changed.

## Wrong results

mc-tick runs these and gives a different answer, without a warning. "Tick" is
how many ticks have run when the worlds first differ.

### Redstone

| Plot | Tick | Vanilla | mc-tick |
|---|--:|---|---|
| `comparator_clock` | 8 | a comparator subtracting its own output blinks every 2 ticks | sticks at 15 |
| `comparator_fader` | 16 | a loop of dust through a comparator drains 9 → 3 → 0 | sticks at 9 |
| `torch_short_circuit` | 70 | a torch blinking every 8 ticks burns out, and starts again 160 ticks later | blinks for ever |
| `torch_burnout` | 206 | a burnt-out torch relights 160 ticks later | stays out |
| `dust_redirect` | 7 | dust placed beside a live wire takes power 13 and turns the wire off the lamp | the new dust stays at 0 and the lamp stays lit |
| `dust_dot_cross` | 3 | clicking lone dust toggles cross and dot | the click does nothing |
| `openables` | 21 | an empty hand opens a fence gate | the click does nothing (powering it works) |

The two comparator plots matter most: a comparator whose own tick changes its
input is not scheduled again (a guess; both plots fit it). Subtraction clocks
are common, and mc-tick freezes them.

`torch_short_circuit` is off by one, read from the code: vanilla forgets a toggle
once it is *more* than 60 ticks old, and `recent_toggles` counts only those
*less* than 60 old (`behaviour.rs`, `< window`). Eight toggles 8 ticks apart fall
exactly on the edge when the torch is about to relight.

### Comparator readings

| Plot | Tick | Vanilla | mc-tick |
|---|--:|---|---|
| `comparator_reads_blocks` | 6 | cake, respawn anchor, beehive and end portal frame read 8, 7, 3 and 15 in the plot | all read 0 (cauldron, composter and bulb are right) |
| `comparator_reads_lectern`, `lectern_pages` | 6 | the open page, scaled to 1 to 15 | 0 |
| `bookshelf_last_slot` | 5 | a chiseled bookshelf reads the slot last touched | it is not a container, so the run stops |

### Containers

| Plot | Tick | Vanilla | mc-tick |
|---|--:|---|---|
| `furnace_feed` | 5 | the hopper on top fills the input, the one at the side the fuel | coal and sand end up in each other's slots, and the furnace never lights |
| `crafter_planks` | 8 | crafts four planks from an oak log | crafts nothing; it does not know the recipe |
| `crafter_compact` | 13 | `crafting=true` lasts 5 ticks | it lasts 6; the items agree |

### Pistons and falling blocks

| Plot | Tick | Vanilla | mc-tick |
|---|--:|---|---|
| `piston_moves_floor` | 9 | dust pops when a piston moves the block under it | the dust floats, still powered |
| `piston_broken_in_half` | 15 | breaking the head or the base of an extended piston takes the other with it | the other half stays |
| `sand_fall`, `gravel_fall`, `sand_column`, `sand_landings` | 6 | falls when its support goes | stays in the air (concrete powder does fall) |
| `sand_pushed` | 9 | falls after a piston pushes it off an edge | stays in the air |
| `sand_on_piston` | 19 | follows a retracting piston down | stays in the air |
| `scaffolding_reach` | 13 | scaffolding set 7 out from its support falls | stays up |

### Water

| Plot | Tick | Vanilla | mc-tick |
|---|--:|---|---|
| `water_flush`, `water_breaks_dust` | 16, 23 | flowing water washes away dust, repeaters, torches and comparators | they stay and block the water |
| `water_drain`, `observer_water` | 44, 54 | a stream that lost its source weakens step by step; in `water_drain` it is dry at tick 75 | other steps, and dry at 59 |

### Rails and minecarts

| Plot | Tick | Vanilla | mc-tick |
|---|--:|---|---|
| `chest_cart_comparator`, `chest_cart_unload`, `cart_collision` | 7, 7, 25 | a chest cart keeps 0.98 to 0.995 of its speed each tick, the emptier the more | keeps 0.96, like an empty minecart |
| `hopper_cart_lock` | 1 | a powered activator rail stops a hopper cart from picking up | it goes on, an item a tick |
| `rail_switch` | 5 | power flips a three-way junction | the rail does not move |
| `cart_dispensed` | 8 | a dispenser sets the cart on the rail | the cart is used up and none appears |

The cart speeds are read from the code on both sides: `applyNaturalSlowdown` in
the game's `AbstractMinecartContainer`, and the constant 0.96 in `minecart.rs`.

### Sensors

| Plot | Tick | Vanilla | mc-tick |
|---|--:|---|---|
| `sculk_lever`, `sculk_calibrated`, `sculk_wool` | 8, 8, 64 | a sculk sensor hears a lever | it stays inactive |
| `tripwire_item` | 5 | an item in the string trips both hooks | nothing happens |

## Refused

mc-tick stops by name rather than simulate these wrongly. The last two run until
the powder and the water meet.

| Plot | Reason given |
|---|---|
| `comparator_reads_frame` | unsupported entity type `minecraft:item_frame` |
| `lava_flow` | unsupported behaviour `minecraft:lava[level=0]` |
| `powder_solidifies` | falling concrete powder left the dry air column |
| `powder_touched` | concrete powder contacts water |

## What held

Dust update order, tied four ways and at two heights; repeater, torch and hopper
ties; zero-tick and block-spitting pistons; BUDs and quasi-connectivity; a double
extender; slime and honey flying machines, one of them across a chunk border;
copper bulb counters; composter, cauldron, jukebox and crafter readings; and
carts on powered and detector rails.

## Compiled engines against the interpreter

These are compared with mc-tick's interpreter, so the tables above do not count
against them.

**Compiled tick engine.** It took over 22 plots and matched the interpreter on
all of them. On the rest it never engaged.

**JIT.** 27 plots compiled and 25 matched, dust strengths aside. The other 113
were declined: too few logic gates, actions other than clicks, or refused above.

| Plot | Tick | Interpreter | JIT |
|---|--:|---|---|
| `observer_dust` | 16 | an observer sees dust go from one non-zero strength to another | no pulse |
| `torch_burnout` | 49 | the torch burns out | it never burns out |

At those ticks vanilla does what the interpreter does.

## From 26.2 to 26.4.1

Two plots play differently in the newer game; every book still holds.

| Plot | Change |
|---|---|
| `furnace_feed` | the furnace lights one tick sooner |
| `jukebox_discs` | jukeboxes have a new `playlist_mode` property |

## Not covered

- Plots start at rest. Saves holding ticks already in flight are not tested.
- Chance: dispenser slot choice, and anvils, which may crack when they land.
- Chunk loading and unloading.
- Entities other than minecarts are seen only through the blocks they affect.
