#!/usr/bin/env python3
"""Pictures of a built CPU with the screen it really shows, and a check of that screen.

    render_real_cpu.py cpu.schem -o out                         the screen as it is in the file
    render_real_cpu.py cpu.schem --frames captured -o out       one picture per frame, and GIFs
    render_real_cpu.py cpu.schem --frames captured --golden teapot_live -o out

`captured` holds a frame per file, numbered by the last number in its name: `.pbm`
images, or `.schem` snapshots of the machine or of its screen alone. Frames are put
into the copper bulbs of the screen before rendering. In `out`:

    screen_NN.pbm, .png   the pixels, as seen by someone in front of the wall
    front_NN.png          the wall from the front, its bulbs before a black panel
    iso_NN.png            the wall and what is built around it
    machine.png           all of the machine, if that is much more
    screen.gif, front.gif, iso.gif

The screen is found without help: a grid of copper bulbs with the size of a frame,
upright, with (almost) only air in front of it. Everything is rendered by `nucleation render`, from
nucleation-cli. It is taken from --nucleation, $NUCLEATION, the PATH or Cargo's
target folder. GIFs of the 3D views need ffmpeg.

The renderer's built-in textures have no copper bulbs, so redstone lamps stand in for
them. With --pack it uses the real ones from a resource pack.

With --golden every frame is compared with a reference: the name of a ROM or a
folder. The exit status is 1 if a pixel differs.
"""

import argparse
import gzip
import math
import os
import re
import shutil
import struct
import subprocess
import sys
import tempfile
from array import array
from collections import Counter, defaultdict
from concurrent.futures import ThreadPoolExecutor

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.join(HERE, "..")
sys.path.insert(0, ROOT)

from rvkit import image, nbt  # noqa: E402
from rvkit.schem import format_state, parse_state, varint  # noqa: E402

BULB = re.compile(r"minecraft:(waxed_)?((exposed|weathered|oxidized)_)?copper_bulb$")
AIR = {"minecraft:air", "minecraft:cave_air", "minecraft:void_air"}
LIT, DARK, PANEL = "minecraft:redstone_lamp[lit=true]", "minecraft:redstone_lamp[lit=false]", "minecraft:black_concrete"
# Blocks that the renderer's own textures lack.
STAND_INS = {"minecraft:smooth_stone_slab": "minecraft:smooth_stone", "minecraft:polished_deepslate": "minecraft:gray_concrete"}
MOST_BLOCKS = 450_000  # that the renderer gets; its largest mesh buffer is 256 MiB
MOST_COVERED = 0.05  # part of a screen that may have blocks right in front of it
LAYERS = 3  # blocks behind each other, seen from the camera, that are kept
# Camera yaw to look at a wall that faces (axis, side), and which way its columns run for the viewer.
FACING = {("z", 1): (0, 1), ("x", 1): (90, -1), ("z", -1): (180, -1), ("x", -1): (270, 1)}


class RenderError(Exception):
    pass


# --- Reading a schematic of any size ---------------------------------------------------------


class Reader:
    """NBT from a stream. The block data never has to be in memory as a whole."""

    def __init__(self, path, on_blocks=None):
        with open(path, "rb") as f:
            zipped = f.read(2) == b"\x1f\x8b"
        self.on_blocks = on_blocks
        with (gzip.open if zipped else open)(path, "rb") as self.f:
            try:
                if self.take(1) != b"\x0a":
                    raise RenderError(f"{path} is not an NBT file")
                self.string()
                self.root = self.compound()
            except (KeyError, struct.error, EOFError, UnicodeDecodeError):
                raise RenderError(f"{path} is truncated or malformed") from None

    def take(self, n):
        out = self.f.read(n)
        if len(out) != n:
            raise EOFError
        return out

    def number(self, code):
        return struct.unpack(">" + code, self.take(struct.calcsize(code)))[0]

    def string(self):
        return self.take(self.number("H")).decode("utf-8", "surrogateescape")

    def compound(self):
        out = {}
        while kind := self.take(1)[0]:
            name = self.string()
            if kind == nbt.BYTES and name in ("Data", "BlockData"):
                left = self.number("i")
                while left:
                    chunk = self.take(min(left, 1 << 24))
                    left -= len(chunk)
                    if self.on_blocks:
                        self.on_blocks(chunk)
            else:
                out[name] = self.value(kind)
        return out

    def value(self, kind):
        if kind in nbt.FIXED:
            return self.number(nbt.FIXED[kind])
        if kind in nbt.ARRAY_WIDTH:
            return self.take(self.number("i") * nbt.ARRAY_WIDTH[kind])
        if kind == nbt.STRING:
            return self.string()
        if kind == nbt.LIST:
            of, n = self.take(1)[0], self.number("i")
            return [self.value(of) for _ in range(n)]
        if kind == nbt.COMPOUND:
            return self.compound()
        raise KeyError(kind)


class Machine:
    """The blocks of a schematic that are not air: `where` = x + z * W + y * W * L, and `kind`, a number of `states`."""

    def __init__(self, path):
        body = Reader(path).root
        body = body.get("Schematic", body)
        blocks = body.get("Blocks", body)
        if not {"Width", "Height", "Length"} <= set(body) or "Palette" not in blocks:
            raise RenderError(f"{path} is not a Sponge schematic")
        self.size = tuple(body[k] & 0xFFFF for k in ("Width", "Height", "Length"))
        self.classify(blocks["Palette"])
        self.where, self.kind, self.seen, self.rest = array("q"), bytearray(), 0, b""
        Reader(path, self.add)
        w, h, n = self.size
        if self.seen != w * h * n or self.rest:
            raise RenderError(f"{path} has {self.seen} blocks, but its size is {w} x {h} x {n}")

    def classify(self, palette):
        """One byte per state. Dust is told apart only as lit or not, and if there are
        still too many states, the rest looks like the first one of the same block."""
        self.states, number, by_name = [None], {}, {}
        self.table = {}
        for text, index in palette.items():
            name, props = parse_state(text)
            if name in AIR:
                self.table[index] = 0
                continue
            if name == "minecraft:redstone_wire" and props.get("power", "0") != "0":
                props = {**props, "power": "15"}
            state = format_state(name, props)
            if state not in number:
                if len(self.states) < 250 or (name not in by_name and len(self.states) < 256):
                    number[state] = len(self.states)
                    self.states.append(state)
                else:
                    number[state] = by_name.get(name, 1)
                by_name.setdefault(name, number[state])
            self.table[index] = number[state]
        self.single = bytes(self.table.get(i, 0) for i in range(128)) + bytes(128)

    def add(self, chunk):
        """Take the next part of the block data, a sequence of variable-length numbers."""
        chunk = self.rest + chunk
        whole = len(chunk)
        while whole and chunk[whole - 1] >= 0x80:
            whole -= 1
        chunk, self.rest = chunk[:whole], chunk[whole:]
        if max(self.table) < 128:
            kinds = chunk.translate(self.single)
        else:

            def convert(m):
                run = m.group()
                if run[0] < 0x80:
                    return run.translate(self.single)
                return bytes([self.table[sum((b & 0x7F) << 7 * i for i, b in enumerate(run))]])

            kinds = re.sub(rb"[\x80-\xff]+[\0-\x7f]|[\0-\x7f]+", convert, chunk)
        for m in re.finditer(rb"[^\0]+", kinds):
            self.where.extend(range(self.seen + m.start(), self.seen + m.end()))
            self.kind += m.group()
        self.seen += len(kinds)

    def point(self, at):
        w, _, n = self.size
        layer, x = at // (w * n), at % w
        return x, layer, at % (w * n) // w


# --- The screen --------------------------------------------------------------------------------


class Screen:
    """A wall of bulbs. `cells[row][column]` is the block (x, y, z) of a pixel, as seen from in front."""

    def __init__(self, machine, width, height):
        self.width, self.height = width, height
        name = [state and parse_state(state) for state in machine.states]
        bulbs = {i: s[1].get("lit") == "true" for i, s in enumerate(name) if s and BULB.match(s[0])}
        lit = {machine.point(at): bulbs[k] for at, k in zip(machine.where, machine.kind) if k in bulbs}
        found = []
        for axis in "zx":
            planes = defaultdict(set)
            for x, y, z in lit:
                planes[z if axis == "z" else x].add((x if axis == "z" else z, y))
            for depth, points in planes.items():
                if len(points) < width * height:
                    continue
                columns = self.regular(Counter(u for u, _ in points), width, height)
                rows = self.regular(Counter(v for _, v in points), height, width)
                if columns and rows and all((u, v) in points for u in columns for v in rows):
                    found.append((axis, depth, columns, rows))
        if not found:
            raise RenderError(f"no upright {width} x {height} grid of copper bulbs in this schematic")
        near = set()  # the blocks right before and behind each candidate
        for axis, depth, *_ in found:
            near |= {(axis, depth - 1), (axis, depth + 1)}
        taken = defaultdict(set)
        for at in machine.where:
            x, y, z = machine.point(at)
            if ("z", z) in near:
                taken["z", z].add((x, y))
            if ("x", x) in near:
                taken["x", x].add((z, y))
        best = []
        for axis, depth, columns, rows in found:
            for side in (1, -1):
                before = taken[axis, depth + side]
                covered = sum((u, v) in before for u in columns for v in rows)
                best.append((covered, -side * depth, axis, side, depth, columns, rows))
        covered, _, axis, side, depth, columns, rows = min(best)
        if covered > width * height * MOST_COVERED:
            raise RenderError(f"the only {width} x {height} grids of bulbs have blocks right in front, at least {covered}")
        self.covered = covered
        self.yaw, run = FACING[axis, side]
        self.name = {0: "south", 90: "east", 180: "north", 270: "west"}[self.yaw]
        self.cells = [[(u, v, depth) if axis == "z" else (depth, v, u) for u in columns[::run]] for v in rows[::-1]]
        self.frame = [sum(lit[p] << x for x, p in enumerate(row)) for row in self.cells]

    @staticmethod
    def regular(counts, wanted, least):
        """The `wanted` evenly spaced coordinates that hold a full line of bulbs, or None."""
        at = sorted(c for c, n in counts.items() if n >= least)
        if len(at) != wanted or len({b - a for a, b in zip(at, at[1:])}) > 1:
            return None
        return at

    def lit(self, frame):
        """{block: whether it is lit} for a frame."""
        return {p: bool(bits >> x & 1) for bits, row in zip(frame, self.cells) for x, p in enumerate(row)}


def read_pbm(path):
    """(width, rows) of a PBM, plain or binary. A row is a number with column x in bit x."""
    with open(path, "rb") as f:
        blob = f.read()
    m = re.match(rb"P([14])\s+(?:#[^\n]*\n\s*)*(\d+)\s+(?:#[^\n]*\n\s*)*(\d+)(\s)", blob)
    if not m:
        raise RenderError(f"{path} is not a PBM image")
    width, height = int(m.group(2)), int(m.group(3))
    if m.group(1) == b"1":
        bits = [b - 48 for b in re.sub(rb"#[^\n]*", b"", blob[m.end() :]) if b in b"01"]
        if len(bits) != width * height:
            raise RenderError(f"{path} has {len(bits)} pixels, not {width} x {height}")
        return width, [sum(b << x for x, b in enumerate(bits[y * width : (y + 1) * width])) for y in range(height)]
    stride, data = (width + 7) // 8, blob[m.end() :]
    if len(data) != stride * height:
        raise RenderError(f"{path} has {len(data)} bytes of pixels, not {stride * height}")
    rows = (int.from_bytes(data[y * stride : (y + 1) * stride], "big") >> -width % 8 for y in range(height))
    return width, [int(f"{row:0{width}b}"[::-1], 2) for row in rows]


def write_pbm(path, frame, width):
    rows = (int(f"{row:0{width}b}"[::-1], 2) << -width % 8 for row in frame)
    with open(path, "wb") as f:
        f.write(b"P4\n%d %d\n" % (width, len(frame)) + b"".join(row.to_bytes((width + 7) // 8, "big") for row in rows))


def numbered(folder, endings):
    """{number: path} of the files in a folder."""
    out = {}
    for name in sorted(os.listdir(folder)):
        stem, ending = os.path.splitext(name)
        digits = re.findall(r"\d+", stem)
        if ending in endings and digits:
            if int(digits[-1]) in out:
                raise RenderError(f"{folder} has two files for frame {int(digits[-1])}")
            out[int(digits[-1])] = os.path.join(folder, name)
    if not out:
        raise RenderError(f"{folder} has no numbered {' or '.join(endings)} files")
    return out


def load_frame(path, width, height):
    if path.endswith(".schem"):
        return Screen(Machine(path), width, height).frame
    size = read_pbm(path)
    if (size[0], len(size[1])) != (width, height):
        raise RenderError(f"{path} is {size[0]} x {len(size[1])}, the screen is {width} x {height}")
    return size[1]


def compare(frame, want, width):
    """What is wrong with a frame, or None."""
    wrong = sum((a ^ b).bit_count() for a, b in zip(frame, want))
    if not wrong:
        return None
    mirrored = [int(f"{row:0{width}b}"[::-1], 2) for row in frame]
    for name, other in (("upside down", frame[::-1]), ("mirrored", mirrored), ("turned by 180 degrees", mirrored[::-1])):
        if other == want:
            return f"{wrong} pixels differ: it is {name}"
    return f"{wrong} pixels differ"


# --- Rendering ---------------------------------------------------------------------------------


def write_schem(path, blocks):
    """Save {(x, y, z): state}, moved to the origin."""
    low = [min(p[i] for p in blocks) for i in range(3)]
    w, h, n = (max(p[i] for p in blocks) - low[i] + 1 for i in range(3))
    palette, data = {"minecraft:air": 0}, array("H", bytes(2 * w * h * n))
    for (x, y, z), state in blocks.items():
        data[x - low[0] + (z - low[2]) * w + (y - low[1]) * w * n] = palette.setdefault(state, len(palette))
    if len(palette) <= 128:
        raw = bytes(data)[:: data.itemsize] if sys.byteorder == "little" else bytes(data)[1 :: data.itemsize]
    else:
        raw = b"".join(map([varint(i) for i in range(len(palette))].__getitem__, data))
    contents = {
        "Palette": (nbt.COMPOUND, {k: (nbt.INT, v) for k, v in palette.items()}),
        "Data": (nbt.BYTES, raw),
        "BlockEntities": (nbt.LIST, (nbt.COMPOUND, [])),
    }
    body = {
        "Version": (nbt.INT, 3),
        "DataVersion": (nbt.INT, 3955),
        "Width": (nbt.SHORT, w),
        "Height": (nbt.SHORT, h),
        "Length": (nbt.SHORT, n),
        "Offset": (nbt.INTS, nbt.ints([0, 0, 0])),
        "Blocks": (nbt.COMPOUND, contents),
    }
    with open(path, "wb") as f:
        f.write(nbt.dump("", {"Schematic": (nbt.COMPOUND, body)}))


def visible(points, yaw, pitch, layers):
    """Those of the points that have fewer than `layers` others in front of them for the camera."""
    a, b = math.radians(yaw), math.radians(pitch)
    right = math.cos(a), 0.0, -math.sin(a)
    toward = math.sin(a) * math.cos(b), math.sin(b), math.cos(a) * math.cos(b)
    up = -math.sin(a) * math.sin(b), math.cos(b), -math.cos(a) * math.sin(b)
    order = sorted(points, key=lambda p: -(p[0] * toward[0] + p[1] * toward[1] + p[2] * toward[2]))
    count, out = Counter(), []
    for p in order:
        x, y, z = p
        spot = round(x * right[0] + z * right[2]), round(x * up[0] + y * up[1] + z * up[2])
        if count[spot] < layers:
            count[spot] += 1
            out.append(p)
    return out


class Renderer:
    def __init__(self, program, pack):
        self.program, self.pack, self.unknown = program, pack, set()

    def state(self, state, lit=None):
        """The state to render: with the bulb set to `lit`, and a lamp for a bulb if there is no resource pack."""
        name, props = parse_state(state)
        if BULB.match(name):
            if lit is None:
                lit = props.get("lit") == "true"
            return format_state(name, {**props, "lit": str(lit).lower()}) if self.pack else LIT if lit else DARK
        return state if self.pack else STAND_INS.get(name, state)

    def render(self, blocks, out, yaw, pitch, width, height):
        with tempfile.TemporaryDirectory() as folder:
            path = os.path.join(folder, "scene.schem")
            write_schem(path, blocks)
            command = [self.program, "render", path, "-o", out, "--width", str(width), "--height", str(height)]
            command += ["--yaw", str(yaw), "--pitch", str(pitch), "--tight", *(["--pack", self.pack] if self.pack else [])]
            r = subprocess.run(command, capture_output=True, text=True)
        said = r.stdout + r.stderr
        self.unknown |= set(re.findall(r"Failed to resolve block (\w+:\w+)", said))
        if r.returncode or not os.path.exists(out):
            raise RenderError(f"nucleation render failed:\n{said.strip()[-800:]}")


class View:
    """The part of a machine that one picture shows, reduced to what its camera can see."""

    def __init__(self, machine, screen, low, high, turn, pitch):
        self.yaw, self.pitch = (screen.yaw + turn) % 360, pitch
        inside = {}
        for at, kind in zip(machine.where, machine.kind):
            p = machine.point(at)
            if all(a <= v <= b for a, v, b in zip(low, p, high)):
                inside[p] = kind
        self.total, self.step = len(inside), 1
        pixels = {p for row in screen.cells for p in row}
        # A picture has no use for blocks much smaller than its pixels.
        while max(b - a for a, b in zip(low, high)) / self.step > 700:
            self.step *= 2
        while True:
            n = self.step
            cells = inside
            if n > 1:  # one full block stands for n x n x n, a bulb of the screen before any other
                cells = {}
                for p, kind in inside.items():
                    cell = p[0] // n, p[1] // n, p[2] // n
                    if p in pixels or cell not in cells:
                        cells[cell] = kind
            for layers in range(LAYERS, 0, -1):
                kept = visible(cells, self.yaw, pitch, layers)
                if len(kept) <= MOST_BLOCKS:
                    break
            else:
                self.step *= 2
                continue
            break
        self.blocks = {p: machine.states[cells[p]] for p in kept}
        self.pixels = [(p, (p[0] // n, p[1] // n, p[2] // n)) for p in pixels]
        # The camera looks at the front of the screen, but make sure.
        for p, cell in self.pixels:
            self.blocks[cell] = machine.states[inside[p]] if n == 1 else machine.states[cells[cell]]

    SOLID = {"redstone_wire": "red_concrete", "redstone_torch": "red_concrete", "redstone_wall_torch": "red_concrete",
             "repeater": "light_gray_concrete", "comparator": "light_gray_concrete", "lever": "light_gray_concrete"}  # fmt: skip

    def scene(self, renderer, lit):
        out = {}
        for p, state in self.blocks.items():
            if self.step > 1:
                solid = self.SOLID.get(parse_state(state)[0].removeprefix("minecraft:"))
                state = f"minecraft:{solid}" if solid else state
            out[p] = renderer.state(state)
        shown = {}
        for p, cell in self.pixels:
            shown[cell] = shown.get(cell, False) or lit[p]
        for cell, on in shown.items():
            out[cell] = renderer.state(self.blocks[cell], on)
        return out


def front_scene(renderer, screen, frame):
    """The bulbs before a black panel, laid out like the wall but always facing south."""
    pitch = max(abs(a - b) for a, b in zip(screen.cells[0][0], screen.cells[0][1]))
    rise = screen.cells[0][0][1] - screen.cells[1][0][1]
    w, h = pitch * (screen.width - 1), rise * (screen.height - 1)
    out = {(x, y, 0): PANEL for x in range(-2, w + 3) for y in range(-2, h + 3)}
    for row, bits in enumerate(frame):
        for column in range(screen.width):
            out[pitch * column, h - rise * row, 1] = renderer.state("minecraft:waxed_copper_bulb", bool(bits >> column & 1))
    return out


def gif(ffmpeg, pictures, out, delay):
    """Join pictures of the same size. Few colors and no dithering keep the pixels sharp."""
    with tempfile.TemporaryDirectory() as folder:
        for i, path in enumerate(pictures):
            shutil.copyfile(path, os.path.join(folder, f"{i:05}.png"))
        graph = "split[a][b];[a]palettegen=max_colors=64:stats_mode=full[p];[b][p]paletteuse=dither=none"
        command = [ffmpeg, "-v", "error", "-y", "-framerate", f"100/{delay}", "-i", os.path.join(folder, "%05d.png")]
        subprocess.run([*command, "-vf", graph, "-loop", "0", out], check=True)


def find_nucleation(given):
    target = os.environ.get("CARGO_TARGET_DIR") or os.path.join(ROOT, "..", "..", "..", "target")
    for path in (given, os.environ.get("NUCLEATION"), shutil.which("nucleation"), os.path.join(target, "release", "nucleation")):
        if path and os.access(path, os.X_OK):
            return path
        if path and path == given:
            break
    raise RenderError("the nucleation CLI was not found; build it with `cargo build --release -p nucleation-cli`")


# --- Main --------------------------------------------------------------------------------------


def run(args):
    width, height = (int(v) for v in args.size.split("x"))
    renderer = None if args.no_3d else Renderer(find_nucleation(args.nucleation), args.pack)
    machine = Machine(args.schem)
    screen = Screen(machine, width, height)
    x, y, z = screen.cells[0][0]
    print(f"{args.schem}: {len(machine.where):,} blocks, {' x '.join(map(str, machine.size))}")
    print(f"screen: {width} x {height}, faces {screen.name}, its top left pixel is the bulb at {x}, {y}, {z}")
    if screen.covered:
        print(f"note: {screen.covered} of its bulbs have a block right in front of them, which hides them in the iso view")

    if args.frames:
        frames = {n: load_frame(path, width, height) for n, path in numbered(args.frames, (".pbm", ".schem")).items()}
    else:
        frames = {0: screen.frame}
    os.makedirs(args.out, exist_ok=True)

    def path(name, n, ending="png"):
        return os.path.join(args.out, f"{name}_{n:02}.{ending}")

    for n, frame in frames.items():
        write_pbm(path("screen", n, "pbm"), frame, width)
        image.write_png(path("screen", n), frame, scale=4, width=width)
    if len(frames) > 1:
        image.write_gif(os.path.join(args.out, "screen.gif"), list(frames.values()), delay=args.delay, width=width)

    failed = 0
    if args.golden:
        folder = args.golden if os.path.isdir(args.golden) else os.path.join(ROOT, "golden", args.golden)
        if not os.path.isdir(folder):
            raise RenderError(f"no golden frames at {folder}")
        golden = numbered(folder, (".pbm",))
        for n, frame in frames.items():
            problem = compare(frame, load_frame(golden[n], width, height), width) if n in golden else "there is no such golden frame"
            failed += problem is not None
            print(f"frame {n}: {problem or 'matches'}")
        print(f"{len(frames) - failed} of {len(frames)} frames match {folder}")

    if renderer:
        first = next(iter(frames))
        corners = [p for row in (screen.cells[0], screen.cells[-1]) for p in (row[0], row[-1])]
        room = max(width, height)  # around the wall that the iso view shows
        low = [min(p[i] for p in corners) - room for i in range(3)]
        high = [max(p[i] for p in corners) + room for i in range(3)]
        everything = [0, 0, 0], [n - 1 for n in machine.size]
        iso = View(machine, screen, low, high, args.turn, args.pitch)
        views = [("iso", iso)]
        if len(machine.where) > 1.5 * iso.total:
            views.append(("machine", View(machine, screen, *everything, args.turn, args.pitch)))
        for name, view in views:
            scale = f", one block standing for {view.step} x {view.step} x {view.step}" if view.step > 1 else ""
            print(f"{name}: {view.total:,} blocks, {len(view.blocks):,} of them within view of the camera{scale}")

        def draw(job):
            name, n = job
            if name == "front":
                renderer.render(front_scene(renderer, screen, frames[n]), path(name, n), 0, 0, 1080, 1080)
                return
            view = dict(views)[name]
            out = path(name, n) if name == "iso" else os.path.join(args.out, "machine.png")
            renderer.render(view.scene(renderer, screen.lit(frames[n])), out, view.yaw, view.pitch, 1280, 1080)

        jobs = [("front", n) for n in frames] + [("iso", n) for n in frames] + [(v[0], first) for v in views[1:]]
        with ThreadPoolExecutor(2) as pool:  # each may take a gigabyte
            list(pool.map(draw, jobs))
        if renderer.unknown:
            print(f"not drawn, because the renderer does not know them: {', '.join(sorted(renderer.unknown))}")
        ffmpeg = shutil.which("ffmpeg")
        if len(frames) > 1 and not ffmpeg:
            print("ffmpeg is not installed, so there are no GIFs of the 3D views")
        elif len(frames) > 1:
            for name in ("front", "iso"):
                gif(ffmpeg, [path(name, n) for n in frames], os.path.join(args.out, f"{name}.gif"), args.delay)
    print(f"pictures are in {args.out}")
    return 1 if failed else 0


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("schem", help="the machine, a Sponge schematic")
    ap.add_argument("-o", "--out", required=True, help="folder for the pictures")
    ap.add_argument("--frames", help="folder of captured frames, .pbm or .schem")
    ap.add_argument("--golden", help="compare with this ROM's golden frames, or with a folder of .pbm files")
    ap.add_argument("--size", default="128x128", help="of the screen in pixels (default: 128x128)")
    ap.add_argument("--turn", type=float, default=35, help="angle of the iso view from the front (default: 35)")
    ap.add_argument("--pitch", type=float, default=30, help="angle of the iso view from the horizon (default: 30)")
    ap.add_argument("--delay", type=int, default=14, help="of the GIFs, in 1/100 s per frame (default: 14)")
    ap.add_argument("--pack", default=os.environ.get("NUCLEATION_PACK"), help="resource pack (default: $NUCLEATION_PACK)")
    ap.add_argument("--nucleation", help="the nucleation program")
    ap.add_argument("--no-3d", action="store_true", help="only read, compare and save the pixels")
    args = ap.parse_args()
    if not re.fullmatch(r"\d+x\d+", args.size):
        ap.error("--size has to look like 128x128")
    try:
        sys.exit(run(args))
    except (RenderError, OSError, subprocess.CalledProcessError) as e:
        sys.exit(f"error: {e}")


if __name__ == "__main__":
    main()
