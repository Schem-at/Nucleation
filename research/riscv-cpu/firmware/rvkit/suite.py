"""The programs this directory ships: where they are and how much of each run its golden reference holds."""

import os
from dataclasses import dataclass

from .asm import assemble_file

ROOT = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..")
TRACED = 4000  # instructions of each run kept as a trace


@dataclass
class Entry:
    source: str
    frames: int | None = None  # run up to this swap; None = until the program halts
    columns: int = 0  # of the overview picture; 0 = none
    delay: int = 0  # of the animation, in 1/100 s

    def program(self):
        return assemble_file(os.path.join(ROOT, "programs", self.source))


LADDER = {
    "dl01_alu_loop": Entry("dl01_alu_loop.S"),
    "dl02_branch_fib": Entry("dl02_branch_fib.S"),
    "dl03_mem_bytes": Entry("dl03_mem_bytes.S"),
    "dl04_gpu_lines": Entry("dl04_gpu_lines.S"),
    "dl05_prog_a": Entry("dl05_reprogram_pair/prog_a.S"),
    "dl05_prog_b": Entry("dl05_reprogram_pair/prog_b.S"),
}
DEMOS = {
    "bouncing_cube": Entry("bouncing_cube.S", 64, 8, 5),
    "teapot_fast": Entry("teapot_fast.S", 32, 8, 7),
    "teapot_live": Entry("teapot_live.S", 16, 8, 14),
    "life": Entry("life.S", 30, 6, 10),
    "teapot": Entry("teapot.S", 24, 6, 8),
}
ROMS = {**LADDER, "selftest": Entry("selftest.S"), **DEMOS}
