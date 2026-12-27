"""Reference RV32I emulator with the graphics MMIO device.

Follows the contract of rvkit/platform.py, but is stricter: where the hardware quietly tolerates something
that can only be a mistake (a store to IMEM, an unmapped or misaligned access,
an illegal instruction, unused register bits) this raises a `Fault`. The same goes
for what the graphics unit in ../components/gpu cannot do: a clear to lit, a
coordinate outside the screen, a product beyond 16 bits.
"""

from collections import Counter

from . import platform as hw

MASK = 0xFFFFFFFF


class Fault(Exception):
    def __init__(self, reason, pc=None):
        super().__init__(reason if pc is None else f"pc={pc:#010x}: {reason}")
        self.reason, self.pc = reason, pc


def sx(v, bits):
    """The low `bits` bits of v as a signed number."""
    v &= (1 << bits) - 1
    return v - (1 << bits) if v >> bits - 1 else v


class Gpu:
    """Double-buffered 1-bit screen, sine table and multiplier (riscv-teapot/SPEC.md section 4).

    A buffer is a list of 128 row integers, bit x = column x. `line_cycles` is
    the time per line pixel and `strobe_cycles` the time for a clear or swap. At
    the default of 0 the device is never busy, like the golden RTL model.
    Touching the drawing registers while busy is a fault, which proves programs
    poll FB_STATUS instead of depending on a particular speed.
    """

    PLAIN = (hw.FB_X0, hw.FB_Y0, hw.FB_X1, hw.FB_Y1, hw.FB_COLOR, hw.TRIG_ANGLE, hw.MUL_A, hw.MUL_B)
    SINE = [hw.sine(a) for a in range(256)]

    def __init__(self, line_cycles=0, strobe_cycles=0):
        self.started = True  # whether the multiplier has seen the latest operands
        self.line_cycles, self.strobe_cycles = line_cycles, strobe_cycles
        self.back = [0] * hw.SCREEN_H
        self.front = [0] * hw.SCREEN_H
        self.frames = []  # every front buffer shown so far
        self.regs = dict.fromkeys(self.PLAIN, 0)
        self.regs[hw.FB_COLOR] = 1
        self.busy_until = 0
        self.counts = Counter()

    def load(self, off, now, instret=0):
        r = self.regs
        if off in r:
            return r[off] & MASK
        if off == hw.FB_STATUS:
            return 1 << 24 | hw.SCREEN_H << 16 | hw.SCREEN_W << 8 | (len(self.frames) & 1) << 1 | (now < self.busy_until)
        if off == hw.TRIG_SIN:
            return self.SINE[r[hw.TRIG_ANGLE]] & MASK
        if off == hw.TRIG_COS:
            return self.SINE[r[hw.TRIG_ANGLE] + 64 & 255] & MASK
        if off == hw.TRIG_SINCOS:
            a = r[hw.TRIG_ANGLE]
            return (self.SINE[a + 64 & 255] & 0xFFFF) << 16 | self.SINE[a] & 0xFFFF
        if off in (hw.MUL_LO, hw.MUL_Q8):
            if not self.started:
                raise Fault("product read after MUL_A was written, but not MUL_B, which starts the multiplier")
            v = r[hw.MUL_A] * r[hw.MUL_B] >> (8 if off == hw.MUL_Q8 else 0)
            if v != sx(v, 16):
                raise Fault(f"{'MUL_Q8' if off == hw.MUL_Q8 else 'MUL_LO'} is {v}, which does not fit in 16 bits")
            return v & MASK
        if off == hw.CYCLE_LO:
            return instret & MASK
        if off == hw.FRAME_COUNT:
            return len(self.frames) & MASK
        raise Fault(f"load from MMIO offset {off:#x}, which is not readable")

    def store(self, off, v, now):
        r = self.regs
        if off in (hw.MUL_A, hw.MUL_B):
            if sx(v, 32) != sx(v, 16):
                raise Fault(f"multiplier operand {sx(v, 32)} does not fit in 16 bits")
            r[off] = sx(v, 16)
            self.started = off == hw.MUL_B
            self.counts["product"] += self.started
            return
        if off == hw.TRIG_ANGLE:
            r[off] = v & 255
            self.counts["angle"] += 1
            return
        if off not in (*self.PLAIN, hw.FB_CMD, hw.FB_PLOT_PACKED, hw.FB_LINE_PACKED):
            raise Fault(f"store to MMIO offset {off:#x}, which is not writable")
        if now < self.busy_until:
            raise Fault("drawing register written while FB_STATUS.BUSY is set")
        unused = {hw.FB_CMD: ~0xF, hw.FB_COLOR: ~1, hw.FB_PLOT_PACKED: ~0x17F7F, hw.FB_LINE_PACKED: ~0x7F7F7F7F}
        if v & unused.get(off, 0):
            raise Fault(f"value {v:#x} sets unused bits of MMIO offset {off:#x}")
        if off == hw.FB_CMD:
            self.command(v, now)
        elif off == hw.FB_PLOT_PACKED:
            r[hw.FB_X0], r[hw.FB_Y0], r[hw.FB_COLOR] = v & 0x7F, v >> 8 & 0x7F, v >> 16
            self.command(hw.CMD_PLOT, now)
        elif off == hw.FB_LINE_PACKED:
            r[hw.FB_X0], r[hw.FB_Y0], r[hw.FB_X1], r[hw.FB_Y1] = v & 0x7F, v >> 8 & 0x7F, v >> 16 & 0x7F, v >> 24
            self.command(hw.CMD_LINE, now)
        else:
            r[off] = sx(v, 32)

    def command(self, bits, now):
        r = self.regs
        x, y, color = r[hw.FB_X0], r[hw.FB_Y0], r[hw.FB_COLOR]
        busy = 0
        if bits & hw.CMD_CLEAR:
            if color:
                raise Fault("clear while FB_COLOR is 1, but the hardware clears to dark")
            self.back = [0] * hw.SCREEN_H
            self.counts["clear"] += 1
            busy += self.strobe_cycles
        if bits & hw.CMD_SWAP:
            self.front = self.back[:]
            self.frames.append(self.front)
            self.counts["swap"] += 1
            busy += self.strobe_cycles
        ends = [x, y] if bits & hw.CMD_PLOT else []
        if bits & hw.CMD_LINE:
            ends += [x, y, r[hw.FB_X1], r[hw.FB_Y1]]
        if any(not 0 <= v < 128 for v in ends):
            raise Fault(f"drawing at {ends}, but coordinates have 7 bits")
        if bits & hw.CMD_PLOT:
            self.span(x, x, y, color)
            self.counts["plot"] += 1
        if bits & hw.CMD_LINE:
            x1, y1 = r[hw.FB_X1], r[hw.FB_Y1]
            if y == y1:
                self.span(min(x, x1), max(x, x1), y, color)
                length = abs(x1 - x) + 1
            else:
                points = hw.line_points(x, y, x1, y1)
                for px, py in points:
                    self.span(px, px, py, color)
                length = len(points)
            self.counts["line"] += 1
            self.counts["line pixels"] += length
            busy += self.line_cycles * length
        self.busy_until = now + busy

    def span(self, x0, x1, y, color):
        """Set pixels x0..x1 of row y."""
        mask = (2 << x1) - (1 << x0)
        self.back[y] = self.back[y] | mask if color else self.back[y] & ~mask


class Machine:
    """`cpi` maps "load", "store", "taken" (branch or jump) and "other" to cycles."""

    def __init__(self, text, data=b"", *, imem_size=hw.IMEM_SIZE, dmem_size=hw.DMEM_SIZE, gpu=None, cpi=None):
        if len(text) > imem_size:
            raise ValueError(f"program is {len(text)} bytes, IMEM is {imem_size}")
        if len(data) > dmem_size:
            raise ValueError(f"data is {len(data)} bytes, DMEM is {dmem_size}")
        self.imem, self.imem_size = bytes(text), imem_size
        self.dmem = bytearray(data) + bytearray(dmem_size - len(data))
        self.gpu = gpu or Gpu()
        self.cpi = {"load": 1, "store": 1, "taken": 1, "other": 1, **(cpi or {})}
        self.x = [0] * 32
        self.pc = hw.IMEM_BASE
        self.cycles = 0
        self.instret = 0
        self.halted = None  # "ecall", "ebreak" or "loop" (a jump to itself)
        self.profile = Counter()  # pc -> times executed
        self.min_sp = None
        self.decoded = {}

    def load(self, addr, size, signed=False):
        if addr % size:
            raise Fault(f"misaligned {size}-byte load at {addr:#010x}")
        off = addr - hw.DMEM_BASE
        if 0 <= off < len(self.dmem):
            return int.from_bytes(self.dmem[off : off + size], "little", signed=signed) & MASK
        if 0 <= addr - hw.IMEM_BASE < self.imem_size:
            off = addr - hw.IMEM_BASE
            return int.from_bytes(self.imem[off : off + size], "little", signed=signed) & MASK
        if addr >= hw.MMIO_BASE:
            if size != 4:
                raise Fault("MMIO supports only word access")
            return self.gpu.load(addr - hw.MMIO_BASE, self.cycles, self.instret)
        raise Fault(f"load from unmapped address {addr:#010x}")

    def store(self, addr, size, v):
        if addr % size:
            raise Fault(f"misaligned {size}-byte store at {addr:#010x}")
        off = addr - hw.DMEM_BASE
        if 0 <= off < len(self.dmem):
            self.dmem[off : off + size] = (v & (1 << 8 * size) - 1).to_bytes(size, "little")
        elif addr >= hw.MMIO_BASE:
            if size != 4:
                raise Fault("MMIO supports only word access")
            self.gpu.store(addr - hw.MMIO_BASE, v, self.cycles)
        elif 0 <= addr - hw.IMEM_BASE < self.imem_size:
            raise Fault(f"store to read-only IMEM at {addr:#010x}")
        else:
            raise Fault(f"store to unmapped address {addr:#010x}")

    def fetch(self, pc):
        off = pc - hw.IMEM_BASE
        if pc % 4:
            raise Fault("misaligned instruction address", pc)
        if not 0 <= off < len(self.imem):
            raise Fault("instruction fetch outside the program", pc)
        d = self.decoded[pc] = decode(int.from_bytes(self.imem[off : off + 4], "little"), pc)
        return d

    def step(self):
        pc = self.pc
        op, rd, rs1, rs2, imm = self.decoded.get(pc) or self.fetch(pc)
        x = self.x
        a, b = x[rs1], x[rs2]
        nxt = pc + 4
        cost = "other"
        v = None
        try:
            if op == "addi": v = a + imm
            elif op == "add": v = a + b
            elif op == "lw": v = self.load(a + imm & MASK, 4); cost = "load"
            elif op == "sw": self.store(a + imm & MASK, 4, b); cost = "store"
            elif op == "bne":
                if a != b: nxt = pc + imm; cost = "taken"
            elif op == "beq":
                if a == b: nxt = pc + imm; cost = "taken"
            elif op == "blt":
                if a ^ 0x80000000 < b ^ 0x80000000: nxt = pc + imm; cost = "taken"
            elif op == "bge":
                if a ^ 0x80000000 >= b ^ 0x80000000: nxt = pc + imm; cost = "taken"
            elif op == "bltu":
                if a < b: nxt = pc + imm; cost = "taken"
            elif op == "bgeu":
                if a >= b: nxt = pc + imm; cost = "taken"
            elif op == "sub": v = a - b
            elif op == "and": v = a & b
            elif op == "or": v = a | b
            elif op == "xor": v = a ^ b
            elif op == "andi": v = a & imm
            elif op == "ori": v = a | imm
            elif op == "xori": v = a ^ imm
            elif op == "slli": v = a << imm
            elif op == "srli": v = a >> imm
            elif op == "srai": v = sx(a, 32) >> imm
            elif op == "sll": v = a << (b & 31)
            elif op == "srl": v = a >> (b & 31)
            elif op == "sra": v = sx(a, 32) >> (b & 31)
            elif op == "slt": v = int(sx(a, 32) < sx(b, 32))
            elif op == "sltu": v = int(a < b)
            elif op == "slti": v = int(sx(a, 32) < imm)
            elif op == "sltiu": v = int(a < imm & MASK)
            elif op == "lui": v = imm
            elif op == "auipc": v = pc + imm
            elif op == "jal": v = nxt; nxt = pc + imm; cost = "taken"
            elif op == "jalr": v = nxt; nxt = a + imm & 0xFFFFFFFE; cost = "taken"
            elif op == "lb": v = self.load(a + imm & MASK, 1, True); cost = "load"
            elif op == "lh": v = self.load(a + imm & MASK, 2, True); cost = "load"
            elif op == "lbu": v = self.load(a + imm & MASK, 1); cost = "load"
            elif op == "lhu": v = self.load(a + imm & MASK, 2); cost = "load"
            elif op == "sb": self.store(a + imm & MASK, 1, b); cost = "store"
            elif op == "sh": self.store(a + imm & MASK, 2, b); cost = "store"
            elif op == "fence": pass
            else: self.halted = op; nxt = pc  # ecall, ebreak: the PC stays here
        except Fault as f:
            raise Fault(f.reason, pc) from None
        nxt &= MASK
        if nxt % 4:
            raise Fault(f"{op} to misaligned address {nxt:#010x}", pc)
        if v is not None and rd:
            x[rd] = v & MASK
            if rd == 2 and (self.min_sp is None or x[2] < self.min_sp):
                self.min_sp = x[2]
        if nxt == pc and self.halted is None:
            self.halted = "loop"
        self.pc = nxt
        self.cycles += self.cpi[cost]
        self.instret += 1
        self.profile[pc] += 1

    def run(self, max_steps=50_000_000, frames=None):
        """Run until the program halts or has presented `frames` frames."""
        limit = self.instret + max_steps
        while self.halted is None and (frames is None or len(self.gpu.frames) < frames):
            if self.instret >= limit:
                raise Fault(f"no halt after {max_steps} instructions", self.pc)
            self.step()
        return self


R_FORMAT = {
    (0, 0x00): "add", (0, 0x20): "sub", (1, 0x00): "sll", (2, 0x00): "slt", (3, 0x00): "sltu",
    (4, 0x00): "xor", (5, 0x00): "srl", (5, 0x20): "sra", (6, 0x00): "or", (7, 0x00): "and",
}  # fmt: skip
I_FORMAT = {0: "addi", 2: "slti", 3: "sltiu", 4: "xori", 6: "ori", 7: "andi"}
LOADS = {0: "lb", 1: "lh", 2: "lw", 4: "lbu", 5: "lhu"}
STORES = {0: "sb", 1: "sh", 2: "sw"}
BRANCHES = {0: "beq", 1: "bne", 4: "blt", 5: "bge", 6: "bltu", 7: "bgeu"}


def decode(w, pc=None):
    """Decode a word to (name, rd, rs1, rs2, immediate). Unused fields are 0."""
    opcode, rd, f3 = w & 0x7F, w >> 7 & 31, w >> 12 & 7
    rs1, rs2, f7 = w >> 15 & 31, w >> 20 & 31, w >> 25
    imm_i = sx(w >> 20, 12)
    name = None
    if opcode == 0x33:
        name, out = R_FORMAT.get((f3, f7)), (rd, rs1, rs2, 0)
    elif opcode == 0x13 and f3 in (1, 5):
        name = {(1, 0): "slli", (5, 0): "srli", (5, 0x20): "srai"}.get((f3, f7))
        out = (rd, rs1, 0, rs2)
    elif opcode == 0x13:
        name, out = I_FORMAT[f3], (rd, rs1, 0, imm_i)
    elif opcode == 0x03:
        name, out = LOADS.get(f3), (rd, rs1, 0, imm_i)
    elif opcode == 0x23:
        name, out = STORES.get(f3), (0, rs1, rs2, sx(f7 << 5 | rd, 12))
    elif opcode == 0x63:
        imm = (w >> 31) << 12 | (rd & 1) << 11 | (f7 & 63) << 5 | rd & 30
        name, out = BRANCHES.get(f3), (0, rs1, rs2, sx(imm, 13))
    elif opcode in (0x37, 0x17):
        name, out = ("lui" if opcode == 0x37 else "auipc"), (rd, 0, 0, w & 0xFFFFF000)
    elif opcode == 0x6F:
        imm = (w >> 31) << 20 | (w >> 12 & 0xFF) << 12 | (w >> 20 & 1) << 11 | (w >> 21 & 0x3FF) << 1
        name, out = "jal", (rd, 0, 0, sx(imm, 21))
    elif opcode == 0x67 and f3 == 0:
        name, out = "jalr", (rd, rs1, 0, imm_i)
    elif opcode == 0x0F and f3 == 0:
        name, out = "fence", (0, 0, 0, 0)
    elif w in (0x73, 0x00100073):
        name, out = ("ecall" if w == 0x73 else "ebreak"), (0, 0, 0, 0)
    if name is None:
        raise Fault(f"illegal instruction {w:#010x}", pc)
    return (name, *out)
