# Data loop 2: the ALU's comparison steers the PC, and the PC is written to a register.
#
#   1. Every branch taken and not taken, on smaller, equal and larger operands.
#      Each correct one shifts a 1 into s1, which must end as 0xFFFF.
#   2. fib(0) to fib(11), each by calling a function that loops. Calls alternate
#      between JAL and JALR through a register.
#   3. DMEM receives the results, and the screen shows them:
#        row 8         sixteen dots, one per correct branch, the last one on the right
#        row 16 + 8n   one dot at column 16 + fib(n)
#
#   DMEM +0x00  checksum     +0x04  branch results     +0x10  fib(0) ... fib(11)

        .include "platform.inc"

        .equ    COUNT, 12

        .data
checksum: .word 0
branches: .word 0
        .align  4
table:  .space  COUNT * 4

        .macro  TAKEN op, a, b
        slli    s1, s1, 1
        \op     \a, \b, .Ltaken\@
        j       .Lwrong\@
.Ltaken\@:
        addi    s1, s1, 1
.Lwrong\@:
        .endm

        .macro  NOT_TAKEN op, a, b
        slli    s1, s1, 1
        \op     \a, \b, .Lwrong\@
        addi    s1, s1, 1
.Lwrong\@:
        .endm

        .text
start:
        li      s1, 0
        li      a0, 5
        li      a1, -5
        li      a2, 5
        TAKEN     beq,  a0, a2
        NOT_TAKEN beq,  a0, a1
        TAKEN     bne,  a0, a1
        NOT_TAKEN bne,  a0, a2
        TAKEN     blt,  a1, a0                  # -5 < 5
        NOT_TAKEN blt,  a0, a2
        NOT_TAKEN blt,  a0, a1
        NOT_TAKEN bge,  a1, a0
        TAKEN     bge,  a0, a2
        TAKEN     bge,  a0, a1
        TAKEN     bltu, a0, a1                  # 5 < 0xFFFFFFFB
        NOT_TAKEN bltu, a0, a2
        NOT_TAKEN bltu, a1, a0
        NOT_TAKEN bgeu, a0, a1
        TAKEN     bgeu, a0, a2
        TAKEN     bgeu, a1, a0

        li      s0, MMIO_BASE
        FRAME_BEGIN s0, t0
        mv      t1, s1
        li      t2, 4 + 8 * 15 | 8 << 8 | 1 << 16
1:      andi    t0, t1, 1
        beqz    t0, 2f
        GPU_WAIT s0, t0
        sw      t2, FB_PLOT_PACKED(s0)
2:      addi    t2, t2, -8
        srli    t1, t1, 1
        bnez    t1, 1b

        li      s2, 0                           # n
        la      s3, table
        la      s4, fib
        li      s5, 0                           # checksum
        li      s6, 16 | 16 << 8 | 1 << 16      # dot for fib(n) = 0
next:
        mv      a0, s2
        andi    t0, s2, 1
        bnez    t0, 1f
        jal     ra, fib
        j       2f
1:      jalr    ra, 0(s4)
2:      sw      a0, 0(s3)
        slli    t0, s5, 5                       # checksum = checksum * 33 ^ fib(n)
        add     s5, s5, t0
        xor     s5, s5, a0
        add     t1, s6, a0
        GPU_WAIT s0, t0
        sw      t1, FB_PLOT_PACKED(s0)
        addi    s6, s6, 0x7FF                   # 8 rows down is 0x800,
        addi    s6, s6, 1                       # one more than an immediate holds
        addi    s3, s3, 4
        addi    s2, s2, 1
        li      t0, COUNT
        bne     s2, t0, next

        la      t0, checksum
        sw      s5, 0(t0)
        sw      s1, 4(t0)
        FRAME_END s0, t0
        ebreak

# fib: a0 = n -> a0 = fib(n). Clobbers t0 to t2.
fib:
        li      t0, 0
        li      t1, 1
        beqz    a0, 2f
1:      add     t2, t0, t1
        mv      t0, t1
        mv      t1, t2
        addi    a0, a0, -1
        bgtz    a0, 1b
2:      mv      a0, t0
        ret
