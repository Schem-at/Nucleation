// The veneers import their types from `../index.mjs`, so they only make sense
// inside an assembled package. Lay one out in a temporary folder, without the
// wasm unless NUCLEATION_NPM_DIR points at a build from tools/package-npm.sh.

import { cpSync, mkdirSync, mkdtempSync, readdirSync, rmSync, symlinkSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

const NPM = fileURLToPath(new URL("..", import.meta.url));
const JS = fileURLToPath(new URL("../../js", import.meta.url));

export const VENEER = join(NPM, "veneer");

/** A folder with `node_modules/nucleation` in it; removed on exit. */
export function stage() {
  const root = mkdtempSync(join(tmpdir(), "nucleation-npm-"));
  process.on("exit", () => rmSync(root, { recursive: true, force: true }));
  const pkg = join(root, "node_modules", "nucleation");
  mkdirSync(pkg, { recursive: true });
  for (const name of readdirSync(JS)) {
    if (/\.(mjs|d\.ts|d\.mts)$/.test(name)) cpSync(join(JS, name), join(pkg, name));
  }
  cpSync(join(NPM, "package.json"), join(pkg, "package.json"));
  cpSync(VENEER, join(pkg, "veneer"), { recursive: true });
  return root;
}

/** A folder with `examples/<name>` in it and the built core installed; removed on exit. */
export function stageExample(name) {
  const root = mkdtempSync(join(tmpdir(), "nucleation-example-"));
  process.on("exit", () => rmSync(root, { recursive: true, force: true }));
  mkdirSync(join(root, "node_modules"));
  symlinkSync(resolve(process.env.NUCLEATION_NPM_DIR), join(root, "node_modules", "nucleation"), "junction");
  cpSync(join(NPM, "examples", name), join(root, name));
  return root;
}

/** The built core named by NUCLEATION_NPM_DIR, or null without one. */
export async function loadCore() {
  const dir = process.env.NUCLEATION_NPM_DIR;
  return dir ? import(new URL("index.mjs", `${pathToFileURL(dir)}/`)) : null;
}
