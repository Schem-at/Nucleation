"""The data-loop ladder dl01 to dl05: that its programs are right, and that they would notice a wrong computer."""

import os
import random
import re
import unittest
from unittest import mock

from rvkit import asm, emu, suite
from rvkit import platform as hw
from rvkit.emu import Fault, Gpu, Machine, decode
from rvkit.golden import Recorder, trace_text

M = 0xFFFFFFFF


def machine(name, kind=Machine, **kw):
    p = suite.ROMS[name].program()
    return kind(p.text, p.data, **kw)


def word(m, offset):
    return int.from_bytes(m.dmem[offset : offset + 4], "little")


def lit(frame):
    return {(x, y) for y in range(128) for x in range(128) if frame[y] >> x & 1}


def state(m):
    return m.x, m.dmem, m.gpu.frames, m.halted


class Ladder(unittest.TestCase):
    def test_values_in_comments(self):
        """`# 0123abcd` behind an instruction is what its last execution writes."""
        for name, least in (("dl01_alu_loop", 45), ("dl03_mem_bytes", 20), ("dl04_gpu_lines", 4)):
            program, wrote = suite.ROMS[name].program(), {}
            for pc, _, _, value, *_ in machine(name, Recorder, limit=1000).run().trace:
                wrote[pc] = value
            noted = [(pc, m.group(1)) for pc, _, text in program.listing if (m := re.search(r"# ([0-9a-f]{8})\b", text))]
            self.assertGreaterEqual(len(noted), least)
            for pc, value in noted:
                self.assertEqual(f"{wrote[pc]:08x}", value, f"{name} at {pc:#x}")

    def test_each_step_uses_only_what_it_introduces(self):
        alu = {*asm.R_OPS, *asm.I_OPS, *asm.SHIFTS}
        used = {n: {decode(w)[0] for w in suite.ROMS[n].program().text_words()} for n in suite.LADDER}
        self.assertEqual(used["dl01_alu_loop"], alu | {"ebreak"})
        self.assertLessEqual({*asm.BRANCHES, "jal", "jalr"}, used["dl02_branch_fib"])
        self.assertLessEqual({*asm.LOADS, *asm.STORES}, used["dl03_mem_bytes"])
        for name in ("dl01_alu_loop", "dl03_mem_bytes"):
            m = machine(name).run()
            self.assertEqual((m.gpu.counts.total(), m.gpu.back), (0, [0] * 128), name)

    def test_dirty_start(self):
        """Nothing but the PC needs a reset: garbage left in registers, DMEM and buffers changes no result."""
        rng = random.Random(5)
        for name in suite.LADDER:
            clean, wrote, stored = machine(name, Recorder, limit=1000).run(), set(), set()
            for _, _, rd, _, op, addr, data in clean.trace:
                wrote |= {rd} - {None}
                if data is not None and addr < hw.MMIO_BASE:
                    stored.add(addr - hw.DMEM_BASE & ~3)
            dirty = machine(name)
            dirty.x[1:] = [rng.getrandbits(32) for _ in range(31)]
            size = len(suite.ROMS[name].program().data)
            dirty.dmem[size:] = rng.randbytes(len(dirty.dmem) - size)
            dirty.gpu.back = [rng.getrandbits(128) for _ in range(128)]
            for reg in dirty.gpu.regs:
                dirty.gpu.store(reg, rng.getrandbits(1), 0)
            dirty.run()
            self.assertEqual([dirty.x[r] for r in wrote], [clean.x[r] for r in wrote], name)
            self.assertEqual([word(dirty, a) for a in stored], [word(clean, a) for a in stored], name)
            self.assertEqual(dirty.gpu.frames, clean.gpu.frames, name)

    def test_fits_a_cpu_with_64_words(self):
        """All but dl04 run on 64 words of IMEM and 64 of DMEM, and none has data to load."""
        for name in suite.LADDER:
            p = suite.ROMS[name].program()
            words = 128 if name == "dl04_gpu_lines" else 64
            self.assertEqual(p.data, b"", name)
            self.assertLessEqual(len(p.text), 4 * words, name)
            small = Machine(p.text, imem_size=4 * words, dmem_size=4 * 64).run(1000)  # faults beyond that
            full = machine(name).run()
            self.assertEqual((small.x, small.gpu.frames), (full.x, full.gpu.frames), name)
            self.assertEqual(small.dmem, full.dmem[: 4 * 64], name)

    def test_needs_no_graphics_unit_to_finish(self):
        """If nothing answers at the MMIO addresses, and loads there return 0, registers and DMEM still come out right."""

        class Absent(Gpu):
            def load(self, *_):
                return 0

            def store(self, *_):
                pass

        for name in set(suite.LADDER) - {"dl04_gpu_lines"}:
            bare, full = machine(name, gpu=Absent()).run(1000), machine(name).run()
            self.assertEqual((bare.x, bare.dmem, bare.halted), (full.x, full.dmem, "ebreak"), name)

    def test_any_graphics_speed_gives_the_same_trace(self):
        for name in suite.LADDER:
            fast = machine(name, Recorder, limit=5000).run()
            slow = machine(name, Recorder, limit=5000, gpu=Gpu(line_cycles=7, strobe_cycles=333)).run()
            self.assertEqual(trace_text(fast.trace), trace_text(slow.trace), name)
            self.assertEqual((fast.count, fast.count), (slow.count, fast.instret), name)
            self.assertEqual(state(fast), state(slow), name)


class Dl01(unittest.TestCase):
    def test_every_result_reaches_the_register_dump(self):
        want = machine("dl01_alu_loop").run().x
        length = len(suite.ROMS["dl01_alu_loop"].program().text_words())
        silent = []
        for k in range(length):
            m = machine("dl01_alu_loop")
            while m.halted is None:
                rd = m.fetch(m.pc)[1]
                m.step()
                if m.instret == k + 1 and rd:
                    m.x[rd] ^= M
            if m.x == want:
                silent.append(m.imem[4 * k : 4 * k + 4][::-1].hex())
        self.assertEqual(silent, ["00078013", "00100073"])  # addi x0, x15, 0 and ebreak

    def test_every_register_is_written(self):
        written = {d[1] for w in suite.ROMS["dl01_alu_loop"].program().text_words() if (d := decode(w))[0] != "ebreak"}
        self.assertEqual(written, set(range(32)))


class Dl02(unittest.TestCase):
    def test_results(self):
        m = machine("dl02_branch_fib").run()
        fib, check = [0, 1], 0
        while len(fib) < 12:
            fib.append(fib[-2] + fib[-1])
        for f in fib:
            check = check * 33 & M ^ f
        self.assertEqual([word(m, 16 + 4 * n) for n in range(12)], fib)
        # Not taken: beq, bne, blt, bge, bltu, bgeu for 5 and -5, then -5 and -5, then -5 and 5.
        self.assertEqual((word(m, 0), word(m, 4), m.x[9]), (check, 0b101001_011010_100110, word(m, 4)))
        dots = {(16 + f, 16 + 7 * n) for n, f in enumerate(fib)}
        self.assertEqual(lit(m.gpu.front), dots)


class Dl03(unittest.TestCase):
    def test_results(self):
        m = machine("dl03_mem_bytes").run()
        self.assertEqual([word(m, a) for a in (0, 8, 16, 0x1C)], [0x80FF7F01, 0x007F8001, 0x80FF0000, 1])
        for a in (4, 0x20, 0x40, 0x80, 0xFC):
            self.assertEqual(word(m, a), hw.DMEM_BASE + a)

    def test_notices_every_broken_address_line(self):
        for bit in range(2, 13):
            for stuck in (0, 1):

                class Broken(Machine):
                    def bent(self, a):
                        return (a | 1 << bit if stuck else a & ~(1 << bit)) if a >> 28 == 1 else a

                    def load(self, a, *rest):
                        return super().load(self.bent(a), *rest)

                    def store(self, a, *rest):
                        super().store(self.bent(a), *rest)

                if bit < 8:  # the first 64 words
                    self.assertEqual(machine("dl03_mem_bytes", Broken).run().x[17], 0, (bit, stuck))
                try:
                    failed = word(machine("selftest", Broken).run(5000), 0)
                except Fault:
                    failed = True  # a crash shows no check mark either
                self.assertTrue(failed, (bit, stuck))


class Dl04(unittest.TestCase):
    def test_under_80_instructions_and_all_octants(self):
        m = machine("dl04_gpu_lines", Recorder, limit=100).run()
        self.assertLess(m.count, 80)
        ends = [
            (data >> 16 & 127, data >> 24) for *_, addr, data in m.trace
            if addr == hw.MMIO_BASE + hw.FB_LINE_PACKED and data is not None
        ]  # fmt: skip
        octants = {(x > 64, y > 64, abs(x - 64) > abs(y - 64)) for x, y in ends}
        self.assertEqual((len(ends), len(octants)), (8, 8))
        want = {p for end in ends for p in hw.line_points(64, 64, *end)}
        self.assertEqual(lit(m.gpu.front), want | {(12, 33)})
        touched = {addr - hw.MMIO_BASE for *_, addr, _ in m.trace if addr is not None}
        self.assertLessEqual({hw.FB_CMD, hw.FB_COLOR, hw.FB_PLOT_PACKED, hw.TRIG_ANGLE, hw.TRIG_SIN, hw.TRIG_COS,
                              hw.MUL_A, hw.MUL_B, hw.MUL_Q8}, touched)  # fmt: skip


class Dl05(unittest.TestCase):
    def test_pair(self):
        a, b = machine("dl05_prog_a").run(), machine("dl05_prog_b").run()
        self.assertEqual((a.x[10], b.x[10]), (0xA, 0xB))
        self.assertEqual(lit(a.gpu.front), {(i, i) for i in range(128)} | {(127 - i, i) for i in range(128)})
        side = range(32, 96)
        self.assertEqual(lit(b.gpu.front), {(x, y) for x in side for y in side if {x, y} & {32, 95}})
        for m in (a, b):
            self.assertFalse(any(m.dmem))
        # tests/test_flash.py checks that only IMEM bulbs change between the two.


class BrokenHardware(unittest.TestCase):
    def test_the_first_three_steps_notice_each_broken_instruction(self):
        """Every instruction is made to behave as each other one of its format, as in SelfTest."""
        names = ("dl01_alu_loop", "dl02_branch_fib", "dl03_mem_bytes")
        roms = [suite.ROMS[n].program() for n in names]
        want = [state(Machine(p.text, p.data).run()) for p in roms]
        shifts = {*asm.SHIFTS}
        groups = [{*asm.R_OPS}, {*asm.I_OPS} | shifts, {*asm.LOADS}, {*asm.STORES}, {*asm.BRANCHES}, {"jal", "jalr"}]
        real, missed = emu.decode, []
        for good, bad in ((g, b) for group in groups for g in group for b in group if g != b):

            def wrong(w, pc=None):
                name, rd, rs1, rs2, imm = real(w, pc)
                if name != good:
                    return name, rd, rs1, rs2, imm
                return bad, rd, rs1, rs2, imm & 31 if bad in shifts else imm

            def noticed(p, w):
                try:
                    return state(Machine(p.text, p.data).run(3000)) != w
                except Fault:
                    return True

            with mock.patch.object(emu, "decode", wrong):
                if not any(noticed(p, w) for p, w in zip(roms, want)):
                    missed.append(f"{good} as {bad}")
        self.assertEqual(missed, [])


class Files(unittest.TestCase):
    def test_every_program_is_in_the_suite(self):
        found = set()
        for folder, _, files in os.walk(os.path.join(suite.ROOT, "programs")):
            found |= {os.path.normpath(os.path.join(folder, f)) for f in files if f.endswith(".S")}
        listed = {os.path.normpath(os.path.join(suite.ROOT, "programs", e.source)) for e in suite.ROMS.values()}
        self.assertEqual(found, listed)


if __name__ == "__main__":
    unittest.main()
