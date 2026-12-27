// Run with exec in an empty schematic workspace.
// Draw an engine, check every push, then fly it both ways.
const drawn = nuc.slime.from_layers({
  layers: [[
    "<O >S S  S ",
    "S  S  <S >O",
  ]],
  require_movable: true,
});
const loads = nuc.slime.push_preview();
const there = nuc.slime.test_flight({ trigger: { kind: "update", pos: [-1, 0, 0] } });
const back = nuc.slime.test_flight({ trigger: { kind: "update", pos: [4, 0, 1] } });
return { placed: drawn.placed, loads: loads.summary, there: there.summary, back: back.summary };
