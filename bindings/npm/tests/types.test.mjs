// Every veneer member an editor could suggest exists, and is described.

import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { cpSync, existsSync, readFileSync, readdirSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import test from "node:test";
import { fileURLToPath, pathToFileURL } from "node:url";

import { VENEER, stage } from "./stage.mjs";

/** `{ exports: Set, classes: Map<name, Set<member>>, undocumented: [] }` */
function parseDeclarations(source) {
  const exports = new Set();
  const classes = new Map();
  const undocumented = [];
  let owner = null;
  let previous = "";
  let depth = 0; // inside a multi-line signature
  let comment = false;
  for (const line of source.split("\n")) {
    const text = line.trim();
    if (comment || text.startsWith("/**")) {
      comment = !text.endsWith("*/");
      previous = "*/";
      continue;
    }
    const top = /^export (?:declare )?(class|function|const|interface|type) (\w+)/.exec(line);
    if (top) {
      const [, kind, name] = top;
      if (kind === "class") classes.set(name, new Set());
      if (kind !== "interface" && kind !== "type") exports.add(name);
      if (previous !== "*/") undocumented.push(name);
      owner = kind === "class" ? name : null;
    } else if (line === "}") {
      owner = null;
    } else if (owner && depth === 0) {
      const member = /^ {2}(?:static )?(?:readonly )?(\w+)[(:]/.exec(line);
      if (member && member[1] !== "constructor") {
        classes.get(owner).add(member[1]);
        // Fields named for what they hold need no sentence.
        if (line.includes("(") && previous !== "*/") undocumented.push(`${owner}.${member[1]}`);
      }
    }
    depth += (line.match(/[({]/g)?.length ?? 0) - (line.match(/[)}]/g)?.length ?? 0);
    if (owner) depth = Math.max(0, depth - (top ? 1 : 0));
    else depth = 0;
    if (text) previous = text;
  }
  return { exports, classes, undocumented };
}

function publicMembers(cls) {
  const names = new Set();
  const skip = new Set(["constructor", "length", "name", "prototype"]);
  for (let proto = cls.prototype; proto && proto !== Object.prototype && proto !== Error.prototype;
    proto = Object.getPrototypeOf(proto)) {
    for (const name of Object.getOwnPropertyNames(proto)) names.add(name);
  }
  for (let ctor = cls; ctor && ctor !== Function.prototype && ctor !== Error;
    ctor = Object.getPrototypeOf(ctor)) {
    for (const name of Object.getOwnPropertyNames(ctor)) names.add(name);
  }
  return [...names].filter((name) => !skip.has(name) && !name.startsWith("_"));
}

const fakeCore = { Design: class {}, CellExecutor: class {}, Value: class {} };

for (const file of readdirSync(VENEER).filter((name) => name.endsWith(".mjs"))) {
  test(`${file} and its typings agree`, async () => {
    const module = await import(pathToFileURL(join(VENEER, file)));
    const declared = parseDeclarations(
      readFileSync(join(VENEER, file.replace(".mjs", ".d.ts")), "utf8"));
    const surface = module.veneer ? { ...module, ...module.veneer(fakeCore) } : { ...module };
    assert.deepEqual([...declared.exports].sort(), Object.keys(surface).sort());
    assert.deepEqual(declared.undocumented, [], "no JSDoc");
    for (const [name, members] of declared.classes) {
      const missing = publicMembers(surface[name]).filter((member) => !members.has(member));
      assert.deepEqual(missing, [], `${name} has members the typings do not declare`);
      const source = readFileSync(join(VENEER, file), "utf8");
      const invented = [...members].filter((member) =>
        !publicMembers(surface[name]).includes(member) && !source.includes(`this.${member} =`));
      assert.deepEqual(invented, [], `the typings declare members ${name} does not have`);
    }
  });
}

test("every package.json export points at a file with typings", () => {
  const root = join(stage(), "node_modules", "nucleation");
  const { exports } = JSON.parse(readFileSync(join(root, "package.json"), "utf8"));
  for (const [name, target] of Object.entries(exports)) {
    if (name === "./renderer") continue; // assembled from a second build in CI
    assert.ok(existsSync(join(root, target.default)), `${name}: ${target.default}`);
    assert.ok(existsSync(join(root, target.types)), `${name}: ${target.types}`);
  }
});

const TSC = [
  process.env.TSC,
  fileURLToPath(new URL("../../../apps/eda-studio/node_modules/.bin/tsc", import.meta.url)),
].find((path) => path && existsSync(path));

for (const [module, moduleResolution] of [["nodenext", "nodenext"], ["esnext", "bundler"]]) {
  test(`types.ts compiles (${moduleResolution})`, {
    skip: !TSC && "no TypeScript: run npm ci in apps/eda-studio, or set TSC",
  }, () => {
    const root = stage();
    cpSync(fileURLToPath(new URL("types.ts", import.meta.url)), join(root, "types.ts"));
    writeFileSync(join(root, "package.json"), '{ "type": "module" }');
    writeFileSync(join(root, "tsconfig.json"), JSON.stringify({
      compilerOptions: {
        strict: true, noEmit: true, target: "es2022", lib: ["es2022", "dom"], types: [],
        module, moduleResolution,
      },
      files: ["types.ts"],
    }));
    const run = spawnSync(TSC, ["-p", root], { encoding: "utf8" });
    assert.equal(run.status, 0, run.stdout + run.stderr);
  });
}
