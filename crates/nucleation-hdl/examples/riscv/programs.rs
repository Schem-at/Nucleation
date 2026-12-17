//! Built-in RV32I test programs covering all 40 instructions.

pub const PROGRAMS: &[(&str, &str, [u32; 2])] = &[
    ("selftest", SELFTEST, [0xCAFE_BABE, 0x1234_5678]),
    ("fibonacci", FIBONACCI, [102_334_155, 165_580_141]), // F(40), F(41)
    ("sort", SORT, [0xFFFF_FF80, 0x0000_007F]),          // min, max of sorted 32-bit signed array
    ("mul32", MUL32, [0x6AF3_7B68, 0x0000_0012]),        // 0x12345678 * 0x00000103 (lo, hi)
    ("rv32im_mmio", RV32IM_MMIO, [0x6AF3_7B68, 0x0000_1234]), // HW MUL + 64x64 MMIO Display
];

/// Exercises every single RV32I instruction class: LUI, AUIPC, JAL, JALR,
/// all 6 branches, all 5 loads, all 3 stores, all 9 I-ALU, all 10 R-ALU,
/// x0 immutability, FENCE, and EBREAK. Writes 0xCAFEBABE, 0x12345678 to 0xF0..0xF7.
pub const SELFTEST: &str = r#"
    # Verify x0 is hardwired to zero
    addi x0, x0, 123
    bne x0, zero, fail

    # LUI + ADDI + AUIPC
    li t0, 0x12345678
    auipc t1, 0
    li t2, 16              # PC of auipc (4th instruction = 16)
    bne t1, t2, fail

    # Bitwise & shifts (I-type and R-type)
    li a0, -16             # 0xfffffff0
    srai a1, a0, 2         # 0xfffffffc (-4)
    li a2, -4
    bne a1, a2, fail
    srli a1, a0, 28        # 0x0000000f
    li a2, 15
    bne a1, a2, fail
    slli a1, a1, 4         # 0x000000f0
    ori a1, a1, 0x05       # 0x000000f5
    andi a1, a1, 0x0f      # 0x00000005
    xori a1, a1, 0x0f      # 0x0000000a
    li a2, 10
    bne a1, a2, fail

    # R-type ALU: ADD, SUB, SLL, SRL, SRA, XOR, OR, AND, SLT, SLTU
    li s0, 5
    li s1, 3
    add s2, s0, s1         # 8
    sub s3, s1, s0         # -2
    sll s4, s0, s1         # 40
    srl s5, s4, s1         # 5
    bne s5, s0, fail
    sra s5, s3, s1         # -1
    li s6, -1
    bne s5, s6, fail
    slt s5, s3, s0         # 1 (-2 < 5 signed)
    sltu s6, s3, s0        # 0 (0xfffffffe < 5 unsigned is false)
    beq s5, zero, fail
    bne s6, zero, fail
    slti s5, s3, 0         # 1
    sltiu s6, s3, 1        # 0
    beq s5, zero, fail
    bne s6, zero, fail
    xor s5, s0, s1         # 6
    or s6, s0, s1          # 7
    and s7, s0, s1         # 1
    add s5, s5, s6         # 13
    add s5, s5, s7         # 14
    li s6, 14
    bne s5, s6, fail

    # Remaining branches: BLT, BGE, BLTU, BGEU
    blt s3, s0, ok_blt
    j fail
ok_blt:
    bge s0, s3, ok_bge
    j fail
ok_bge:
    bltu s0, s3, ok_bltu
    j fail
ok_bltu:
    bgeu s3, s0, ok_bgeu
    j fail
ok_bgeu:

    # Byte / halfword / word RAM loads & stores with sign & zero extension
    sw t0, 0(zero)         # RAM[0..3] = 78 56 34 12
    lbu a0, 0(zero)        # 0x78
    lbu a1, 3(zero)        # 0x12
    li a2, 0x80
    sb a2, 1(zero)         # RAM[1] = 0x80
    lb a3, 1(zero)         # 0xffffff80 (-128)
    lbu a4, 1(zero)        # 0x00000080 (128)
    li a5, -128
    bne a3, a5, fail
    li a5, 128
    bne a4, a5, fail
    li a2, 0x8001
    sh a2, 2(zero)         # RAM[2..3] = 01 80
    lh a3, 2(zero)         # 0xffff8001
    lhu a4, 2(zero)        # 0x00008001
    li a5, -32767
    bne a3, a5, fail
    li a5, 0x8001
    bne a4, a5, fail
    lw a0, 0(zero)
    li a5, 0x80018078
    bne a0, a5, fail

    # JAL + JALR subroutine call & return
    call helper
    li a5, 0xCAFEBABE
    bne a0, a5, fail

    # FENCE + write final pass signature to readout 0xF0..0xF7
    fence
    sw a0, 0xf0(zero)
    sw t0, 0xf4(zero)
    ebreak

helper:
    li a0, 0xCAFEBABE
    ret

fail:
    li a0, 0xDEAD0001
    sw a0, 0xf0(zero)
    sw zero, 0xf4(zero)
    ecall
"#;

/// Compute 32-bit Fibonacci F(40) and F(41) using JAL/JALR subroutine calls.
pub const FIBONACCI: &str = r#"
    li sp, 0xe0
    li a0, 0
    li a1, 1
    li t0, 40
loop:
    call step_fib
    addi t0, t0, -1
    bnez t0, loop
    sw a0, 0xf0(zero)
    sw a1, 0xf4(zero)
    ebreak

step_fib:
    add t1, a0, a1
    mv a0, a1
    mv a1, t1
    ret
"#;

/// Signed 32-bit bubble sort of 6 integers in RAM[0..24].
/// Writes min (RAM[0]) and max (RAM[20]) to readout 0xF0 and 0xF4.
pub const SORT: &str = r#"
    li t0, 127
    sw t0, 0(zero)
    li t0, -128
    sw t0, 4(zero)
    li t0, 0
    sw t0, 8(zero)
    li t0, -4
    sw t0, 12(zero)
    li t0, 37
    sw t0, 16(zero)
    li t0, -50
    sw t0, 20(zero)

    li s0, 20              # outer limit in bytes
outer:
    li s1, 0               # inner index
inner:
    lw t0, 0(s1)
    lw t1, 4(s1)
    ble t0, t1, ordered
    sw t1, 0(s1)
    sw t0, 4(s1)
ordered:
    addi s1, s1, 4
    blt s1, s0, inner
    addi s0, s0, -4
    bnez s0, outer

    lw a0, 0(zero)
    lw a1, 20(zero)
    sw a0, 0xf0(zero)
    sw a1, 0xf4(zero)
    ebreak
"#;

/// Full 32x32 -> 64-bit unsigned multiply in pure RV32I using shifts, ANDI, ADD, SLTU.
/// Computes 0x12345678 * 0x00000103 = 0x00000012_6AE03F68 (lo -> 0xF0, hi -> 0xF4).
pub const MUL32: &str = r#"
    li a0, 0x12345678      # multiplicand
    li a1, 0x00000103      # multiplier
    li s0, 0               # result lo
    li s1, 0               # result hi
    li s2, 0               # multiplicand hi
    li t0, 32
mul_loop:
    andi t1, a1, 1
    beqz t1, skip_add
    add t2, s0, a0
    sltu t3, t2, s0        # carry out of low 32 bits
    mv s0, t2
    add s1, s1, s2
    add s1, s1, t3
skip_add:
    srli t4, a0, 31        # bit 31 shifts into multiplicand hi
    slli s2, s2, 1
    or s2, s2, t4
    slli a0, a0, 1
    srli a1, a1, 1
    addi t0, t0, -1
    bnez t0, mul_loop

    sw s0, 0xf0(zero)
    sw s1, 0xf4(zero)
    ebreak
"#;

/// Verifies single-cycle RV32M hardware `MUL` (positive, negative, 32-bit wrap, Q12 fixed-point, `rd=x0`)
/// and streams 4 test 64-bit columns to the 64x64 MMIO display (`0x100` top 32 rows, `0x104` bottom 32 rows + shift),
/// while confirming RAM[0x00..0x07] is never corrupted by MMIO writes (`!ea8` gating).
pub const RV32IM_MMIO: &str = r#"
    # Guard RAM[0x00] and RAM[0x04] with sentinel values to prove MMIO writes do not alias RAM
    li t0, 0x11223344
    li t1, 0x55667788
    sw t0, 0(zero)
    sw t1, 4(zero)

    # 1. Hardware MUL tests:
    # 0x12345678 * 0x00000103 = 0x12_6AF3_7B68 -> low 32 bits = 0x6AF3_7B68
    li a0, 0x12345678
    li a1, 0x00000103
    mul a2, a0, a1
    li t2, 0x6AF37B68
    bne a2, t2, fail

    # Signed negative * positive: (-7) * 19 = -133 (0xFFFFFF7B)
    li s0, -7
    li s1, 19
    mul s2, s0, s1
    li t2, -133
    bne s2, t2, fail

    # Negative * negative: (-4096) * (-4096) = 16777216 (0x01000000), Q12 >> 12 = 4096 (1.0)
    li s3, -4096
    mul s4, s3, s3
    srai s4, s4, 12
    li t2, 4096
    bne s4, t2, fail

    # x0 immutability with MUL
    mul zero, a0, a1
    bne zero, x0, fail

    # 2. Stream 4 distinct 64-bit columns to 64x64 MMIO Display (0x100 = lo/top, 0x104 = hi/bot + shift)
    li s5, 0x100
    li t3, 0xAAAAAAAA
    li t4, 0x55555555
    sw t3, 0(s5)
    sw t4, 4(s5)

    li t3, 0xF0F0F0F0
    li t4, 0x0F0F0F0F
    sw t3, 0(s5)
    sw t4, 4(s5)

    li t3, 0x80000001
    li t4, 0x00018000
    sw t3, 0(s5)
    sw t4, 4(s5)

    li t3, 0x12345678
    li t4, 0x9ABCDEF0
    sw t3, 0(s5)
    sw t4, 4(s5)

    # Confirm RAM[0x00] and RAM[0x04] sentinels are intact (not clobbered by 0x100/0x104 MMIO!)
    lw t5, 0(zero)
    bne t5, t0, fail
    lw t6, 4(zero)
    bne t6, t1, fail

    # Write final readout signature
    li a3, 0x00001234
    sw a2, 0xf0(zero)
    sw a3, 0xf4(zero)
    ebreak

fail:
    li a0, 0xDEAD0002
    sw a0, 0xf0(zero)
    ebreak
"#;
