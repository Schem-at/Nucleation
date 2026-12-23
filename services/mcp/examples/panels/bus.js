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
const sample = `return { lamps: nuc.sim.read_bus({ pins: ${JSON.stringify(lamps)} }).value };`;
return nuc.ui.define({
  id: "bench",
  title: "Lamp bench",
  description: "The low bit drives the lever at x = 0. The display reads the adjacent lamps.",
  controls: [
    { id: "bus", kind: "bits", width: 8, color: "#2089d9", label: "Lever bus", default: 85 },
  ],
  presets: [
    { label: "All off", values: { bus: 0 } },
    { label: "Alternate", values: { bus: 170 } },
    { label: "All on", values: { bus: 255 } },
  ],
  actions: [
    { id: "drive", label: "Drive bus", mode: "simulation", code: `
      nuc.sim.set_bus({ pins: ${JSON.stringify(levers)}, value: params.bus, settle_ticks: 10 });
      ${sample}
    ` },
    { id: "read", label: "Read lamps", mode: "simulation", code: sample },
  ],
  outputs: [{ id: "lamps", kind: "bits", width: 8, color: "#dd8014", label: "Lamp bus" }],
});
