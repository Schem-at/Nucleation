#!/usr/bin/env node
// Compare the cost of simulating the 6×6 fixture and consuming its block log.
// Usage: node tools/tick/benchmark_tick_changes.mjs [path/to/nucleation.wasm]
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { performance } from 'node:perf_hooks';
import config from '../bindings/diplomat.config.mjs';

if (process.argv[2]) config.wasm_path = resolve(process.argv[2]);
const { TickSimulation, TickSettleMode } = await import('../bindings/js/index.mjs');
const door = new URL('../../crates/mc-tick/tests/corpus/structures/door_6x6_inworld.snbt', import.meta.url);
const sim = TickSimulation.fromSnbt(readFileSync(door, 'utf8'), TickSettleMode.InWorld, 15, -64, 0, '');
const checkpoint = sim.checkpoint();
const ticks = 40;

function run(mode) {
  sim.restore(checkpoint);
  // Restoring rewinds the world. Clear earlier trials from the block log too.
  assert.ok(sim.clearChanges());
  let changes = [];
  const start = performance.now();
  sim.useBlock(10, 4, 1);
  if (mode === 'batch') {
    sim.run(ticks);
  } else {
    for (let t = 0; t < ticks; ++t) {
      sim.step();
      if (mode === 'history') changes = JSON.parse(sim.changesJson());
      if (mode === 'incremental') {
        const next = JSON.parse(sim.changesJsonFrom(changes.length));
        for (const change of next) changes.push(change);
      }
    }
  }
  const ms = performance.now() - start;
  assert.equal(sim.tickCount(), ticks);
  if (mode === 'batch' || mode === 'step') changes = JSON.parse(sim.changesJson());
  return { ms, changes };
}

const reference = run('batch').changes;
assert.ok(reference.some(change => change.to.includes('moving_piston')));
const modes = ['batch', 'step', 'incremental', 'history'];
const samples = new Map(modes.map(mode => [mode, []]));
for (let i = -5; i < 21; ++i) {
  for (const mode of modes) {
    const { ms, changes } = run(mode);
    assert.deepEqual(changes, reference);
    if (i >= 0) samples.get(mode).push(ms);
  }
}
console.log(`6×6 • ${ticks} ticks • ${reference.length} identical block changes • median of 21 runs`);
for (const [mode, times] of samples) {
  const median = times.sort((a, b) => a - b)[Math.floor(times.length / 2)];
  const tps = Math.round(ticks * 1000 / median);
  console.log(`${mode.padEnd(12)} ${median.toFixed(3).padStart(9)} ms  ${tps.toLocaleString('en-US')} TPS`);
}
