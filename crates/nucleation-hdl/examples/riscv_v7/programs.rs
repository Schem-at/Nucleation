//! Built-in v7 3-stage pipelined RV32IM test programs.
//!
//! Includes the full RV32I/M regression suite (`selftest`, `fibonacci`, `sort`, `mul32`)
//! plus two v7-specific stress benchmarks:
//! - `fwd_hazard`: hammers every 1-cycle/2-cycle RAW, WAW, `x0`, load-use, store-data,
//!   MUL, and taken-branch 2-cycle flush hazard with zero NOPs.
//! - `rv32im_barrel_mmio`: exercises HW `MUL`, L1 data cache coherence, and random-access
//!   `MmioBarrelDisplay64` writes (`0x100` hold + `0x200 + 4*col` scrambled column writes
//!   with overwrite and full RAM alias protection checks).
#![allow(dead_code)]

pub const PROGRAMS: &[(&str, &str)] = &[
    ("selftest", SELFTEST),
    ("fibonacci", FIBONACCI),
    ("sort", SORT),
    ("mul32", MUL32),
    ("fwd_hazard", FWD_HAZARD),
    ("rv32im_barrel_mmio", RV32IM_BARREL_MMIO),
];

/// Expected 64-bit readout (`RAM[0xF0..0xF7]`) for each built-in program.
pub fn expected_readout(name: &str) -> Option<[u32; 2]> {
    match name {
        "selftest" => Some([0xCAFE_BABE, 0x1234_5678]),
        "fibonacci" => Some([102_334_155, 165_580_141]),
        "sort" => Some([0xFFFF_FF80, 0x0000_007F]),
        "mul32" => Some([0x6AF3_7B68, 0x0000_0012]),
        "fwd_hazard" => Some([0xF00D_F00D, 0x0000_0007]),
        "rv32im_barrel_mmio" => Some([0x6AF3_7B68, 0x0000_7777]),
        _ => None,
    }
}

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
/// Computes 0x12345678 * 0x00000103 = 0x00000012_6AF37B68 (lo -> 0xF0, hi -> 0xF4).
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

/// Hammers every 3-stage pipeline RAW, WAW, x0, MUL, load-use, store-data,
/// branch-operand, and 2-cycle flush hazard back-to-back with ZERO NOPs.
/// Writes 0xF00DF00D, 0x00000007 to 0xF0..0xF7 on pass.
pub const FWD_HAZARD: &str = r#"
    # 1. Back-to-back ALU RAW chain: ADDI -> ADD -> ADD -> SUB
    addi t0, zero, 11
    add  t1, t0, t0          # 22 (1-cycle RAW on both rs1 and rs2)
    add  t2, t1, t0          # 33 (1-cycle RAW on t1, 2-cycle on t0)
    sub  t3, t2, t1          # 11 (1-cycle RAW on t2, 2-cycle on t1)
    addi t4, zero, 11
    bne  t3, t4, fail        # 1-cycle RAW on t4 into BNE

    # 2. 1-cycle MUL forwarding: MUL -> ADD -> MUL
    addi s0, zero, 7
    addi s1, zero, 9
    mul  s2, s0, s1          # 63 (1-cycle RAW on s1)
    add  s3, s2, s0          # 70 (1-cycle RAW from MUL)
    mul  s4, s3, s2          # 4410 (1-cycle RAW on s3 into MUL)
    li   t4, 4410
    bne  s4, t4, fail

    # 3. 1-cycle L1 load-use forwarding: SW -> LW -> ADD
    li   a0, 0x13572468
    sw   a0, 16(zero)        # 1-cycle rs2 store forwarding
    lw   a1, 16(zero)        # L1 hit
    add  a2, a1, a1          # 0x26AE48D0 (1-cycle L1 load-use on both rs1 & rs2)
    li   t4, 0x26AE48D0
    bne  a2, t4, fail

    # 4. 1-cycle rs2 store-data + rs1 address + RAM byte load-use forwarding
    addi s5, zero, 1234
    sw   s5, 24(zero)        # ADDI -> SW (1-cycle rs2 forwarding)
    lw   s6, 24(zero)        # SW -> LW
    addi s7, s6, 1           # 1235 (1-cycle load-use)
    addi t5, zero, 28
    sw   s7, 0(t5)           # 1-cycle rs1 address forwarding into SW
    addi t6, zero, 28
    lw   a6, 0(t6)           # 1-cycle rs1 address forwarding into LW
    bne  a6, s7, fail        # 1-cycle load-use into BNE

    addi a3, zero, -42
    sb   a3, 20(zero)        # 1-cycle rs2 store forwarding + L1 invalidate
    lb   a4, 20(zero)        # RAM byte read (-42)
    addi a5, a4, 50          # 8 (1-cycle RAM load-use forwarding)
    addi t4, zero, 8
    bne  a5, t4, fail

    # 5. 1-cycle branch-operand forwarding + 2-cycle flush on BEQ / JAL / JALR
    addi s8, zero, 0x55
    sw   s8, 32(zero)        # RAM[32] sentinel = 0x55

    addi s9, zero, 42
    addi s10, zero, 42
    beq  s9, s10, after_beq  # 1-cycle RAW on s10 -> TAKEN
    addi s8, zero, 999       # flush slot +1 (RF): must NOT execute
    sw   zero, 32(zero)      # flush slot +2 (IF): must NOT execute
after_beq:
    addi t4, zero, 0x55
    bne  s8, t4, fail
    lw   t5, 32(zero)
    bne  t5, t4, fail

    jal  ra, after_jal       # TAKEN unconditional jump
    addi s8, zero, 888       # flush slot +1 (RF): must NOT execute
    sw   zero, 32(zero)      # flush slot +2 (IF): must NOT execute
after_jal:
    beq  ra, zero, fail
    addi t4, zero, 0x55
    bne  s8, t4, fail
    lw   t5, 32(zero)
    bne  t5, t4, fail

    auipc t0, 0
    addi  t0, t0, 20         # exact address of after_jalr (+5 instructions)
    jalr  ra, t0, 0          # 1-cycle RAW on t0 -> TAKEN
    addi  s8, zero, 777      # flush slot +1 (RF): must NOT execute
    sw    zero, 32(zero)     # flush slot +2 (IF): must NOT execute
after_jalr:
    sub   t1, t0, ra         # (P+20) - (P+12) == 8
    addi  t4, zero, 8
    bne   t1, t4, fail
    addi  t4, zero, 0x55
    bne   s8, t4, fail
    lw    t5, 32(zero)
    bne   t5, t4, fail

    # 6. x0 must NEVER forward
    addi x0, x0, 99
    add  x5, x0, x0
    bne  x5, zero, fail

    # 7. WAW double-write: younger write must win forwarding
    addi x6, x0, 1
    addi x6, x0, 2
    add  x7, x6, x6          # must equal 4 (not 2)
    addi t4, zero, 4
    bne  x7, t4, fail

    # Pass signature
    li   a0, 0xF00DF00D
    li   a1, 7
    sw   a0, 0xf0(zero)
    sw   a1, 0xf4(zero)
    ebreak

fail:
    li   a0, 0xDEAD0007
    sw   a0, 0xf0(zero)
    sw   zero, 0xf4(zero)
    ebreak
"#;

/// Verifies HW `MUL`, L1 data cache write-through/invalidation, and random-access
/// `MmioBarrelDisplay64` writes (`0x100` hold + `0x200 + 4*col` to scrambled columns
/// `63, 0, 32, 17`, then overwriting column `63`) while confirming that neither `0x100`
/// nor `0x200..0x2FC` corrupts RAM `0x000..0x0FF`.
pub const RV32IM_BARREL_MMIO: &str = r#"
    # 1. Plant RAM sentinels at exact low-8-bit aliases of columns 0, 1, 17, 32, 63
    li t0, 0x11223344
    li t1, 0x55667788
    li s0, 0xAABBCCDD
    li s1, 0xDEAD1234
    li s2, 0xCAFE5678
    sw t0, 0x00(zero)        # aliases 0x100 and 0x200 (col 0)
    sw t1, 0x04(zero)        # aliases 0x104 and 0x204 (col 1)
    sw s0, 0x44(zero)        # aliases 0x244 (col 17)
    sw s1, 0x80(zero)        # aliases 0x280 (col 32)
    sw s2, 0xfc(zero)        # aliases 0x2fc (col 63)

    # 2. Hardware MUL checks (unsigned wrap, signed, Q12 fixed-point, rd=x0)
    li  a0, 0x12345678
    li  a1, 0x00000103
    mul a2, a0, a1           # 0x6AF37B68
    li  t2, 0x6AF37B68
    bne a2, t2, fail

    li  a3, -7
    li  a4, 19
    mul a5, a3, a4           # -133
    li  t2, -133
    bne a5, t2, fail

    li   a3, -4096
    mul  a4, a3, a3          # 0x01000000
    srai a4, a4, 12          # 4096
    li   t2, 4096
    bne  a4, t2, fail

    mul zero, a0, a1
    bne zero, x0, fail

    # 3. L1 data cache write-through hit + SB coherent invalidate check
    sw  a2, 0x10(zero)
    lw  t2, 0x10(zero)       # L1 hit: 0x6AF37B68
    bne t2, a2, fail
    li  t3, 0x99
    sb  t3, 0x10(zero)       # coherent L1 invalidate
    lw  t2, 0x10(zero)       # RAM miss -> 0x6AF37B99
    li  t4, 0x6AF37B99
    bne t2, t4, fail

    # 4. Random-access MmioBarrelDisplay64 writes: scrambled columns 63, 0, 32, 17, 63 (overwrite!)
    li s5, 0x100             # we_lo (top 32 rows holding register)
    li s6, 0x200             # we_hi base (0x200 + 4*col writes column `col`)

    # Column 63 (initial write, will be overwritten below)
    li t3, 0x11111111
    li t4, 0x22222222
    sw t3, 0(s5)
    sw t4, 252(s6)           # 0x200 + 4*63 = 0x2FC

    # Column 0
    li t3, 0xAAAAAAAA
    li t4, 0x55555555
    sw t3, 0(s5)
    sw t4, 0(s6)             # 0x200 + 4*0 = 0x200

    # Column 32
    li t3, 0xF0F0F0F0
    li t4, 0x0F0F0F0F
    sw t3, 0(s5)
    sw t4, 128(s6)           # 0x200 + 4*32 = 0x280

    # Column 17
    li t3, 0x80000001
    li t4, 0x00018000
    sw t3, 0(s5)
    sw t4, 68(s6)            # 0x200 + 4*17 = 0x244

    # Column 63 overwrite
    li t3, 0x12345678
    li t4, 0x9ABCDEF0
    sw t3, 0(s5)
    sw t4, 252(s6)           # 0x200 + 4*63 = 0x2FC

    # 5. Confirm all 5 RAM sentinels remain untouched (!ea8 & !ea9 RAM write gating)
    lw t5, 0x00(zero)
    bne t5, t0, fail
    lw t5, 0x04(zero)
    bne t5, t1, fail
    lw t5, 0x44(zero)
    bne t5, s0, fail
    lw t5, 0x80(zero)
    bne t5, s1, fail
    lw t5, 0xfc(zero)
    bne t5, s2, fail

    # 6. Final readout signature
    li a6, 0x00007777
    sw a2, 0xf0(zero)
    sw a6, 0xf4(zero)
    ebreak

fail:
    li a0, 0xDEAD0003
    sw a0, 0xf0(zero)
    sw zero, 0xf4(zero)
    ebreak
"#;
