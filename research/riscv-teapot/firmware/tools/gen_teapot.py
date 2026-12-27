#!/usr/bin/env python3
"""Generate programs/teapot_data.inc from Martin Newell's teapot control points.

The body and lid are surfaces of revolution, so one ring per profile sample is
enough. The spout and handle are bicubic patches sampled as tubes and trimmed
where they meet the body. Every point is stored in cylindrical form
(radius, angle, height), so a turn about the vertical axis is an angle addition.

    python3 tools/gen_teapot.py            # rewrite the file
    python3 tools/gen_teapot.py --check    # fail if it is out of date
"""

import argparse
import math
import os
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
OUT = os.path.join(HERE, "..", "programs", "teapot_data.inc")

SCALE = 17.5  # pixels per Newell unit
CENTER_X, CENTER_Y = 64, 86  # screen position of the axis at height 0
SIN_TILT = 1 / 4  # the program shifts right by 2
COS_TILT = math.sqrt(1 - SIN_TILT**2)
TURN = 256
BODY_SIDES = 16

# Newell's profile curves as (radius, height) control points, top to bottom.
KNOB = [(0, 3.15), (0.8, 3.15), (0, 2.85), (0.2, 2.7)]
LID = [(0.2, 2.7), (0.4, 2.55), (1.3, 2.55), (1.3, 2.4)]
RIM = [(1.4, 2.4), (1.3375, 2.53125), (1.4375, 2.53125), (1.5, 2.4)]
UPPER = [(1.5, 2.4), (1.75, 1.875), (2, 1.35), (2, 0.9)]
LOWER = [(2, 0.9), (2, 0.45), (1.5, 0.225), (1.5, 0.15)]
PROFILE = [KNOB, LID, RIM, UPPER, LOWER]
# (curve, parameter) of each ring that is drawn.
RINGS = [(0, 0), (0, 0.3), (0, 1), (1, 0.55), (2, 0.5), (3, 0.36), (3, 0.72), (4, 0.15), (4, 0.6), (4, 1)]

# Half patches as rows of (x, y, height); the other half mirrors y.
SPOUT = [
    [[(1.7, 0, 1.425), (1.7, -0.66, 1.425), (1.7, -0.66, 0.6), (1.7, 0, 0.6)],
     [(2.6, 0, 1.425), (2.6, -0.66, 1.425), (3.1, -0.66, 0.825), (3.1, 0, 0.825)],
     [(2.3, 0, 2.1), (2.3, -0.25, 2.1), (2.4, -0.25, 2.025), (2.4, 0, 2.025)],
     [(2.7, 0, 2.4), (2.7, -0.25, 2.4), (3.3, -0.25, 2.4), (3.3, 0, 2.4)]],
]  # fmt: skip
HANDLE = [
    [[(-1.6, 0, 2.025), (-1.6, -0.3, 2.025), (-1.5, -0.3, 2.25), (-1.5, 0, 2.25)],
     [(-2.3, 0, 2.025), (-2.3, -0.3, 2.025), (-2.5, -0.3, 2.25), (-2.5, 0, 2.25)],
     [(-2.7, 0, 2.025), (-2.7, -0.3, 2.025), (-3, -0.3, 2.25), (-3, 0, 2.25)],
     [(-2.7, 0, 1.8), (-2.7, -0.3, 1.8), (-3, -0.3, 1.8), (-3, 0, 1.8)]],
    [[(-2.7, 0, 1.8), (-2.7, -0.3, 1.8), (-3, -0.3, 1.8), (-3, 0, 1.8)],
     [(-2.7, 0, 1.575), (-2.7, -0.3, 1.575), (-3, -0.3, 1.35), (-3, 0, 1.35)],
     [(-2.5, 0, 1.125), (-2.5, -0.3, 1.125), (-2.65, -0.3, 0.9375), (-2.65, 0, 0.9375)],
     [(-2, 0, 0.9), (-2, -0.3, 0.9), (-1.9, -0.3, 0.6), (-1.9, 0, 0.6)]],
]  # fmt: skip
# (patches, half cross-section parameters, sections along the tube)
TUBES = {
    "spout": (SPOUT, [0, 0.33, 0.67, 1], 6),
    "handle": (HANDLE, [0.2, 0.8], 9),
}


def bezier(points, t):
    s = 1 - t
    weights = (s**3, 3 * s * s * t, 3 * s * t * t, t**3)
    return tuple(sum(w * p[k] for w, p in zip(weights, points)) for k in range(len(points[0])))


def body_radius(height):
    """Outer radius of the pot body at a height; the body narrows monotonically above 0.9."""
    curve = UPPER if height >= 0.9 else LOWER
    lo, hi = 0.0, 1.0
    for _ in range(40):
        mid = (lo + hi) / 2
        lo, hi = (mid, hi) if bezier(curve, mid)[1] > height else (lo, mid)
    return bezier(curve, lo)[0]


def tube_point(patches, u, v):
    """`v` runs along the whole tube in 0..len(patches)."""
    k = min(int(v), len(patches) - 1)
    return bezier([bezier(row, u) for row in patches[k]], v - k)


def tube_sections(name):
    """Sections of the tube, each a closed ring of (x, y, height), trimmed at the body."""
    patches, half, count = TUBES[name]
    length = len(patches)
    inner = [u for u in half if 0 < u < 1]
    around = [(u, 1) for u in half] + [(u, -1) for u in reversed(inner)]

    def inside(u, v):
        x, y, h = tube_point(patches, u, v)
        return math.hypot(x, y) < body_radius(h)

    def crossing(u, a, b):
        for _ in range(40):
            mid = (a + b) / 2
            a, b = (mid, b) if inside(u, mid) else (a, mid)
        return b

    sections = []
    for i in range(count):
        ring = []
        for u, side in around:
            start = crossing(u, 0, length / 2)
            end = crossing(u, length, length / 2) if inside(u, length) else length
            x, y, h = tube_point(patches, u, start + (end - start) * i / (count - 1))
            ring.append((x, side * y, h))
        sections.append(ring)
    return sections


def threshold(normal_r, normal_h):
    """A face is visible when sin(angle) * 256 exceeds this value."""
    if normal_r < 1e-9:
        return -300 if normal_h > 0 else 300
    return max(-300, min(300, round(-256 * SIN_TILT / COS_TILT * normal_h / normal_r)))


def screen_height(h):
    return round(CENTER_Y - h * COS_TILT * SCALE)


def rings():
    pts = [bezier(PROFILE[c], t) for c, t in RINGS]
    out = []
    for i, (r, h) in enumerate(pts):
        limit = 300
        if i:
            r0, h0 = pts[i - 1]
            limit = threshold(h0 - h, r - r0)
        out.append((round(r * SCALE), screen_height(h), limit))
    return out


def cross(a, b):
    return (a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0])


def tube_tables(name):
    """Per section: vertex tuples (r, angle, y) and face tuples (angle, threshold)."""
    sections = tube_sections(name)
    out = []
    for i, ring in enumerate(sections):
        n = len(ring)
        verts = [
            (round(math.hypot(x, y) * SCALE), round(math.atan2(y, x) * TURN / math.tau) % TURN, screen_height(h))
            for x, y, h in ring
        ]
        faces = [(0, 300)] * n
        if i:
            prev = sections[i - 1]
            middle = [sum(p[k] for p in prev + ring) / (2 * n) for k in range(3)]
            faces = []
            for j in range(n):
                a, b, c, d = prev[j], prev[(j + 1) % n], ring[(j + 1) % n], ring[j]
                normal = cross([c[k] - a[k] for k in range(3)], [d[k] - b[k] for k in range(3)])
                out_dir = [(a[k] + b[k] + c[k] + d[k]) / 4 - middle[k] for k in range(3)]
                if sum(p * q for p, q in zip(normal, out_dir)) < 0:
                    normal = [-v for v in normal]
                angle = round(math.atan2(normal[1], normal[0]) * TURN / math.tau) % TURN
                faces.append((angle, threshold(math.hypot(normal[0], normal[1]), normal[2])))
        out.append((verts, faces))
    return out


def silhouette():
    """Half-width of the body outline for each band of 4 screen rows."""
    widths = [0.0] * 128
    for curve in PROFILE:
        for i in range(101):
            r, h = bezier(curve, i / 100)
            for k in range(721):
                a = math.tau * k / 720
                y = CENTER_Y + SCALE * (r * math.sin(a) * SIN_TILT - h * COS_TILT)
                widths[round(y)] = max(widths[round(y)], abs(r * math.cos(a)) * SCALE)
    return [round(sum(widths[y : y + 4]) / 4) for y in range(0, 128, 4)]


def word(*fields):
    """Pack (value, shift, width) fields; negative values are two's complement."""
    w = 0
    for value, shift, width in fields:
        assert -(1 << width - 1) <= value < 1 << width, (value, width)
        w |= (value & (1 << width) - 1) << shift
    return w


def emit(values):
    rows = [values[i : i + 6] for i in range(0, len(values), 6)]
    return ["        .word   " + ", ".join(f"0x{v:08x}" for v in row) for row in rows]


def generate():
    ring_table = rings()
    lines = [
        "# Generated by tools/gen_teapot.py from Newell's control points. Do not edit.",
        f"        .equ    RING_COUNT, {len(ring_table)}",
        "",
        "# radius[7:0] | screen y[15:8] | visibility threshold of the band above[31:20]",
        "rings:",
        *emit([word((r, 0, 8), (y, 8, 8), (t, 20, 12)) for r, y, t in ring_table]),
        "",
        "# Half-width of the body outline, one word per 4 screen rows.",
        "outline:",
        *emit(silhouette()),
        "",
        "# Tubes: sides, section count, then per section its vertices and its faces.",
        "#   vertex: radius[7:0] | angle[15:8] | screen y[23:16]",
        "#   face:   angle[7:0] | visibility threshold[31:20]",
        "tubes:",
    ]
    for name in TUBES:
        sections = tube_tables(name)
        lines += [f"# {name}", f"        .word   {len(sections[0][0])}, {len(sections)}"]
        for verts, faces in sections:
            lines += emit([word((r, 0, 8), (a, 8, 8), (y, 16, 8)) for r, a, y in verts])
            lines += emit([word((a, 0, 8), (t, 20, 12)) for a, t in faces])
    lines += ["        .word   0                       # end of tubes", ""]
    return "\n".join(lines)


def main():
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("--check", action="store_true", help="fail if the committed file is out of date")
    args = ap.parse_args()
    text = generate()
    if args.check:
        with open(OUT, encoding="utf-8") as f:
            if f.read() != text:
                sys.exit("programs/teapot_data.inc is out of date; run tools/gen_teapot.py")
        return
    with open(OUT, "w", encoding="utf-8") as f:
        f.write(text)


if __name__ == "__main__":
    main()
