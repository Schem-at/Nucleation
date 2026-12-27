# Slimestone reference

Behavior of Minecraft Java 26.2 as `mc-tick` simulates it. Times are game ticks (gt). There are 20 per second.

## What a push moves

- A piston moves at most **12** blocks per stroke. The piston itself does not count. Other pistons, observers, cargo and every sticky block do.
- Slime and honey take along all six neighbors. The block straight ahead is pushed by anything. A plain block takes nobody along: slime that merely rests on moving stone stays behind.
- Slime does not stick to honey. That is how two lanes fly side by side.
- A sticky piston pulls the block in front of its head, plus whatever that block holds. If the pull is refused, the piston retracts alone.
- One refused block cancels the whole stroke. Nothing moves partway.

| Block | In front of a push | Beside slime or honey |
| --- | --- | --- |
| Stone, wood, note block, observer, retracted piston, redstone block | Moves | Dragged |
| Glazed terracotta | Moves | Not dragged |
| Obsidian, crying obsidian, bedrock, respawn anchor, reinforced deepslate | Refuses | Not dragged |
| Extended piston, piston head, block still in motion | Refuses | Not dragged |
| Chest, hopper, dispenser, furnace and other block entities | Refuses | Not dragged |
| Torch, lever, button, dust, repeater | Breaks | Not dragged |

## Power

- An observer's arrow points away from its face. In layer notation the glyph points at the **watched** cell. The pulse leaves from the opposite side.
- The pulse starts 2 gt after the watched block changes and lasts 2 gt.
- Slime conducts redstone like stone. **Honey does not.** An engine that sends its pulse through a slime block stops dead when you swap in honey. The modules avoid this: every observer touches the back of its piston.
- Pistons have quasi-connectivity. They also react to power at the cell **above** them. A powered solid block two above a piston triggers it, which catches elevators out. The modules use a hopper as the station block because it does not conduct.
- A sticky piston that loses power before its block has landed lets go of it. Engines use this on purpose, so a dropped block is only a fault when it is left behind.

## The engine

```
<O >S S  S       rear observer, forward piston, hull
S  S  <S >O      hull, backward piston, front observer
```

An update at the rear observer powers `>S`. It pushes the front half forward and lets go. The front half's arrival changes what the front observer sees. That powers `<S`, which pulls the rear half up behind it. The rear observer then sees a change, and the cycle repeats. One cycle takes 10 gt and moves 1 block, so all modules travel at **2 blocks per second**.

An update at the front observer runs the same cycle backward. In `one_way_engine` the forward piston is a plain one, so it only goes forward.

| Module | Blocks | Directions | Notes |
| --- | --- | --- | --- |
| `one_way_engine` | 7 | all 6 | Load 3 and 4 of 12 |
| `two_way_engine` | 8 | all 6 | Load 4 of 12 on every stroke |
| `dual_lane_engine` | 16 | all 6 | Slime and honey lanes. Trigger both: `trigger` and `then` |
| `vertical_elevator` | 8 | up, down | The two-way engine, up by default |
| `return_station` | 3 | all 6 | Hopper stop, stone, lever. Put it at `nose` plus the travel distance |
| `observer_starter` | 2 | all 6 | Observer with a note block above it, or beside it when flying vertically. Put it at `tail`. A dual lane engine needs a second one at `then[0].pos`. An engine that flies back pushes it, so use a station there for a shuttle |

`origin` is the rear observer of an engine, the hopper of a station, and the observer of a starter. For the station at the rear end, turn `facing` around.

## Cargo

Attach cargo to a sticky block of either half. It counts toward each stroke that moves that half, so an engine half has 8 spare blocks. `push_preview` gives the exact headroom. For more, add lanes and alternate slime and honey. Lanes of the same kind that touch become one structure and share one limit of 12.

## Triggers

| `kind` | What happens |
| --- | --- |
| `update` (default) | Places stone in an air cell and removes it 1 gt later, which fires the observer watching that cell |
| `pulse` | Puts a redstone block in an air cell for `ticks` (default 2) |
| `use` | Right click on a lever, button or note block |
| `set` | Places `state` and leaves it |
| `none` | Nothing. Use with `settle:"placement"` to see what pasting the machine does |

`tick` says when, default 1. `then` holds later triggers. For example, a return after 100 gt is `then:[{...station.trigger, tick:100}]`.

`settle:"in_world"` starts from a machine at rest. `settle:"placement"` runs the updates of pasting it, which fires every observer once. `sim.load` always does the latter, so a freshly loaded engine moves half a cycle by itself.

## Reading a flight

- `flying`: it repeats a cycle and gains distance. `direction` is where it is heading now, `displacement` where it is relative to the start.
- `oscillating`: it keeps running without getting anywhere.
- `stalled`: it stopped. Ask `diagnose`.
- `split`: part of the machine left the rest behind. `sheared_blocks` lists what stayed.

`period_gt` is null until three equal cycles have passed. Give slow machines more `ticks` (at most 5000).

## Limits

`slime.inspect` and `slime.from_layers` cover up to 100,000 cells per call. Pass `min` and `max` to `inspect` for one machine in a large world. In `sim.poke` use `set_block` only with states that were in the build when the simulation was loaded. A new state makes the next step fail.
