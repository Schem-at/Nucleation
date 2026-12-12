#!/usr/bin/env python3
"""Replay seeded headless 209 captures with the public Rust schematic loader.

Run from the repository root with the external directory passed to
run_door_capture.py --egg-seed 0. Uses only Python's standard library and
Cargo. Nothing from the saves, server jars or traces is copied into the repo.
"""
import argparse
import hashlib
import io
import json
import math
import subprocess
import zipfile
from pathlib import Path

from run_door_capture import CASES, DEFAULT_CORPUS


EGG_CASES = tuple(name for name in CASES if name.startswith('209-'))


def check(condition, message):
    if not condition:
        raise AssertionError(message)


def same(left, right):
    return len(left) == len(right) and all(
        math.isclose(a, b, rel_tol=0, abs_tol=1e-10) or math.isnan(a) and math.isnan(b)
        for a, b in zip(left, right))


def inventory(data, ids):
    # Java returns bare item names in 1.20.x and namespaced IDs in 24w33a.
    result = {}
    for key, stacks in data.items():
        if isinstance(stacks, int):
            result[key] = stacks
        elif stacks:
            if key.isdigit():
                key = ids[int(key)]
            result[key] = sorted((i, k.removeprefix('minecraft:'), n) for i, k, n in stacks)
    return result


def compare(t, actual, row, ids, loose, lays):
    tick, clear, blocks, bodies, inventories = actual
    check(tick == row['tick'] == t, f'bad frame number {t}')
    check(clear == row['passable'], f't{t} aperture collision mismatch')
    got = {tuple(p): k for *p, k in blocks}
    expected = {tuple(p): k for *p, k in row['blocks']}
    if got != expected:
        p = next(p for p in got.keys() | expected.keys() if got.get(p) != expected.get(p))
        raise AssertionError(f't{t} {p} expected {expected.get(p)}, got {got.get(p)}')

    # Fix identity on the first frame each entity appears, including new
    # chicks. Never rematch carts by nearest position later in the run.
    entities = {uuid: (k, pos) for uuid, k, *pos in row['entities']}
    check(len(entities) == len(bodies), f't{t} entity count {len(bodies)} vs {len(entities)}')
    max_drift = 0
    for i, kind, pos, vel in bodies:
        if i not in ids:
            if kind == 'minecraft:item' and t in lays:
                loose.add(i)
            matches = [uuid for uuid, (k, vec) in entities.items()
                       if uuid not in ids.values() and kind == k and (same(pos, vec[:3]) or i in loose)]
            check(matches, f't{t} unmatched new {i} {kind} at {pos}')
            ids[i] = matches[0]
        expected_kind, vec = entities[ids[i]]
        check(kind == expected_kind, f't{t} changed species of entity {i}')
        if not same(pos, vec[:3]):
            # A seated chicken can steer briefly immediately before reseating.
            # This shifts the origin of a freshly laid egg by up to 0.0049
            # blocks. Keep its height, velocity, lifetime and collection exact.
            delta = math.hypot(pos[0] - vec[0], pos[2] - vec[2])
            check(i in loose and same(pos[1:2], vec[1:2]) and delta <= 0.0049 + 1e-10,
                  f't{t} {i} {kind} position {pos} vs {vec[:3]}')
            max_drift = max(max_drift, delta)
        if vel is not None:
            check(same(list(map(float, vel)), vec[3:]),
                  f't{t} {i} {kind} velocity {vel} vs {vec[3:]}')
    check({ids[b[0]] for b in bodies} == entities.keys(), f't{t} entity identities')
    got, expected = inventory(inventories, ids), inventory(row['inventories'], {})
    if got != expected:
        k = next(k for k in got.keys() | expected.keys() if got.get(k) != expected.get(k))
        raise AssertionError(f't{t} inventory {k} expected {expected.get(k)}, got {got.get(k)}')
    return max_drift


def verify(name, corpus, output, binary):
    case = CASES[name]
    source = corpus / 'Regular' / case.filename
    if not source.is_file():
        print(f'SKIP {name} (missing {source})')
        return
    data = source.read_bytes()
    check(hashlib.sha256(data).hexdigest() == case.world_sha256, f'Unexpected input {source}')
    with zipfile.ZipFile(io.BytesIO(data)) as archive:
        if not any(k.endswith('level.dat') for k in archive.namelist()):
            inner, = (k for k in archive.namelist() if k.endswith('.zip'))
            data = archive.read(inner)
    directory = output / name
    props = dict(line.split('=', 1) for line in (directory / 'capture.properties').read_text().splitlines())
    check('egg_seed' in props, f'{name}: capture with --egg-seed 0 first')
    seed = int(props['egg_seed'])
    draws = (directory / 'draws.tsv').read_text().splitlines()
    check(draws[0] == f'seed\t{seed}', f'{name}: missing seed in draw log')
    lays = {int(line.split('\t')[0]) for line in draws if '\ttimer\t' in line and not line.startswith('sites')}
    settings = json.dumps(dict(area=case.area, input=case.input, aperture=case.aperture,
                               actions=case.actions, ticks=case.ticks, seed=seed))
    cmd = [binary] if binary else ['cargo', 'run', '--quiet', '--locked', '--no-default-features',
                                   '--features', 'mc-tick', '--example', 'door_trace', '--']
    ids, loose = {}, set()
    max_drift = drift_frames = 0
    with (directory / 'frames.jsonl').open() as ref, subprocess.Popen(
            [*cmd, settings], stdin=subprocess.PIPE, stdout=subprocess.PIPE) as sim:
        sim.stdin.write(data)
        sim.stdin.close()
        for t in range(case.ticks + 1):
            line = sim.stdout.readline()
            check(line, f'{name}: Rust trace ended before frame {t}')
            drift = compare(t, json.loads(line), json.loads(next(ref)), ids, loose, lays)
            max_drift = max(max_drift, drift)
            drift_frames += bool(drift)
        check(not sim.stdout.readline() and not ref.readline(), f'{name}: extra frames')
        check(sim.wait() == 0, f'{name}: simulation failed')
    summary = json.loads((directory / 'summary.json').read_text())
    strokes = [(s['first_ticks'], s['stable_ticks']) for s in summary['strokes']]
    check(strokes == [(47, 47), (3737, 3745)] * 2, f'{name}: unexpected timings {strokes}')
    print(f'{name} matched {case.ticks + 1} frames of blocks, clearance, inventories, body positions '
          f'and cart/item velocities. Loose egg offset up to {max_drift:.7f} on {drift_frames} frames.')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('output', type=Path)
    parser.add_argument('--corpus', type=Path, default=DEFAULT_CORPUS)
    parser.add_argument('--binary', type=Path, help='use an existing door_trace executable')
    parser.add_argument('--case', choices=EGG_CASES, action='append')
    args = parser.parse_args()
    for name in args.case or EGG_CASES:
        verify(name, args.corpus, args.output, args.binary)


if __name__ == '__main__':
    main()
