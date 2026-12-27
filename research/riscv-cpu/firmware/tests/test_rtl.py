"""The committed golden references against a second implementation of the computer.

roms/ runs on riscv-teapot/rtl/sim_rtl.rs, a Rust model written independently of
rvkit/emu.py. Every traced instruction, every frame, and the registers and DMEM
at every swap and at the end must be those in golden/. Needs `rustc`.
"""

import hashlib
import json
import os
import shutil
import subprocess
import tempfile
import unittest

from rvkit import golden, suite
from rvkit import platform as hw

ROOT = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..")


@unittest.skipUnless(shutil.which("rustc"), "rustc is not installed")
class GoldenModel(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        tmp = tempfile.TemporaryDirectory()
        cls.addClassCleanup(tmp.cleanup)
        cls.model = os.path.join(tmp.name, "rtl_run")
        source = os.path.join(ROOT, "tests", "rtl_run.rs")
        subprocess.run(["rustc", "--edition=2021", "-O", "-o", cls.model, source], check=True)

    def compare(self, name):
        with open(os.path.join(ROOT, "golden", f"{name}.json"), encoding="utf-8") as f:
            want = json.load(f)
        images = [os.path.join(ROOT, "roms", f"{name}.{bank}.bin") for bank in ("imem", "dmem")]
        for path, key in zip(images, ("imem_sha256", "dmem_sha256")):
            with open(path, "rb") as f:
                self.assertEqual(hashlib.sha256(f.read()).hexdigest(), want[key])
        halts = not want["stop"].startswith("frame")
        frames = "1000" if halts else str(len(want["frames"]))
        r = subprocess.run([self.model, *images, frames, str(want["traced"])], capture_output=True, text=True, check=True)
        lines = [line.split() for line in r.stdout.splitlines()]

        trace = [line[1:] for line in lines if line[0] == "t"]
        with open(os.path.join(ROOT, "golden", f"{name}.trace"), encoding="utf-8") as f:
            golden_trace = [line.split() for line in f if not line.startswith("#")]
        self.assertEqual(len(trace), len(golden_trace))
        for i, ((pc, insn, value), line) in enumerate(zip(trace, golden_trace)):
            self.assertEqual([pc, insn], line[:2], i)
            if line[2] != "-":
                self.assertEqual((f"x{int(insn, 16) >> 7 & 31}", value), tuple(line[2:4]), i)

        shown = [line for line in lines if line[0] == "f"]
        self.assertEqual(len(shown), len(want["frames"]))
        for i, (line, frame) in enumerate(zip(shown, want["frames"])):
            rows = [int(row, 16) for row in line[34:]]
            self.assertEqual((int(line[1]), " ".join(line[2:34])), (frame["instructions"], frame["registers"]), i)
            self.assertEqual(golden.hashes(rows), {k: frame[k] for k in ("sha256", "fnv1a64")}, i)
            with open(os.path.join(ROOT, "golden", name, f"frame_{i:02}.pbm"), "rb") as f:
                self.assertEqual(f.read(), golden.pbm(rows))

        (end,) = (line for line in lines if line[0] == "e")
        self.assertEqual(end[1:4], [str(want["instructions"]), str(halts).lower(), want["pc"]])
        self.assertEqual(" ".join(end[4:]), want["registers"])
        (memory,) = (line[1:] for line in lines if line[0] == "m")
        blob = b"".join(int(w, 16).to_bytes(4, "little") for w in memory)
        self.assertEqual(hashlib.sha256(blob[: hw.DMEM_SIZE]).hexdigest(), want["dmem_after_sha256"])
        self.assertFalse(any(blob[hw.DMEM_SIZE :]))

    def test_every_rom(self):
        for name in suite.ROMS:
            with self.subTest(name):
                self.compare(name)


if __name__ == "__main__":
    unittest.main()
