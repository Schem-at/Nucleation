/** Playback of actual retained tick-end records. This does not run the engine. */

const QUARTER = Math.PI / 2;
/** Where the camera stands, in degrees-free radians: yaw 0 looks north, from the south side. */
const HOME = { yaw: -Math.PI / 4, pitch: Math.atan(Math.SQRT1_2), zoom: 1 };
/** In key order: 1 to 5. The first four turn the camera and keep the zoom; Reset puts back both. */
const VIEWS = [
  { id: 'iso', label: 'Isometric', caption: 'ISOMETRIC', yaw: HOME.yaw, pitch: HOME.pitch },
  { id: 'front', label: 'Front', caption: 'FRONT, LOOKING NORTH', yaw: 0, pitch: 0 },
  { id: 'top', label: 'Top', caption: 'TOP, NORTH IS UP', yaw: 0, pitch: QUARTER },
  { id: 'side', label: 'Side', caption: 'SIDE, LOOKING WEST', yaw: QUARTER, pitch: 0 },
  { id: 'reset', label: 'Reset', ...HOME },
];
const SPEEDS = [1, 5, 10, 20, 60];
/** Half the scrubber thumb. The activity bars line up with where its centre can go. */
const THUMB = 8;
const HINT = 'Drag to orbit · scroll to zoom · hover a block to inspect its saved state';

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
    .replay-views{flex:1;display:grid;grid-template-columns:repeat(5,1fr)}.replay-views button{padding:7px 2px;font-size:12px}.replay-views kbd{display:none}
    .replay-steps{flex:1 0 100%}.replay-steps button{flex:1 1 auto;padding:7px 6px}.replay-transport output{margin-left:0;margin-right:auto}
    .replay-timeline{margin:0 12px 6px}.replay-legend,.replay-stats{padding-left:12px;padding-right:12px}
    .replay-records{grid-template-columns:1fr}
  }
  @media(pointer:coarse){.atlas-replay button,.atlas-replay select{min-height:44px}}`;

const MARKUP = `
  <div class="replay-toolbar"><strong>Recorded tick playback</strong><small>Minecraft 1.21.11 · not a live run</small>
    <div class="replay-views" role="group" aria-label="Camera">${VIEWS.map((view, i) => `<button type="button" data-view="${view.id}" aria-keyshortcuts="${i + 1}" title="${view.label} view (${i + 1})"${view.id === 'reset' ? '' : ' aria-pressed="false"'}>${view.label}<kbd aria-hidden="true">${i + 1}</kbd></button>`).join('')}</div></div>
  <canvas class="replay-stage-canvas" tabindex="0" role="application" aria-roledescription="3D view" aria-label="Recorded block states. Arrow keys orbit, plus and minus zoom, 1 to 5 choose a view."></canvas>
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
const cell = b => `${b[0]},${b[1]},${b[2]}`;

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
  const output = $('output'), speed = $('select'), play = $('[data-action=play]'), loop = $('[data-action=loop]');
  const reduced = matchMedia('(prefers-reduced-motion: reduce)');
  seek.max = end;

  const positions = capture.fixture.map(b => b.pos);
  const low = [0, 1, 2].map(a => positions.reduce((v, p) => Math.min(v, p[a]), Infinity));
  const high = [0, 1, 2].map(a => positions.reduce((v, p) => Math.max(v, p[a]), -Infinity));
  const center = low.map((v, i) => (v + high[i]) / 2), half = low.map((v, i) => (high[i] - v + 1) / 2);
  const inputs = new Set((capture.actions || []).map(action => action.tick));
  $('.replay-legend span').hidden = !inputs.size;

  let frame = 0, playing = false, startedAt = 0, startedTick = 0, raf = 0, lastPaint = 0, disposed = false;
  let camera = { ...HOME }, goal = null, view = 'iso', drag = null, projected = [];
  /** Cells that changed on arriving at each frame. Filled in between paints: a long capture takes a while to compare. */
  const changes = [0];
  let compared = null;

  // ---- camera --------------------------------------------------------------

  function look(id) {
    const target = VIEWS.find(v => v.id === id);
    view = id === 'reset' ? 'iso' : id;
    // The short way round, however many turns the pointer has made.
    const turns = Math.round((camera.yaw - target.yaw) / (4 * QUARTER));
    goal = { yaw: target.yaw + turns * 4 * QUARTER, pitch: target.pitch, zoom: target.zoom ?? (goal || camera).zoom };
    if (reduced.matches) { camera = goal; goal = null; }
    markView(); draw(); wake();
  }
  /** Turn or zoom by hand, which leaves whatever named view the camera was in. */
  function steer(yaw, pitch, zoom = 1) {
    goal = null;
    if (yaw || pitch) view = null;
    camera = { yaw: camera.yaw + yaw, pitch: Math.max(-QUARTER, Math.min(QUARTER, camera.pitch + pitch)), zoom: Math.max(.4, Math.min(8, camera.zoom * zoom)) };
    markView(); draw();
  }
  function markView() {
    for (const node of section.querySelectorAll('[data-view][aria-pressed]')) node.setAttribute('aria-pressed', String(node.dataset.view === view));
  }
  function ease(seconds) {
    const blend = 1 - Math.exp(-14 * seconds), near = key => Math.abs(goal[key] - camera[key]) < .002;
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
  function draw() {
    const [width, height] = fit(stage, ctx); if (!width || !height) return;
    const cy = Math.cos(camera.yaw), sy = Math.sin(camera.yaw), cp = Math.cos(camera.pitch), sp = Math.sin(camera.pitch);
    // World to screen: right, down, and towards the viewer.
    const right = (x, z) => x * cy - z * sy, down = (x, y, z) => (x * sy + z * cy) * sp - y * cp;
    const spanX = Math.abs(half[0] * cy) + Math.abs(half[2] * sy);
    const spanY = (Math.abs(half[0] * sy) + Math.abs(half[2] * cy)) * Math.abs(sp) + half[1] * Math.abs(cp);
    const scale = Math.min((width - 48) / (2 * spanX), (height - 72) / (2 * spanY)) * camera.zoom;
    const toward = [sy * cp, sp, cy * cp];
    // Every block is the same cube, so its visible faces are worked out once.
    const faces = [1, 0, 2].filter(axis => Math.abs(toward[axis]) > 1e-3).map(axis => {
      const [u, v] = [0, 1, 2].filter(a => a !== axis);
      return { shade: { 1: 0, 0: 1, 2: 2 }[axis], corners: [[-.5, -.5], [.5, -.5], [.5, .5], [-.5, .5]].map(([a, b]) => {
        const p = [0, 0, 0]; p[axis] = Math.sign(toward[axis]) / 2; p[u] = a; p[v] = b;
        return [right(p[0], p[2]) * scale, down(...p) * scale];
      }) };
    });
    projected = [];
    for (const b of frames[frame].blocks) {
      const color = palette(b[3]); if (!color) continue;
      const x = b[0] - center[0], y = b[1] - center[1], z = b[2] - center[2];
      projected.push({ b, color, x: width / 2 + right(x, z) * scale, y: height / 2 + down(x, y, z) * scale, depth: x * toward[0] + y * toward[1] + z * toward[2] });
    }
    projected.sort((a, b) => a.depth - b.depth);
    ctx.lineWidth = .7; ctx.lineJoin = 'round'; ctx.strokeStyle = '#17231e99';
    for (const p of projected) for (const face of faces) {
      ctx.fillStyle = shaded(p.color)[face.shade]; ctx.beginPath();
      for (const [x, y] of face.corners) ctx.lineTo(p.x + x, p.y + y);
      ctx.closePath(); ctx.fill(); ctx.stroke();
    }
    projected.reach = Math.max(6, scale * .6);
    ctx.fillStyle = '#b9c6b6'; ctx.font = '11px ui-monospace,monospace';
    ctx.fillText(VIEWS.find(v => v.id === view)?.caption || 'FREE VIEW', 16, height - 14);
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
    const after = new Map(); let count = 0;
    for (const b of frames[i].blocks) { const key = cell(b); after.set(key, b[3]); if (before.get(key) !== b[3]) count++; }
    for (const key of before.keys()) if (!after.has(key)) count++;
    changes.push(count); compared = changes.length <= end ? after : null;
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
    stats(); draw(); drawStrip();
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
      stats(); drawStrip();
    }
    if (playing || goal || changes.length <= end) raf = requestAnimationFrame(paint);
  }

  // ---- controls ------------------------------------------------------------

  const actions = {
    first: () => scrub(0), last: () => scrub(end), prev: () => scrub(frame - 1), next: () => scrub(frame + 1),
    play: () => setPlaying(!playing), loop: () => loop.setAttribute('aria-pressed', String(loop.getAttribute('aria-pressed') !== 'true')),
  };
  for (const node of section.querySelectorAll('[data-action]')) node.onclick = actions[node.dataset.action];
  for (const node of section.querySelectorAll('[data-view]')) node.onclick = () => look(node.dataset.view);
  seek.oninput = () => scrub(+seek.value);
  speed.onchange = () => rebase(performance.now());

  stage.onpointerdown = event => { drag = [event.clientX, event.clientY]; stage.setPointerCapture(event.pointerId); stage.classList.add('is-dragging'); };
  stage.onpointerup = stage.onpointercancel = () => { drag = null; stage.classList.remove('is-dragging'); };
  stage.onpointermove = event => {
    if (drag) { steer((drag[0] - event.clientX) / 130, (event.clientY - drag[1]) / 130); drag = [event.clientX, event.clientY]; return; }
    const box = stage.getBoundingClientRect(), x = event.clientX - box.left, y = event.clientY - box.top;
    // Nearest the viewer wins: that is the one on screen.
    const over = projected.findLast(p => Math.hypot(p.x - x, p.y - y) < projected.reach);
    $('.replay-block').textContent = over ? `[${over.b.slice(0, 3).join(', ')}] ${over.b[3]}` : HINT;
  };
  stage.addEventListener('wheel', event => { event.preventDefault(); steer(0, 0, Math.exp(-event.deltaY * .001)); }, { passive: false });
  stage.onkeydown = event => {
    if (event.metaKey || event.ctrlKey || event.altKey) return;
    const move = { ArrowLeft: [-.2, 0], ArrowRight: [.2, 0], ArrowUp: [0, .12], ArrowDown: [0, -.12], '+': [0, 0, 1.25], '=': [0, 0, 1.25], '-': [0, 0, .8] }[event.key];
    if (move) { event.preventDefault(); steer(...move); }
  };
  /** Shortcuts that work wherever the focus is, while this replay is what is on screen. */
  function onKey(event) {
    if (event.metaKey || event.ctrlKey || event.altKey || event.isComposing || event.defaultPrevented) return;
    const { target } = event;
    if (target.closest('textarea, select, input:not([type=range])') || !section.checkVisibility()) return;
    if (target !== document.body && !target.closest('dialog, body').contains(section)) return;
    const preset = VIEWS[event.key - 1];
    const action = preset ? () => look(preset.id)
      : { ',': actions.prev, '.': actions.next, '<': () => changeSpeed(-1), '>': () => changeSpeed(1),
        // Space already presses a focused button.
        ' ': target.closest('button, a, summary') ? null : actions.play }[event.key];
    if (action) { event.preventDefault(); action(); }
  }
  document.addEventListener('keydown', onKey);

  const observer = new ResizeObserver(() => { draw(); drawStrip(); });
  observer.observe(stage); observer.observe(strip);
  markView(); show(0); wake();
  return () => {
    disposed = true; cancelAnimationFrame(raf); observer.disconnect();
    document.removeEventListener('keydown', onKey); host.replaceChildren();
  };
}
