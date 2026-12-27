"""Golden references: what a correct computer shows and holds after running a ROM.

DATALOOP_TEST_PLAN.md describes the files for whoever compares hardware with
them. All of them describe a machine whose graphics unit is never busy. A real
one is, and then programs poll FB_STATUS more often. `Recorder` drops such
repeated polls, so its trace does not depend on the speed of the graphics unit.
"""

import hashlib
import json

from . import platform as hw
from .emu import Machine

TRACE_HEADER = "# pc insn rd value op address data\n"


def pbm(frame):
    """A frame as a binary PBM: `P4`, the size, then 16 bytes per row, leftmost pixel in bit 7, 1 = lit."""
    return b"P4\n%d %d\n" % (hw.SCREEN_W, hw.SCREEN_H) + packed(frame)


def packed(frame):
    return b"".join(int(f"{row:0128b}"[::-1], 2).to_bytes(16, "big") for row in frame)


def fnv1a64(blob):
    h = 0xCBF29CE484222325
    for b in blob:
        h = (h ^ b) * 0x100000001B3 & 0xFFFFFFFFFFFFFFFF
    return h


def hashes(frame):
    blob = packed(frame)
    return {"sha256": hashlib.sha256(blob).hexdigest(), "fnv1a64": f"{fnv1a64(blob):016x}"}


def hex32(values):
    return " ".join(f"{v:08x}" for v in values)


class Recorder(Machine):
    """A machine that keeps a trace of the first `limit` instructions, without repeated polls,
    and the registers at every swap."""

    def __init__(self, *args, limit=0, **kw):
        super().__init__(*args, **kw)
        self.limit = limit
        self.trace = []  # (pc, insn, rd, value, op, address, data), None where absent
        self.skipping = None  # address of the poll that found the graphics unit busy
        self.count = 0  # instructions, without repeated polls
        self.access = None
        self.at_swap = []  # (count, registers) right after each swap
        self.dmem_top = 0  # bytes of DMEM up to the highest one accessed

    def load(self, addr, size, signed=False):
        v = super().load(addr, size, signed)
        self.reach(addr + size)
        self.access = addr, None
        return v

    def store(self, addr, size, v):
        super().store(addr, size, v)
        self.reach(addr + size)
        self.access = addr, v & (1 << 8 * size) - 1

    def reach(self, end):
        if hw.DMEM_BASE < end <= hw.DMEM_BASE + hw.DMEM_SIZE:
            self.dmem_top = max(self.dmem_top, end - hw.DMEM_BASE)

    def step(self):
        pc, shown = self.pc, len(self.gpu.frames)
        if pc == self.skipping:
            self.skipping = None
        self.access = None
        super().step()
        op, rd = self.decoded[pc][:2]
        addr, data = self.access or (None, None)
        if addr == hw.MMIO_BASE + hw.FB_STATUS and self.gpu.busy_until > self.cycles - self.cpi["load"]:
            self.skipping = pc
        if self.skipping is None:
            if self.count < self.limit:
                insn = int.from_bytes(self.imem[pc : pc + 4], "little")
                value = self.x[rd] if rd else None
                self.trace.append((pc, insn, rd or None, value, op if self.access else None, addr, data))
            self.count += 1
        if len(self.gpu.frames) > shown:
            self.at_swap.append((self.count, self.x[:]))


def trace_text(trace):
    def fields(pc, insn, rd, value, op, addr, data):
        yield from (f"{pc:08x}", f"{insn:08x}")
        yield "-" if rd is None else f"x{rd}"
        yield "-" if value is None else f"{value:08x}"
        yield op or "-"
        yield from ("-" if v is None else f"{v:08x}" for v in (addr, data))

    return TRACE_HEADER + "".join(" ".join(fields(*t)) + "\n" for t in trace)


def record(name, program, frames=None, limit=1 << 62):
    """Run a program; return its golden files as {file name: bytes}, and its frames.

    It runs until it halts, or right up to the `frames`-th swap."""
    m = Recorder(program.text, program.data, limit=limit)
    m.run(frames=frames)
    before = program.data + bytes(hw.DMEM_SIZE - len(program.data))
    changed = {
        f"{hw.DMEM_BASE + i:08x}": m.dmem[i : i + 4][::-1].hex()
        for i in range(0, hw.DMEM_SIZE, 4) if m.dmem[i : i + 4] != before[i : i + 4]
    }  # fmt: skip
    shown = []
    for frame, (count, regs) in zip(m.gpu.frames, m.at_swap):
        lit = sum(row.bit_count() for row in frame)
        shown.append({"instructions": count, "lit": lit, **hashes(frame), "registers": hex32(regs)})
    info = {
        "format": "rv32ig-golden/1",
        "name": name,
        "imem_sha256": hashlib.sha256(program.text).hexdigest(),
        "dmem_sha256": hashlib.sha256(program.data + b"\0" * (-len(program.data) % 4)).hexdigest(),
        "stop": m.halted or f"frame {frames}",
        "instructions": m.count,
        "traced": len(m.trace),
        "pc": f"{m.pc:08x}",
        "registers": hex32(m.x),
        "dmem_after_sha256": hashlib.sha256(m.dmem).hexdigest(),
        "dmem_words_used": m.dmem_top + 3 >> 2,
        "dmem_changed": changed,
        "mmio": {n: f"{m.gpu.regs[getattr(hw, n)] & 0xFFFFFFFF:08x}" for n in (
            "FB_X0", "FB_Y0", "FB_X1", "FB_Y1", "FB_COLOR", "TRIG_ANGLE", "MUL_A", "MUL_B")},
        "graphics": dict(sorted(m.gpu.counts.items())),
        "screen": hashes(m.gpu.front),
        "frames": shown,
    }  # fmt: skip
    out = {f"{name}.json": (json.dumps(info, indent=1) + "\n").encode(), f"{name}.trace": trace_text(m.trace).encode()}
    for i, frame in enumerate(m.gpu.frames):
        out[f"{name}/frame_{i:02}.pbm"] = pbm(frame)
    return out, m.gpu.frames
