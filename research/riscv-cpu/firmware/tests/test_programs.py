import math
import os
import subprocess
import sys
import unittest

from rvkit import platform as hw
from rvkit import suite
from rvkit.asm import assemble_file
from rvkit.emu import Gpu, Machine, decode
from tests.reference import Reference

ROOT = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..")
sys.path.insert(0, os.path.join(ROOT, "tools"))

import gen_life_seed  # noqa: E402
import gen_teapot as g  # noqa: E402
import gen_teapot_fast as fast  # noqa: E402

PROGRAMS = os.path.join(ROOT, "programs")


def machine(name, **kw):
    p = suite.ROMS[name].program()
    return Machine(p.text, p.data, **kw)


def teapot_angle(frame):
    """The turn of a teapot frame in 256ths, as teapot.S rounds it."""
    return frame % 24 * (0x4000 // 24 + 1) >> 6


class Teapot(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.frames = machine("teapot").run(frames=25).gpu.frames

    def test_generated_tables_are_current(self):
        for tool in ("gen_teapot.py", "gen_teapot_fast.py", "gen_life_seed.py"):
            subprocess.run([sys.executable, os.path.join(ROOT, "tools", tool), "--check"], check=True)

    def test_full_turn_is_24_distinct_frames_and_loops(self):
        self.assertEqual(len({tuple(f) for f in self.frames[:24]}), 24)
        self.assertEqual(self.frames[24], self.frames[0])
        for k in range(24):
            self.assertLess(abs(teapot_angle(k) - k * 256 / 24), 1)

    def test_works_with_any_graphics_speed(self):
        slow = machine("teapot", gpu=Gpu(line_cycles=9, strobe_cycles=500)).run(frames=3)
        self.assertEqual(slow.gpu.frames, self.frames[:3])


class HiddenLines(unittest.TestCase):
    """Every frame against a floating-point z-buffer: no hidden line shows, no visible line is missing."""

    def judge(self, numbers):
        frames = machine("teapot").run(frames=max(numbers) + 1).gpu.frames
        for k in numbers:
            wrong, missing = Reference(teapot_angle(k) * math.tau / 256).judge(frames[k])
            self.assertEqual((wrong, missing), ([], []), f"frame {k}")


    split = True

    def test_frames_0_to_5(self):
        self.judge(range(6))

    def test_frames_6_to_11(self):
        self.judge(range(6, 12))

    def test_frames_12_to_17(self):
        self.judge(range(12, 18))

    def test_frames_18_to_23(self):
        self.judge(range(18, 24))

    def test_the_reference_notices_lines_that_show_through(self):
        # The same program without its blanking step, with the spout (frame 5) or handle (17) in front.
        p = assemble_file(os.path.join(PROGRAMS, "teapot.S"))
        text = bytearray(p.text)
        at = p.symbols["blank_area"]
        text[at : at + 4] = (0x00008067).to_bytes(4, "little")  # ret
        frames = Machine(bytes(text), p.data).run(frames=18).gpu.frames
        for k in (5, 17):
            wrong, _ = Reference(teapot_angle(k) * math.tau / 256).judge(frames[k])
            self.assertGreater(len(wrong), 20)


class TeapotFast(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.machine = machine("teapot_fast").run(frames=33)
        cls.frames = cls.machine.gpu.frames

    def test_under_2500_instructions_per_frame(self):
        m, before = machine("teapot_fast"), 0
        for k in range(1, 34):
            m.run(frames=k)
            self.assertLess(m.instret - before, 2500, k)
            before = m.instret

    def test_full_turn_is_32_distinct_frames_and_loops(self):
        self.assertEqual(len({tuple(f) for f in self.frames[:32]}), 32)
        self.assertEqual(self.frames[32], self.frames[0])

    def test_never_writes_dmem(self):
        data = suite.ROMS["teapot_fast"].program().data
        self.assertEqual(self.machine.dmem, data + bytes(hw.DMEM_SIZE - len(data)))

    def test_works_with_any_graphics_speed(self):
        slow = machine("teapot_fast", gpu=Gpu(line_cycles=9, strobe_cycles=500)).run(frames=2)
        self.assertEqual(slow.gpu.frames, self.frames[:2])

    def test_draws_what_the_generator_planned(self):
        scene = fast.Scene()
        for k in range(32):
            self.assertEqual(self.frames[k], scene.frame(k), k)


class TeapotFastPicture(unittest.TestCase):
    """Every frame against exact curves and a z-buffer, without the fixed-point arithmetic and tables."""

    split = True

    def judge(self, numbers):
        frames = machine("teapot_fast").run(frames=max(numbers) + 1).gpu.frames
        body = fast.body_depth()
        for k in numbers:
            theta, depth = math.tau * k / 32, body.copy()
            curves = []
            for curve, t in fast.RINGS:
                r, h = g.bezier(g.PROFILE[curve], t)
                turn = [math.tau * i / 256 for i in range(257)]
                curves.append([fast.project((r * math.cos(a), r * math.sin(a), h)) for a in turn])
            for j in range(8):
                a = theta + math.tau * j / 8
                corners = [g.bezier(g.PROFILE[c], t) for c, t in fast.RIB]
                corners = [fast.project((r * math.cos(a), r * math.sin(a), h)) for r, h in corners]
                curves += [fast.along(p, q) for p, q in zip(corners, corners[1:])]
            for name, sections in fast.tubes().items():
                rings = [[fast.project(p, theta) for p in ring] for ring in sections]
                depth.quads(rings)
                if name == "spout":
                    depth.triangle(*rings[-1][:3])
                    depth.triangle(rings[-1][0], *rings[-1][2:])
                curves += [fast.along(ring[j], ring[j - 1]) for ring in rings for j in range(4)]
                curves += [fast.along(p, q) for a, b in zip(rings, rings[1:]) for p, q in zip(a, b)]
            allowed, required = set(), []
            for p in (p for curve in curves for p in curve):
                x, y = round(p[0]), round(p[1])
                near = [(x + i, y + j) for i in range(-2, 3) for j in range(-2, 3) if math.dist(p[:2], (x + i, y + j)) <= 2]
                if depth.shows(p):
                    allowed.update(near)
                    fine = [round(v * depth.FINE) for v in p[:2]]
                    around = [depth.rows[fine[1] + j][fine[0] + i] for i in range(-6, 7, 2) for j in range(-6, 7, 2)]
                    if p[2] > max(around) - fast.MARGIN:  # not next to anything that could hide it
                        required.append(near)
            # The outline is where the background begins.
            for y in range(2, 126):
                for x in range(2, 126):
                    if depth.covered(x, y) and not all(depth.covered(x + i, y + j) for i, j in ((-2, 0), (2, 0), (0, -2), (0, 2))):
                        allowed.add((x, y))
                        allowed.update((x + i, y + j) for i in (-1, 0, 1) for j in (-1, 0, 1))
            lit = {(x, y) for y in range(128) for x in range(128) if frames[k][y] >> x & 1}
            wrong, missing = lit - allowed, [n for n in required if lit.isdisjoint(n)]
            self.assertLessEqual(len(wrong), 2, (k, sorted(wrong)))  # of about 1,000
            self.assertEqual(missing, [], k)
            self.assertGreater(len(required), 400, k)

    def test_frames_0_to_7(self):
        self.judge(range(8))

    def test_frames_8_to_15(self):
        self.judge(range(8, 16))

    def test_frames_16_to_23(self):
        self.judge(range(16, 24))

    def test_frames_24_to_31(self):
        self.judge(range(24, 32))


class BouncingCube(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.frames = machine("bouncing_cube").run(frames=65).gpu.frames

    @staticmethod
    def ideal(k):
        """Screen corners of frame k in floating point, and the edges beside a face turned to the viewer."""
        across = min(k, 64 - k)
        a, b = across * 8 * math.tau / 256, k * 4 * math.tau / 256
        t = k % 16
        center = 36 + across * 7 / 4, 100 - t * (16 - t) * 7 / 8
        turned, screen = [], []
        for i in range(8):
            x, y, z = (1 if i >> n & 1 else -1 for n in range(3))
            x, z = x * math.cos(a) + z * math.sin(a), z * math.cos(a) - x * math.sin(a)
            y, z = y * math.cos(b) - z * math.sin(b), y * math.sin(b) + z * math.cos(b)
            turned.append((x, y, z))
            screen.append(tuple(c + 16 * v / (1 - z / 4) for c, v in zip(center, (x, y))))
        edges = {}
        for i in range(8):
            for n in range(3):
                if not i >> n & 1:
                    edges[i, i | 1 << n] = -9.0
        for n in range(3):
            for side in (0, 1):
                face = [i for i in range(8) if i >> n & 1 == side]
                middle = [sum(turned[i][k] for i in face) / 4 for k in range(3)]
                facing = 4 * middle[2] - 1  # (eye - middle) . middle, for the eye at (0, 0, 4)
                for e in edges:
                    if set(e) <= set(face):
                        edges[e] = max(edges[e], facing)
        return screen, edges

    def test_loops(self):
        self.assertEqual(self.frames[64], self.frames[0])
        self.assertGreater(len({tuple(f) for f in self.frames[:64]}), 60)

    def test_matches_floating_point(self):
        def segment(p, q):
            n = 2 * math.ceil(math.dist(p, q)) + 1
            return [tuple(a + (b - a) * i / n for a, b in zip(p, q)) for i in range(n + 1)]

        def around(p, reach):
            x, y = round(p[0]), round(p[1])
            near = ((x + i, y + j) for i in range(-2, 3) for j in range(-2, 3))
            return {q for q in near if math.dist(p, q) <= reach}

        for k, frame in enumerate(self.frames[:64]):
            lit = {(x, y) for y in range(121) for x in range(128) if frame[y] >> x & 1}
            screen, edges = self.ideal(k)
            allowed = set()
            for (i, j), facing in edges.items():
                for p in segment(screen[i], screen[j]):
                    if facing > -0.1:  # visible, or too close to edge-on to tell
                        allowed |= around(p, 2)
                    if facing > 0.1 and p[1] < 119:
                        self.assertFalse(lit.isdisjoint(around(p, 2)), (k, i, j, p))
            self.assertEqual(lit - allowed, set(), k)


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
        for name in suite.DEMOS:
            m = machine(name)
            used = {decode(int.from_bytes(m.imem[i : i + 4], "little"))[0] for i in range(0, len(m.imem), 4)}
            self.assertFalse(used & {"lb", "lbu", "lh", "lhu", "sb", "sh", "fence", "ecall", "ebreak"}, name)
            m.run(frames=2)
            if name == "teapot":  # the only one with a stack, which stays far above everything else
                self.assertGreater(m.min_sp, hw.DMEM_BASE + hw.DMEM_SIZE - 64)
                self.assertFalse(any(m.dmem[0x1800:-64]))

    def test_every_rom_leaves_room(self):
        for name, entry in suite.ROMS.items():
            p = entry.program()
            self.assertLess(max(len(p.text), len(p.data)), 0.8 * 8192, name)


if __name__ == "__main__":
    unittest.main()
