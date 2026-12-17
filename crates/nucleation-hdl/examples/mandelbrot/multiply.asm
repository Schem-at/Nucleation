; Four signed products. Each pair of screen rows holds the high byte,
; then the low byte. Reusing either input is legal. Writes to the two
; result ports are ignored. Force a conflicting RAM access first.
    LDI R0, -128
    ST R0, 0
    ST R0, 0xec
    ST R0, 0xed
    LD R1, 0xef
    LD R2, 0xee
    ST R1, 0xf0
    ST R2, 0xf1

    LDI R0, 127
    ST R0, 0xed
    LD R1, 0xef
    LD R2, 0xee
    ST R1, 0xf2
    ST R2, 0xf3

    ST R0, 0xec
    ST R0, 0xee
    ST R0, 0xef
    LD R1, 0xef
    LD R2, 0xee
    ST R1, 0xf4
    ST R2, 0xf5

    LDI R0, -3
    ST R0, 0xec
    LDI R0, 7
    ST R0, 0xed
    LD R1, 0xef
    LD R2, 0xee
    ST R1, 0xf6
    ST R2, 0xf7

    LD R3, 0
    HALT
