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
const api = { '/api/library': { summary: {}, entries: [entry] }, '/api/capture/one': capture,
  [`/api/entry/${sha}`]: { entries: [entry], inspection: {}, captures: [{ id: 'one', label: 'Lamp line', ticks: TICKS }], capabilities: {} } };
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
  await page.locator('#capture-count', { hasText: '1' }).waitFor();
  await page.getByRole('tab', { name: /Captured run/ }).click();
  await page.locator('.atlas-replay').waitFor();
  return page;
}
const tick = page => page.locator('.atlas-replay output').innerText();
const pressed = page => page.locator('[data-view][aria-pressed=true]').evaluateAll(nodes => nodes.map(n => n.dataset.view).join());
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
  await page.keyboard.press('5');
  assert(await pressed(page) === 'iso' && await picture(page) === pictures.iso, '5 puts back the angle and the zoom exactly');
  await stage.focus(); await page.keyboard.press('ArrowLeft');
  assert(await pressed(page) === '' && await tick(page) === 'Tick 0 / 40', 'arrow keys orbit the focused canvas without moving time');
  await page.getByRole('button', { name: 'Reset' }).click();
  assert(await picture(page) === pictures.iso, 'the Reset button does what 5 does');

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
  await page.keyboard.press('Escape');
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
  const result = { status: 'pass', browser: browser.version(), checks, scope: 'Replay controls, camera and layout over a made-up capture; not evidence about any schematic.' };
  await writeFile(path.join(output, 'result.json'), `${JSON.stringify(result, null, 2)}\n`);
  console.log(JSON.stringify(result));
} catch (error) {
  console.error(JSON.stringify({ error: String(error), checks, errors }, null, 2)); process.exitCode = 1;
} finally { await browser.close(); server.close(); }
