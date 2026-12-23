#!/usr/bin/env python3
"""Compare the installed Python bridge with the external headless 4x4 trace.

Run python3 tools/gametest/verify_door.py /tmp/door-reference after
run_door_capture.py. No world, trace or Minecraft runtime is stored here.
Use verify_egg_doors.py for the three seeded 209 captures.
Unverified worlds with known unsupported mechanics must still refuse.
"""
import argparse
import hashlib
import io
import json
import math
import zipfile
from pathlib import Path
from statistics import median
from time import perf_counter_ns

from nucleation import Schematic, TickSettleMode, TickSimulation
from run_door_capture import CASES, DEFAULT_CORPUS, LONG_CASES


def check(condition, message):
    if not condition:
        raise AssertionError(message)


def load(name, corpus):
    case = (CASES | LONG_CASES)[name]
    path = corpus / ('Regular' if name in CASES else '') / case.filename
    if not path.is_file():
        print(f'SKIP {name} (missing {path})')
        return None
    data = path.read_bytes()
    check(hashlib.sha256(data).hexdigest() == case.world_sha256, f'Unexpected input {path}')
    with zipfile.ZipFile(io.BytesIO(data)) as archive:
        if not any(k.endswith('level.dat') for k in archive.namelist()):
            inner, = (k for k in archive.namelist() if k.endswith('.zip'))
            data = archive.read(inner)
    schematic = Schematic.from_world_zip_bounded(data, *case.area)
    origin = json.loads(schematic.simulation_origin_json())
    check(origin == json.loads(schematic.bounding_box_json())[:3], f'{name} changed world origin')
    return schematic, origin


def same(left, right):
    return len(left) == len(right) and all(
        math.isclose(a, b, rel_tol=0, abs_tol=1e-10) or math.isnan(a) and math.isnan(b)
        for a, b in zip(left, right))


def benchmark(sim, checkpoint, control, case, summary):
    """Time the verified input sequence without per-tick snapshots or assertions."""
    close, opening = json.loads(summary.read_text())['strokes'][:2]
    closing_ticks, opening_ticks = close['stable_ticks'], opening['stable_ticks']
    intervals = [end - start for start, end in
                 zip(case.actions, (*case.actions[1:], case.ticks + 1))]
    check(closing_ticks and opening_ticks and
          0 < closing_ticks <= intervals[0] and 0 < opening_ticks <= intervals[1],
          'expected two completed strokes in the reference')
    samples = []
    for i in range(-5, 101):
        sim.restore(checkpoint)
        sim.clear_changes()
        first_tick = sim.tick_count()
        start = perf_counter_ns()
        sim.use_block(*control)
        sim.run(closing_ticks)
        closed = perf_counter_ns() - start
        sim.run(intervals[0] - closing_ticks)
        start = perf_counter_ns()
        sim.use_block(*control)
        sim.run(opening_ticks)
        opened = perf_counter_ns() - start
        check(sim.tick_count() == first_tick + intervals[0] + opening_ticks,
              'simulation stopped during the active strokes')

        sim.restore(checkpoint)
        sim.clear_changes()
        start = perf_counter_ns()
        for interval in intervals:
            sim.use_block(*control)
            sim.run(interval)
        replay = perf_counter_ns() - start
        check(sim.tick_count() == first_tick + case.ticks, 'simulation stopped during replay')
        if i >= 0:
            samples.append((closed, opened, closed + opened, replay))

    print(f'99 Python binding, median of {len(samples)} runs')
    ticks = (closing_ticks, opening_ticks, closing_ticks + opening_ticks, case.ticks)
    for label, count, times in zip(('Close', 'Open', 'Active', 'Replay'), ticks, zip(*samples)):
        ns = median(times)
        print(f'{label:6} {count:4} ticks  {ns / 1e6:8.3f} ms  {count * 1e9 / ns:9,.0f} TPS')


def verify(corpus, output, *, measure=False):
    loaded = load('99', corpus)
    if loaded is None:
        return
    reference = output / '99' / 'frames.jsonl'
    if not reference.is_file():
        raise FileNotFoundError(f'Run run_door_capture.py --case 99 first. Missing {reference}')
    case = CASES['99']
    schematic, origin = loaded
    sim = TickSimulation.from_schematic(schematic, TickSettleMode.InWorld, *origin, '')
    sim.run(40)
    checkpoint = sim.checkpoint() if measure else None
    control = [x - offset for x, offset in zip(case.input, origin)]

    aperture = [x - offset for x, offset in zip(case.aperture, origin * 2)]

    def world(pos):
        return tuple(x + offset for x, offset in zip(pos, origin))

    # Read IDs once by species and spawn location. Never re-match displaced
    # carts or passengers to whichever body happens to be closest this tick.
    ids = {}
    with reference.open() as trace:
        for t in range(case.ticks + 1):
            row = json.loads(next(trace))
            check(row['tick'] == t, f'bad reference frame {t}')
            if t in case.actions:
                sim.use_block(*control)
            if t:
                sim.step()
            check(sim.has_block_collision(*aperture) is (not row['passable']),
                  f't{t} aperture collision mismatch')
            expected = {tuple(p): s for *p, s in row['blocks']}
            blocks = {world(b['pos']): b['state'] for b in json.loads(sim.world_snapshot_json())}
            if blocks != expected:
                pos = next(p for p in blocks.keys() | expected.keys() if blocks.get(p) != expected.get(p))
                raise AssertionError(f't{t} {pos} expected {expected.get(pos)}, saw {blocks.get(pos)}')
            actual = json.loads(sim.item_entities_json())
            check(not actual['items'], f't{t} unexpected item')
            entities = {uuid: (kind, vec) for uuid, kind, *vec in row['entities']}
            bodies = actual['minecarts'] + actual['frozen']
            check(len(entities) == len(bodies) == case.entities, f't{t} entity count')
            for body in bodies:
                i, k, pos = body['id'], body['kind'], world(body['pos'])
                if not t:
                    ids[i], = [uuid for uuid, (kind, vec) in entities.items()
                               if kind == k and same(pos, vec[:3])]
                kind, vec = entities[ids[i]]
                check(k == kind and same(pos, vec[:3]), f't{t} {i} {k} position {pos} vs {vec[:3]}')
                if 'vel' in body:
                    check(same(body['vel'], vec[3:]), f't{t} {i} {k} velocity mismatch')
            check({ids[b['id']] for b in bodies} == entities.keys(), f't{t} changed identities')
        check(not trace.readline(), 'unexpected extra frames')
    print(f'99 matched {case.ticks + 1} frames of blocks, clearance, body positions and cart velocities')
    if measure:
        benchmark(sim, checkpoint, control, case, reference.with_name('summary.json'))


def verify_closure(name, corpus, close):
    """Check the final material in every aperture cell through the first closure."""
    loaded = load(name, corpus)
    if loaded is None:
        return
    schematic, origin = loaded
    case = LONG_CASES[name]
    sim = TickSimulation.from_schematic(schematic, TickSettleMode.InWorld, *origin, '')
    sim.run_checked(40)
    control = [x - offset for x, offset in zip(case.input, origin)]
    aperture = [x - offset for x, offset in zip(case.aperture, origin * 2)]
    x0, y0, z, x1, y1, z1 = aperture
    check(z == z1 or x0 == x1, f'{name} expected a flat panel')
    cells = [(x, y, depth) for x in range(x0, x1 + 1) for y in range(y0, y1 + 1)
             for depth in range(z, z1 + 1)]
    positions = json.dumps(cells)
    panel = []
    for x, y, depth in cells:
        edge = x in (x0, x1) if z == z1 else depth in (z, z1)
        border = edge or y in (y0, y1)
        glass = case.panel == 'glass' or (case.panel == 'center' and not border)
        panel.append('minecraft:white_stained_glass' if glass else 'minecraft:quartz_block')
    check(not sim.has_block_collision(*aperture), f'{name} obstructed before input')
    sim.use_block(*control)
    for t in range(1, close + 101):
        sim.run_checked(1)
        closed = json.loads(sim.read_probes(positions)) == panel
        check(closed == (t >= close), f'{name} unexpected panel at t{t}')
        if closed:
            check(sim.has_block_collision(*aperture), f'{name} missing collision at t{t}')
    print(f'{name} closed at {close} and stayed closed for 100 further ticks')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('output', type=Path, help='external run_door_capture.py output directory')
    parser.add_argument('--corpus', type=Path, default=DEFAULT_CORPUS)
    parser.add_argument('--benchmark', action='store_true',
                        help='time the 99 close, open and full replay after checking the trace')
    args = parser.parse_args()
    verify(args.corpus, args.output, measure=args.benchmark)
    for name, close in {'312': 154, '364': 177, '432': 197, '493': 221, '608': 593}.items():
        verify_closure(name, args.corpus, close)
    refusals = {
        '888': 'free-standing',
        '308': 'nested Passengers',
        '360': 'free-standing',
        '416': 'baby rider',
        '476': 'armadillo',
        '322': 'NoGravity',
        '375': 'already overlaps another cart',
    }
    for name, detail in refusals.items():
        loaded = load(name, args.corpus)
        if loaded is None:
            continue
        schematic, origin = loaded
        try:
            sim = TickSimulation.from_schematic(schematic, TickSettleMode.InWorld, *origin, '')
            sim.run_checked(40)
        except Exception:
            why = TickSimulation.last_error_detail()
            check(detail in why, f'{name} unexpected refusal {why}')
            print(f'{name} refused as expected ({why})')
        else:
            raise AssertionError(f'{name} needs a full conformance check before admission')


if __name__ == '__main__':
    main()
