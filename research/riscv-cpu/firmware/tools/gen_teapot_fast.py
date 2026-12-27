#!/usr/bin/env python3
"""Generate programs/teapot_fast_data.inc: the teapot of gen_teapot.py for teapot_fast.S.

teapot_fast.S turns and projects its vertices itself, but looks up what is
visible, because that is the expensive part of teapot.S. This is possible since
the pot turns in 32 fixed steps. Visibility is found here with a z-buffer:

  outline   The body is a surface of revolution. Its rings and its outline look
            the same at every angle, so they are finished lines, already without
            their hidden parts.
  ribs      Which part of a rib shows depends only on the rib's own angle.
  frames    For each step, which edges of spout and handle show, and which spans
            of the screen the nearer one covers.

    python3 tools/gen_teapot_fast.py            # rewrite the file
    python3 tools/gen_teapot_fast.py --check    # fail if it is out of date
"""

import argparse
import math
import os
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path[:0] = [HERE, os.path.join(HERE, "..")]

import gen_teapot as g  # noqa: E402
from rvkit import platform as hw  # noqa: E402

OUT = os.path.join(HERE, "..", "programs", "teapot_fast_data.inc")

SECTION = 20  # bytes per tube section in the data
STEPS = 32
RIBS = 8
# (curve, parameter) of the rings on the body, top to bottom.
RINGS = [(0, 0.3), (0, 0.9), (1, 0.55), (2, 0.5), (3, 0.36), (3, 0.72), (4, 0.15), (4, 0.6), (4, 1)]
# Corners of a rib. Those on a ring share its sample.
RIB = [(0, 0.9), (1, 0.55), (2, 0.05), (2, 0.5), (3, 0.36), (3, 0.72), (4, 0.15), (4, 0.6), (4, 1)]
# name: (patches, half cross-section, sections)
TUBES = {"spout": (g.SPOUT, [0.2, 0.8], 6), "handle": (g.HANDLE, [0.2, 0.8], 8)}
MARGIN = 0.07  # depth in Newell units below which two surfaces count as the same
FAR = -1e9
MASK = 0xFFFFFFFF


# --- The arithmetic of teapot_fast.S --------------------------------------------------------


def times(length, direction):
    """What the multiplier makes of a length and a direction: its screen x and y, all with 8 fraction bits."""
    return tuple(length * d >> 8 for d in direction)


def directions(angle):
    """Screen x and y of a unit along and across the direction `angle`."""
    s, c = hw.sine(angle), hw.sine(angle + 64)
    return (c, s + 2 >> 2), (-s, c + 2 >> 2)


def subpixels(v):
    return round(v * g.SCALE * 256)


def center(h):
    """Screen row of a point on the axis with 8 fraction bits, and rounding."""
    return round((g.CENTER_Y - h * g.COS_TILT * g.SCALE) * 256) + 128


def pixel(x, y):
    return (g.CENTER_X << 8) + 128 + x >> 8, y >> 8


# --- Shapes ------------------------------------------------------------------------------------


def project(p, theta=0.0):
    """Exact screen x and y, and depth toward the viewer."""
    x, y, h = p
    dx = x * math.cos(theta) - y * math.sin(theta)
    dz = x * math.sin(theta) + y * math.cos(theta)
    return (
        g.CENTER_X + g.SCALE * dx,
        g.CENTER_Y + g.SCALE * (dz * g.SIN_TILT - h * g.COS_TILT),
        dz * g.COS_TILT + h * g.SIN_TILT,
    )


class Depth:
    """A z-buffer with four samples per pixel in each direction."""

    FINE = 4

    def __init__(self, rows=None):
        self.rows = rows or [[FAR] * (128 * self.FINE) for _ in range(128 * self.FINE)]

    def copy(self):
        return Depth([r[:] for r in self.rows])

    def triangle(self, *corners):
        (ax, ay, az), (bx, by, bz), (cx, cy, cz) = ((x * self.FINE, y * self.FINE, z) for x, y, z in corners)
        area = (bx - ax) * (cy - ay) - (by - ay) * (cx - ax)
        if abs(area) < 1e-9:
            return
        for y in range(math.ceil(min(ay, by, cy)), math.floor(max(ay, by, cy)) + 1):
            row = self.rows[y]
            for x in range(math.ceil(min(ax, bx, cx)), math.floor(max(ax, bx, cx)) + 1):
                v = ((x - ax) * (cy - ay) - (y - ay) * (cx - ax)) / area
                w = ((bx - ax) * (y - ay) - (by - ay) * (x - ax)) / area
                if v >= 0 and w >= 0 and v + w <= 1:
                    row[x] = max(row[x], az + v * (bz - az) + w * (cz - az))

    def quads(self, rings):
        for a, b in zip(rings, rings[1:]):
            for j in range(len(a)):
                k = (j + 1) % len(a)
                self.triangle(a[j], a[k], b[j])
                self.triangle(b[j], b[k], a[k])

    def shows(self, p):
        """Whether a point on a surface can be seen, forgiving at outlines."""
        x, y = round(p[0] * self.FINE), round(p[1] * self.FINE)
        return p[2] > min(self.rows[y + j][x + i] for i in (-1, 0, 1) for j in (-1, 0, 1)) - MARGIN

    def covered(self, x, y):
        return self.rows[y * self.FINE][x * self.FINE] > FAR


def along(a, b, n=24):
    return [tuple(p + (q - p) * k / n for p, q in zip(a, b)) for k in range(n + 1)]


def body_depth():
    turn = [math.tau * j / 64 for j in range(64)]
    profile = [g.bezier(curve, k / 12) for curve in g.PROFILE for k in range(13)]
    depth = Depth()
    depth.quads([[project((r * math.cos(t), r * math.sin(t), h)) for t in turn] for r, h in profile])
    return depth


def polyline(points, tolerance=0.5):
    """The fewest pixels, joined by lines, that stay within `tolerance` of a curve."""
    ends = [(round(x), round(y)) for x, y in points]

    def fits(i, j):
        (ax, ay), (bx, by) = ends[i], ends[j]
        n = math.hypot(bx - ax, by - ay)
        if n == 0:
            return all(math.dist(p, ends[i]) <= 1 for p in points[i:j])
        return all(abs((x - ax) * (by - ay) - (y - ay) * (bx - ax)) / n <= tolerance for x, y in points[i + 1 : j])

    best = [(0, 0)] + [None] * (len(points) - 1)  # (lines, previous corner)
    for j in range(1, len(points)):
        best[j] = min((best[i][0] + 1, i) for i in range(j) if i == j - 1 or fits(i, j))
    path = [len(points) - 1]
    while path[-1]:
        path.append(best[path[-1]][1])
    corners = [ends[i] for i in reversed(path)]
    return [(a, b) for a, b in zip(corners, corners[1:]) if a != b]


def outline(depth, rings=RINGS, tolerance=0.5, side=0.75):
    """Lines of the body that do not change as it turns: its rings, then its sides."""
    lines = []
    for curve, t in rings:
        r, h = g.bezier(g.PROFILE[curve], t)
        n = 128
        ring = [project((r * math.sin(math.tau * k / n), -r * math.cos(math.tau * k / n), h)) for k in range(n)]
        seen = [depth.shows(p) for p in ring]
        if all(seen):
            arcs = [[*ring, ring[0]]]
        else:  # start at the back, which is hidden
            arcs, arc = [], []
            first = seen.index(False)
            for k in range(n + 1):
                k = (first + k) % n
                if seen[k]:
                    arc.append(ring[k])
                else:
                    if len(arc) > 3:
                        arcs.append(arc)
                    arc = []
        for arc in arcs:
            lines += polyline([p[:2] for p in arc], tolerance)
    # The outline: down the left side from the top of the knob, and its mirror image.
    sides = [[x for x in range(128) if depth.covered(x, y)] for y in range(128)]
    bottom = round(project((0, 0, 0.15))[1])
    edge = [(row[0] - 0.5, y) for y, row in enumerate(sides) if row and y <= bottom]
    left = polyline([(g.CENTER_X, edge[0][1]), *edge], side)
    lines += left + [tuple((2 * g.CENTER_X - x, y) for x, y in line) for line in left]
    return lines


def spans(depth):
    """First row and, for every row of the body, its first and last column."""
    rows = [(y, [x for x in range(128) if depth.covered(x, y)]) for y in range(128)]
    rows = [(y, xs[0], xs[-1]) for y, xs in rows if xs]
    return rows[0][0], [(a, b) for _, a, b in rows]


def rib_points():
    return [(subpixels(r), center(h)) for r, h in (g.bezier(g.PROFILE[c], t) for c, t in RIB)]


def rib_ranges(depth):
    """For each of the 32 directions, the visible part of a rib as (first corner, lines)."""
    out = []
    for k in range(STEPS):
        a = math.tau * k / STEPS
        corners = [project((r * math.cos(a), r * math.sin(a), h)) for r, h in (g.bezier(g.PROFILE[c], t) for c, t in RIB)]
        seen = [sum(map(depth.shows, along(p, q))) > 12 for p, q in zip(corners, corners[1:])]
        first = seen.index(True) if True in seen else 0
        count = 0
        while first + count < len(seen) and seen[first + count]:
            count += 1
        out.append((first, count))
    return out


def tubes():
    """{name: sections of 4 corners: (x, y), (x, -y), (x', -y), (x', y)}"""
    saved, g.TUBES = g.TUBES, TUBES
    try:
        out = {}
        for name in TUBES:
            out[name] = [[ring[0], ring[3], ring[2], ring[1]] for ring in g.tube_sections(name)]
        return out
    finally:
        g.TUBES = saved


def tube_points(sections, theta):
    """The pixels of every corner, computed like teapot_fast.S does."""
    along, across = directions(theta)
    out = []
    for ring in sections:
        dx, dy = times(subpixels(abs(ring[0][1])), across)
        points = []
        for x, y, h in ring:
            px, py = times(subpixels(x), along)
            side = 1 if y > 0 else -1
            points.append(pixel(px + side * dx, center(h) + py + side * dy))
        out.append(points)
    return out


def tube_edges(sections, theta, whole, alone):
    """Per section one bit for each visible edge: 0-3 around it, 4-7 to the next section."""
    rings = [[project(p, theta) for p in ring] for ring in sections]
    out = []
    for i, ring in enumerate(rings):
        bits = 0
        for j in range(4):
            for bit, other in ((j, ring[(j + 1) % 4]), (j + 4, rings[i + 1][j] if i + 1 < len(rings) else None)):
                if other is None:
                    continue
                samples = along(ring[j], other)
                # What the body hides is erased or painted over; a tube that hides itself is not.
                if sum(map(alone.shows, samples)) > 13 and sum(map(whole.shows, samples)) > 3:
                    bits |= 1 << bit
        out.append(bits)
    return out


def line_pixels(lines):
    return {p for (a, b) in lines for p in hw.line_points(*a, *b)}


def tube_lines(points, edges):
    out = []
    for i, bits in enumerate(edges):
        for j in range(4):
            if bits >> j & 1:
                out.append((points[i][j], points[i][(j + 1) % 4]))
            if bits >> j + 4 & 1:
                out.append((points[i][j], points[i + 1][j]))
    return [(a, b) for a, b in out if a != b]


def tube_cover(points):
    """The pixels inside a tube."""
    flat = Depth()
    flat.quads([[(x, y, 1.0) for x, y in ring] for ring in points])
    return {(x, y) for y in range(128) for x in range(128) if flat.covered(x, y)}


def rib_lines(theta, corners, ranges):
    out = []
    for j in range(RIBS):
        a = theta + j * 256 // RIBS & 255
        along, _ = directions(a)
        first, count = ranges[a * STEPS // 256]
        pts = [pixel(x, c + y) for (x, y), c in ((times(r, along), c) for r, c in corners[first : first + count + 1])]
        out += zip(pts, pts[1:])
    return out


class Scene:
    """Everything teapot_fast.S needs, and `frame` to draw it the same way."""

    def __init__(self):
        depth = body_depth()
        self.outline = outline(depth)
        self.first_row, self.spans = spans(depth)
        self.ribs, self.ranges = rib_points(), rib_ranges(depth)
        self.tubes = tubes()
        self.frames = [self.step(k, depth) for k in range(STEPS)]

    def step(self, k, body):
        theta = k * 256 // STEPS
        angle = math.tau * k / STEPS
        whole, single, out = body.copy(), {}, {}
        for name, sections in self.tubes.items():
            rings = [[project(p, angle) for p in ring] for ring in sections]
            single[name] = Depth()
            for d in (whole, single[name]):
                d.quads(rings)
                if name == "spout":  # its mouth
                    d.triangle(*rings[-1][:3])
                    d.triangle(rings[-1][0], *rings[-1][2:])
        names = ["handle", "spout"] if theta < 128 else ["spout", "handle"]
        out["far"], out["near"] = names
        for name in names:
            out[name] = tube_edges(self.tubes[name], angle, whole, single[name])
        # The far tube needs the body blanked in front of it, on these rows.
        far = line_pixels(tube_lines(tube_points(self.tubes[names[0]], theta), out[names[0]]))
        rows = [y for x, y in far if 0 <= y - self.first_row < len(self.spans)
                and self.spans[y - self.first_row][0] <= x <= self.spans[y - self.first_row][1]]  # fmt: skip
        out["blank"] = (min(rows), max(rows) - min(rows) + 1) if rows else (self.first_row, 0)
        # Lines of the body under the near tube have to go.
        lit = line_pixels(self.outline + rib_lines(theta, self.ribs, self.ranges))
        under = sorted((y, x) for x, y in tube_cover(tube_points(self.tubes[names[1]], theta)))
        out["cover"] = []
        run = []
        for y, x in [*under, (999, 0)]:
            if run and (y, x - 1) != run[-1]:
                hit = [a for b, a in run if (a, b) in lit]
                if hit:
                    out["cover"].append(((hit[0], run[0][0]), (hit[-1], run[0][0])))
                run = []
            run.append((y, x))
        return out

    def frame(self, k):
        theta, f = k * 256 // STEPS, self.frames[k]
        far, near = (tube_lines(tube_points(self.tubes[n], theta), f[n]) for n in (f["far"], f["near"]))
        first, count = f["blank"]
        blank = [((a, y), (b, y)) for y, (a, b) in enumerate(self.spans, self.first_row) if first <= y < first + count]
        body = self.outline + rib_lines(theta, self.ribs, self.ranges)
        lit = line_pixels(far) - line_pixels(blank) | line_pixels(body)
        lit = lit - line_pixels(f["cover"]) | line_pixels(near)
        rows = [0] * 128
        for x, y in lit:
            rows[y] |= 1 << x
        return rows


def generate():
    scene = Scene()

    def words(values):
        return g.emit([v & MASK for v in values])

    def line(a, b):
        return a[0] | a[1] << 8 | b[0] << 16 | b[1] << 24

    def tube(name, edges):
        """Pairs of sections, from the first to the last one that a visible edge touches."""
        around = [b & 15 for b in edges]
        inward = [0] + [b >> 4 for b in edges[:-1]]
        used = [i for i, b in enumerate(edges) if b] + [i for i, b in enumerate(inward) if b]
        if not used:
            return [f"        .word   {name}, 0"]
        first, last = min(used) // 2, max(used) // 2
        mask = [int(f"{a | b << 4:08b}"[::-1], 2) for a, b in zip(inward, around)]
        return [
            f"        .word   {name} + {2 * SECTION * first}, {last + 1 - first}",
            *words(mask[2 * i] << 24 | mask[2 * i + 1] << 16 for i in range(first, last + 1)),
        ]

    lines = [
        "# Generated by tools/gen_teapot_fast.py from Newell's control points. Do not edit.",
        "",
        "# Lines that look the same at every angle, for FB_LINE_PACKED.",
        "outline:",
        *words(line(a, b) for a, b in scene.outline),
        f"        .equ    OUTLINE_LINES, {len(scene.outline)}",
        "",
        "# The inside of the body, one line per row.",
        "inside:",
        *words(line((a, y), (b, y)) for y, (a, b) in enumerate(scene.spans, scene.first_row)),
        "",
        "# Corners of a rib: radius; row of the axis at that height, and rounding. Both have",
        "# 8 fraction bits.",
        "rib:",
        *words(v for corner in scene.ribs for v in corner),
        "",
        "# The visible part of a rib in each of 32 directions, and most of them again to",
        "# save a wrap-around: first corner; last corner; where to enter the code that draws it.",
        "rib_parts:",
        *(f"        .word   rib + {8 * first}, rib + {8 * (first + count)}, rib_end - {count} * RIB_LINE, 0"
          for first, count in scene.ranges + scene.ranges[: STEPS - STEPS // RIBS]),
        "",
        "# Sections of the tubes: half the width; distance from the axis and row of the",
        "# axis, for one pair of corners and for the other.",
    ]  # fmt: skip
    for name, sections in scene.tubes.items():
        lines += [f"{name}:"]
        for (x0, y0, h0), _, (x1, _, h1), _ in sections:
            lines += words([subpixels(abs(y0)), subpixels(x0), center(h0), subpixels(x1), center(h1)])
    lines += [
        "",
        "# For each step of the turn:",
        "#   far tube: first section, pairs of sections; edges of each pair",
        "#   lines that blank it where the body is in front: address, number",
        "#   lines that blank the area of the near tube: number; the lines",
        "#   near tube, like the far one",
        "# Edges from bit 31: 4 from the section before, 4 around; the same for the second section.",
        "frames:",
    ]
    for f in scene.frames:
        row, rows = f["blank"]
        lines += tube(f["far"], f[f["far"]])
        lines += [f"        .word   inside + {4 * (row - scene.first_row)}, {rows}", f"        .word   {len(f['cover'])}"]
        lines += words(line(*c) for c in f["cover"])
        lines += tube(f["near"], f[f["near"]])
    return "\n".join([*lines, "frames_end:", ""])


def main():
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("--check", action="store_true", help="fail if the committed file is out of date")
    args = ap.parse_args()
    text = generate()
    if args.check:
        with open(OUT, encoding="utf-8") as f:
            if f.read() != text:
                sys.exit("programs/teapot_fast_data.inc is out of date; run tools/gen_teapot_fast.py")
        return
    with open(OUT, "w", encoding="utf-8") as f:
        f.write(text)


if __name__ == "__main__":
    main()
