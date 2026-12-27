# A solid wireframe cube that bounces between two walls, tumbling as it goes.
#
# Nothing but the frame counter carries over from one frame to the next: the
# whole scene is a function of FRAME_COUNT mod 64, so the animation loops
# exactly. Shows what teapot.S does not use: true perspective with a reciprocal
# found by Newton's method on the hardware multiplier, FRAME_COUNT, and the
# unpacked drawing registers.
#
#     s0      MMIO base                   s2,s3,s4  x, y, z of the cube's x axis
#     s1      frame, 0..63                   s5,s6     y, z of its y axis
#     s10,s11 screen position of the center s7,s8,s9  x, y, z of its z axis

        .include "platform.inc"

        .equ    FLOOR,  121                     # screen row

        .data
# Three corners of each face, counterclockwise from outside. Corner bits 0, 1, 2 select the +x, +y, +z side.
faces:  .word   0x040602, 0x030705, 0x050401, 0x060703, 0x020301, 0x070604
# First corner | second corner << 8 | the two faces beside the edge << 16
        .equ    XN, 1 << 16
        .equ    XP, 2 << 16
        .equ    YN, 4 << 16
        .equ    YP, 8 << 16
        .equ    ZN, 16 << 16
        .equ    ZP, 32 << 16
edges:  .word   0 | 1 << 8 | YN | ZN, 2 | 3 << 8 | YP | ZN, 4 | 5 << 8 | YN | ZP, 6 | 7 << 8 | YP | ZP
        .word   0 | 2 << 8 | XN | ZN, 1 | 3 << 8 | XP | ZN, 4 | 6 << 8 | XN | ZP, 5 | 7 << 8 | XP | ZP
        .word   0 | 4 << 8 | XN | YN, 1 | 5 << 8 | XP | YN, 2 | 6 << 8 | XN | YP, 3 | 7 << 8 | XP | YP
edges_end:
        .equ    corners, .                      # screen x, y of the 8 corners

# \out = \a * \b, all with 8 fraction bits.
        .macro  MULQ out, a, b
        sw      \a, MUL_A(s0)
        sw      \b, MUL_B(s0)
        lw      \out, MUL_Q8(s0)
        .endm

# \out = \pos + round(\v * 16 * \recip): 8 + 16 fraction bits, 16 pixels per unit.
        .macro  PROJECT out, v, recip, pos, tmp
        slli    \v, \v, 4
        sw      \v, MUL_A(s0)
        sw      \recip, MUL_B(s0)
        lw      \out, MUL_LO(s0)
        lui     \tmp, 0x800
        add     \out, \out, \tmp
        srai    \out, \out, 24
        add     \out, \out, \pos
        .endm

        .text
start:
        li      s0, MMIO_BASE
frame:
        lw      s1, FRAME_COUNT(s0)
        andi    s1, s1, 63
        FRAME_BEGIN s0, t0

        # Across and back in 64 frames; the spin about y reverses at the walls.
        mv      t1, s1
        li      t0, 32
        blt     t1, t0, 1f
        li      t0, 64
        sub     t1, t0, t1
1:      slli    t0, t1, 3
        sub     t0, t0, t1
        srli    t0, t0, 2
        addi    s10, t0, 36                     # 36..92
        slli    t1, t1, 3                       # angle about y
        slli    t2, s1, 2                       # angle about x

        # One bounce in 16 frames: height = 7/8 * t * (16 - t), up to 56 pixels.
        andi    t3, s1, 15
        li      t4, 16
        sub     t4, t4, t3
        sw      t3, MUL_A(s0)
        sw      t4, MUL_B(s0)
        lw      t3, MUL_LO(s0)
        srli    t4, t3, 3
        sub     a7, t3, t4
        li      s11, FLOOR - 21                 # it lands flat, 16 * 4 / 3 pixels below its center
        sub     s11, s11, a7

        # Floor, and a shadow that shrinks as the cube rises.
        li      t0, FLOOR
        sw      zero, FB_X0(s0)
        sw      t0, FB_Y0(s0)
        li      t3, 127
        sw      t3, FB_X1(s0)
        sw      t0, FB_Y1(s0)
        li      t3, CMD_LINE
        sw      t3, FB_CMD(s0)
        srli    a7, a7, 2
        addi    a7, a7, -26                     # minus half the width
        add     t4, s10, a7
        sub     t5, s10, a7
        GPU_WAIT s0, t6
        sw      t4, FB_X0(s0)
        sw      t5, FB_X1(s0)
        addi    t0, t0, 3
        sw      t0, FB_Y0(s0)
        sw      t0, FB_Y1(s0)
        sw      t3, FB_CMD(s0)

        # The cube's axes: turned about y, then about x.
        sw      t1, TRIG_ANGLE(s0)
        lw      s7, TRIG_SIN(s0)
        lw      s2, TRIG_COS(s0)
        sw      t2, TRIG_ANGLE(s0)
        lw      s6, TRIG_SIN(s0)
        lw      s5, TRIG_COS(s0)
        MULQ    s3, s7, s6
        MULQ    s4, s7, s5
        neg     s4, s4
        MULQ    s8, s2, s6
        neg     s8, s8
        MULQ    s9, s2, s5

        # Corners: center +- x axis +- y axis +- z axis, then perspective.
        la      a6, corners
        li      a7, 0
corner:
        mv      a0, s2
        mv      a1, s3
        mv      a2, s4
        andi    t0, a7, 1
        bnez    t0, 1f
        neg     a0, a0
        neg     a1, a1
        neg     a2, a2
1:      andi    t0, a7, 2
        bnez    t0, 2f
        sub     a1, a1, s5
        sub     a2, a2, s6
        j       3f
2:      add     a1, a1, s5
        add     a2, a2, s6
3:      andi    t0, a7, 4
        bnez    t0, 4f
        sub     a0, a0, s7
        sub     a1, a1, s8
        sub     a2, a2, s9
        j       5f
4:      add     a0, a0, s7
        add     a1, a1, s8
        add     a2, a2, s9
5:
        # The eye is 4 units from the center, so the scale is 1 / d for
        # d = 1 - z / 4. Two steps of r = r * (2 - d * r) from r = 2 - d leave
        # an error below 0.2 %. All with 16 fraction bits.
        lui     t0, 0x10
        slli    t1, a2, 6
        sub     t0, t0, t1                      # d
        lui     t2, 0x20                        # 2
        sub     t1, t2, t0                      # r
        li      t4, 2
6:      MULQ    t3, t0, t1
        srai    t3, t3, 8
        sub     t3, t2, t3
        MULQ    t1, t1, t3
        srai    t1, t1, 8
        addi    t4, t4, -1
        bnez    t4, 6b

        PROJECT t3, a0, t1, s10, t0
        PROJECT t4, a1, t1, s11, t0
        sw      t3, 0(a6)
        sw      t4, 4(a6)
        addi    a6, a6, 8
        addi    a7, a7, 1
        li      t0, 8
        bne     a7, t0, corner

        # A face is visible if its corners still run counterclockwise on the screen.
        la      a5, corners
        la      a6, faces
        li      a7, 0                           # visible faces
        li      a4, 1
face:
        lw      t0, 0(a6)
        addi    a6, a6, 4
        andi    t1, t0, 7
        slli    t1, t1, 3
        add     t1, t1, a5
        srli    t2, t0, 5
        andi    t2, t2, 7 << 3
        add     t2, t2, a5
        srli    t3, t0, 13
        andi    t3, t3, 7 << 3
        add     t3, t3, a5
        lw      a0, 0(t2)                       # the middle corner
        lw      a1, 4(t2)
        lw      t4, 0(t1)
        lw      t5, 4(t1)
        sub     t4, a0, t4
        sub     t5, a1, t5
        lw      t1, 0(t3)
        lw      t2, 4(t3)
        sub     t1, t1, a0
        sub     t2, t2, a1
        sw      t4, MUL_A(s0)
        sw      t2, MUL_B(s0)
        lw      t3, MUL_LO(s0)
        sw      t5, MUL_A(s0)
        sw      t1, MUL_B(s0)
        lw      t4, MUL_LO(s0)
        bge     t3, t4, 1f
        or      a7, a7, a4
1:      slli    a4, a4, 1
        li      t0, 1 << 6
        bne     a4, t0, face

        # An edge is drawn if either face beside it is visible.
        la      a6, edges
        la      a4, edges_end
edge:
        lw      t0, 0(a6)
        addi    a6, a6, 4
        srli    t1, t0, 16
        and     t1, t1, a7
        beqz    t1, 1f
        andi    t1, t0, 7
        slli    t1, t1, 3
        add     t1, t1, a5
        srli    t2, t0, 5
        andi    t2, t2, 7 << 3
        add     t2, t2, a5
        GPU_WAIT s0, t0
        lw      t0, 0(t1)
        sw      t0, FB_X0(s0)
        lw      t0, 4(t1)
        sw      t0, FB_Y0(s0)
        lw      t0, 0(t2)
        sw      t0, FB_X1(s0)
        lw      t0, 4(t2)
        sw      t0, FB_Y1(s0)
        li      t0, CMD_LINE
        sw      t0, FB_CMD(s0)
1:      bne     a6, a4, edge

        FRAME_END s0, t0
        # FRAME_COUNT is read next, so the swap has to be over.
        GPU_WAIT s0, t0
        j       frame
