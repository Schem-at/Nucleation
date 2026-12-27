---
name: slimestone
description: Design, test-fly and debug slime and honey flying machines with nuc.slime.
---

# Slimestone and flying machines

These calls use JS Exec in a schematic workspace. Every one also works through `run`, `batch` and the flat tools. Rules and timings are in `skill://slimestone/REFERENCE.md`.

## Start from an engine that flies

```js
const e = nuc.slime.place_module({module:"two_way_engine", facing:"east", sticky:"slime"});
return nuc.slime.test_flight({trigger:e.trigger});
// flying east: 1 block(s) every 10 gt, 2 blocks/s
```

Modules are `one_way_engine`, `two_way_engine`, `dual_lane_engine`, `elevator`, `docking_station` (an engine between two docks), `observer_starter` and `payload_extension`. All are tested in every facing, in slime and in honey. Each returns `trigger`, `then` (more triggers, for a second lane) and, if it flies both ways, `reverse`.

## Or draw one

```js
nuc.slime.from_layers({view:"front", origin:[0,0,0], layers:[[
  "<O >S S  S",
  "S  S  <S >O",
]]});
```

One entry per layer. With `view:"top"`, the default, layers go up and rows go south. In `front` and `side` views the last row is the floor. Separate cells with a space; a row may end early. The direction comes first: `>S` is a sticky piston facing east, `>P` a plain piston, `<O` an observer watching west. Use `S` slime, `H` honey, `G` glazed terracotta, `C` cobblestone, `#` obsidian, `.` air and `_` to keep what is there. Put any other block in `legend`. A bad token or unknown block places nothing and names the layer, row and column. Pass `require_movable:true` to also roll back when a piston cannot move its load.

`slime.inspect` returns the same drawing twice: as `view`, `origin`, `legend` and `layers`, and as `text`, which goes back in as `slime.from_layers({ir:text})`.

## Build it wide

A piston moves 12 blocks, so a big machine is many small lanes. Lanes of the same kind that touch become one structure and share one limit. Alternate slime and honey and each lane keeps its own 12:

```js
const lanes = [0,1,2,3,4].map(z => nuc.slime.place_module({
  module:"two_way_engine", origin:[0,60,z], sticky: z % 2 ? "honey" : "slime" }));
return nuc.slime.test_flight({trigger:lanes[0].trigger, then:lanes.slice(1).map(m => m.trigger)});
```

Start all lanes in the same tick, or they shear apart. If a machine is already built and too heavy, `nuc.slime.optimize_adhesion({trigger, then})` looks for the slime and honey swaps, flies each one, and returns the best as `ir`. It changes nothing until you pass that to `from_layers`. It also colours a hull that is all slime.

## Send it back

`nuc.slime.solve_docks({direction:"east", distance:12})` finds the docks and triggers of any machine that flies both ways. Place `blocks` with `nuc.schematic.set_blocks`, then pass `round_trip` to `test_flight`. The whole path from a jammed hull to a film, and how to split it between agents, is under "Rescue a jammed hull" in the reference.

## Work in this order

1. **Preview.** `nuc.slime.push_preview()` gives the load of every piston out of 12. With `{pos}` it also lists each block that moves. Do this before simulating: it is exact and instant.
2. **Fly.** `nuc.slime.test_flight({trigger, ticks:200})`. It runs in a private simulation and leaves the workspace alone. Read `verdict`, then `period`, `velocity` (blocks per second), `left_behind` and `jams`. Leave out `trigger` to have the likely ones tried.
3. **Diagnose.** If the verdict is not `flying` or `returning`, call `nuc.slime.diagnose` with the same arguments. It names the first failing tick, the piston, the blocking cell and a fix.
4. **Fix one thing** and repeat from step 1.
5. **Film it** if someone wants to see it. This is slower than the flight, so do it last.

```js
nuc.slime.render_flight({path:"flight.gif", trigger, ticks:120,
  camera:[{tick:0, yaw:30, pitch:25}, {tick:120, yaw:75, zoom:1.3}]});
```

The camera follows the machine. `follow:false` holds the whole flight in one frame. `.mp4`, `.webm` and `.mov` need `ffmpeg` on the path; `.gif` does not.

| `cause` | Meaning | Usual fix |
| --- | --- | --- |
| `push_limit` | More than 12 blocks in one stroke | Remove blocks, or swap slime for honey: `optimize_adhesion` |
| `cross_adhesion` | Two lanes with their own pistons stuck together | `optimize_adhesion`, or separate them with `G` |
| `immovable_anchor` | Obsidian, a block entity or an extended piston in the way | Clear the cell, unless it is your station |
| `observer_order` | Nothing was refused, but a pulse came too soon or never | Give each half an observer that touches the other half's piston |
| `not_attached` | A block was left behind although no stroke failed | Let moving slime or honey touch it directly, or trigger its lane too |
| `broken` | A push broke a torch, lever or other fragile block | Keep it out of the way |
| `self_blocked` | The structure reaches round to its own piston | Remove the sticky block that leads back |
| `not_triggered` | No piston was ever powered | Update a cell that an observer watches |

A stop at a dock is reported as `stalled` with `immovable_anchor`. That is the dock working.

## Recipes

- `skill://slimestone/recipes/first-flight.js` draws an engine, checks it and flies it.
- `skill://slimestone/recipes/shuttle.js` flies four lanes of slime and honey between two rows of docks and back.
- `skill://slimestone/recipes/repair.js` finds an obstacle, an overload and lanes that stick together, and removes them.

For a live view, run `services/mcp/examples/panels/flying-machine.js` through `exec`. It adds a Studio panel with one to five lanes, a shuttle between two stations or an open sky to cruise in, single steps, a slime and honey swap in flight, and a push inspector.

`services/mcp/examples/panels/flagship-cruiser.js` adds a panel for the 72-block flagship, whose docks send it back by themselves. It launches, shuttles, steps, and shows every adhesion island and push load.

`services/mcp/examples/panels/flagship-elevator.js` draws the three-floor flagship elevator and adds a panel with a call button for each floor, a readout of the bulbs at the doors, and the same islands and push loads for its 15-block car.

On both, **Render flight GIF** films a flight with one click. Set `const film = "name.gif"` at the top of either script to film straight away. The files go into the render folder; see "Filming" in the reference.
