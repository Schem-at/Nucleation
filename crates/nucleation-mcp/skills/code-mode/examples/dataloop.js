// Example: Build, DRC-check, and live-simulate an 8-bit Register + ALU Accumulator Dataloop
// Execute via: exec({ workspace: "dataloop", lang: "js", atomic: true, code: <this file> })

const reg = nuc.hdl.place_pipe_reg({ name: "acc", width: 8, origin: [0, 0, 0] });
const alu = nuc.hdl.place_alu({ name: "add", width: 8, origin: [16, 0, 0] });

// Route 8-bit Q -> ALU.A (straight east, stacked 2Y pitch)
for (let i = 0; i < 8; i++) {
  const q = reg.outputs.q[i];
  const a = alu.inputs.a[i];
  nuc.hdl.route_path({
    label: `q_to_a_${i}`,
    points: [q, [q[0] + 2, q[1], q[2]], [q[0] + 2, a[1], a[2]], a],
    first: true,
    last: true,
  });
}

// Route 8-bit ALU.Y -> REG.D (loop back along Z = -8)
for (let i = 0; i < 8; i++) {
  const y = alu.outputs.y[i];
  const d = reg.inputs.d[i];
  nuc.hdl.route_path({
    label: `y_to_d_${i}`,
    points: [y, [y[0] + 2, y[1], y[2]], [y[0] + 2, y[1], -8], [d[0] - 4, d[1], -8], [d[0] - 4, d[1], d[2]], d],
    first: true,
    last: true,
  });
}

const drc = nuc.hdl.drc({});
const timing = nuc.hdl.timing({ top_n: 5 });

// Load into mc-tick, set ALU.B = 3, clock 4 edges -> expect 3, 6, 9, 12!
nuc.sim.load({ settle_ticks: 200 });
nuc.sim.set_bus({ pins: alu.inputs.b, value: 3, settle_ticks: 80 });
const trace = [];
for (let cycle = 1; cycle <= 4; cycle++) {
  nuc.sim.poke({ pos: reg.inputs.clk[0], action: "use" });
  nuc.sim.step({ ticks: 20 });
  nuc.sim.poke({ pos: reg.inputs.clk[0], action: "use" });
  nuc.sim.step({ ticks: 120 });
  trace.push({
    cycle,
    acc: nuc.sim.read_bus({ pins: reg.outputs.q }).value,
    alu_y: nuc.sim.read_bus({ pins: alu.outputs.y }).value,
  });
}

return { drc_issues: drc.crosstalk_pairs, max_delay_gt: timing.max_delay_gt, trace };
