# Data loop 1: register file -> ALU -> write back -> register file.
#
# Nothing but OP and OP-IMM instructions, so a failure can only be in fetch, the
# register file, the ALU or write back. No LUI, branches, loads, stores or MMIO,
# and the screen has to stay dark. Nearly every instruction reads the result of
# the one before it: a CPU that reads a register before the last write to it has
# settled goes wrong at once, and stays wrong.
#
# The comment behind each instruction is the value it writes. tests/test_dataloop.py
# checks these comments, so they can be trusted when reading register lamps.

        .text
# Part 1: every ALU operation, x1 to x15.
        addi    x1, x0, 0x555           # 00000555
        slli    x2, x1, 12              # 00555000
        add     x3, x2, x1              # 00555555
        slli    x4, x3, 8               # 55555500
        ori     x4, x4, 0x555           # 55555555  x4 overwrites itself
        xori    x5, x4, -1              # aaaaaaaa
        add     x6, x4, x5              # ffffffff  all sum bits, no carry
        addi    x7, x6, 1               # 00000000  a carry through all 32 bits
        sub     x8, x7, x4              # aaaaaaab  a borrow through all 32 bits
        slt     x9, x5, x4              # 00000001  negative < positive
        sltu    x10, x6, x4             # 00000000  but not when unsigned
        sll     x11, x8, x9             # 55555556
        srl     x12, x5, x9             # 55555555
        sra     x13, x5, x9             # d5555555
        and     x14, x13, x11           # 55555554
        or      x15, x14, x1            # 55555555
        xor     x15, x15, x13           # 80000000
        add     x15, x15, x10           # 80000000
        add     x15, x15, x12           # d5555555
        srai    x14, x13, 4             # fd555555
        srli    x13, x14, 20            # 00000fd5
        andi    x12, x13, 0x7F0         # 000007d0
        sltiu   x10, x12, -1            # 00000001  the immediate is sign-extended first
        slti    x9, x14, 0x7E           # 00000001
        sll     x11, x10, x6            # 80000000  only the low five bits of x6 count
        sra     x7, x11, x6             # ffffffff  bit 31 fills the word
        srl     x6, x7, x13             # 000007ff  shifted by 0x15

# Part 2: one register in a tight loop with the ALU, and x0.
        addi    x15, x15, 1             # d5555556
        add     x15, x15, x15           # aaaaaaac
        add     x15, x15, x15           # 55555558
        sub     x15, x15, x4            # 00000003
        addi    x15, x15, -1            # 00000002
        xor     x15, x15, x5            # aaaaaaa8
        addi    x0, x15, 0              # --------  a write to x0 is lost
        add     x15, x0, x15            # aaaaaaa8

# Part 3: x16 to x31. Each mixes the one before with one of x1 to x15, so x31
# depends on every register and serves as the checksum of the whole program.
        xor     x16, x15, x1            # aaaaaffd
        add     x17, x16, x2            # aafffffd
        sub     x18, x17, x3            # aaaaaaa8
        xor     x19, x18, x4            # fffffffd
        add     x20, x19, x5            # aaaaaaa7
        sub     x21, x20, x6            # aaaaa2a8
        xor     x22, x21, x7            # 55555d57
        add     x23, x22, x8            # 00000802
        sub     x24, x23, x9            # 00000801
        sll     x25, x24, x10           # 00001002
        or      x26, x25, x11           # 80001002
        add     x27, x26, x12           # 800017d2
        xor     x28, x27, x13           # 80001807
        sub     x29, x28, x14           # 82aac2b2
        add     x30, x29, x15           # 2d556d5a
        xor     x31, x30, x16           # 87ffc2a7
        ebreak                          # --------
