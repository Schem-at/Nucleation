# Data loop 5, program A: a cross from corner to corner.
#
# A and B run on the same schematic, one after the other. Only the copper bulbs
# of IMEM differ: neither program has data. Both also run correctly on whatever
# the other one left in registers, DMEM and screen buffers.
#
#   a0 = 0xA, the program that ran

        .include "../platform.inc"

        .text
start:
        lui     s0, MMIO_BASE >> 12
        addi    a0, zero, 0xA
        sw      zero, FB_COLOR(s0)
        addi    t0, zero, CMD_CLEAR
        sw      t0, FB_CMD(s0)
        GPU_WAIT s0, t1
        sw      t0, FB_COLOR(s0)
        lui     t2, 0x7F7F0                     # (0, 0) to (127, 127)
        sw      t2, FB_LINE_PACKED(s0)
        GPU_WAIT s0, t1
        li      t2, 127 | 127 << 24             # (127, 0) to (0, 127)
        sw      t2, FB_LINE_PACKED(s0)
        GPU_WAIT s0, t1
        slli    t0, t0, 1                       # CMD_SWAP
        sw      t0, FB_CMD(s0)
        ebreak
