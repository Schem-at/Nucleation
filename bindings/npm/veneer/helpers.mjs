/** Everyday schematic chores as plain JS values.
 *
 *   import { Schematic } from "nucleation";
 *   import { block, blockCounts, fill, iterBlocks, toBytes } from "nucleation/helpers";
 *
 *   const s = Schematic.create("hut");
 *   fill(s, [0, 0, 0], [4, 0, 4], "minecraft:oak_planks");
 *   s.setBlock(2, 1, 4, block("oak_door", { facing: "south", half: "lower" }));
 *   blockCounts(s);                       // { "minecraft:oak_planks": 25, ... }
 *   for (const b of iterBlocks(s)) console.log(b.x, b.y, b.z, b.name);
 *   const file = toBytes(s, "litematic"); // Uint8Array
 *
 * Mirrors `bindings/python/nucleation/helpers.py`. Imports nothing, so it is
 * safe to load before the wasm core or in a worker.
 */

/** A block string from a name and its state. */
export function block(name, properties = {}) {
  const id = name.split("[", 1)[0].includes(":") ? name : `minecraft:${name}`;
  const state = Object.entries(properties);
  if (state.length === 0) return id;
  if (/[[{]/.test(id)) {
    throw new Error(`${JSON.stringify(name)} already has a state; give it one way or the other`);
  }
  return `${id}[${state.map(([key, value]) => `${key}=${value}`).join(",")}]`;
}

/** How many of each block there are, by id, most common first. No air. */
export function blockCounts(schematic) {
  const counts = Object.entries(JSON.parse(schematic.countBlocksJson()));
  return Object.fromEntries(counts.sort(([a, n], [b, m]) => m - n || (a < b ? -1 : 1)));
}

/** Every block except air, in one region or (by default) all of them. */
export function* iterBlocks(schematic, region = null) {
  const raw = region === null
    ? schematic.getNonAirBlocksJson()
    : schematic.getRegionNonAirBlocksJson(region);
  for (const { x, y, z, name, properties } of JSON.parse(raw)) {
    // The core writes the state as a list of pairs.
    yield { x, y, z, name, properties: Object.fromEntries(properties ?? []) };
  }
}

function position(value, what) {
  if (!Array.isArray(value) || value.length !== 3 || !value.every(Number.isInteger)) {
    throw new TypeError(`${what} must be three integers [x, y, z], not ${JSON.stringify(value)}`);
  }
  return value;
}

/** Fill the box between two corners, both included; -> its volume. */
export function fill(schematic, start, end, blockString) {
  const name = block(blockString);
  const a = position(start, "start"), b = position(end, "end");
  const low = a.map((v, i) => Math.min(v, b[i]));
  const high = a.map((v, i) => Math.max(v, b[i]));
  if (/[[{]/.test(name)) {
    // `fillCuboid` takes "oak_log[axis=x]" for the name of a block. One call
    // per layer, so a big box does not become one huge list.
    for (let y = low[1]; y <= high[1]; y++) {
      const layer = [];
      for (let z = low[2]; z <= high[2]; z++) {
        for (let x = low[0]; x <= high[0]; x++) layer.push(x, y, z);
      }
      schematic.setBlocks(layer, name);
    }
  } else {
    schematic.fillCuboid(...low, ...high, name);
  }
  return low.reduce((volume, v, i) => volume * (high[i] - v + 1), 1);
}

const FORMATS = {
  __proto__: null, // so "toString" is not a format
  litematic: "litematic",
  schem: "schematic",
  schematic: "schematic",
  mcstructure: "mcstructure",
  nbt: "structure_nbt",
  structure_nbt: "structure_nbt",
  snbt: "structure_snbt",
  structure_snbt: "structure_snbt",
  snapshot: "snapshot",
};

/** The schematic as a file's contents, for downloads, uploads and `fs`. */
export function toBytes(schematic, format = "litematic") {
  const name = FORMATS[String(format).toLowerCase().replace(/^\./, "")];
  if (!name) {
    throw new Error(`unknown format ${JSON.stringify(format)}; use one of `
      + Object.keys(FORMATS).join(", "));
  }
  const binary = atob(schematic.saveAsB64(name, "", ""));
  return Uint8Array.from(binary, (c) => c.charCodeAt(0));
}

const MEANINGS = {
  NullArgument: "a required argument was missing",
  InvalidArgument: "an argument has a value this call cannot use",
  Parse: "the input is malformed or not in the expected format",
  Serialize: "could not be written in the requested format",
  Io: "could not read or write the file; check the path and permissions",
  Lock: "an internal lock is unusable after an earlier crash",
  Store: "the storage backend refused the operation",
  Mesh: "could not build the mesh",
  Render: "could not render",
  Simulation: "the simulation could not run",
  AlreadyConsumed: "this object was already used up by an earlier call; create a new one",
  NotFound: "nothing exists at that position or under that name",
  Generation: "could not generate the world",
};

/** Which `NucleationError` a caught error is, or `null` for any other error. */
export function errorCode(error) {
  const code = error?.cause?.value;
  return Object.hasOwn(MEANINGS, code ?? "") ? code : null;
}

const explained = new WeakMap(); // error -> its message, so asking twice agrees
let lastDetail = "";

/** A sentence for people, from anything caught around a Nucleation call. */
export function errorMessage(error) {
  const code = errorCode(error);
  if (code === null) return error instanceof Error ? error.message : String(error);
  if (!explained.has(error)) {
    // The engine keeps the last failure's explanation, and most calls neither
    // set nor clear it, so it may belong to an earlier failure. Only use text
    // not seen before: a missing explanation beats a wrong one.
    const detail = error.cause.detail?.() ?? "";
    explained.set(error, `${code}: ${detail && detail !== lastDetail ? detail : MEANINGS[code]}`);
    lastDetail = detail;
  }
  return explained.get(error);
}
