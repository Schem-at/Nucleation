"""A floating-point z-buffer rendering of the teapot, to judge the program's hidden-line removal.

It shares the mesh samples with tools/gen_teapot.py, but none of the fixed-point
tables, face classification or painting order.
"""

import math
import os
import sys

sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "tools"))

import gen_teapot as g  # noqa: E402

FAR = -1e9
MARGIN = 0.05  # depth differences below this, in Newell units, are not judged
REACH = 1.25  # rounding a vertex and a line may move a pixel this far
AROUND = [(i, j) for i in (-1, 0, 1) for j in (-1, 0, 1)]


class Reference:
    """What must and what may be lit when the teapot is turned by `theta` radians."""

    def __init__(self, theta, scale=g.SCALE, center_y=g.CENTER_Y):
        self.scale, self.center_y = scale, center_y
        self.cos, self.sin = math.cos(theta), math.sin(theta)
        self.depth = [[FAR] * 130 for _ in range(130)]  # room around the last pixel
        drawn, optional = [], []
        for sections, _, spacing in g.meshes().values():
            rings = [[self.project(p) for p in (*ring, ring[0])] for ring in sections]
            for ring in rings:
                drawn += zip(ring, ring[1:])
            for i, (a, b) in enumerate(zip(rings, rings[1:])):
                for j in range(len(a) - 1):
                    self.triangle(a[j], a[j + 1], b[j])
                    self.triangle(b[j], b[j + 1], a[j + 1])
                    # Lengthwise edges in between are drawn only on the outline.
                    if spacing[i]:
                        (optional if j % spacing[i] else drawn).append((a[j], b[j]))
        self.required, self.allowed = [], set()
        for edges, must in ((drawn, True), (optional, False)):
            for a, b in edges:
                steps = 2 * math.ceil(math.dist(a[:2], b[:2])) + 1
                for k in range(steps + 1):
                    self.sample([p + (q - p) * k / steps for p, q in zip(a, b)], must)

    def project(self, p):
        """Screen x, screen y, and depth toward the viewer."""
        x, y, h = p
        dx, dz = x * self.cos - y * self.sin, x * self.sin + y * self.cos
        return (
            g.CENTER_X + self.scale * dx,
            self.center_y + self.scale * (dz * g.SIN_TILT - h * g.COS_TILT),
            dz * g.COS_TILT + h * g.SIN_TILT,
        )

    def triangle(self, a, b, c):
        area = (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0])
        if abs(area) < 1e-9:
            return
        for y in range(math.ceil(min(a[1], b[1], c[1])), math.floor(max(a[1], b[1], c[1])) + 1):
            row = self.depth[y]
            for x in range(math.ceil(min(a[0], b[0], c[0])), math.floor(max(a[0], b[0], c[0])) + 1):
                v = ((x - a[0]) * (c[1] - a[1]) - (y - a[1]) * (c[0] - a[0])) / area
                w = ((b[0] - a[0]) * (y - a[1]) - (b[1] - a[1]) * (x - a[0])) / area
                if v >= 0 and w >= 0 and v + w <= 1:
                    row[x] = max(row[x], a[2] + v * (b[2] - a[2]) + w * (c[2] - a[2]))

    def sample(self, p, must):
        x, y = round(p[0]), round(p[1])
        near = [(x + i, y + j) for i, j in AROUND]
        depths = [self.depth[v][u] for u, v in near]
        if p[2] > min(depths) - MARGIN:
            self.allowed.update(q for q in near if math.dist(q, p[:2]) <= REACH)
            if must and p[2] > max(depths) - MARGIN:
                self.required.append(near)

    def judge(self, frame):
        """(lit pixels where nothing visible is, clearly visible edge points left dark)"""
        lit = {(x, y) for y in range(128) for x in range(128) if frame[y] >> x & 1}
        return sorted(lit - self.allowed), [near[4] for near in self.required if lit.isdisjoint(near)]
