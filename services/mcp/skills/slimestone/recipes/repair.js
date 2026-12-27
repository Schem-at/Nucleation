// Run with exec in an empty schematic workspace.
// Break an engine twice and let diagnose find each fault.
const engine = nuc.slime.place_module({ module: "two_way_engine" });
const found = [];
const check = () => {
  const d = nuc.slime.diagnose({ trigger: engine.trigger });
  found.push({ verdict: d.verdict, cause: d.cause, tick: d.tick, explain: d.explain });
  return d;
};

// An obsidian block four cells ahead.
nuc.slime.from_layers({ origin: [7, 0, 1], layers: ["#"] });
const jam = check();
nuc.slime.from_layers({ origin: jam.failure.blocker.pos, layers: ["."] });

// A nine-block mast: the front half now weighs 13.
nuc.schematic.fill({ min: [3, 1, 0], max: [3, 9, 0], state: "slime_block" });
const heavy = check();
nuc.slime.from_layers({ origin: heavy.failure.blocker.pos, layers: ["."] });

check();
return found;
