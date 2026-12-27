/** The engine, off the page's own thread: a big build meshes for half a minute,
    and the picture has to keep turning meanwhile.

    One request at a time, `{ id, call, args }`, answered by `{ id, value }` or
    `{ id, error, crashed }`. `mesh` also posts `{ id, part, images, done, total }`
    as each part is finished, with only the images no earlier part had, and its
    value is the names of the blocks that could not be drawn. */

import { fillIn, undrawn } from './looks.js';

/** Blocks along each side of a chunk. Larger ones take over a second each to
    mesh; smaller ones mean more to draw. */
const CHUNK = 32;

let engine, pack, schematic;
/** Every block that is not air: [x, y, z, state] for each, and what the states are. */
let cells, palette;

const calls = {
  async load(url) {
    const module = await import(url);
    if (!module.MeshResult || !module.ResourcePack) throw new Error('This engine was built without the meshing feature.');
    engine = module;
    // Drawn by the engine itself, so a schematic is all anyone needs to start.
    pack ??= engine.ResourcePack.builtinProcedural();
  },
  pack(bytes) {
    // Blocks the pack leaves out still get a built-in look.
    pack = engine.ResourcePack.fromBytesWithFallback(bytes);
    return { states: pack.blockstateCount(), models: pack.modelCount(), textures: pack.textureCount() };
  },
  schematic(bytes) {
    const next = engine.Schematic.fromData(bytes), read = unpack(next), { x, y, z } = next.dimensions();
    schematic = next;
    [cells, palette] = read;
    const found = display();
    return { size: [x, y, z], blocks: next.blockCount(), bounds: extent().map(drawn), display: found && { ...found, low: drawn(found.low), high: drawn(found.high) } };
  },
  mesh,
};

addEventListener('message', async ({ data: { id, call, args } }) => {
  try {
    postMessage({ id, value: await calls[call](...args, (update, transfer) => postMessage({ id, ...update }, transfer)) });
  } catch (e) {
    // A trap leaves the engine's memory in an unknown state. Whoever is asking has to start another.
    postMessage({ id, error: String(e?.message ?? e).replace(/^Error:\s*/, ''), engine: /NucleationError/.test(e), crashed: e instanceof WebAssembly.RuntimeError });
  }
});

function fromBase64(text) {
  const binary = atob(text), bytes = new Uint8Array(binary.length);
  for (let i = 0; i < binary.length; i++) bytes[i] = binary.charCodeAt(i);
  return bytes;
}

// ---- what is in the build --------------------------------------------------

function unpack(from) {
  const bytes = fromBase64(from.nonAirBlocksPackedB64());
  if (!bytes.length) throw new Error('This schematic has too many different blocks.');
  const view = new DataView(bytes.buffer), count = view.getUint32(0, true), out = new Int32Array(count * 4);
  let at = 4;
  for (let i = 0; i < count * 4; i += 4, at += 14) {
    out[i] = view.getInt32(at, true); out[i + 1] = view.getInt32(at + 4, true); out[i + 2] = view.getInt32(at + 8, true);
    out[i + 3] = view.getUint16(at + 12, true);
  }
  return [out, JSON.parse(new TextDecoder().decode(bytes.subarray(at + 4)))];
}

/** Where the engine draws the low corner of a cell: its blocks are centred on whole coordinates. */
const drawn = (corner) => corner.map((v) => v - 0.5);

/** The box around every block, as [low corner, high corner]. */
function extent() {
  const low = [Infinity, Infinity, Infinity], high = [-Infinity, -Infinity, -Infinity];
  for (let i = 0; i < cells.length; i += 4) for (let a = 0; a < 3; a++) {
    low[a] = Math.min(low[a], cells[i + a]);
    high[a] = Math.max(high[a], cells[i + a] + 1);
  }
  return cells.length ? [low, high] : [[0, 0, 0], [1, 1, 1]];
}

/** Fewer lamps in one plane than this are indicators, not a picture. */
const DISPLAY_FROM = 9;
/** The build's display: the plane with the most lamps showing on one side, as
    its box and which way it faces. Null when there is none. */
function display() {
  const lamp = palette.map((name) => /redstone_lamp|copper_bulb/.test(name));
  if (!lamp.includes(true)) return null;
  const [low, high] = extent(), wide = high[0] - low[0] + 2, deep = high[2] - low[2] + 2;
  const key = (x, y, z) => ((y - low[1] + 1) * deep + z - low[2] + 1) * wide + x - low[0] + 1;
  const filled = new Set();
  for (let i = 0; i < cells.length; i += 4) filled.add(key(cells[i], cells[i + 1], cells[i + 2]));
  // In order of preference where two sides show as many: the south first, which is the front everywhere else.
  const sides = [[2, 1], [2, -1], [0, 1], [0, -1], [1, 1], [1, -1]], planes = new Map();
  for (let i = 0; i < cells.length; i += 4) {
    if (!lamp[cells[i + 3]]) continue;
    const at = [cells[i], cells[i + 1], cells[i + 2]];
    sides.forEach(([axis, way], side) => {
      const beside = at.slice();
      beside[axis] += way;
      if (filled.has(key(...beside))) return;
      const name = `${side} ${at[axis]}`;
      if (!planes.has(name)) planes.set(name, { side, axis, way, lamps: 0, low: at.slice(), high: at.map((v) => v + 1) });
      const plane = planes.get(name);
      plane.lamps++;
      for (let a = 0; a < 3; a++) { plane.low[a] = Math.min(plane.low[a], at[a]); plane.high[a] = Math.max(plane.high[a], at[a] + 1); }
    });
  }
  const best = [...planes.values()].sort((a, b) => b.lamps - a.lamps || a.side - b.side)[0];
  if (!best || best.lamps < DISPLAY_FROM) return null;
  const { axis, way, low: from, high: to } = best;
  if (way > 0) from[axis] = to[axis]; else to[axis] = from[axis];
  return { low: from, high: to, axis, way };
}

// ---- meshing ---------------------------------------------------------------

async function mesh({ mode, culling, occlusion, strength, biome }, post) {
  const config = engine.MeshConfig.create();
  config.setCullHiddenFaces(culling);
  config.setAmbientOcclusion(occlusion);
  config.setAoIntensity(strength);
  if (biome) config.setBiome(biome);

  fillIn(pack, palette);
  const jobs = mode === 'chunk' ? chunks(config) : mode === 'region' ? regions(config)
    : [{ label: '', make: () => geometry(engine.MeshResult.create(schematic, pack, config)) }];
  const images = [];
  post({ part: null, images: [], done: 0, total: jobs.length });
  for (const [i, { label, make }] of jobs.entries()) {
    const made = make(), known = images.length;
    // Chunks share one atlas, which may be the largest thing here.
    const places = made.images.map((image) => {
      const at = images.findIndex((other) => same(other.bytes, image.bytes));
      return at < 0 ? images.push(image) - 1 : at;
    });
    for (const { material } of made.pieces) material.image = places[material.image] ?? null;
    post({ part: made.pieces.length ? { label, pieces: made.pieces } : null, images: images.slice(known), done: i + 1, total: jobs.length },
      made.pieces.flatMap((p) => [p.position, p.normal, p.uv, p.color, p.index].map((a) => a.buffer)));
    // Lets the engine objects of this part be collected before the next one needs the room.
    await new Promise((next) => setTimeout(next));
  }
  return undrawn(engine, pack, palette);
}

const same = (a, b) => a.length === b.length && a.every((byte, i) => byte === b[i]);

function regions(config) {
  const result = engine.MultiMeshResult.create(schematic, pack, config);
  return JSON.parse(result.regionNamesJson()).sort((a, b) => a.localeCompare(b))
    .map((name) => ({ label: name || 'Unnamed region', make: () => geometry(result.getMesh(name)) }));
}

/** Each chunk is meshed with the blocks one step around it, so that the engine
    hides and shades its edges as it would in one piece, and then keeps only
    the faces of its own blocks. Together they are the one mesh, seamlessly. */
function chunks(config) {
  const found = new Map();
  for (let i = 0; i < cells.length; i += 4) {
    const at = [0, 1, 2].map((a) => Math.floor(cells[i + a] / CHUNK)), key = at.join();
    if (!found.has(key)) found.set(key, at);
  }
  // The engine would leave out blocks enclosed on all sides before it hides
  // faces, and their neighbours then get faces towards the gap.
  config.setCullOccludedBlocks(false);
  const atlas = engine.TextureAtlas.buildGlobal(schematic, pack, config);
  // Those towards the opening view first: the build takes shape from the outside.
  return [...found.values()].sort((a, b) => (b[1] + b[2] - b[0]) - (a[1] + a[2] - a[0])).map((at) => ({
    label: `Chunk ${at.join(', ')}`,
    make() {
      const low = at.map((v) => v * CHUNK), high = low.map((v) => v + CHUNK), piece = engine.Schematic.create('chunk');
      // Moved to the origin, where one engine chunk is sure to hold it all.
      piece.stampBox(schematic, ...low.map((v) => v - 1), ...high, 0, 0, 0, '[]');
      const result = engine.ChunkMeshResult.createWithAtlas(piece, pack, config, CHUNK * 2, atlas);
      if (!result.chunkCount()) return { pieces: [], images: [] };
      return geometry(result.getMesh(0, 0, 0), low.map((v) => v - 1), [low, high].map(drawn));
    },
  }));
}

/** The engine's GLB taken apart into arrays for the GPU: one piece per
    material, moved by `offset`, leaving out faces of blocks outside `keep`. */
function geometry(result, offset = [0, 0, 0], keep = null) {
  if (!result.triangleCount()) return { pieces: [], images: [] };
  const packed = result.toGlbBytes(), glb = new Uint8Array(packed.len());
  packed.copyInto(0, glb);
  const view = new DataView(glb.buffer), text = view.getUint32(12, true);
  const json = JSON.parse(new TextDecoder().decode(glb.subarray(20, 20 + text))), start = 28 + text;
  const TYPES = { 5120: Int8Array, 5121: Uint8Array, 5122: Int16Array, 5123: Uint16Array, 5125: Uint32Array, 5126: Float32Array };
  const WIDTH = { SCALAR: 1, VEC2: 2, VEC3: 3, VEC4: 4 };
  const read = (index) => {
    const { bufferView, byteOffset = 0, componentType, count, type } = json.accessors[index], from = json.bufferViews[bufferView];
    const Type = TYPES[componentType], at = start + (from.byteOffset ?? 0) + byteOffset, length = count * WIDTH[type] * Type.BYTES_PER_ELEMENT;
    // Copied, so that it is aligned whatever its place in the file.
    return new Type(glb.slice(at, at + length).buffer);
  };
  const images = (json.images ?? []).map((image) => {
    const { byteOffset = 0, byteLength } = json.bufferViews[image.bufferView];
    return { type: image.mimeType, bytes: glb.slice(start + byteOffset, start + byteOffset + byteLength) };
  });
  const pieces = [];
  for (const { mesh: index, scale = [1, 1, 1], translation = [0, 0, 0] } of json.nodes) {
    if (index === undefined) continue;
    const move = translation.map((v, a) => v + offset[a]);
    for (const { attributes, indices, material } of json.meshes[index].primitives) {
      const made = trimmed({ position: read(attributes.POSITION), normal: read(attributes.NORMAL), uv: read(attributes.TEXCOORD_0), color: read(attributes.COLOR_0), index: read(indices) }, scale, move, keep);
      if (!made.index.length) continue;
      const { alphaMode = 'OPAQUE', alphaCutoff = 0.5, doubleSided = false, pbrMetallicRoughness } = json.materials[material];
      const image = json.textures?.[pbrMetallicRoughness?.baseColorTexture?.index]?.source ?? null;
      pieces.push({ ...made, scale, move, material: { alphaMode, alphaCutoff, doubleSided, image } });
    }
  }
  return { pieces, images };
}

/** Padded to four bytes a vertex attribute, which is what a GPU reads without
    unpacking, and down to the vertices whose faces stay. */
function trimmed({ position, normal, uv, color, index }, scale, move, keep) {
  const count = position.length / 3, place = new Uint32Array(count).fill(count), kept = new Uint32Array(index.length);
  let vertices = 0, corners = 0;
  for (let i = 0; i < index.length; i += 3) {
    if (keep) {
      let mine = true;
      for (let a = 0; mine && a < 3; a++) {
        // Just behind the middle of the face is inside the block it belongs to.
        const middle = (position[index[i] * 3 + a] + position[index[i + 1] * 3 + a] + position[index[i + 2] * 3 + a]) / 3 * scale[a] + move[a];
        const inside = middle - Math.sign(Math.round(normal[index[i] * 3 + a] / 127)) * 0.01;
        mine = inside >= keep[0][a] && inside < keep[1][a];
      }
      if (!mine) continue;
    }
    for (let k = 0; k < 3; k++) {
      const v = index[i + k];
      if (place[v] === count) place[v] = vertices++;
      kept[corners++] = place[v];
    }
  }
  const out = {
    position: new position.constructor(vertices * 4), normal: new Int8Array(vertices * 4), uv: new Float32Array(vertices * 2),
    color: new color.constructor(vertices * 4), index: vertices > 65535 ? kept.slice(0, corners) : Uint16Array.from(kept.subarray(0, corners)),
  };
  for (let v = 0; v < count; v++) {
    const to = place[v];
    if (to === count) continue;
    for (let a = 0; a < 3; a++) { out.position[to * 4 + a] = position[v * 3 + a]; out.normal[to * 4 + a] = normal[v * 3 + a]; }
    out.uv[to * 2] = uv[v * 2]; out.uv[to * 2 + 1] = uv[v * 2 + 1];
    for (let a = 0; a < 4; a++) out.color[to * 4 + a] = color[v * 4 + a];
  }
  return out;
}
