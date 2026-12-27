// Run with exec in an empty schematic workspace.
// A four-lane cruiser between two rows of docks: 32 blocks fly as one, and every piston moves 4.
// Change facing to "up" for an elevator.
const facing = "east", distance = 12, lanes = 4;
const side = { up: [0, 0, 1], down: [0, 0, 1], north: [1, 0, 0], south: [1, 0, 0] }[facing] || [0, 0, 1];

// Slime next to honey: the lanes touch along their whole length without sticking.
const built = Array.from({ length: lanes }, (_, i) => nuc.slime.place_module({
  module: "docking_station", facing, distance,
  sticky: i % 2 ? "honey" : "slime",
  origin: side.map(v => v * i),
}));
const [trigger, ...others] = built.map(m => m.trigger);
// 10 gt per block, plus time to settle.
const leg = distance * 10 + 30;
const back = built.flatMap(m => m.reverse).map(t => ({ ...t, tick: leg }));

const out = nuc.slime.test_flight({ trigger, then: others, ticks: leg });
const round = nuc.slime.test_flight({ trigger, then: [...others, ...back], ticks: 2 * leg + 50 });
return {
  heaviest: nuc.slime.push_preview().max_load,
  arrived: out.displacement, left_behind: out.left_behind.length,
  returned: round.displacement, verdict: round.verdict,
};
