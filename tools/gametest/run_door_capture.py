#!/usr/bin/env python3
"""Capture the original door worlds headlessly with each save's own server.

Supply official server.jar and server.txt (server_mappings) in one directory per
Minecraft version. No downloads, clients, listeners or third-party packs. E.g.

  python3 tools/gametest/run_door_capture.py --case 99 --runtime /tmp/versions \
      --jdk /opt/homebrew/opt/openjdk@21 --output /tmp/door-reference

The 99 example reads /tmp/versions/1.20.4/{server.jar,server.txt}. Missing
artifacts skip a case. An unexpected checksum, failed capture or existing run
directory is an error. Keep the output and supplied files outside any checkout.

In the five default cases each frames.jsonl row records absolute [x,y,z,state] blocks, nonempty inventory
slots [slot,item,count] keyed by coordinates or UUID, and entity rows
[uuid,type,x,y,z,vx,vy,vz]. As in TickSimulation, bare NaN preserves nonfinite
velocities for Python's json.loads. Frame zero follows 40 idle ticks once all
area chunks are entity ticking. Actions occur before the indicated ticks.
The passable field tests block collision across the entire aperture, including
piston geometry in adjacent cells. aabbs.json contains local boxes and voxel
plane coordinates (x, y, z) and conduction for states other than moving pistons.
summary.json gives ticks from each input to a full quartz panel or a passable
aperture, first reached and held through the rest of the stroke. It compares
each end of cycle to frame zero and counts differing block frames between runs.

99 and the three 209 cases record two cycles. The 209s need a long closed hold
to transfer wool through a hopper. 888 records its initial closing stroke only.
Other cases require --case, use a 5000-tick hold and record changes in
stationary panel count and passability until 2000 continuous ticks of
clearance or 200000 ticks after the second input.
"""
import argparse
import hashlib
import io
import json
import os
import re
import subprocess
import tempfile
import zipfile
from contextlib import ExitStack
from dataclasses import dataclass, replace
from pathlib import Path

SOURCE = Path(__file__).resolve().parent / 'src'
DEFAULT_CORPUS = Path(os.environ.get('DOOR_CORPUS', '../door-corpus'))


@dataclass(frozen=True)
class Case:
    version: str
    filename: str
    world_sha256: str
    server_sha1: str
    mappings_sha1: str
    entities: int
    input: tuple
    area: tuple
    aperture: tuple
    actions: tuple
    ticks: int
    panel: str = "quartz"


FLAT = ((6, 7, 19), (-10, -3, 18, 10, 9, 22), (-2, 1, 20, 2, 5, 20))
CYCLE = (1, 3001, 7001, 10001)
CASES = {
    '209-1.20.2': Case(
        '1.20.2', '209 5x5 [1.20.2+]',
        'ad7b3ac46b2c240f6a649ee198e22c492f1713f227716d793b14077d29add713',
        '5b868151bd02b41319f54c8d4061b8cae84e665c', 'dced504a9b5df367ddd3477adac084cea8024ba4',
        21, *FLAT, CYCLE, 14000),
    '209-1.20.1': Case(
        '1.20.1', '209 5x5 [1.19.4 - 1.20.1]',
        '67bf177e18227464bd583202136ad4f7c6962f6b27b50a4b5ee3666309dc1076',
        '84194a2f286ef7c14ed7ce0090dba59902951553', '0b4dba049482496c507b2387a73a913230ebbd76',
        21, *FLAT, CYCLE, 14000),
    '209-24w33a': Case(
        '24w33a', '209 5x5 [24w33a].zip',
        '2e08edd98c56d102c48a01b4a8037f2bc3469bff992d0b8aa03badd6b7b73e2c',
        '90f9c80aeef3966343e661a1487b7918c90ae61d', 'cf969f99b7bad6ef4f53aa7a221ed722a959ae1b',
        20, (5, 7, 83), (2, -3, 67, 6, 9, 87), (4, 1, 75, 4, 5, 79), CYCLE, 14000),
    '99': Case(
        '1.20.4', '99 4x4 v5 [1.19+]_',
        '476fc37387e8c6b6c663935433eefd0b1b235ce3d0240bc2c4219f366c98fe1c',
        '8dd1a28015f51b1803213892b50b7b4fc76e594d', 'c1cafe916dd8b58ed1fe0564fc8f786885224e62',
        14, (30, 20, -86), (28, 11, -87, 40, 21, -83), (32, 14, -85, 35, 17, -85),
        (1, 201, 401, 601), 800),
    '888': Case(
        '1.21.3', '888 11x11 [1.21+].zip',
        '24bdcc445384368167531678d10bf914a35388b501ecefef47b654dbdaa6f6cd',
        '45810d238246d90e811d896f87b14695b7fb6839', 'c70e10f72ea65bb97e156143fd97c852dc958325',
        182, (3, 21, 28), (-12, -14, 27, 13, 24, 31), (-5, 4, 29, 5, 14, 29),
        (1,), 800),
}


# The additional saves can take hundreds of thousands of ticks. Opt in
# explicitly and use compact aperture traces for these.
LONG_CASES = {
    '888-long': replace(CASES['888'], filename='Regular/' + CASES['888'].filename,
                        entities=-1, actions=(1, 5001), ticks=205000),
    '322': Case(
        '1.21.6-pre4', 'Center glass/322_6x6_center_glass_V1_1.21.6.zip',
        'a30bac21f95a83bbdea180a080aab0ca7d84d2ad773bc26587a8e56cf93de3af',
        '650e7d088d8b243a9159641cef75303587ba36bd', '1e1892e1de808cae57681ce31b719e8192d4c045',
        -1, (76, 13, -154), (70, 13, -155, 83, 35, -154),
        (73, 26, -155, 78, 31, -155), (1, 5001), 205000, panel='center'),
    '375': Case(
        '1.21.6-rc1', 'Center glass/375_7x7_center_glass_V1_1.21.6.zip',
        '82107690c525e3756f22c83b84d17005db2e9f0ed748119ecdb33cec06a1a1d9',
        '2794c776ee51c3f3bd6b111ecfe5926b4f49df19', '4593d5bb24e3f42cffed70f12a07b18e085f67de',
        -1, (99, 12, -154), (93, 12, -155, 107, 36, -154),
        (96, 26, -155, 102, 32, -155), (1, 5001), 205000, panel='center'),
    '432': Case(
        '1.21.6', 'Center glass/432_8x8_center_glass_V1_1.21.6.zip',
        '8079906147dfbad01a275aa54a9f131f1e74383e1f58109e466810d066ad6de6',
        '6e64dcabba3c01a7271b4fa6bd898483b794c59b', '94d453080a58875d3acc1a9a249809767c91ed40',
        -1, (124, 11, -154), (118, 11, -155, 133, 37, -154),
        (121, 26, -155, 128, 33, -155), (1, 5001), 205000, panel='center'),
    '493': Case(
        '1.21.6', 'Center glass/493_9x9_center_glass_V1_1.21.6.zip',
        '0a2187783c8a6283beb7c25346c48f5e78157a77b6926d28281b69e21d6a3445',
        '6e64dcabba3c01a7271b4fa6bd898483b794c59b', '94d453080a58875d3acc1a9a249809767c91ed40',
        -1, (151, 10, -154), (144, 10, -155, 160, 38, -154),
        (147, 26, -155, 155, 34, -155), (1, 5001), 205000, panel='center'),
    '312': Case(
        '1.21.7', 'Glass/312b_5x5_glass_V1.1_1.21.6.zip',
        '9f765bce288807405dfe5e6bb44e9cf2dfea9d9b864c4a8b063be76866a7bfeb',
        '05e4b48fbc01f0385adb74bcff9751d34552486c', 'eb1e1eb47cb740012fc82eacc394859463684132',
        -1, (70, 13, -176), (70, 12, -178, 82, 35, -176),
        (73, 26, -177, 77, 30, -177), (1, 5001), 205000, panel='glass'),
    '364': Case(
        '1.21.8', 'Glass/364b_6x6_glass_V1_1.21.6.zip',
        'f2f384646473b984052b73e2f0c9f5fedc8cf9d74d4283784c93c865214a2d86',
        '6bce4ef400e4efaa63a13d5e6f6b500be969ef81', 'eb1e1eb47cb740012fc82eacc394859463684132',
        -1, (103, 11, -176), (93, 11, -177, 106, 36, -176),
        (96, 26, -177, 101, 31, -177), (1, 5001), 205000, panel='glass'),
    '308': Case(
        '1.21', 'Regular/308 6x6 [1.21+]',
        '9fd5740d5f751fc275bdce3998a2f35f41567a58962f653a001430a780892dff',
        '450698d1863ab5180c25d7c804ef0fe6369dd1ba', '31c77994d96f05ba25a870ada70f47f315330437',
        -1, (60, 21, -68), (55, 1, -68, 68, 22, -66),
        (60, 13, -67, 65, 18, -67), (1, 5001), 205000),
    '360': Case(
        '25w05a', 'Regular/360 7x7 [1.21.5+]',
        'dd4d5ef066ca9d8c839a1dc42cad993a4fccd1f67f40b6730e6c63ec4bda2632',
        '2c873903a90c9633dd6bd2e3501046100daceafd', 'bed2cd62c9c5cf4c173360647c577aedb65c8a1c',
        -1, (122, 26, -78), (115, 4, -78, 129, 27, -77),
        (120, 17, -77, 126, 23, -77), (1, 5001), 205000),
    '416': Case(
        '25w08a', 'Regular/416 8x8 v2 [1.21.5] .zip',
        '1171e012ded7471173133e0d0ac5b8136af9142e27e6b25f772a5ab030f1b73e',
        'a813292f7680fa8e2c3514d9a55773badcee2dc9', '7229a454047aa07a310b1defc4b772d30808fde9',
        -1, (171, 29, -51), (164, 5, -52, 179, 30, -51),
        (167, 19, -52, 174, 26, -52), (1, 5001), 205000),
    '476': Case(
        '25w10a', 'Regular/476 9x9 [1.21.5+].zip',
        'e1405774c6ae0b7daf5d34d194f46d75115f876c31e726adbb327a755e931c57',
        '0177c3a044813dc7d10b43b14b7f47224bd43067', '218c144d03dfb0db51a15e4a05ff793703e5a54a',
        -1, (174, 31, -84), (166, 4, -85, 182, 31, -84),
        (169, 19, -85, 177, 27, -85), (1, 5001), 205000),
    '608': Case(
        '1.21', 'Regular/608 10x10 v2 [1.21+]',
        'b997f7d6b54c90b68dd13c62fba156d77b05dbb896759000d5dc3908e1efb132',
        '450698d1863ab5180c25d7c804ef0fe6369dd1ba', '31c77994d96f05ba25a870ada70f47f315330437',
        -1, (-230, 129, -98), (-230, 99, -101, -228, 130, -83),
        (-229, 116, -98, -229, 125, -89), (1, 5001), 205000),
}


def snapshot(frame, area):
    # Shared saves may load several independent doors. Apply the crop's
    # half-open entity bounds at both endpoints. Crossing the boundary
    # changes the set of identities, so leaving the area fails a reset.
    x, y, z, a, b, c = area
    bodies = sorted(row for row in frame['entities'] if x <= row[2] < a + 1
                    and y <= row[3] < b + 1 and z <= row[4] < c + 1)
    ids = {row[0] for row in bodies}
    return {
        'blocks': frame['blocks'],
        'inventories': {k: v for k, v in frame['inventories'].items() if ',' in k or k in ids},
        'positions': [body[:5] for body in bodies],
        # Preserve NaN and distinguish signed zero for velocity comparison.
        'velocities': [repr([body[0], *body[5:]]) for body in bodies],
    }


def summarize_long(case, path):
    """Recover first and sustained transitions from the sparse change log."""
    first = [None, None]
    stable = [None, None]
    last = -1
    with path.open() as stream:
        for frame in map(json.loads, stream):
            now = frame['tick']
            if now <= last or (last < 0 and (now != 0 or not frame['passable'])):
                raise ValueError(f'Invalid aperture frame at {now}')
            last = now
            index = int(now >= case.actions[1])
            reached = frame['passable'] if index else frame['panel'] == frame['size']
            if reached:
                elapsed = now - case.actions[index] + 1
                first[index] = first[index] or elapsed
                stable[index] = stable[index] or elapsed
            else:
                stable[index] = None
    if last < case.actions[1]:
        raise ValueError('Missing opening stroke')
    clear_ticks = last - case.actions[1] + 2 - stable[1] if stable[1] else 0
    if clear_ticks < 2000:
        if last < case.ticks:
            raise ValueError('Long capture stopped before sustained clearance')
        stable[1] = None
    start_frame = json.loads((path.parent / 'frame0.json').read_text())
    end_frame = json.loads((path.parent / f'frame{last}.json').read_text())
    initial, end = snapshot(start_frame, case.area), snapshot(end_frame, case.area)
    return dict(strokes=[dict(input_tick=t, action=('close', 'open')[i], first_ticks=first[i],
                              stable_ticks=stable[i]) for i, t in enumerate(case.actions)],
                last_tick=last, returned_to_initial=[{key: end[key] == initial[key] for key in initial}])


def prepare_world(archive, work, case):
    # Only the reviewed corpus archives are accepted. Never unpack arbitrary
    # zip paths or load commands, players, packs or other saved dimensions.
    with ExitStack() as stack:
        world = stack.enter_context(zipfile.ZipFile(archive))
        if not any(k.endswith('level.dat') for k in world.namelist()):
            inner, = (k for k in world.namelist() if k.endswith('.zip'))
            world = stack.enter_context(zipfile.ZipFile(io.BytesIO(world.read(inner))))
        for entry in world.namelist():
            name = entry.partition('/')[2]
            if name == 'level.dat':
                dest = work / 'source.dat'
            elif re.fullmatch(r'(region|entities)/r\.-?\d+\.-?\d+\.mca', name):
                dest = work / 'universe/world' / name
            else:
                continue
            dest.parent.mkdir(parents=True, exist_ok=True)
            dest.write_bytes(world.read(entry))
    (work / 'options.txt').write_text('soundCategory_master:0.0\n')
    with (work / 'capture.properties').open('w') as config:
        for key in ('input', 'area', 'aperture', 'actions'):
            print(key, ','.join(map(str, getattr(case, key))), sep='=', file=config)
        print(f'panel={case.panel}', file=config)
        print(f'entities={case.entities}\nticks={case.ticks}', file=config)
        print('experimental=' + str(case.version == '24w33a').lower(), file=config)


def summarize(case, path):
    """Measure each stroke from its input tick, including that tick."""
    x0, y0, z0, x1, y1, z1 = case.aperture
    volume = (x1 - x0 + 1) * (y1 - y0 + 1) * (z1 - z0 + 1)
    strokes, resets, block_hashes = [], [], []
    with path.open() as frames:
        frame = json.loads(next(frames))
        if frame['tick'] != 0 or not frame['passable']:
            raise ValueError('Expected an open aperture in frame zero')
        initial = snapshot(frame, case.area)
        stops = (*case.actions[1:], case.ticks + 1)
        for stroke, (start, stop) in enumerate(zip(case.actions, stops)):
            opening = stroke % 2 == 1
            first, stable = None, None
            for tick in range(start, stop):
                frame = json.loads(next(frames))
                if frame['tick'] != tick:
                    raise ValueError(f'Missing tick {tick}')
                if opening:
                    reached = frame['passable']
                else:
                    reached = sum(
                        state == 'minecraft:quartz_block'
                        for x, y, z, state in frame['blocks']
                        if x0 <= x <= x1 and y0 <= y <= y1 and z0 <= z <= z1
                    ) == volume
                if reached:
                    first = first or tick - start + 1
                    stable = stable or tick - start + 1
                else:
                    stable = None
                # Cells always have the same traversal order. Store a digest
                # per tick to compare two cycles without retaining the world.
                block_hashes.append(hashlib.sha256(repr(frame['blocks']).encode()).digest())
            strokes.append(dict(input_tick=start, action='open' if opening else 'close',
                                first_ticks=first, stable_ticks=stable))
            if opening:
                end = snapshot(frame, case.area)
                resets.append({key: end[key] == initial[key] for key in initial})
        if next(frames, None) is not None:
            raise ValueError('Unexpected extra frames')
    result = dict(strokes=strokes, returned_to_initial=resets)
    if len(resets) == 2:
        period = case.ticks // 2
        result['different_block_frames'] = sum(a != b for a, b in zip(block_hashes, block_hashes[period:]))
    return result


def run_case(name, args):
    case = (CASES | LONG_CASES)[name]
    if name in LONG_CASES:
        case = replace(case, actions=(1, args.hold + 1), ticks=args.hold + args.opening_budget)
    runtime = args.runtime.resolve() / case.version
    jar, mappings = runtime / 'server.jar', runtime / 'server.txt'
    archive = args.corpus.resolve() / ('Regular' if name in CASES else '') / case.filename
    for path, digest, expected in [(archive, hashlib.sha256, case.world_sha256),
                                   (jar, hashlib.sha1, case.server_sha1),
                                   (mappings, hashlib.sha1, case.mappings_sha1)]:
        if not path.is_file():
            print(f'SKIP {name} (missing {path})')
            return
        if digest(path.read_bytes()).hexdigest() != expected:
            raise ValueError(f'Unexpected checksum for {path}')
    out = args.output.resolve() / name
    out.mkdir(parents=True, exist_ok=False)
    jdk = args.jdk.resolve() / 'bin'
    with tempfile.TemporaryDirectory(dir=out) as scratch, (out / 'capture.log').open('w') as log:
        work = Path(scratch)
        prepare_world(archive, work, case)
        with zipfile.ZipFile(jar) as bundle:
            jars = [bundle.extract(p, work) for p in bundle.namelist()
                    if p.startswith(('META-INF/versions/', 'META-INF/libraries/')) and p.endswith('.jar')]
        compile_cmd = [jdk / 'javac', '-J-Djava.awt.headless=true', '-d', work,
                       SOURCE / 'TraceCapture12111.java', SOURCE / 'DoorCapture.java']
        run_cmd = [jdk / 'java', '-Djava.awt.headless=true', '-XX:ActiveProcessorCount=4', '-Xmx2G']
        commands = [compile_cmd]
        if args.egg_seed is not None:
            export = '--add-exports=java.base/jdk.internal.org.objectweb.asm=ALL-UNNAMED'
            compile_cmd.extend([export, SOURCE / 'DoorRandom.java'])
            (work / 'agent.mf').write_text('Premain-Class: org.nucleation.oracle.DoorRandom\n')
            commands.append([jdk / 'jar', '-J-Djava.awt.headless=true', 'cfm', 'random.jar',
                             'agent.mf', 'org/nucleation/oracle'])
            run_cmd.extend([export, f'-Ddoor.seed={args.egg_seed}', f'-javaagent:random.jar={mappings}'])
        run_cmd.extend(['-cp', os.pathsep.join([str(work), *jars]), 'org.nucleation.oracle.DoorCapture', mappings])
        commands.append(run_cmd)
        for command in commands:
            try:
                subprocess.run(command, cwd=work, stdout=log, stderr=subprocess.STDOUT, check=True, timeout=1800 if name in LONG_CASES else 300)
            except (subprocess.CalledProcessError, subprocess.TimeoutExpired):
                raise RuntimeError(f'{name} failed. See {out / "capture.log"}') from None
        if args.egg_seed is not None:
            draws = work / 'draws.tsv'
            sites = {row[1]: int(row[2]) for line in draws.read_text().splitlines()
                     if (row := line.split('\t'))[0] == 'sites'}
            if sites != dict(slot=1, trajectory=3, item=2, timer=1, hatch=2, ejection=1):
                raise ValueError(f'Unexpected mechanical RNG sites: {sites}')
            draws.rename(out / draws.name)
            with (work / 'capture.properties').open('a') as config:
                print(f'egg_seed={args.egg_seed}', file=config)
        analyze = summarize_long if name in LONG_CASES else summarize
        summary = analyze(case, work / 'frames.jsonl')
        for snapshot in work.glob('frame*.json'):
            snapshot.rename(out / snapshot.name)
        (out / 'summary.json').write_text(json.dumps(summary, indent=2) + '\n')
        for filename in ('frames.jsonl', 'aabbs.json', 'capture.properties'):
            (work / filename).rename(out / filename)
    print(f"{name} captured {summary.get('last_tick', case.ticks)} ticks in {out}", flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument('--case', action='append', choices=CASES | LONG_CASES,
                        help='Repeat to select several. Default is the five full traces.')
    parser.add_argument('--corpus', type=Path, default=DEFAULT_CORPUS)
    parser.add_argument('--runtime', type=Path, required=True)
    parser.add_argument('--jdk', type=Path, required=True, help='JDK 21 home')
    parser.add_argument('--output', type=Path, required=True)
    parser.add_argument('--hold', type=int, default=5000, help='Ticks before second input in long cases')
    parser.add_argument('--opening-budget', type=int, default=200000, help='Opening timeout in long cases')
    parser.add_argument('--egg-seed', type=int, help='Seed mechanical RNG calls for the selected 209 builds (JDK 21)')
    args = parser.parse_args()
    if args.egg_seed is not None and (not args.case or not all(case.startswith('209-') for case in args.case)):
        parser.error('--egg-seed requires explicit 209 cases only')
    if args.egg_seed is not None and not -(1 << 63) <= args.egg_seed < (1 << 63):
        parser.error('--egg-seed must fit a signed 64-bit integer')
    if min(args.hold, args.opening_budget) < 1:
        parser.error('Tick budgets must be positive')
    output = args.output.resolve()
    if any((p / '.git').exists() for p in (output, *output.parents)):
        parser.error('Choose a scratch output directory outside git checkouts')
    for name in args.case or CASES:
        run_case(name, args)


if __name__ == '__main__':
    main()
