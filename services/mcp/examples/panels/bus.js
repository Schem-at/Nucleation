// Run with exec in an empty workspace. The buttons below read physical lamps.
if (nuc.schematic.palette().total_blocks) throw Error("Start in an empty workspace");
const levers = [], lamps = [], blocks = [];
for (let i = 0; i < 8; i++) {
  const x = 2 * i;
  levers.push([x, 1, 0]);
  lamps.push([x, 1, 1]);
  blocks.push(
    { pos: [x, 0, 0], state: "light_blue_concrete" },
    { pos: levers[i], state: "lever[face=floor,facing=south,powered=false]" },
    { pos: lamps[i], state: "redstone_lamp[lit=false]" },
  );
}
nuc.schematic.set_blocks({ blocks });
const drive = value => `nuc.sim.set_bus({ pins: ${JSON.stringify(levers)}, value: ${value}, settle_ticks: 10 });`;
const sample = `return { lamps: nuc.sim.read_bus({ pins: ${JSON.stringify(lamps)} }).value };`;
return nuc.ui.define({
  id: "bench",
  title: "Lamp bench",
  description: "Set the bits, then press Drive levers. The lowest bit, on the right, is the lever at x = 0. The readout comes from the lamps themselves.",
  controls: [
    { id: "bus", kind: "bits", width: 8, color: "#2089d9", label: "Levers", default: 85 },
  ],
  presets: [
    { label: "All off", values: { bus: 0 } },
    { label: "All on", values: { bus: 255 } },
    { label: "Even bits", values: { bus: 85 } },
    { label: "Odd bits", values: { bus: 170 } },
    { label: "Low half", values: { bus: 15 } },
    { label: "High half", values: { bus: 240 } },
  ],
  actions: [
    { id: "drive", label: "Drive levers", mode: "simulation", code: `${drive("params.bus")} ${sample}` },
    { id: "read", label: "Read lamps", mode: "simulation", code: sample },
    // Switches the circuit off. The form keeps its bits, ready to drive again.
    { id: "reset", label: "Reset levers", mode: "simulation", code: `${drive(0)} ${sample}` },
  ],
  outputs: [{ id: "lamps", kind: "bits", width: 8, color: "#dd8014", label: "Lamps" }],
});
