// What the veneers do. Marshalling is checked against stand-ins for the core;
// tests named "engine: ..." need a real one:
//
//   NUCLEATION_WASM_FEATURES=bridge,mc-tick,routing tools/package-npm.sh dist/npm-eda
//   NUCLEATION_NPM_DIR=dist/npm-eda node --test bindings/npm/tests/*.test.mjs

import assert from "node:assert/strict";
import { mkdtempSync, readFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import test from "node:test";

import { Bus, CheckReport, DesignCheckError, Gate, Style, veneer } from "../veneer/design.mjs";
import {
  block, blockCounts, errorCode, errorMessage, fill, iterBlocks, toBytes,
} from "../veneer/helpers.mjs";
import {
  NucleationScriptSession, SCRIPT_PRELUDE, buildPsychoscriptGlobals, normalizeBlockId,
  wrapUserScript,
} from "../veneer/script.mjs";
import { loadCore } from "./stage.mjs";

const core = await loadCore();
const engine = (name, run) =>
  test(`engine: ${name}`, { skip: !core && "NUCLEATION_NPM_DIR is not set" }, run);

/** Records every call as `[method, ...args]` and answers from `answers`. */
function recorder(answers = {}) {
  const calls = [];
  const target = { calls };
  return new Proxy(target, {
    get: (_, name) => (name === "calls" ? calls : (...args) => {
      calls.push([name, ...args]);
      return typeof answers[name] === "function" ? answers[name](...args) : answers[name];
    }),
  });
}

// ---------------------------------------------------------------- helpers

test("block writes names and states", () => {
  assert.equal(block("stone"), "minecraft:stone");
  assert.equal(block("create:cogwheel"), "create:cogwheel");
  assert.equal(block("oak_log[axis=x]"), "minecraft:oak_log[axis=x]");
  assert.equal(block("repeater", { facing: "north", delay: 2, locked: false }),
    "minecraft:repeater[facing=north,delay=2,locked=false]");
  assert.throws(() => block("oak_log[axis=x]", { axis: "y" }), /already has a state/);
});

test("fill covers the box whichever corners are given", () => {
  const plain = recorder();
  assert.equal(fill(plain, [2, 0, 0], [0, 1, 3], "stone"), 24);
  assert.deepEqual(plain.calls, [["fillCuboid", 0, 0, 0, 2, 1, 3, "minecraft:stone"]]);

  const stateful = recorder();
  assert.equal(fill(stateful, [0, 0, 0], [1, 1, 0], "oak_log[axis=x]"), 4);
  assert.deepEqual(stateful.calls, [
    ["setBlocks", [0, 0, 0, 1, 0, 0], "minecraft:oak_log[axis=x]"],
    ["setBlocks", [0, 1, 0, 1, 1, 0], "minecraft:oak_log[axis=x]"],
  ]);
  assert.throws(() => fill(plain, [0, 0], [1, 1, 1], "stone"), /start must be three integers/);
  assert.throws(() => fill(plain, [0, 0, 0], [1, 1, 0.5], "stone"), /end must be three integers/);
});

test("toBytes refuses formats it does not know", () => {
  assert.throws(() => toBytes(recorder(), "zip"), /unknown format "zip"; use one of litematic/);
  assert.throws(() => toBytes(recorder(), "toString"), /unknown format/);
});

test("errorMessage never repeats an explanation that may be stale", () => {
  const failure = (value, detail) =>
    new Error(`NucleationError.${value}`, { cause: { value, detail: () => detail } });
  const first = failure("InvalidArgument", "too many cells");
  assert.equal(errorCode(first), "InvalidArgument");
  assert.equal(errorMessage(first), "InvalidArgument: too many cells");
  assert.equal(errorMessage(first), "InvalidArgument: too many cells", "asking twice agrees");
  assert.match(errorMessage(failure("NotFound", "too many cells")), /^NotFound: nothing exists/);
  assert.match(errorMessage(failure("Parse", "")), /^Parse: the input is malformed/);
  for (const other of [new TypeError("boom"), "boom"]) {
    assert.equal(errorCode(other), null);
    assert.equal(errorMessage(other), "boom");
  }
});

engine("helpers round-trip a schematic", () => {
  const s = core.Schematic.create("hut");
  assert.equal(fill(s, [0, 0, 0], [2, 0, 2], "minecraft:oak_planks"), 9);
  assert.equal(fill(s, [0, 1, 0], [1, 1, 0], block("oak_log", { axis: "x" })), 2);
  assert.deepEqual(Object.entries(blockCounts(s)),
    [["minecraft:oak_planks", 9], ["minecraft:oak_log", 2]]);
  assert.deepEqual([...iterBlocks(s)].filter((b) => b.y === 1), [0, 1].map((x) => (
    { x, y: 1, z: 0, name: "minecraft:oak_log", properties: { axis: "x" } })));
  assert.equal([...iterBlocks(s, "Main")].length, 11);
  for (const format of ["litematic", "schem", "mcstructure", "nbt", "snbt", "snapshot"]) {
    const back = core.Schematic.fromData([...toBytes(s, format)]);
    assert.equal(back.blockCount(), 11, format);
  }
});

engine("errors carry a code and a sentence", () => {
  const s = core.Schematic.create("errors");
  const caught = (run) => {
    try { run(); } catch (error) { return error; }
    return assert.fail("did not throw");
  };
  const missing = caught(() => s.getBlockName(99, 99, 99));
  assert.equal(errorCode(missing), "NotFound");
  assert.match(errorMessage(missing), /^NotFound: nothing exists/);
  const region = caught(() => [...iterBlocks(s, "attic")]);
  assert.equal(errorMessage(region), "NotFound: no region named `attic`");
});

// ----------------------------------------------------------------- design

const plainCore = { Design: class {}, CellExecutor: class {}, Value: class {} };

test("Gate and Style accept what people write", () => {
  assert.deepEqual(Gate([1, 2, 3], [0, 2, 0]), { anchor: [1, 2, 3], step: [0, 2, 0], name: null });
  assert.throws(() => Gate([1, 2], [0, 2, 0]), /anchor must be three integers/);
  assert.deepEqual(Style({ busBlock: "a", transparent_block: "b" }),
    { bus_block: "a", transparent_block: "b" });
  assert.deepEqual(Style(), {});
});

test("CheckReport reads sections and fills in missing ones", () => {
  const report = new CheckReport({ clean: false, drc: [1], buses: { a: { skew_rt: 1 } } });
  assert.equal(report.clean, false);
  assert.deepEqual([report.drc, report.rules, report.lvs], [[1], [], {}]);
  assert.deepEqual(report.skew, report.buses);
  assert.deepEqual(report.get("drc"), [1]);
  assert.equal(String(report), "CheckReport(clean=false, drc=1, rules=0)");
  const error = new DesignCheckError(report);
  assert.equal(error.report, report);
  assert.match(error.message, /design check failed/);
});

test("Design marshals options into the wire format", () => {
  const { Design } = veneer(plainCore);
  assert.equal(veneer(plainCore).Design, Design, "bound once per core");
  const raw = recorder({
    routeBus: "routed", routeBusOr: "routed", routeBusAdapted: "routed",
    busState: "routed", reroute: "routed", addGate: "routed",
    moveGate: '{"state":"routed","rerouted_segments":2}',
    busSkew: '{"skew_rt":1}', busWidthMap: "null",
    moveInstance: '{"rerouted":[],"failed":{}}', removeInstance: '{"removed_buses":["b"]}',
    instancePorts: "[]", portModes: "[]", setPortMode: '{"mode":"bus"}',
    planPortPromotion: '{"note":"n"}', resolvePort: '{"name":"u0.a"}',
    check: '{"clean":false,"drc":["x"]}',
  });
  const d = new Design(raw);
  assert.equal(d.raw, raw);
  const last = () => raw.calls.at(-1);

  d.declareInput("a", { anchor: [1, 2, 3], step: [0, 2, 0], width: 4 });
  assert.deepEqual(last(), ["declareInput", "a", 1, 2, 3, 0, 2, 0, 4, "uint"]);
  d.declareOutput("b", { anchor: [1, 2, 3], step: [0, 2, 0], width: 1, ty: "bool" });
  assert.deepEqual(last(), ["declareOutput", "b", 1, 2, 3, 0, 2, 0, 1, "bool"]);
  assert.throws(() => d.declareInput("a", { step: [0, 2, 0], width: 4 }), /anchor must be/);

  const gates = [Gate([1, 1, 1], [0, 2, 0]), { anchor: [2, 1, 1], step: [0, 2, 0], name: "mid" }];
  const bus = d.routeBus("n", { driver: "a", sinks: "u0.a", gates, style: Style({ busBlock: "s" }) });
  assert.deepEqual(last(), ["routeBus", "n", "a", '["u0.a"]', JSON.stringify([
    { name: "g0", anchor: [1, 1, 1], step: [0, 2, 0] },
    { name: "mid", anchor: [2, 1, 1], step: [0, 2, 0] },
  ]), '{"bus_block":"s"}']);
  assert.throws(() => d.routeBus("n", { driver: "a", sinks: "b", gates: [null] }), /gates\[0\]/);
  assert.throws(() => d.routeBus("n", { driver: "a", sinks: "b", style: 3 }), /style must be/);
  d.routeBusOr("n", { drivers: ["a", "b"], sinks: ["c"] });
  assert.deepEqual(last(), ["routeBusOr", "n", '["a","b"]', '["c"]', "[]", "{}"]);
  d.routeBusAdapted("n", { driver: "a", sinks: "u0.sum", align: "MSB", truncate: true });
  assert.deepEqual(last(), ["routeBusAdapted", "n", "a", "u0.sum", "[]", "{}", 1, 0, true]);
  d.routeBusAdapted("n", { driver: "a", sinks: ["b", "c"], align: "shift", shift: -2 });
  assert.deepEqual(last(), ["routeBusAdapted", "n", "a", "b,c", "[]", "{}", 2, -2, false]);
  assert.throws(() => d.routeBusAdapted("n", { driver: "a", sinks: "b", align: "up" }), /align must/);
  assert.equal(d.busWidthMap("n"), null);

  assert.ok(bus instanceof Bus);
  assert.deepEqual(bus.gateNames, ["g0", "mid"]);
  assert.equal(bus.state, "routed");
  assert.equal(bus.report, null);
  assert.deepEqual(bus.promotions, []);
  assert.equal(bus.skew.skew_rt, 1);
  assert.equal(bus.moveGate(1, [3, 1, 1]).rerouted_segments, 2);
  assert.deepEqual(last(), ["moveGate", "n", "mid", 3, 1, 1]);
  assert.equal(bus.addGate([5, 1, 1], [0, 2, 0]), "routed");
  assert.deepEqual(last(), ["addGate", "n", "g2", 5, 1, 1, 0, 2, 0]);
  assert.deepEqual(bus.gateNames, ["g0", "mid", "g2"]);
  bus.rule({ max_len_rt: 8 });
  assert.deepEqual(last(), ["setBusRule", "n", '{"max_len_rt":8}']);
  bus.rip();
  assert.deepEqual(last(), ["rip", "n"]);
  assert.equal(bus.reroute(), "routed");
  assert.equal(String(bus), 'Bus("n", routed)');
  const promoted = new Bus(d, "n", [], { promoted: [{ port: "u0.a" }] });
  assert.deepEqual(promoted.promotions, [{ port: "u0.a" }]);
  d.removeBus("n");
  assert.deepEqual(last(), ["removeBus", "n"]);

  d.place("u0", "cell", [1, 2, 3], 90);
  assert.deepEqual(last(), ["place", "u0", "cell", 1, 2, 3, 90]);
  assert.throws(() => d.place("u0", "cell", 3), /at must be three integers/);
  assert.deepEqual(d.moveInstance("u0", [1, 2, 3]), { rerouted: [], failed: {} });
  assert.deepEqual(d.removeInstance("u0").removed_buses, ["b"]);
  assert.deepEqual([d.instancePorts(), d.portModes()], [[], []]);
  assert.equal(d.promotePort("u0", "a").mode, "bus");
  assert.deepEqual(last(), ["setPortMode", "u0", "a", "bus"]);
  assert.equal(d.planPortPromotion("u0", "a").note, "n");
  assert.equal(d.resolvePort("u0.a").name, "u0.a");
  d.setBlock(1, 2, 3, "stone");
  assert.deepEqual(last(), ["setBlock", 1, 2, 3, "stone"]);

  assert.equal(d.check().clean, false);
  assert.throws(() => d.check({ strict: true }), DesignCheckError);
});

/** A lever-driven wire: enough for an executor, a bus and a round trip. */
function wire() {
  const { Design, Gate: G, Style: S } = veneer(core);
  const s = core.Schematic.create("wire");
  fill(s, [0, 0, 0], [0, 0, 2], "minecraft:stone");
  fill(s, [12, 0, 0], [12, 0, 2], "minecraft:stone");
  const design = Design.forSchematic("wire", s);
  return { Design, G, S, s, design };
}

engine("Design saves, reopens and reports failures by name", async () => {
  const { Design, design } = wire();
  design.setBlock(0, 1, 0, "minecraft:gold_block");
  const flat = design.flatten();
  assert.equal(blockCounts(flat.raw)["minecraft:gold_block"], 1);
  assert.equal(design.flattenComposite().raw.blockCount(), 7);
  assert.equal(design.check().clean, true);
  assert.throws(() => flat.toBytes("zip"), /unknown artifact format "zip"/);
  assert.equal(core.Schematic.fromData([...flat.toBytes("schem")]).blockCount(), 7);
  for (const b64 of [design.toNucmB64(), design.toLitematicB64(), design.toSchemB64()]) {
    assert.ok(b64.length > 0);
  }

  const dir = mkdtempSync(join(tmpdir(), "nucleation-design-"));
  try {
    await design.save(join(dir, "wire.nucm"));
    await design.save(join(dir, "wire.litematic"));
    await flat.save(join(dir, "flat.schem"));
    assert.equal((await Design.loadNucm(join(dir, "wire.nucm"))).flatten().raw.blockCount(), 7);
    const reopened = await Design.importLitematic(join(dir, "wire.litematic"));
    assert.equal(reopened.flatten().raw.blockCount(), 7);
    assert.equal(
      core.Schematic.fromData([...readFileSync(join(dir, "flat.schem"))]).blockCount(), 7);
  } finally {
    rmSync(dir, { recursive: true });
  }
  assert.throws(() => design.place("u0", "nope", [0, 0, 0]), /NucleationError/);
});

test("Executor converts plain values", () => {
  class Value {
    constructor(kind, v) { Object.assign(this, { kind, v }); }
    static fromBool(v) { return new Value("bool", v); }
    static fromU32(v) { return new Value("u32", v); }
    static fromI32(v) { return new Value("i32", v); }
    static fromF32(v) { return new Value("f32", v); }
    static fromString(v) { return new Value("string", v); }
    #as(...kinds) { if (!kinds.includes(this.kind)) throw new Error("kind"); return this.v; }
    asU32() { return Number(this.#as("u32", "bool")); }
    asI32() { return this.#as("i32"); }
    asF32() { return this.#as("f32"); }
    asString() { return this.#as("string"); }
  }
  const ports = {};
  const cell = {
    setInput: (name, value) => { ports[name] = value; },
    readOutput: (name) => ports[name],
    settle: (budget) => budget >= 10,
    reset: () => { for (const name of Object.keys(ports)) delete ports[name]; },
  };
  const { Executor, Flat } = veneer({
    Design: class {}, Value, CellExecutor: { forSchematic: (s) => (assert.equal(s, "raw"), cell) },
  });
  const ex = new Flat("raw").executor();
  for (const [value, kind, back] of [
    [3, "u32", 3], [-3, "i32", -3], [0.5, "f32", 0.5], ["hi", "string", "hi"], [true, "bool", 1],
  ]) {
    ex.set("p", value);
    assert.equal(ex.readOutput("p").kind, kind);
    assert.equal(ex.get("p"), back);
  }
  ex.setInput("q", new Value("u32", 9));
  assert.equal(ex.get("q"), 9);
  assert.throws(() => ex.set("p", {}), /a port takes a number, boolean, string or Value, not object/);
  assert.equal(ex.settle(), true);
  assert.equal(ex.settle(1), false);
  ex.reset();
  assert.deepEqual(ports, {});
  assert.equal(Executor.forSchematic("raw", 0).cell, cell);
});

// ----------------------------------------------------------------- script

test("normalizeBlockId fills in the namespace", () => {
  assert.equal(normalizeBlockId("stone"), "minecraft:stone");
  assert.equal(normalizeBlockId("repeater[delay=2]"), "minecraft:repeater[delay=2]");
  assert.equal(normalizeBlockId("create:cogwheel"), "create:cogwheel");
  assert.equal(normalizeBlockId("  "), "minecraft:air");
});

test("the prelude defines what its typings promise", () => {
  const names = ["Build", "Grid", "Field", "Material", "Palette", "Sim", "world", "preview", "ask"];
  const run = new Function("__nuc", wrapUserScript(`return { ${names.join(", ")} };`));
  assert.deepEqual(Object.keys(run({})), names);
  assert.ok(wrapUserScript("1").startsWith(SCRIPT_PRELUDE));
});

test("unknown handles are named, and Psychoscript sees them as failures", () => {
  const session = new NucleationScriptSession();
  for (const kind of ["Schematic", "Grid", "Field", "Material", "Palette", "Sim"]) {
    assert.throws(() => session[`get${kind}`]("x_1"), /Unknown \w+ handle: x_1/);
  }
  const Host = {
    fn: (run) => run,
    fail: (code, message) => Object.assign(new Error(message), { name: "HostFailure", code }),
  };
  const { __nuc } = buildPsychoscriptGlobals(session, Host, { onAsk: (q, options) => options[1] });
  assert.throws(() => __nuc.buildGet(["x_1", 0, 0, 0]), { code: "NucleationError" });
  assert.equal(__nuc.ask(["?", ["a", "b"]]), "b");
  assert.equal(buildPsychoscriptGlobals(session, Host).__nuc.ask(["?", ["a", "b"]]), "a");
});

engine("a script builds through the session, and shared schematics stay as they were", () => {
  const previews = [];
  const session = new NucleationScriptSession({
    nuc: core, onPreview: (id, s, label) => previews.push([label, s.blockCount()]),
  });
  const run = new Function("__nuc", wrapUserScript(`
    const b = Build.create("t").set(0, 0, 0, "stone").box(1, 0, 0, 3, 0, 0, "oak_log[axis=x]");
    preview(b, "box");
    return b.id;`));
  const id = run(session.buildRawMethods());
  assert.deepEqual(previews, [["box", 4]]);
  assert.deepEqual(blockCounts(session.getSchematic(id)),
    { "minecraft:oak_log": 3, "minecraft:stone": 1 });

  const ball = new Function("__nuc", wrapUserScript(
    'return Build.create("s").sphere(0, 0, 0, 2, "oak_log[axis=x]").id;'))(session.buildRawMethods());
  assert.ok([...iterBlocks(session.getSchematic(ball))].every((b) =>
    b.name === "minecraft:oak_log" && b.properties.axis === "x"));

  const original = core.Schematic.create("original");
  original.setBlock(0, 0, 0, "minecraft:stone");
  const shared = session.registerSchematic(original, { shared: true });
  assert.equal(session.getSchematic(shared), original);
  assert.equal(session.getSchematicEntry(shared).shared, true);
  const copy = session.getSchematicMut(shared);
  copy.setBlock(1, 0, 0, "minecraft:stone");
  assert.deepEqual([original.blockCount(), session.getSchematic(shared).blockCount()], [1, 2]);
  session.markSchematicShared(shared);
  assert.equal(session.ensureSchematicMutable(shared).shared, false);
  assert.equal(session.getSchematicEntryMut(shared).shared, false);
  session.buildRawMethods().buildSet(shared, 5, 0, 0, "stone");
  assert.equal(session.flushSchematic(shared), 1);
  session.flushAll();
});
