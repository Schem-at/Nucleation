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
above:  .space  8                               # old copy of the row above
first:  .space  8                               # old copy of row 0

        .text
start:
        li      sp, STACK_TOP
        li      s0, MMIO_BASE
generation:
        call    draw_grid
        call    step
        j       generation

# ---------------------------------------------------------------------------
# draw_grid: draw every live cell as two 2-pixel lines and present the frame.
draw_grid:
        GPU_WAIT s0, t0
        sw      zero, FB_CLEAR(s0)
        la      a0, grid
        li      a1, 0                           # x0 | y0 << 8 of the current word
        li      t6, 0x01000100                  # one pixel down, both endpoints
        li      a5, ROWS * 2 << 8
draw_word:
        lw      t1, 0(a0)
        addi    a0, a0, 4
        slli    t2, a1, 16                      # line from (x, y) to (x + 1, y)
        or      t2, t2, a1
        li      t0, 0x00010000
        add     t2, t2, t0
        beqz    t1, 3f
1:      andi    t0, t1, 1
        beqz    t0, 2f
        GPU_WAIT s0, t0
        sw      t2, DRAW_LINE(s0)
        add     t3, t2, t6
        GPU_WAIT s0, t0
        sw      t3, DRAW_LINE(s0)
2:      li      t0, 0x00020002                  # next cell
        add     t2, t2, t0
        srli    t1, t1, 1
        bnez    t1, 1b
3:      xori    a1, a1, 64                      # other half of the row
        andi    t0, a1, 64
        bnez    t0, draw_word
        addi    a1, a1, 0x200                   # next row, two pixels down
        bne     a1, a5, draw_word
        GPU_WAIT s0, t0
        sw      zero, FB_SWAP(s0)
        ret

# ---------------------------------------------------------------------------
# step: advance one generation in place. Rows are rewritten top to bottom, so
# the old row above and the old row 0 are kept aside.
#
#   s1 row pointer    s2,s3 row above    s4,s5 this row    s6,s7 row below
step:
        addi    sp, sp, -4
        sw      ra, 0(sp)
        la      s1, grid
        la      s8, above                       # end of the grid
        lw      s2, -8(s8)                      # the row above row 0 is the last row
        lw      s3, -4(s8)
        lw      s4, 0(s1)
        lw      s5, 4(s1)
        sw      s4, first - above(s8)
        sw      s5, first - above + 4(s8)
step_row:
        addi    t0, s1, 8
        bne     t0, s8, 1f
        addi    t0, s8, first - above           # below the last row is old row 0
1:      lw      s6, 0(t0)
        lw      s7, 4(t0)

        mv      a0, s2                          # low word: neighbour is the high word
        mv      a1, s3
        mv      a2, s4
        mv      a3, s5
        mv      a4, s6
        mv      a5, s7
        call    evolve
        mv      s9, a0
        mv      a0, s3                          # high word: neighbour is the low word
        mv      a1, s2
        mv      a2, s5
        mv      a3, s4
        mv      a4, s7
        mv      a5, s6
        call    evolve
        sw      s9, 0(s1)
        sw      a0, 4(s1)

        mv      s2, s4
        mv      s3, s5
        mv      s4, s6
        mv      s5, s7
        addi    s1, s1, 8
        bne     s1, s8, step_row
        lw      ra, 0(sp)
        addi    sp, sp, 4
        ret

# evolve: next state of 32 cells.
#   a0,a1 = row above (this word, other word); a2,a3 = this row; a4,a5 = below
#   -> a0 = next state. Clobbers a1-a7, t0-t6.
#
# With two words per row, the word to the left and the word to the right on the
# torus are the same one.

# \west and \east = the row shifted by one column each way.
        .macro  SHIFTED word, other, west, east, tmp
        slli    \west, \word, 1
        srli    \tmp, \other, 31
        or      \west, \west, \tmp
        srli    \east, \word, 1
        slli    \tmp, \other, 31
        or      \east, \east, \tmp
        .endm

# Bitwise full adder: \a + \b + \c -> sum in \a, carry in \c. Clobbers \b, \tmp.
        .macro  ADD3 a, b, c, tmp
        xor     \tmp, \a, \b
        and     \b, \a, \b
        xor     \a, \tmp, \c
        and     \c, \tmp, \c
        or      \c, \b, \c
        .endm

evolve:
        SHIFTED a0, a1, t0, t1, a6
        ADD3    t0, t1, a0, a6                  # above: ones t0, twos a0
        SHIFTED a4, a5, t2, t3, a6
        ADD3    t2, t3, a4, a6                  # below: ones t2, twos a4
        SHIFTED a2, a3, t4, t5, a6
        xor     a1, t4, t5                      # beside: ones a1, twos a3
        and     a3, t4, t5
        ADD3    t0, t2, a1, a6                  # total ones t0, carry a1
        ADD3    a0, a4, a3, a6                  # twos a0, fours a3
        # The count is t0 + 2 * (a0 + a1) + 4 * a3. A cell lives when the count is
        # 3, or 2 and it is already alive: exactly one two, and no fours.
        xor     a0, a0, a1
        not     a3, a3
        and     a0, a0, a3
        or      t0, t0, a2
        and     a0, a0, t0
        ret
