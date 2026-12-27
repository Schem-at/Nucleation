# Data loop 2: the ALU's comparison steers the PC, and the PC is written to a register.
#
#   1. `compare` tries all six branches on a0 and a1, and shifts a 1 into s1 for
#      each one that is not taken. It is called for a greater, an equal and a
#      smaller a0, with JAL, with JALR through a register, and with JAL again.
#   2. fib(0) to fib(11) in a loop. Each goes through DMEM into a checksum, and
#      onto the screen as one dot at column 16 + fib(n), row 16 + 7n.
#
#   DMEM +0x00  checksum     +0x04  s1     +0x10  fib(0) ... fib(11)
#
# Fits in 64 words of IMEM and 64 of DMEM, and has no data to load.

        .include "platform.inc"

        .equ    COUNT, 12
        .equ    TABLE, 0x10

        .text
start:
        li      s1, 0
        li      a0, 5
        li      a1, -5
        jal     ra, compare                     # s1 = 00000029  5 and -5
        neg     a0, a0
        addi    s4, zero, compare
        jalr    ra, 0(s4)                       # s1 = 00000a5a  -5 and -5
        neg     a1, a1
        jal     ra, compare                     # s1 = 000296a6  -5 and 5

        lui     s0, MMIO_BASE >> 12
        sw      zero, FB_COLOR(s0)
        li      t0, CMD_CLEAR
        sw      t0, FB_CMD(s0)

        lui     s3, DMEM_BASE >> 12
        sw      s1, 4(s3)
        li      s2, COUNT                       # numbers left
        li      t1, 0                           # fib(n)
        li      t2, 1                           # fib(n + 1)
        li      s5, 0                           # checksum
        li      s6, 16 | 16 << 8 | 1 << 16      # dot for fib(n) = 0
next:
        sw      t1, TABLE(s3)
        lw      a0, TABLE(s3)
        slli    t0, s5, 5                       # checksum = checksum * 33 ^ fib(n)
        add     s5, s5, t0
        xor     s5, s5, a0
        GPU_WAIT s0, t0
        add     t0, s6, a0
        sw      t0, FB_PLOT_PACKED(s0)
        add     t0, t1, t2
        mv      t1, t2
        mv      t2, t0
        addi    s6, s6, 7 << 8                  # 7 rows down
        addi    s3, s3, 4
        addi    s2, s2, -1
        bnez    s2, next

        sw      s5, -4 * COUNT(s3)
        FRAME_END s0, t0
        ebreak

# compare: shift one bit per branch into s1, 1 if it is not taken for a0 and a1.
compare:
        .macro  TRY op
        slli    s1, s1, 1
        \op     a0, a1, .Ltaken\@
        addi    s1, s1, 1
.Ltaken\@:
        .endm
        TRY     beq
        TRY     bne
        TRY     blt
        TRY     bge
        TRY     bltu
        TRY     bgeu
        ret
