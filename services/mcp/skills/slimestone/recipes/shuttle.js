// Run with exec in an empty schematic workspace.
// A shuttle with a lever station at each end. Change facing to "up" for an elevator.
const facing = "east", travel = 12;
const step = { east: [1,0,0], west: [-1,0,0], south: [0,0,1], north: [0,0,-1], up: [0,1,0], down: [0,-1,0] };
const opposite = { east: "west", west: "east", south: "north", north: "south", up: "down", down: "up" };

const engine = nuc.slime.place_module({ module: "two_way_engine", facing, sticky: "honey" });
const far = nuc.slime.place_module({
  module: "return_station", facing,
  origin: engine.nose.map((v, i) => v + step[facing][i] * travel),
});
const home = nuc.slime.place_module({ module: "return_station", facing: opposite[facing], origin: engine.tail });

// 10 gt per block, plus time to settle.
const leg = travel * 10 + 20;
const out = nuc.slime.test_flight({ trigger: home.trigger, ticks: leg });
const round = nuc.slime.test_flight({
  trigger: home.trigger,
  then: [{ ...far.trigger, tick: leg }],
  ticks: 2 * leg,
});
return { arrived: out.displacement, returned: round.displacement, launch: home.trigger, recall: far.trigger };
