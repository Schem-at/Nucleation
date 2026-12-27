// Run with exec in a schematic workspace. Re-running updates the panel in place.
// A slimestone cruiser flies along +x: one to five engines side by side, slime next to honey,
// between two stations or out into the open. Panel actions reach only nuc.sim.*, so the
// inspector repeats the push search of slime.push_preview in JavaScript.

// Shared by every simulation action.
const kit = `
  const DIR = { east: [1,0,0], west: [-1,0,0], up: [0,1,0], down: [0,-1,0], south: [0,0,1], north: [0,0,-1] };
  const add = (p, d, k = 1) => [p[0] + d[0]*k, p[1] + d[1]*k, p[2] + d[2]*k];
  const name = s => s.replace("minecraft:", "").split("[")[0];
  const prop = (s, k) => (s.match(new RegExp("[[,]" + k + "=([^,\\\\]]+)")) || [])[1];
  const read = p => nuc.sim.read({ pos: p }).state;
  const tick = () => nuc.sim.step_until({ max_ticks: 0 }).tick;
  // One tick at a time, so the Studio shows every stroke. Long flights take a few at a time to
  // finish within the five seconds an action may run.
  const step = n => {
    const by = Math.ceil(n / 120);
    let s;
    for (let left = n; left > 0; left -= by) s = nuc.sim.step({ ticks: Math.min(by, left) });
    return s;
  };

  // Opening a panel pastes the machine, which fires every observer. Load it at rest instead.
  const seat = () => { nuc.sim.load({ settle_ticks: 0, settle: "quiet" }); step(1); };
  if (tick() === 0) seat();

  // Read the track from the world: the sliders may have moved since the last build.
  let lanes = 0;
  while (name(read([-3,2,lanes])) === "lever") lanes++;
  let nose = 4;
  while (nose <= 100 && name(read([nose,1,0])) !== "hopper") nose++;
  const open = nose > 100;
  // The front of the hull. A cruiser makes one block in ten ticks, so it cannot be further.
  const front = () => {
    let x = Math.min(open ? Infinity : nose, 5 + Math.ceil(tick() / 10));
    while (x > 0 && name(read([x,2,0])) === "air") x--;
    return x;
  };
  // Every live block around the machine, by position.
  const scan = () => {
    const cells = new Map(), to = front() + 3;
    for (let x = to - 9; x <= to; x++)
      for (let y = 0; y <= 13; y++)
        for (let z = -1; z <= lanes; z++) {
          const s = read([x,y,z]);
          if (name(s) !== "air") cells.set([x,y,z].join(), s);
        }
    return cells;
  };
  const rest = () => { let n = 0; while (!nuc.sim.step({ ticks: 5 }).quiescent && ++n < 220); return n < 220; };
  // Docked where a station touches the machine's outer observer.
  const dock = () => name(read([0,2,0])) === "observer" ? "west"
    : !open && name(read([nose-1,1,0])) === "observer" ? "east" : null;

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

  // The whole structure a piston at base would push, and the first thing in its way.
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
  // The machine's own glue, not what stands beside the track.
  const hull = cells => [...cells].map(([k, s]) => [k.split(",").map(Number), kind(s)])
    .filter(([p, k]) => glue(k) && p[0] >= 0 && (open || p[0] < nose));
  const report = note => {
    const cells = scan(), at = dock(), body = hull(cells);
    return { ...inspect(cells), status: note || (at ? "docked at the " + at + " station" : "in flight"),
      x: body.length ? Math.min(...body.map(([p]) => p[0])) : 0,
      glue: [...new Set(body.filter(([p]) => p[2] === 0).map(([, k]) => k))].join(" and ") };
  };
  // Every lane has its own lever. Thrown in the same tick, the lanes stay side by side.
  const send = from => {
    for (let z = 0; z < lanes; z++)
      nuc.sim.poke({ pos: from === "west" ? [-3,2,z] : [nose+2,1,z], action: "use" });
    step(params.run);
  };
`;

const panel = {
  id: "flyer",
  title: "Slimestone cruiser",
  description: "Two-way engines side by side, slime next to honey so that every lane keeps its own 12-block push limit. Shuttle between two stations, or take the far one away and cruise.",
  controls: [
    { id: "lanes", label: "Lanes", kind: "range", min: 1, max: 5, default: 3 },
    { id: "cargo", label: "Mast blocks per lane", kind: "range", min: 0, max: 10, default: 2, color: "#dd8014" },
    { id: "sticky", label: "First lane", kind: "select", default: "slime", options: [
      { label: "Slime", value: "slime" }, { label: "Honey", value: "honey" },
    ] },
    { id: "open", label: "Open sky, no far station", kind: "toggle", default: false },
    { id: "travel", label: "Travel in blocks", kind: "range", min: 2, max: 96, default: 12 },
    { id: "run", label: "Ticks after launch", kind: "range", min: 1, max: 1000, default: 40 },
  ],
  presets: [
    { label: "Light shuttle", values: { lanes: 1, cargo: 0, open: false, travel: 12, run: 140 } },
    { label: "Five-lane cruiser, 70 blocks", values: { lanes: 5, cargo: 4, open: true, run: 700 } },
    { label: "At the limit", values: { lanes: 3, cargo: 8, open: false, travel: 12 } },
    { label: "One block too many", values: { lanes: 3, cargo: 9, open: false, travel: 12 } },
  ],
  actions: [
    { id: "rebuild", label: "Build", mode: "build", code: `
      const blocks = [], nose = 4 + params.travel;
      const put = (x, y, z, state) => blocks.push({ pos: [x, y, z], state });
      // A hopper stops the machine, and its lever changes the hopper for the observer to see.
      const station = (x, y, z, dir) => {
        put(x, y, z, "hopper[enabled=true,facing=down]");
        put(x + dir, y, z, "stone");
        put(x + 2*dir, y, z, "lever[face=wall,facing=" + (dir > 0 ? "east" : "west") + ",powered=false]");
      };
      for (let z = 0; z < params.lanes; z++) {
        // Neighbours differ, and slime and honey do not stick to each other.
        const K = ((params.sticky === "slime") === (z % 2 === 0) ? "slime" : "honey") + "_block";
        // The two_way_engine of slime.place_module: <O >S K K over K K <S >O.
        put(0, 2, z, "observer[facing=west,powered=false]");
        put(1, 2, z, "sticky_piston[extended=false,facing=east]");
        put(2, 2, z, K); put(3, 2, z, K);
        put(0, 1, z, K); put(1, 1, z, K);
        put(2, 1, z, "sticky_piston[extended=false,facing=west]");
        put(3, 1, z, "observer[facing=east,powered=false]");
        for (let i = 0; i < params.cargo; i++) put(3, 3 + i, z, K);
        station(-1, 2, z, -1);
        if (!params.open) station(nose, 1, z, 1);
      }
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
      if (open && dock() !== "west") return report("no station ahead to turn round at, use Reset");
      // Only a docked machine can turn round, so let a flying one arrive first.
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
        nuc.sim.poke({ pos, action: "set_block", state: k === "slime" ? "honey_block" : "slime_block" });
      return report();
    ` },
    { id: "inspect", label: "Inspect push limits", mode: "simulation", code: kit + `return report();` },
    { id: "reset", label: "Reset", mode: "simulation", code: kit + `seat(); return report("back at the start");` },
  ],
  outputs: [
    { id: "status", kind: "value", label: "Status" },
    { id: "x", kind: "value", label: "Position x" },
    { id: "glue", kind: "value", label: "First lane" },
    { id: "load", kind: "value", label: "Heaviest push of 12", color: "#dd8014" },
    { id: "clear", kind: "flag", label: "Every push possible", color: "#2fa84f" },
    { id: "limit", kind: "value", label: "Pistons" },
  ],
};
nuc.ui.define(panel);
return nuc.ui.build({ id: panel.id, action: "rebuild" });
