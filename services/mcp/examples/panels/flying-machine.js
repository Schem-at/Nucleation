// Run with exec in a schematic workspace. Re-running updates the panel in place.
// A slimestone engine shuttles between two stations along +x. Panel actions reach only
// nuc.sim.*, so the inspector repeats the push search of slime.push_preview in JavaScript.

// Shared by every simulation action.
const kit = `
  const DIR = { east: [1,0,0], west: [-1,0,0], up: [0,1,0], down: [0,-1,0], south: [0,0,1], north: [0,0,-1] };
  const add = (p, d, k = 1) => [p[0] + d[0]*k, p[1] + d[1]*k, p[2] + d[2]*k];
  const neg = d => [-d[0], -d[1], -d[2]];
  const name = s => s.replace("minecraft:", "").split("[")[0];
  const prop = (s, k) => (s.match(new RegExp("[[,]" + k + "=([^,\\\\]]+)")) || [])[1];
  const read = p => nuc.sim.read({ pos: p }).state;
  // Read the track from the world: the sliders may have moved since the last build.
  let nose = 4;
  while (nose < 40 && name(read([nose,1,1])) !== "hopper") nose++;
  const LEVERS = { west: [-3,1,0], east: [nose + 2,1,1] };
  const ENDS = { west: [-1,1,0], east: [nose,1,1] };

  // Every live block around the track, by position.
  const scan = () => {
    const cells = new Map();
    for (let x = -1; x <= nose; x++)
      for (let y = 0; y <= 12; y++)
        for (let z = -1; z <= 2; z++) {
          const s = read([x,y,z]);
          if (name(s) !== "air") cells.set([x,y,z].join(), s);
        }
    return cells;
  };
  const step = n => { let s; for (let i = 0; i < n; i++) s = nuc.sim.step({ ticks: 1 }); return s; };
  const rest = () => { let n = 0; while (!step(1).quiescent && ++n < 400); return n < 400; };
  // Docked where the end block touches the engine's outer observer.
  const dock = () => {
    if (name(read(add(ENDS.west, DIR.east))) === "observer") return "west";
    if (name(read(add(ENDS.east, DIR.west))) === "observer") return "east";
    return null;
  };

  // How a block answers a push: air, fixed, breaks, glazed, slime, honey or plain.
  const FIXED = /^(obsidian|crying_obsidian|bedrock|barrier|hopper|piston_head|moving_piston|respawn_anchor|reinforced_deepslate|dispenser|dropper|chest|trapped_chest|ender_chest|barrel|furnace|jukebox|spawner|beacon|lodestone|enchanting_table)$/;
  const BREAKS = /(lever|torch|_button|_pressure_plate|redstone_wire|repeater|comparator|leaves|water|lava|web|flower|sapling|carpet_never)$/;
  const kind = s => {
    const n = s ? name(s) : "air";
    if (n === "air") return "air";
    if (FIXED.test(n) || prop(s, "extended") === "true") return "fixed";
    if (BREAKS.test(n)) return "breaks";
    if (/glazed_terracotta$/.test(n)) return "glazed";
    return n === "slime_block" ? "slime" : n === "honey_block" ? "honey" : "plain";
  };
  const glue = k => k === "slime" || k === "honey";
  const sticks = (a, b) => (glue(a) || glue(b)) && !(glue(a) && glue(b) && a !== b);

  // What a piston at base moves when it pushes. Mirrors slime.push_preview.
  const push = (cells, base, d) => {
    const at = p => kind(cells.get(p.join())), key = p => p.join();
    const seen = new Set(), queue = [], home = key(base);
    let blocker = null;
    const take = p => { if (!seen.has(key(p))) { seen.add(key(p)); queue.push(p); } };
    const first = add(base, d);
    if (at(first) === "fixed") blocker = first; else if (!["air","breaks"].includes(at(first))) take(first);
    for (let i = 0; i < queue.length && i < 200; i++) {
      const p = queue[i], k = at(p), ahead = add(p, d), a = at(ahead);
      if (a === "fixed" || key(ahead) === home) blocker = blocker || ahead;
      else if (a !== "air" && a !== "breaks") take(ahead);
      if (glue(k)) for (const n in DIR) {
        const q = add(p, DIR[n]), v = at(q);
        if (key(q) !== key(ahead) && key(q) !== home && !["air","fixed","breaks","glazed"].includes(v) && sticks(k, v)) take(q);
      }
    }
    return { load: queue.length, blocker };
  };
  const inspect = cells => {
    const rows = [];
    let heaviest = 0, clear = true;
    for (const [key, s] of cells) {
      if (!/^(sticky_)?piston$/.test(name(s))) continue;
      const pos = key.split(",").map(Number), facing = prop(s, "facing");
      if (prop(s, "extended") === "true") { rows.push(facing + " piston at " + key + ": extended"); continue; }
      const r = push(cells, pos, DIR[facing]);
      const why = r.load > 12 ? "over the limit by " + (r.load - 12)
        : r.blocker ? "blocked by " + name(cells.get(r.blocker.join()) || "itself") + " at " + r.blocker.join() : "clear";
      heaviest = Math.max(heaviest, r.load);
      clear = clear && why === "clear";
      rows.push(facing + " piston at " + key + ": " + r.load + "/12 " + why);
    }
    return { limit: rows.join("; "), load: heaviest, clear };
  };
  // The engine's own glue. The station caps lie outside the track and never move.
  const hull = cells => [...cells].map(([k, s]) => [k.split(",").map(Number), kind(s)])
    .filter(([p, k]) => glue(k) && p[0] >= 0 && p[0] < nose);
  const report = note => {
    const cells = scan(), at = dock(), body = hull(cells);
    return { ...inspect(cells), status: note || (at ? "docked at the " + at + " station" : "in flight"),
      x: body.length ? Math.min(...body.map(([p]) => p[0])) : 0, glue: [...new Set(body.map(([, k]) => k))].join(" and ") };
  };
  // Loading counts as pasting the machine: both observers fire at once and leave the engine
  // half a cycle out of step. Let that pass, then put it back the way it was built.
  const seat = () => {
    if (nuc.sim.step_until({ max_ticks: 0 }).tick > 0) return;
    nuc.sim.load({ settle_ticks: 0 });
    const built = scan();
    rest();
    const now = scan(), set = (key, state) => nuc.sim.poke({ pos: key.split(",").map(Number), action: "set_block", state });
    const moved = [...new Set([...built.keys(), ...now.keys()])].filter(k => built.get(k) !== now.get(k));
    for (const key of moved) if (now.has(key)) set(key, "minecraft:air");
    for (const key of moved) if (built.has(key)) set(key, built.get(key));
    rest();
  };
  const send = from => {
    nuc.sim.poke({ pos: LEVERS[from], action: "use" });
    step(params.run);
  };
  seat();
`;

const panel = {
  id: "flyer",
  title: "Flying machine",
  description: "A two-way slimestone engine between two stations. Launch it, step through a cycle, or add cargo until the 12-block push limit stops it.",
  controls: [
    { id: "travel", label: "Travel in blocks", kind: "range", min: 2, max: 24, default: 10 },
    { id: "cargo", label: "Cargo blocks", kind: "range", min: 0, max: 10, default: 2, color: "#dd8014" },
    { id: "sticky", label: "Built with", kind: "select", default: "slime", options: [
      { label: "Slime", value: "slime" }, { label: "Honey", value: "honey" },
    ] },
    { id: "run", label: "Ticks after launch", kind: "range", min: 1, max: 300, default: 40 },
  ],
  presets: [
    { label: "Light shuttle", values: { travel: 10, cargo: 0 } },
    { label: "At the limit", values: { travel: 10, cargo: 8 } },
    { label: "One block too many", values: { travel: 10, cargo: 9 } },
  ],
  actions: [
    { id: "rebuild", label: "Build", mode: "build", code: `
      const K = params.sticky + "_block", blocks = [], nose = 4 + params.travel;
      const put = (x, y, z, state) => blocks.push({ pos: [x, y, z], state });
      // The caps differ so that both kinds are in the simulation from the start. Swap needs
      // that: a live simulation cannot step a block state it did not load with.
      const station = (x, z, dir, cap) => {
        put(x, 1, z, "hopper[enabled=true,facing=down]");
        put(x + dir, 1, z, "stone");
        put(x + dir, 2, z, cap);
        put(x + 2*dir, 1, z, "lever[face=wall,facing=" + (dir > 0 ? "east" : "west") + ",powered=false]");
      };
      // <O >S K K over K K <S >O: each observer touches the back of the piston it powers.
      put(0, 1, 0, "observer[facing=west,powered=false]");
      put(1, 1, 0, "sticky_piston[extended=false,facing=east]");
      put(2, 1, 0, K); put(3, 1, 0, K);
      put(0, 1, 1, K); put(1, 1, 1, K);
      put(2, 1, 1, "sticky_piston[extended=false,facing=west]");
      put(3, 1, 1, "observer[facing=east,powered=false]");
      for (let i = 0; i < params.cargo; i++) put(3, 2 + i, 0, K);
      station(-1, 0, -1, "slime_block");
      station(nose, 1, 1, "honey_block");
      nuc.schematic.set_blocks({ blocks });
      return { status: "built, ready to launch", glue: params.sticky };
    ` },
    { id: "launch", label: "Launch", mode: "simulation", code: kit + `
      const at = dock();
      if (at !== "west") return report(at ? "already at the east station, use Reverse" : null);
      send("west");
      return report();
    ` },
    { id: "step1", label: "Step 1 gt", mode: "simulation", code: kit + `step(1); return report();` },
    { id: "step2", label: "Step 2 gt", mode: "simulation", code: kit + `step(2); return report();` },
    { id: "cycle", label: "Cycle (10 gt)", mode: "simulation", code: kit + `step(10); return report();` },
    { id: "reverse", label: "Reverse", mode: "simulation", code: kit + `
      // Only a docked engine can turn round, so let a flying one arrive first.
      rest();
      const at = dock();
      if (!at) return report("stopped between stations, use Reset");
      send(at);
      return report();
    ` },
    { id: "swap", label: "Swap slime and honey", mode: "simulation", code: kit + `
      // Blocks in motion cannot be replaced, so wait until everything has landed.
      let cells = scan();
      for (let i = 0; i < 12 && [...cells.values()].some(s => name(s) === "moving_piston"); i++) { step(1); cells = scan(); }
      for (const [pos, k] of hull(cells))
        nuc.sim.poke({ pos, action: "set_block", state: k === "slime" ? "minecraft:honey_block" : "minecraft:slime_block" });
      return report();
    ` },
    { id: "inspect", label: "Inspect push limits", mode: "simulation", code: kit + `return report();` },
    { id: "reset", label: "Reset", mode: "simulation", code: kit + `
      nuc.sim.load({ settle_ticks: 0 });
      seat();
      return report("back at the start");
    ` },
  ],
  outputs: [
    { id: "status", kind: "value", label: "Status" },
    { id: "x", kind: "value", label: "Position x" },
    { id: "glue", kind: "value", label: "Glue" },
    { id: "load", kind: "value", label: "Heaviest push of 12", color: "#dd8014" },
    { id: "clear", kind: "flag", label: "Every push possible", color: "#2fa84f" },
    { id: "limit", kind: "value", label: "Pistons" },
  ],
};
nuc.ui.define(panel);
return nuc.ui.build({ id: panel.id, action: "rebuild" });
