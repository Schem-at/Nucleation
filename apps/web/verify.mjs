// Check the mesh viewer in an isolated browser: the real engine, the whole of
// Teapot-1 (128 × 128 × 47) on the stage at once, and the display view.
// Usage: node apps/web/verify.mjs [OUTPUT_DIR]
// Needs the engine in dist/npm-eda (see server.ts) or in $ENGINE_DIR, and three and Playwright from
// apps/eda-studio (npm ci there). It does not use the network.
import { createRequire } from 'node:module';
import { createServer } from 'node:http';
import { mkdir, readFile, writeFile } from 'node:fs/promises';
import { fileURLToPath } from 'node:url';
import { tmpdir } from 'node:os';
import path from 'node:path';
const { chromium } = createRequire(new URL('../eda-studio/package.json', import.meta.url))('playwright');
const at = (relative) => fileURLToPath(new URL(relative, import.meta.url));
const output = process.argv[2] || path.join(tmpdir(), 'web-viewer-check');
await mkdir(output, { recursive: true });
const ENGINE = path.resolve(process.env.ENGINE_DIR || at('../../dist/npm-eda'));
const TEAPOT = at('../../research/riscv-teapot/synth/riscv_teapot_v1.schem');

const types = { '.js': 'text/javascript', '.mjs': 'text/javascript', '.html': 'text/html', '.wasm': 'application/wasm' };
const server = createServer(async (request, response) => {
  const { pathname } = new URL(request.url, 'http://localhost');
  const file = pathname.startsWith('/engine/') ? path.join(ENGINE, path.basename(pathname)) : at(pathname === '/' ? 'index.html' : path.basename(pathname));
  const body = await readFile(file).catch(() => null);
  response.writeHead(body ? 200 : 404, { 'content-type': types[path.extname(file)] || 'application/octet-stream' });
  response.end(body);
});
await new Promise((done) => server.listen(0, '127.0.0.1', done));
const base = `http://127.0.0.1:${server.address().port}/`;

// A build across several chunks, with everything a border could get wrong:
// full blocks, glass, parts of blocks, plants, dust, and an off-centre lamp
// wall that faces west. Some of it is below zero.
const engine = await import(path.join(ENGINE, 'index.mjs'));
const small = engine.Schematic.create('small');
small.fillCuboid(-6, 0, -6, 40, 1, 40, 'minecraft:stone');
small.fillCuboid(28, 2, 28, 36, 6, 36, 'minecraft:glass');
small.fillCuboid(20, 2, 0, 20, 12, 40, 'minecraft:oak_planks');
small.fillCuboid(19, 2, 10, 19, 11, 35, 'minecraft:redstone_lamp');
for (let x = 21; x < 41; x++) {
  small.setBlockFromString(x, 2, 5, 'minecraft:redstone_wire[east=side,north=none,power=7,south=none,west=side]');
  small.setBlockFromString(x, 2, 7, 'minecraft:oak_stairs[facing=east,half=bottom,shape=straight,waterlogged=false]');
  small.setBlockFromString(x, 2, 9, 'minecraft:poppy');
  small.setBlockFromString(x, 2, 11, 'minecraft:smooth_stone_slab[type=top,waterlogged=false]');
}
const SMALL = { name: 'small.litematic', mimeType: 'application/octet-stream', buffer: Buffer.from(small.toLitematicB64(), 'base64') };

const browser = await chromium.launch({ headless: true, args: process.platform === 'darwin' ? ['--use-angle=metal', '--enable-gpu'] : [], ...(process.env.CHROME_PATH ? { executablePath: process.env.CHROME_PATH } : {}) });
const checks = [], errors = [], measured = {};
const assert = (ok, label) => { if (!ok) throw new Error(label); checks.push(label); };

async function open(options = {}, prepare = null) {
  const context = await browser.newContext({ viewport: { width: 1440, height: 900 }, reducedMotion: 'reduce', ...options }), page = await context.newPage();
  page.setDefaultTimeout(60000);
  page.on('pageerror', (e) => errors.push(e.message));
  page.on('console', (m) => { if (m.type() === 'error') errors.push(m.text()); });
  await context.route('https://cdn.jsdelivr.net/npm/three@*/**', async (route) => {
    const file = new URL(route.request().url()).pathname.replace(/^\/npm\/three@[^/]+\//, '');
    await route.fulfill({ contentType: 'text/javascript', headers: { 'access-control-allow-origin': '*' }, body: await readFile(at(`../eda-studio/node_modules/three/${file}`)) });
  });
  await prepare?.(context);
  await page.goto(base);
  await page.locator('#stateTitle', { hasText: 'Nothing to show yet' }).waitFor();
  return page;
}
/** Two frames on, everything asked for has been drawn, and the badges say so. */
const settled = (page) => page.evaluate(() => new Promise((done) => requestAnimationFrame(() => requestAnimationFrame(done))));
const text = async (page, id) => { await settled(page); return page.locator(`#${id}`).innerText(); };
const pressed = (page) => page.locator('[data-view][aria-pressed=true]').evaluateAll((nodes) => nodes.map((n) => n.dataset.view).join());
async function choose(page, file) {
  await page.locator('#schematic').setInputFiles(file);
  await page.locator('#schematicCard[data-state=ready]').waitFor();
}
async function generate(page) {
  await page.locator('#meshBtn').click();
  await page.locator('.toast', { hasText: /Mesh ready|failed|stopped/ }).last().waitFor();
  const said = await page.locator('.toast').last().innerText();
  if (!said.includes('Mesh ready')) throw new Error(said);
  await page.locator('.toast button').last().click();
}
const triangles = async (page) => Number((await text(page, 'meshStats')).match(/^([\d,]+) triangles/)[1].replaceAll(',', ''));
/** Where the picture is not background, as fractions of the canvas: left, right, top, bottom; and how much of the middle is. */
async function extent(page, name) {
  await settled(page);
  await page.locator('#hud').evaluate((node) => { node.style.visibility = 'hidden'; });
  const shot = await page.locator('#viewer').screenshot({ path: path.join(output, `${name}.png`) });
  await page.locator('#hud').evaluate((node) => { node.style.visibility = ''; });
  return page.evaluate(async (data) => {
    const image = await createImageBitmap(await (await fetch(`data:image/png;base64,${data}`)).blob()), { width, height } = image;
    const pen = new OffscreenCanvas(width, height).getContext('2d');
    pen.drawImage(image, 0, 0);
    const { data: p } = pen.getImageData(0, 0, width, height);
    let [l, r, t, b] = [1, 0, 1, 0];
    // Inside the focus ring.
    for (let y = 4; y < height - 4; y++) for (let x = 4; x < width - 4; x++) {
      const i = (y * width + x) * 4;
      if (Math.abs(p[i] - 10) + Math.abs(p[i + 1] - 13) + Math.abs(p[i + 2] - 18) < 12) continue;
      l = Math.min(l, x / width); r = Math.max(r, (x + 1) / width); t = Math.min(t, y / height); b = Math.max(b, (y + 1) / height);
    }
    return [l, r, t, b];
  }, shot.toString('base64'));
}
const centred = ([l, r, t, b]) => Math.abs(l + r - 1) < 0.02 && Math.abs(t + b - 1) < 0.02;
const inside = ([l, r, t, b]) => l > 0.01 && r < 0.99 && t > 0.01 && b < 0.99;
const round = (box) => box.map((v) => v.toFixed(2)).join(' ');
/** A GLB taken apart: its triangles, and whether every number in it points somewhere real. */
function inspect(bytes) {
  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.length), length = view.getUint32(12, true), json = JSON.parse(bytes.subarray(20, 20 + length));
  const sizes = { 5120: 1, 5121: 1, 5122: 2, 5123: 2, 5125: 4, 5126: 4 };
  const sound = view.getUint32(0, true) === 0x46546c67 && view.getUint32(8, true) === bytes.length && length % 4 === 0
    && json.bufferViews.every((v) => v.byteOffset % 4 === 0 && v.byteOffset + v.byteLength <= json.buffers[0].byteLength)
    && json.accessors.every((a) => { const v = json.bufferViews[a.bufferView]; return a.count * (v.byteStride ?? sizes[a.componentType]) === v.byteLength; });
  return { json, sound, triangles: json.meshes.reduce((n, m) => n + json.accessors[m.primitives[0].indices].count / 3, 0) };
}
async function download(page) {
  const [file] = await Promise.all([page.waitForEvent('download'), page.keyboard.press('s')]);
  return { name: file.suggestedFilename(), ...inspect(await readFile(await file.path())) };
}

async function smallBuild() {
  // Wide enough for the bar to stay one line when the list of parts joins it.
  const page = await open({ viewport: { width: 1900, height: 900 } });
  await choose(page, SMALL);
  assert(await page.locator('#meshMode').inputValue() === 'single', 'a small build starts out as one mesh');
  await generate(page);
  const one = await triangles(page), whole = await extent(page, 'small-one');
  assert((await text(page, 'meshHint')).startsWith('Not drawn, for lack of a texture: oak stairs.'), 'blocks the pack has no look for are named');
  assert(inside(whole), `one mesh fits the stage (${round(whole)})`);
  assert(!await page.locator('#parts').isVisible(), 'one mesh has no list of parts');
  await page.locator('#meshMode').selectOption('chunk');
  await generate(page);
  assert(await triangles(page) === one, `chunks have exactly the faces of one mesh, none twice and none missing (${one})`);
  assert(await page.locator('#partSelect option').count() > 5, 'the build crosses several chunks');
  const split = await extent(page, 'small-chunks');
  assert(split.every((v, i) => Math.abs(v - whole[i]) < 0.003), 'chunks look the same as one mesh');

  await page.keyboard.press('5');
  assert(await pressed(page) === 'display' && (await text(page, 'hudView')) === 'Looking east', '5 goes to the side the lamps are on');
  await page.keyboard.press('1');
  await page.keyboard.press('d');
  assert(await pressed(page) === 'display', 'D does what 5 does');
  await page.keyboard.press('0');
  assert(await pressed(page) === 'iso' && (await extent(page, 'small-reset')).every((v, i) => Math.abs(v - split[i]) < 0.003), '0 puts the whole build back');

  const all = await download(page);
  assert(all.name === 'small.glb' && all.sound && all.triangles === one, 'the whole build downloads as one sound GLB');
  await page.keyboard.press(']');
  const part = await triangles(page), alone = await download(page);
  assert(part < one && alone.sound && alone.triangles === part && alone.name.includes('Chunk'), '] shows one chunk alone, and that is what downloads');
  await page.keyboard.press('w');
  assert(await triangles(page) === one, 'W brings the whole build back');
  await page.keyboard.press('w');
  assert(await triangles(page) === part, 'W again returns to that chunk');

  const canvas = page.locator('#viewer'), box = await canvas.boundingBox();
  await page.keyboard.press('w');
  await page.keyboard.press('2');
  const from = await canvas.screenshot();
  await page.mouse.move(box.x + 400, box.y + 300); await page.mouse.down(); await page.mouse.move(box.x + 520, box.y + 340, { steps: 4 }); await page.mouse.up();
  await settled(page);
  assert(await pressed(page) === '' && !from.equals(await canvas.screenshot()), 'dragging orbits and leaves the named view');
  const near = await text(page, 'hudZoom');
  await page.mouse.wheel(0, -500);
  await page.waitForFunction((old) => document.querySelector('#hudZoom').textContent !== old, near);
  checks.push('the wheel zooms');
  await canvas.focus();
  await page.keyboard.press('3');
  await page.keyboard.press('ArrowLeft');
  assert(await pressed(page) === '', 'arrows orbit the focused picture');

  await page.locator('#schematic').setInputFiles({ name: 'broken.schem', mimeType: 'application/octet-stream', buffer: Buffer.from('not a schematic') });
  await page.locator('#schematicCard[data-state=error]').waitFor();
  assert((await text(page, 'schematicStatus')).includes('The previous one is still loaded'), 'a broken file leaves the previous one loaded');
  errors.splice(0, errors.length, ...errors.filter((e) => !e.includes('broken.schem')));
  await page.context().close();
}

/** An engine that stops half way, as it does when it runs out of memory. */
async function crash() {
  const page = await open({}, async (context) => {
    await context.route('**/mesher.js', async (route) => {
      const source = await readFile(at('mesher.js'), 'utf8'), start = 'async function mesh({ mode, culling, occlusion, strength, biome }, post) {';
      if (!source.includes(start)) throw new Error('mesher.js has changed: this check needs its new shape');
      await route.fulfill({ contentType: 'text/javascript', body: source.replace(start, `${start} if (mode === 'single') throw new WebAssembly.RuntimeError('unreachable');`) });
    });
  });
  await choose(page, SMALL);
  await page.locator('#meshBtn').click();
  await page.locator('.toast.error', { hasText: 'The engine ran out of room and stopped. Try splitting this build into chunks.' }).waitFor();
  await page.locator('.toast button').click();
  await page.locator('#meshMode').selectOption('chunk');
  await generate(page);
  assert(await triangles(page) > 0, 'after the engine stops, a new one goes on with the same file and no reload');
  errors.splice(0, errors.length, ...errors.filter((e) => !e.includes('unreachable')));
  await page.context().close();
}

async function phone() {
  const page = await open({ viewport: { width: 390, height: 844 }, hasTouch: true, isMobile: true });
  await choose(page, SMALL);
  await page.locator('#meshMode').selectOption('chunk');
  await generate(page);
  const spill = await page.evaluate(() => [...document.querySelectorAll('body *')].filter((n) => n.checkVisibility() && n.getBoundingClientRect().right > innerWidth + 1).map((n) => n.id || n.tagName));
  assert(!spill.length, `the page fits 390 px ${spill.join()}`.trim());
  const cramped = await page.locator('.stage button').evaluateAll((nodes) => nodes.filter((n) => n.checkVisibility() && n.getBoundingClientRect().height < 44).length);
  assert(!cramped, 'the buttons are finger-sized at 390 px');
  await page.screenshot({ path: path.join(output, 'phone.png') });
  await page.context().close();
}

/** The screen of the Teapot-1 with a program in it, which is drawing a teapot: the front five layers of that file. */
async function screen() {
  const flashed = engine.Schematic.fromData(new Uint8Array(await readFile(at('../../research/riscv-teapot/synth/riscv_teapot_flashed_teapot.schem')))), layers = engine.Schematic.create('screen');
  layers.stampBox(flashed, 0, 0, 42, 127, 127, 46, 0, 0, 42, '[]');
  const page = await open();
  await choose(page, { name: 'screen.litematic', mimeType: 'application/octet-stream', buffer: Buffer.from(layers.toLitematicB64(), 'base64') });
  await page.locator('#meshMode').selectOption('chunk');
  await generate(page);
  await page.keyboard.press('5');
  const front = await extent(page, 'screen');
  // Every bulb of it, where nothing stands in front: lit ones bright, dark ones dark.
  const bulbs = [];
  for (let x = 0; x < 128; x++) for (let y = 0; y < 128; y++) {
    if (!/air/.test(flashed.getBlockName(x, y, 46) || 'air')) continue;
    bulbs.push([(x + 0.5) / 128, (127.5 - y) / 128, flashed.getBlockString(x, y, 45).includes('lit=true')]);
  }
  const wrong = await page.evaluate(async ([data, [l, r, t, b], bulbs]) => {
    const image = await createImageBitmap(await (await fetch(`data:image/png;base64,${data}`)).blob()), { width, height } = image;
    const pen = new OffscreenCanvas(width, height).getContext('2d');
    pen.drawImage(image, 0, 0);
    const { data: p } = pen.getImageData(0, 0, width, height);
    return bulbs.filter(([x, y, lit]) => {
      const i = (Math.floor((t + y * (b - t)) * height) * width + Math.floor((l + x * (r - l)) * width)) * 4;
      return (p[i] + p[i + 1] + p[i + 2] > 420) !== lit;
    }).length;
  }, [(await readFile(path.join(output, 'screen.png'))).toString('base64'), front, bulbs]);
  const lit = bulbs.filter((bulb) => bulb[2]).length;
  assert(bulbs.length > 15000 && lit > 100 && wrong < bulbs.length * 0.01, `the picture on it can be read: ${bulbs.length - wrong} of ${bulbs.length} bulbs right, ${lit} of them lit`);
  await page.context().close();
}

async function teapot() {
  const page = await open();
  await choose(page, TEAPOT);
  assert((await text(page, 'schematicStatus')).startsWith('128 × 128 × 47'), 'Teapot-1 is read at 128 × 128 × 47');
  assert(await page.locator('#meshMode').inputValue() === 'chunk', 'a build this large starts out split');
  // The longest the page went without a frame, while the engine was at work.
  await page.evaluate(() => {
    window.gap = 0; window.said = new Set(); window.watching = true;
    let last = performance.now();
    const beat = (now) => { gap = Math.max(gap, now - last); last = now; said.add(document.querySelector('#progress').textContent); if (watching) requestAnimationFrame(beat); };
    requestAnimationFrame(beat);
  });
  const started = Date.now();
  await page.locator('#meshBtn').click();
  await page.locator('#progress', { hasText: /Meshing [3-9]\/\d+ chunks…/ }).waitFor();
  measured.firstChunksSeconds = (Date.now() - started) / 1000;
  const early = await page.locator('#partSelect option').count();
  await page.keyboard.press('2');
  assert(await pressed(page) === 'front' && early > 1, `the camera already works with ${early - 1} chunks up`);
  await page.keyboard.press('0');
  await page.screenshot({ path: path.join(output, 'teapot-meshing.png') });
  await page.locator('.toast', { hasText: /Mesh ready|failed|stopped/ }).waitFor();
  measured.meshSeconds = (Date.now() - started) / 1000;
  const [gap, said] = await page.evaluate(() => { watching = false; return [gap, [...said].filter((t) => t.includes('/'))]; });
  measured.longestFrameGapMs = Math.round(gap);
  assert((await page.locator('.toast').innerText()).includes('Mesh ready'), `Teapot-1 meshes to the end in ${measured.meshSeconds.toFixed(0)} s`);
  await page.locator('.toast button').click();
  assert(gap < 1000, `the page never stopped for a second meanwhile (longest ${gap.toFixed(0)} ms)`);
  assert(said.length > 8 && await text(page, 'progress') === '', `progress was counted out loud (${said.length} steps, ${said.at(-1)}) and then went away`);
  assert((await text(page, 'hudSize')) === '128 × 128 × 47' && !await page.locator('#hudPart').isVisible(), 'the whole build is what is shown');
  measured.triangles = await triangles(page);
  const iso = await extent(page, 'teapot-whole');
  assert(inside(iso) && iso[3] - iso[2] > 0.8, `the whole of it is on the stage (${round(iso)})`);

  await page.keyboard.press('5');
  assert((await text(page, 'hudView')) === 'Looking north', 'the display view faces the copper bulbs');
  const { width, height } = await page.locator('#viewer').boundingBox(), front = await extent(page, 'teapot-display');
  assert(inside(front) && centred(front) && front[3] - front[2] > 0.9, `the 128 × 128 screen fills the height, centred (${round(front)})`);
  const shape = (front[1] - front[0]) * width / ((front[3] - front[2]) * height);
  assert(Math.abs(shape - 1) < 0.02, `and is square on (${shape.toFixed(3)} wide for 1 tall)`);

  assert(!(await text(page, 'meshHint')).includes('Not drawn'), 'every kind of block in it is drawn');

  // Every frame of a turn, each waited for on the GPU.
  const frames = await page.evaluate(async () => {
    document.querySelector('#spinBtn').click();
    const times = [];
    let last = performance.now();
    while (times.length < 90) { const now = await new Promise(requestAnimationFrame); times.push(now - last); last = now; }
    document.querySelector('#spinBtn').click();
    return times.slice(10).sort((a, b) => a - b);
  });
  measured.orbitFrameMs = { median: Math.round(frames[40]), p95: Math.round(frames[76]) };
  measured.gpu = await page.evaluate(() => { const gl = document.createElement('canvas').getContext('webgl2'), info = gl.getExtension('WEBGL_debug_renderer_info'); return info ? gl.getParameter(info.UNMASKED_RENDERER_WEBGL) : 'unknown'; });
  const software = /swiftshader|llvmpipe/i.test(measured.gpu);
  if (software) checks.push(`orbiting not timed: no GPU here (${measured.gpu})`);
  else assert(frames[40] < 34, `orbiting all of it takes ${frames[40].toFixed(0)} ms a frame, 95% within ${frames[76].toFixed(0)} ms`);

  await page.keyboard.press('0');
  await page.locator('#nextPart').click();
  const one = await triangles(page), box = await extent(page, 'teapot-chunk');
  assert(one < measured.triangles / 4 && inside(box), `one chunk can be looked at alone (${round(box)})`);
  await page.locator('#partSelect').selectOption('-1');
  assert(await triangles(page) === measured.triangles, 'and the whole build comes back from the list');
  await page.context().close();
}

const from = Date.now();
try {
  // Apart from each other, so side by side; the timed one has the machine to itself.
  await Promise.all([smallBuild(), phone(), crash(), screen()]);
  await teapot();
  assert(!errors.length, `no browser errors ${errors.join('; ')}`.trim());
  const result = { status: 'pass', seconds: Math.round((Date.now() - from) / 1000), browser: browser.version(), measured, checks };
  await writeFile(path.join(output, 'result.json'), `${JSON.stringify(result, null, 2)}\n`);
  console.log(JSON.stringify(result, null, 1));
} catch (error) {
  console.error(JSON.stringify({ error: String(error), measured, checks, errors }, null, 1)); process.exitCode = 1;
} finally { await browser.close(); server.close(); }
