; Display F(8) through F(15), one byte each, modulo 256.
; R0 and R1 hold consecutive terms. The first eight steps skip F(0)..F(7).
    LDI R0, 0
    LDI R1, 1
    LDI R2, 1
    LDI R3, 8
    LDI R4, 0xf0
    LDI R5, 0xf8
skip:
    CALL advance
    SUB R3, R2
    JNZ skip
emit:
    STR R0, R4
    CALL advance
    ADD R4, R2
    CMP R4, R5
    JNZ emit
    HALT

advance:
    MOV R6, R1
    ADD R1, R0
    MOV R0, R6
    RET
