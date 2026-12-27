// Run with exec in a schematic workspace. Re-running updates the panel in place.
// The flagship cruiser: 72 blocks in two lanes of three segments, slime next to honey along the
// ship and across it, between two docks that send it back by themselves. The design and its proof
// are in research/slimestone-cruiser; a test keeps this copy equal to it.

// Set a path, such as "flagship.gif", to film the launch as well. This needs exec: a panel button
// reaches only nuc.sim.*, so "Render flight GIF" hands out the finished slime.render_flight call.
const film = null;

// Shared by every simulation action.
const kit = `
  const DIR = { east: [1,0,0], west: [-1,0,0], up: [0,1,0], down: [0,-1,0], south: [0,0,1], north: [0,0,-1] };
  const add = (p, d) => [p[0] + d[0], p[1] + d[1], p[2] + d[2]];
  const name = s => s.replace("minecraft:", "").split("[")[0];
  const prop = (s, k) => (s.match(new RegExp("[[,]" + k + "=([^,\\\\]]+)")) || [])[1];
  const read = p => nuc.sim.read({ pos: p }).state;
  // One tick at a time, so the Studio shows every stroke. Long flights take a few at a time to
  // finish within the five seconds an action may run.
  const step = n => {
    const by = Math.ceil(n / 120);
    for (let left = n; left > 0; left -= by) nuc.sim.step({ ticks: Math.min(by, left) });
  };

  // Opening a panel pastes the build, which fires every observer. Load it at rest instead.
  const seat = () => { nuc.sim.load({ settle_ticks: 0, settle: "quiet" }); step(1); };
  if (nuc.sim.step_until({ max_ticks: 0 }).tick === 0) seat();

  // The levers that hold the ship at a dock while they are on. The far one tells how far apart
  // the docks are: the slider may have moved since the last build.
  const HOME = [-5,3,-2];
  let D = 8;
  while (D <= 128 && name(read([7+D,2,-2])) !== "lever") D++;
  if (D > 128 || name(read(HOME)) !== "lever") throw new Error("there is no cruiser here, press Build first");
  const FAR = [7+D,2,-2];
  const hold = (pos, on) => {
    if ((prop(read(pos), "powered") === "true") !== on) nuc.sim.poke({ pos, action: "use" });
  };

  // Blocks from home, measured at the stern.
  const away = () => {
    let x = -4;
    while (x < D + 6 && name(read([x,1,0])) === "air") x++;
    return x + 4;
  };
  // Docked once stern and bow are both in.
  const dock = (x = away()) =>
    (x === 0 || x === D) && name(read([x+6,0,0])) === "copper_bulb" ? (x ? "far" : "home") : null;

  // How a block answers a push: air, fixed, breaks, glazed, slime, honey or plain.
  const FIXED = /^(obsidian|piston_head|moving_piston)$/;
  const BREAKS = /^(lever|repeater|comparator|redstone_wire)$/;
  const kinds = new Map();
  const kind = s => {
    if (!kinds.has(s)) kinds.set(s, classify(s));
    return kinds.get(s);
  };
  const classify = s => {
    const n = s ? name(s) : "air";
    if (n === "air") return "air";
    if (FIXED.test(n) || prop(s, "extended") === "true") return "fixed";
    if (BREAKS.test(n)) return "breaks";
    if (/glazed_terracotta$/.test(n)) return "glazed";
    return n === "slime_block" ? "slime" : n === "honey_block" ? "honey" : "plain";
  };
  const glue = k => k === "slime" || k === "honey";

  // The ship when it is x0 blocks from home, and what stands against it fore and aft, by position.
  const scan = x0 => {
    const cells = new Map();
    for (let x = x0 - 5; x <= x0 + 8; x++)
      for (let y = -1; y <= 3; y++)
        for (let z = -2; z <= 3; z++) {
          const s = read([x,y,z]);
          if (name(s) !== "air") cells.set([x,y,z].join(), s);
        }
    return cells;
  };
  const cell = key => key.split(",").map(Number);
  const order = (a, b) => a[0] - b[0] || a[1] - b[1] || a[2] - b[2];

  // Glue of one kind that touches, and the blocks it holds.
  const islands = cells => {
    const out = [], seen = new Set();
    for (const [start, s] of cells) {
      const k = kind(s);
      if (!glue(k) || seen.has(start)) continue;
      const core = [start], held = new Set();
      seen.add(start);
      for (let i = 0; i < core.length; i++)
        for (const d in DIR) {
          const q = add(cell(core[i]), DIR[d]).join(), v = kind(cells.get(q));
          if (v === k && !seen.has(q)) { seen.add(q); core.push(q); }
          if (v === "plain") held.add(q);
        }
      out.push({ kind: k, core: core.map(cell).sort(order), held });
    }
    return out.sort((a, b) => order(a.core[0], b.core[0]));
  };

  // Everything a piston at base would push. With owners, only the segment it is there to move:
  // the island in front of it, and terracotta caught inside.
  const push = (cells, base, d, owners) => {
    const home = base.join(), at = k => kind(cells.get(k)), seen = new Set(), queue = [];
    let blocker = null, mine = null;
    const take = key => {
      if (seen.has(key)) return;
      if (owners) {
        const ids = owners.get(key) || [];
        if (mine === null) mine = ids[0];
        if (!ids.includes(mine) && at(key) !== "glazed") return;
      }
      seen.add(key);
      queue.push(key);
    };
    const front = key => {
      if (key === home || at(key) === "fixed") blocker = blocker || key;
      else if (!["air", "breaks"].includes(at(key))) take(key);
    };
    front(add(base, d).join());
    for (let i = 0; i < queue.length; i++) {
      const p = cell(queue[i]), k = at(queue[i]);
      front(add(p, d).join());
      if (glue(k)) for (const n in DIR) {
        const q = add(p, DIR[n]).join(), v = at(q);
        if (q !== home && (v === k || v === "plain")) take(q);
      }
    }
    return { load: queue.length, blocker };
  };

  const audit = cells => {
    const owners = new Map();
    islands(cells).forEach((island, id) => {
      for (const key of [...island.core.map(p => p.join()), ...island.held])
        owners.set(key, [...(owners.get(key) || []), id]);
    });
    const rows = [];
    let load = 0;
    for (const [key, s] of cells) {
      if (!/^(sticky_)?piston$/.test(name(s))) continue;
      const facing = prop(s, "facing"), head = facing + " piston at " + key + ": ";
      if (prop(s, "extended") === "true") { rows.push(head + "extended"); continue; }
      const all = push(cells, cell(key), DIR[facing]);
      const own = push(cells, cell(key), DIR[facing], owners).load;
      load = Math.max(load, own);
      const why = own > 12 ? "over the limit by " + (own - 12)
        : all.blocker ? "held by " + name(cells.get(all.blocker) || "itself") + " at " + all.blocker
        : all.load > 12 ? "waits for the segment ahead" : "free";
      rows.push(head + own + "/12 " + why);
    }
    return { audit: rows.join("; "), load, clear: load <= 12 };
  };

  const report = note => {
    const x = away(), at = dock(x), cells = scan(x);
    const flying = [...cells.values()].filter(s => name(s) === "moving_piston").length;
    const found = islands(cells);
    const where = at ? "docked at the " + at + " pier" : "under way";
    return {
      status: note || where, x, moving: flying, islands: found.length,
      ...audit(cells),
      adhesion: found.map(i => i.kind + " x" + i.core.length + " holds " + i.held.size + " from " + i.core[0].join()).join("; "),
    };
  };
`;

const panel = {
  id: "flagship",
  title: "Flagship cruiser",
  description: "72 blocks, six segments of exactly twelve, six sticky pistons. Slime never sticks to honey, so every segment keeps a push limit of its own. The docks catch the ship and send it home.",
  controls: [
    { id: "distance", label: "Blocks between the docks", kind: "range", min: 16, max: 96, step: 8, default: 48 },
    { id: "cast", label: "Hull", kind: "select", default: "both", options: [
      { label: "Slime and honey", value: "both" }, { label: "All slime, which jams", value: "slime" },
    ] },
    { id: "run", label: "Ticks after launch", kind: "range", min: 1, max: 1200, default: 600 },
    { id: "film", label: "Film to", kind: "text", default: "flagship-cruiser.gif" },
    { id: "film_ticks", label: "Ticks to film", kind: "range", min: 20, max: 300, default: 160 },
  ],
  presets: [
    { label: "Flagship, 48 blocks", values: { distance: 48, cast: "both", run: 600 } },
    { label: "Short hop", values: { distance: 16, cast: "both", run: 280 } },
    { label: "Jammed in slime", values: { distance: 16, cast: "slime", run: 280 } },
  ],
  actions: [
    { id: "rebuild", label: "Build", mode: "build", code: `
      const D = params.distance, cells = new Map();
      const DUST = "redstone_wire[east=none,north=none,power=0,south=none,west=none]";
      const OFF = "copper_bulb[lit=false,powered=false]", LIT = "copper_bulb[lit=true,powered=false]";
      const LAMP = "redstone_lamp[lit=false]", FLOOR = "smooth_quartz";
      const piston = facing => "sticky_piston[extended=false,facing=" + facing + "]";
      const observer = facing => "observer[facing=" + facing + ",powered=false]";
      const repeater = (facing, delay, on) => "repeater[delay=" + delay + ",facing=" + facing + ",locked=false,powered=" + !!on + "]";
      // The south half is the north half reflected between the lanes: z = 0 is the lane, -1 is
      // outboard of it.
      const half = (south, shift) => (x, y, z, state) => {
        const pos = [x + shift, y, south ? 1 - z : z];
        cells.set(pos.join(), { pos, state });
      };

      // The ship: stern, engine room and bow, twelve blocks each, in two lanes.
      for (const south of [false, true]) {
        const s = half(south, 0), out = south ? "south" : "north";
        const honey = params.cast === "slime" ? "slime_block" : "honey_block";
        const [heart, ends] = south ? [honey, "slime_block"] : ["slime_block", honey];
        // Engine room. The observer lights the lamp when the segment lands, and the lamp fires
        // both pistons: one shoves the leading segment, the other reaches back for the last.
        s(0, 0, 0, piston("west")); s(1, 0, 0, LAMP); s(2, 0, 0, piston("east"));
        s(1, 0, -1, observer(out)); s(1, 1, -1, heart);
        for (let x = 0; x < 3; x++) s(x, 1, 0, heart);
        s(0, 2, 0, "white_concrete"); s(1, 2, 0, heart); s(2, 2, 0, "light_blue_stained_glass");
        s(1, 3, 0, LIT);
        // Bow, with the piston that brings the engine room along. The glazed terracotta sticks to
        // nothing and rides because it is caught between two blocks of its own segment.
        for (let x = 3; x < 6; x++) s(x, 0, 0, ends);
        s(3, 1, 0, piston("west")); s(4, 1, 0, observer("east")); s(6, 0, 0, LIT);
        s(3, 0, -1, "blue_concrete"); s(4, 0, -1, "blue_glazed_terracotta[facing=east]");
        s(5, 0, -1, ends); s(6, 0, -1, "blue_concrete");
        s(5, -1, -1, "blue_concrete"); s(5, 0, -2, "white_concrete");
        // Stern, with an open bay.
        for (let x = -3; x < 0; x++) s(x, 0, 0, ends);
        s(-3, 1, 0, ends); s(-3, 0, -1, ends);
        s(-1, 0, -1, "blue_concrete"); s(-2, 0, -1, "blue_glazed_terracotta[facing=east]");
        s(-3, 1, -1, "white_concrete"); s(-3, 2, 0, LIT);
        s(-4, 0, 0, "blue_concrete"); s(-4, 1, 0, "white_concrete"); s(-4, 0, -1, "blue_concrete");
      }
      const ship = cells.size;

      // A dock: sensor, bulb, comparator (less the hold lever), forty ticks of repeaters, lamp,
      // observer, and obsidian against the ship's piston.
      for (const home of [true, false]) {
        const shift = home ? 0 : D, [stop, out] = home ? [-5, -1] : [7, 1];
        const sensor = home ? 2 : 1, pad = home ? 2 : 0, turn = stop + (sensor + 2) * out;
        for (const south of [false, true]) {
          const s = half(south, shift), side = south ? "south" : "north";
          s(stop, 0, -1, "obsidian"); s(stop, 0, 0, "obsidian");
          s(stop - out, sensor, 0, observer("down"));
          s(stop - out, sensor + 1, 0, home ? LIT : OFF);
          for (let z = -5; z <= 0; z++) { s(turn, 0, z, DUST); s(turn, -1, z, FLOOR); }
          for (let i = 1; i <= 5; i++) {
            s(turn - out * i, 0, -5, repeater(home ? "west" : "east", 4));
            s(turn - out * i, -1, -5, FLOOR);
          }
          // Down below the keel, to end under the piston.
          let x = turn - out * 6, y = 0;
          const run = [[x, y]];
          while (!home && x > 3) { x -= out; run.push([x, y]); }
          while (x !== pad) { x -= out; y = Math.max(y - 1, -3); run.push([x, y]); }
          for (const [x, y] of run) { s(x, y, -5, DUST); s(x, y - 1, -5, FLOOR); }
          for (let z = -4; z < 0; z++) { s(pad, -3, z, DUST); s(pad, -4, z, FLOOR); }
          s(pad, -3, 0, LAMP); s(pad, -2, 0, observer("down")); s(pad, -1, 0, "obsidian");
          // Westbound the stern leads, and the bow has to be told to shove once it has gone.
          if (!home) {
            s(3, 0, -4, repeater(side, 4)); s(3, -1, -4, FLOOR); s(3, 0, -3, FLOOR);
            s(3, 1, -3, LAMP); s(3, 1, -2, observer(side)); s(3, 1, -1, "obsidian");
          }
          // The pier.
          const [from, to] = home ? [-10, 4] : [-2, 11];
          for (let x = from; x <= to; x++) {
            for (let z = -7; z <= 0; z++) s(x, -5, z, z === -7 ? "polished_deepslate" : "deepslate_tiles");
            for (let y = -4; y <= -2; y++) s(x, y, -7, y === -2 ? "polished_deepslate" : "deepslate_tiles");
            s(x, -1, -7, "blue_glazed_terracotta[facing=" + (x % 2 ? "east" : "north") + "]");
            s(x, 0, -7, (x - from) % 3 === 1 ? "sea_lantern" : "quartz_block");
          }
          for (const x of [from, to]) {
            for (let y = 1; y <= 4; y++) s(x, y, -7, "quartz_pillar[axis=y]");
            s(x, 5, -7, "sea_lantern"); s(x, 6, -7, "blue_concrete");
          }
        }
        // One bulb is read; the other only shines.
        const s = half(false, shift), y = sensor + 1;
        s(stop, y, 0, "comparator[facing=" + (home ? "east" : "west") + ",mode=subtract,powered=false]");
        s(stop, y, -1, repeater("north", 1, home));
        s(stop, y, -2, "lever[face=floor,facing=north,powered=" + home + "]");
        for (let z = -2; z <= 0; z++) s(stop, y - 1, z, FLOOR);
        for (let i = 1; i <= sensor + 1; i++) {
          s(stop + i * out, y + 1 - i, 0, DUST); s(stop + i * out, y - i, 0, FLOOR);
        }
      }
      // Buoys either side of the open water.
      for (let x = 10; x < D - 4; x += 8) for (const south of [false, true]) {
        const s = half(south, 0);
        s(x, -5, -5, "polished_deepslate"); s(x, -4, -5, "blue_glazed_terracotta[facing=north]");
        s(x, -3, -5, "sea_lantern");
      }
      nuc.schematic.set_blocks({ blocks: [...cells.values()] });
      return { status: "built, held at the home pier", ship };
    ` },
    { id: "launch", label: "Launch one-way", mode: "simulation", code: kit + `
      const from = dock();
      if (!from) return report("already under way, it stops at the next dock that is held");
      // Hold it where it arrives, then let go where it is.
      hold(from === "home" ? FAR : HOME, true);
      hold(from === "home" ? HOME : FAR, false);
      step(params.run);
      return report();
    ` },
    { id: "shuttle", label: "Shuttle loop", mode: "simulation", code: kit + `
      // With both levers off each dock sends the ship back two seconds after it came in.
      hold(HOME, false); hold(FAR, false);
      step(params.run);
      return report();
    ` },
    { id: "park", label: "Hold at the next dock", mode: "simulation", code: kit + `
      hold(HOME, true); hold(FAR, true);
      step(params.run);
      return report();
    ` },
    { id: "step1", label: "Step 1 gt", mode: "simulation", code: kit + `step(1); return report();` },
    { id: "step10", label: "Step 10 gt", mode: "simulation", code: kit + `step(10); return report();` },
    { id: "islands", label: "Inspect adhesion islands", mode: "simulation", code: kit + `
      const r = report();
      return r.moving ? { ...r, status: r.moving + " blocks are in motion and hold nothing, step until they land" } : r;
    ` },
    { id: "audit", label: "Audit push limits", mode: "simulation", code: kit + `
      const r = report();
      return { ...r, status: r.clear ? "no segment is over 12 blocks" : "jammed: one piston would have to move " + r.load + " blocks" };
    ` },
    { id: "film", label: "Render flight GIF", mode: "simulation", code: kit + `
      const call = {
        path: params.film, ticks: params.film_ticks,
        trigger: { kind: "use", pos: HOME, tick: 1 },
        camera: [{ tick: 0, yaw: 30, pitch: 25 }, { tick: params.film_ticks, yaw: 60 }],
      };
      return { ...report("ready to film: run slime.render_flight with the arguments shown"), film: JSON.stringify(call) };
    ` },
    { id: "reset", label: "Reset", mode: "simulation", code: kit + `seat(); return report("back at the home pier");` },
  ],
  outputs: [
    { id: "status", kind: "value", label: "Status" },
    { id: "x", kind: "value", label: "Blocks from home" },
    { id: "ship", kind: "value", label: "Blocks in the ship" },
    { id: "moving", kind: "value", label: "Blocks in motion" },
    { id: "islands", kind: "value", label: "Adhesion islands" },
    { id: "adhesion", kind: "value", label: "Each island" },
    { id: "load", kind: "value", label: "Heaviest segment of 12", color: "#dd8014" },
    { id: "clear", kind: "flag", label: "No segment over the limit", color: "#2fa84f" },
    { id: "audit", kind: "value", label: "Pistons" },
    { id: "film", kind: "value", label: "slime.render_flight arguments" },
  ],
};
nuc.ui.define(panel);
const built = nuc.ui.build({ id: panel.id, action: "rebuild" });
if (!film) return built;
const call = JSON.parse(nuc.ui.simulate({ id: panel.id, action: "film", values: { film } }).outputs.film);
return { ...built, film: nuc.slime.render_flight(call) };
