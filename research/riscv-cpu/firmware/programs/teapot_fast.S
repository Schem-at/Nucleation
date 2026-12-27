# The teapot of teapot.S in a sixteenth of the instructions, for hardware that is
# simulated tick by tick: a rotating wireframe with hidden lines removed.
#
# View and turn are those of teapot.S. Ribs, spout and handle are turned and
# projected here for every frame. What teapot.S also computes, this program looks
# up: which edges show, and which area to blank. Hence the turn has 32 fixed steps.
# tools/gen_teapot_fast.py explains the tables.
#
#   1. draw the far one of spout and handle
#   2. blank the rows where the body is in front of it
#   3. draw the outline and rings of the body, then its ribs
#   4. blank the area of the near one of spout and handle, and draw it
#
# One multiplication gives both coordinates. A point at x along a direction and y
# across it has the screen position c + x * U + y * V, where
#
#     U = cos << 16 | sin / 4      V = -sin << 16 | cos / 4      c = the axis there
#
# and the upper half is the screen x with 9 fraction bits, the lower the screen y
# with 8. A carry between the halves is a part of the sum like any other, because
# the lower half of the result is a row and never negative.
#
#     s0  MMIO base              s4  U
#     s1  FB_STATUS when idle    s5  V
#     s2  theta, 0..255          s6  0x7F00, the bits of a row
#     s3  next word of `frames`
#
# No stack, and nothing is ever written to DMEM.

        .include "platform.inc"

        .equ    STEP,      256 / 32
        .equ    RIB_STEP,  32                   # 8 ribs
        .equ    RIB_LINE,  13 * 4               # bytes of code per line of a rib

        .data
        .include "teapot_fast_data.inc"

# Start drawing with color \value.
        .macro  COLOR value
        GPU_POLL s0, s1, t0
        li      t0, \value
        sw      t0, FB_COLOR(s0)
        .endm

# \u = U for the angle in \angle.
        .macro  FACTOR u, angle, tmp
        sw      \angle, TRIG_ANGLE(s0)
        lw      \u, TRIG_COS(s0)
        lw      \tmp, TRIG_SIN(s0)
        slli    \u, \u, 16
        addi    \tmp, \tmp, 4
        srai    \tmp, \tmp, 3
        add     \u, \u, \tmp
        .endm

# \out = x | y << 8 of screen position \pos, which is lost.
        .macro  PIXEL out, pos
        srli    \out, \pos, 25
        and     \pos, \pos, s6
        or      \out, \out, \pos
        .endm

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

        FACTOR  s4, s2, t0
        lw      s5, TRIG_SIN(s0)
        lw      t0, TRIG_COS(s0)
        slli    s5, s5, 16
        addi    t0, t0, 4
        srai    t0, t0, 3
        sub     s5, t0, s5

        jal     ra, draw_tube
        lw      a0, 0(s3)
        lw      a1, 4(s3)
        addi    s3, s3, 8
        beqz    a1, 1f
        COLOR   0
        jal     ra, draw_lines
        COLOR   1
1:
        la      a0, outline
        li      a1, OUTLINE_LINES
        jal     ra, draw_lines
        jal     ra, draw_ribs

        lw      a1, 0(s3)
        addi    a0, s3, 4
        COLOR   0
        jal     ra, draw_lines
        mv      s3, a0
        COLOR   1
        jal     ra, draw_tube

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
# draw_ribs: draw the visible part of all ribs.
draw_ribs:
        mv      a2, s2                          # angle of the rib
        la      a3, rib_parts
        slli    t0, s2, 1                       # 16 bytes for 8 of angle
        add     a3, a3, t0
        addi    a4, a3, 512

# \to = the corner at \offset(a0)
        .macro  RIB_CORNER to, offset
        lw      t1, \offset(a0)
        lw      t2, \offset + 4(a0)
        sw      t1, MUL_B(s0)
        lw      t1, MUL_LO(s0)
        add     t1, t1, t2
        PIXEL   \to, t1
        .endm

        .macro  RIB_LINE_TO from, to, offset    # RIB_LINE bytes
        RIB_CORNER \to, \offset
        slli    t1, \to, 16
        or      t1, t1, \from
        GPU_POLL s0, s1, t0
        sw      t1, FB_LINE_PACKED(s0)
        .endm

1:      lw      a1, 0(a3)                       # first corner
        lw      a0, 4(a3)                       # last corner
        lw      t3, 8(a3)                       # where to enter the code below
        FACTOR  t1, a2, t0
        sw      t1, MUL_A(s0)
        lw      t1, 0(a1)
        lw      t2, 4(a1)
        sw      t1, MUL_B(s0)
        lw      t1, MUL_LO(s0)
        add     t1, t1, t2
        PIXEL   t4, t1
        mv      t5, t4                          # the first line starts from either
        jr      t3
        RIB_LINE_TO t4, t5, -56
        RIB_LINE_TO t5, t4, -48
        RIB_LINE_TO t4, t5, -40
        RIB_LINE_TO t5, t4, -32
        RIB_LINE_TO t4, t5, -24
        RIB_LINE_TO t5, t4, -16
        RIB_LINE_TO t4, t5, -8
        RIB_LINE_TO t5, t4, 0
rib_end:
        addi    a3, a3, 2 * RIB_STEP
        addi    a2, a2, RIB_STEP
        bne     a3, a4, 1b
        ret

# ---------------------------------------------------------------------------
# draw_tube: draw the edges of spout or handle that `frames` lists next.
#
#   a0 section    a1 pairs left    a2 edges, the next one in bit 31
#   a3-a6 corners of the previous section, a7 t2 t3 t4 of this one, and in the
#   next section the other way round; t5 t6 gp tp = this one's shifted by 16

        .macro  EDGE from, to
        bgez    a2, .Lhidden\@
        or      t1, \from, \to
        GPU_POLL s0, s1, t0
        sw      t1, FB_LINE_PACKED(s0)
.Lhidden\@:
        slli    a2, a2, 1
        .endm

# Two corners on either side of the plane of the tube; s7 = y * V.
        .macro  PAIR left, right, left_hi, right_hi, offset
        lw      t0, \offset(a0)
        lw      t1, \offset + 4(a0)
        sw      t0, MUL_B(s0)
        lw      t0, MUL_LO(s0)
        add     t0, t0, t1
        sub     t1, t0, s7
        add     t0, t0, s7
        PIXEL   \left, t1
        PIXEL   \right, t0
        slli    \left_hi, \left, 16
        slli    \right_hi, \right, 16
        .endm

        .macro  SECTION p0, p1, p2, p3, q0, q1, q2, q3, offset
        lw      t0, \offset(a0)
        sw      s5, MUL_A(s0)
        sw      t0, MUL_B(s0)
        lw      s7, MUL_LO(s0)
        sw      s4, MUL_A(s0)
        PAIR    \q0, \q1, t5, t6, \offset + 4
        PAIR    \q3, \q2, tp, gp, \offset + 12
        EDGE    \p0, t5                         # from the section before
        EDGE    \p1, t6
        EDGE    \p2, gp
        EDGE    \p3, tp
        EDGE    \q0, t6                         # around
        EDGE    \q1, gp
        EDGE    \q2, tp
        EDGE    \q3, t5
        .endm

draw_tube:
        lw      a0, 0(s3)
        lw      a1, 4(s3)
        addi    s3, s3, 8
        beqz    a1, 2f
1:      lw      a2, 0(s3)
        addi    s3, s3, 4
        SECTION a3, a4, a5, a6, a7, t2, t3, t4, 0
        SECTION a7, t2, t3, t4, a3, a4, a5, a6, 20
        addi    a0, a0, 40
        addi    a1, a1, -1
        bnez    a1, 1b
2:      ret
