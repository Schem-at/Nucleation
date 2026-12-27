# Data loop 4: registers -> MMIO -> screen, and MMIO -> registers.
#
# Straight-line code, 71 instructions, no DMEM. It clears the screen, draws one
# line into each octant from the middle, and places one dot by angle: the sine
# table and the multiplier compute its position, with negative operands. A
# single dot, because a larger mark would hide an error of one pixel.
#
#   s2, s3 = sin, cos of 150/256 turn     s4, s5 = 60 * sin, 60 * cos, rounded down

        .include "platform.inc"

        .macro  LINE x1, y1
        li      t1, 64 | 64 << 8 | \x1 << 16 | \y1 << 24
        GPU_POLL s0, s1, t0
        sw      t1, FB_LINE_PACKED(s0)
        .endm

        .text
start:
        lui     s0, MMIO_BASE >> 12
        sw      zero, FB_COLOR(s0)
        li      t0, CMD_CLEAR
        sw      t0, FB_CMD(s0)
        GPU_READY s0, s1, t1
        sw      t0, FB_COLOR(s0)

        LINE    124, 40                         # octants in clockwise order from east
        LINE    124, 88
        LINE    88, 124
        LINE    40, 124
        LINE    4, 88
        LINE    4, 40
        LINE    40, 4
        LINE    88, 4

        li      t1, 150
        sw      t1, TRIG_ANGLE(s0)
        lw      s2, TRIG_SIN(s0)                # ffffff7c = -132
        lw      s3, TRIG_COS(s0)                # ffffff24 = -220
        li      t1, 60
        sw      t1, MUL_A(s0)
        sw      s2, MUL_B(s0)
        lw      s4, MUL_Q8(s0)                  # ffffffe1 = -31
        sw      s3, MUL_B(s0)
        lw      s5, MUL_Q8(s0)                  # ffffffcc = -52
        slli    t1, s4, 8
        add     t1, t1, s5
        li      t2, 64 | 64 << 8 | 1 << 16
        add     t1, t1, t2
        GPU_POLL s0, s1, t0
        sw      t1, FB_PLOT_PACKED(s0)          # x = 12, y = 33

        GPU_POLL s0, s1, t0
        li      t0, CMD_SWAP
        sw      t0, FB_CMD(s0)
        ebreak
