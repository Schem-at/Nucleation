/** Playback of actual retained tick-end records. This does not run the engine. */

const QUARTER = Math.PI / 2;
/** Where the camera stands, in degrees-free radians: yaw 0 looks north, from the south side. */
const HOME = { yaw: -Math.PI / 4, pitch: Math.atan(Math.SQRT1_2), zoom: 1, x: 0, y: 0, z: 0 };
/** In key order: 1 to 5, then 0. The first four turn the camera and keep the zoom and place; Display and Reset set everything. */
const VIEWS = [
  { id: 'iso', label: 'Isometric', caption: 'Isometric', yaw: HOME.yaw, pitch: HOME.pitch },
  { id: 'front', label: 'Front', caption: 'Front, looking north', yaw: 0, pitch: 0 },
  { id: 'top', label: 'Top', caption: 'Top, north is up', yaw: 0, pitch: QUARTER },
  { id: 'side', label: 'Side', caption: 'Side, looking west', yaw: QUARTER, pitch: 0 },
  { id: 'display', label: 'Display' },
  { id: 'reset', label: 'Reset', ...HOME },
];
const keyOf = i => VIEWS[i].id === 'reset' ? 0 : i + 1;
/** Fewer lamps in one plane than this are indicators, not a picture. */
const DISPLAY_FROM = 9;
/** Each side a display can face, as an axis and a direction along it, in order of preference where two show as many lamps. */
const SIDES = [
  { axis: 2, way: 1, yaw: 0, pitch: 0, caption: 'Display, looking north' },
  { axis: 2, way: -1, yaw: 2 * QUARTER, pitch: 0, caption: 'Display, looking south' },
  { axis: 0, way: 1, yaw: QUARTER, pitch: 0, caption: 'Display, looking west' },
  { axis: 0, way: -1, yaw: -QUARTER, pitch: 0, caption: 'Display, looking east' },
  { axis: 1, way: 1, yaw: 0, pitch: QUARTER, caption: 'Display, looking down' },
  { axis: 1, way: -1, yaw: 0, pitch: -QUARTER, caption: 'Display, looking up' },
];
const SPEEDS = [1, 5, 10, 20, 60];
/** Half the scrubber thumb. The activity bars line up with where its centre can go. */
const THUMB = 8;
/** Following shows about this many blocks across the shorter side of the stage. */
const FOLLOW_BLOCKS = 24;
/** More cells than this and hidden faces are drawn too, rather than keep a grid this large. */
const GRID_CELLS = 5e7;
const HINT = 'Drag to orbit · shift-drag to move · scroll to zoom · hover a block to inspect its saved state';

const STYLE = `
  .atlas-replay{container-type:inline-size;background:#1e2823;color:#ebefe5;border-radius:16px;overflow:hidden;font:13px system-ui}
  .replay-toolbar,.replay-transport{display:flex;align-items:center;gap:8px 10px;flex-wrap:wrap;padding:12px 18px}
  .replay-toolbar{border-bottom:1px solid #ffffff19}.replay-toolbar small{color:#b9c6b6;margin-right:auto}
  .atlas-replay button,.atlas-replay select{min-height:36px;background:#334039;color:#eff4e9;border:1px solid #7d8c80;border-radius:7px;padding:7px 10px;cursor:pointer;font:inherit}
  .atlas-replay button{white-space:nowrap}.atlas-replay button:hover{background:#40503f}
  .atlas-replay button[aria-disabled=true]{opacity:.45;cursor:default}
  .atlas-replay button[aria-pressed=true]{background:#d2ff5a;border-color:#d2ff5a;color:#1b241c}
  .atlas-replay :is(button,select,input,canvas):focus-visible{outline:3px solid #d2ff5a;outline-offset:2px}
  .atlas-replay canvas:focus-visible{outline-offset:-3px}
  .atlas-replay button[aria-pressed=true]:focus-visible{outline-color:#fff}
  .replay-views{display:flex;flex-wrap:wrap;gap:4px}
  .replay-views kbd{margin-left:6px;padding:0 5px;border:1px solid currentColor;border-radius:4px;background:none;color:inherit;font:11px ui-monospace,monospace;opacity:.8}
  .replay-view{position:relative}
  .replay-hud{position:absolute;inset:12px 12px auto;display:flex;flex-wrap:wrap;gap:6px;pointer-events:none;font-size:12px;font-variant-numeric:tabular-nums}
  .replay-hud span{padding:3px 9px;border:1px solid #ffffff2e;border-radius:6px;background:#121a15e6;color:#ebefe5;white-space:nowrap}
  .replay-hud .is-on{border-color:#d2ff5a;color:#d2ff5a}
  .replay-stage-canvas{width:100%;height:clamp(200px,calc(100cqh - 252px),620px);display:block;touch-action:none;cursor:grab}
  .replay-stage-canvas.is-dragging{cursor:grabbing}
  .replay-steps{display:flex;gap:4px}.replay-steps [data-action=play]{min-width:74px}
  .replay-transport output{margin-left:auto;font-variant-numeric:tabular-nums;white-space:nowrap}
  .replay-transport label{display:flex;align-items:center;gap:6px;color:#b9c6b6}
  .replay-timeline{position:relative;height:46px;margin:0 18px 6px}
  .replay-timeline canvas{position:absolute;inset:0;width:100%;height:100%}
  .replay-timeline input{position:absolute;inset:0;width:100%;height:100%;margin:0;appearance:none;background:none;cursor:ew-resize;border-radius:6px}
  .replay-timeline input::-webkit-slider-runnable-track{height:46px;background:none}
  .replay-timeline input::-webkit-slider-thumb{appearance:none;width:${THUMB * 2}px;height:46px;border:0;border-radius:5px;background:linear-gradient(90deg,transparent 6px,#d2ff5a 6px 10px,transparent 10px)}
  .replay-timeline input::-moz-range-track{height:46px;background:none}
  .replay-timeline input::-moz-range-thumb{width:${THUMB * 2}px;height:46px;border:0;border-radius:5px;background:linear-gradient(90deg,transparent 6px,#d2ff5a 6px 10px,transparent 10px)}
  .replay-legend{padding:0 18px 12px;color:#b9c6b6;font-size:12px}
  .replay-stats{padding:0 18px 14px;color:#d6dfce}
  .replay-block{padding:12px 18px;background:#16201a;font:12px ui-monospace,monospace;min-height:36px;overflow-wrap:anywhere}
  .replay-records{display:grid;grid-template-columns:1fr 1fr;gap:18px;padding:16px 18px}.replay-records pre{white-space:pre-wrap;font-size:12px;max-height:130px;overflow:auto;color:#b9c6b6}
  @container(max-width:620px){
    .replay-stage-canvas{height:clamp(240px,42vh,360px)}
    .replay-toolbar,.replay-transport{padding:10px 12px}.replay-toolbar small{flex-basis:100%}
    .replay-views{flex:1;display:grid;grid-template-columns:repeat(3,1fr)}.replay-views button{padding:7px 2px;font-size:12px}.replay-views kbd{display:none}
    .replay-steps{flex:1 0 100%}.replay-steps button{flex:1 1 auto;padding:7px 6px}.replay-transport output{margin-left:0;margin-right:auto}
    .replay-timeline{margin:0 12px 6px}.replay-legend,.replay-stats{padding-left:12px;padding-right:12px}
    .replay-records{grid-template-columns:1fr}
  }
  @media(pointer:coarse){.atlas-replay button,.atlas-replay select{min-height:44px}}`;

const MARKUP = `
  <div class="replay-toolbar"><strong>Recorded tick playback</strong><small>Minecraft 1.21.11 · not a live run</small>
    <div class="replay-views" role="group" aria-label="Camera">${VIEWS.map((view, i) => `<button type="button" data-view="${view.id}" aria-keyshortcuts="${view.id === 'display' ? '5 D' : keyOf(i)}" title="${view.label} view (${keyOf(i)}${view.id === 'display' ? ' or D' : ''})"${view.id === 'reset' ? '' : ' aria-pressed="false"'}>${view.label}<kbd aria-hidden="true">${keyOf(i)}</kbd></button>`).join('')}</div></div>
  <div class="replay-view"><canvas class="replay-stage-canvas" tabindex="0" role="application" aria-roledescription="3D view" aria-label="Recorded block states. Arrow keys orbit, shift and arrows move, plus and minus zoom, 1 to 5 choose a view, 0 resets it."></canvas>
    <div class="replay-hud" aria-hidden="true"><span data-hud="view"></span><span data-hud="size"></span><span data-hud="zoom"></span><span data-hud="follow" class="is-on" hidden>Following</span></div></div>
  <div class="replay-transport">
    <div class="replay-steps" role="group" aria-label="Playback">
      <button type="button" data-action="first" aria-label="First tick" title="First tick">⏮</button>
      <button type="button" data-action="prev" aria-label="Back 1 game tick" aria-keyshortcuts="," title="Back 1 game tick (,)">−1 gt</button>
      <button type="button" data-action="play" aria-keyshortcuts="Space" title="Play or pause (space)">Play</button>
      <button type="button" data-action="next" aria-label="Forward 1 game tick" aria-keyshortcuts="." title="Forward 1 game tick (.)">+1 gt</button>
      <button type="button" data-action="last" aria-label="Last tick" title="Last tick">⏭</button>
    </div>
    <label>Speed <select aria-label="Replay speed" title="Slower or faster (&lt; and &gt;)">${SPEEDS.map(tps => `<option value="${tps}"${tps === 20 ? ' selected' : ''}>${tps} TPS${tps === 20 ? ' · real time' : ''}</option>`).join('')}</select></label>
    <button type="button" data-action="loop" aria-pressed="false">Loop</button>
    <button type="button" data-action="follow" aria-pressed="false" aria-keyshortcuts="F" title="Keep what is changing in the middle (F)">Follow</button>
    <output aria-live="off"></output>
  </div>
  <div class="replay-timeline"><canvas aria-hidden="true"></canvas><input type="range" min="0" value="0" step="1" aria-label="Captured tick"></div>
  <div class="replay-legend">Bars show how many cells changed on each tick.<span hidden> Diamonds mark recorded inputs.</span></div>
  <div class="replay-stats"></div><div class="replay-block">${HINT}</div>
  <div class="replay-records"><div><strong>Comparator outputs</strong><pre class="replay-comparators"></pre></div><div><strong>Occupied inventory slots</strong><pre class="replay-inventory"></pre></div></div>`;

function palette(state) {
  if (state.includes('redstone_lamp') || state.includes('copper_bulb')) return state.includes('lit=true') ? '#ffe280' : '#766651';
  if (state.includes('redstone_wire')) return /power=0[,\]]/.test(state) ? '#6a3833' : '#fa6850';
  if (/piston|slime/.test(state)) return '#b9d975';
  if (/comparator|repeater|observer/.test(state)) return '#e18472';
  if (/hopper|chest|dropper|dispenser|crafter/.test(state)) return '#739eaf';
  if (/lever|button|torch/.test(state)) return /powered=true|lit=true/.test(state) ? '#ffcd67' : '#a59770';
  if (/copper/.test(state)) return '#6fa397';
  if (/glass/.test(state)) return '#95b3b0';
  if (/(^|:)(cave_|void_)?air$/.test(state)) return null;
  return '#839087';
}
const shades = new Map();
/** `color` as the top, east/west and north/south faces show it. */
function shaded(color) {
  if (!shades.has(color)) {
    const rgb = [1, 3, 5].map(i => parseInt(color.slice(i, i + 2), 16));
    shades.set(color, [1.08, .84, .66].map(k => `rgb(${rgb.map(v => Math.min(255, Math.round(v * k))).join(' ')})`));
  }
  return shades.get(color);
}

export function mountReplay(host, capture) {
  const frames = [capture.initial, ...(capture.snapshots || [])];
  const end = frames.length - 1;
  const section = document.createElement('section');
  section.className = 'atlas-replay';
  section.innerHTML = `<style>${STYLE}</style>${MARKUP}`;
  host.replaceChildren(section);
  const $ = selector => section.querySelector(selector);
  const stage = $('.replay-stage-canvas'), ctx = stage.getContext('2d');
  const strip = $('.replay-timeline canvas'), seek = $('.replay-timeline input');
  const output = $('output'), speed = $('select'), play = $('[data-action=play]'), loop = $('[data-action=loop]'), follow = $('[data-action=follow]');
  const reduced = matchMedia('(prefers-reduced-motion: reduce)');
  seek.max = end;

  // Around every tick, not only the first: a flying machine leaves the box it was saved in.
  const low = [Infinity, Infinity, Infinity], high = [-Infinity, -Infinity, -Infinity];
  const reach = p => { for (let a = 0; a < 3; a++) { if (p[a] < low[a]) low[a] = p[a]; if (p[a] > high[a]) high[a] = p[a]; } };
  for (const b of capture.fixture) reach(b.pos);
  for (const { blocks } of frames) for (const b of blocks) reach(b);
  const center = low.map((v, i) => (v + high[i]) / 2), half = low.map((v, i) => (high[i] - v + 1) / 2);
  // One number per cell, with an empty layer all round so that every block has six neighbours.
  const strideY = high[0] - low[0] + 3, strideZ = strideY * (high[1] - low[1] + 3), cells = strideZ * (high[2] - low[2] + 3);
  const cell = b => b[0] - low[0] + 1 + (b[1] - low[1] + 1) * strideY + (b[2] - low[2] + 1) * strideZ;
  const filled = cells <= GRID_CELLS ? new Uint8Array(cells) : null;
  const inputs = new Set((capture.actions || []).map(action => action.tick));
  $('.replay-legend span').hidden = !inputs.size;

  let frame = 0, playing = false, startedAt = 0, startedTick = 0, raf = 0, lastPaint = 0, disposed = false;
  let camera = { ...HOME }, goal = null, view = 'iso', drag = null;
  /** What was last painted: the blocks back to front, their outline, and where each one is. */
  let painted = { blocks: [], faces: [], place: null };
  /** Pixels per block at zoom 1. */
  let fitted = 1;
  /** Cells that changed on arriving at each frame. Filled in between paints: a long capture takes a while to compare. */
  const changes = [0];
  /** Where the changes have been, smoothed over a few ticks, for each frame compared so far. */
  const focus = [null];
  let compared = null;

  // ---- camera --------------------------------------------------------------

  /** The side of the build with the most lamps showing in one plane, and the box around those: worked out when first asked for. */
  let screen = null;
  function display() {
    if (screen) return screen;
    const { blocks } = frames[0], solid = new Set(), planes = new Map();
    for (const b of blocks) if (palette(b[3])) solid.add(cell(b));
    for (const b of blocks) {
      if (!/redstone_lamp|copper_bulb/.test(b[3])) continue;
      SIDES.forEach(({ axis, way }, side) => {
        const beside = b.slice(0, 3); beside[axis] += way;
        if (solid.has(cell(beside))) return;
        const key = `${side} ${b[axis]}`, plane = planes.get(key) || { side, lamps: 0, low: b.slice(0, 3), high: b.slice(0, 3) };
        plane.lamps++; planes.set(key, plane);
        for (let a = 0; a < 3; a++) { plane.low[a] = Math.min(plane.low[a], b[a]); plane.high[a] = Math.max(plane.high[a], b[a]); }
      });
    }
    const best = [...planes.values()].sort((p, q) => q.lamps - p.lamps || p.side - q.side)[0];
    // Without a wall of lamps, the south side of it all.
    screen = best?.lamps >= DISPLAY_FROM ? { ...SIDES[best.side], low: best.low, high: best.high } : { ...SIDES[0], caption: VIEWS[1].caption, low, high };
    return screen;
  }
  /** Where to stand for the display to fill the stage, however large the rest of the build is. */
  function squared() {
    const { axis, yaw, pitch, low: from, high: to } = display(), { width, height } = stage.getBoundingClientRect();
    const across = axis === 0 ? 2 : 0, along = axis === 1 ? 2 : 1, fits = size => Math.min((width - 48) / size(across), (height - 64) / size(along));
    const [x, y, z] = from.map((v, a) => (v + to[a]) / 2 - center[a]);
    return { yaw, pitch, zoom: fits(a => to[a] - from[a] + 1) / fits(a => 2 * half[a]), x, y, z };
  }
  function look(id) {
    const target = id === 'display' ? squared() : VIEWS.find(v => v.id === id);
    view = id === 'reset' ? 'iso' : id;
    // The short way round, however many turns the pointer has made.
    const turns = Math.round((camera.yaw - target.yaw) / (4 * QUARTER));
    if (id === 'reset' || id === 'display') setFollowing(false);
    const { yaw, pitch, label, caption, id: _, ...rest } = target;
    head({ ...rest, yaw: yaw + turns * 4 * QUARTER, pitch });
    markView();
  }
  /** Set off towards a new place, keeping whatever `change` leaves out. */
  function head(change) {
    goal = { ...(goal || camera), ...change };
    if (reduced.matches) { camera = goal; goal = null; }
    draw(); wake();
  }
  const within = (value, axis) => Math.max(-half[axis], Math.min(half[axis], value));
  /** As close as makes a block 48 px, however large the build is. */
  const nearer = zoom => Math.max(.4, Math.min(Math.max(8, 48 / fitted), zoom));
  /** Turn or zoom by hand, which leaves whatever named view the camera was in. */
  function steer(yaw, pitch, zoom = 1) {
    goal = null;
    if (yaw || pitch) view = null;
    camera = { ...camera, yaw: camera.yaw + yaw, pitch: Math.max(-QUARTER, Math.min(QUARTER, camera.pitch + pitch)), zoom: nearer(camera.zoom * zoom) };
    markView(); draw(); track();
  }
  /** Slide the picture by pixels, until the edge of the build is in the middle. */
  function slide(dx, dy) {
    setFollowing(false); goal = null;
    const { yaw, pitch, zoom } = camera, scale = fitted * zoom, a = -dx / scale, b = -dy / scale;
    const cy = Math.cos(yaw), sy = Math.sin(yaw), cp = Math.cos(pitch), sp = Math.sin(pitch);
    camera = { ...camera, x: within(camera.x + a * cy + b * sy * sp, 0), y: within(camera.y - b * cp, 1), z: within(camera.z - a * sy + b * cy * sp, 2) };
    draw();
  }
  function setFollowing(on) {
    follow.setAttribute('aria-pressed', String(on)); $('[data-hud=follow]').hidden = !on;
  }
  const following = () => follow.getAttribute('aria-pressed') === 'true';
  /** Head for what is changing on this tick, if asked to follow it. */
  function track(change) {
    const at = following() && focus[Math.min(frame, focus.length - 1)];
    if (at || change) head({ ...change, ...(at && { x: within(at[0] - center[0], 0), y: within(at[1] - center[1], 1), z: within(at[2] - center[2], 2) }) });
  }
  function markView() {
    for (const node of section.querySelectorAll('[data-view][aria-pressed]')) node.setAttribute('aria-pressed', String(node.dataset.view === view));
  }
  function ease(seconds) {
    const blend = 1 - Math.exp(-14 * seconds), near = key => Math.abs(goal[key] - camera[key]) < .002 * (key === 'zoom' ? camera.zoom : 1);
    camera = Object.fromEntries(Object.keys(HOME).map(key => [key, camera[key] + (goal[key] - camera[key]) * blend]));
    if (Object.keys(HOME).every(near)) { camera = goal; goal = null; }
  }

  // ---- drawing -------------------------------------------------------------

  function fit(canvas, context) {
    const { width, height } = canvas.getBoundingClientRect(), dpr = Math.min(2, devicePixelRatio || 1);
    const w = Math.max(1, Math.round(width * dpr)), h = Math.max(1, Math.round(height * dpr));
    if (canvas.width !== w || canvas.height !== h) { canvas.width = w; canvas.height = h; }
    context.setTransform(dpr, 0, 0, dpr, 0, 0); context.clearRect(0, 0, width, height);
    return [width, height];
  }
  /** The blocks of this tick with a side showing. In a 128 × 128 wall most faces touch another block. */
  let surface = { frame: -1 };
  function surfaceOf(index) {
    if (surface.frame === index) return surface;
    const blocks = [], at = [];
    for (const b of frames[index].blocks) {
      const color = palette(b[3]); if (!color) continue;
      blocks.push({ b, shades: shaded(color), open: 63 }); at.push(cell(b));
    }
    if (filled) {
      for (const i of at) filled[i] = 1;
      blocks.forEach((block, n) => {
        const i = at[n];
        block.open = [i + 1, i - 1, i + strideY, i - strideY, i + strideZ, i - strideZ].reduce((bits, next, bit) => filled[next] ? bits : bits | 1 << bit, 0);
      });
      for (const i of at) filled[i] = 0;
    }
    surface = { frame: index, blocks: blocks.filter(block => block.open), order: null };
    return surface;
  }
  function draw() {
    const [width, height] = fit(stage, ctx); if (!width || !height) return;
    const cy = Math.cos(camera.yaw), sy = Math.sin(camera.yaw), cp = Math.cos(camera.pitch), sp = Math.sin(camera.pitch);
    // World to screen: right, down, and towards the viewer.
    const right = (x, z) => x * cy - z * sy, down = (x, y, z) => (x * sy + z * cy) * sp - y * cp;
    const spanX = Math.abs(half[0] * cy) + Math.abs(half[2] * sy);
    const spanY = (Math.abs(half[0] * sy) + Math.abs(half[2] * cy)) * Math.abs(sp) + half[1] * Math.abs(cp);
    // A little below the middle, clear of the badges.
    fitted = Math.min((width - 48) / (2 * spanX), (height - 64) / (2 * spanY));
    const scale = fitted * camera.zoom, toward = [sy * cp, sp, cy * cp];
    // Lines between blocks need room. Below that they only darken the picture, and
    // the faces grow a little instead so that no gap shows between them.
    const ink = Math.max(0, Math.min(1, (scale - 5) / 5)), grown = .5 + (ink ? 0 : .5 / scale);
    // Every block is the same cube, so its visible faces are worked out once.
    const faces = [1, 0, 2].filter(axis => Math.abs(toward[axis]) > 1e-3).map(axis => {
      const [u, v] = [0, 1, 2].filter(a => a !== axis);
      return { bit: 1 << (axis * 2 + (toward[axis] > 0 ? 0 : 1)), shade: { 1: 0, 0: 1, 2: 2 }[axis], corners: [[-1, -1], [1, -1], [1, 1], [-1, 1]].map(([a, b]) => {
        const p = [0, 0, 0]; p[axis] = Math.sign(toward[axis]) / 2; p[u] = a * grown; p[v] = b * grown;
        return [right(p[0], p[2]) * scale, down(...p) * scale];
      }) };
    });
    // Cubes on a grid are back to front once each axis runs towards the viewer,
    // so turning only needs a new order when it passes a corner.
    const { blocks, order } = surfaceOf(frame), [ax, ay, az] = toward.map(t => t < 0 ? -1 : 1), corner = `${ax}${ay}${az}`;
    if (order !== corner) {
      blocks.sort((p, q) => (p.b[0] - q.b[0]) * ax || (p.b[1] - q.b[1]) * ay || (p.b[2] - q.b[2]) * az);
      surface.order = corner;
    }
    const place = b => {
      const x = b[0] - center[0] - camera.x, y = b[1] - center[1] - camera.y, z = b[2] - center[2] - camera.z;
      return [width / 2 + right(x, z) * scale, height / 2 + 14 + down(x, y, z) * scale];
    };
    const margin = scale * 2;
    ctx.lineWidth = .7; ctx.lineJoin = 'round'; ctx.strokeStyle = `rgb(23 35 30 / ${.6 * ink})`;
    for (const block of blocks) {
      const [px, py] = place(block.b);
      if (px < -margin || py < -margin || px > width + margin || py > height + margin) continue;
      for (const face of faces) {
        if (!(block.open & face.bit)) continue;
        const [a, b, c, d] = face.corners;
        ctx.fillStyle = block.shades[face.shade]; ctx.beginPath();
        ctx.moveTo(px + a[0], py + a[1]); ctx.lineTo(px + b[0], py + b[1]); ctx.lineTo(px + c[0], py + c[1]); ctx.lineTo(px + d[0], py + d[1]);
        ctx.closePath(); ctx.fill(); if (ink) ctx.stroke();
      }
    }
    painted = { blocks, faces, place };
    $('[data-hud=view]').textContent = (view === 'display' ? display() : VIEWS.find(v => v.id === view))?.caption || 'Free view';
    $('[data-hud=zoom]').textContent = `${camera.zoom.toFixed(1)}× zoom`;
  }
  /** The block on screen at a point: the last one painted there. */
  function pick(x, y) {
    const { blocks, faces, place } = painted;
    return blocks.findLast(({ b, open }) => {
      const [px, py] = place(b);
      return faces.some(({ bit, corners }) => {
        if (!(open & bit)) return false;
        const sides = corners.map(([ax, ay], i) => {
          const [bx, by] = corners[(i + 1) % 4];
          return (bx - ax) * (y - py - ay) - (by - ay) * (x - px - ax);
        });
        return sides.every(side => side >= 0) || sides.every(side => side <= 0);
      });
    });
  }
  function drawStrip() {
    const pen = strip.getContext('2d'), [width, height] = fit(strip, pen), travel = width - THUMB * 2;
    const peak = Math.log1p(changes.reduce((a, b) => Math.max(a, b), 1)), floor = height - 8;
    const bar = Math.max(1, Math.min(10, travel / Math.max(1, end) - 1));
    const at = i => THUMB + (end ? i / end : 0) * travel;
    pen.fillStyle = '#56645a'; pen.fillRect(THUMB, floor, travel, 2);
    pen.fillStyle = '#d2ff5a'; pen.fillRect(THUMB, floor, at(frame) - THUMB, 2);
    for (let i = 1; i < changes.length; i++) {
      if (!changes[i]) continue;
      const tall = 3 + Math.log1p(changes[i]) / peak * (floor - 17);
      pen.fillStyle = i <= frame ? '#b4d65a' : '#76877a'; pen.fillRect(at(i) - bar / 2, floor - tall, bar, tall);
    }
    pen.fillStyle = '#ffcd67';
    for (let i = 0; i <= end; i++) if (inputs.has(frames[i].tick)) {
      const x = at(i); pen.beginPath(); pen.moveTo(x, 1); pen.lineTo(x + 4, 5); pen.lineTo(x, 9); pen.lineTo(x - 4, 5); pen.fill();
    }
  }

  // ---- the record ----------------------------------------------------------

  function compareNext() {
    const i = changes.length, before = compared || new Map(frames[i - 1].blocks.map(b => [cell(b), b[3]]));
    const after = new Map(), sum = [0, 0, 0]; let count = 0;
    const note = (x, y, z) => { count++; sum[0] += x; sum[1] += y; sum[2] += z; };
    for (const b of frames[i].blocks) { const key = cell(b); after.set(key, b[3]); if (before.get(key) !== b[3]) note(b[0], b[1], b[2]); }
    for (const key of before.keys()) if (!after.has(key)) {
      const layer = key % strideZ;
      note(layer % strideY - 1 + low[0], Math.floor(layer / strideY) - 1 + low[1], Math.floor(key / strideZ) - 1 + low[2]);
    }
    changes.push(count); compared = changes.length <= end ? after : null;
    // A third of the way each tick: one piston firing at the far end should not throw the camera there.
    const last = focus[i - 1], here = count ? sum.map(v => v / count) : last;
    if (here && !last) focus.fill(here); // until something changes, wait where it will
    focus.push(last && here ? last.map((v, a) => v + (here[a] - v) / 3) : here);
  }
  function stats() {
    const current = frames[frame], changed = changes[frame];
    const moved = frame === 0 ? 'starting state' : changed === undefined ? 'comparing…' : `${changed.toLocaleString()} ${changed === 1 ? 'cell' : 'cells'} changed this tick`;
    $('.replay-stats').textContent = [`${current.blocks.length.toLocaleString()} non-air blocks`, moved, Number.isFinite(current.players) && `${current.players} players`, inputs.has(current.tick) && 'input recorded'].filter(Boolean).join('  ·  ');
    seek.setAttribute('aria-valuetext', `Tick ${current.tick} of ${frames[end].tick}, ${moved}`);
  }
  function show(index) {
    frame = Math.max(0, Math.min(end, index));
    const current = frames[frame];
    seek.value = frame; output.textContent = `Tick ${current.tick} / ${frames[end].tick}`;
    for (const [action, off] of [['first', frame === 0], ['prev', frame === 0], ['next', frame === end], ['last', frame === end]]) {
      // Not `disabled`: that would drop the keyboard focus of whoever just stepped to the end.
      $(`[data-action=${action}]`).setAttribute('aria-disabled', String(off));
    }
    $('.replay-comparators').textContent = (current.comparator_outputs || []).map(r => `(${r.slice(0, 3).join(', ')}) → ${r[3]}`).join('\n') || 'No comparator outputs';
    $('.replay-inventory').textContent = (current.inventories || []).map(r => `(${r.slice(0, 3).join(', ')}) slot ${r[3]}: ${r[4]} × ${r[5]}`).join('\n') || 'No occupied slots';
    stats(); draw(); drawStrip(); track();
  }

  // ---- playback ------------------------------------------------------------

  function setPlaying(on) {
    playing = on && end > 0;
    play.textContent = playing ? 'Pause' : 'Play';
    if (!playing) return;
    if (frame === end) show(0);
    rebase(performance.now()); wake();
  }
  /** Count elapsed time from here: after a pause, a seek or a change of speed. */
  function rebase(now) { startedAt = now; startedTick = frames[frame].tick; }
  function scrub(index) { setPlaying(false); show(index); }
  function changeSpeed(step) { speed.selectedIndex = Math.max(0, Math.min(SPEEDS.length - 1, speed.selectedIndex + step)); rebase(performance.now()); }
  function advance(now) {
    // By the clock and the recorded tick numbers, so dropped paints and gaps in a capture keep the right pace.
    const due = startedTick + (now - startedAt) * speed.value / 1000;
    let next = frame; while (next < end && frames[next + 1].tick <= due) next++;
    if (next !== frame) show(next);
    if (frame < end || due < frames[end].tick + 1) return;
    if (loop.getAttribute('aria-pressed') === 'true') { show(0); rebase(now); } else setPlaying(false);
  }
  function wake() { if (!raf && !disposed) { lastPaint = performance.now(); raf = requestAnimationFrame(paint); } }
  function paint(now) {
    raf = 0;
    if (goal) { ease(Math.min(.1, Math.max(.001, (now - lastPaint) / 1000))); draw(); }
    lastPaint = now;
    if (playing) advance(now);
    if (changes.length <= end) {
      const until = performance.now() + 6;
      do compareNext(); while (changes.length <= end && performance.now() < until);
      stats(); drawStrip(); if (frame < focus.length) track();
    }
    if (playing || goal || changes.length <= end) raf = requestAnimationFrame(paint);
  }

  // ---- controls ------------------------------------------------------------

  const actions = {
    first: () => scrub(0), last: () => scrub(end), prev: () => scrub(frame - 1), next: () => scrub(frame + 1),
    play: () => setPlaying(!playing), loop: () => loop.setAttribute('aria-pressed', String(loop.getAttribute('aria-pressed') !== 'true')),
    follow: () => {
      setFollowing(!following()); if (!following()) return;
      // Close enough to see it work, but never further away than now.
      const { width, height } = stage.getBoundingClientRect(), { zoom } = goal || camera;
      track({ zoom: Math.max(zoom, nearer(Math.min(width, height) / FOLLOW_BLOCKS / fitted)) });
    },
  };
  for (const node of section.querySelectorAll('[data-action]')) node.onclick = actions[node.dataset.action];
  for (const node of section.querySelectorAll('[data-view]')) node.onclick = () => look(node.dataset.view);
  seek.oninput = () => scrub(+seek.value);
  speed.onchange = () => rebase(performance.now());

  stage.onpointerdown = event => { drag = [event.clientX, event.clientY]; stage.setPointerCapture(event.pointerId); stage.classList.add('is-dragging'); };
  stage.onpointerup = stage.onpointercancel = () => { drag = null; stage.classList.remove('is-dragging'); };
  stage.onpointermove = event => {
    if (drag) {
      const dx = event.clientX - drag[0], dy = event.clientY - drag[1]; drag = [event.clientX, event.clientY];
      if (event.shiftKey || event.buttons & 6) slide(dx, dy); else steer(-dx / 130, dy / 130);
      return;
    }
    const box = stage.getBoundingClientRect(), x = event.clientX - box.left, y = event.clientY - box.top;
    const over = pick(x, y);
    $('.replay-block').textContent = over ? `[${over.b.slice(0, 3).join(', ')}] ${over.b[3]}` : HINT;
  };
  stage.addEventListener('wheel', event => { event.preventDefault(); steer(0, 0, Math.exp(-event.deltaY * .001)); }, { passive: false });
  stage.oncontextmenu = event => event.preventDefault();
  stage.onkeydown = event => {
    if (event.metaKey || event.ctrlKey || event.altKey) return;
    const across = event.shiftKey && { ArrowLeft: [60, 0], ArrowRight: [-60, 0], ArrowUp: [0, 60], ArrowDown: [0, -60] }[event.key];
    if (across) { event.preventDefault(); slide(...across); return; }
    const move = { ArrowLeft: [-.2, 0], ArrowRight: [.2, 0], ArrowUp: [0, .12], ArrowDown: [0, -.12], '+': [0, 0, 1.25], '=': [0, 0, 1.25], '-': [0, 0, .8] }[event.key];
    if (move) { event.preventDefault(); steer(...move); }
  };
  /** Shortcuts that work wherever the focus is, while this replay is what is on screen. */
  function onKey(event) {
    if (event.metaKey || event.ctrlKey || event.altKey || event.isComposing || event.defaultPrevented) return;
    const { target } = event;
    if (target.closest('textarea, select, input:not([type=range])') || !section.checkVisibility()) return;
    if (target !== document.body && !target.closest('dialog, body').contains(section)) return;
    const preset = event.key === '0' ? VIEWS.at(-1) : /^[1-5]$/.test(event.key) ? VIEWS[event.key - 1] : /^d$/i.test(event.key) && VIEWS[4];
    const action = preset ? () => look(preset.id)
      : { ',': actions.prev, '.': actions.next, '<': () => changeSpeed(-1), '>': () => changeSpeed(1), f: actions.follow, F: actions.follow,
        // Space already presses a focused button.
        ' ': target.closest('button, a, summary') ? null : actions.play }[event.key];
    if (action) { event.preventDefault(); action(); }
  }
  document.addEventListener('keydown', onKey);

  const observer = new ResizeObserver(() => { draw(); drawStrip(); });
  observer.observe(stage); observer.observe(strip);
  $('[data-hud=size]').textContent = half.map(v => v * 2).join(' × ');
  markView(); show(0); wake();
  return () => {
    disposed = true; cancelAnimationFrame(raf); observer.disconnect();
    document.removeEventListener('keydown', onKey); host.replaceChildren();
  };
}
