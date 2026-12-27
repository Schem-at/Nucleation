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
#     s2  FB_STATUS when idle  s8  faces around the segment
#     s3  segment record       s9  points with a line along the segment
#     s4  screen points        s10 segments left
#     s5  rows                 s11 distance to the next segment record
#     a7  reciprocal           gp, tp   paint only faces with
#                              (center angle + theta) & gp == tp

        .include "platform.inc"

        .equ    FRAMES,    24                   # per turn
        .equ    TURN_STEP, 0x4000 / FRAMES + 1  # theta with 6 fraction bits
        .equ    FAR,       0x80                 # sin is negative for these angles

        .data
turn:   .word   0
        .include "teapot_data.inc"
        .align  2
# Working memory after the program's data.
        .equ    rows,      .                    # per screen row: leftmost x, rightmost x
        .equ    points,    rows + 129 * 8       # x | y << 8 of every vertex

        .text
start:
        li      sp, STACK_TOP
        li      s0, MMIO_BASE
        la      s5, rows
        la      a7, reciprocal
        mv      t0, s5                          # DMEM holds zeros here
        li      t1, 128
        addi    t2, s5, 128 * 8
1:      sw      t1, 0(t0)
        addi    t0, t0, 8
        bne     t0, t2, 1b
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
        GPU_READY s0, s2, t0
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
        li      a5, 64 << 8 | 1 << 7            # screen center, and rounding
        li      a6, 0x7F00
1:      lw      t0, 0(a2)
        add     t1, t0, s1
        sw      t1, TRIG_ANGLE(s0)              # only bits 7:0 count
        srli    t0, t0, 16                      # radius, 8 fraction bits
        lw      t1, TRIG_COS(s0)
        MULQ    a0, t0, t1                      # dx, 8 fraction bits
        lw      t1, TRIG_SIN(s0)
        sw      t1, MUL_B(s0)
        lw      a1, MUL_Q8(s0)                  # dz, 8 fraction bits
        lw      t0, 4(a2)                       # Y(h) and rounding, 8 fraction bits
        add     a0, a0, a5
        srai    a0, a0, 8
        srai    a1, a1, 2
        add     t0, t0, a1
        and     t0, t0, a6
        or      t0, t0, a0
        sw      t0, 0(a4)
        addi    a2, a2, 8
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
        slli    t0, t0, 8
        MULQ    t0, t0, s11
        add     s3, s3, t0
        neg     s11, s11

segment:
        li      s6, 0
        li      t2, 1
        addi    a2, s3, 4
        slli    a3, s8, 2
        add     a3, a3, a2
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
        bne     a2, a3, 1b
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

        li      s7, 128
        call    trace_edges
        call    blank_area
        call    draw_edges

next_segment:
        add     s3, s3, s11
        addi    s10, s10, -1
        bnez    s10, segment
        lw      ra, 0(sp)
        addi    sp, sp, 4
        ret

# ---------------------------------------------------------------------------
# trace_edges: widen `rows` to hold the visible faces, and set s7 to its first
# row. The edges are those of both rings and the lengthwise ones in the mask a4.
trace_edges:
        mv      a3, s6
        mv      a5, s4
        slli    a6, s8, 2
        addi    a6, a6, 4
        add     a6, a6, s4                      # the same point on the next ring
        lui     t6, 8                           # rounds to the nearest pixel
1:      andi    t0, a3, 1
        beqz    t0, 2f
        lw      a0, 0(a5)
        lw      a1, 4(a5)
        jal     t4, trace_edge
        lw      a0, 0(a6)
        lw      a1, 4(a6)
        jal     t4, trace_edge
2:      andi    t0, a4, 1
        beqz    t0, 3f
        lw      a0, 0(a5)
        lw      a1, 0(a6)
        jal     t4, trace_edge
3:      addi    a5, a5, 4
        addi    a6, a6, 4
        srli    a3, a3, 1
        srli    a4, a4, 1
        or      t0, a3, a4
        bnez    t0, 1b
        ret

# trace_edge: a0, a1 = end points, t4 = return address. Clobbers a0, a1, t0-t3, t5.
trace_edge:
        bge     a1, a0, 1f                      # go downwards
        mv      t2, a0
        mv      a0, a1
        mv      a1, t2
1:      srli    t0, a0, 8
        bge     t0, s7, 2f
        mv      s7, t0
2:      srli    t1, a1, 8
        sub     t1, t1, t0                      # rows
        slli    t0, t0, 3
        add     t0, t0, s5
        andi    a0, a0, 127
        andi    a1, a1, 127
        beqz    t1, 6f
        sub     a1, a1, a0
        slli    t1, t1, 3
        add     t5, t1, a7
        lw      t3, 0(t5)                       # the reciprocal's upper and lower half,
        lw      t2, 4(t5)                       # 8 bits each, to keep the products small
        slli    a1, a1, 8
        MULQ    t3, a1, t3
        sw      t2, MUL_B(s0)
        lw      t2, MUL_Q8(s0)
        slli    t3, t3, 8
        add     t2, t2, t3                      # step in x, 16 fraction bits
        slli    a0, a0, 16
        add     a0, a0, t6
        add     t1, t1, t0                      # last row
3:      srli    t3, a0, 16
        lw      t5, 0(t0)
        bge     t3, t5, 4f
        sw      t3, 0(t0)
4:      lw      t5, 4(t0)
        bge     t5, t3, 5f
        sw      t3, 4(t0)
5:      add     a0, a0, t2
        addi    t0, t0, 8
        bge     t1, t0, 3b
        jr      t4
6:      bge     a1, a0, 7f                      # level: only the ends matter
        mv      t2, a0
        mv      a0, a1
        mv      a1, t2
7:      lw      t5, 0(t0)
        bge     a0, t5, 8f
        sw      a0, 0(t0)
8:      lw      t5, 4(t0)
        bge     t5, a1, 9f
        sw      a1, 4(t0)
9:      jr      t4

# blank_area: clear the traced area to dark, and `rows` to empty.
blank_area:
        GPU_POLL s0, s2, t0
        sw      zero, FB_COLOR(s0)
        slli    t1, s7, 3
        add     t1, t1, s5
        slli    t2, s7, 24
        slli    t0, s7, 8
        or      t2, t2, t0                      # y of both ends
        li      t6, 0x01000100
        li      t5, 128
        lw      t3, 4(t1)
1:      lw      t4, 0(t1)
        sw      t5, 0(t1)
        sw      zero, 4(t1)
        slli    t3, t3, 16
        or      t3, t3, t4
        or      t3, t3, t2
        GPU_POLL s0, s2, t0
        sw      t3, FB_LINE_PACKED(s0)
        add     t2, t2, t6
        addi    t1, t1, 8
        lw      t3, 4(t1)
        bnez    t3, 1b                          # an empty row ends the area
        GPU_POLL s0, s2, t0
        li      t0, 1
        sw      t0, FB_COLOR(s0)
        ret

# draw_edges: draw the edges of both rings of every visible face, and the
# lengthwise ones in the mask s9, which is lost.
        .macro  EDGE from, to
        lw      a0, \from
        lw      a1, \to
        beq     a0, a1, .Ldot\@
        slli    a1, a1, 16
        or      a0, a0, a1
        GPU_POLL s0, s2, t0
        sw      a0, FB_LINE_PACKED(s0)
.Ldot\@:
        .endm

draw_edges:
        mv      a5, s4
        slli    a6, s8, 2
        addi    a6, a6, 4
        add     a6, a6, s4
1:      andi    t0, s6, 1
        beqz    t0, 2f
        EDGE    0(a5), 4(a5)
        EDGE    0(a6), 4(a6)
2:      andi    t0, s9, 1
        beqz    t0, 3f
        EDGE    0(a5), 0(a6)
3:      addi    a5, a5, 4
        addi    a6, a6, 4
        srli    s6, s6, 1
        srli    s9, s9, 1
        or      t0, s6, s9
        bnez    t0, 1b
        ret
