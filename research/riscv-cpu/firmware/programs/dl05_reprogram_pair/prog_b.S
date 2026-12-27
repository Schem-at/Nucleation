# Data loop 5, program B: the outline of a square, 32 pixels from every edge.
#
# See prog_a.S. B reaches the same screen through other instructions: a loop, a
# branch and register-register arithmetic instead of a straight line of stores.
#
#   a0 = 0xB, the program that ran

        .include "../platform.inc"

        .equ    LOW,  32
        .equ    HIGH, 95

        .text
start:
        lui     s0, MMIO_BASE >> 12
        addi    a0, zero, 0xB
        sw      zero, FB_COLOR(s0)
        addi    t0, zero, CMD_CLEAR
        sw      t0, FB_CMD(s0)
        GPU_WAIT s0, t1
        sw      t0, FB_COLOR(s0)
        li      t2, LOW | LOW << 8 | HIGH << 16 | LOW << 24     # top
        li      t3, LOW | LOW << 8 | LOW << 16 | HIGH << 24     # left
        li      t4, (HIGH - LOW) * 0x01000100                   # top to bottom
        li      t5, (HIGH - LOW) * 0x00010001                   # left to right
        li      t6, 2
1:      sw      t2, FB_LINE_PACKED(s0)
        GPU_WAIT s0, t1
        sw      t3, FB_LINE_PACKED(s0)
        GPU_WAIT s0, t1
        add     t2, t2, t4
        add     t3, t3, t5
        sub     t6, t6, t0
        bnez    t6, 1b
        slli    t0, t0, 1                       # CMD_SWAP
        sw      t0, FB_CMD(s0)
        ebreak
