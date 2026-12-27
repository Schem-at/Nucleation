import os
import random
import unittest
from unittest import mock

from rvkit import asm, emu, platform as hw
from rvkit.asm import assemble, assemble_file
from rvkit.emu import Fault, Gpu, Machine, sx

PROGRAMS = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "programs")
M = 0xFFFFFFFF
EDGES = [0, 1, 2, 31, 32, 0x7FF, 0x800, 0x7FFFFFFF, 0x80000000, 0x80000001, 0xFFFFF800, 0xFFFFFFFE, M]

# What the RISC-V manual says each operation computes, on unsigned 32-bit inputs.
ALU = {
    "add": lambda a, b: a + b, "sub": lambda a, b: a - b, "and": lambda a, b: a & b,
    "or": lambda a, b: a | b, "xor": lambda a, b: a ^ b, "sll": lambda a, b: a * 2 ** (b % 32),
    "srl": lambda a, b: a // 2 ** (b % 32), "sra": lambda a, b: sx(a, 32) // 2 ** (b % 32),
    "slt": lambda a, b: sx(a, 32) < sx(b, 32), "sltu": lambda a, b: a < b,
}  # fmt: skip
TAKEN = {
    "beq": lambda a, b: a == b, "bne": lambda a, b: a != b, "bltu": lambda a, b: a < b, "bgeu": lambda a, b: a >= b,
    "blt": lambda a, b: sx(a, 32) < sx(b, 32), "bge": lambda a, b: sx(a, 32) >= sx(b, 32),
}  # fmt: skip


def run(text, regs=None, data=b"", **kw):
    p = assemble(text, PROGRAMS)
    m = Machine(p.text, p.data or data, **kw)
    for r, v in (regs or {}).items():
        m.x[r] = v
    return m.run(100_000)


def pairs(seed):
    rng = random.Random(seed)
    yield from ((a, b) for a in EDGES for b in EDGES)
    yield from ((rng.getrandbits(32), rng.getrandbits(32)) for _ in range(100))


class Instructions(unittest.TestCase):
    def each_pair(self, body):
        """One machine per instruction, re-run for each operand pair."""
        p = assemble(body + "\necall")
        for a, b in pairs(body):
            m = Machine(p.text)
            m.x[5], m.x[6] = a, b
            yield a, b, m.run(10)

    def test_register_alu(self):
        for op, want in ALU.items():
            for a, b, m in self.each_pair(f"{op} x7, x5, x6"):
                self.assertEqual(m.x[7], int(want(a, b)) & M, (op, a, b))

    def test_immediate_alu(self):
        rng = random.Random(1)
        for op in ("add", "and", "or", "xor", "slt", "sltu", "sll", "srl", "sra"):
            name = {"sltu": "sltiu"}.get(op, op + "i")
            shift = op in ("sll", "srl", "sra")
            for imm in [0, 1, 31, *([] if shift else [-1, -2048, 2047]), *(rng.randrange(32) for _ in range(4))]:
                p = assemble(f"{name} x7, x5, {imm}\necall")
                for a in EDGES:
                    m = Machine(p.text)
                    m.x[5] = a
                    self.assertEqual(m.run(10).x[7], int(ALU[op](a, imm & M)) & M, (name, a, imm))

    def test_branches(self):
        for op, want in TAKEN.items():
            for a, b, m in self.each_pair(f"li x7, 1\n{op} x5, x6, 1f\nli x7, 0\n1:"):
                self.assertEqual(m.x[7], int(want(a, b)), (op, a, b))

    def test_loads_and_stores(self):
        data = bytes([0x80, 0x7F, 0xFF, 0x01, 0xAA, 0xBB, 0xCC, 0xDD])
        for op, size, signed in (("lb", 1, 1), ("lbu", 1, 0), ("lh", 2, 1), ("lhu", 2, 0), ("lw", 4, 0)):
            for at in range(0, 8, size):
                m = run(f"li x5, DMEM_BASE + 8\n{op} x7, {at - 8}(x5)\necall".replace("DMEM_BASE", "0x10000000"), data=data)
                self.assertEqual(m.x[7], int.from_bytes(data[at : at + size], "little", signed=bool(signed)) & M)
        for op, size in (("sb", 1), ("sh", 2), ("sw", 4)):
            for at in range(0, 8, size):
                m = run(f"li x5, 0x10000000\nli x6, 0x89ABCDEF\n{op} x6, {at}(x5)\necall", data=data)
                want = bytearray(data)
                want[at : at + size] = (0x89ABCDEF).to_bytes(4, "little")[:size]
                self.assertEqual(m.dmem[:8], want, (op, at))

    def test_imem_reads_as_data(self):
        m = run("lw x5, 0(x0)\nlbu x6, 3(x0)\nlw x7, 1024(x0)\necall")
        self.assertEqual(m.x[5:8], [0x00002283, 0, 0])

    def test_jumps_and_upper_immediates(self):
        m = run("nop\njal x5, 1f\nebreak\n1: auipc x6, 0xFFFFF\nla x7, 2f + 1\njalr x7, 0(x7)\nebreak\n2: lui x8, 0x80000\necall")
        self.assertEqual((m.halted, m.x[5], m.x[6], m.x[7], m.x[8]), ("ecall", 8, 0xFFFFF00C, 28, 0x80000000))

    def test_x0_stays_zero(self):
        self.assertEqual(run("li x5, 7\naddi x0, x5, 1\njal x0, .+4\nlw x0, 0(x6)\necall", {6: hw.DMEM_BASE}).x[0], 0)

    def test_undefined_behaviour_faults(self):
        for text, message in {
            "lw x5, 1(x6)": "misaligned", "lh x5, 1(x6)": "misaligned", "sw x5, 2(x6)": "misaligned",
            "li x7, 0x2000\nlw x5, 0(x7)": "unmapped", "sw x5, 0(x0)": "read-only", "lw x5, -4(x6)": "unmapped",
            "nop": "outside the program", "jr x6": "outside the program", "jalr x0, 2(x0)": "misaligned address",
            ".word 0": "illegal", ".word 0xFFFFFFFF": "illegal", ".word 0x02000033": "illegal",
        }.items():  # fmt: skip
            with self.assertRaises(Fault, msg=text) as e:
                run(text, {6: hw.DMEM_BASE})
            self.assertIn(message, str(e.exception), text)

    def test_deep_recursion_uses_and_restores_the_stack(self):
        m = run("""
            .include "platform.inc"
            li sp, STACK_TOP
            li a0, 100
            call sum
            ecall
sum:        beqz a0, 1f
            addi sp, sp, -8
            sw ra, 0(sp)
            sw a0, 4(sp)
            addi a0, a0, -1
            call sum
            lw t0, 4(sp)
            lw ra, 0(sp)
            addi sp, sp, 8
            add a0, a0, t0
1:          ret""")
        self.assertEqual((m.x[10], m.x[2]), (5050, hw.DMEM_BASE + hw.DMEM_SIZE))
        self.assertEqual(m.min_sp, hw.DMEM_BASE + hw.DMEM_SIZE - 800)


class Graphics(unittest.TestCase):
    HEAD = '.include "platform.inc"\nli s0, MMIO_BASE\nFRAME_BEGIN s0, t0\n'
    TAIL = "\nFRAME_END s0, t0\necall"

    def draw(self, body, **kw):
        return run(self.HEAD + body + self.TAIL, **kw).gpu

    @staticmethod
    def pixels(frame):
        return {(x, y) for y in range(128) for x in range(128) if frame[y] >> x & 1}

    def registers(self, *writes, read):
        """Write (register, value) pairs, then read one register."""
        gpu = Gpu()
        for off, v in writes:
            gpu.store(off, v & M, 0)
        return gpu.load(read, 0)

    def test_plot(self):
        g = self.draw("li t1, 5 | 9 << 8 | 1 << 16\nsw t1, FB_PLOT_PACKED(s0)\nli t1, 127\nsw t1, FB_X0(s0)\n"
                      "sw t1, FB_Y0(s0)\nli t1, CMD_PLOT\nsw t1, FB_CMD(s0)")  # fmt: skip
        self.assertEqual(self.pixels(g.front), {(5, 9), (127, 127)})

    def test_colour_0_erases(self):
        g = self.draw("li t1, 5 | 9 << 16 | 0 << 8\nsw t1, FB_LINE_PACKED(s0)\nli t1, 7\nsw t1, FB_PLOT_PACKED(s0)")
        self.assertEqual(self.pixels(g.front), {(5, 0), (6, 0), (8, 0), (9, 0)})

    def test_clear(self):
        gpu = Gpu()
        gpu.store(hw.FB_LINE_PACKED, 0x7F7F0000, 0)
        with self.assertRaises(Fault):  # FB_COLOR is 1 after reset, and the hardware cannot fill with it
            gpu.store(hw.FB_CMD, hw.CMD_CLEAR, 0)
        gpu.store(hw.FB_COLOR, 0, 0)
        gpu.store(hw.FB_CMD, hw.CMD_CLEAR, 0)
        self.assertEqual(gpu.back, [0] * 128)

    def test_swap_copies(self):
        g = self.draw("li t1, 1 << 16\nsw t1, FB_PLOT_PACKED(s0)\nli t1, CMD_SWAP\nsw t1, FB_CMD(s0)")
        self.assertEqual(self.pixels(g.frames[1]), {(0, 0)})  # still there after the first swap

    def test_coordinates_have_7_bits(self):
        def line(*ends):
            gpu = Gpu()
            for off, v in zip((hw.FB_X0, hw.FB_Y0, hw.FB_X1, hw.FB_Y1, hw.FB_CMD), (*ends, hw.CMD_LINE)):
                gpu.store(off, v & M, 0)
            return self.pixels(gpu.back)

        self.assertEqual(line(0, 127, 127, 0), {(i, 127 - i) for i in range(128)})
        for ends in ((-1, 0, 5, 5), (0, 128, 5, 5), (0, 0, 128, 5), (0, 0, 5, -1)):
            with self.assertRaises(Fault):
                line(*ends)

    def test_status_and_counters(self):
        self.assertEqual(self.registers(read=hw.FB_STATUS), 0x01808000)
        swap = (hw.FB_CMD, hw.CMD_SWAP)
        self.assertEqual(self.registers(swap, read=hw.FB_STATUS), 0x01808002)
        self.assertEqual(self.registers(swap, swap, read=hw.FB_STATUS), 0x01808000)
        self.assertEqual(self.registers(swap, swap, read=hw.FRAME_COUNT), 2)

    def test_sine_and_multiplier(self):
        for a, s, c in ((0, 0, 256), (64, 256, 0), (128, 0, -256), (192, -256, 0), (32 + 256, 181, 181)):
            turn = (hw.TRIG_ANGLE, a)
            self.assertEqual(self.registers(turn, read=hw.TRIG_SIN), s & M)
            self.assertEqual(self.registers(turn, read=hw.TRIG_COS), c & M)
            self.assertEqual(self.registers(turn, read=hw.TRIG_SINCOS), (c & 0xFFFF) << 16 | s & 0xFFFF)
        rng = random.Random(3)
        edges = [-0x8000, -0x7FFF, -256, -1, 0, 1, 255, 256, 0x7FFF]
        tried = [(a, b) for a in edges for b in edges]
        tried += [(rng.randrange(-0x8000, 0x8000), rng.randrange(-300, 300)) for _ in range(200)]
        for a, b in tried:
            write = (hw.MUL_A, a), (hw.MUL_B, b)
            for reg, want in ((hw.MUL_LO, a * b), (hw.MUL_Q8, a * b // 256)):
                if -0x8000 <= want < 0x8000:
                    self.assertEqual(self.registers(*write, read=reg), want & M)
                else:
                    with self.assertRaises(Fault):
                        self.registers(*write, read=reg)

    def test_multiplier_takes_16_bits_and_starts_with_its_second_operand(self):
        for reg in (hw.MUL_A, hw.MUL_B):
            for v in (0x8000, 0xFFFF, -0x8001, 1 << 16):
                with self.assertRaises(Fault, msg=v):
                    self.registers((reg, v), read=hw.FB_STATUS)
        with self.assertRaises(Fault):
            self.registers((hw.MUL_B, 3), (hw.MUL_A, 256), read=hw.MUL_Q8)
        self.assertEqual(self.registers((hw.MUL_A, 256), (hw.MUL_B, 3), (hw.MUL_B, 5), read=hw.MUL_Q8), 5)

    def test_line_shape(self):
        rng = random.Random(4)
        for _ in range(500):
            x0, y0, x1, y1 = (rng.randrange(128) for _ in range(4))
            pts = hw.line_points(x0, y0, x1, y1)
            self.assertEqual((pts[0], pts[-1]), ((x0, y0), (x1, y1)))
            dx, dy = x1 - x0, y1 - y0
            n = max(abs(dx), abs(dy))
            self.assertEqual(len(pts), n + 1)
            for a, b in zip(pts, pts[1:]):
                self.assertEqual(max(abs(a[0] - b[0]), abs(a[1] - b[1])), 1)
            for x, y in pts:  # distance along the minor axis is at most half a pixel
                self.assertLessEqual(2 * abs((x - x0) * dy - (y - y0) * dx), n)

    def test_the_line_unit_of_the_hardware_draws_the_same_pixels(self):
        """components/gpu steps with an unsigned remainder instead of SPEC.md's signed error. Every line there is."""

        def hardware(dx, dy):
            major, minor, x, y = max(dx, dy), min(dx, dy), 0, 0
            rest = major // 2
            yield x, y
            for _ in range(major):
                rest += minor
                diagonal = rest >= major
                rest -= major * diagonal
                x += dx >= dy or diagonal
                y += dx < dy or diagonal
                yield x, y

        for dx in range(128):
            for dy in range(128):
                points = list(hardware(dx, dy))
                for sx_, sy in ((1, 1), (1, -1), (-1, 1), (-1, -1)):
                    self.assertEqual(hw.line_points(0, 0, sx_ * dx, sy * dy), [(sx_ * x, sy * y) for x, y in points])

    def test_line_command(self):
        g = self.draw("li t1, 3 | 4 << 8 | 10 << 16 | 120 << 24\nsw t1, FB_LINE_PACKED(s0)")
        self.assertEqual(self.pixels(g.front), set(hw.line_points(3, 4, 10, 120)))

    def test_misuse_faults(self):
        for body, message in {
            "sw x0, FB_LINE_PACKED(s0)\nsw x0, FB_LINE_PACKED(s0)": "BUSY", "lw t1, FB_CMD(s0)": "not readable",
            "sw x0, FB_STATUS(s0)": "not writable", "sb x0, FB_COLOR(s0)": "word access",
            "li t1, 128\nsw t1, FB_PLOT_PACKED(s0)": "unused bits", "li t1, -1\nsw t1, FB_LINE_PACKED(s0)": "unused",
            "sw x0, 0x4C(s0)": "not writable",
        }.items():  # fmt: skip
            with self.assertRaises(Fault, msg=body) as e:
                self.draw(body, gpu=Gpu(line_cycles=50))
            self.assertIn(message, str(e.exception), body)


class SelfTest(unittest.TestCase):
    """The hardware self-test ROM passes here, and notices every broken instruction."""

    @classmethod
    def setUpClass(cls):
        cls.rom = assemble_file(os.path.join(PROGRAMS, "selftest.S"))

    def result(self):
        m = Machine(self.rom.text, self.rom.data).run(5_000)
        return int.from_bytes(m.dmem[:4], "little"), m

    def test_passes(self):
        result, m = self.result()
        self.assertEqual((result, m.halted, len(m.gpu.frames)), (0, "ebreak", 1))

    def test_detects_each_broken_instruction(self):
        # Every instruction is made to behave as each other one of its format.
        shifts, upper = {"slli", "srli", "srai"}, {"lui", "auipc"}
        jumps = {"jal", "jalr", "fence"}
        groups = [
            set(emu.R_FORMAT.values()), set(emu.I_FORMAT.values()) | shifts, set(emu.LOADS.values()),
            set(emu.STORES.values()), set(emu.BRANCHES.values()), upper, jumps,
        ]  # fmt: skip
        self.assertEqual(set().union(*groups) | {"ecall", "ebreak"}, asm.MNEMONICS)
        real = emu.decode
        missed = []
        for good, bad in ((g, b) for group in groups for g in group for b in group if g not in (b, "fence")):

            def wrong(w, pc=None):
                name, rd, rs1, rs2, imm = real(w, pc)
                if name != good:
                    return name, rd, rs1, rs2, imm
                return bad, rd, rs1, rs2, imm & 31 if bad in shifts else imm

            with mock.patch.object(emu, "decode", wrong):
                try:
                    result, m = self.result()
                    noticed = result != 0 or not m.gpu.frames
                except Fault:
                    noticed = True  # a hang or crash is also visible: no check mark appears
            if not noticed:
                missed.append(f"{good} as {bad}")
        self.assertEqual(missed, [])


if __name__ == "__main__":
    unittest.main()
