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

SCALE = 19  # pixels per Newell unit
CENTER_X, CENTER_Y = 64, 91  # screen position of the axis at height 0
SIN_TILT = 1 / 4  # the program shifts right by 2
COS_TILT = math.sqrt(1 - SIN_TILT**2)
TURN = 256
BODY_SIDES = 16
KNOB_BANDS = 2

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


def cross(a, b):
    return (a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0])


def body_sections():
    """The body and lid as rings of (x, y, height), bottom to top."""
    turn = math.tau / BODY_SIDES
    profile = [bezier(PROFILE[c], t) for c, t in reversed(RINGS)]
    return [[(r * math.cos(j * turn), r * math.sin(j * turn), h) for j in range(BODY_SIDES)] for r, h in profile]


def meshes():
    """{name: (sections, segment order, spacing of the lengthwise edges per segment, 0 for none)}

    Segment i joins sections i and i + 1. The order is the one the program
    paints in, or its reverse for a tube pointing away from the viewer.
    """
    count = len(RINGS) - 1
    out = {"body": (body_sections(), range(count), [4 if i >= count - KNOB_BANDS else 2 for i in range(count)])}
    for name in TUBES:
        sections = tube_sections(name)
        spacing = [1] * (len(sections) - 1)
        if name == "spout":  # close its mouth, so that the whole rim shows and the inside does not
            tip = sections[-1]
            sections.append([tuple(sum(p[k] for p in tip) / len(tip) for k in range(3))] * len(tip))
            spacing.append(0)

        def distance(i):
            return sum(math.hypot(p[0], p[1]) for p in sections[i] + sections[i + 1])

        out[name] = sections, sorted(range(len(sections) - 1), key=distance), spacing
    return out


def turn_angle(x, y):
    return round(math.atan2(y, x) * TURN / math.tau) % TURN


def segment_faces(sections, i):
    """(normal angle, center angle, visibility threshold) of each face between sections i and i + 1."""
    above, below = sections[i : i + 2]
    n = len(above)
    inside = above + below
    if len(set(below)) == 1 and i:  # a flat cap has no inside, but the segment before it does
        inside = sections[i - 1]
    middle = [sum(p[k] for p in inside) / len(inside) for k in range(3)]
    out = []
    for j in range(n):
        a, b, c, d = above[j], above[(j + 1) % n], below[(j + 1) % n], below[j]
        center = [(a[k] + b[k] + c[k] + d[k]) / 4 for k in range(3)]
        normal = cross([c[k] - a[k] for k in range(3)], [d[k] - b[k] for k in range(3)])
        if sum(p * (q - m) for p, q, m in zip(normal, center, middle)) < 0:
            normal = [-v for v in normal]
        limit = threshold(math.hypot(normal[0], normal[1]), normal[2])
        out.append((turn_angle(normal[0], normal[1]), turn_angle(center[0], center[1]), limit))
    return out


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
    vertices, tables = [], []
    for name, (sections, order, spacing) in meshes().items():
        first = len(vertices) // 2
        for ring in sections:
            for x, y, h in (*ring, ring[0]):
                row = CENTER_Y - h * COS_TILT * SCALE
                vertices.append(word((turn_angle(x, y), 0, 8), (32 * round(8 * SCALE * math.hypot(x, y)), 16, 16)))
                vertices.append(32 * round(8 * row) + 128)
        n = len(sections[0])
        tables += ["", f"{name}:", f"        .word   {n}, {len(order)}"]
        for i in order:
            faces = [word((a, 0, 8), (c, 8, 8), (t, 20, 12)) for a, c, t in segment_faces(sections, i)]
            ribs = sum(1 << j for j in range(n) if spacing[i] and j % spacing[i] == 0)
            tables += emit([word((4 * (first + i * (n + 1)), 0, 16), (ribs, 16, 16)), *faces])
    lines = [
        "# Generated by tools/gen_teapot.py from Newell's control points. Do not edit.",
        "",
        "# 65536 / n, for slopes: its bits 16 to 8, then its bits 7 to 0",
        "reciprocal:",
        *emit([v for n in range(64) for v in divmod(round(65536 / n) if n else 0, 256)]),
        "",
        "# Rings of vertices, each ending with its first vertex again.",
        "#   angle[7:0] | radius[31:16] with 8 fraction bits",
        "#   screen y at the axis with 8 fraction bits, plus one half",
        "vertices:",
        *emit(vertices),
        "vertices_end:",
        "",
        "# Meshes: faces around, segments; then per segment one word and its faces.",
        "#   offset of its first ring in `points`[15:0] | which points get a lengthwise edge[31:16]",
        "#   normal angle[7:0] | center angle[15:8] | visibility threshold[31:20]",
        *tables,
        "",
    ]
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
