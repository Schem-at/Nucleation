# Teapot-1 self-test ROM. Flash this first on new hardware.
#
# Every RV32I computational, memory and control instruction, all 11 address lines of
# DMEM, the sine table and the multiplier are checked against literal expected values.
# Of the graphics registers it uses only those that every other program needs too.
# The result is drawn on the screen and left in DMEM:
#
#     pass   word 0 = 0        a check mark
#     fail   word 0 = test     a cross, with the test number as 8 binary dots
#                              below it (most significant dot on the left)
#
# Test numbers count up from 1 in source order; `rvasm.py --list` shows them.
# tests/test_emu.py breaks each instruction in turn and requires a failure here.

        .include "platform.inc"

        .data
result: .word   -1
scratch: .word  0x8000F17F, 0x7FFF0180, 0, 0

        .text
start:
        li      sp, STACK_TOP
        li      gp, 255                         # reported if this jump does not work
        j       tests

# t2 = actual, t3 = expected
        .macro  CHECK
        addi    gp, gp, 1
        bne     t2, t3, fail
        .endm

        .macro  RR op, a, b, want               # register-register
        li      t0, \a
        li      t1, \b
        \op     t2, t0, t1
        li      t3, \want
        CHECK
        .endm

        .macro  RI op, a, imm, want             # register-immediate
        li      t0, \a
        \op     t2, t0, \imm
        li      t3, \want
        CHECK
        .endm

        .macro  LD op, offset, want             # load relative to scratch + 4
        \op     t2, \offset(s1)
        li      t3, \want
        CHECK
        .endm

        .macro  ST op, offset, value, want      # store over all ones, read back
        li      t0, -1
        sw      t0, 4(s1)
        li      t0, \value
        \op     t0, \offset(s1)
        lw      t2, 4(s1)
        li      t3, \want
        CHECK
        .endm

        .macro  BR op, a, b, taken              # t2 = 1 when the branch is taken
        li      t0, \a
        li      t1, \b
        li      t2, 1
        \op     t0, t1, .Lbr\@
        li      t2, 0
.Lbr\@:
        li      t3, \taken
        CHECK
        .endm

        .macro  TRIG angle, from, want
        li      t0, \angle
        sw      t0, TRIG_ANGLE(s0)
        lw      t2, \from(s0)
        li      t3, \want
        CHECK
        .endm

        .macro  MUL a, b, want                  # bits 23:8 of the product, with its sign
        li      t0, \a
        li      t1, \b
        MULQ    t2, t0, t1
        li      t3, \want
        CHECK
        .endm

# The failure path sits mid-program so every conditional branch can reach it.
fail:
        la      t0, result
        sw      gp, 0(t0)
        la      s2, cross
        beqz    zero, report                    # not a jump, which may be what failed
pass:
        la      t0, result
        sw      zero, 0(t0)
        li      gp, 0
        la      s2, tick
report:
        li      s0, MMIO_BASE
        FRAME_BEGIN s0, t0
        lw      t1, 0(s2)
        GPU_WAIT s0, t0
        sw      t1, FB_LINE_PACKED(s0)
        lw      t1, 4(s2)
        GPU_WAIT s0, t0
        sw      t1, FB_LINE_PACKED(s0)
        li      t1, 92 | 110 << 8 | 1 << 16     # dots from the low bit leftwards
1:      beqz    gp, 3f
        andi    t2, gp, 1
        beqz    t2, 2f
        GPU_WAIT s0, t0
        sw      t1, FB_PLOT_PACKED(s0)
2:      srli    gp, gp, 1
        addi    t1, t1, -8
        j       1b
3:      FRAME_END s0, t0
        ebreak                                  # lights HALT_LAMP

        .data
cross:  .word   32 | 32 << 8 | 96 << 16 | 96 << 24, 96 | 32 << 8 | 32 << 16 | 96 << 24
tick:   .word   32 | 64 << 8 | 56 << 16 | 88 << 24, 56 | 88 << 8 | 96 << 16 | 32 << 24

        .text
tests:
        li      gp, 0
        RR      add,  0x7FFFFFFF, 1, 0x80000000
        RR      add,  0xFFFFFFFF, 0xFFFFFFFF, 0xFFFFFFFE
        RR      sub,  0, 1, 0xFFFFFFFF
        RR      sub,  0x80000000, 0x7FFFFFFF, 1
        RR      and,  0xFF00FF00, 0x0FF00FF0, 0x0F000F00
        RR      or,   0xFF00FF00, 0x0FF00FF0, 0xFFF0FFF0
        RR      xor,  0xFF00FF00, 0x0FF00FF0, 0xF0F0F0F0
        RR      sll,  0x21212121, 14, 0x48484000
        RR      sll,  1, 0xFFFFFFFF, 0x80000000 # only the low 5 bits count
        RR      srl,  0x80000000, 31, 1
        RR      srl,  0x81818181, 0xFFFFFFE7, 0x01030303
        RR      sra,  0x80000000, 31, 0xFFFFFFFF
        RR      sra,  0x7FFFFFFF, 0xFFFFFFE7, 0x00FFFFFF
        RR      slt,  0x80000000, 0x7FFFFFFF, 1
        RR      slt,  0x7FFFFFFF, 0x80000000, 0
        RR      slt,  5, 5, 0
        RR      sltu, 0x80000000, 0x7FFFFFFF, 0
        RR      sltu, 0, 0xFFFFFFFF, 1
        RI      addi, 0x7FFFFFFF, 2047, 0x800007FE
        RI      addi, 0, -2048, 0xFFFFF800
        RI      andi, 0x0FF00FF0, -241, 0x0FF00F00
        RI      ori,  0x0FF00FF0, 0x0F0, 0x0FF00FF0
        RI      ori,  0, -2048, 0xFFFFF800
        RI      xori, 0x00FF0F00, -241, 0xFF00F00F
        RI      slli, 0x21212121, 7, 0x90909080
        RI      slli, 1, 31, 0x80000000
        RI      srli, 0x81818181, 14, 0x00020606
        RI      srai, 0x81818181, 14, 0xFFFE0606
        RI      slti, 0x80000000, 1, 1
        RI      slti, 0, -1, 0
        RI      slti, -1, 0, 1
        RI      sltiu, 0, -1, 1                 # the immediate is sign-extended first
        RI      sltiu, 0x80000000, 1, 0

        lui     t2, 0xFFFFF
        li      t3, -4096
        CHECK
pcrel:  auipc   t2, 0x12345
        la      t3, 0x12345000 + pcrel
        CHECK

        la      s1, scratch + 4                 # negative and positive offsets
        LD      lw,  -4, 0x8000F17F
        LD      lh,  -4, 0xFFFFF17F
        LD      lh,  -2, 0xFFFF8000
        LD      lhu, -4, 0x0000F17F
        LD      lhu, -2, 0x00008000
        LD      lb,  -4, 0x0000007F
        LD      lb,  -3, 0xFFFFFFF1
        LD      lb,  -1, 0xFFFFFF80
        LD      lbu, -3, 0x000000F1
        LD      lbu, 0, 0x00000080
        LD      lb,  2, 0xFFFFFFFF
        ST      sw,  4, 0x12345678, 0x12345678
        ST      sh,  4, 0x12345678, 0xFFFF5678
        ST      sh,  6, 0x12345678, 0x5678FFFF
        ST      sb,  4, 0x12345678, 0xFFFFFF78
        ST      sb,  5, 0x12345678, 0xFFFF78FF
        ST      sb,  7, 0x12345678, 0x78FFFFFF

        BR      beq,  5, 5, 1
        BR      beq,  5, 6, 0
        BR      beq,  6, 5, 0
        BR      bne,  5, 6, 1
        BR      bne,  6, 5, 1
        BR      bne,  5, 5, 0
        BR      blt,  -1, 0, 1
        BR      blt,  0, -1, 0
        BR      blt,  7, 7, 0
        BR      bge,  0, -1, 1
        BR      bge,  -1, 0, 0
        BR      bge,  7, 7, 1
        BR      bltu, 0, -1, 1
        BR      bltu, -1, 0, 0
        BR      bltu, 7, 7, 0
        BR      bgeu, -1, 0, 1
        BR      bgeu, 0, -1, 0
        BR      bgeu, 7, 7, 1

        li      t2, 0                           # a backward branch, five times
        li      t0, 5
1:      addi    t2, t2, 3
        addi    t0, t0, -1
        bnez    t0, 1b
        li      t3, 15
        CHECK

        li      t2, 1                           # x0 ignores writes
        addi    zero, t2, 5
        mv      t2, zero
        li      t3, 0
        CHECK

        jal     t2, 1f                          # link value and target of jal
2:      li      t2, 0
1:      la      t3, 2b
        CHECK

        la      t0, 3f + 5                      # jalr adds, then clears bit 0
        jalr    t2, -4(t0)
2:      li      t2, 0
3:      la      t3, 2b
        CHECK

        la      t2, 3f                          # jalr with rd = rs1 jumps to the old value
        jalr    t2, 0(t2)
2:      li      t2, 0
3:      la      t3, 2b
        CHECK

        li      a0, 10                          # recursion on the stack: fib(10)
        call    fib
        mv      t2, a0
        li      t3, 55
        CHECK
        mv      t2, sp
        li      t3, STACK_TOP
        CHECK

        fence
        lw      t2, 0(zero)                     # IMEM can be read as data
        li      t3, 0x10002137                  # lui sp, 0x10002
        CHECK

# DMEM address lines. The word at LINES and the 11 words whose address differs from it
# in one bit receive their own address. They lie between the data and the stack.
        .equ    LINES, DMEM_BASE + 0xAA8
        li      t0, LINES
        sw      t0, 0(t0)
        li      t1, 4
        li      a1, DMEM_SIZE
1:      xor     a0, t0, t1
        sw      a0, 0(a0)
        slli    t1, t1, 1
        bne     t1, a1, 1b
        lw      t2, 0(t0)                       # t2 collects every bit that differs
        xor     t2, t2, t0
        li      t1, 4
1:      xor     a0, t0, t1
        lw      a2, 0(a0)
        xor     a2, a2, a0
        or      t2, t2, a2
        slli    t1, t1, 1
        bne     t1, a1, 1b
        li      t3, 0
        CHECK

        li      s0, MMIO_BASE
        TRIG    64, TRIG_SIN, 256
        TRIG    0x100 + 160, TRIG_SIN, -181     # only bits 7:0 count
        TRIG    128, TRIG_COS, -256
        TRIG    224, TRIG_COS, 181
        MUL     3, 0x7F00, 0x17D
        MUL     -3, 0x7FFF, -384                # rounded down
        MUL     0x7FFF, 256, 0x7FFF
        MUL     -0x8000, 256, -0x8000
        MUL     -0x8000, -255, 0x7F80
        MUL     -181, -181, 127
        li      t0, 0x5A5A                      # MUL_A stays for the next product
        sw      t0, MUL_B(s0)
        lw      t2, MUL_Q8(s0)
        li      t3, -16354
        CHECK
        lw      t2, FB_STATUS(s0)               # nothing drawn yet, so not busy
        andi    t2, t2, 1
        li      t3, 0
        CHECK
        j       pass

# fib(n) by double recursion: exercises call, ret and a growing stack.
fib:
        li      t0, 2
        blt     a0, t0, 1f
        addi    sp, sp, -12
        sw      ra, 0(sp)
        sw      s0, 4(sp)
        sw      s1, 8(sp)
        mv      s0, a0
        addi    a0, a0, -1
        call    fib
        mv      s1, a0
        addi    a0, s0, -2
        call    fib
        add     a0, a0, s1
        lw      ra, 0(sp)
        lw      s0, 4(sp)
        lw      s1, 8(sp)
        addi    sp, sp, 12
1:      ret
