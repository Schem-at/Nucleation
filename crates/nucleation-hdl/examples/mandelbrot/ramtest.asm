; Fill RAM with a reversible byte pattern. Read every location twice.
; The first read should miss and refill. Its immediate repeat should hit.
; A diagonal from upper left to lower right means all comparisons passed.
    LDI R0, 0
    LDI R1, 1
    LDI R2, 0xf0
    LDI R3, 0x5a
fill:
    MOV R4, R0
    XOR R4, R3
    STR R4, R0
    ADD R0, R1
    CMP R0, R2
    JNZ fill

    LDI R0, 0
verify:
    MOV R4, R0
    XOR R4, R3
    LDR R5, R0
    CMP R4, R5
    JNZ fail
    LDR R6, R0
    CMP R4, R6
    JNZ fail
    ADD R0, R1
    CMP R0, R2
    JNZ verify

    LDI R4, 0x80
display:
    STR R4, R2
    LDR R5, R2
    CMP R4, R5
    JNZ fail
    ADD R2, R1
    SHR R4
    JNZ display
    HALT
fail:
    LDI R4, 255
    ST R4, 0xf0
    HALT
