// Run once via exec in an empty HDL workspace. Read lanes LSB first.
// Red misses the side tap, green branches correctly, blue branches late.
const cells = [], drive = [], ends = [], taps = [];
const lever = "lever[face=floor,facing=east,powered=false]";
const wire = south => "redstone_wire[east=side,west=side,north=none,south=" +
  (south ? "side" : "none") + ",power=0]";
const rep = (face, delay = 1) =>
  `repeater[facing=${face},delay=${delay},locked=false,powered=false]`;

for (const [lane, color] of ["red", "lime", "light_blue"].entries()) {
  const z = 4 * lane;
  function place(x, dz, state) {
    const pos = [x, 1, z + dz];
    cells.push({ pos: [x, 0, z + dz], state: "minecraft:" + color + "_concrete" });
    cells.push({ pos, state: "minecraft:" + state });
    return pos;
  }
  drive.push(place(0, 0, lever));
  place(1, 0, wire(false));
  // A repeater at x=3 only drives east. Move it one block upstream
  // to let dust at the junction feed the south-facing branch.
  place(2, 0, lane === 0 ? wire(false) : rep("west", lane === 2 ? 4 : 1));
  place(3, 0, lane === 0 ? rep("west") : wire(true));
  place(4, 0, wire(false));
  ends.push(place(5, 0, rep("west")));
  taps.push(place(3, 1, rep("north")));
}

const tile = nuc.hdl.place_tile({
  name: "branch_lab", cells, inputs: { drive }, outputs: { ends, taps }
});
nuc.sim.load({ settle_ticks: 40 });
function sample() {
  return {
    ends: nuc.sim.read_bus({ pins: tile.outputs.ends }).value,
    taps: nuc.sim.read_bus({ pins: tile.outputs.taps }).value,
  };
}
function change(value) {
  nuc.sim.set_bus({ pins: tile.inputs.drive, value, settle_ticks: 0 });
  nuc.sim.step({ ticks: 6 });
  const early = sample();
  nuc.sim.step({ ticks: 6 });
  return { early, late: sample() };
}
const rising = change(7);
const falling = change(0);
return { rising, falling };
