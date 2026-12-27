import json
import os
import subprocess
import sys
import unittest

from rvkit import golden, suite
from rvkit.emu import Gpu

ROOT = suite.ROOT


class Golden(unittest.TestCase):
    split = True

    def test_committed_files_are_current(self):
        r = subprocess.run([sys.executable, "build.py", "--check"], cwd=ROOT, capture_output=True, text=True)
        self.assertEqual((r.returncode, r.stderr), (0, ""))

    def test_demos_match_on_a_slow_graphics_unit(self):
        """A trace recorded while the graphics unit is busy equals the golden one once repeated polls are dropped."""
        for name in suite.DEMOS:
            with open(os.path.join(ROOT, "golden", f"{name}.json"), encoding="utf-8") as f:
                info = json.load(f)
            with open(os.path.join(ROOT, "golden", f"{name}.trace"), encoding="utf-8") as f:
                trace = f.read()
            p = suite.ROMS[name].program()
            m = golden.Recorder(p.text, p.data, limit=suite.TRACED, gpu=Gpu(line_cycles=3, strobe_cycles=100))
            m.run(frames=max(2, next(i for i, f in enumerate(info["frames"], 1) if f["instructions"] >= suite.TRACED)))
            self.assertGreater(m.instret, m.count)
            self.assertEqual(golden.trace_text(m.trace), trace, name)
            for i, (count, regs) in enumerate(m.at_swap):
                want = info["frames"][i]
                self.assertEqual((count, golden.hex32(regs)), (want["instructions"], want["registers"]), (name, i))
                self.assertEqual(golden.hashes(m.gpu.frames[i])["sha256"], want["sha256"], (name, i))

    def test_hash_is_fnv1a(self):
        self.assertEqual(golden.fnv1a64(b""), 0xCBF29CE484222325)
        self.assertEqual(golden.fnv1a64(b"foobar"), 0x85944171F73967E8)

    def test_pbm_layout(self):
        frame = [0] * 128
        frame[1] = 1 << 0 | 1 << 127  # both ends of the second row
        blob = golden.pbm(frame)
        self.assertEqual(blob[:11], b"P4\n128 128\n")
        self.assertEqual(blob[11:], bytes(16) + b"\x80" + bytes(14) + b"\x01" + bytes(126 * 16))


if __name__ == "__main__":
    unittest.main()
