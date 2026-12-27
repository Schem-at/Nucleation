"""The hardware/software contract: address map and graphics MMIO registers.

The register offsets are those of ../../../riscv-teapot/SPEC.md section 4, the memories
are 8 KiB each, and what the graphics unit can do is what ../components/gpu does:
clears are dark and the multiplier takes 16-bit operands. `programs/platform.inc`
repeats the values for assembly code; `tests/test_asm.py` checks that both agree, and
that the registers match SPEC.md.
"""

import math

IMEM_BASE = 0x0000_0000
DMEM_BASE = 0x1000_0000
MMIO_BASE = 0x4000_0000
IMEM_SIZE = 0x2000
DMEM_SIZE = 0x2000

SCREEN_W = 128
SCREEN_H = 128

# Register offsets from MMIO_BASE.
FB_CMD = 0x00
FB_STATUS = 0x04
FB_X0 = 0x08
FB_Y0 = 0x0C
FB_X1 = 0x10
FB_Y1 = 0x14
FB_COLOR = 0x18
FB_PLOT_PACKED = 0x1C
TRIG_ANGLE = 0x20
TRIG_SIN = 0x24
TRIG_COS = 0x28
TRIG_SINCOS = 0x2C
MUL_A = 0x30
MUL_B = 0x34
MUL_LO = 0x38
MUL_Q8 = 0x3C
CYCLE_LO = 0x40
FRAME_COUNT = 0x44
FB_LINE_PACKED = 0x48

# All that the programs use, so all that the hardware needs. The other registers are optional.
REQUIRED = {
    "load": {FB_STATUS, TRIG_SIN, TRIG_COS, MUL_Q8},
    "store": {FB_CMD, FB_COLOR, FB_PLOT_PACKED, FB_LINE_PACKED, TRIG_ANGLE, MUL_A, MUL_B},
}

# FB_CMD bits, carried out in this order when several are set.
CMD_CLEAR = 1
CMD_SWAP = 2
CMD_PLOT = 4
CMD_LINE = 8

LINE_MAX_STEPS = 512  # a longer DRAW_LINE is cut off here


def sine(angle):
    """TRIG_SIN for an angle of 256 steps per turn; TRIG_COS is sine(angle + 64)."""
    v = 256 * math.sin(2 * math.pi * (angle & 255) / 256)
    return math.floor(abs(v) + 0.5) * (1 if v >= 0 else -1)


def line_points(x0, y0, x1, y1):
    """The pixels of DRAW_LINE in drawing order, before clipping to the screen (riscv-teapot/SPEC.md 4.1)."""
    dx, dy = abs(x1 - x0), -abs(y1 - y0)
    sx = 1 if x0 < x1 else -1
    sy = 1 if y0 < y1 else -1
    err = dx + dy
    pts = []
    for _ in range(LINE_MAX_STEPS):
        pts.append((x0, y0))
        if x0 == x1 and y0 == y1:
            break
        e2 = 2 * err
        if e2 >= dy:
            err += dy
            x0 += sx
        if e2 <= dx:
            err += dx
            y0 += sy
    return pts
