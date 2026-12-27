// Run with exec in an empty schematic workspace.
// Break a cruiser three times and let diagnose find each fault.
const found = [];
let flight;
const check = () => {
  const d = nuc.slime.diagnose(flight);
  found.push({ verdict: d.verdict, cause: d.cause, tick: d.tick, explain: d.explain });
  return d;
};
const engine = nuc.slime.place_module({ module: "two_way_engine" });
flight = { trigger: engine.trigger };

// An obsidian block four cells ahead.
nuc.slime.from_layers({ origin: [7, 0, 0], layers: ["#"] });
const jam = check();
nuc.slime.from_layers({ origin: jam.failure.blocker_pos, layers: ["."] });

// A nine-block mast: the front half now weighs 13.
nuc.schematic.fill({ min: [3, 2, 0], max: [3, 10, 0], state: "slime_block" });
const heavy = check();
nuc.slime.from_layers({ origin: heavy.failure.blocker_pos, layers: ["."] });

// Two more lanes of slime with the same mast stick to the first. Let the optimizer part them.
for (const z of [1, 2]) {
  nuc.slime.place_module({ module: "two_way_engine", origin: [0, 0, z], force: true });
  nuc.schematic.fill({ min: [3, 2, z], max: [3, 9, z], state: "slime_block" });
}
flight.then = [1, 2].map(z => ({ ...engine.trigger, pos: [-1, 1, z] }));
check();
const better = nuc.slime.optimize_adhesion(flight);
nuc.slime.from_layers({ ir: better.ir });

check();
return { found, load: [better.before.max_load, better.after.max_load], swaps: better.changes.length };
