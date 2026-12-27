// Check the captured-run player, its camera and its timeline in an isolated browser.
// Needs no archive: it serves this folder with one made-up entry and a made-up capture.
// Usage: node apps/schematic-atlas/verify-replay.mjs [OUTPUT_DIR]
import { createRequire } from 'node:module';
import { createServer } from 'node:http';
import { mkdir, readFile, writeFile } from 'node:fs/promises';
import { fileURLToPath } from 'node:url';
import { tmpdir } from 'node:os';
import path from 'node:path';
const { chromium } = createRequire(new URL('../sim-lab-wasm/package.json', import.meta.url))('playwright');
const app = fileURLToPath(new URL('.', import.meta.url));
const output = process.argv[2] || path.join(tmpdir(), 'atlas-replay-check');
await mkdir(output, { recursive: true });

// A lever, a line of dust and a lamp on a floor. The dust lights one cell a tick from tick 5.
const TICKS = 40, sha = 'a'.repeat(64);
const blocksAt = tick => {
  const blocks = [];
  for (let x = 0; x < 9; x++) for (let z = 0; z < 4; z++) blocks.push([x, 0, z, 'minecraft:stone']);
  blocks.push([0, 1, 1, `minecraft:lever[face=floor,powered=${tick >= 5}]`]);
  for (let x = 1; x < 8; x++) blocks.push([x, 1, 1, `minecraft:redstone_wire[power=${tick >= 4 + x ? 16 - x : 0}]`]);
  blocks.push([8, 1, 1, `minecraft:redstone_lamp[lit=${tick >= 12}]`], [8, 2, 1, 'minecraft:glass'], [8, 3, 1, 'minecraft:glass']);
  return blocks;
};
const frame = tick => ({ tick, blocks: blocksAt(tick), players: 0, comparator_outputs: [], inventories: [] });
const capture = { fixture: blocksAt(0).map(b => ({ pos: b.slice(0, 3) })), initial: frame(0),
  snapshots: Array.from({ length: TICKS }, (_, i) => frame(i + 1)), actions: [{ tick: 5, type: 'pull_lever', pos: [0, 1, 1] }] };
const entry = { sha256: sha, title: 'Lamp line', source: 'redstonepedia', path: 'x/lamp.litematic', kind: 'schematic', dimensions: [9, 4, 4], declared_blocks: 47 };

// A 128 × 128 lamp wall, two thick, with a bright column sweeping across it.
const wallAt = tick => {
  const blocks = [];
  for (let x = 0; x < 128; x++) for (let y = 0; y < 128; y++) blocks.push([x, y, 1, `minecraft:redstone_lamp[lit=${x === tick * 3}]`], [x, y, 0, 'minecraft:stone']);
  return blocks;
};
// A machine five long that flies 60 blocks east, one a tick, from a pad saved around tick 0.
const FLIGHT = 60;
const flyerAt = tick => {
  const blocks = [];
  for (let x = 0; x < 5; x++) for (let z = 0; z < 5; z++) blocks.push([x, 0, z, 'minecraft:stone']);
  for (let x = 0; x < 5; x++) blocks.push([x + tick, 3, 2, x % 2 ? 'minecraft:slime_block' : 'minecraft:sticky_piston[facing=east]']);
  return blocks;
};
const record = (at, ticks) => {
  const one = tick => ({ tick, blocks: at(tick), players: 0, comparator_outputs: [], inventories: [] });
  return { fixture: at(0).map(b => ({ pos: b.slice(0, 3) })), initial: one(0), snapshots: Array.from({ length: ticks }, (_, i) => one(i + 1)), actions: [] };
};
// A computer 60 deep whose 40 × 24 screen of bulbs faces north, off to one side, with a few lamps on its south face.
const deepAt = tick => {
  const blocks = [];
  for (let x = 0; x < 60; x++) for (let y = 0; y < 40; y++) for (const z of [1, 59]) blocks.push([x, y, z, 'minecraft:stone']);
  for (let x = 15; x < 55; x++) for (let y = 4; y < 28; y++) blocks.push([x, y, 0, `minecraft:waxed_copper_bulb[lit=${(x + y + tick) % 2 === 0},powered=false]`]);
  for (let x = 0; x < 4; x++) blocks.push([x, 0, 60, 'minecraft:redstone_lamp[lit=true]']);
  return blocks;
};
const captures = { one: capture, wall: record(wallAt, 20), flight: record(flyerAt, FLIGHT), deep: record(deepAt, 2) };
const api = { '/api/library': { summary: {}, entries: [entry] },
  ...Object.fromEntries(Object.entries(captures).map(([id, body]) => [`/api/capture/${id}`, body])),
  [`/api/entry/${sha}`]: { entries: [entry], inspection: {}, captures: Object.entries(captures).map(([id, body]) => ({ id, label: id, ticks: body.snapshots.length })), capabilities: {} } };
const types = { '.js': 'text/javascript', '.css': 'text/css', '.html': 'text/html' };
const server = createServer(async (request, response) => {
  const { pathname } = new URL(request.url, 'http://localhost');
  const body = api[pathname] ? JSON.stringify(api[pathname])
    : await readFile(path.join(app, pathname === '/' ? 'index.html' : path.basename(pathname))).catch(() => null);
  response.writeHead(body ? 200 : 404, { 'content-type': api[pathname] ? 'application/json' : types[path.extname(pathname)] || 'text/html' });
  response.end(body);
});
await new Promise(done => server.listen(0, '127.0.0.1', done));
const base = `http://127.0.0.1:${server.address().port}`;

const browser = await chromium.launch({ headless: true, ...(process.env.CHROME_PATH ? { executablePath: process.env.CHROME_PATH } : {}) });
const checks = [], errors = [];
const assert = (ok, label) => { if (!ok) throw new Error(label); checks.push(label); };
async function open(options) {
  const context = await browser.newContext(options), page = await context.newPage();
  page.setDefaultTimeout(15000); page.on('pageerror', error => errors.push(error.message));
  await page.goto(`${base}/#entry=${sha}`);
  await page.locator('#capture-count', { hasText: '4' }).waitFor();
  await page.getByRole('tab', { name: /Captured run/ }).click();
  await page.locator('.atlas-replay').waitFor();
  return page;
}
const tick = page => page.locator('.atlas-replay output').innerText();
const pressed = page => page.locator('[data-view][aria-pressed=true]').evaluateAll(nodes => nodes.map(n => n.dataset.view).join());
const badge = (page, name) => page.locator(`[data-hud=${name}]`).innerText();
/** Where the picture is painted, as fractions of the canvas: left, right, top, bottom. `bright` counts only the machine. */
const extent = (page, bright = false) => page.locator('.replay-stage-canvas').evaluate((canvas, bright) => {
  const { width, height } = canvas, { data } = canvas.getContext('2d').getImageData(0, 0, width, height);
  let [l, r, t, b] = [1, 0, 1, 0];
  for (let y = 0; y < height; y++) for (let x = 0; x < width; x++) {
    const i = (y * width + x) * 4;
    if (data[i + 3] < 128 || (bright && data[i + 1] - data[i + 2] < 40)) continue;
    l = Math.min(l, x / width); r = Math.max(r, (x + 1) / width); t = Math.min(t, y / height); b = Math.max(b, (y + 1) / height);
  }
  return [l, r, t, b];
}, bright);
const inside = ([l, r, t, b]) => l > 0 && r < 1 && t > 0 && b < 1 && l < r;
async function choose(page, id) {
  await page.locator('#capture-select').selectOption(id);
  await page.waitForFunction(end => document.querySelector('.atlas-replay output')?.textContent === `Tick 0 / ${end}`, captures[id].snapshots.length);
}
const picture = page => page.locator('.replay-stage-canvas').evaluate(canvas => canvas.toDataURL());
try {
  const page = await open({ viewport: { width: 1440, height: 1000 }, reducedMotion: 'reduce' });
  assert(await tick(page) === 'Tick 0 / 40', 'opens paused at the first tick');
  assert(await pressed(page) === 'iso', 'opens in the isometric view');

  for (const [width, height] of [[1280, 720], [1440, 1000]]) {
    await page.setViewportSize({ width, height });
    const hidden = await page.evaluate(() => {
      const pane = document.querySelector('#replay-stage').getBoundingClientRect();
      return ['.replay-views', '.replay-stage-canvas', '.replay-steps', '.replay-timeline'].filter(name => {
        const box = document.querySelector(name).getBoundingClientRect();
        return box.top < pane.top - 1 || box.bottom > pane.bottom + 1;
      });
    });
    assert(!hidden.length, `camera, picture and timeline are all in sight at ${width}×${height} ${hidden.join()}`.trim());
  }
  await page.waitForTimeout(100); // the canvas redraws on the next frame

  const pictures = {};
  for (const [key, view] of [['2', 'front'], ['3', 'top'], ['4', 'side'], ['1', 'iso']]) {
    await page.keyboard.press(key);
    assert(await pressed(page) === view, `${key} selects the ${view} view`);
    pictures[view] = await picture(page);
    await page.locator('.replay-stage-canvas').screenshot({ path: path.join(output, `view-${view}.png`) });
  }
  assert(new Set(Object.values(pictures)).size === 4, 'the four views draw four different pictures');
  const stage = page.locator('.replay-stage-canvas'), box = await stage.boundingBox();
  await page.mouse.move(box.x + 300, box.y + 150); await page.mouse.down(); await page.mouse.move(box.x + 380, box.y + 190, { steps: 4 }); await page.mouse.up();
  assert(await pressed(page) === '', 'dragging leaves the named view');
  await page.mouse.wheel(0, -400);
  await page.waitForFunction(old => document.querySelector('.replay-stage-canvas').toDataURL() !== old, pictures.iso);
  await page.keyboard.press('0');
  assert(await pressed(page) === 'iso' && await picture(page) === pictures.iso, '0 puts back the angle and the zoom exactly');
  await stage.focus(); await page.keyboard.press('ArrowLeft');
  assert(await pressed(page) === '' && await tick(page) === 'Tick 0 / 40', 'arrow keys orbit the focused canvas without moving time');
  await page.getByRole('button', { name: 'Reset' }).click();
  assert(await picture(page) === pictures.iso, 'the Reset button does what 0 does');

  await page.keyboard.press('.'); await page.keyboard.press('.'); await page.keyboard.press(',');
  assert(await tick(page) === 'Tick 1 / 40', 'the . and , keys step one game tick');
  await page.getByRole('button', { name: 'Forward 1 game tick' }).click();
  assert(await tick(page) === 'Tick 2 / 40', 'the step button moves one game tick');
  const range = page.getByRole('slider', { name: 'Captured tick' });
  await range.fill('5');
  assert(await tick(page) === 'Tick 5 / 40', 'the scrubber seeks');
  assert(await range.getAttribute('aria-valuetext') === 'Tick 5 of 40, 2 cells changed this tick', 'the scrubber announces its tick and what changed');
  assert((await page.locator('.replay-stats').innerText()).includes('input recorded'), 'the recorded input is named on its tick');
  await range.focus(); await page.keyboard.press('ArrowRight');
  assert(await tick(page) === 'Tick 6 / 40', 'arrow keys on the scrubber move it');
  await page.keyboard.press('3');
  assert(await pressed(page) === 'top', 'number keys still choose a view from the scrubber');

  // 60 ticks a second would finish in 0.6 s, and 1 a second in 34 s.
  const speed = page.getByRole('combobox', { name: 'Replay speed' });
  await page.keyboard.press('>');
  assert(await speed.inputValue() === '60', '> speeds up'); await page.keyboard.press('<'); await page.keyboard.press('<');
  assert(await speed.inputValue() === '10', '< slows down');
  const started = Date.now();
  await page.keyboard.press(' ');
  await page.waitForFunction(() => /^Tick (1[6-9]|[2-4]\d) /.test(document.querySelector('.atlas-replay output').textContent), null, { polling: 20 });
  const seconds = (Date.now() - started) / 1000;
  assert(seconds > .9 && seconds < 3, `10 ticks at 10 a second took ${seconds.toFixed(1)} s`);
  await page.keyboard.press(' ');
  const held = await tick(page); await page.waitForTimeout(300);
  assert(await tick(page) === held, 'space pauses');
  await speed.selectOption('60'); await page.getByRole('button', { name: 'Play', exact: true }).click();
  await page.waitForFunction(() => document.querySelector('.atlas-replay output').textContent === 'Tick 40 / 40');
  await page.getByRole('button', { name: 'Play', exact: true }).waitFor();
  checks.push('playback stops at the last tick');
  await page.getByRole('button', { name: 'Loop' }).click(); await page.getByRole('button', { name: 'Play', exact: true }).click();
  await page.waitForTimeout(1500);
  assert(await page.getByRole('button', { name: 'Pause', exact: true }).isVisible(), 'a looping run keeps going past the end');
  await page.keyboard.press('Shift+?');
  const behind = await pressed(page); await page.keyboard.press('2');
  assert(await page.locator('#shortcuts[open]').isVisible() && await pressed(page) === behind, 'the shortcut list keeps keys to itself');
  await page.keyboard.press('Shift+?');
  assert(!await page.locator('#shortcuts[open]').count(), '? closes the shortcut list again');
  await page.keyboard.press('Shift+?'); await page.locator('#shortcuts-title').click();
  assert(await page.locator('#shortcuts[open]').isVisible(), 'a click inside the shortcut list leaves it open');
  await page.mouse.click(5, 5);
  assert(!await page.locator('#shortcuts[open]').count() && await page.locator('#detail[open]').isVisible(), 'a click beside the list closes it, and only it');
  await page.getByRole('tab', { name: 'Overview' }).click(); await page.keyboard.press('2');
  await page.getByRole('tab', { name: /Captured run/ }).click();
  assert(await pressed(page) === behind, 'keys do nothing while another tab is showing');
  await page.locator('[data-action=first]').click(); await range.fill('9'); await page.keyboard.press('1');
  await page.screenshot({ path: path.join(output, 'replay-desktop.png') });

  // Every stop on the way round has a ring, and nothing cuts it off.
  await page.locator('#tab-replay').focus();
  const unringed = [];
  for (let i = 0; i < 24; i++) {
    unringed.push(await page.evaluate(() => {
      const node = document.activeElement, style = getComputedStyle(node), grow = parseFloat(style.outlineWidth) + parseFloat(style.outlineOffset);
      const name = node.dataset.view || node.dataset.action || node.id || node.className || node.tagName;
      if (node === document.body) return null;
      if (style.outlineStyle === 'none' || parseFloat(style.outlineWidth) < 2) return `${name}: no ring`;
      const box = node.getBoundingClientRect();
      for (let up = node.parentElement; up; up = up.parentElement) {
        if (getComputedStyle(up).overflowX === 'visible') continue;
        const edge = up.getBoundingClientRect();
        if (box.left - grow < edge.left - 1 || box.right + grow > edge.right + 1) return `${name}: cut off by ${up.className || up.tagName}`;
      }
      return null;
    }));
    await page.keyboard.press('Tab');
  }
  assert(!unringed.some(Boolean), `every control shows a whole focus ring ${[...new Set(unringed.filter(Boolean))].join('; ')}`.trim());

  // ---- a big display and a machine that leaves its pad ----
  const big = await open({ viewport: { width: 1440, height: 1000 }, reducedMotion: 'reduce' });
  await choose(big, 'wall'); await big.keyboard.press('2');
  assert(await badge(big, 'size') === '128 × 128 × 2', 'the badge gives the size of the display');
  const wall = await extent(big);
  assert(inside(wall) && wall[3] - wall[2] > .75, `the display fills the height of the stage (${wall.map(v => v.toFixed(2))})`);
  const speck = await big.locator('.replay-stage-canvas').evaluate((canvas, [l, r, t, b]) => {
    const { width, height } = canvas, inset = 3, w = Math.floor((r - l) * width) - inset * 2, h = Math.floor((b - t) * height) - inset * 2;
    const { data } = canvas.getContext('2d').getImageData(Math.ceil(l * width) + inset, Math.ceil(t * height) + inset, w, h);
    let gaps = 0; for (let i = 3; i < data.length; i += 4) if (data[i] < 250) gaps++;
    return gaps;
  }, wall);
  assert(speck === 0, `no gaps show between the lamps of the wall (${speck})`);
  await big.locator('.replay-stage-canvas').screenshot({ path: path.join(output, 'wall-front.png') });
  await big.keyboard.press('1');
  await big.locator('.replay-stage-canvas').screenshot({ path: path.join(output, 'wall-iso.png') });
  const turn = await big.locator('.replay-stage-canvas').evaluate(canvas => {
    canvas.focus(); const times = [];
    for (let i = 0; i < 9; i++) {
      const from = performance.now();
      canvas.dispatchEvent(new KeyboardEvent('keydown', { key: 'ArrowLeft', bubbles: true })); canvas.getContext('2d').getImageData(0, 0, 1, 1);
      times.push(performance.now() - from);
    }
    return times.sort((a, b) => a - b)[4];
  });
  checks.push(`turning the wall takes ${turn.toFixed(0)} ms a picture`);
  await big.keyboard.press('2');
  const face = await big.locator('.replay-stage-canvas').boundingBox();
  const hover = async (x, y) => { await big.mouse.move(face.x + x * face.width, face.y + y * face.height); return big.locator('.replay-block').innerText(); };
  assert((await hover(wall[0] + .002, wall[2] + .004)).startsWith('[0, 127, 1]'), 'hovering the top left lamp names that lamp');
  assert((await hover(wall[1] - .002, wall[3] - .004)).startsWith('[127, 0, 1]'), 'hovering the bottom right lamp names that lamp');
  for (let i = 0; i < 20; i++) await big.keyboard.press('+');
  await big.locator('.replay-stage-canvas').focus();
  for (let i = 0; i < 20; i++) await big.keyboard.press('+');
  assert(parseFloat(await badge(big, 'zoom')) > 8, `zoom goes in to single lamps (${await badge(big, 'zoom')})`);
  for (let i = 0; i < 80; i++) await big.keyboard.press('Shift+ArrowLeft');
  assert((await hover(.501, .52)).startsWith('[0, '), 'moving left stops at the left edge of the wall');
  assert(await pressed(big) === 'front', 'moving keeps the named view');
  await big.locator('.replay-stage-canvas').screenshot({ path: path.join(output, 'wall-close.png') });
  await big.keyboard.press('5');
  assert(await pressed(big) === 'display' && await badge(big, 'view') === 'Display, looking north', '5 selects the display view');
  const square = await extent(big);
  assert(square.every((v, i) => Math.abs(v - wall[i]) < .005), `from up close, 5 squares the 128 × 128 wall up again (${square.map(v => v.toFixed(3))})`);

  await choose(big, 'deep');
  await big.getByRole('button', { name: 'Display' }).click();
  assert(await badge(big, 'view') === 'Display, looking south', 'the display is found on the far side of a deep machine');
  const box5 = await big.locator('.replay-stage-canvas').boundingBox(), px = Math.min((box5.width - 48) / 40, (box5.height - 64) / 24);
  const at = async (x, y) => { await big.mouse.move(box5.x + box5.width / 2 + x * px, box5.y + box5.height / 2 + 14 - y * px); return big.locator('.replay-block').innerText(); };
  // Seen from the north, east is on the left.
  assert((await at(-19.5, 11.5)).startsWith('[54, 27, 0]') && (await at(19.5, -11.5)).startsWith('[15, 4, 0]'), 'its corner bulbs are in the corners of the stage');
  await big.locator('.replay-stage-canvas').screenshot({ path: path.join(output, 'display-deep.png') });
  await big.keyboard.press('1'); await big.keyboard.press('d');
  assert(await pressed(big) === 'display', 'D does what 5 does');
  await big.keyboard.press('0');
  assert(await badge(big, 'zoom') === '1.0× zoom' && await pressed(big) === 'iso', '0 leaves the display for the whole build');

  await choose(big, 'flight');
  assert(await badge(big, 'size') === '65 × 4 × 5', 'the size takes in the whole flight');
  await big.locator('[data-action=last]').click();
  assert(inside(await extent(big)) && inside(await extent(big, true)), 'the machine is still in the picture at the end of its flight');
  await big.locator('.replay-stage-canvas').screenshot({ path: path.join(output, 'flight-end.png') });
  await big.locator('[data-action=first]').click();
  await big.waitForFunction(() => !document.querySelector('.replay-stats').textContent.includes('comparing'));
  await big.keyboard.press('f');
  assert(await badge(big, 'follow') === 'Following' && parseFloat(await badge(big, 'zoom')) > 1.2, `F follows, closer in (${await badge(big, 'zoom')})`);
  const held60 = [];
  for (const at of [10, 30, 55]) {
    await big.getByRole('slider', { name: 'Captured tick' }).fill(String(at)); await big.waitForTimeout(60);
    held60.push(await extent(big, true));
  }
  assert(held60.every(box => inside(box) && box[0] > .15 && box[1] < .85), `following keeps the machine near the middle (${held60.map(b => b.slice(0, 2).map(v => v.toFixed(2)).join('–')).join(', ')})`);
  await big.locator('.replay-stage-canvas').screenshot({ path: path.join(output, 'flight-follow.png') });
  await big.keyboard.press('0');
  assert(!await big.locator('[data-hud=follow]').isVisible() && await badge(big, 'zoom') === '1.0× zoom', '0 stops following and fits the whole flight');
  await big.context().close();

  for (const width of [390, 320]) {
    const phone = await open({ viewport: { width, height: 844 }, hasTouch: true, isMobile: true });
    const spill = await phone.evaluate(width => [document.documentElement, ...document.querySelectorAll('#detail, .atlas-replay *')]
      .filter(n => n.checkVisibility() && (n.getBoundingClientRect().right > width + 1 || n.getBoundingClientRect().left < 0 || (n === document.documentElement && n.scrollWidth > width)))
      .map(n => n.className || n.tagName), width);
    assert(!spill.length, `the player fits ${width} px ${spill.join()}`.trim());
    const small = await phone.locator('.atlas-replay button').evaluateAll(nodes => nodes.filter(n => n.getBoundingClientRect().height < 44).length);
    assert(small === 0, `buttons are finger-sized at ${width} px`);
    await phone.locator('.replay-timeline').scrollIntoViewIfNeeded();
    await phone.screenshot({ path: path.join(output, `replay-${width}.png`) });
    await phone.context().close();
  }

  const moving = await open({ viewport: { width: 1000, height: 800 } });
  const before = await picture(moving); await moving.keyboard.press('3');
  await moving.waitForTimeout(60); const midway = await picture(moving);
  await moving.waitForTimeout(900); const settled = await picture(moving);
  await moving.waitForTimeout(200);
  assert(before !== settled && midway !== settled && await picture(moving) === settled, 'the camera eases to a view and comes to rest');
  await moving.locator('#close-detail').click();
  await moving.locator('.atlas-replay').waitFor({ state: 'detached' });
  await moving.keyboard.press('2');
  checks.push('closing the entry takes the player and its keys away');

  assert(errors.length === 0, `no uncaught browser errors ${errors.join('; ')}`.trim());
  const result = { status: 'pass', browser: browser.version(), checks, scope: 'Replay controls, camera and layout over made-up captures; not evidence about any schematic.' };
  await writeFile(path.join(output, 'result.json'), `${JSON.stringify(result, null, 2)}\n`);
  console.log(JSON.stringify(result));
} catch (error) {
  console.error(JSON.stringify({ error: String(error), checks, errors }, null, 2)); process.exitCode = 1;
} finally { await browser.close(); server.close(); }
