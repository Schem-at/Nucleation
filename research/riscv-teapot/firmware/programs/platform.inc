# Hardware contract for assembly programs. Mirrors rvkit/platform.py.
        .equ    IMEM_BASE,  0x00000000
        .equ    DMEM_BASE,  0x00010000
        .equ    DMEM_SIZE,  2048
        .equ    STACK_TOP,  DMEM_BASE + DMEM_SIZE
        .equ    MMIO_BASE,  0x40000000

        .equ    FB_CLEAR,   0x00
        .equ    FB_SWAP,    0x04
        .equ    PLOT,       0x08
        .equ    DRAW_LINE,  0x0C
        .equ    GPU_STATUS, 0x10
        .equ    SIN_LUT,    0x1000
        .equ    COS_LUT,    0x1400

# Spin until the graphics unit accepts a command. \base holds MMIO_BASE.
        .macro  GPU_WAIT base, tmp
.Lgpu_wait\@:
        lw      \tmp, GPU_STATUS(\base)
        bnez    \tmp, .Lgpu_wait\@
        .endm
