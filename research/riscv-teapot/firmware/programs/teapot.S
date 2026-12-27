# A rotating wireframe Utah teapot, with hidden lines removed, on the 128x128
# redstone screen of Teapot-1.
#
# The view is orthographic, tilted by asin(1/4) = 14.5 degrees. With a point at
# radius r, angle a and height h, turned by theta:
#
#     dx = r * cos(a + theta)              screen x = 64 + dx
#     dz = r * sin(a + theta)  (to viewer) screen y = Y(h) + dz / 4
#
# Hidden lines are removed with the painter's algorithm. Body, spout and handle
# are stacks of convex segments, painted from far to near. Painting a segment
# means blanking the area of its visible faces, then drawing their edges, so
# whatever was drawn behind it disappears:
#
#   1. spout and handle faces on the far side of the axis
#   2. the body, bottom to top: the viewer looks down, so upper parts are nearer
#   3. spout and handle faces on the near side of the axis
#
# A face is visible when sin(face angle + theta) exceeds a precomputed
# threshold. programs/teapot_data.inc describes the mesh format.
#
#     s0  MMIO base            s6  visible faces of the segment, one bit each
#     s1  theta, 0..255        s7  first row of the area to blank
#     s2  edge routine         s8  faces around the segment
#     s3  segment record       s9  points with a line along the segment
#     s4  screen points        s10 segments left
#     s5  rows                 s11 distance to the next segment record
#     gp, tp   paint only faces with (center angle + theta) & gp == tp

        .include "platform.inc"

        .equ    FRAMES,    24                   # per turn
        .equ    TURN_STEP, 0x4000 / FRAMES + 1  # theta with 6 fraction bits
        .equ    FAR,       0x80                 # sin is negative for these angles

        .data
turn:   .word   0
        .include "teapot_data.inc"
        .align  2
# Working memory after the program's data.
        .equ    rows,      .                    # per screen row: leftmost x - 128, rightmost x
        .equ    points,    rows + 129 * 8       # x | y << 8 of every vertex

        .text
start:
        li      sp, STACK_TOP
        li      s0, MMIO_BASE
        la      s5, rows
frame:
        la      t0, turn
        lw      t1, 0(t0)
        srli    s1, t1, 6
        li      t2, TURN_STEP
        add     t1, t1, t2
        li      t2, TURN_STEP * FRAMES
        bne     t1, t2, 1f
        li      t1, 0
1:      sw      t1, 0(t0)

        FRAME_BEGIN s0, t0
        call    transform
        li      gp, 0x80
        li      tp, FAR
        call    draw_tubes
        li      gp, 0
        li      tp, 0
        la      a0, body
        li      a1, 0
        call    draw_mesh
        li      gp, 0x80
        call    draw_tubes
        FRAME_END s0, t0
        j       frame

# ---------------------------------------------------------------------------
# transform: turn and project every vertex into `points`.
transform:
        la      a2, vertices
        la      a3, vertices_end
        la      a4, points
        li      a5, 64 << 11 | 1 << 10          # screen center, and rounding
1:      lw      t0, 0(a2)
        addi    a2, a2, 4
        add     t1, t0, s1
        sw      t1, TRIG_ANGLE(s0)              # only bits 7:0 count
        slli    t1, t0, 14
        srli    t1, t1, 22                      # radius, 3 fraction bits
        sw      t1, MUL_A(s0)
        lw      t1, TRIG_COS(s0)
        sw      t1, MUL_B(s0)
        lw      a0, MUL_LO(s0)                  # dx, 11 fraction bits
        lw      t1, TRIG_SIN(s0)
        sw      t1, MUL_B(s0)
        lw      a1, MUL_LO(s0)                  # dz, 11 fraction bits
        add     a0, a0, a5
        srai    a0, a0, 11
        srli    t0, t0, 22                      # Y(h), 3 fraction bits
        slli    t0, t0, 8
        srai    a1, a1, 2
        add     t0, t0, a1
        addi    t0, t0, 1 << 10
        srai    t0, t0, 11
        slli    t0, t0, 8
        or      t0, t0, a0
        sw      t0, 0(a4)
        addi    a4, a4, 4
        bne     a2, a3, 1b
        ret

# ---------------------------------------------------------------------------
# Paint the parts of spout and handle selected by gp and tp. Their segments are
# stored from the body outwards: far to near for the tube that points at the
# viewer, near to far for the other one.
draw_tubes:
        addi    sp, sp, -4
        sw      ra, 0(sp)
        la      a0, spout
        andi    a1, s1, 0x80
        call    draw_mesh
        la      a0, handle
        andi    a1, s1, 0x80
        xori    a1, a1, 0x80
        call    draw_mesh
        lw      ra, 0(sp)
        addi    sp, sp, 4
        ret

# draw_mesh: a0 = mesh, a1 = nonzero to paint the last segment first.
draw_mesh:
        addi    sp, sp, -4
        sw      ra, 0(sp)
        lw      s8, 0(a0)
        lw      s10, 4(a0)
        addi    s3, a0, 8
        slli    s11, s8, 2
        addi    s11, s11, 4
        beqz    a1, segment
        addi    t0, s10, -1
        sw      t0, MUL_A(s0)
        sw      s11, MUL_B(s0)
        lw      t0, MUL_LO(s0)
        add     s3, s3, t0
        neg     s11, s11

segment:
        li      s6, 0
        li      t2, 1
        addi    a2, s3, 4
1:      lw      t0, 0(a2)
        addi    a2, a2, 4
        srli    t1, t0, 8
        add     t1, t1, s1
        and     t1, t1, gp
        bne     t1, tp, 2f                      # on the wrong side of the axis
        add     t1, t0, s1
        sw      t1, TRIG_ANGLE(s0)
        lw      t1, TRIG_SIN(s0)
        srai    t0, t0, 20
        bge     t0, t1, 2f                      # turned away
        or      s6, s6, t2
2:      slli    t2, t2, 1
        srl     t1, t2, s8
        beqz    t1, 1b
        beqz    s6, next_segment

        lw      s9, 0(s3)
        slli    s4, s9, 16
        srli    s4, s4, 16
        la      t0, points
        add     s4, s4, t0
        srli    s9, s9, 16

        addi    t0, s8, -1                      # bit j: face j - 1 is visible
        srl     t0, s6, t0
        slli    t1, s6, 1
        or      t0, t0, t1
        addi    t1, t2, -1                      # t2 is 1 << s8 after the loop above
        and     t0, t0, t1
        or      t1, s6, t0
        and     t1, t1, s9
        xor     a4, s6, t0                      # the outline: visible next to hidden
        or      s9, a4, t1                      # is always drawn

        la      s2, trace_edge                  # find the area of the visible faces
        li      s7, 128
        call    each_edge
        call    blank_area

        la      s2, draw_line
        mv      a4, s9
        call    each_edge

next_segment:
        add     s3, s3, s11
        addi    s10, s10, -1
        bnez    s10, segment
        lw      ra, 0(sp)
        addi    sp, sp, 4
        ret

# each_edge: call s2 with a0, a1 = end points of both rings' edges of every
# visible face, and of every lengthwise edge in the bit mask a4.
each_edge:
        addi    sp, sp, -4
        sw      ra, 0(sp)
        mv      a3, s6
        mv      a5, s4
        slli    a6, s8, 2
        addi    a6, a6, 4
        add     a6, a6, s4                      # the same point on the next ring
1:      andi    t0, a3, 1
        beqz    t0, 2f
        lw      a0, 0(a5)
        lw      a1, 4(a5)
        jalr    s2
        lw      a0, 0(a6)
        lw      a1, 4(a6)
        jalr    s2
2:      andi    t0, a4, 1
        beqz    t0, 3f
        lw      a0, 0(a5)
        lw      a1, 0(a6)
        jalr    s2
3:      addi    a5, a5, 4
        addi    a6, a6, 4
        srli    a3, a3, 1
        srli    a4, a4, 1
        or      t0, a3, a4
        bnez    t0, 1b
        lw      ra, 0(sp)
        addi    sp, sp, 4
        ret

# ---------------------------------------------------------------------------
# Edge routines: a0, a1 = end points. They clobber a0, a1 and t0-t6.

draw_line:
        beq     a0, a1, 1f
        slli    a1, a1, 16
        or      a0, a0, a1
        GPU_WAIT s0, t0
        sw      a0, FB_LINE_PACKED(s0)
1:      ret

# trace_edge: widen `rows` to include the edge, and lower s7 to its first row.
trace_edge:
        srli    t0, a0, 8
        srli    t1, a1, 8
        bge     t1, t0, 1f                      # go downwards
        mv      t2, a0
        mv      a0, a1
        mv      a1, t2
        mv      t2, t0
        mv      t0, t1
        mv      t1, t2
1:      bge     t0, s7, 2f
        mv      s7, t0
2:      andi    a0, a0, 127
        andi    a1, a1, 127
        sub     a1, a1, a0
        sub     t1, t1, t0
        slli    t0, t0, 3
        add     t0, t0, s5
        slli    a0, a0, 16
        slli    t2, a1, 16                      # step in x, 16 fraction bits
        li      t6, 0                           # step in rows
        beqz    t1, 4f                          # level: just visit both ends
        slli    t2, t1, 2
        la      t3, reciprocal
        add     t2, t2, t3
        lw      t2, 0(t2)
        sw      t2, MUL_A(s0)
        sw      a1, MUL_B(s0)
        lw      t2, MUL_LO(s0)
        li      t6, 8
        lui     t3, 8                           # round to the nearest pixel
        add     a0, a0, t3
        j       3f
4:      li      t1, 1
3:      srli    t3, a0, 16
        addi    t4, t3, -128
        lw      t5, 0(t0)
        bge     t4, t5, 5f
        sw      t4, 0(t0)
5:      lw      t5, 4(t0)
        bge     t5, t3, 6f
        sw      t3, 4(t0)
6:      add     a0, a0, t2
        add     t0, t0, t6
        addi    t1, t1, -1
        bgez    t1, 3b
        ret

# blank_area: clear the traced area to dark, and `rows` to empty.
blank_area:
        GPU_WAIT s0, t0
        sw      zero, FB_COLOR(s0)
        slli    t1, s7, 3
        add     t1, t1, s5
        slli    t2, s7, 24
        slli    t0, s7, 8
        or      t2, t2, t0                      # y of both ends
        li      t6, 0x01000100
1:      lw      t3, 4(t1)
        beqz    t3, 2f                          # an empty row ends the area
        lw      t4, 0(t1)
        sw      zero, 0(t1)
        sw      zero, 4(t1)
        addi    t4, t4, 128
        slli    t3, t3, 16
        or      t3, t3, t4
        or      t3, t3, t2
        GPU_WAIT s0, t0
        sw      t3, FB_LINE_PACKED(s0)
        add     t2, t2, t6
        addi    t1, t1, 8
        j       1b
2:      GPU_WAIT s0, t0
        li      t0, 1
        sw      t0, FB_COLOR(s0)
        ret
