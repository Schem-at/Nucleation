# A rotating wireframe Utah teapot on the 128x128 redstone screen.
#
# RV32I only: no multiply instruction, and memory is touched with LW/SW alone.
#
# The view is orthographic, tilted by asin(1/4) = 14.5 degrees. With a point at
# radius r, angle a and height h, turned by theta:
#
#     dx = r * cos(a + theta)              screen x = 64 + dx
#     dz = r * sin(a + theta)  (to viewer) screen y = Y(h) + dz / 4
#
# Y(h) is precomputed, so a vertex costs one shift-and-add loop. A face is
# visible when sin(face angle + theta) exceeds a precomputed threshold, so
# back-face removal is one table lookup and one compare. An edge is drawn when
# either face beside it is visible.
#
# Everything is drawn as a stack of closed rings. draw_band joins the previous
# ring to the current one:
#
#     s0  MMIO base            s6  visible faces above the previous ring
#     s1  theta, 0..255        s7  visible faces between previous and current
#     s2  SIN_LUT address      s8  points per ring
#     s4  previous ring        s9  which points get a line to the next ring
#     s5  current ring             gp  coordinate bits of a DRAW_LINE word

        .include "platform.inc"

        .equ    THETA_STEP, 8                   # 32 frames per turn
        .equ    HIDDEN,     0x8000              # point flag: behind the body
        .equ    BODY_SIDES, 16
        .equ    BODY_RIBS,  0x5555              # a rib at every second point

        .data
        .include "teapot_data.inc"
ring_a: .space  4 * (BODY_SIDES + 1)
ring_b: .space  4 * (BODY_SIDES + 1)

        .text
start:
        li      sp, STACK_TOP
        li      s0, MMIO_BASE
        li      s2, MMIO_BASE + SIN_LUT
        li      s1, 0
        li      gp, 0x7F7F7F7F

frame:
        GPU_WAIT s0, t0
        sw      zero, FB_CLEAR(s0)
        la      s4, ring_a
        la      s5, ring_b
        call    draw_body
        la      s3, tubes
        call    draw_tube                       # spout
        call    draw_tube                       # handle
        GPU_WAIT s0, t0
        sw      zero, FB_SWAP(s0)
        addi    s1, s1, THETA_STEP
        andi    s1, s1, 255
        j       frame

# ---------------------------------------------------------------------------
# Body and lid: RING_COUNT rings of 16 points. Four products give a quarter of
# the ring; the rest follows by turning (dx, dz) to (-dz, dx).
draw_body:
        addi    sp, sp, -4
        sw      ra, 0(sp)
        li      s8, BODY_SIDES
        li      s9, BODY_RIBS
        li      s6, 0
        la      s3, rings
        li      s10, RING_COUNT
body_ring:
        lw      s11, 0(s3)
        addi    s3, s3, 4
        li      a5, 0                           # byte offset of the point, 0..12
body_point:
        slli    a1, a5, 2                       # 16 angle units per point
        add     a1, a1, s1
        andi    a0, s11, 0xFF
        call    rotate
        srli    a2, s11, 8
        andi    a2, a2, 0xFF
        add     a4, s5, a5
        addi    a6, a4, 64
body_quarter:
        call    to_screen
        sw      a3, 0(a4)
        neg     t0, a1
        mv      a1, a0
        mv      a0, t0
        addi    a4, a4, 16
        bne     a4, a6, body_quarter
        addi    a5, a5, 4
        li      t0, 16
        bne     a5, t0, body_point

        srai    t3, s11, 20                     # visibility of the band above
        li      s7, 0
        addi    t0, s1, 16 * 15 + 8             # middle of the last face
        li      t1, BODY_SIDES
1:      andi    t2, t0, 255
        slli    t2, t2, 2
        add     t2, t2, s2
        lw      t2, 0(t2)
        slt     t2, t3, t2
        slli    s7, s7, 1
        or      s7, s7, t2
        addi    t0, t0, -16
        addi    t1, t1, -1
        bnez    t1, 1b

        call    draw_band
        addi    s10, s10, -1
        bnez    s10, body_ring
        j       last_ring

# ---------------------------------------------------------------------------
# Spout or handle. s3 points at the tube and is left at the next one.
draw_tube:
        addi    sp, sp, -4
        sw      ra, 0(sp)
        lw      s8, 0(s3)
        lw      s10, 4(s3)
        addi    s3, s3, 8
        li      s9, -1
        li      s6, 0
tube_section:
        mv      a4, s5
        slli    a5, s8, 2
        add     a5, a5, s5
tube_point:
        lw      t0, 0(s3)
        addi    s3, s3, 4
        srli    a2, t0, 16
        srli    a1, t0, 8
        add     a1, a1, s1
        andi    a0, t0, 0xFF
        call    rotate
        call    to_screen
        bgez    a1, 2f                          # nearer than the axis: visible
        srli    t0, a3, 10                      # behind: compare with the outline
        slli    t0, t0, 2
        la      t1, outline
        add     t0, t0, t1
        lw      t0, 0(t0)
        andi    t1, a3, 0xFF
        addi    t1, t1, -64
        bgez    t1, 1f
        neg     t1, t1
1:      bge     t1, t0, 2f
        li      t0, HIDDEN
        or      a3, a3, t0
2:      sw      a3, 0(a4)
        addi    a4, a4, 4
        bne     a4, a5, tube_point

        li      s7, 0
        li      t1, 1
1:      lw      t0, 0(s3)
        addi    s3, s3, 4
        add     t2, t0, s1
        andi    t2, t2, 255
        slli    t2, t2, 2
        add     t2, t2, s2
        lw      t2, 0(t2)
        srai    t0, t0, 20
        bge     t0, t2, 2f
        or      s7, s7, t1
2:      slli    t1, t1, 1
        srl     t2, t1, s8
        beqz    t2, 1b

        call    draw_band
        addi    s10, s10, -1
        bnez    s10, tube_section

# Close the final ring: nothing below it is visible. Shared function epilogue.
last_ring:
        li      s7, 0
        call    draw_band
        lw      ra, 0(sp)
        addi    sp, sp, 4
        ret

# ---------------------------------------------------------------------------
# rotate: a0 = radius, a1 = angle  ->  a0 = dx, a1 = dz, both with 8 fraction bits.
# Clobbers t0-t2.
rotate:
        andi    a1, a1, 255
        slli    a1, a1, 2
        add     a1, a1, s2
        lw      t0, COS_LUT - SIN_LUT(a1)
        lw      t1, 0(a1)
        mv      t2, a0
        li      a0, 0
        li      a1, 0
        beqz    t2, 3f
1:      slli    a7, t2, 31
        bgez    a7, 2f
        add     a0, a0, t0
        add     a1, a1, t1
2:      slli    t0, t0, 1
        slli    t1, t1, 1
        srli    t2, t2, 1
        bnez    t2, 1b
3:      ret

# to_screen: a0 = dx, a1 = dz, a2 = Y(h)  ->  a3 = x | y << 8. Clobbers t0.
to_screen:
        addi    t0, a1, 512
        srai    t0, t0, 10
        add     t0, t0, a2
        slli    a3, t0, 8
        addi    t0, a0, 128
        srai    t0, t0, 8
        addi    t0, t0, 64
        or      a3, a3, t0
        ret

# ---------------------------------------------------------------------------
# draw_band: draw the previous ring, and the ribs from it to the current ring;
# then the current ring becomes the previous one. Clobbers t0-t6, a0-a7.
draw_band:
        lw      t0, 0(s4)                       # close the previous ring
        slli    t1, s8, 2
        add     a5, s4, t1
        sw      t0, 0(a5)
        or      a0, s6, s7                      # bit j: ring edge j visible
        addi    t1, s8, -1
        srl     t1, s7, t1
        slli    a1, s7, 1
        or      a1, a1, t1
        or      a1, a1, s7
        and     a1, a1, s9                      # bit j: rib j visible
        mv      a4, s4
        sub     a6, s5, s4
1:      lw      t0, 0(a4)
        andi    t1, a0, 1
        beqz    t1, 2f
        lw      t1, 4(a4)
        jal     a7, draw_line
2:      andi    t1, a1, 1
        beqz    t1, 3f
        add     t1, a4, a6
        lw      t1, 0(t1)
        jal     a7, draw_line
3:      srli    a0, a0, 1
        srli    a1, a1, 1
        addi    a4, a4, 4
        bne     a4, a5, 1b
        mv      t0, s4
        mv      s4, s5
        mv      s5, t0
        mv      s6, s7
        ret

# draw_line: line from point t0 to point t1, unless they coincide or both are
# hidden. Returns through a7. Clobbers t1-t2.
draw_line:
        beq     t0, t1, 1f
        and     t2, t0, t1
        slli    t2, t2, 16
        bltz    t2, 1f
        slli    t1, t1, 16
        or      t1, t1, t0
        and     t1, t1, gp                      # drop the HIDDEN flags
        GPU_WAIT s0, t2
        sw      t1, DRAW_LINE(s0)
1:      jr      a7
