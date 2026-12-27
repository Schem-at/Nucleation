// Run with exec in a schematic workspace. It draws the flagship elevator and adds its panel;
// running it again puts back both. Three floors, a call button on each, and a car of 15 slime and
// honey blocks that stops where it is called. The design and its proof are in
// research/slimestone-cruiser; a test keeps the drawing below equal to flagship_elevator.slime.

// Set a file name, such as "elevator.gif", to press "Render flight GIF" right away.
const film = null;

// Shared by every action.
const kit = `
  const FLOORS = 3, PITCH = 7;
  const button = n => [-5, n * PITCH + 5, 3];
  const door = n => [-3, n * PITCH + 5, 2];
  const held = n => [-4, n * PITCH + 1, -5];
  const DIR = { east: [1,0,0], west: [-1,0,0], up: [0,1,0], down: [0,-1,0], south: [0,0,1], north: [0,0,-1] };
  const add = (p, d) => [p[0] + d[0], p[1] + d[1], p[2] + d[2]];
  const name = s => s.replace("minecraft:", "").split("[")[0];
  const prop = (s, k) => (s.match(new RegExp("[[,]" + k + "=([^,\\\\]]+)")) || [])[1];
  const read = p => nuc.sim.read({ pos: p }).state;

  // A few ticks at a time, so the Studio shows the ride, until the car rests or n are over.
  const step = n => {
    const by = Math.ceil(n / 120);
    let ran = 0, idle = false;
    while (ran < n && !idle) {
      const now = nuc.sim.step({ ticks: Math.min(by, n - ran) });
      ran += now.advanced;
      idle = now.quiescent;
    }
    return ran;
  };

  // Opening a panel pastes the build, which fires every observer. Load it at rest instead.
  const seat = () => { nuc.sim.load({ settle_ticks: 0, settle: "quiet" }); step(20); };
  if (nuc.sim.step_until({ max_ticks: 0 }).tick === 0) seat();
  for (let n = 0; n < FLOORS; n++) if (name(read(button(n))) !== "stone_button")
    throw new Error("there is no elevator here, run flagship-elevator.js again");

  // One bit a floor, the ground floor lowest.
  const bulbs = at => {
    let bits = 0;
    for (let n = 0; n < FLOORS; n++) if (prop(read(at(n)), "lit") === "true") bits |= 1 << n;
    return bits;
  };
  // Blocks above the ground floor. Only the car ever stands in this column.
  const height = () => {
    let y = 0;
    while (y < FLOORS * PITCH && name(read([1,y,1])) === "air") y++;
    return y;
  };

  // How a block answers a push: air, fixed, glazed, slime, honey or plain.
  const kind = s => {
    const n = s ? name(s) : "air";
    if (n === "air" || n === "slime_block" || n === "honey_block") return n.replace("_block", "");
    if (/^(obsidian|piston_head|moving_piston)$/.test(n) || prop(s, "extended") === "true") return "fixed";
    return /glazed_terracotta$/.test(n) ? "glazed" : "plain";
  };
  const glue = k => k === "slime" || k === "honey";
  const cell = key => key.split(",").map(Number);
  const order = (a, b) => a[0] - b[0] || a[1] - b[1] || a[2] - b[2];

  // The car, and what stands against it.
  const scan = y0 => {
    const cells = new Map();
    for (let x = -2; x <= 3; x++) for (let y = y0 - 2; y <= y0 + 5; y++) for (let z = -1; z <= 2; z++) {
      const s = read([x,y,z]);
      if (name(s) !== "air") cells.set([x,y,z].join(), s);
    }
    return cells;
  };

  // Glue of one kind that touches, and the blocks it holds.
  const islands = cells => {
    const out = [], seen = new Set();
    for (const [start, s] of cells) {
      const k = kind(s);
      if (!glue(k) || seen.has(start)) continue;
      const core = [start], holds = new Set();
      seen.add(start);
      for (let i = 0; i < core.length; i++) for (const d in DIR) {
        const q = add(cell(core[i]), DIR[d]).join(), v = kind(cells.get(q));
        if (v === k && !seen.has(q)) { seen.add(q); core.push(q); }
        if (v === "plain") holds.add(q);
      }
      out.push({ kind: k, core: core.map(cell).sort(order), holds });
    }
    return out;
  };

  // Everything a piston at base would push, and the first thing that refuses.
  const push = (cells, base, d) => {
    const home = base.join(), at = key => kind(cells.get(key)), load = new Set();
    let blocker = null;
    const front = key => {
      if (key === home || at(key) === "fixed") blocker = blocker || key;
      else if (at(key) !== "air") load.add(key);
    };
    front(add(base, d).join());
    // A set also visits what is added on the way.
    for (const key of load) {
      const p = cell(key), k = at(key);
      front(add(p, d).join());
      if (glue(k)) for (const n in DIR) {
        const q = add(p, DIR[n]).join(), v = at(q);
        if (q !== home && (v === k || v === "plain")) load.add(q);
      }
    }
    return { load: load.size, blocker };
  };

  // Only the car's own pistons are sticky. The plain ones are the stops.
  const audit = cells => {
    const rows = [];
    let load = 0;
    for (const [key, s] of cells) {
      if (name(s) !== "sticky_piston") continue;
      const facing = prop(s, "facing"), head = facing + " piston at " + key + ": ";
      if (prop(s, "extended") === "true") { rows.push(head + "extended"); continue; }
      const p = push(cells, cell(key), DIR[facing]);
      load = Math.max(load, p.load);
      rows.push(head + p.load + "/12 " + (p.load > 12 ? "over the limit by " + (p.load - 12)
        : p.blocker ? "held by " + name(cells.get(p.blocker)) + " at " + p.blocker : "free"));
    }
    return { audit: rows.join("; "), load, clear: load <= 12 };
  };

  const report = note => {
    const y = height(), doors = bulbs(door), cells = scan(y);
    const moving = [...cells.values()].filter(s => name(s) === "moving_piston").length;
    const resting = nuc.sim.step_until({ max_ticks: 0 }).quiescent;
    const floor = resting && y % PITCH === 0 && doors === 1 << y / PITCH ? y / PITCH : null;
    const where = floor === null ? "under way" : "waiting at floor " + floor;
    const seen = {
      status: note ? note + ", " + where : where,
      floor: floor === null ? "-" : floor, doors, calls: bulbs(held), height: y, moving, resting,
    };
    // Blocks in motion hold nothing and refuse every push, so there is nothing to weigh yet.
    if (moving) return seen;
    const found = islands(cells);
    return {
      ...seen, islands: found.length, ...audit(cells),
      adhesion: found.map(i => i.kind + " x" + i.core.length + " holds " + i.holds.size + " from " + i.core[0].join()).join("; "),
    };
  };
  const landed = (r, said) => ({ ...r, status: r.moving ? r.moving + " blocks are in motion, step until they land" : said(r) });
  const call = n => {
    nuc.sim.poke({ pos: button(n), action: "use" });
    const ran = step(params.run);
    return report("called to floor " + n + ", " + ran + " ticks later");
  };
`;

const panel = {
  id: "elevator",
  title: "Flagship elevator",
  description: "Three floors and a car of 15 blocks. Its honey half and its slime half never stick to each other, so each push moves one half: 8 and 7 of the 12 blocks a piston can move. Press a call button, and the bulb by that door lights when the car is in.",
  controls: [
    { id: "run", label: "Ticks to watch after a call", kind: "range", min: 1, max: 600, default: 300 },
    { id: "film", label: "Film file", kind: "text", default: "flagship-elevator.gif" },
    { id: "film_to", label: "Film the ride up to", kind: "select", default: "1", options: [
      { label: "Floor 1", value: "1" }, { label: "Floor 2", value: "2" },
    ] },
  ],
  presets: [
    { label: "Ride to the door", values: { run: 300 } },
    { label: "Stop half way", values: { run: 120 } },
  ],
  actions: [
    ...[0, 1, 2].map(n => ({ id: "call" + n, label: "Call floor " + n, mode: "simulation", code: kit + `return call(${n});` })),
    { id: "step1", label: "Step 1 gt", mode: "simulation", code: kit + `step(1); return report();` },
    { id: "step10", label: "Step 10 gt", mode: "simulation", code: kit + `step(10); return report();` },
    { id: "wait", label: "Ride on", mode: "simulation", code: kit + `step(params.run); return report();` },
    { id: "islands", label: "Inspect adhesion islands", mode: "simulation", code: kit + `
      return landed(report(), r => r.islands + " adhesion islands");
    ` },
    { id: "audit", label: "Audit push limits", mode: "simulation", code: kit + `
      return landed(report(), r => r.clear ? "no push is over 12 blocks" : "a piston would have to move " + r.load + " blocks");
    ` },
    { id: "film", label: "Render flight GIF", mode: "simulation", code: kit + `
      // The film starts from the build, with the car at the ground floor, wherever it is now.
      const to = +params.film_to, ticks = to * 80 + 50;
      const { path } = nuc.slime.render_flight({
        path: params.film, ticks, trigger: { kind: "use", pos: button(to), tick: 1 },
        width: 360, height: 640, fps: 10, zoom: 0.7, camera: [{ tick: 0, yaw: 25, pitch: 15 }, { tick: ticks, yaw: 0 }],
      });
      return { ...report(), status: "filmed the ride to floor " + to, film: path };
    ` },
    { id: "reset", label: "Reset", mode: "simulation", code: kit + `seat(); return report("reset");` },
  ],
  outputs: [
    { id: "status", kind: "value", label: "Status" },
    { id: "doors", kind: "bits", width: 3, label: "Door bulbs, floors 2 1 0", color: "#dd8014" },
    { id: "calls", kind: "bits", width: 3, label: "Calls held, floors 2 1 0", color: "#c0392b" },
    { id: "floor", kind: "value", label: "Car waits at floor" },
    { id: "height", kind: "value", label: "Blocks above floor 0" },
    { id: "resting", kind: "flag", label: "At rest" },
    { id: "moving", kind: "value", label: "Blocks in motion" },
    { id: "islands", kind: "value", label: "Adhesion islands" },
    { id: "adhesion", kind: "value", label: "Each island" },
    { id: "load", kind: "value", label: "Heaviest push of 12", color: "#dd8014" },
    { id: "clear", kind: "flag", label: "No push over the limit", color: "#2fa84f" },
    { id: "audit", kind: "value", label: "Car pistons" },
    { id: "film", kind: "value", label: "Film" },
  ],
};

// The whole build at rest, one layer per z from the back, each from the roof down.
const layout = `
slime/1 front @-10,-2,-13 17x27x24
G1 = cyan_glazed_terracotta[facing=west]
G2 = cyan_glazed_terracotta[facing=south]
G3 = cyan_glazed_terracotta[facing=east]
G4 = cyan_glazed_terracotta[facing=north]
X1 = polished_deepslate
X10 = smooth_quartz_stairs[facing=north,half=bottom,shape=straight,waterlogged=false]
X11 = copper_bulb[lit=false,powered=false]
X12 = white_stained_glass
X13 = copper_bulb[lit=true,powered=false]
X14 = orange_concrete
X2 = deepslate_tiles
X3 = smooth_stone
X4 = white_concrete
X5 = smooth_quartz
X6 = quartz_pillar[axis=y]
X7 = cyan_stained_glass
X8 = sea_lantern
X9 = light_gray_concrete
~1 = redstone_wire[east=side,north=none,power=0,south=side,west=none]
~10 = repeater[delay=1,facing=south,locked=false,powered=false]
~11 = redstone_wire[east=side,north=side,power=0,south=none,west=side]
~12 = redstone_wire[east=none,north=side,power=0,south=none,west=side]
~13 = redstone_wire[east=none,north=none,power=0,south=none,west=none]
~14 = repeater[delay=1,facing=east,locked=false,powered=false]
~15 = stone_button[face=wall,facing=south,powered=false]
~16 = comparator[facing=east,mode=compare,powered=false]
~17 = redstone_wire[east=up,north=none,power=0,south=side,west=none]
~18 = comparator[facing=south,mode=subtract,powered=false]
~19 = repeater[delay=4,facing=south,locked=false,powered=false]
~2 = redstone_wire[east=none,north=side,power=0,south=side,west=none]
~20 = comparator[facing=west,mode=compare,powered=false]
~21 = redstone_wire[east=up,north=none,power=0,south=none,west=side]
~22 = redstone_wire[east=side,north=side,power=0,south=side,west=side]
~23 = redstone_wire[east=side,north=none,power=0,south=side,west=side]
~24 = redstone_wall_torch[facing=south,lit=true]
~25 = repeater[delay=1,facing=north,locked=false,powered=true]
~26 = comparator[facing=east,mode=subtract,powered=false]
~27 = redstone_wire[east=side,north=none,power=0,south=up,west=none]
~28 = redstone_wire[east=none,north=side,power=0,south=up,west=side]
~29 = redstone_wire[east=up,north=side,power=0,south=none,west=none]
~3 = repeater[delay=1,facing=north,locked=false,powered=false]
~30 = redstone_wire[east=none,north=none,power=0,south=side,west=side]
~31 = redstone_wire[east=none,north=side,power=0,south=side,west=side]
~32 = repeater[delay=4,facing=north,locked=false,powered=false]
~33 = comparator[facing=north,mode=subtract,powered=false]
~34 = redstone_wire[east=none,north=up,power=0,south=none,west=side]
~35 = redstone_wire[east=none,north=up,power=0,south=side,west=none]
~36 = redstone_wire[east=up,north=side,power=0,south=side,west=none]
~37 = redstone_wire[east=none,north=none,power=0,south=up,west=side]
~38 = redstone_wire[east=side,north=none,power=14,south=side,west=none]
~39 = comparator[facing=west,mode=subtract,powered=false]
~4 = redstone_wire[east=side,north=side,power=0,south=none,west=none]
~40 = redstone_wire[east=side,north=none,power=15,south=none,west=side]
~41 = redstone_wall_torch[facing=east,lit=true]
~5 = redstone_wire[east=side,north=none,power=0,south=none,west=side]
~6 = repeater[delay=1,facing=west,locked=false,powered=false]
~7 = redstone_wire[east=side,north=none,power=0,south=up,west=side]
~8 = redstone_wire[east=none,north=side,power=0,south=up,west=none]
~9 = redstone_wire[east=side,north=side,power=0,south=side,west=none]
z=-13
.
.
.
.
.
.
.
.
.
.
.
.
.
.
.
.
.
.
.
.
.
.
.
.
.
.
X1 X1 X2 X1 X1 X1 X1 X1 X1 X2 X1 X1 X1 X1 X1 X1 X2
z=-12
.
.
.
.
.
.
.
.
.
.
.
.
.
.
.
.
.  ~1 ~5 ~7 ~5 ~6 ~5 ~5 ~5 ~5 ~30
.  X3 X3 X3 X3 X3 X3 X3 X3 X3 X3
.
.
.
.
.
.  ~1 ~5 ~7 ~5 ~6 ~5 ~5 ~5 ~5 ~30
.  X3 X3 X3 X3 X3 X3 X3 X3 X3 X3
.
X1 X2 X1 X1 X1 X1 X1 X1 X2 X1 X1  X1 X1 X1 X1 X2 X1
z=-11
.
.
.
.
.
.
.
.
.
.
.
.
.
.
.
.  .  .  ~8
.  ~2 .  X3 .  .  .  .  .  .  ~2
.  X3 .  .  .  .  .  .  .  .  X3
.
.
.
.
.  .  .  ~8
.  ~2 .  X3 .  .  .  .  .  .  ~2
.  X3 .  .  .  .  .  .  .  .  X3
.
X2 X1 X1 X1 X1 X1 X1 X2 X1 X1 X1 X1 X1 X1 X2 X1 X1
z=-10
.
.
.
.
.
.
.
.
.
.
.
.  .  .  .  .  .  .  .  ~27 ~5 ~23 ~37
.  .  .  .  .  .  .  .  X3  X3 X3  X3
.
.  .  .  ~8
.  .  .  X3
.  ~3 .  .  .  .  .  .  .   .  ~2
.  X3 .  .  .  .  .  .  .   .  X3
.  .  .  .  .  .  .  .  ~27 ~5 ~23 ~37
.  .  .  .  .  .  .  .  X3  X3 X3  X3
.
.  .  .  ~8
.  .  .  X3
.  ~3 .  .  .  .  .  .  .   .  ~2
.  X3 .  .  .  .  .  .  .   .  X3
.
X1 X1 X1 X1 X1 X1 X2 X1 X1  X1 X1  X1  X1 X2 X1 X1 X1
z=-9
.
.
.
.
.
.
.
.
.
.
.  .  .  .  .  .  .  .  ~8 .  .   ~28
.  .  .  .  .  .  .  .  X3 .  ~36 X3
.  .  .  .  .  .  .  .  .  .  X3
.  .  .  ~8
.  .  .  X3
.
.  ~2 .  .  .  .  .  .  .  .  ~32
.  X3 .  .  .  .  .  .  ~8 .  X3  ~8
.  .  .  .  .  .  .  .  X3 .  ~2  X3
.  .  .  .  .  .  .  .  .  .  X3
.  .  .  ~8
.  .  .  X3
.
.  ~2 .  .  .  .  .  .  .  .  ~32
.  X3 .  .  .  .  .  .  .  .  X3
.
X1 X1 X1 X1 X1 X2 X1 X1 X1 X1 X1  X1  X2 X1 X1 X1 X1
z=-8
.
.
.
.
.
.
.
.
.
.  .  .  .  .  .  .  .  ~2 .  .   ~8
.  .  .  .  .  .  .  .  X3 .  .   X3
.  .  .  .  .  .  .  .  .  .  ~10
.  .  .  ~8 .  .  .  .  .  .  X3
.  .  .  X3
.
.
.  ~2 .  .  .  .  .  .  ~2 .  ~32 ~8
.  X3 .  .  .  .  .  .  X3 .  X3  X3
.  .  .  .  .  .  .  .  .  .  ~10
.  .  .  ~8 .  .  .  .  .  .  X3
.  .  .  X3
.
.
.  ~2 .  .  .  .  .  .  .  .  ~32
.  X3 .  .  .  .  .  .  .  .  X3
.
X1 X1 X1 X1 X2 X1 X1 X1 X1 X1 X1  X2 X1 X1 X1 X1 X1
z=-7
.
.
.
.
.
.
.  .  .  .  .  .  .   .   .   .   .   ~13
.  .  .  .  .  .  .   .   ~23 ~5  ~13 X3  ~5 ~30
.  .  .  .  .  .  .   ~21 X3  X3  X3  ~2  X3 X3
.  .  .  .  .  .  ~17 X3  ~9  ~30 .   X3
.  .  .  .  .  .  X3  .   X3  X3
.  .  .  ~8 .  .  .   .   .   .   ~2
.  .  .  X3 .  .  .   .   .   .   X3
.  .  .  .  .  .  .   .   .   .   .   ~13
.  .  .  .  .  .  .   .   ~23 ~5  ~13 X3  ~5 ~30
.  .  .  .  .  .  .   ~21 X3  X3  X3  ~2  X3 X3
.  ~2 .  .  .  .  ~17 X3  ~9  ~30 ~32 X3
.  X3 .  .  .  .  X3  .   X3  X3  X3
.  .  .  ~8 .  .  .   .   .   .   ~2
.  .  .  X3 .  .  .   .   .   .   X3
.  .  .  .  .  .  .   .   .   .   .   ~13
.  .  .  .  .  .  .   .   ~23 ~5  ~13 X3  ~5 ~30
.  .  .  .  .  .  .   ~21 X3  X3  X3  .   X3 X3
.  ~2 .  .  .  .  ~17 X3  .   .   ~32
.  X3 .  .  .  .  X3  .   .   .   X3
.
X1 X1 X1 X2 X1 X1 X1  X1  X1  X1  X2  X1  X1 X1  X1 X1 X1
z=-6
.
.
.
.
.
.
.
.  .  .  .  .  .  .   .   ~2  .  .   .   .  ~2
.  .  .  .  .  .  .   .   X3  .  .   ~32 .  X3
.  .  .  .  .  .  ~18 ~14 ~12 ~3 .   X3
.  .  .  ~8 .  .  X3  X3  X3  X3
.  .  .  X3 .  .  .   .   .   .  ~2
.  .  .  .  .  .  .   .   .   .  X3
.
.  .  .  .  .  .  .   .   ~2  .  .   .   .  ~2
.  .  .  .  .  .  .   .   X3  .  .   ~32 .  X3
.  ~2 .  .  .  .  ~18 ~14 ~12 ~3 ~32 X3
.  X3 .  ~8 .  .  X3  X3  X3  X3 X3
.  .  .  X3 .  .  .   .   .   .  ~2
.  .  .  .  .  .  .   .   .   .  X3
.
.  .  .  .  .  .  .   .   ~2  .  .   .   .  ~2
.  .  .  .  .  .  .   .   X3  .  .   .   .  X3
.  ~2 .  .  .  .  ~18 .   .   .  ~32
.  X3 .  .  .  .  X3  .   .   .  X3
.
X1 X1 X2 X1 X1 X1 X1  X1  X1  X2 X1  X1  X1 X1 X1 X1 X2
z=-5
.
.
.
.
.
.
.
.  .  .  .  .   .   ~2  .   ~2 .   .   .   .  ~2
.  .  .  .  .   .   X3  .   X3 .   .   ~32 .  X3
.  .  .  ~4 ~14 ~16 X11 ~20 ~6 ~31 .   X3
.  .  .  X3 X3  X3  .   X3  X3 X3
.
.  .  .  .  .   .   .   .   .  .   ~35
.  .  .  .  .   .   .   .   .  .   X3
.  .  .  .  .   .   ~2  .   ~2 .   .   .   .  ~2
.  .  .  .  .   .   X3  .   X3 .   .   ~32 .  X3
.  ~2 .  ~9 ~14 ~16 X11 ~20 ~6 ~22 ~33 X3
.  X3 .  X3 X3  X3  .   X3  X3 X3  X3
.
.  .  .  .  .   .   .   .   .  .   ~35
.  .  .  .  .   .   .   .   .  .   X3
.  .  .  .  .   .   ~2  .   ~2 .   .   .   .  ~2
.  .  .  .  .   .   X3  .   X3 .   .   .   .  X3
.  ~2 .  .  .   .   X11 ~20 ~6 ~23 ~33
.  X3 .  .  .   .   .   X3  X3 X3  X3
.
X1 X2 X1 X1 X1  X1  X1  X1  X2 X1  X1  X1  X1 X1 X1 X2 X1
z=-4
.
.
.
.
.
.
.
.  .  .  .   .  .   ~2  .   ~2 .   .   .   .  ~2
.  .  .  .   .  .   X3  .   X3 .   .   ~32 .  X3
.  .  .  .   .  .   ~18 ~11 ~5 ~12 .   X3
.  .  .  .   .  .   X3  X3  X3 X3
.
.
.  .  .  .   .  .   .   .   .  .   ~35
.  .  .  .   .  .   ~2  .   ~2 .   X3  .   .  ~2
.  .  .  .   .  .   X3  .   X3 .   .   ~32 .  X3
.  ~2 .  ~10 ~1 ~11 ~18 ~11 ~5 ~28 ~32 X3
.  X3 .  X3  X3 X3  X3  X3  X3 X3  X3
.
.
.  .  .  .   .  .   .   .   .  .   ~35
.  .  .  .   .  .   ~2  .   ~2 .   X3  .   .  ~2
.  .  .  .   .  .   X3  .   X3 .   .   .   .  X3
.  ~2 .  .   ~1 ~5  ~18 ~11 ~5 ~28 ~32
.  X3 .  .   X3 X3  X3  X3  X3 X3  X3
.
X2 X1 X1 X1  X1 X1  X1  X2  X1 X1  X1  X1  X1 X1 X2 X1 X1
z=-3
.
.
.
.
.
.
.
.  .  .  .   .   .  ~2 .  X3 .   .   .  .  ~13
.  .  .  .   .   .  X3 .  .  .   .   L  .  X3
.  .  .  .   .   .  ~2
.  .  .  .   .   .  X3
.
.
.
.  .  .  .   .   .  ~2 .  X3 .   ~34 .  .  ~13
.  .  .  .   .   .  X3 .  .  ~29 X12 L  .  X3
.  ~4 ~6 ~11 ~12 .  ~2 .  .  X12 L
.  X3 X3 X3  X3  .  X3
.
.
.
.  .  .  .   .   .  ~2 .  X3 .   ~34 .  .  ~13
.  .  .  .   .   .  X3 .  .  ~29 X12 .  .  X3
.  ~4 ~6 ~5  ~12 .  ~2 .  .  X12 L
.  X3 X3 X3  X3  .  X3
.
X1 X1 X1 X1  X1  X1 X2 X1 X1 X1  X1  X1 X1 X2  X1 X1 X1
z=-2
.
.
.
.
.
.
.
.  .  .  .  .  .  ~19 .  ~24
.  .  .  .  .  .  X3  .  .   .  .  nO .  ~13
.  .  .  .  .  .  ~2  .  .   .  .  .  .  X3  ~41
.  .  .  .  .  .  X3  .  .   .  .  .  .  ~38 ~40
.  .  .  .  .  .  .   .  .   .  .  .  .  X3  X3
.
.
.  .  .  .  .  .  ~19 .  ~24
.  .  .  .  .  .  X3  .  .   .  .  nO .  ~13
.  .  .  .  .  .  ~2  .  .   .  nO .  .  X3  ~41
.  .  .  .  .  .  X3  .  .   .  .  .  .  ~38 ~40
.  .  .  .  .  .  .   .  .   .  .  .  .  X3  X3
.
.
.  .  .  .  .  .  ~19 .  ~24
.  .  .  .  .  .  X3  .  .   .  .  .  .  ~13
.  .  .  .  .  .  ~2  .  .   .  nO .  .  X3  ~41
.  .  .  .  .  .  X3  .  .   .  .  .  .  ~38 ~40
.  .  .  .  .  .  .   .  .   .  .  .  .  X3  X3
X1 X1 X1 X1 X1 X2 X1  X1 X1  X1 X1 X1 X2 X1  X1  X1 X1
z=-1
.  .  .  .  .   .  .   .   X8  .  .  .  .  X8
.  .  .  .  X5  X5 X5  X5  X5  X5 X5 X5 X5 X5  X5 X5
.  .  .  .  .   .  .   .   .   .  G4 G3 .  G2
.  .  .  .  .   .  .   .   .   .  G3 G4 .  G1
.  .  .  .  .   .  .   .   .   .  G4 G3 .  G2
.  .  .  .  .   .  .   ~1  ~5  X3 G3 G4 .  G1
.  .  .  .  .   .  .   X12 X12 vO G4 G3 .  G2
.  .  .  .  .   .  ~19 .   ~25 L  G3 G4 .  G1
.  .  .  .  ~13 .  X3  .   X3  .  G4 #  .  G2
.  .  .  .  X3  ~5 ~12 .   .   .  G3 G4 .  G1
.  .  .  .  .   X3 X3  .   .   .  G4 G3 .  ~25
.  .  .  .  .   .  .   .   .   .  G3 G4 .  X3
.  .  .  .  .   .  .   ~1  ~5  X3 G4 G3 .  G2
.  .  .  .  .   .  .   X12 X12 vO G3 G4 .  G1
.  .  .  .  .   .  ~19 .   ~25 L  G4 G3 .  G2
.  .  .  .  ~13 .  X3  .   X3  .  G3 #  .  G1
.  .  .  .  X3  ~5 ~12 .   .   .  #  G3 .  G2
.  .  .  .  .   X3 X3  .   .   .  G3 G4 .  ~25
.  .  .  .  .   .  .   .   .   .  G4 G3 .  X3
.  .  .  .  .   .  .   ~1  ~5  X3 G3 G4 .  G1
.  .  .  .  .   .  .   X12 X12 vO G4 G3 .  G2
.  .  .  .  .   .  ~19 .   ~25 L* G3 G4 .  G1
.  .  .  .  ~13 .  X3  .   X3  .  G4 G3 .  G2
.  .  .  .  X3  ~5 ~12 .   .   .  #  G4 .  G1
.  .  .  .  .   X3 X3  .   .   .  G4 G3 .  ~25
.  .  .  .  .   .  .   .   .   .  G3 G4 .  X3
X1 X1 X1 X1 X2  X1 X1  X1  X1  X1 X1 X2 X1 X1  X1 X1 X1
z=0
.
.  .  .  .  X5  X9 X9 X9  X9  X9 X9 X9 X9 X9  X9 X5
.
.
.
.  .  .  .  .   .  .  ~2
.  .  .  .  .   .  .  X12
.  .  .  .  ~13 .  ~2 X3  ~26
.  .  .  .  X3  .  X3 .   X3
.
.  .  .  .  .   .  .  .   .   .  .  .  .  ~39 X3
.  .  .  .  .   .  .  .   .   .  .  .  .  X3
.  .  .  .  .   .  .  ~2
.  .  .  .  .   .  .  X12
.  .  .  .  ~13 .  ~2 X3  ~26
.  .  .  .  X3  .  X3 .   X3
.
.  .  .  .  .   .  .  .   .   .  .  .  .  ~39 X3
.  .  .  .  .   .  .  .   .   .  .  .  .  X3
.  .  .  .  .   .  .  ~2
.  .  .  .  .   .  .  X12
.  .  .  .  ~13 .  ~2 X3  ~26 R  H  ^O
.  .  .  .  X3  .  X3 .   X3  .  H  vS
.  .  .  .  .   .  .  .   .   .  ^S S
.  .  .  .  .   .  .  .   .   .  vO S  R  ~39 X3
.  .  .  .  .   .  .  .   .   .  .  .  .  X3
X1 X1 X1 X2 X1  X1 X1 X1  X1  X1 X2 X1 X1 X1  X1 X1 X1
z=1
.
.  .  .  .  X5  X9  X9 X9  X9 X9 X9 X9 X9  X9 X9  X5
.
.
.
.  .  .  .  .   ~13 .  ~13
.  .  .  .  ~13 X3  .  X12 >P
.  .  .  .  X3  .   .  ~22 X3
.  .  .  .  .   .   .  X3
.
.  .  .  .  .   .   .  .   .  .  .  .  .   X3 ~22
.  .  .  .  .   .   .  .   .  .  .  .  .   <P X3
.  .  .  .  .   ~13 .  ~13
.  .  .  .  ~13 X3  .  X12 >P
.  .  .  .  X3  .   .  ~22 X3
.  .  .  .  .   .   .  X3
.
.  .  .  .  .   .   .  .   .  .  .  .  .   X3 ~22
.  .  .  .  .   .   .  .   .  .  .  .  .   <P X3
.  .  .  .  .   ~13 .  ~13
.  .  .  .  ~13 X3  .  X12 >P
.  .  .  .  X3  .   .  ~22 X3 X4 H  X4
.  .  .  .  .   .   .  X3
.
.  .  .  .  .   .   .  .   .  .  .  S  X14 X3 ~22
.  .  .  .  .   .   .  .   .  .  .  .  .   <P X3
X1 X1 X2 X1 X1  X1  X1 X1  X1 X2 X1 X1 X1  X1 X1  X1 X2
z=2
.  .  .  .  .  .  .  .   X8 .  .  .  .  X8
.  .  .  .  X5 X9 X9 X9  X9 X9 X9 X9 X9 X9 X9 X5
.  .  .  .  .  .  .  .   G2 .  .  .  .  G2
.  .  .  .  X5 X5 X5 X5  G1 .  .  .  .  G1 X5 X5
.  .  .  .  X4 X4 X4 X4  G2 .  .  .  .  G2 X4 X4
.  .  .  .  X4 X3 X4 X11 G1 .  .  .  .  G1 X4 X4
.  .  .  .  X4 X4 X4 X4  G2 .  .  .  .  G2 X4 X4
.  .  .  .  X4 X4 X4 X4  G1 G2 G2 G2 G2 G1 X4 X4
.  .  .  .  .  .  .  .   G2 .  .  .  .  G2
.  .  .  .  .  .  .  .   G1 .  .  .  .  G1
.  .  .  .  X5 X5 X5 X5  G2 .  .  .  .  G2 X5 X5
.  .  .  .  X4 X4 X4 X4  G1 .  .  .  .  G1 X4 X4
.  .  .  .  X4 X3 X4 X11 G2 .  .  .  .  G2 X4 X4
.  .  .  .  X4 X4 X4 X4  G1 .  .  .  .  G1 X4 X4
.  .  .  .  X4 X4 X4 X4  G2 G2 G2 G2 G2 G2 X4 X4
.  .  .  .  .  .  .  .   G1 .  .  .  .  G1
.  .  .  .  .  .  .  .   G2 .  .  .  .  G2
.  .  .  .  X5 X5 X5 X5  G1 .  .  .  .  G1 X5 X5
.  .  .  .  X4 X4 X4 X4  G2 .  .  .  .  G2 X4 X4
.  .  .  .  X4 X3 X4 X13 G1 .  .  .  .  G1 X4 X4
.  .  .  .  X4 X4 X4 X4  G2 .  .  .  .  G2 X4 X4
.  .  .  .  X4 X4 X4 X4  G1 G2 G2 G2 G2 G1 X4 X4
.  .  .  .  X2 .  .  .   G2 .  .  .  .  G2 .  X2
.  .  .  .  X2 .  .  .   G1 .  .  .  .  G1 .  X2
.  .  .  .  X2 .  .  .   G2 .  .  .  .  G2 .  X2
.  .  .  .  X2 .  .  .   G1 .  .  .  .  G1 .  X2
X1 X2 X1 X1 X1 X1 X1 X1  X2 X1 X1 X1 X1 X1 X1 X2 X1
z=3
.
.  .  .  .  X5 X9  X9 X9 X9 X9 X9 X9 X9 X9 X9 X5
.
.
.
.  .  .  .  .  ~15
.  .  .  .  X7 .   .  .  .  .  .  .  .  .  .  X7
.  .  .  .  X5 X9  X9 X9 X9 X9 X9 X9 X9 X9 X9 X5
.
.
.
.
.  .  .  .  .  ~15
.  .  .  .  X7 .   .  .  .  .  .  .  .  .  .  X7
.  .  .  .  X5 X9  X9 X9 X9 X9 X9 X9 X9 X9 X9 X5
.
.
.
.
.  .  .  .  .  ~15
.
.  .  .  .  X5 X9  X9 X9 X9 X9 X9 X9 X9 X9 X9 X5
.  .  .  .  X2 .   .  .  .  .  .  .  .  .  .  X2
.  .  .  .  X2 .   .  .  .  .  .  .  .  .  .  X2
.  .  .  .  X2 .   .  .  .  .  .  .  .  .  .  X2
.  .  .  .  X2 .   .  .  .  .  .  .  .  .  .  X2
X2 X1 X1 X1 X1 X1  X1 X2 X1 X1 X1 X1 X1 X1 X2 X1 X1
z=4
.
.  .  .  .  X5 X9 X9 X9 X9 X9 X9 X9 X9 X9 X9 X5
.
.
.
.
.  .  .  .  X7 .  .  .  .  .  .  .  .  .  .  X7
.  .  .  .  X5 X9 X9 X9 X9 X9 X9 X9 X9 X9 X9 X5
.
.
.
.
.
.  .  .  .  X7 .  .  .  .  .  .  .  .  .  .  X7
.  .  .  .  X5 X9 X9 X9 X9 X9 X9 X9 X9 X9 X9 X5
.
.
.
.
.
.
.  .  .  .  X5 X9 X9 X9 X9 X9 X9 X9 X9 X9 X9 X5
.  .  .  .  X2 .  .  .  .  .  .  .  .  .  .  X2
.  .  .  .  X2 .  .  .  .  .  .  .  .  .  .  X2
.  .  .  .  X2 .  .  .  .  .  .  .  .  .  .  X2
.  .  .  .  X2 .  .  .  .  .  .  .  .  .  .  X2
X1 X1 X1 X1 X1 X1 X2 X1 X1 X1 X1 X1 X1 X2 X1 X1 X1
z=5
.  .  .  .  X8 .  .  .  .  .  .  .  .  .  .  X8
.  .  .  .  X6 X5 X5 X5 X5 X5 X5 X5 X5 X5 X5 X6
.  .  .  .  X6 .  .  .  .  .  .  .  .  .  .  X6
.  .  .  .  X6 .  .  .  .  .  .  .  .  .  .  X6
.  .  .  .  X6 .  .  .  .  .  .  .  .  .  .  X6
.  .  .  .  X6 .  .  .  .  .  .  .  .  .  .  X6
.  .  .  .  X6 X7 X7 X7 X7 X7 X7 X7 X7 X7 X7 X6
.  .  .  .  X5 X5 X5 X5 X5 X5 X5 X5 X5 X5 X5 X5
.  .  .  .  X6 .  .  .  .  .  .  .  .  .  .  X6
.  .  .  .  X6 .  .  .  .  .  .  .  .  .  .  X6
.  .  .  .  X6 .  .  .  .  .  .  .  .  .  .  X6
.  .  .  .  X6 .  .  .  .  .  .  .  .  .  .  X6
.  .  .  .  X6 .  .  .  .  .  .  .  .  .  .  X6
.  .  .  .  X6 X7 X7 X7 X7 X7 X7 X7 X7 X7 X7 X6
.  .  .  .  X5 X5 X5 X5 X5 X5 X5 X5 X5 X5 X5 X5
.  .  .  .  X6 .  .  .  .  .  .  .  .  .  .  X6
.  .  .  .  X6 .  .  .  .  .  .  .  .  .  .  X6
.  .  .  .  X6 .  .  .  .  .  .  .  .  .  .  X6
.  .  .  .  X6 .  .  .  .  .  .  .  .  .  .  X6
.  .  .  .  X6 .  .  .  .  .  .  .  .  .  .  X6
.  .  .  .  X6 .  .  .  .  .  .  .  .  .  .  X6
.  .  .  .  X5 X5 X5 X5 X5 X5 X5 X5 X5 X5 X5 X5
.  .  .  .  X2 X2 X2 X2 X2 X2 X2 X2 X2 X2 X2 X2
.  .  .  .  X2 X2 X2 X2 X2 X2 X2 X2 X2 X2 X2 X2
.  .  .  .  X2 X2 X2 X2 X2 X2 X2 X2 X2 X2 X2 X2
.  .  .  .  X2 X2 X2 X2 X2 X2 X2 X2 X2 X2 X2 X2
X1 X1 X1 X1 X1 X2 X1 X1 X1 X1 X1 X1 X2 X1 X1 X1 X1
z=6
.
.
.
.
.
.
.
.
.
.
.
.
.
.
.
.
.
.
.
.
.
.
.  .  .  .  .  .  X10 X10 X10 X10 X10 X10 X10 X10
.  .  .  .  .  .  X2  X2  X2  X2  X2  X2  X2  X2
.  .  .  .  .  .  X2  X2  X2  X2  X2  X2  X2  X2
.  .  .  .  .  .  X2  X2  X2  X2  X2  X2  X2  X2
X1 X1 X1 X1 X2 X1 X1  X1  X1  X1  X1  X2  X1  X1  X1 X1 X1
z=7
.
.
.
.
.
.
.
.
.
.
.
.
.
.
.
.
.
.
.
.
.
.
.
.  .  .  .  .  .  X10 X10 X10 X10 X10 X10 X10 X10
.  .  .  .  .  .  X2  X2  X2  X2  X2  X2  X2  X2
.  .  .  .  .  .  X2  X2  X2  X2  X2  X2  X2  X2
X1 X1 X1 X2 X1 X1 X1  X1  X1  X1  X2  X1  X1  X1  X1 X1 X1
z=8
.
.
.
.
.
.
.
.
.
.
.
.
.
.
.
.
.
.
.
.
.
.
.
.
.  .  .  .  .  .  X10 X10 X10 X10 X10 X10 X10 X10
.  .  .  .  .  .  X2  X2  X2  X2  X2  X2  X2  X2
X1 X1 X2 X1 X1 X1 X1  X1  X1  X2  X1  X1  X1  X1  X1 X1 X2
z=9
.
.
.
.
.
.
.
.
.
.
.
.
.
.
.
.
.
.
.
.
.
.
.
.
.
.  .  .  .  .  .  X10 X10 X10 X10 X10 X10 X10 X10
X1 X2 X1 X1 X1 X1 X1  X1  X2  X1  X1  X1  X1  X1  X1 X2 X1
z=10
.
.
.
.
.
.
.
.
.
.
.
.
.
.
.
.
.
.
.
.
.
.
.
.
.
.
X2 X1 X1 X1 X1 X1 X1 X2 X1 X1 X1 X1 X1 X1 X2 X1 X1
`;
const drawn = nuc.slime.from_layers({ ir: layout.trim() });
const out = { ...nuc.ui.define(panel), blocks: drawn.placed };
if (film) out.film = nuc.ui.simulate({ id: panel.id, action: "film", values: { film } }).film;
return out;
