/**
 * Ergonomic, kid-friendly AND pro-capable scripting facade for Nucleation.
 *
 * Provides two things from one cohesive surface:
 *   1. `createNucleationScriptBridge(nuc, options)` — host-side handle store with
 *      automatic 4,096-block write-batching (`prepareBlock` + `setBlocksRaw`),
 *      short block-name normalization (`"stone"` -> `"minecraft:stone"`),
 *      `Grid2D`, `Palette.quantizeRgbaToSchematic`, `Field`, `VoxelPipeline`,
 *      `Schematic.fillExpr`, `TickSimulation`, and optional `preview`/`ask` hooks.
 *   2. `SCRIPT_PRELUDE` — pure-JS class wrappers (`Build`, `Grid`, `Field`,
 *      `Material`, `Palette`, `Sim`, `preview`, `ask`) that compile inside
 *      Psychoscript and survive `program.suspend()` -> `toBytes()` -> `resume()`!
 *
 * Works identically in browsers, Bun, and Node with zero ambient I/O.
 */

// Note: do NOT statically import `../index.mjs` at top level — that pulls top-level
// `await WebAssembly.instantiateStreaming(...)` into module Web Workers before
// `self.onmessage` attaches and causes duplicate WASM instances. Pass `{ nuc }` to
// `new NucleationScriptSession({ nuc })` from your lazy `await import("nucleation")`.

// `helpers.mjs` imports nothing, so it is fine.
import { fill } from "./helpers.mjs";

const BATCH_FLUSH_THRESHOLD = 4096;

/** Normalize `"stone"` or `"repeater[delay=2]"` -> `"minecraft:..."`, preserving explicit namespaces. */
export function normalizeBlockId(name) {
  const s = String(name ?? "").trim();
  if (!s) return "minecraft:air";
  const bracket = s.indexOf("[");
  const head = bracket >= 0 ? s.slice(0, bracket) : s;
  if (head.includes(":")) return s;
  return `minecraft:${s}`;
}

function hexToRgb(hex) {
  const s = String(hex || "#ffffff").replace("#", "");
  return [
    parseInt(s.slice(0, 2), 16) || 0,
    parseInt(s.slice(2, 4), 16) || 0,
    parseInt(s.slice(4, 6), 16) || 0,
  ];
}

function normalizeBiomeRules(rules) {
  return (rules || []).map((r) => ({
    ...r,
    surface: normalizeBlockId(r.surface ?? "grass_block"),
    ...(r.subsurface ? { subsurface: normalizeBlockId(r.subsurface) } : {}),
    ...(r.deep ? { deep: normalizeBlockId(r.deep) } : {}),
    ...(r.underwater_floor ? { underwater_floor: normalizeBlockId(r.underwater_floor) } : {}),
  }));
}

/**
 * Pure-JS prelude injected ahead of user scripts inside Psychoscript.
 * Every class wraps only an opaque handle string, so instances survive
 * `program.suspend()` -> `toBytes()` -> `runtime.resume(fromBytes())` cleanly!
 */
export const SCRIPT_PRELUDE = `
class Build {
  constructor(id) { this.id = id; }
  static create(name = "build") { return new Build(__nuc.buildCreate(name)); }
  set(x, y, z, block) { __nuc.buildSet(this.id, x, y, z, block); return this; }
  get(x, y, z) { return __nuc.buildGet(this.id, x, y, z); }
  box(x1, y1, z1, x2, y2, z2, block) { __nuc.buildBox(this.id, x1, y1, z1, x2, y2, z2, block); return this; }
  hollowBox(x1, y1, z1, x2, y2, z2, block) { __nuc.buildHollowBox(this.id, x1, y1, z1, x2, y2, z2, block); return this; }
  walls(x1, y1, z1, x2, y2, z2, block) { __nuc.buildWalls(this.id, x1, y1, z1, x2, y2, z2, block); return this; }
  sphere(cx, cy, cz, r, block) { __nuc.buildSphere(this.id, cx, cy, cz, r, block); return this; }
  line(x1, y1, z1, x2, y2, z2, block) { __nuc.buildLine(this.id, x1, y1, z1, x2, y2, z2, block); return this; }
  paste(other, dx = 0, dy = 0, dz = 0, opts = {}) {
    const oid = other instanceof Build ? other.id : String(other);
    __nuc.buildPaste(this.id, oid, dx, dy, dz, opts.skipAir !== false);
    return this;
  }
  fillExpr(bounds, expr, palette) {
    return __nuc.buildFillExpr(this.id, bounds, expr, palette);
  }
  replace(mapping) { return __nuc.buildReplace(this.id, mapping); }
  counts(includeAir = false) { return __nuc.buildCounts(this.id, includeAir); }
  blockCount() { return __nuc.buildBlockCount(this.id); }
  rotateY(deg = 90) { __nuc.buildRotateY(this.id, deg); return this; }
  flipX() { __nuc.buildFlipX(this.id); return this; }
  flipZ() { __nuc.buildFlipZ(this.id); return this; }
  translate(dx, dy, dz) { __nuc.buildTranslate(this.id, dx, dy, dz); return this; }
  preview(label = "Build") { return __nuc.preview(this.id, label); }
}

class Grid {
  constructor(id) { this.id = id; }
  static create(width, height, fill = 0) { return new Grid(__nuc.gridCreate(width, height, fill)); }
  static fromField(field, width, height, opts = {}) {
    const fid = field instanceof Field ? field.id : String(field);
    return new Grid(__nuc.gridFromField(fid, width, height, opts));
  }
  get width() { return __nuc.gridWidth(this.id); }
  get height() { return __nuc.gridHeight(this.id); }
  get(x, z) { return __nuc.gridGet(this.id, x, z); }
  set(x, z, value) { __nuc.gridSet(this.id, x, z, value); return this; }
  normalize() { return new Grid(__nuc.gridNormalize(this.id)); }
  clamp(lo, hi) { return new Grid(__nuc.gridClamp(this.id, lo, hi)); }
  scaleOffset(mul, add = 0) { return new Grid(__nuc.gridScaleOffset(this.id, mul, add)); }
  terrace(steps) { return new Grid(__nuc.gridTerrace(this.id, steps)); }
  blur(radius = 1) { return new Grid(__nuc.gridBlur(this.id, radius)); }
  erode(iterations = 16, talus = 0.04, rate = 0.25) {
    return new Grid(__nuc.gridErode(this.id, iterations, talus, rate));
  }
  add(other) { return new Grid(__nuc.gridCombine(this.id, other.id, "add")); }
  sub(other) { return new Grid(__nuc.gridCombine(this.id, other.id, "sub")); }
  mul(other) { return new Grid(__nuc.gridCombine(this.id, other.id, "mul")); }
  min(other) { return new Grid(__nuc.gridCombine(this.id, other.id, "min")); }
  max(other) { return new Grid(__nuc.gridCombine(this.id, other.id, "max")); }
  lerp(other, t = 0.5) { return new Grid(__nuc.gridCombine(this.id, other.id, "lerp", t)); }
  toHeightmap(opts = {}) { return new Build(__nuc.gridToHeightmap(this.id, opts)); }
  toBiomes(moisture, opts = {}) {
    const mid = moisture instanceof Grid ? moisture.id : String(moisture);
    return new Build(__nuc.gridToBiomes(this.id, mid, opts));
  }
}

class Field {
  constructor(id) { this.id = id; }
  static sphere(r) { return new Field(__nuc.fieldSphere(r)); }
  static box(hx, hy, hz, round = 0) { return new Field(__nuc.fieldBox(hx, hy, hz, round)); }
  static ellipsoid(rx, ry, rz) { return new Field(__nuc.fieldEllipsoid(rx, ry, rz)); }
  static cylinder(r, halfH) { return new Field(__nuc.fieldCylinder(r, halfH)); }
  static torus(majorR, minorR) { return new Field(__nuc.fieldTorus(majorR, minorR)); }
  static perlin2(freq = 0.05, seed = 42, octaves = 4) { return new Field(__nuc.fieldPerlin2(freq, seed, octaves)); }
  static perlin3(freq = 0.08, seed = 42, octaves = 4) { return new Field(__nuc.fieldPerlin3(freq, seed, octaves)); }
  static expr(source, bounds) { return new Field(__nuc.fieldExpr(source, bounds)); }
  translate(dx, dy, dz) { return new Field(__nuc.fieldTranslate(this.id, dx, dy, dz)); }
  rotate(rx, ry, rz) { return new Field(__nuc.fieldRotate(this.id, rx, ry, rz)); }
  scale(s) { return new Field(__nuc.fieldScale(this.id, s)); }
  shell(thickness) { return new Field(__nuc.fieldShell(this.id, thickness)); }
  addConst(v) { return new Field(__nuc.fieldAddConst(this.id, v)); }
  displace(noise, amp = 1.0) { return new Field(__nuc.fieldDisplace(this.id, noise.id, amp)); }
  union(other) { return new Field(__nuc.fieldUnion(this.id, other.id)); }
  smoothUnion(other, k = 2.0) { return new Field(__nuc.fieldSmoothUnion(this.id, other.id, k)); }
  subtract(other) { return new Field(__nuc.fieldSubtract(this.id, other.id)); }
  intersect(other) { return new Field(__nuc.fieldIntersect(this.id, other.id)); }
  tag(id) { return new Field(__nuc.fieldTag(this.id, id)); }
  voxelize(material, opts = {}) {
    const mid = material instanceof Material ? material.id : __nuc.matSolid(String(material || "stone"));
    return new Build(__nuc.voxelize(this.id, mid, opts));
  }
}

class Material {
  constructor(id) { this.id = id; }
  static solid(block) { return new Material(__nuc.matSolid(block)); }
  static weighted(blocks, weights, seed = 17) { return new Material(__nuc.matWeighted(blocks, weights, seed)); }
  static oklabGradient(colorA, colorB, opts = {}) { return new Material(__nuc.matOklabGradient(colorA, colorB, opts)); }
  static islandTerrain() { return new Material(__nuc.matIslandTerrain()); }
  static byTag(cases, blendSeam = true) {
    const mapped = {};
    for (const k of Object.keys(cases || {})) {
      mapped[k] = cases[k] instanceof Material ? cases[k].id : __nuc.matSolid(String(cases[k]));
    }
    return new Material(__nuc.matTagMatcher(mapped, blendSeam));
  }
}

class Palette {
  constructor(id) { this.id = id; }
  static all() { return new Palette(__nuc.palPreset("all")); }
  static concrete() { return new Palette(__nuc.palPreset("concrete")); }
  static wool() { return new Palette(__nuc.palPreset("wool")); }
  static terracotta() { return new Palette(__nuc.palPreset("terracotta")); }
  static wood() { return new Palette(__nuc.palPreset("wood")); }
  static grayscale() { return new Palette(__nuc.palPreset("grayscale")); }
  static fromBlocks(blocks) { return new Palette(__nuc.palFromBlocks(blocks)); }
  closest(r, g, b) { return __nuc.palClosest(this.id, r, g, b); }
  imageToSchematic(rgba, width, height, opts = {}) {
    return new Build(__nuc.palImageToSchematic(this.id, rgba, width, height, opts));
  }
}

class Sim {
  constructor(id) { this.id = id; }
  static from(build, settle = "in-world") {
    const bid = build instanceof Build ? build.id : String(build);
    return new Sim(__nuc.simCreate(bid, settle));
  }
  use(x, y, z) { __nuc.simUse(this.id, x, y, z); return this; }
  place(x, y, z, state) { return __nuc.simPlace(this.id, x, y, z, state); }
  step(ticks = 1) { return __nuc.simStep(this.id, ticks); }
  settle(budget = 120) { return __nuc.simSettle(this.id, budget); }
  get(x, y, z) { return __nuc.simGet(this.id, x, y, z); }
  bake(name = "sim_snapshot") { return new Build(__nuc.simBake(this.id, name)); }
}

const world = { create: (name = "build") => Build.create(name) };
function preview(build, label = "Preview") {
  const bid = build instanceof Build ? build.id : String(build);
  return __nuc.preview(bid, label);
}
function ask(prompt, options = ["Continue"]) {
  return __nuc.ask(prompt, options);
}
`;

/**
 * Host-side session holding Nucleation WASM handles + per-schematic auto-batch buffers.
 */
export class NucleationScriptSession {
  constructor(options = {}) {
    this.nuc = options.nuc || null;
    this.onPreview = options.onPreview || null;
    this.onAsk = options.onAsk || null;
    this.onTrace = options.onTrace || null;
    this.nextId = 1;

    this.schematics = new Map(); // id -> { schem, prepared: Map<string, number>, batch: number[] }
    this.grids = new Map();
    this.fields = new Map();
    this.materials = new Map();
    this.palettes = new Map();
    this.sims = new Map();
  }

  _alloc(map, prefix, value) {
    const id = `${prefix}_${this.nextId++}`;
    map.set(id, value);
    return id;
  }

  registerSchematic(schem, options = {}) {
    return this._alloc(this.schematics, "sch", {
      schem,
      prepared: new Map(),
      batch: [],
      shared: Boolean(options && options.shared),
    });
  }

  /**
   * Mark a schematic handle as shared (copy-on-write). Read-only consumers pay
   * zero clone cost; the first mutating operation lazily deep-clones the
   * underlying Rust Schematic before writing.
   */
  markSchematicShared(id) {
    const entry = this.getSchematicEntry(id);
    this.flushSchematic(id);
    entry.shared = true;
  }

  /** Lazily detach a shared (CoW) schematic before any mutating operation. */
  ensureSchematicMutable(id) {
    const entry = this.getSchematicEntry(id);
    if (!entry.shared) return entry;
    this.flushSchematic(id);
    const src = entry.schem;
    let cloned;
    if (typeof src.deepClone === "function") {
      cloned = src.deepClone();
    } else if (this.nuc && this.nuc.Schematic) {
      let name = "";
      try { name = src.name?.() ?? ""; } catch { name = ""; }
      cloned = this.nuc.Schematic.create(name);
      try {
        const count = typeof src.blockCount === "function" ? src.blockCount() : 1;
        if (count > 0 && typeof src.boundingBoxJson === "function" && typeof cloned.copyRegion === "function") {
          const [x0, y0, z0, x1, y1, z1] = JSON.parse(src.boundingBoxJson());
          cloned.copyRegion(src, x0, y0, z0, x1, y1, z1, x0, y0, z0, "[]");
        }
      } catch {
        /* empty schematic */
      }
    } else {
      cloned = src;
    }
    entry.schem = cloned;
    entry.prepared.clear();
    entry.shared = false;
    return entry;
  }

  getSchematicEntry(id) {
    const entry = this.schematics.get(id);
    if (!entry) throw new Error(`Unknown Build handle: ${id}`);
    return entry;
  }

  getSchematicEntryMut(id) {
    return this.ensureSchematicMutable(id);
  }

  /** Flush any pending auto-batched `set(x,y,z,block)` writes into Rust in one WASM call. */
  flushSchematic(id) {
    const entry = this.getSchematicEntry(id);
    if (entry.batch.length === 0) return 0;
    const raw = Int32Array.from(entry.batch);
    entry.batch.length = 0;
    return Number(entry.schem.setBlocksRaw(raw));
  }

  flushAll() {
    for (const id of this.schematics.keys()) {
      this.flushSchematic(id);
    }
  }

  getSchematic(id) {
    this.flushSchematic(id);
    return this.getSchematicEntry(id).schem;
  }

  getSchematicMut(id) {
    const entry = this.ensureSchematicMutable(id);
    this.flushSchematic(id);
    return entry.schem;
  }

  getGrid(id) {
    const g = this.grids.get(id);
    if (!g) throw new Error(`Unknown Grid handle: ${id}`);
    return g;
  }

  getField(id) {
    const f = this.fields.get(id);
    if (!f) throw new Error(`Unknown Field handle: ${id}`);
    return f;
  }

  getMaterial(id) {
    const m = this.materials.get(id);
    if (!m) throw new Error(`Unknown Material handle: ${id}`);
    return m;
  }

  getPalette(id) {
    const p = this.palettes.get(id);
    if (!p) throw new Error(`Unknown Palette handle: ${id}`);
    return p;
  }

  getSim(id) {
    const s = this.sims.get(id);
    if (!s) throw new Error(`Unknown Sim handle: ${id}`);
    return s;
  }

  /**
   * Build the raw `__nuc` host methods map. Pass a `wrap(name, fn)` adapter
   * (e.g. `Host.fn`) to bind directly into Psychoscript globals.
   */
  buildRawMethods() {
    const s = this;
    const nuc = this.nuc;

    const resolveBlockId = (entry, blockName) => {
      const normalized = normalizeBlockId(blockName);
      // Block strings with properties/NBT go through setBlockFromString directly
      if (normalized.includes("[") || normalized.includes("{")) {
        return { kind: "complex", name: normalized };
      }
      let pid = entry.prepared.get(normalized);
      if (pid === undefined) {
        pid = Number(entry.schem.prepareBlock(normalized));
        entry.prepared.set(normalized, pid);
      }
      return { kind: "prepared", id: pid };
    };

    return {
      // --- Build (Schematic) ---
      buildCreate: (name = "build") => s.registerSchematic(nuc.Schematic.create(String(name))),

      buildSet: (id, x, y, z, block) => {
        const entry = s.getSchematicEntryMut(id);
        const ix = Math.trunc(Number(x));
        const iy = Math.trunc(Number(y));
        const iz = Math.trunc(Number(z));
        const resolved = resolveBlockId(entry, block);
        if (resolved.kind === "complex") {
          s.flushSchematic(id);
          entry.schem.setBlockFromString(ix, iy, iz, resolved.name);
        } else {
          entry.batch.push(ix, iy, iz, resolved.id);
          if (entry.batch.length >= BATCH_FLUSH_THRESHOLD * 4) {
            s.flushSchematic(id);
          }
        }
        return true;
      },

      buildGet: (id, x, y, z) => {
        const schem = s.getSchematic(id);
        try {
          return schem.getBlockName(Math.trunc(Number(x)), Math.trunc(Number(y)), Math.trunc(Number(z)));
        } catch {
          return "minecraft:air";
        }
      },

      buildBox: (id, x1, y1, z1, x2, y2, z2, block) => {
        const corner = (...at) => at.map((v) => Math.trunc(Number(v)));
        // Not `fillCuboid`, which takes "oak_log[axis=x]" for a block's name.
        fill(s.getSchematicMut(id), corner(x1, y1, z1), corner(x2, y2, z2), normalizeBlockId(block));
        return true;
      },

      buildHollowBox: (id, x1, y1, z1, x2, y2, z2, block) =>
        Number(
          s.getSchematicMut(id).hollowBox(
            Math.trunc(Number(x1)),
            Math.trunc(Number(y1)),
            Math.trunc(Number(z1)),
            Math.trunc(Number(x2)),
            Math.trunc(Number(y2)),
            Math.trunc(Number(z2)),
            normalizeBlockId(block),
          ),
        ),

      buildWalls: (id, x1, y1, z1, x2, y2, z2, block) =>
        Number(
          s.getSchematicMut(id).boxWalls(
            Math.trunc(Number(x1)),
            Math.trunc(Number(y1)),
            Math.trunc(Number(z1)),
            Math.trunc(Number(x2)),
            Math.trunc(Number(y2)),
            Math.trunc(Number(z2)),
            normalizeBlockId(block),
          ),
        ),

      buildSphere: (id, cx, cy, cz, r, block) => {
        const schem = s.getSchematicMut(id);
        const name = normalizeBlockId(block);
        schem.fillSphere(Number(cx), Number(cy), Number(cz), Number(r), name);
        // `fillSphere` takes "oak_log[axis=x]" for a block's name; put it right.
        if (name.includes("[")) schem.replaceBlocksJson(JSON.stringify({ [name]: name }));
        return true;
      },

      buildLine: (id, x1, y1, z1, x2, y2, z2, block) =>
        Number(
          s.getSchematicMut(id).drawLine(
            Math.trunc(Number(x1)),
            Math.trunc(Number(y1)),
            Math.trunc(Number(z1)),
            Math.trunc(Number(x2)),
            Math.trunc(Number(y2)),
            Math.trunc(Number(z2)),
            normalizeBlockId(block),
          ),
        ),

      buildPaste: (id, otherId, dx, dy, dz, skipAir = true) => {
        const dst = s.getSchematicMut(id);
        const src = s.getSchematic(otherId);
        dst.pasteSchematic(
          src,
          Math.trunc(Number(dx)),
          Math.trunc(Number(dy)),
          Math.trunc(Number(dz)),
          Boolean(skipAir),
        );
        return true;
      },

      buildFillExpr: (id, bounds, expr, palette) => {
        const schem = s.getSchematicMut(id);
        if (!Array.isArray(bounds) || bounds.length !== 6) {
          throw new Error("fillExpr bounds must be [minX, minY, minZ, maxX, maxY, maxZ]");
        }
        const pal = (palette || []).map(normalizeBlockId);
        return Number(
          schem.fillExpr(
            Math.trunc(Number(bounds[0])),
            Math.trunc(Number(bounds[1])),
            Math.trunc(Number(bounds[2])),
            Math.trunc(Number(bounds[3])),
            Math.trunc(Number(bounds[4])),
            Math.trunc(Number(bounds[5])),
            String(expr),
            JSON.stringify(pal),
          ),
        );
      },

      buildReplace: (id, mapping) => {
        const normalized = {};
        for (const [k, v] of Object.entries(mapping || {})) {
          normalized[normalizeBlockId(k)] = normalizeBlockId(v);
        }
        const entry = s.getSchematicEntryMut(id);
        s.flushSchematic(id);
        entry.prepared.clear();
        return Number(entry.schem.replaceBlocksJson(JSON.stringify(normalized)));
      },

      buildCounts: (id, includeAir = false) =>
        JSON.parse(s.getSchematic(id).blockCountsJson(Boolean(includeAir))),

      buildBlockCount: (id) => Number(s.getSchematic(id).blockCount()),

      buildRotateY: (id, deg = 90) => {
        s.getSchematicMut(id).rotateY(Math.trunc(Number(deg)));
        return true;
      },
      buildFlipX: (id) => {
        s.getSchematicMut(id).flipX();
        return true;
      },
      buildFlipZ: (id) => {
        s.getSchematicMut(id).flipZ();
        return true;
      },
      buildTranslate: (id, dx, dy, dz) => {
        s.getSchematicMut(id).translate(
          Math.trunc(Number(dx)),
          Math.trunc(Number(dy)),
          Math.trunc(Number(dz)),
        );
        return true;
      },

      // --- Grid2D ---
      gridCreate: (w, h, fill = 0) =>
        s._alloc(s.grids, "grd", nuc.Grid2D.create(Number(w), Number(h), Number(fill))),

      gridFromField: (fid, w, h, opts = {}) =>
        s._alloc(
          s.grids,
          "grd",
          nuc.Grid2D.fromField(
            s.getField(fid),
            Number(opts.minX ?? 0),
            Number(opts.minZ ?? 0),
            Number(w),
            Number(h),
            Number(opts.y ?? 0),
            Number(opts.step ?? 1),
          ),
        ),

      gridWidth: (id) => Number(s.getGrid(id).width()),
      gridHeight: (id) => Number(s.getGrid(id).height()),
      gridGet: (id, x, z) => Number(s.getGrid(id).get(Number(x), Number(z))),
      gridSet: (id, x, z, v) => Boolean(s.getGrid(id).set(Number(x), Number(z), Number(v))),
      gridNormalize: (id) => s._alloc(s.grids, "grd", s.getGrid(id).normalize()),
      gridClamp: (id, lo, hi) =>
        s._alloc(s.grids, "grd", s.getGrid(id).clamp(Number(lo), Number(hi))),
      gridScaleOffset: (id, mul, add = 0) =>
        s._alloc(s.grids, "grd", s.getGrid(id).scaleOffset(Number(mul), Number(add))),
      gridTerrace: (id, steps) =>
        s._alloc(s.grids, "grd", s.getGrid(id).terrace(Number(steps))),
      gridBlur: (id, r = 1) => s._alloc(s.grids, "grd", s.getGrid(id).blur(Number(r))),
      gridErode: (id, iters = 16, talus = 0.04, rate = 0.25) =>
        s._alloc(s.grids, "grd", s.getGrid(id).erode(Number(iters), Number(talus), Number(rate))),

      gridCombine: (aId, bId, op, t = 0.5) => {
        const a = s.getGrid(aId);
        const b = s.getGrid(bId);
        const res =
          op === "add"
            ? a.addGrid(b)
            : op === "sub"
              ? a.subGrid(b)
              : op === "mul"
                ? a.mulGrid(b)
                : op === "min"
                  ? a.minGrid(b)
                  : op === "max"
                    ? a.maxGrid(b)
                    : a.lerpGrid(b, Number(t));
        return s._alloc(s.grids, "grd", res);
      },

      gridToHeightmap: (id, opts = {}) =>
        s.registerSchematic(
          s.getGrid(id).toSchematicHeightmap(
            Number(opts.amplitude ?? 24),
            Math.trunc(Number(opts.baseY ?? 0)),
            Math.trunc(Number(opts.waterY ?? 6)),
            normalizeBlockId(opts.surface ?? "grass_block"),
            normalizeBlockId(opts.subsurface ?? "dirt"),
            normalizeBlockId(opts.deep ?? "stone"),
            opts.water === false ? "" : normalizeBlockId(opts.water ?? "water"),
          ),
        ),

      gridToBiomes: (id, moistId, opts = {}) =>
        s.registerSchematic(
          s.getGrid(id).toSchematicBiomes(
            s.getGrid(moistId),
            Number(opts.amplitude ?? 28),
            Math.trunc(Number(opts.baseY ?? 0)),
            Math.trunc(Number(opts.waterY ?? 8)),
            opts.water === false ? "" : normalizeBlockId(opts.water ?? "water"),
            JSON.stringify(normalizeBiomeRules(opts.biomes)),
          ),
        ),

      // --- SDF Fields ---
      fieldSphere: (r) => s._alloc(s.fields, "fld", nuc.Field.sphere(Number(r))),
      fieldBox: (hx, hy, hz, round = 0) =>
        s._alloc(s.fields, "fld", nuc.Field.boxShape(Number(hx), Number(hy), Number(hz), Number(round))),
      fieldEllipsoid: (rx, ry, rz) =>
        s._alloc(s.fields, "fld", nuc.Field.ellipsoid(Number(rx), Number(ry), Number(rz))),
      fieldCylinder: (r, halfH) =>
        s._alloc(s.fields, "fld", nuc.Field.cappedCylinder(Number(r), Number(halfH))),
      fieldTorus: (maj, min) =>
        s._alloc(s.fields, "fld", nuc.Field.torus(Number(maj), Number(min))),
      fieldPerlin2: (freq = 0.05, seed = 42, octaves = 4) =>
        s._alloc(s.fields, "fld", nuc.Field.perlinFbm2(Number(freq), Number(seed), Number(octaves))),
      fieldPerlin3: (freq = 0.08, seed = 42, octaves = 4) =>
        s._alloc(s.fields, "fld", nuc.Field.perlinFbm3(Number(freq), Number(seed), Number(octaves))),
      fieldExpr: (src, bounds) => {
        const b = nuc.FieldExprBuilder.create();
        if (Array.isArray(bounds) && bounds.length === 6) {
          b.setBounds(...bounds.map(Number));
        }
        b.setDistanceKind(nuc.FieldDistanceKind.Implicit);
        return s._alloc(s.fields, "fld", b.compile(String(src)));
      },
      fieldTranslate: (id, dx, dy, dz) =>
        s._alloc(s.fields, "fld", s.getField(id).translate(Number(dx), Number(dy), Number(dz))),
      fieldRotate: (id, rx, ry, rz) =>
        s._alloc(s.fields, "fld", s.getField(id).rotate(Number(rx), Number(ry), Number(rz))),
      fieldScale: (id, sc) => s._alloc(s.fields, "fld", s.getField(id).scale(Number(sc))),
      fieldShell: (id, t) => s._alloc(s.fields, "fld", s.getField(id).shell(Number(t))),
      fieldAddConst: (id, v) => s._alloc(s.fields, "fld", s.getField(id).addConst(Number(v))),
      fieldDisplace: (id, nid, amp) =>
        s._alloc(s.fields, "fld", s.getField(id).displace(s.getField(nid), Number(amp))),
      fieldUnion: (a, b) => s._alloc(s.fields, "fld", s.getField(a).unionWith(s.getField(b))),
      fieldSmoothUnion: (a, b, k = 2) =>
        s._alloc(s.fields, "fld", s.getField(a).smoothUnion(s.getField(b), Number(k))),
      fieldSubtract: (a, b) => s._alloc(s.fields, "fld", s.getField(a).subtract(s.getField(b))),
      fieldIntersect: (a, b) =>
        s._alloc(s.fields, "fld", s.getField(a).intersectionWith(s.getField(b))),
      fieldTag: (id, t) => s._alloc(s.fields, "fld", s.getField(id).tag(Number(t))),

      // --- Materials & VoxelPipeline ---
      matSolid: (block) =>
        s._alloc(s.materials, "mat", nuc.Material.solid(normalizeBlockId(block))),
      matWeighted: (blocks, weights, seed = 17) =>
        s._alloc(
          s.materials,
          "mat",
          nuc.Material.weighted(
            JSON.stringify((blocks || []).map(normalizeBlockId)),
            (weights || []).map(Number),
            Number(seed),
          ),
        ),
      matOklabGradient: (colorA, colorB, opts = {}) => {
        const fam = String(opts.family || "concrete");
        let pal =
          fam === "wool"
            ? nuc.Palette.wool()
            : fam === "terracotta"
              ? nuc.Palette.terracotta()
              : fam === "all"
                ? nuc.Palette.all()
                : nuc.Palette.concrete();
        if (opts.dither !== false) pal = pal.dithered();
        const axis = String(opts.axis || "y").toLowerCase();
        const chan =
          axis === "x"
            ? nuc.FieldChannel.WorldX
            : axis === "z"
              ? nuc.FieldChannel.WorldZ
              : nuc.FieldChannel.WorldY;
        return s._alloc(
          s.materials,
          "mat",
          nuc.Material.channelGradient(
            chan,
            [0.0, 1.0],
            [...hexToRgb(colorA), ...hexToRgb(colorB)],
            Number(opts.min ?? -10),
            Number(opts.max ?? 10),
            pal,
            nuc.InterpolationSpace.Oklab,
          ),
        );
      },
      matIslandTerrain: () => {
        const layers = nuc.MaterialBuilder.createLayered();
        layers.addLayer(
          nuc.MaterialCondition.exposedTop().andWith(nuc.MaterialCondition.slopeBelow(0.7)),
          nuc.Material.solid("minecraft:grass_block"),
        );
        layers.addLayer(
          nuc.MaterialCondition.depthBetween(1, 2),
          nuc.Material.solid("minecraft:dirt"),
        );
        layers.setDefault(
          nuc.Material.weighted(
            '["minecraft:stone","minecraft:cobblestone","minecraft:andesite"]',
            [0.64, 0.2, 0.16],
            31,
          ),
        );
        return s._alloc(s.materials, "mat", layers.build());
      },
      matTagMatcher: (cases, blendSeam = true) => {
        const mb = nuc.MaterialBuilder.createTagMatcher(Boolean(blendSeam), 41);
        for (const [k, mid] of Object.entries(cases || {})) {
          mb.addTagCase(Number(k), s.getMaterial(mid));
        }
        return s._alloc(s.materials, "mat", mb.build());
      },

      voxelize: (fid, mid, opts = {}) => {
        const pipe = nuc.VoxelPipeline.create(s.getField(fid), s.getMaterial(mid));
        const name = String(opts.name || "sdf_build");
        const schem =
          Array.isArray(opts.bounds) && opts.bounds.length === 6
            ? pipe.toSchematicBounded(name, ...opts.bounds.map(Number))
            : pipe.toSchematic(name);
        return s.registerSchematic(schem);
      },

      // --- Palettes & Image Quantization ---
      palPreset: (name) => {
        const pal =
          name === "concrete"
            ? nuc.Palette.concrete()
            : name === "wool"
              ? nuc.Palette.wool()
              : name === "terracotta"
                ? nuc.Palette.terracotta()
                : name === "wood"
                  ? nuc.Palette.wood()
                  : name === "grayscale"
                    ? nuc.Palette.grayscale()
                    : nuc.Palette.all();
        return s._alloc(s.palettes, "pal", pal);
      },
      palFromBlocks: (blocks) =>
        s._alloc(
          s.palettes,
          "pal",
          nuc.Palette.fromBlockIds(JSON.stringify((blocks || []).map(normalizeBlockId))),
        ),
      palClosest: (id, r, g, b) =>
        s.getPalette(id).closestBlock(Number(r), Number(g), Number(b)),
      palImageToSchematic: (id, rgba, w, h, opts = {}) => {
        const bytes = rgba instanceof Uint8Array ? rgba : Uint8Array.from(rgba || []);
        const orientName = String(opts.orientation || "wall_xy").toLowerCase();
        const orientation =
          orientName === "floor_xz" || orientName === "floor"
            ? nuc.ImageOrientation.FloorXz
            : orientName === "wall_zy"
              ? nuc.ImageOrientation.WallZy
              : nuc.ImageOrientation.WallXy;
        const ditherName = String(opts.dither || "floyd_steinberg").toLowerCase();
        const dither =
          ditherName === "none"
            ? nuc.ImageDither.Off
            : ditherName === "bayer4" || ditherName === "bayer"
              ? nuc.ImageDither.Bayer4
              : nuc.ImageDither.FloydSteinberg;
        const alpha = Number(opts.alphaThreshold ?? 128);
        return s.registerSchematic(
          s.getPalette(id).quantizeRgbaToSchematic(
            bytes,
            Number(w),
            Number(h),
            orientation,
            dither,
            alpha,
          ),
        );
      },

      // --- mc-tick Simulation ---
      simCreate: (bid, settle = "in-world") => {
        const mode =
          settle === "placement"
            ? nuc.TickSettleMode.Placement
            : settle === "quiet"
              ? nuc.TickSettleMode.Quiet
              : nuc.TickSettleMode.InWorld;
        const sim = nuc.TickSimulation.fromSchematic(s.getSchematic(bid), mode, 0, 0, 0, "");
        sim.recordUpdates(true);
        return s._alloc(s.sims, "sim", sim);
      },
      simUse: (id, x, y, z) => {
        s.getSim(id).useBlock(Math.trunc(Number(x)), Math.trunc(Number(y)), Math.trunc(Number(z)));
        return true;
      },
      simPlace: (id, x, y, z, state) => {
        const sim = s.getSim(id);
        sim.placeBlock(
          Math.trunc(Number(x)),
          Math.trunc(Number(y)),
          Math.trunc(Number(z)),
          normalizeBlockId(state),
        );
        return sim.getBlock(Math.trunc(Number(x)), Math.trunc(Number(y)), Math.trunc(Number(z)));
      },
      simStep: (id, ticks = 1) => {
        const sim = s.getSim(id);
        sim.run(Number(ticks));
        return {
          tick: Number(sim.tickCount()),
          changes: Number(sim.changesCount()),
          quiescent: Boolean(sim.isQuiescent()),
        };
      },
      simSettle: (id, budget = 120) => {
        const sim = s.getSim(id);
        const ok = sim.runUntilQuiescent(Number(budget));
        return {
          tick: Number(sim.tickCount()),
          changes: Number(sim.changesCount()),
          quiescent: Boolean(ok),
        };
      },
      simGet: (id, x, y, z) =>
        s.getSim(id).getBlock(Math.trunc(Number(x)), Math.trunc(Number(y)), Math.trunc(Number(z))),
      simBake: (id, name = "sim_snapshot") => {
        const snap = JSON.parse(s.getSim(id).worldSnapshotJson());
        const fresh = nuc.Schematic.create(String(name));
        for (const cell of snap) {
          const [x, y, z] = cell.pos;
          if (
            cell.state &&
            cell.state !== "minecraft:air" &&
            !cell.state.startsWith("minecraft:moving_piston")
          ) {
            fresh.setBlockFromString(x, y, z, cell.state);
          }
        }
        return s.registerSchematic(fresh);
      },

      // --- UI / Host hooks ---
      preview: (bid, label = "Preview") => {
        const schem = s.getSchematic(bid);
        if (s.onPreview) return s.onPreview(bid, schem, String(label));
        return { schemId: bid, label: String(label), blocks: Number(schem.blockCount()) };
      },
    };
  }
}

/**
 * Helper to wrap a `NucleationScriptSession` into Psychoscript `globals` (`{ __nuc }`).
 * Pass `{ Host }` from `"psychoscript"` so this veneer stays zero-dependency!
 */
export function buildPsychoscriptGlobals(session, Host, { onAsk } = {}) {
  const raw = session.buildRawMethods();
  const __nuc = {};
  for (const [name, fn] of Object.entries(raw)) {
    __nuc[name] = Host.fn((args) => {
      try {
        return fn(...args);
      } catch (err) {
        if (err && err.name === "HostFailure") throw err;
        throw Host.fail("NucleationError", err instanceof Error ? err.message : String(err));
      }
    });
  }
  __nuc.ask = Host.fn(
    (args, call) => {
      if (onAsk) return onAsk(args[0], args[1], call);
      return Array.isArray(args[1]) && args[1].length > 0 ? args[1][0] : "Continue";
    },
    { type: "async", idempotent: true },
  );
  return { __nuc };
}

/** Prepend `SCRIPT_PRELUDE` to user code so `Build`, `Grid`, `Field`, `Palette`, `Sim`, `world`, `preview`, `ask` are in scope. */
export function wrapUserScript(source) {
  return `${SCRIPT_PRELUDE}\n${source}`;
}
