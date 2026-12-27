/** Looks for blocks a resource pack leaves out. The engine's own pack has no
    copper bulbs and no slabs, for one, and a block without a look is not
    drawn at all: a screen made of bulbs would be a hole. */

const FACES = ['down', 'up', 'north', 'south', 'west', 'east'];
const box = (texture, low = 0, high = 16) => JSON.stringify({
  textures: { all: texture },
  elements: [{
    from: [0, low, 0], to: [16, high, 16],
    faces: Object.fromEntries(FACES.map((face) => [face, {
      texture: '#all',
      // Only a face on the block's own edge can be hidden by the next block.
      ...((face === 'down' ? low === 0 : face !== 'up' || high === 16) && { cullface: face }),
    }])),
  }],
});

/** Copper as it ages: the bulb's frame. */
const COPPER = { '': [192, 107, 79], exposed_: [161, 125, 103], weathered_: [108, 153, 110], oxidized_: [82, 162, 132] };
/** A bulb in its frame, 16 × 16. Lit ones are bright to the edge, so that a screen reads from far away. */
function bulb(copper, lit, powered) {
  const pixels = new Uint8Array(16 * 16 * 4);
  for (let y = 0; y < 16; y++) for (let x = 0; x < 16; x++) {
    const edge = Math.min(x, y, 15 - x, 15 - y), centre = edge >= 7;
    const color = powered && centre ? [230, 60, 40]
      : edge === 0 ? copper.map((v) => v * (lit ? 1 : 0.42))
      : lit ? [255, 214 + edge * 4, 130 + edge * 12]
      : copper.map((v) => v * (edge === 1 ? 0.34 : 0.22));
    pixels.set([...color.map(Math.round), 255], (y * 16 + x) * 4);
  }
  return pixels;
}

const has = (pack, name) => { try { return Boolean(pack.getBlockstateJson(name)); } catch { return false; } };

/** Give every block in `names` that `pack` has nothing for a plain look, where
    its name says enough about its shape. */
export function fillIn(pack, names) {
  const textures = new Set(JSON.parse(pack.listTexturesJson()));
  for (const name of new Set(names)) {
    const id = name.replace(/^minecraft:/, '');
    if (id.includes(':') || has(pack, name)) continue;
    const model = `minecraft:block/viewer_${id}`;

    const age = id.match(/^(?:waxed_)?(exposed_|weathered_|oxidized_|)copper_bulb$/)?.[1];
    if (age !== undefined) {
      const variants = {};
      for (const lit of [false, true]) for (const powered of [false, true]) {
        const each = `${model}_${lit ? 'lit' : 'dark'}${powered ? '_powered' : ''}`;
        pack.addTexture(each, 16, 16, bulb(COPPER[age], lit, powered));
        pack.addModelJson(each, box(each));
        variants[`lit=${lit},powered=${powered}`] = { model: each };
      }
      pack.addBlockstateJson(name, JSON.stringify({ variants }));
      continue;
    }

    // Finishes the pack may only have the plain block for.
    const slab = id.endsWith('_slab'), whole = slab ? id.slice(0, -5) : id, plain = whole.replace(/^(waxed_|polished_|chiseled_|cracked_|cut_)+/, '');
    const texture = [whole, plain].flatMap((base) => ['', 's', '_planks', '_block'].map((end) => `minecraft:block/${base}${end}`)).find((t) => textures.has(t));
    if (!texture) continue;
    pack.addModelJson(model, box(texture));
    if (slab) {
      pack.addModelJson(`${model}_bottom`, box(texture, 0, 8));
      pack.addModelJson(`${model}_top`, box(texture, 8, 16));
    }
    pack.addBlockstateJson(name, JSON.stringify({ variants: slab
      ? { 'type=bottom': { model: `${model}_bottom` }, 'type=top': { model: `${model}_top` }, 'type=double': { model } }
      : { '': { model } } }));
  }
}

/** Blocks nobody expects to see. */
const UNSEEN = /^minecraft:(barrier|light|structure_void|moving_piston)$/;
/** Which of `names` still come out as nothing. Some, like chests, have no
    blockstate and are drawn all the same, so each is tried. */
export function undrawn(engine, pack, names) {
  const config = engine.MeshConfig.create();
  return [...new Set(names)].filter((name) => {
    if (UNSEEN.test(name) || has(pack, name)) return false;
    const one = engine.Schematic.create('one');
    one.setBlock(0, 0, 0, name);
    return !engine.MeshResult.createOrEmpty(one, pack, config).triangleCount();
  });
}
