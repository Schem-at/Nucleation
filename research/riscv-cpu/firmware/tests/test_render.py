"""tools/render_real_cpu.py: finding, reading and filling the screen of a schematic."""

import contextlib
import io
import os
import random
import sys
import tempfile
import unittest
from types import SimpleNamespace
from unittest import mock

ROOT = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..")
sys.path[:0] = [ROOT, os.path.join(ROOT, "tools")]

import render_real_cpu as tool  # noqa: E402

W, H = 12, 8
DISPLAY = os.path.join(ROOT, "..", "components", "gpu", "gpu_display_128x128.schem")


def random_frame(seed, width=W, height=H):
    rng = random.Random(seed)
    return [rng.getrandbits(width) for _ in range(height)]


def wall(frame, axis="z", side=1, pitch=2, extra=()):
    """Blocks of a machine whose screen shows `frame` to someone in front of it."""
    run = {("z", 1): 1, ("x", 1): -1, ("z", -1): -1, ("x", -1): 1}[axis, side]
    out = {}
    for row, bits in enumerate(frame):
        for column in range(W):
            u = pitch * (column if run == 1 else W - 1 - column)
            y = pitch * (H - 1 - row) + 1
            lit = str(bool(bits >> column & 1)).lower()
            at = (lambda d, u=u, y=y: (u, y, 5 + d)) if axis == "z" else (lambda d, u=u, y=y: (5 + d, y, u))
            out[at(0)] = f"minecraft:waxed_copper_bulb[lit={lit},powered=false]"
            out[at(-side)] = "minecraft:stone"
    out[0, 0, 0] = out[11, 0, 11] = "minecraft:stone"
    out.update(extra)
    return out


class Files(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.folder = folder.name

    def path(self, *names):
        return os.path.join(self.folder, *names)

    def machine(self, blocks, name="m.schem"):
        tool.write_schem(self.path(name), blocks)
        return tool.Machine(self.path(name))

    def run_tool(self, *args):
        """(exit status, output)"""
        out, old = io.StringIO(), sys.argv
        sys.argv = ["render_real_cpu.py", *args]
        try:
            with contextlib.redirect_stdout(out), self.assertRaises(SystemExit) as stop:
                tool.main()
        finally:
            sys.argv = old
        return stop.exception.code, out.getvalue()


class Reading(Files):
    def test_screen_facing_any_way(self):
        for axis in "zx":
            for side in (1, -1):
                for pitch in (1, 2):
                    frame = random_frame(pitch)
                    screen = tool.Screen(self.machine(wall(frame, axis, side, pitch)), W, H)
                    self.assertEqual(screen.frame, frame, (axis, side, pitch))
                    facing = {("z", 1): "south", ("x", 1): "east", ("z", -1): "north", ("x", -1): "west"}
                    self.assertEqual(screen.name, facing[axis, side])

    def test_other_bulbs_do_not_matter(self):
        bulb = "minecraft:copper_bulb[lit=true,powered=true]"
        frame = random_frame(5)
        extra = {(1, 2, 5): bulb, (3, 0, 5): bulb, (4, 3, 9): bulb}
        self.assertEqual(tool.Screen(self.machine(wall(frame, extra=extra)), W, H).frame, frame)

    def test_errors(self):
        blocks = wall(random_frame(1))
        for wrong in ((W + 1, H), (W, H - 1), (H, W)):
            with self.assertRaises(tool.RenderError):
                tool.Screen(self.machine(blocks), *wrong)
        front = {(x, y, 6): "minecraft:stone" for x, y, z in blocks if z == 5}
        one = dict(list(front.items())[:1])
        self.assertEqual(tool.Screen(self.machine({**blocks, **one}), W, H).covered, 1)
        with self.assertRaises(tool.RenderError):  # boxed in
            tool.Screen(self.machine({**blocks, **front}), W, H)
        with open(self.path("m.schem"), "rb") as f:
            blob = f.read()
        import gzip

        raw = gzip.decompress(blob) if blob[:2] == b"\x1f\x8b" else blob
        with open(self.path("cut.schem"), "wb") as f:
            f.write(raw[: len(raw) // 2])
        with self.assertRaises(tool.RenderError):
            tool.Machine(self.path("cut.schem"))

    def test_blocks_survive_large_palettes(self):
        """Over 128 states take two bytes per block in the file, and over 255 are merged by name."""
        notes = [f"minecraft:note_block[instrument=i{i},note={i % 25},powered=false]" for i in range(400)]
        for count in (100, 200, 400):
            blocks = {(i % 7, i // 49, i // 7 % 7): notes[i] for i in range(count)}
            m = self.machine(blocks)
            got = {m.point(at): m.states[k] for at, k in zip(m.where, m.kind)}
            self.assertEqual(got.keys(), blocks.keys())
            if count < 250:
                self.assertEqual(got, blocks)
            else:
                self.assertTrue(all(state.startswith("minecraft:note_block") for state in got.values()))

    def test_pbm(self):
        frame = random_frame(2, 13, 5)
        tool.write_pbm(self.path("a.pbm"), frame, 13)
        self.assertEqual(tool.read_pbm(self.path("a.pbm")), (13, frame))
        with open(self.path("b.pbm"), "w") as f:
            f.write("P1\n# plain\n13 5\n" + "\n".join("".join(str(row >> x & 1) for x in range(13)) for row in frame))
        self.assertEqual(tool.read_pbm(self.path("b.pbm")), (13, frame))
        golden = os.path.join(ROOT, "golden", "teapot_live", "frame_00.pbm")
        tool.write_pbm(self.path("c.pbm"), tool.read_pbm(golden)[1], 128)
        with open(golden, "rb") as f, open(self.path("c.pbm"), "rb") as g:
            self.assertEqual(f.read(), g.read())

    @unittest.skipUnless(os.path.exists(DISPLAY), "the display was not built")
    def test_the_display_of_the_gpu(self):
        screen = tool.Screen(tool.Machine(DISPLAY), 128, 128)
        self.assertEqual((screen.name, len(screen.cells), len(screen.cells[0])), ("north", 128, 128))


class Comparing(Files):
    def test_says_how_a_frame_is_turned(self):
        frame = random_frame(3)
        mirrored = [int(f"{row:0{W}b}"[::-1], 2) for row in frame]
        self.assertIsNone(tool.compare(frame, frame, W))
        for other, word in ((frame[::-1], "upside down"), (mirrored, "mirrored"), (mirrored[::-1], "180")):
            self.assertIn(word, tool.compare(other, frame, W))
        one_off = [frame[0] ^ 1, *frame[1:]]
        self.assertEqual(tool.compare(one_off, frame, W), "1 pixels differ")

    def test_whole_run_without_3d(self):
        frames = [random_frame(k) for k in range(3)]
        for folder in ("shots", "golden"):
            os.mkdir(self.path(folder))
        for k, frame in enumerate(frames):
            tool.write_pbm(self.path("golden", f"frame_{k:02}.pbm"), frame, W)
        tool.write_schem(self.path("m.schem"), wall(frames[0]))
        tool.write_schem(self.path("shots", "frame_01.schem"), wall(frames[1]))
        tool.write_pbm(self.path("shots", "frame_02.pbm"), frames[2], W)
        common = [self.path("m.schem"), "-o", self.path("out"), "--size", f"{W}x{H}", "--no-3d", "--golden", self.path("golden")]
        self.assertEqual(self.run_tool(*common)[0], 0)  # the state in the file is frame 0
        self.assertEqual(tool.read_pbm(self.path("out", "screen_00.pbm")), (W, frames[0]))
        status, said = self.run_tool(*common, "--frames", self.path("shots"))
        self.assertEqual(status, 0, said)
        self.assertIn("2 of 2 frames match", said)
        self.assertTrue(os.path.getsize(self.path("out", "screen.gif")))
        tool.write_pbm(self.path("shots", "frame_02.pbm"), frames[2][::-1], W)
        status, said = self.run_tool(*common, "--frames", self.path("shots"))
        self.assertEqual(status, 1)
        self.assertIn("frame 2:", said)
        self.assertIn("upside down", said)


class Scenes(Files):
    """What is handed to the renderer."""

    def test_stamps_the_frame_into_the_wall(self):
        for axis in "zx":
            for side in (1, -1):
                m = self.machine(wall(random_frame(1), axis, side))
                screen = tool.Screen(m, W, H)
                view = tool.View(m, screen, [0, 0, 0], [n - 1 for n in m.size], 35, 30)
                self.assertEqual(view.step, 1)
                frame = random_frame(9)
                for pack in (None, "pack.zip"):
                    scene = view.scene(SimpleNamespace(state=tool.Renderer("", pack).state), screen.lit(frame))
                    self.assertEqual(any("copper_bulb" in s for s in scene.values()), bool(pack))
                    for y, row in enumerate(screen.cells):
                        for x, p in enumerate(row):
                            self.assertIn(f"lit={str(bool(frame[y] >> x & 1)).lower()}", scene[p])

    def test_huge_machines_are_reduced(self):
        """One block then stands for 2 x 2 x 2 or more, and a pixel that is lit stays visible."""
        m = self.machine(wall(random_frame(1)))
        screen = tool.Screen(m, W, H)
        with mock.patch.object(tool, "MOST_BLOCKS", 120):
            view = tool.View(m, screen, [0, 0, 0], [n - 1 for n in m.size], 35, 30)
        self.assertGreater(view.step, 1)
        frame = [0] * H
        frame[3] = 1 << 4
        scene = view.scene(tool.Renderer("", None), screen.lit(frame))
        x, y, z = screen.cells[3][4]
        self.assertEqual([p for p, s in scene.items() if s == tool.LIT], [(x // view.step, y // view.step, z // view.step)])

    def test_drops_only_what_the_camera_cannot_see(self):
        cube = [(x, y, z) for x in range(12) for y in range(12) for z in range(12)]
        for yaw in (35, 125, 215, 305):
            kept = set(tool.visible(cube, yaw, 30, 3))
            self.assertLess(len(kept), len(cube))
            near = 11 if yaw in (35, 125) else 0, 11, 11 if yaw in (35, 305) else 0
            for i in range(3):
                face = {p for p in cube if p[i] == near[i]}
                self.assertLessEqual(face, kept, (yaw, i))


if __name__ == "__main__":
    unittest.main()
