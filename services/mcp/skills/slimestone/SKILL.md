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

Modules are `one_way_engine`, `two_way_engine`, `dual_lane_engine`, `vertical_elevator`, `return_station` and `observer_starter`. All are tested in every facing they accept, in slime and in honey. An engine returns `trigger`, `then` (more triggers for a second lane), `reverse`, and the cells `nose` and `tail` where a station or starter attaches.

## Or draw one

```js
nuc.slime.from_layers({origin:[0,0,0], layers:[[
  "<O >S S  S ",
  "S  S  <S >O",
]]});
```

One entry per layer going up. Rows go south, columns go east. Separate every cell with a space. The direction comes first: `>S` is a sticky piston facing east, `>P` a plain piston, `<O` an observer watching west. Use `S` slime, `H` honey, `G` glazed terracotta, `#` obsidian, `.` air and `_` to keep what is there. Put any other block in `legend`. A bad token, ragged row or unknown block places nothing and names the layer, row and column. Pass `require_movable:true` to also roll back when a piston cannot move its load.

Use `axis:"z"` or `axis:"x"` for side views, where the last row is the floor. `slime.inspect` returns `origin`, `axis`, `layers` and `legend` in this same form, so you can edit its result and send it back.

## Work in this order

1. **Preview.** `nuc.slime.push_preview()` gives the load of every piston out of 12. With `{pos}` it also lists each block that moves. Do this before simulating: it is exact and instant.
2. **Fly.** `nuc.slime.test_flight({trigger, ticks:200})`. It runs in a private simulation and leaves the workspace alone. Read `verdict`, then `period_gt`, `blocks_per_sec`, `sheared_blocks` and `jammed_pistons`. Leave out `trigger` to have the likely ones tried.
3. **Diagnose.** If the verdict is not `flying`, call `nuc.slime.diagnose` with the same arguments. It names the first failing tick, the piston, the blocking cell and a fix.
4. **Fix one thing** and repeat from step 1.

| `cause` | Meaning | Usual fix |
| --- | --- | --- |
| `push_limit` | More than 12 blocks in one stroke | Remove blocks, or cut a sticky edge on `path` |
| `cross_adhesion` | Two lanes with their own pistons stuck together | Make one lane honey, or separate them with `G` |
| `immovable_anchor` | Obsidian, a block entity or an extended piston in the way | Clear the cell, unless it is your station |
| `observer_order` | Nothing was refused, but a pulse came too soon or never | Give each half an observer that touches the other half's piston |
| `not_attached` | A block was left behind although no stroke failed | Let moving slime or honey touch it directly, or trigger its lane too |
| `not_triggered` | No piston was ever powered | Update a cell that an observer watches |

A stop at a station is reported as `stalled` with `immovable_anchor`. That is the station working.

## Recipes

- `skill://slimestone/recipes/first-flight.js` draws an engine, checks it and flies it.
- `skill://slimestone/recipes/shuttle.js` builds two stations and flies there and back.
- `skill://slimestone/recipes/repair.js` finds and removes an obstacle, then an overload.

For a live view, run `services/mcp/examples/panels/flying-machine.js` through `exec`. It adds a Studio panel with launch, single steps, reverse, a slime and honey swap, and a push inspector. To record a flight, add `render_gif:"flight.gif"` to `test_flight`.
