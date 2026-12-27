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
<O >S S  S       upper row: rear observer, forward piston, hull
S  S  <S >O      lower row: hull, backward piston, front observer
```

An update at the rear observer powers `>S`. It pushes the front half forward and lets go. The front half's arrival changes what the front observer sees. That powers `<S`, which pulls the rear half up behind it. The rear observer then sees a change, and the cycle repeats. One cycle takes 10 gt and moves 1 block, so all modules travel at **2 blocks per second**.

An update at the front observer runs the same cycle backward. In `one_way_engine` the forward piston is a plain one, so it only goes forward.

| Module | Blocks | Notes |
| --- | --- | --- |
| `one_way_engine` | 8 | Load 4 of 12 on every stroke |
| `two_way_engine` | 8 | The same with two sticky pistons, so it also flies back |
| `dual_lane_engine` | 16 | A slime and a honey lane. Trigger both: `trigger` and `then` |
| `elevator` | 11 | An engine with a platform, up by default |
| `docking_station` | 10 | A two-way engine between two obsidian docks, `distance` blocks apart (default 8) |
| `observer_starter` | 9 | An engine with a second observer on top, so a change above starts it |
| `payload_extension` | 8 + `count` | An engine with up to 7 blocks of `cargo` |

Every module turns to all six facings. `origin` is the rear block of the lower row, `S` at the bottom left above, and level engines are two blocks high. Lanes stack sideways: add 1 to z when flying east.

A module's triggers place obsidian beside an observer and leave it there. Any other change of that cell works as well.

## Cargo

Attach cargo to a sticky block of either half. It counts toward each stroke that moves that half, so an engine half has 8 spare blocks. `push_preview` gives the exact headroom. For more, add lanes and alternate slime and honey. Lanes of the same kind that touch become one structure and share one limit of 12.

`optimize_adhesion` tries parts of every sticky island, and every second layer of it, in the other kind. It keeps a swap only if the pistons have less to move and the machine flies as well as before. `held_by_two` lists the blocks that two islands touch. Those can still tie two lanes together, and glazed terracotta frees them.

When single swaps do not get every stroke under 12, it colours the whole build at once instead. `waiting` then lists the pistons that cannot move until the segment ahead has gone. `push_preview` weighs the machine as it stands, so it calls a stroke that has to wait blocked. That is not a fault.

## Docks

`solve_docks({direction, distance})` works out both ends of a shuttle for any machine that flies both ways. Give it the machine alone, with `min` and `max` if there is more in the workspace. It returns:

- `blocks`: the obsidian of both docks, for `schematic.set_blocks`. Place it before you fly.
- `out` and `round_trip`: arguments for `test_flight` and `render_flight`. `round_trip` is missing when the trip takes over 5000 gt, but it was still flown.
- `home` and `away`: `stops`, `triggers` and `arrivals` of each dock, to build a circuit from. `watched` means change that cell. `pulse` means power it for two ticks and no longer. `delay` counts from the first trigger. An arrival cell stays empty until the machine is in, so point an observer at it.

It refuses a machine that nothing starts or nothing brings back, such as a `one_way_engine`, and docks whose cells are taken.

## Rescue a jammed hull

Cast a 72-block, two-lane cruiser in slime alone and its lanes weld together: six pistons, and none can move its load. With the hull in the workspace:

```js
const paint = nuc.slime.optimize_adhesion();          // two colours, no block moved
nuc.slime.from_layers({ ir: paint.ir });
const docks = nuc.slime.solve_docks({ direction: "east", distance: 12 });
nuc.schematic.set_blocks({ blocks: docks.blocks });
const trip = nuc.slime.test_flight(docks.round_trip);
// To film it: nuc.slime.render_flight({ ...docks.out, path: "flight.gif" });
return { load: [paint.before.max_load, paint.after.max_load], verdict: trip.verdict, lost: trip.left_behind.length };
```

### With several agents

The analysis calls (`inspect`, `push_preview`, `optimize_adhesion`, `solve_docks`, `test_flight`, `diagnose`, `render_flight`) change nothing, so any number of agents can run them on one workspace. Let one agent write.

| Agent | Calls | Hands on |
| --- | --- | --- |
| Hull | `optimize_adhesion`, then `from_layers({ir})` | The finished hull |
| Docks | `solve_docks`, then `schematic.set_blocks({blocks})` | `out` and `round_trip` |
| Test | `test_flight(round_trip)`, `diagnose` if it fails | The verdict, or the cause for the hull agent |
| Film | `render_flight({...out, path})` | The file |

Pass the arguments on with `nuc.collab.post_note({topic:"docks", author:"docks", body:"docks are in", meta:{out, round_trip}})` and read them with `nuc.collab.list_notes({topic:"docks"})`. Solve the docks again whenever the hull changes: they are exact coordinates.

## Triggers

| `kind` | What happens |
| --- | --- |
| `update` (default) | Places stone in an air cell and removes it 1 gt later, which fires the observer watching that cell |
| `pulse` | Puts a redstone block in an air cell for `ticks` (default 2) |
| `use` | Right click on a lever, button, note block, repeater, trapdoor or gate |
| `set` | Places `state` and leaves it |
| `none` | Nothing. Use with `settle:"placement"` to see what pasting the machine does |

`tick` says when, default 1. `then` holds later triggers. For example, a return after 100 gt is `then:[{...station.reverse[0], tick:100}]`.

`settle:"quiet"`, the default here, starts from a machine at rest. `settle:"placement"` runs the updates of pasting it, which fires every observer once. `sim.load` defaults to `placement`, so a freshly loaded engine moves by itself. Use `sim.load({settle_ticks:0, settle:"quiet"})` for a live flight.

## Reading a flight

- `flying`: it gains distance. `direction` is where it is heading now, `displacement` where it is relative to the start. `clean` means it lost nothing and no piston ever jammed.
- `returning`: it moved and came to rest where it began.
- `oscillating`: it keeps running without getting anywhere.
- `stalled`: it stopped. Ask `diagnose`.
- `split_or_sheared`: part of the machine left the rest behind. `left_behind` lists where each of those blocks started and ended.

`period` is null until the cycle has repeated. Give slow machines more `ticks` (at most 5000). `trajectory:true` adds the bounding box after every move.

## Filming

`render_flight` flies the same flight as `test_flight` with the same arguments and draws it. `yaw`, `pitch` and `zoom` set the camera. `camera` keyframes change them at given ticks, and values in between are interpolated. A key keeps what it leaves out. `pan` moves the view in blocks. `speed:2` plays twice as fast. At most 2000 ticks, and less for a wide machine, because every block needs a mesh in every place it visits: a plain engine can be filmed for 660 ticks, five lanes for 300.

### From a panel button

A `simulation` action may call `nuc.slime.render_flight` once. The flagship panels do, behind **Render flight GIF**:

```js
const { path } = nuc.slime.render_flight({ path: params.film, ticks: 130, trigger });
return { status: "filmed", film: path };
```

- The call checks the path and returns it in full. The film is drawn after the action has returned, from the workspace's build and not from the live simulation. `ui.simulate` answers when it is finished, with the details under `film`, or with the error.
- A panel writes only into the render folder: `exports/renders` in the server's workfolder, or `nucleation-renders` in the system's temporary folder for a server without one. Give a file name or a relative path. `..`, links and absolute paths outside those two folders are refused.
- A film of the same name is replaced.

Called directly, `slime.render_flight` writes to any path the server can.

| Panel | What it films |
| --- | --- |
| `flagship-cruiser.js` | The launch from the home pier. "Ticks to film" sets how much of it |
| `flagship-elevator.js` | A ride from the ground floor up to floor 1 or 2 |

## Live flights

A live machine may cruise as far as it likes: the simulated world grows with it. `sim.poke` `set_block` takes any block, also one that was not in the build.

## Limits

`slime.inspect` and `slime.from_layers` cover up to 100,000 cells per call. In a large world pass `min` and `max` around one machine to `inspect`, `push_preview`, `test_flight`, `diagnose`, `optimize_adhesion`, `solve_docks` and `render_flight`.
