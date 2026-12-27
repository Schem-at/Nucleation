// `examples/flying-machine.mjs` runs as written, and the file it saves flies.
// Needs a core with mc-tick, like the "engine: ..." tests in veneer.test.mjs.

import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import test, { before } from "node:test";

import { loadCore, stageExample } from "./stage.mjs";

const core = await loadCore();
const skip = !core ? "NUCLEATION_NPM_DIR is not set" : !core.TickSimulation && "built without mc-tick";

let out, saved;
before(() => {
  if (skip) return;
  const dir = stageExample("flying-machine.mjs");
  out = execFileSync(process.execPath, ["flying-machine.mjs"], { cwd: dir, encoding: "utf8" });
  saved = core.Schematic.fromData(readFileSync(join(dir, "flying-machine.schem")));
});

const load = () => core.TickSimulation.fromSchematic(saved, core.TickSettleMode.InWorld, 0, 0, 0, "[]");

test("engine: flying-machine.mjs flies ten blocks and saves the machine", { skip }, () => {
  assert.equal(out, "flew 10 blocks east\n");
  const size = saved.tightDimensions();
  assert.deepEqual([size.x, size.y, size.z], [4, 1, 2]);
  assert.equal(load().nonAirCount(), 8);
});

test("engine: the saved machine waits until an observer sees something", { skip }, () => {
  const sim = load();
  sim.run(100);
  assert.equal(sim.changesCount(), 0);
});

test("engine: the saved machine flies away from the end that was triggered", { skip }, () => {
  for (const [trigger, direction] of [[[-1, 0, 1], 1], [[4, 0, 0], -1]]) {
    const sim = load();
    sim.placeBlock(...trigger, "minecraft:stone");
    sim.run(1);
    sim.placeBlock(...trigger, "minecraft:air");
    for (const blocks of [1, 2, 3]) {
      sim.run(10);
      assert.equal(sim.nonAirMinX(), blocks * direction);
      assert.equal(sim.nonAirCount(), 8);
    }
  }
});
