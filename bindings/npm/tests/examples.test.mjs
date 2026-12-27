// The cookbooks in `examples/` run as written, with a stand-in for the command
// line that draws the GIF. Needs a core with mc-tick, like the "engine: ..."
// tests in veneer.test.mjs.

import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import {
  chmodSync, copyFileSync, mkdirSync, mkdtempSync, readFileSync, rmSync, symlinkSync, writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { delimiter, join, resolve } from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";

import { loadCore } from "./stage.mjs";

const core = await loadCore();
const skip = !core ? "NUCLEATION_NPM_DIR is not set"
  : !core.TickSimulation ? "built without mc-tick"
  : process.platform === "win32" && "the stand-in is a shell script";

test("engine: lamp-island.mjs builds, simulates, saves and asks for a GIF", { skip }, () => {
  const dir = mkdtempSync(join(tmpdir(), "nucleation-example-"));
  try {
    mkdirSync(join(dir, "node_modules"));
    symlinkSync(resolve(process.env.NUCLEATION_NPM_DIR), join(dir, "node_modules", "nucleation"));
    copyFileSync(
      fileURLToPath(new URL("../examples/lamp-island.mjs", import.meta.url)),
      join(dir, "lamp-island.mjs"),
    );
    writeFileSync(join(dir, "nucleation"), '#!/bin/sh\necho "$@" > args.txt\n');
    chmodSync(join(dir, "nucleation"), 0o755);

    const out = execFileSync(process.execPath, ["lamp-island.mjs"], {
      cwd: dir,
      encoding: "utf8",
      env: { ...process.env, PATH: `${dir}${delimiter}${process.env.PATH}` },
    });
    assert.equal(out, "last lamp: minecraft:redstone_lamp[lit=true]\n");

    const saved = core.Schematic.fromData(readFileSync(join(dir, "lamp-island.schem")));
    const args = readFileSync(join(dir, "args.txt"), "utf8");
    assert.match(args, /^render lamp-island\.schem -o lamp-island\.gif /);
    // The movie presses the lever that the file has.
    const [x, y, z] = args.match(/--use 0:(\S+)/)[1].split(",").map(Number);
    assert.equal(saved.getBlockName(x, y, z), "minecraft:lever");
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});
