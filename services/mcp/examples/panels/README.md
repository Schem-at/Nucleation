# Workspace controls

In the Studio Playground choose **Bus UI** or **Orbit UI**, keep **New schematic** checked and press **Run**. The buttons load [bus.js](bus.js) and [orbit.js](orbit.js) into the editor. Open **Controls** in the top bar. The first example builds eight lever and lamp pairs, and **Reset levers** switches them all off again. The second fits a gradient sphere and splines with slabs and stairs. Both scripts also work through MCP `exec`.

The [Revolve workshop](revolve.js) runs through MCP `exec` or in a new Playground schematic. Pick an engine bell, stage adapter or command module. Change the dimensions, tilt the axis and compare the block counts with and without smooth fitting. The result is capped at both ends. The workshop uses a simplified profile for each example.

The [flagship cruiser](flagship-cruiser.js) and [flagship elevator](flagship-elevator.js) are two slimestone machines to fly from a panel. Both list their adhesion islands and push loads and film a flight with one click. The elevator has a call button for each of its three floors and shows which door bulbs are lit. [flying-machine.js](flying-machine.js) is a smaller engine to experiment with.

## Author a panel

A panel is data plus named server-side actions. Place this in the Playground in a workspace containing a circuit.

```js
return nuc.ui.define({
  id: "clock",
  title: "Circuit clock",
  controls: [
    { id: "ticks", kind: "range", label: "Ticks", min: 1, max: 100, default: 10 }
  ],
  presets: [{ label: "Single tick", values: { ticks: 1 } }],
  actions: [{
    id: "advance", mode: "simulation", label: "Advance",
    code: "const s = nuc.sim.step({ticks: params.ticks}); return {tick:s.tick, idle:s.quiescent};"
  }],
  outputs: [
    { id: "tick", kind: "value", label: "World tick" },
    { id: "idle", kind: "flag", label: "Settled" }
  ]
});
```

Each action is a JavaScript function body. It receives validated `params` and the permitted parts of `nuc`. Return a plain object keyed by output ID. Extra keys are ignored and absent readings display a dash. Capture external data such as pin arrays with `JSON.stringify` when creating the action. The callback runs later in a fresh QuickJS runtime without the defining script's local variables.

Opening a panel, changing a field, applying a preset and resetting the form never run a handler. Actions run on button press or an explicit API invocation. Values you type stay local until submission. A successful build saves the applied values and readouts alongside the geometry. Live simulation readings reflect the last action and can be refreshed with a read action.

## Operations

Use the same arguments with `nuc.ui.*` in JS, `run` or `batch` in MCP, or the flat tools. Discover the full schema with `catalog` for domain `ui`. For example, this MCP `run` argument advances the clock.

```json
{"workspace":"circuit","op":"ui.simulate","args":{"id":"clock","action":"advance","values":{"ticks":4}}}
```

| Operation | Behavior |
| --- | --- |
| `define({id,title,description?,controls?,presets?,actions,outputs?})` | Create or replace one panel. Returns its ID and version. |
| `list({})` | Return `panels` including versions, public form data and optional `last_build`. Omits action source. |
| `get({id})` | Return the editable definition with source. Pass it back to define after editing. |
| `simulate({id,action,values?,version?})` | Execute a simulation action. Returns `outputs`, `tick` and, if it filmed, `film`. |
| `build({id,action,values?,version?})` | Execute a build action. Returns `outputs`, `blocks`, `object` and the new `version`. |
| `remove({id})` | Detach the form. Keep generated geometry. Use `scene.remove` to remove the object separately. |

Clients can send the version from `list` to reject outdated clicks. Refresh after a redefinition or successful rebuild. Omitted values use the declared defaults. Panel definitions participate in workspace checkpoints, session saves, undo and redo. A Minecraft schematic export contains the visible geometry only.

## Fields

Each control needs `id`, `kind`, `label` and `default`. A color accent can be supplied as `color: "#rrggbb"`. Identifiers accept ASCII letters, digits, hyphens and underscores, up to 64 characters.

| Control | Values |
| --- | --- |
| `range` | Number with required `min` and `max` and optional `step`. |
| `number` | Number with optional `min`, `max` and `step`. Numeric steps default to 1, anchored at min or zero. |
| `bits` | Unsigned integer. Set `width` from 1 to 32, default 8. The highest bit appears on the left. |
| `toggle` | Boolean. |
| `select` | String chosen from `options: [{label, value}]` with unique string values. |
| `color` | Six-digit hex string with leading #. |
| `text` | String up to 4096 UTF-8 bytes. A default containing a newline selects a resizable multiline editor. |

Outputs have `id`, `label`, optional `color` and a `kind` of `value` (text, number or boolean), `bits` (same width rules), or `flag` (boolean, 0 or 1). Presets merge the specified subset into the form. A workspace supports 16 panels. Each definition can have up to 64 controls, 64 presets, 64 outputs and 16 actions within 256 KiB.

## Execution and ownership

- **Simulation** uses the selected workspace's live mc-tick instance. It loads automatically if absent or dirty. Actions may call `nuc.sim.load`, `step`, `step_until`, `poke`, `set_bus`, `read`, `read_bus`, `watch` and `wave`, and `nuc.slime.render_flight` once. Tick arguments are limited to 10,000 per call. Simulation steps do not push schematic history. If a later statement fails, previous live steps still took place.
- **Filming** is the only way a panel writes a file. `nuc.slime.render_flight` in an action checks the path and returns it in full; the film is drawn after the action returns, and `ui.simulate` answers with its details under `film`. Files go into `exports/renders` in the server's workfolder, or `nucleation-renders` in the system's temporary folder for a server without one. Give a file name or a relative path. `..`, links and absolute paths outside those two folders are refused.
- **Build** requires a schematic workspace. Each execution starts from an empty local schematic with `nuc.schematic.set_blocks`, `nuc.schematic.fill` and `nuc.building.shape`. Keep shape dimensions and local coordinates within ±64. Use `scene.update` to position the generated object. Successful builds publish up to 500,000 non-air cells as a single undoable scene object named `ui-<id>`. All build buttons on that panel share it. Rebuilding preserves its transform and visibility, restores uncovered base cells, and respects reserved volumes. A failed build leaves the original scene intact.
- **Execution limits** use the code-js feature, a 32 MiB QuickJS heap and a five-second JS interrupt deadline. Native calls can take additional time. Callbacks cannot import files, export data other than a film, edit another workspace or register other panels. Studio renders declarative controls and text with React. It never evaluates callback source in the browser. Only run actions from trusted workspace authors.
