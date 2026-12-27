# Conway's Game of Life on the same CPU and screen as teapot.S.
#
# RV32I only, memory touched with LW/SW alone. The world is a 64x64 torus drawn
# as 2x2-pixel cells. It starts as a Gosper glider gun aimed at an eater, so it
# fires a glider every 30 generations and runs forever without leaving debris.
#
# A row is two words; bit x of the low word is column x. Neighbours are counted
# 32 cells at a time with bitwise full adders.

        .include "platform.inc"

        .equ    ROWS, 64

        .data
# Low word is columns 0-31, high word is columns 32-63.
        .macro  ROW lo, hi
        .word   \lo, \hi
        .endm
grid:
        .include "life_seed.inc"
grid_end: .space 8                              # copy of row 0 while a generation is computed
# The lowest set bit of a nibble, times two, as the x of a cell in both ends of a line.
        .equ    COLUMN, 0x20002
lowest: .word   0, 0, COLUMN, 0, 2 * COLUMN, 0, COLUMN, 0
        .word   3 * COLUMN, 0, COLUMN, 0, 2 * COLUMN, 0, COLUMN, 0

        .text
start:
        li      s0, MMIO_BASE
generation:
        FRAME_BEGIN s0, t0
        GPU_READY s0, s1, t0
        jal     ra, draw_grid
        FRAME_END s0, t0
        j       step                            # which returns to `generation`

# ---------------------------------------------------------------------------
# draw_grid: draw every live cell as two lines of two pixels.
#
# Finding the set bits takes shifts and a table of 16 words. The usual trick, a
# multiplication by a de Bruijn number, needs a 32-bit product, and one product
# keeps the hardware multiplier busy longer than drawing the cell does.
draw_grid:
        la      a0, grid
        la      a1, grid_end
        la      a2, lowest
        li      a4, 0x01000100                  # one pixel down, both ends
        lui     a5, 0x10                        # from (0, 0) to (1, 0)
        li      a6, 0x02000200                  # the next row of cells
        li      a7, 16 * COLUMN
        srli    t6, a7, 1                       # 8 columns
        srli    a3, a7, 2                       # 4 columns

# Draw the cells of the word at \offset(a0), whose first cell is \column.
# t1 = the cells that are left, shifted right; t5 = the line for its bit 0.
        .macro  DRAW_WORD offset, column
        lw      t1, \offset(a0)
        beqz    t1, .Lempty\@
        li      t5, \column * COLUMN
        add     t5, t5, a5
.Lcell\@:
        slli    t2, t1, 16
        bnez    t2, .Lhalf\@
        srli    t1, t1, 16
        add     t5, t5, a7
.Lhalf\@:
        andi    t2, t1, 0xFF
        bnez    t2, .Lbyte\@
        srli    t1, t1, 8
        add     t5, t5, t6
.Lbyte\@:
        andi    t2, t1, 0xF
        bnez    t2, .Lnibble\@
        srli    t1, t1, 4
        add     t5, t5, a3
        andi    t2, t1, 0xF
.Lnibble\@:
        slli    t2, t2, 2
        add     t2, t2, a2
        lw      t2, 0(t2)
        add     t2, t2, t5
        add     t3, t2, a4
        GPU_POLL s0, s1, t0
        sw      t2, FB_LINE_PACKED(s0)
        addi    t2, t1, -1                      # remove the lowest set bit
        and     t1, t1, t2
        GPU_POLL s0, s1, t0
        sw      t3, FB_LINE_PACKED(s0)
        bnez    t1, .Lcell\@
.Lempty\@:
        .endm

1:      DRAW_WORD 0, 0
        DRAW_WORD 4, 32
        addi    a0, a0, 8
        add     a5, a5, a6
        bne     a0, a1, 1b
        ret

# ---------------------------------------------------------------------------
# step: advance one generation in place, top to bottom.
#
# For every row, SUMS adds each cell to its left and right neighbours. The sum
# of three rows is then n, the number of live cells in each 3x3 block. A cell
# lives on if n = 3, or if n = 4 and it is alive now.
#
#   a0  the row, being replaced         a1  end of the grid
#   a2  which of the last three rows read have live cells, one bit each
#
# What is known about the rows above, at and below the current one is in three
# sets of six registers that take turns: cells, ones and twos of the low word,
# then of the high word.

        .macro  WITH_ROWS op
        \op     s1, s2, s3, s4, s5, s6, s7, s8, s9, s10, s11, a3, a4, a5, a6, a7, tp, gp
        \op     s7, s8, s9, s10, s11, a3, a4, a5, a6, a7, tp, gp, s1, s2, s3, s4, s5, s6
        \op     a4, a5, a6, a7, tp, gp, s1, s2, s3, s4, s5, s6, s7, s8, s9, s10, s11, a3
        .endm

# \ones, \twos = left + center + right of \word. With two words per row, the
# word to the left and the word to the right on the torus are the same one.
        .macro  SUMS word, other, ones, twos
        slli    t0, \word, 1
        srli    t1, \other, 31
        or      t0, t0, t1
        srli    t1, \word, 1
        slli    t2, \other, 31
        or      t1, t1, t2
        xor     t2, t0, t1
        and     t0, t0, t1
        xor     \ones, t2, \word
        and     t2, t2, \word
        or      \twos, t0, t2
        .endm

        .macro  READ_ROW address, l, l1, l2, h, h1, h2
        lw      \l, \address
        lw      \h, 4 + \address
        slli    a2, a2, 1
        or      t0, \l, \h
        beqz    t0, .Lblank\@
        addi    a2, a2, 1
        SUMS    \l, \h, \l1, \l2
        SUMS    \h, \l, \h1, \h2
        j       .Lread\@
.Lblank\@:
        li      \l1, 0
        li      \l2, 0
        li      \h1, 0
        li      \h2, 0
.Lread\@:
        .endm

# Add the ones and twos of three rows and store the next state of \cells.
        .macro  EVOLVE a1, a2, cells, b1, b2, c1, c2, address
        xor     t0, \a1, \b1
        and     t1, \a1, \b1
        xor     t3, t0, \c1                     # ones
        and     t0, t0, \c1
        or      t1, t1, t0                      # carry
        xor     t0, \a2, \b2
        and     t2, \a2, \b2
        xor     t4, t0, \c2
        and     t0, t0, \c2
        or      t2, t2, t0                      # fours
        and     t0, t4, t1
        xor     t4, t4, t1                      # twos
        xor     t2, t2, t0                      # 4 <= n < 8; other fours mean n >= 8
        and     t0, t3, t4                      # without fours, n = 3
        or      t1, t3, t4
        not     t1, t1
        and     t1, t1, \cells                  # with fours, n = 4 and alive
        xor     t1, t1, t0
        and     t1, t1, t2
        xor     t0, t0, t1                      # t2 selects between the two
        sw      t0, \address
        .endm

        .macro  STEP_ROW al, al1, al2, ah, ah1, ah2, bl, bl1, bl2, bh, bh1, bh2, cl, cl1, cl2, ch, ch1, ch2
        READ_ROW 8(a0), \cl, \cl1, \cl2, \ch, \ch1, \ch2
        andi    t0, a2, 7
        beqz    t0, .Lskip\@                    # nothing alive here or next to it
        EVOLVE  \al1, \al2, \bl, \bl1, \bl2, \cl1, \cl2, 0(a0)
        EVOLVE  \ah1, \ah2, \bh, \bh1, \bh2, \ch1, \ch2, 4(a0)
.Lskip\@:
        addi    a0, a0, 8
        beq     a0, a1, generation
        .endm

step:
        la      a0, grid
        la      a1, grid_end
        lw      t0, 0(a0)                       # below the last row is the old row 0
        lw      t1, 4(a0)
        sw      t0, 0(a1)
        sw      t1, 4(a1)
        li      a2, 0
        READ_ROW -8(a1), s1, s2, s3, s4, s5, s6
        READ_ROW 0(a0), s7, s8, s9, s10, s11, a3
1:      WITH_ROWS STEP_ROW
        j       1b
