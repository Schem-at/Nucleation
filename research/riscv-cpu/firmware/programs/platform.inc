# Hardware contract for assembly programs (../../DATALOOP_TEST_PLAN.md). Mirrors rvkit/platform.py.
        .equ    IMEM_BASE,  0x00000000
        .equ    DMEM_BASE,  0x10000000
        .equ    DMEM_SIZE,  0x2000
        .equ    STACK_TOP,  DMEM_BASE + DMEM_SIZE
        .equ    MMIO_BASE,  0x40000000

        .equ    FB_CMD,         0x00
        .equ    FB_STATUS,      0x04
        .equ    FB_X0,          0x08
        .equ    FB_Y0,          0x0C
        .equ    FB_X1,          0x10
        .equ    FB_Y1,          0x14
        .equ    FB_COLOR,       0x18
        .equ    FB_PLOT_PACKED, 0x1C
        .equ    TRIG_ANGLE,     0x20
        .equ    TRIG_SIN,       0x24
        .equ    TRIG_COS,       0x28
        .equ    TRIG_SINCOS,    0x2C
        .equ    MUL_A,          0x30
        .equ    MUL_B,          0x34
        .equ    MUL_LO,         0x38
        .equ    MUL_Q8,         0x3C
        .equ    CYCLE_LO,       0x40
        .equ    FRAME_COUNT,    0x44
        .equ    FB_LINE_PACKED, 0x48

        .equ    CMD_CLEAR,      1
        .equ    CMD_SWAP,       2
        .equ    CMD_PLOT,       4
        .equ    CMD_LINE,       8

# \out = \a * \b >> 8, by the hardware multiplier. Both operands and the result have to
# fit in 16 signed bits. Writing MUL_B starts the multiplier, so it always comes second,
# but MUL_A may stay the same for several products.
        .macro  MULQ out, a, b
        sw      \a, MUL_A(s0)
        sw      \b, MUL_B(s0)
        lw      \out, MUL_Q8(s0)
        .endm

# Spin until the graphics unit is idle. \base holds MMIO_BASE.
        .macro  GPU_WAIT base, tmp
.Lgpu_wait\@:
        lw      \tmp, FB_STATUS(\base)
        andi    \tmp, \tmp, 1
        bnez    \tmp, .Lgpu_wait\@
        .endm

# Start a frame: a dark back buffer, with the color left at lit.
# (The hardware always clears to dark. FB_COLOR is set to match for models of it that
# fill with FB_COLOR, which is 1 after reset.)
        .macro  FRAME_BEGIN base, tmp
        GPU_WAIT \base, \tmp
        sw      zero, FB_COLOR(\base)
        li      \tmp, CMD_CLEAR
        sw      \tmp, FB_CMD(\base)
        GPU_WAIT \base, \tmp
        li      \tmp, 1
        sw      \tmp, FB_COLOR(\base)
        .endm

# Show the finished frame.
        .macro  FRAME_END base, tmp
        GPU_WAIT \base, \tmp
        li      \tmp, CMD_SWAP
        sw      \tmp, FB_CMD(\base)
        .endm

# The same wait in two instructions per poll, for programs that draw a lot.
# GPU_READY waits until the unit is idle and keeps what FB_STATUS reads then;
# GPU_POLL waits for that value again. FB_STATUS shows which buffer is in front,
# so \ready has to be taken anew after every swap.
        .macro  GPU_READY base, ready, tmp
.Lgpu_ready\@:
        lw      \ready, FB_STATUS(\base)
        andi    \tmp, \ready, 1
        bnez    \tmp, .Lgpu_ready\@
        .endm

        .macro  GPU_POLL base, ready, tmp
.Lgpu_poll\@:
        lw      \tmp, FB_STATUS(\base)
        bne     \tmp, \ready, .Lgpu_poll\@
        .endm
