// A slime flying machine: build it, fly it ten blocks, save it as flying-machine.schem.
//
//   npm install nucleation && node flying-machine.mjs

import assert from "node:assert/strict";
import { writeFileSync } from "node:fs";
import { Schematic, TickSettleMode, TickSimulation } from "nucleation";
import { block, iterBlocks, toBytes } from "nucleation/helpers";

// Build: the machine from above, x to the right and z down. One piston pushes
// the front half forward, the other pulls the back half after it.
const drawing = ["SS<)",
                 "(>SS"];
const blocks = {
  "S": block("slime_block"),
  "<": block("sticky_piston", { facing: "west", extended: false }),
  ">": block("sticky_piston", { facing: "east", extended: false }),
  "(": block("observer", { facing: "west", powered: false }),
  ")": block("observer", { facing: "east", powered: false }),
};
const build = Schematic.create("flying-machine");
drawing.forEach((row, z) => {
  [...row].forEach((letter, x) => build.setBlock(x, 0, z, blocks[letter]));
});

// Launch: show the observer at the back a block, then take it away. InWorld
// loads the build as saved; Placement would set the observers off by itself.
const sim = TickSimulation.fromSchematic(build, TickSettleMode.InWorld, 0, 0, 0, "[]");
sim.placeBlock(-1, 0, 1, "minecraft:stone");
sim.run(1);
sim.placeBlock(-1, 0, 1, "minecraft:air");

// Fly: one block every ten ticks, or two blocks a second.
sim.run(100);
const flown = sim.nonAirMinX();
console.log("flew", flown, "blocks east");

// Verify: every block came along, and nothing was left behind.
const parts = [...iterBlocks(build)];
assert.equal(sim.nonAirCount(), parts.length);
for (const { x, y, z } of parts) {
  assert.equal(sim.getBlock(x + flown, y, z), build.getBlockString(x, y, z));
}

writeFileSync("flying-machine.schem", toBytes(build, "schem"));
