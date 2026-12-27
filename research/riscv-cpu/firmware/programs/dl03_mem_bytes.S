# Data loop 3: registers -> DMEM -> registers, for bytes, halfwords and words.
#
# No MMIO: the screen has to stay dark. Loaded values stay in the registers
# named below, so the register dump alone tells which access went wrong.
#
#   1. One word is read back in every size, at every position, signed and unsigned.
#   2. SB and SH replace each part of a word and must leave the rest of it alone.
#   3. Address lines: the first word, the last word and the word at each power of
#      two receive their own address. They are read back only after all of them
#      are written, so two addresses that select the same word show up. Only the
#      first 64 words of DMEM are used, so that this runs on a CPU built with no
#      more than that; selftest.S tries the other address lines.
#
#   DMEM +0x000  80FF7F01       +0x008  after SB x4       +0x010  after SH x2
#        +0x01C  1 if part 3 found every address at its own word, also in a7

        .include "platform.inc"

        .equ    MIXED, 0x80FF7F01               # bytes of both signs, halves of both signs
        .equ    LINES_OK, 0x1C
        .equ    LAST, (64 - 1) * 4              # the last word

        .text
start:
        li      s0, DMEM_BASE

# 1. Loads.
        li      t0, MIXED
        sw      t0, 0(s0)
        lw      x5, 0(s0)                       # 80ff7f01
        lb      x6, 0(s0)                       # 00000001
        lb      x7, 1(s0)                       # 0000007f
        lb      x10, 2(s0)                      # ffffffff
        lb      x11, 3(s0)                      # ffffff80
        lbu     x12, 2(s0)                      # 000000ff
        lbu     x13, 3(s0)                      # 00000080
        lh      x14, 0(s0)                      # 00007f01
        lh      x15, 2(s0)                      # ffff80ff
        lhu     x16, 2(s0)                      # 000080ff
        lhu     x18, 0(s0)                      # 00007f01
        lbu     x19, 0(s0)                      # 00000001
        lbu     x20, 1(s0)                      # 0000007f

# 2. Partial stores, over a word of ones and through a negative offset.
        addi    s1, s0, 0x14
        li      t3, -1
        sw      t3, -12(s1)                     # +0x08
        sb      x5, -12(s1)
        lw      x21, 8(s0)                      # ffffff01
        sb      x13, -11(s1)
        lw      x22, 8(s0)                      # ffff8001
        sb      x20, -10(s1)
        lw      x23, 8(s0)                      # ff7f8001
        sb      zero, -9(s1)
        lw      x24, 8(s0)                      # 007f8001
        sw      t3, -4(s1)                      # +0x10
        sh      x5, -4(s1)
        lw      x25, 16(s0)                     # ffff7f01
        sh      x16, -2(s1)
        lw      x26, 16(s0)                     # 80ff7f01
        sh      zero, -4(s1)
        lw      x27, 16(s0)                     # 80ff0000

# 3. Address lines. t4 walks over 4, 8, ... 0x80.
#    The words at +0, +8 and +0x10 are borrowed and put back afterwards.
        li      t6, LAST
        sw      s0, 0(s0)
        add     t5, s0, t6
        sw      t5, 0(t5)
        li      t4, 4
1:      add     t5, s0, t4
        sw      t5, 0(t5)
        slli    t4, t4, 1
        bltu    t4, t6, 1b

        lw      a7, 0(s0)                       # a7 collects every bit that differs
        xor     a7, a7, s0
        add     t5, s0, t6
        lw      t3, 0(t5)
        xor     t3, t3, t5
        or      a7, a7, t3
        li      t4, 4
2:      add     t5, s0, t4
        lw      t3, 0(t5)
        xor     t3, t3, t5
        or      a7, a7, t3
        slli    t4, t4, 1
        bltu    t4, t6, 2b

        sw      x5, 0(s0)
        sw      x24, 8(s0)
        sw      x27, 16(s0)
        seqz    a7, a7                          # 00000001  every address line works
        sw      a7, LINES_OK(s0)
        ebreak
