# nucleation

A high-performance Minecraft schematic engine, compiled to WebAssembly from Rust. Parse, edit,
diff, fingerprint, and generate schematics in Node or the browser.

This package ships generated ESM bindings (with TypeScript typings) plus the WASM binary. It
requires Node 18+ or a bundler; no native dependencies.

<table>
<tr>
<td width="50%" align="center"><img src="https://raw.githubusercontent.com/Schem-at/Nucleation/master/docs/media/gallery-gyroid.png" alt="A gyroid lattice in rainbow blocks"></td>
<td width="50%" align="center"><img src="https://raw.githubusercontent.com/Schem-at/Nucleation/master/docs/media/diff-engine.png" alt="A cottage before and after an edit, with the difference"></td>
</tr>
<tr>
<td align="center"><sub>Procedural geometry</sub></td>
<td align="center"><sub>Structural diffs</sub></td>
</tr>
</table>

## Install

```bash
npm install nucleation
```

## Quick start

```javascript
import { Schematic } from "nucleation";

const schematic = Schematic.create("demo");
schematic.setBlock(1, 2, 3, "minecraft:stone");
console.log(schematic.getBlockName(1, 2, 3)); // "minecraft:stone"

// Binary payloads cross the WASM boundary base64-encoded
const b64 = schematic.toLitematicB64();
const bytes = Uint8Array.from(atob(b64), (c) => c.charCodeAt(0));
const loaded = Schematic.fromLitematic(bytes);
```

## Cookbooks

Short scripts that run as they are, straight after `npm install nucleation`:

| Script | What it does |
|---|---|
| [`flying-machine.mjs`](https://github.com/Schem-at/Nucleation/blob/master/bindings/npm/examples/flying-machine.mjs) | Builds a slime flying machine, flies it ten blocks in the simulator, checks that all of it arrived, saves a `.schem` |
| [`lamp-island.mjs`](https://github.com/Schem-at/Nucleation/blob/master/bindings/npm/examples/lamp-island.mjs) | Shapes and paints a floating island, wires a row of lamps, simulates them, saves a `.schem`, renders a GIF with the `nucleation` command line |

## What is included

The published WASM contains the core feature set: schematic editing, all schematic formats,
world import (from zip) and export, the schematic builder, the procedural building tool,
definition regions, diff and fingerprinting, autostack, NBT helpers, SDF sampling, the
in-memory store, redstone simulation (`TickSimulation`), mesh generation, and voxelization.

Bus routing (`nucleation/design`) is not compiled into the published binary. To use it, or to
leave out what you do not need, assemble the package yourself from the
[repository](https://github.com/Schem-at/Nucleation):

```bash
NUCLEATION_WASM_FEATURES=bridge,mc-tick,routing,legacy-upgrade tools/package-npm.sh dist/npm-eda
```

Keep `legacy-upgrade` if you simulate schematics loaded from files: without it, those saved
with an old or missing data version lose their block states.

GPU rendering and embedded scripting are native-only.

## Documentation

- [JavaScript API reference](https://github.com/Schem-at/Nucleation/blob/master/docs/javascript/README.md)
- [Feature guides](https://github.com/Schem-at/Nucleation/tree/master/docs/features)

## License

MIT

### Renderer-only WebAssembly

`import { Schematic } from "nucleation/renderer"` loads the bridge-only WASM build
for schematic viewing and editing. Simulation, meshing and voxelization remain
available from the main `nucleation` entry point. Each entry owns a separate WASM
instance; import only the entry needed by a worker.

Use `renderRegionsJson()` for region bounds and palettes, then
`regionBlockIndices(name, start, count)` for owned `Uint32Array` windows of any
size (shorter at the end of the region). Indices use x-fastest, then z, then y order. Call `clearContents()`
when done to release schematic storage immediately.
