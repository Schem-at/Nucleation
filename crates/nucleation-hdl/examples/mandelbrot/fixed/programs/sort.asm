; Sort eight signed bytes in place, including a duplicate and both extremes.
    LDI R0, 127
    ST R0, 0
    LDI R0, -4
    ST R0, 1
    LDI R0, 37
    ST R0, 2
    LDI R0, -128
    ST R0, 3
    LDI R0, 0
    ST R0, 4
    LDI R0, 37
    ST R0, 5
    LDI R0, -50
    ST R0, 6
    LDI R0, 1
    ST R0, 7

; A bubble pass leaves the largest remaining value at index R0.
sort:
    LDI R0, 7
    LDI R1, 1
pass:
    LDI R2, 0
    LDI R3, 1
pair:
    LDR R4, R2
    LDR R5, R3
    CMP R5, R4
    JV overflow
    JN swap
    JMP ordered
overflow:
    JN ordered      ; signed less-than is N XOR V
swap:
    STR R5, R2
    STR R4, R3
ordered:
    MOV R2, R3
    ADD R3, R1
    CMP R2, R0
    JNZ pair
    SUB R0, R1
    JNZ pass

    LDI R2, 0
    LDI R3, 0xf0
    LDI R4, 8
emit:
    LDR R5, R2
    STR R5, R3
    ADD R2, R1
    ADD R3, R1
    CMP R2, R4
    JNZ emit
    HALT
