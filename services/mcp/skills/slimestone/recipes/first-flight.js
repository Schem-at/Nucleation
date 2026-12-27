// Run with exec in an empty schematic workspace.
// Draw an engine, check every push, then fly it both ways.
const film = null; // "flight.gif" or "flight.mp4" also films the way there
const drawn = nuc.slime.from_layers({
  view: "front",
  layers: [[
    "<O >S S  S",
    "S  S  <S >O",
  ]],
  require_movable: true,
});
const loads = nuc.slime.push_preview();
const trigger = { kind: "update", pos: [-1, 1, 0] };
const there = nuc.slime.test_flight({ trigger });
const back = nuc.slime.test_flight({ trigger: { kind: "update", pos: [4, 0, 0] } });
if (film) nuc.slime.render_flight({ path: film, trigger, camera: [{ tick: 0, yaw: 30 }, { tick: 120, yaw: 75 }] });
return { placed: drawn.placed, loads: loads.summary, there: there.summary, back: back.summary };
