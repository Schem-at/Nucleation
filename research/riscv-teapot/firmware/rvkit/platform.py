"""The hardware/software contract: address map and graphics MMIO registers.

This module is the single source of truth. `programs/platform.inc` repeats the
same constants for assembly code and `tests/test_asm.py` checks they agree.
"""

IMEM_BASE = 0x0000_0000
DMEM_BASE = 0x0001_0000
MMIO_BASE = 0x4000_0000

# Default capacities, in bytes. Programs must fit; hardware may provide more.
IMEM_SIZE = 4096
DMEM_SIZE = 2048

SCREEN_W = 128
SCREEN_H = 128

# Register offsets from MMIO_BASE.
FB_CLEAR = 0x00  # W: any value; back buffer := all dark
FB_SWAP = 0x04  # W: any value; front buffer := back buffer (back is then undefined)
PLOT = 0x08  # W: x[6:0] | y[14:8]; lights one back-buffer pixel
DRAW_LINE = 0x0C  # W: x0[6:0] | y0[14:8] | x1[22:16] | y1[30:24]; Bresenham line
GPU_STATUS = 0x10  # R: bit 0 = busy

SIN_LUT = 0x1000  # R: 256 words, round(256 * sin(2*pi*i/256)), sign-extended
COS_LUT = 0x1400  # R: 256 words, round(256 * cos(2*pi*i/256)), sign-extended
LUT_ENTRIES = 256
LUT_ONE = 256


def lut(kind):
    """The 256-entry signed Q.8 table behind SIN_LUT ("sin") or COS_LUT ("cos")."""
    import math

    fn = {"sin": math.sin, "cos": math.cos}[kind]
    out = []
    for i in range(LUT_ENTRIES):
        v = LUT_ONE * fn(2 * math.pi * i / LUT_ENTRIES)
        out.append(math.floor(abs(v) + 0.5) * (1 if v >= 0 else -1))
    return out


def line_points(x0, y0, x1, y1):
    """The exact pixels DRAW_LINE lights, endpoints included, in drawing order."""
    dx, dy = abs(x1 - x0), -abs(y1 - y0)
    sx = 1 if x0 < x1 else -1
    sy = 1 if y0 < y1 else -1
    err = dx + dy
    pts = []
    while True:
        pts.append((x0, y0))
        if x0 == x1 and y0 == y1:
            return pts
        e2 = 2 * err
        if e2 >= dy:
            err += dy
            x0 += sx
        if e2 <= dx:
            err += dx
            y0 += sy
