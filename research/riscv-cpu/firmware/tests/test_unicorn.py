"""Differential tests against Unicorn (QEMU's RISC-V core). Skipped unless `unicorn` is installed."""

import random
import unittest

from rvkit import asm, suite
from rvkit import platform as hw
from rvkit.asm import encode
from rvkit.emu import Gpu, Machine

try:
    import unicorn
    from unicorn import riscv_const as rv
except ImportError:
    unicorn = None


@unittest.skipUnless(unicorn, "unicorn is not installed")
class Differential(unittest.TestCase):
    def machine(self, text, data, gpu=None):
        uc = unicorn.Uc(unicorn.UC_ARCH_RISCV, unicorn.UC_MODE_RISCV32)
        uc.mem_map(hw.IMEM_BASE, 0x1000 * (len(text) // 0x1000 + 1), unicorn.UC_PROT_ALL)
        uc.mem_write(hw.IMEM_BASE, text)
        uc.mem_map(hw.DMEM_BASE, hw.DMEM_SIZE)
        uc.mem_write(hw.DMEM_BASE, data)
        if gpu:
            uc.mmio_map(
                hw.MMIO_BASE, 0x1000,
                lambda u, off, size, _: gpu.load(off, 0), None,
                lambda u, off, size, v, _: gpu.store(off, v & 0xFFFFFFFF, 1 << 60), None,
            )  # fmt: skip
        return uc

    def test_random_programs(self):
        """Straight-line code over every ALU and memory instruction, with random registers."""
        rng = random.Random(7)
        for trial in range(40):
            code, base = [], 31  # x31 stays pointed at the middle of the data
            for _ in range(200):
                op = rng.choice([*asm.R_OPS, *asm.I_OPS, *asm.SHIFTS, *asm.LOADS, *asm.STORES, "lui", "auipc"])
                rd, a, b = rng.randrange(31), rng.randrange(31), rng.randrange(31)
                if op in asm.R_OPS:
                    code.append(encode(op, (rd, a, b)))
                elif op in asm.I_OPS:
                    code.append(encode(op, (rd, a, rng.randrange(-2048, 2048))))
                elif op in asm.SHIFTS:
                    code.append(encode(op, (rd, a, rng.randrange(32))))
                elif op in ("lui", "auipc"):
                    code.append(encode(op, (rd, rng.randrange(1 << 20))))
                else:
                    size = {"b": 1, "h": 2, "w": 4}[op[1]]
                    code.append(encode(op, (rd, rng.randrange(-256, 256) * size, base)))
            text = b"".join(w.to_bytes(4, "little") for w in code)
            data = rng.randbytes(2048)
            regs = [0, *(rng.getrandbits(32) for _ in range(30)), hw.DMEM_BASE + 1024]
            ours = Machine(text + (0x73).to_bytes(4, "little"), data)
            ours.x[:] = regs
            ours.run(1000)
            uc = self.machine(text, data)
            for i, v in enumerate(regs):
                uc.reg_write(rv.UC_RISCV_REG_X0 + i, v)
            uc.emu_start(hw.IMEM_BASE, len(text))
            self.assertEqual(ours.x, [uc.reg_read(rv.UC_RISCV_REG_X0 + i) & 0xFFFFFFFF for i in range(32)], trial)
            self.assertEqual(ours.dmem, uc.mem_read(hw.DMEM_BASE, hw.DMEM_SIZE), trial)

    def test_every_rom_gives_the_same_result(self):
        for name, entry in suite.ROMS.items():
            if name == "selftest":  # needs the instruction counter, which this setup lacks
                continue
            p = entry.program()
            ours = Machine(p.text, p.data).run(frames=entry.frames)
            gpu = Gpu()
            uc = self.machine(p.text, p.data, gpu)
            store = gpu.store

            def watch(off, v, now):
                store(off, v, now)
                gpu.busy_until = 0
                if len(gpu.frames) == entry.frames:
                    uc.emu_stop()

            gpu.store = watch
            uc.emu_start(hw.IMEM_BASE, ours.pc if ours.halted else 0xFFFFFFF0)
            self.assertEqual(gpu.frames, ours.gpu.frames, name)
            self.assertEqual(gpu.regs, ours.gpu.regs, name)
            self.assertEqual(ours.dmem, uc.mem_read(hw.DMEM_BASE, hw.DMEM_SIZE), name)
            if ours.halted:
                self.assertEqual(ours.x, [uc.reg_read(rv.UC_RISCV_REG_X0 + i) & 0xFFFFFFFF for i in range(32)], name)


if __name__ == "__main__":
    unittest.main()
