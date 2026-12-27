"""Flash the real schematic, then run what it holds on the golden RTL model.

This is the whole path a program takes: source, assembler, flasher, memory cells
of riscv_teapot_v1.schem, and the golden model rtl/sim_rtl.rs. Every frame must
equal the reference emulator's. Compiling the model needs `rustc`.

The tests are skipped while sim_rtl.rs still has the graphics registers of
SPEC.md v1.1, with FB_CLEAR at offset 0, which no program here is written for.
"""

import os
import re
import shutil
import subprocess
import tempfile
import unittest

from rvkit import rom
from rvkit.emu import Machine
from rvkit.flash import FlashMap, flash
from rvkit.schem import Schem

ROOT = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..")
SCHEM = os.path.join(ROOT, "..", "synth", "riscv_teapot_v1.schem")
MAP = os.path.join(ROOT, "maps", "teapot-1.map.json")
MODEL = os.path.join(ROOT, "..", "rtl", "sim_rtl.rs")


def has_old_registers():
    with open(MODEL, encoding="utf-8") as f:
        return re.search(r"\bREG_FB_CLEAR: u32 = 0x00;", f.read()) is not None


def pack(words):
    return b"".join(w.to_bytes(4, "little") for w in words)


@unittest.skipUnless(shutil.which("rustc"), "rustc is not installed")
@unittest.skipIf(has_old_registers(), "rtl/sim_rtl.rs does not have the registers of rvkit/platform.py yet")
class GoldenModel(unittest.TestCase):
    split = True

    @classmethod
    def setUpClass(cls):
        tmp = tempfile.TemporaryDirectory()
        cls.addClassCleanup(tmp.cleanup)
        cls.dir = tmp.name
        cls.model = os.path.join(cls.dir, "rtl_run")
        source = os.path.join(ROOT, "tests", "rtl_run.rs")
        subprocess.run(["rustc", "--edition=2021", "-O", "-o", cls.model, source], check=True)

    def compare(self, name, frames):
        fmap = FlashMap.load(MAP)
        code = rom.load(os.path.join(ROOT, "roms", f"{name}.bin"))
        out = os.path.join(self.dir, f"{name}.schem")
        flash(SCHEM, fmap, code, out)
        flashed = Schem(out)
        held = {bank: pack(fmap.read(flashed, bank)) for bank in ("imem", "dmem")}
        images = []
        for bank, blob in held.items():
            images.append(os.path.join(self.dir, f"{name}.{bank}.bin"))
            with open(images[-1], "wb") as f:
                f.write(blob)
        r = subprocess.run([self.model, *images, str(frames)], capture_output=True, text=True, check=True)
        *rows, end = r.stdout.splitlines()
        rows = [int(row, 16) for row in rows]
        shown = [rows[i : i + 128] for i in range(0, len(rows), 128)]
        ours = Machine(held["imem"], held["dmem"]).run(frames=None if name == "selftest" else frames)
        self.assertEqual(len(shown), frames)
        self.assertEqual(shown, ours.gpu.frames)
        self.assertEqual(end, f"{ours.instret} {'true' if ours.halted else 'false'}")

    def test_selftest(self):
        self.compare("selftest", 1)

    def test_teapot(self):
        self.compare("teapot", 25)

    def test_life(self):
        self.compare("life", 31)

    def test_bouncing_cube(self):
        self.compare("bouncing_cube", 65)


if __name__ == "__main__":
    unittest.main()
