# The teapot for a computer simulated block by block: under 1,000 instructions and
# under 1,000 line pixels per frame, and it fits in 512 words of IMEM and of DMEM.
#
# A frame takes such a machine some 13 million game ticks, most of them in the
# graphics unit. There a line pixel costs one step and a product 25, so this
# program never multiplies. The view is that of teapot.S; the pot turns in 16 steps.
#
# Every point is c + r * U + w * V, for a point at r along and w across the
# direction it is turned to, where
#
#     U = cos << 16 | sin / 4      V = -sin << 16 | cos / 4      c = the axis there
#
# and the upper half is the screen x with 9 fraction bits, the lower the screen y
# with 8. (r and w count half pixels.) A carry between the halves is a part of the
# sum like any other, because the lower half of the result is a row and never
# negative. From one point to the next r changes little, and that takes one or two
# additions of 1, 2, 4, 8 or 16 times U.
#
# Hidden lines are not erased but never drawn. For each frame there is a mask of the
# lines that show whole. Of a line that is covered in part, the rest comes from a
# list of finished lines. tools/gen_teapot_live.py makes both, and also the code
# that visits the points, RIB_PATH, SPOUT_PATH and HANDLE_PATH.
#
#     s0  MMIO base              s4 s5 s7 s8 s9  1, 2, 4, 8, 16 times U
#     s1  FB_STATUS when idle    s6              0x7F00, the bits of a row
#     s2  theta, 0..255          s10             V
#     s3  next word of `frames`  s11             ribs, then finished lines left
#     a2  mask of the lines to draw, the next one in bit 31
#
# No stack, and nothing is ever written to DMEM.

        .include "platform.inc"

# Draw line \value if bit 31 of the mask is set, and go on to the next bit.
        .macro  DRAW value
        bgez    a2, .Lhidden\@
        GPU_POLL s0, s1, t0
        sw      \value, FB_LINE_PACKED(s0)
.Lhidden\@:
        slli    a2, a2, 1
        .endm

# t1 = x | y << 8 of position \pos.
        .macro  PIXEL pos
        srli    t1, \pos, 25
        and     t2, \pos, s6
        or      t1, t1, t2
        .endm

# Start a chain of lines at position \pos. \last keeps its latest corner, shifted by 16.
        .macro  CORNER last, pos
        PIXEL   \pos
        slli    \last, t1, 16
        .endm

# Continue it to position \pos.
        .macro  NEXT last, pos
        PIXEL   \pos
        or      t2, t1, \last
        slli    \last, t1, 16
        DRAW    t2
        .endm

# Draw the finished line at \offset(a0).
        .macro  COVERED offset
        lw      t1, \offset(a0)
        DRAW    t1
        .endm

# A line between the latest corners of two chains.
        .macro  RUNG from, to
        srli    t1, \from, 16
        or      t1, t1, \to
        DRAW    t1
        .endm

# Set the multiples of U for the angle in \angle.
        .macro  TURN angle
        sw      \angle, TRIG_ANGLE(s0)
        lw      s4, TRIG_COS(s0)
        lw      t0, TRIG_SIN(s0)
        slli    s4, s4, 16
        addi    t0, t0, 4
        srai    t0, t0, 3
        add     s4, s4, t0
        slli    s5, s4, 1
        slli    s7, s4, 2
        slli    s8, s4, 3
        slli    s9, s4, 4
        .endm

        .data
        .include "teapot_live_data.inc"

        .text
start:
        lui     s0, MMIO_BASE >> 12
        li      s6, 0x7F00
turn:
        la      s3, frames
        li      s2, 0
frame:
        GPU_WAIT s0, t0
        sw      zero, FB_COLOR(s0)
        li      t0, CMD_CLEAR
        sw      t0, FB_CMD(s0)
        GPU_READY s0, s1, t1
        sw      t0, FB_COLOR(s0)

        # The body: first the lines that always show.
        la      a0, body
        li      a1, (covered - body) / 4
        jal     ra, draw_lines
        lw      a2, 0(s3)
        COVERED_LINES

        # Its ribs.
        lw      a2, 4(s3)
        li      s11, RIBS
        mv      a7, s2
rib:
        srli    t0, a2, 32 - RIB_LINES
        beqz    t0, 1f                          # nothing of it shows
        TURN    a7
        RIB_PATH
        j       2f
1:      slli    a2, a2, RIB_LINES
2:      addi    a7, a7, RIB_STEP
        addi    s11, s11, -1
        bnez    s11, rib

        # Spout and handle.
        TURN    s2
        lw      s10, TRIG_SIN(s0)
        lw      t0, TRIG_COS(s0)
        slli    s10, s10, 16
        addi    t0, t0, 4
        srai    t0, t0, 3
        sub     s10, t0, s10
        lw      a2, 8(s3)
        beqz    a2, 1f
        SPOUT_PATH
1:      lw      a2, 12(s3)
        andi    s11, a2, 0xFF
        srli    t0, a2, 8
        beqz    t0, 1f
        HANDLE_PATH
1:
        # What is left of the lines that are covered in part.
        addi    a0, s3, 16
        mv      a1, s11
        beqz    a1, 1f
        jal     ra, draw_lines
1:      mv      s3, a0

        FRAME_END s0, t0
        addi    s2, s2, STEP
        andi    s2, s2, 255
        bnez    s2, frame
        j       turn

# ---------------------------------------------------------------------------
# draw_lines: draw the a1 > 0 finished lines at a0, which ends behind them.
draw_lines:
        neg     t0, a1                          # enter the unrolled loop so that
        andi    t0, t0, 7                       # it ends with the last line
        slli    t1, t0, 2
        sub     a0, a0, t1
        slli    t0, t0, 4
        la      t1, 1f
        add     t0, t0, t1
        addi    a1, a1, 7
        srli    a1, a1, 3
        jr      t0
        .macro  LINE offset
        lw      t1, \offset(a0)
        GPU_POLL s0, s1, t0
        sw      t1, FB_LINE_PACKED(s0)
        .endm
1:      LINE    0
        LINE    4
        LINE    8
        LINE    12
        LINE    16
        LINE    20
        LINE    24
        LINE    28
        addi    a0, a0, 32
        addi    a1, a1, -1
        bnez    a1, 1b
        ret

# ---------------------------------------------------------------------------
# section: draw the three edges of a tube from its last section to this one.
#
#   a0 middle of its pair of corners    a1 the third corner, its ridge
#   a6 distance of the pair from a0     a3 a4 a5 the chains of left, ridge, right
section:
        sub     t3, a0, a6
        NEXT    a3, t3
        NEXT    a4, a1
        add     t3, a0, a6
        NEXT    a5, t3
        ret

# first_section: the same for the end of a tube, which only starts the chains.
first_section:
        sub     t3, a0, a6
        CORNER  a3, t3
        CORNER  a4, a1
        add     t3, a0, a6
        CORNER  a5, t3
        ret
