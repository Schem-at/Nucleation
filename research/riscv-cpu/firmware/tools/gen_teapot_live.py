#!/usr/bin/env python3
"""Generate programs/teapot_live_data.inc: the teapot of gen_teapot.py for teapot_live.S.

teapot_live.S is made for hardware simulated block by block, where a multiplication
takes the graphics unit as long as 25 line pixels. So it draws few lines, erases
none, and never multiplies: the ribs, the spout and the handle are chains of points
in which each is the one before plus a small multiple of a direction. This script
rounds the shape to such chains and writes the additions for them.

It also finds out what is visible, with the z-buffer of gen_teapot_fast.py. In each
of the 16 frames a line is drawn whole, or not at all, or, if something covers a part
of it, what is left of it comes from the frame's list of finished lines.

    python3 tools/gen_teapot_live.py            # rewrite the file
    python3 tools/gen_teapot_live.py --check    # fail if it is out of date
"""

import argparse
import math
import os
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path[:0] = [HERE, os.path.join(HERE, "..")]

import gen_teapot as g  # noqa: E402
import gen_teapot_fast as fast  # noqa: E402
from rvkit import platform as hw  # noqa: E402

OUT = os.path.join(HERE, "..", "programs", "teapot_live_data.inc")

STEPS = 16  # frames per turn
RUNGS = {("spout", 0), ("spout", 3)}  # sections with lines around them
RIBS, RIB_STEP = 6, 43  # and the angle between them, of 256
RINGS = [(1, 0.55), (2, 0.5), (3, 1), (4, 1)]  # lid, rim, belly, foot
RIB = [(0, 0.9), (2, 0.5), (3, 0.45), (3, 1), (4, 1)]
# name: (patches, half cross-section, sections). Three corners: left, the ridge outside, right.
TUBES = {"spout": (g.SPOUT, [0.25, 1], 4), "handle": (g.HANDLE, [0.25, 1], 6)}
SUNK = 0.35  # depth in Newell units by which a line may lie inside the body and still show
POWERS = ["s4", "s5", "s7", "s8", "s9"]  # registers with 1, 2, 4, 8, 16 times the direction
MASK = 0xFFFFFFFF


# --- The arithmetic of teapot_live.S --------------------------------------------------------


def factors(angle):
    """(U, V): what half a pixel along and across the direction `angle` adds to a position."""
    s, c = hw.sine(angle), hw.sine(angle + 64)
    return (c << 16) + (s + 4 >> 3) & MASK, (-s << 16) + (c + 4 >> 3) & MASK


def half_pixels(v):
    return round(v * g.SCALE * 2)


def center(h):
    """Position of a point on the axis: x with 9 fraction bits above y with 8, and rounding."""
    return (g.CENTER_X << 9) + 256 << 16 | round((g.CENTER_Y - h * g.COS_TILT * g.SCALE) * 256) + 128


def pixel(w):
    w &= MASK
    return w >> 25, w >> 8 & 127


def digits(n):
    """n as the fewest signed powers of two: [(sign, exponent)], the largest first."""
    out, k = [], 0
    while n:
        if n & 1:
            d = 2 - (n & 3)
            out.append((d, k))
            n -= d
        n >>= 1
        k += 1
    return out[::-1]


def multiple(reg, n):
    """Instructions that add n times U to a register."""
    out = []
    for sign, k in digits(n):
        op = "add" if sign > 0 else "sub"
        if k < len(POWERS):
            out.append(f"{op} {reg}, {reg}, {POWERS[k]}")
        else:
            out += [f"slli t0, {POWERS[-1]}, {k - len(POWERS) + 1}", f"{op} {reg}, {reg}, t0"]
    return out


def move(reg, old, new):
    """Instructions that take a register from one point (radius, position of the axis) to another."""
    if old is None:
        return [f"li {reg}, {new[1]:#x}", *multiple(reg, new[0])]
    down, out = new[1] - old[1], multiple(reg, new[0] - old[0])
    while down:
        step = max(-2048, min(2047, down))
        out.append(f"addi {reg}, {reg}, {step}")
        down -= step
    return out


# --- Shapes ------------------------------------------------------------------------------------


def curve(at):
    c, t = at
    return g.bezier(g.PROFILE[c], t)


def tubes():
    """{name: sections of corners (x, y, height): left, ridge, right}"""
    saved, g.TUBES = g.TUBES, TUBES
    try:
        return {name: g.tube_sections(name) for name in TUBES}
    finally:
        g.TUBES = saved


class Line:
    """A line of one frame: its bit in a mask, its pixels, and which of them show."""

    def __init__(self, a, b, visible):
        self.a, self.b = a, b
        points = hw.line_points(*a, *b)
        n = max(1, len(points) - 1)
        shown = [visible(p, i / n) for i, p in enumerate(points)]
        runs, run = [], []
        for i in range(len(points)):
            # A single hidden pixel does not interrupt a line.
            if shown[i] or (0 < i < n and shown[i - 1] and shown[i + 1]):
                run.append(points[i])
            elif run:
                runs.append(run)
                run = []
        runs += [run] if run else []
        self.whole = a != b and sum(map(len, runs)) >= len(points) - 1
        # What is left if it is not whole. Scraps are not worth a line.
        self.rest = [] if self.whole else [(r[0], r[-1]) for r in runs if len(r) > 3]


class Scene:
    def __init__(self):
        self.body = fast.body_depth()
        self.static = fast.outline(self.body, RINGS, 0.8, 0.9)
        self.rib = [(half_pixels(r), center(h)) for r, h in map(curve, RIB)]
        self.tubes = tubes()
        self.frames = [self.step(k) for k in range(STEPS)]
        # Lines that show whole in every frame go first and need no mask.
        fixed = [i for i in range(len(self.static)) if all(f["static"][i].whole for f in self.frames)]
        self.order = fixed + [i for i in range(len(self.static)) if i not in fixed]
        self.fixed = len(fixed)
        assert len(self.static) - self.fixed <= 32

    def step(self, k):
        theta, angle = k * 256 // STEPS, math.tau * k / STEPS
        cover, solid = fast.Depth(), {}
        for name, sections in self.tubes.items():
            rings = [[fast.project(p, angle) for p in ring] for ring in sections]
            solid[name] = fast.Depth()
            for d in (cover, solid[name]):
                d.quads(rings)
                d.triangle(*rings[-1])

        def depth(d, x, y, reach):
            return max(d.rows[y * d.FINE + j][x * d.FINE + i] for i in reach for j in reach)

        def on_body(p, _):
            return depth(cover, *p, (0,)) <= depth(self.body, *p, (-4, 0, 4)) + fast.MARGIN

        out = {"static": [Line(a, b, on_body) for a, b in self.static], "ribs": [], "clips": []}
        for j in range(RIBS):
            a = theta + j * RIB_STEP & 255
            u, _ = factors(a)
            turn = a * math.tau / 256
            solid_points = [fast.project((r * math.cos(turn), r * math.sin(turn), h)) for r, h in map(curve, RIB)]
            points = [pixel(r * u + c) for r, c in self.rib]
            for i in range(len(RIB) - 1):

                def rib_shows(p, t, ends=solid_points[i + 1 : (i or None) and i - 1 : -1]):
                    x, y, z = (m + t * (n - m) for m, n in zip(*ends))
                    return self.body.shows((x, y, z + SUNK / 2)) and on_body(p, t)

                out["ribs"].append(Line(points[i + 1], points[i], rib_shows))
            if math.sin(turn) < 0.25:
                # Behind the outline, or so close to it that both would look like one thick line.
                out["ribs"][1 - len(RIB) :] = [Line(points[0], points[0], on_body)] * (len(RIB) - 1)
        for name, sections in self.tubes.items():
            points, solid_points = self.tube_points(name, theta), [[fast.project(p, angle) for p in s] for s in sections]
            other = solid["handle" if name == "spout" else "spout"]

            def edge(p, q, a, b):
                """The line from p to q, which are corners a and b in space."""

                def outside(at, t):
                    x, y, z = (m + t * (n - m) for m, n in zip(a, b))
                    return self.body.shows((x, y, z + SUNK)) and depth(other, *at, (0,)) <= z + fast.MARGIN

                samples = fast.along(a, b)
                if sum(map(solid[name].shows, samples)) <= len(samples) / 2:  # on the far side of the tube
                    return Line(p, q, lambda at, t: False)
                return Line(p, q, outside)

            out[name] = []
            for i in range(len(sections)):
                for j in range(3 if i else 0):
                    out[name].append(edge(points[i][j], points[i - 1][j], solid_points[i][j], solid_points[i - 1][j]))
                if (name, i) in RUNGS:
                    for j in range(3):
                        n = (j + 1) % 3
                        out[name].append(edge(points[i][j], points[i][n], solid_points[i][j], solid_points[i][n]))
        for part in ("static", "ribs", "spout", "handle"):
            out["clips"] += [r for line in out[part] for r in line.rest]
        return out

    def path(self, name):
        """For each section (radius, position of the axis) of the pair and of the ridge, and half the width."""
        for left, ridge, _ in self.tubes[name]:
            yield (
                (half_pixels(left[0]), center(left[2])),
                (half_pixels(ridge[0]), center(ridge[2])),
                half_pixels(abs(left[1])),
            )

    def tube_points(self, name, theta):
        u, v = factors(theta)
        out = []
        for (r, c), (r1, c1), w in self.path(name):
            out.append([pixel(r * u + c - w * v), pixel(r1 * u + c1), pixel(r * u + c + w * v)])
        return out

    def lines(self, k):
        """Everything drawn in a frame."""
        f = self.frames[k]
        whole = [(x.a, x.b) for part in ("static", "ribs", "spout", "handle") for x in f[part] if x.whole]
        return whole + f["clips"]

    def frame(self, k):
        rows = [0] * 128
        for x, y in fast.line_pixels(self.lines(k)):
            rows[y] |= 1 << x
        return rows


def tube_code(scene, name):
    pair = ridge = None
    width, out = 0, []
    for i, (p, r, w) in enumerate(scene.path(name)):
        out += move("a0", pair, p)
        # The ridge follows from the last ridge or from the pair beside it.
        out += min((move("a1", ridge, r), ["mv a1, a0", *move("a1", p, r)]), key=len) if ridge else move("a1", None, r)
        if not width:
            out.append("li a6, 0")
        for sign, k in digits(w - width):
            out += [f"slli t0, s10, {k}"] if k else []
            out.append(f"{'add' if sign > 0 else 'sub'} a6, a6, {'t0' if k else 's10'}")
        out.append("jal ra, section" if pair else "jal ra, first_section")
        if (name, i) in RUNGS:
            out += ["RUNG a3, a4", "RUNG a4, a5", "RUNG a5, a3"]
        pair, ridge, width = p, r, w
    return out


def rib_code(scene):
    out = [*move("a0", None, scene.rib[0]), "CORNER a3, a0"]
    for old, new in zip(scene.rib, scene.rib[1:]):
        out += [*move("a0", old, new), "NEXT a3, a0"]
    return out


def generate():
    scene = Scene()

    def words(values):
        return g.emit([v & MASK for v in values])

    def line(a, b):
        return a[0] | a[1] << 8 | b[0] << 16 | b[1] << 24

    def mask(lines):
        assert len(lines) <= 32
        return sum(1 << 31 - i for i, x in enumerate(lines) if x.whole)

    def macro(name, code):
        return [f"        .macro  {name}", *(f"        {c.replace(' ', ' ' * max(1, 8 - c.index(' ')), 1)}" for c in code), "        .endm"]

    static = [scene.static[i] for i in scene.order]
    lines = [
        "# Generated by tools/gen_teapot_live.py from Newell's control points. Do not edit.",
        "",
        "# Outline and rings of the body, for FB_LINE_PACKED. The first ones show in every frame.",
        "body:",
        *words(line(a, b) for a, b in static[: scene.fixed]),
        "covered:",
        *words(line(a, b) for a, b in static[scene.fixed :]),
        "",
        "# For each frame, which lines show, from bit 31:",
        "#   the lines at `covered`; the ribs, from the top of each; the spout; the handle,",
        "#   with the number of finished lines in its low byte; then these lines.",
        "frames:",
    ]
    for f in scene.frames:
        assert len(f["handle"]) <= 24
        masks = [mask([f["static"][i] for i in scene.order[scene.fixed :]]), *(mask(f[p]) for p in ("ribs", "spout"))]
        lines += words([*masks, mask(f["handle"]) | len(f["clips"]), *(line(*c) for c in f["clips"])])
    lines += [
        "frames_end:",
        "",
        f"        .equ    RIBS, {RIBS}",
        f"        .equ    RIB_STEP, {RIB_STEP}",
        f"        .equ    RIB_LINES, {len(RIB) - 1}",
        f"        .equ    STEP, {256 // STEPS}",
        "",
        "# The lines at `covered`.",
        *macro("COVERED_LINES", [f"COVERED {4 * i}" for i in range(len(static) - scene.fixed)]),
        "",
        "# The points of a rib from top to bottom, along s4 = U.",
        *macro("RIB_PATH", rib_code(scene)),
    ]
    for name in TUBES:
        lines += ["", f"# The sections of the {name}, along s4 = U and across s10 = V.", *macro(f"{name.upper()}_PATH", tube_code(scene, name))]
    return "\n".join([*lines, ""])


def main():
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("--check", action="store_true", help="fail if the committed file is out of date")
    args = ap.parse_args()
    text = generate()
    if args.check:
        with open(OUT, encoding="utf-8") as f:
            if f.read() != text:
                sys.exit("programs/teapot_live_data.inc is out of date; run tools/gen_teapot_live.py")
        return
    with open(OUT, "w", encoding="utf-8") as f:
        f.write(text)


if __name__ == "__main__":
    main()
