# mc-tick against vanilla

mc-tick at `af65dbcf`, compared tick by tick with Minecraft 26.2 (data version
4903) and 26.4.1 (5141) over the 77 plots of this world.

| | |
|---|---|
| Books that hold in vanilla, both versions | 77 of 77 |
| Plots on which 26.2 and 26.4.1 agree | 77 of 77 |
| Plots mc-tick can run | 75 of 77 |
| Plots on which mc-tick matches vanilla on every tick | 62 of 75 |
| Books intact after 26.4.1 upgrades the save on disk | 77 of 77 |

To see any of these in full, run `python3 tools/oracle-world/run_oracle.py`. To
look at one plot alone: `oracle-world run --only <plot>`.

Observations below are recordings. Where a cause is given, it is marked as a
guess unless mc-tick says so itself. Nothing in `crates/mc-tick` was changed.

## Wrong results

mc-tick runs these and gives a different answer, without a warning. "Tick 16"
means the worlds first differ once 16 ticks have run.

| Plot | First differs | Vanilla | mc-tick |
|---|---|---|---|
| `comparator_fader` | tick 16 | a loop of dust through a comparator drains 9 → 3 → 0 | sticks: comparator at 9 where vanilla has 3 |
| `dust_redirect` | tick 7 | dust placed beside a live wire takes power 13 and turns the wire off the lamp | the new dust stays at 0 and the lamp stays lit |
| `torch_burnout` | tick 206 | a burnt-out torch relights 160 ticks later | it stays out |
| `comparator_reads_blocks` | tick 6 | cake, respawn anchor, beehive and end portal frame read 8, 7, 3 and 15 in the plot | all read 0 (cauldron, composter and bulb are right) |
| `comparator_reads_lectern` | tick 6 | page 3 of 5 reads 8 | 0 |
| `dust_dot_cross` | tick 3 | clicking lone dust toggles cross and dot | the click does nothing |
| `openables` | tick 21 | an empty hand opens a fence gate | the click does nothing (powering it works) |
| `sand_fall`, `gravel_fall` | tick 6 | falls when its support goes | stays in the air (concrete powder does fall) |
| `sand_pushed` | tick 9 | falls after a piston pushes it off an edge | stays in the air |
| `water_breaks_dust` | tick 23 | flowing water washes dust away | dust stays and blocks the water |
| `crafter_planks` | tick 8 | crafts four planks from an oak log | crafts nothing; it does not know the recipe |
| `crafter_compact` | tick 13 | `crafting=true` lasts 5 ticks | it lasts 6; the items agree |

`comparator_fader` is the one most likely to matter in ordinary circuits. A
guess at the cause: when a comparator's own scheduled tick changes its input
through the dust, mc-tick does not schedule it again.

## Refused

mc-tick declines these by name rather than simulate them wrongly.

| Plot | Reason given |
|---|---|
| `comparator_reads_frame` | unsupported entity type `minecraft:item_frame` |
| `lava_flow` | unsupported behaviour `minecraft:lava[level=0]` |

## Compiled engines against the interpreter

These are compared with mc-tick's interpreter, so the table above does not count
against them.

**Compiled tick engine.** It took over 16 plots and matched the interpreter on
all of them. On the rest it never engaged, which the runner reports as
unsupported.

**JIT.** 23 plots compiled, 21 matched, dust strengths aside. The other 54 were
declined: too few logic gates, actions other than clicks, or refused above.

| Plot | First differs | Interpreter | JIT |
|---|---|---|---|
| `observer_dust` | tick 16 | an observer sees dust go from one non-zero strength to another | no pulse |
| `torch_burnout` | tick 49 | the torch burns out | it never burns out |

At those ticks vanilla does what the interpreter does.

## Not covered

- Plots start at rest. Saves holding ticks already in flight are not tested.
- One seed's worth of randomness: dispenser slot choice is not exercised.
- Plots are far apart, so nothing here tests builds that cross chunk borders on
  purpose, or chunk loading.
- Entities are observed only through the blocks they affect.
