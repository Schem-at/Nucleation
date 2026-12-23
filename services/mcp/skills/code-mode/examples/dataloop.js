// Example: Register two pure-JS dynamic generators (N-bit Repeater-Lock Latch + N-bit XOR),
// wire a closed 8-bit feedback dataloop, verify 0 crosstalk DRC, and live-simulate in mc-tick!
// Execute via: exec({ workspace: "dataloop", lang: "js", atomic: true, code: <this file> })

nuc.hdl.register_generator({
  name: "repeater_latch",
  description: "N-bit 2Y-pitch repeater-lock latch (en=0 holds, en=1 latches d -> q)",
  params_schema: { type: "object", properties: { width: { type: "integer", default: 8 } } },
  code: `
    const width = params.width || 8;
    const cells = [], d = [], q = [];
    const put = (x, y, z, st) => cells.push(cell(x, y, z, st));
    const onGlass = (x, y, z, st) => { put(x, y - 1, z, "minecraft:glass"); put(x, y, z, st); };
    for (let i = 0; i < width; i++) {
      const y = 2 * i + 1;
      onGlass(0, y, 0, "minecraft:lever[face=floor,facing=east,powered=false]");
      onGlass(1, y, 0, "minecraft:repeater[facing=west,delay=4,locked=false,powered=false]");
      onGlass(2, y, 0, "minecraft:redstone_wire[east=side,north=none,power=0,south=none,west=side]");
      onGlass(3, y, 0, "minecraft:repeater[facing=west,delay=4,locked=false,powered=false]");
      onGlass(4, y, 0, "minecraft:repeater[facing=west,delay=1,locked=false,powered=false]");
      onGlass(5, y, 0, "minecraft:redstone_wire[east=side,north=none,power=0,south=none,west=side]");
      onGlass(4, y, 1, "minecraft:repeater[facing=south,delay=1,locked=false,powered=false]");
      d.push([0, y, 0]);
      q.push([5, y, 0]);
    }
    onGlass(0, 1, 2, "minecraft:lever[face=floor,facing=east,powered=false]");
    onGlass(1, 1, 2, "minecraft:repeater[facing=west,delay=1,locked=false,powered=false]");
    put(2, 1, 2, "minecraft:orange_concrete");
    put(3, 1, 2, "minecraft:redstone_wall_torch[facing=east,lit=true]");
    for (let i = 0; i < width; i++) {
      const y = 2 * i + 1;
      put(4, y - 1, 2, i === 0 ? "minecraft:glass" : "minecraft:glowstone");
      put(4, y, 2, "minecraft:redstone_wire[east=none,north=side,power=0,south=side,west=none]");
      if (i + 1 < width) {
        put(4, y, 3, "minecraft:glowstone");
        put(4, y + 1, 3, "minecraft:redstone_wire[east=none,north=side,power=0,south=side,west=none]");
      }
    }
    return { cells, inputs: { d, en: [[0, 1, 2]] }, outputs: { q } };
  `,
});

nuc.hdl.register_generator({
  name: "xor_unit",
  description: "N-bit 2Y-pitch comparator-subtract XOR (y = a ^ b)",
  params_schema: { type: "object", properties: { width: { type: "integer", default: 8 } } },
  code: `
    function generate(params) {
      const width = params.width || 8;
      const cells = [], a = [], b = [], yPins = [];
      const put = (x, y, z, st) => cells.push(cell(x, y, z, st));
      const onGlass = (x, y, z, st) => { put(x, y - 1, z, "minecraft:glass"); put(x, y, z, st); };
      const DUST = "minecraft:redstone_wire[east=none,north=none,power=0,south=none,west=none]";
      for (let i = 0; i < width; i++) {
        const y = 2 * i + 1;
        onGlass(0, y, 0, "minecraft:lever[face=floor,facing=east,powered=false]");
        onGlass(1, y, 0, "minecraft:repeater[facing=west,delay=1,locked=false,powered=false]");
        for (let x = 2; x <= 6; x++) onGlass(x, y, 0, DUST);
        onGlass(7, y, 0, "minecraft:repeater[facing=west,delay=1,locked=false,powered=false]");
        onGlass(8, y, 0, "minecraft:comparator[facing=west,mode=subtract,powered=false]");
        onGlass(9, y, 0, DUST);

        onGlass(0, y, 6, "minecraft:lever[face=floor,facing=east,powered=false]");
        onGlass(1, y, 6, "minecraft:repeater[facing=west,delay=1,locked=false,powered=false]");
        for (let x = 2; x <= 6; x++) onGlass(x, y, 6, DUST);
        onGlass(7, y, 6, "minecraft:repeater[facing=west,delay=1,locked=false,powered=false]");
        onGlass(8, y, 6, "minecraft:comparator[facing=west,mode=subtract,powered=false]");
        onGlass(9, y, 6, DUST);

        onGlass(2, y, 1, "minecraft:repeater[facing=north,delay=1,locked=false,powered=false]");
        put(2, y, 2, "minecraft:orange_concrete");
        put(3, y, 2, "minecraft:redstone_wall_torch[facing=east,lit=true]");
        onGlass(4, y, 2, DUST);

        onGlass(2, y, 5, "minecraft:repeater[facing=south,delay=1,locked=false,powered=false]");
        put(2, y, 4, "minecraft:orange_concrete");
        put(3, y, 4, "minecraft:redstone_wall_torch[facing=east,lit=true]");
        onGlass(4, y, 4, DUST);

        onGlass(4, y, 3, DUST);
        onGlass(5, y, 3, "minecraft:repeater[facing=west,delay=1,locked=false,powered=false]");
        put(6, y, 3, "minecraft:orange_concrete");
        put(7, y, 3, "minecraft:redstone_wall_torch[facing=east,lit=true]");
        onGlass(8, y, 3, DUST);
        onGlass(8, y, 2, DUST);
        onGlass(8, y, 1, "minecraft:repeater[facing=south,delay=1,locked=false,powered=false]");
        onGlass(8, y, 4, DUST);
        onGlass(8, y, 5, "minecraft:repeater[facing=north,delay=1,locked=false,powered=false]");

        for (let z = 0; z <= 6; z++) onGlass(10, y, z, DUST);
        onGlass(11, y, 0, "minecraft:repeater[facing=west,delay=1,locked=false,powered=false]");
        onGlass(12, y, 0, DUST);
        a.push([0, y, 0]);
        b.push([0, y, 6]);
        yPins.push([12, y, 0]);
      }
      return { cells, inputs: { a, b }, outputs: { y: yPins } };
    }
  `,
});

const reg = nuc.hdl.generate({ generator: "repeater_latch", name: "acc", params: { width: 8 }, origin: [0, 0, 0] });
const xor = nuc.hdl.generate({ generator: "xor_unit", name: "alu", params: { width: 8 }, origin: [10, 0, 0] });

// Route 8-bit Q -> XOR.A (east, 2Y pitch) & XOR.Y -> REG.D (feedback along Z = -4)
nuc.hdl.route_bus({ prefix: "q_to_a", from: reg.outputs.q, to: xor.inputs.a, x_stub_out: 2 });
nuc.hdl.route_bus({ prefix: "y_to_d", from: xor.outputs.y, to: reg.inputs.d, z_lane: -4, x_stub_out: 2, x_stub_in: -3 });

const drc = nuc.hdl.drc({});
const timing = nuc.hdl.timing({ top_n: 5 });

// Load into mc-tick and accumulate XOR masks: 0x00 ^ 0x55 -> 0x55 ^ 0x33 -> 0x66 ^ 0x0F -> 0x69 ^ 0x69 -> 0x00!
nuc.sim.load({ settle_ticks: 120 });
const masks = [0x55, 0x33, 0x0F, 0x69];
const trace = [];
for (let i = 0; i < masks.length; i++) {
  nuc.sim.set_bus({ pins: xor.inputs.b, value: masks[i], settle_ticks: 80 });
  nuc.sim.poke({ pos: reg.inputs.en[0], action: "use" });
  nuc.sim.step({ ticks: 8 });
  nuc.sim.poke({ pos: reg.inputs.en[0], action: "use" });
  nuc.sim.step({ ticks: 80 });
  trace.push({
    cycle: i + 1,
    mask: masks[i],
    acc: nuc.sim.read_bus({ pins: reg.outputs.q }).value,
    xor_y: nuc.sim.read_bus({ pins: xor.outputs.y }).value,
  });
}

return { drc_issues: drc.crosstalk_pairs, max_delay_gt: timing.max_delay_gt, trace };
