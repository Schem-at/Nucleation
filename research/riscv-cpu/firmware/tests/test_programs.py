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
import gen_teapot_live as live  # noqa: E402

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
        for tool in ("gen_teapot.py", "gen_teapot_fast.py", "gen_teapot_live.py", "gen_life_seed.py"):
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

    def test_under_2800_instructions_per_frame(self):
        m, before = machine("teapot_fast"), 0
        for k in range(1, 34):
            m.run(frames=k)
            self.assertLess(m.instret - before, 2800, k)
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
        for k, wrong, missing, checked in self.strays(frames, numbers):
            self.assertEqual(wrong, set(), k)
            self.assertEqual(missing, [], k)
            self.assertGreater(checked, 400, k)

    def strays(self, frames, numbers):
        """(number, pixels that should be dark, places where a line is missing, places checked for one)"""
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
            # The outline is where the background begins, or, for the body, a tube behind it.
            for y in range(2, 126):
                for x in range(2, 126):
                    if depth.covered(x, y) and not all(depth.covered(x + i, y + j) for i, j in ((-2, 0), (2, 0), (0, -2), (0, 2))):
                        allowed.update((x + i, y + j) for i in (-1, 0, 1) for j in (-1, 0, 1))
                    at = y * depth.FINE, x * depth.FINE
                    if body.covered(x, y) and depth.rows[at[0]][at[1]] == body.rows[at[0]][at[1]]:  # not under a tube
                        if not all(body.covered(x + i, y + j) for i, j in ((-1, 0), (1, 0), (0, -1), (0, 1))):
                            allowed.update((x + i, y + j) for i in (-1, 0, 1) for j in (-1, 0, 1))
            lit = {(x, y) for y in range(128) for x in range(128) if frames[k][y] >> x & 1}
            yield k, lit - allowed, [n for n in required if lit.isdisjoint(n)], len(required)

    def test_the_reference_notices_hidden_and_missing_lines(self):
        """Without the erasing, or without spout and handle, the picture is rejected."""
        scene = fast.Scene()
        for k in (3, 8, 13, 15):  # much is hidden, and not only next to other lines
            f = scene.frames[k]
            theta = k * 256 // fast.STEPS
            tubes = {n: fast.tube_points(scene.tubes[n], theta) for n in scene.tubes}
            body = scene.outline + fast.rib_lines(theta, scene.ribs, scene.ranges)
            near = fast.tube_lines(tubes[f["near"]], f[f["near"]])
            far = fast.tube_lines(tubes[f["far"]], f[f["far"]])
            glass = scene.frame(k)  # everything behind the near tube shows through
            for x, y in fast.line_pixels(body + far + near):
                glass[y] |= 1 << x
            _, wrong, missing, _ = next(self.strays({k: glass}, [k]))
            self.assertGreater(len(wrong), 5, k)
            rows = [0] * 128
            for x, y in fast.line_pixels(body):
                rows[y] |= 1 << x
            self.assertTrue(next(self.strays({k: rows}, [k]))[2], k)

    def test_frames_0_to_7(self):
        self.judge(range(8))

    def test_frames_8_to_15(self):
        self.judge(range(8, 16))

    def test_frames_16_to_23(self):
        self.judge(range(16, 24))

    def test_frames_24_to_31(self):
        self.judge(range(24, 32))


class TeapotLive(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.scene = live.Scene()
        cls.program = suite.ROMS["teapot_live"].program()
        # Any access beyond 512 words of either memory is a fault here.
        cls.machine = Machine(cls.program.text, cls.program.data, imem_size=2048, dmem_size=2048)
        cls.costs = []
        for k in range(1, 18):
            before = cls.machine.instret, cls.machine.gpu.counts.copy()
            cls.machine.run(frames=k)
            counts = cls.machine.gpu.counts - before[1]
            cls.costs.append((cls.machine.instret - before[0], counts["line"], counts["line pixels"]))
        cls.frames = cls.machine.gpu.frames

    def test_budget(self):
        self.assertLess(max(len(self.program.text), len(self.program.data)), 512 * 4)
        for k, (instructions, lines, pixels) in enumerate(self.costs):
            self.assertLess(instructions, 1000, k)
            self.assertLess(pixels, 1000, k)
            self.assertIn(lines, range(55, 91), k)

    def test_same_frames_with_full_memories_and_any_graphics_speed(self):
        self.assertEqual(machine("teapot_live").run(frames=17).gpu.frames, self.frames)
        slow = machine("teapot_live", gpu=Gpu(line_cycles=9, strobe_cycles=500)).run(frames=17)
        self.assertEqual(slow.gpu.frames, self.frames)

    def test_full_turn_is_16_distinct_frames_and_loops(self):
        self.assertEqual(len({tuple(f) for f in self.frames[:16]}), 16)
        self.assertEqual(self.frames[16], self.frames[0])

    def test_never_multiplies_erases_or_writes_dmem(self):
        self.assertEqual(self.machine.dmem, self.program.data + bytes(2048 - len(self.program.data)))
        m, used, colors = Machine(self.program.text, self.program.data), set(), []
        store = m.gpu.store

        def watch(off, v, now):
            used.add(off)
            if off == hw.FB_LINE_PACKED:
                colors.append(m.gpu.regs[hw.FB_COLOR])
            store(off, v, now)

        m.gpu.store = watch
        m.run(frames=16)
        self.assertEqual(used, {hw.FB_CMD, hw.FB_COLOR, hw.FB_LINE_PACKED, hw.TRIG_ANGLE})
        self.assertEqual(set(colors), {1})

    def test_draws_what_the_generator_planned(self):
        for k in range(16):
            self.assertEqual(self.frames[k], self.scene.frame(k), k)

    def test_matches_the_shape(self):
        """Every pixel lies on the exact outline, a ring, a rib or a tube, and none on a part that is well hidden."""
        body = fast.body_depth()
        for k, frame in enumerate(self.frames[:16]):
            theta, depth = math.tau * k / 16, body.copy()
            curves = []
            for curve, t in live.RINGS:
                r, h = g.bezier(g.PROFILE[curve], t)
                curves.append([(r * math.cos(a), r * math.sin(a), h) for a in (math.tau * i / 256 for i in range(257))])
            for j in range(live.RIBS):
                a = math.tau * j * live.RIB_STEP / 256
                rib = [live.curve(at) for at in live.RIB]
                rib = [(r * math.cos(a), r * math.sin(a), h) for r, h in rib]
                curves += [fast.along(p, q) for p, q in zip(rib, rib[1:])]
            tubes = {}
            for name, sections in live.tubes().items():
                rings = [[fast.project(p, theta) for p in ring] for ring in sections]
                depth.quads(rings)
                depth.triangle(*rings[-1])
                tubes[name] = [fast.along(p, q) for a, b in zip(sections, sections[1:]) for p, q in zip(a, b)]
                tubes[name] += [fast.along(ring[j], ring[j - 1]) for ring in (sections[0], sections[-1]) for j in range(3)]
                curves += tubes[name]
            allowed = set()
            for p in (fast.project(p, theta) for curve in curves for p in curve):
                x, y = round(p[0]), round(p[1])
                if depth.shows((p[0], p[1], p[2] + live.SUNK)):
                    allowed.update((x + i, y + j) for i in range(-2, 3) for j in range(-2, 3))
            for y in range(2, 126):
                for x in range(2, 126):
                    if body.covered(x, y) and not all(body.covered(x + i, y + j) for i, j in ((-2, 0), (2, 0), (0, -2), (0, 2))):
                        allowed.update((x + i, y + j) for i in (-1, 0, 1) for j in (-1, 0, 1))
            lit = {(x, y) for y in range(128) for x in range(128) if frame[y] >> x & 1}
            self.assertLessEqual(len(lit - allowed), 4, (k, sorted(lit - allowed)))  # of about 700
            # Spout and handle can be recognized: what shows of their edges is mostly drawn.
            for name, edges in tubes.items():
                shown = [fast.project(p, theta) for edge in edges for p in edge]
                shown = [(round(p[0]), round(p[1])) for p in shown if depth.shows((p[0], p[1], p[2] - 0.1))]
                drawn = [any((x + i, y + j) in lit for i in range(-2, 3) for j in range(-2, 3)) for x, y in shown]
                self.assertGreaterEqual(sum(drawn), 0.9 * len(drawn), (k, name))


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
    def test_programs_use_only_the_registers_the_hardware_has_to_have(self):
        """Products and coordinates are checked by the emulator itself, which faults where the hardware would differ."""
        seen = {"load": set(), "store": set()}
        for name, entry in suite.ROMS.items():
            m = machine(name)
            for kind, used in seen.items():
                real = getattr(m.gpu, kind)
                setattr(m.gpu, kind, lambda off, *rest, real=real, used=used: used.add(off) or real(off, *rest))
            m.run(frames=min(entry.frames or 1, 2) if entry.frames else None)
        self.assertEqual(seen, hw.REQUIRED)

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
