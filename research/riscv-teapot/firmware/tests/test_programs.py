import math
import os
import subprocess
import sys
import unittest

ROOT = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..")
sys.path.insert(0, os.path.join(ROOT, "tools"))

import gen_life_seed  # noqa: E402
import gen_teapot as g  # noqa: E402

from rvkit import platform as hw  # noqa: E402
from rvkit.asm import assemble_file  # noqa: E402
from rvkit.emu import Gpu, Machine, decode  # noqa: E402

PROGRAMS = os.path.join(ROOT, "programs")


def machine(name, **kw):
    p = assemble_file(os.path.join(PROGRAMS, f"{name}.S"))
    return Machine(p.text, p.data, **kw)


class IdealTeapot:
    """The same wireframe computed in floating point from Newell's control points.

    Shares the ring and tube samples with the generator but none of the
    fixed-point tables: rotation, visibility and the body outline are exact.
    """

    def __init__(self):
        body = [g.bezier(g.PROFILE[c], t) for c, t in g.RINGS]
        self.meshes = [([self.circle(r, h) for r, h in body], lambda j: j % 2 == 0, False)]
        for name in g.TUBES:
            self.meshes.append((g.tube_sections(name), lambda j: True, True))
        self.outline = [0.0] * 128
        for curve in g.PROFILE:
            for i in range(60):
                r, h = g.bezier(curve, i / 59)
                for k in range(240):
                    x, y, _ = self.project((r * math.cos(k * math.tau / 240), r * math.sin(k * math.tau / 240), h), 0)
                    self.outline[round(y)] = max(self.outline[round(y)], abs(x - g.CENTER_X))

    @staticmethod
    def circle(r, h):
        turn = math.tau / g.BODY_SIDES
        return [(r * math.cos(j * turn), r * math.sin(j * turn), h) for j in range(g.BODY_SIDES)]

    @staticmethod
    def project(p, theta):
        """Screen x, screen y, and distance from the axis toward the viewer."""
        x, y, h = p
        c, s = math.cos(theta), math.sin(theta)
        dx, dz = x * c - y * s, x * s + y * c
        return (
            g.CENTER_X + g.SCALE * dx,
            g.CENTER_Y + g.SCALE * (dz * g.SIN_TILT - h * g.COS_TILT),
            dz,
        )

    @staticmethod
    def normals(sections):
        """Unit normals, pointing outward, of the faces between successive sections."""
        out, total = [], 0.0
        for above, below in zip(sections, sections[1:]):
            n = len(above)
            middle = [sum(p[k] for p in above + below) / (2 * n) for k in range(3)]
            row = []
            for j in range(n):
                a, b, c, d = above[j], above[(j + 1) % n], below[(j + 1) % n], below[j]
                v = g.cross([c[k] - a[k] for k in range(3)], [d[k] - b[k] for k in range(3)])
                total += sum(v[k] * ((a[k] + b[k] + c[k] + d[k]) / 4 - middle[k]) for k in range(3))
                size = math.hypot(*v) or 1
                row.append([q / size for q in v])
            out.append(row)
        sign = 1 if total > 0 else -1  # winding is the same for the whole mesh
        return [[[sign * q for q in v] for v in row] for row in out]

    def edges(self, theta):
        """Yield (end, end, certainty); certainty > 0 visible, < 0 not, near 0 borderline."""
        for sections, has_rib, occluded in self.meshes:
            pts = [[self.project(p, theta) for p in ring] for ring in sections]
            n = len(pts[0])
            hidden = [[-1.0] * n]
            face = hidden + [
                [(x * math.sin(theta) + y * math.cos(theta)) * g.COS_TILT + h * g.SIN_TILT for x, y, h in row]
                for row in self.normals(sections)
            ] + hidden  # fmt: skip
            for i in range(len(pts)):
                for j in range(n):
                    k = (j + 1) % n
                    yield self.edge(pts[i][j], pts[i][k], max(face[i][j], face[i + 1][j]), occluded)
                    if i + 1 < len(pts) and has_rib(j):
                        side = max(face[i + 1][j], face[i + 1][j - 1])
                        yield self.edge(pts[i][j], pts[i + 1][j], side, occluded)

    def edge(self, a, b, certainty, occluded):
        if occluded:
            certainty = min(certainty, max(self.in_front(a), self.in_front(b)))
        return a, b, certainty

    def in_front(self, p):
        """Positive when a tube point is not covered by the body."""
        x, y, dz = p
        if dz > 0:
            return 1.0
        return (abs(x - g.CENTER_X) - self.outline[max(0, min(127, round(y)))]) / 10


class Teapot(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.m = machine("teapot").run(frames=33)

    def test_generated_tables_are_current(self):
        for tool in ("gen_teapot.py", "gen_life_seed.py"):
            subprocess.run([sys.executable, os.path.join(ROOT, "tools", tool), "--check"], check=True)

    def test_full_turn_is_32_distinct_frames_and_loops(self):
        frames = self.m.gpu.frames
        self.assertEqual(len({tuple(f) for f in frames[:32]}), 32)
        self.assertEqual(frames[32], frames[0])

    def test_frames_match_floating_point_projection(self):
        """Every line drawn is a real edge within 2 px, and every clearly visible edge is drawn."""
        ideal = IdealTeapot()

        def near(line, a, b, limit):
            p, q = line[:2], line[2:]
            return min(
                max(math.dist(p, a[:2]), math.dist(q, b[:2])), max(math.dist(p, b[:2]), math.dist(q, a[:2]))
            ) <= limit  # fmt: skip

        for frame in range(32):
            edges = list(ideal.edges(frame * 8 * math.tau / 256))
            lines = self.m.gpu.frame_lines[frame]
            for line in lines:
                self.assertTrue(any(near(line, a, b, 2) for a, b, _ in edges), (frame, line))
            for a, b, certainty in edges:
                if certainty > 0.3 and math.dist(a[:2], b[:2]) > 3:
                    self.assertTrue(any(near(line, a, b, 2) for line in lines), (frame, a, b, certainty))

    def test_works_with_any_graphics_speed(self):
        slow = machine("teapot", gpu=Gpu(line_cycles=9, clear_cycles=500)).run(frames=3)
        self.assertEqual(slow.gpu.frames, self.m.gpu.frames[:3])


class Life(unittest.TestCase):
    def test_matches_a_cell_by_cell_model(self):
        cells = {(x, y) for y, row in enumerate(gen_life_seed.seed()) for x in range(64) if row >> x & 1}
        m = machine("life").run(frames=31)
        for generation, frame in enumerate(m.gpu.frames):
            want = [0] * 128
            for x, y in cells:
                want[2 * y] |= 3 << 2 * x
                want[2 * y + 1] |= 3 << 2 * x
            self.assertEqual(frame, want, generation)
            around = {}
            for x, y in cells:
                for dx, dy in ((i, j) for i in (-1, 0, 1) for j in (-1, 0, 1) if i or j):
                    key = (x + dx) % 64, (y + dy) % 64
                    around[key] = around.get(key, 0) + 1
            cells = {c for c, n in around.items() if n == 3 or (n == 2 and c in cells)}

    def test_wraps_around_both_edges(self):
        # A glider placed across the corner must move by (1, 1) every 4 generations.
        glider = [(1, 0), (2, 1), (0, 2), (1, 2), (2, 2)]
        m = machine("life")
        grid = [0] * 64
        for x, y in glider:
            grid[(y + 62) % 64] |= 1 << (x + 62) % 64
        m.dmem[:512] = b"".join(r.to_bytes(8, "little") for r in grid)
        m.run(frames=1 + 4 * 8)
        want = {((x + 62 + 8) % 64, (y + 62 + 8) % 64) for x, y in glider}
        self.assertEqual({(x, y) for y in range(64) for x in range(64) if m.gpu.frames[-1][2 * y] >> 2 * x & 1}, want)

    def test_gun_runs_forever(self):
        # Reach the steady state with a quick model, then the ROM must repeat every 30 generations.
        rows, full = gen_life_seed.seed(), 2**64 - 1
        for _ in range(240):
            new = []
            for y in range(64):
                a, b, c = rows[y - 1], rows[y], rows[(y + 1) % 64]
                ones = twos = fours = 0
                sides = [w for r in (a, b, c) for w in ((r << 1 | r >> 63) & full, (r >> 1 | r << 63) & full)]
                for w in (a, c, *sides):
                    carry, ones = ones & w, ones ^ w
                    fours, twos = fours | twos & carry, twos ^ carry
                new.append(twos & ~fours & (ones | b))
            rows = new
        m = machine("life")
        m.dmem[:512] = b"".join(r.to_bytes(8, "little") for r in rows)
        m.run(frames=31)
        self.assertEqual(m.gpu.frames[0], m.gpu.frames[30])
        self.assertEqual(len({tuple(f) for f in m.gpu.frames[:30]}), 30)


class Hardware(unittest.TestCase):
    def test_demos_need_only_word_memory_access_and_fit(self):
        for name in ("teapot", "life"):
            m = machine(name)
            used = {decode(int.from_bytes(m.imem[i : i + 4], "little"))[0] for i in range(0, len(m.imem), 4)}
            self.assertFalse(used & {"lb", "lbu", "lh", "lhu", "sb", "sh", "fence", "ecall", "ebreak"}, name)
            self.assertLessEqual(len(m.imem), 1024, name)
            m.run(frames=2)
            program = assemble_file(os.path.join(PROGRAMS, f"{name}.S"))
            self.assertGreater(m.min_sp, hw.DMEM_BASE + len(program.data), name)


if __name__ == "__main__":
    unittest.main()
