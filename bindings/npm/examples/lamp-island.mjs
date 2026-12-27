// A floating island whose lamps light one by one: lamp-island.schem and lamp-island.gif.
//
//   npm install nucleation && node lamp-island.mjs

import { execFileSync } from "node:child_process";
import { writeFileSync } from "node:fs";
import { Field, Material, TickSettleMode, TickSimulation, VoxelPipeline } from "nucleation";
import { block, toBytes } from "nucleation/helpers";

// Build: half an ellipsoid, 24x9x14 blocks with its lowest corner at 0,0,0.
const half = Field.ellipsoid(12, 9, 7).intersectionWith(Field.plane(0, 1, 0, 0));
const island = half.translate(12, 9, 7);

// Paint: these blocks from bottom to top, blended where they meet.
const layers = ["minecraft:deepslate", "minecraft:tuff", "minecraft:stone", "minecraft:moss_block"];
const paint = Material.fieldRamp(Field.coordY(), 0, 9, JSON.stringify(layers), true);
const pipeline = VoxelPipeline.create(island, paint);
const build = pipeline.toSchematicBounded("lamp-island", 0, 0, 0, 23, 8, 13);

// Wire: a lever, then a repeater in front of every lamp.
build.setBlock(4, 9, 7, block("lever", { face: "floor", facing: "east", powered: false }));
for (let x = 5; x < 20; x += 2) {
  build.setBlock(x, 9, 7, block("repeater", { facing: "west", delay: 2, locked: false, powered: false }));
  build.setBlock(x + 1, 9, 7, block("redstone_lamp", { lit: false }));
}

// Simulate: pull the lever, wait two seconds, look at the last lamp.
const sim = TickSimulation.fromSchematic(build, TickSettleMode.Placement, 0, 0, 0, "[]");
sim.useBlock(4, 9, 7);
sim.run(40);
console.log("last lamp:", sim.getBlock(20, 9, 7));

// Save, then render the same two seconds. WebAssembly has no renderer, so the
// `nucleation` command line does this part: cargo install --path services/cli
writeFileSync("lamp-island.schem", toBytes(build, "schem"));
const movie = ["--use", "0:4,9,7", "--ticks", "40", "--fps", "20", "--width", "640", "--height", "480"];
execFileSync("nucleation", ["render", "lamp-island.schem", "-o", "lamp-island.gif", ...movie]);
