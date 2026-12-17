; Store signed Q3.4 to 0xc1 and load the rounded square.
; Eight samples across the real axis and eight down the imaginary axis.
; Coordinates are signed bytes with four fractional bits. Start at z = c
; and test z1 through z9. RAM[0] and RAM[1] hold cx and cy respectively.
;
; R0 alternates between cy and the biased column coordinate. R1 and R2
; hold constants. R3 accumulates pixels, R4/R5 track z, R6 counts down,
; and R7 holds the cross term. CALL and RET use R15 for the link.

    LDI R0, 15
    LDI R1, 1
    LDI R2, 65
    CALL row
    ST R3, 0xf0
    CALL row
    ST R3, 0xf1
    CALL row
    ST R3, 0xf2
    CALL row
    ST R3, 0xf3
    CALL row
    ST R3, 0xf4
    CALL row
    ST R3, 0xf5
    CALL row
    ST R3, 0xf6
    CALL row
    ST R3, 0xf7
    HALT

row:
    ST R0, 1
    LDI R0, -48     ; cx - 16 steps through -48, -42, ... -6
    LDI R3, 0
pixel:
    ADD R3, R3      ; append from left to right, first pixel ends at bit 7
    LDI R4, 16
    ADD R4, R0
    ST R4, 0
    LD R5, 1
    LDI R6, 9

iterate:
    MOV R7, R4
    ADD R7, R5
    ST R4, 0xc1
    LD R4, 0xc1
    ST R5, 0xc1
    LD R5, 0xc1
    ADD R4, R5      ; unsigned norm, at most 127 + 127
    CMP R4, R2
    JC next         ; norm >= 65 means |z|² > 4 in this format

    ST R7, 0xc1
    LD R7, 0xc1
    SUB R7, R4      ; (x+y)² - norm approximates 2xy
    ADD R5, R5
    SUB R4, R5      ; norm - 2y² gives x² - y²
    LD R5, 0
    ADD R4, R5
    LD R5, 1
    ADD R5, R7
    SUB R6, R1
    JNZ iterate
    ADD R3, R1      ; survived all nine tests

next:
    LDI R4, 6
    ADD R0, R4
    JNZ pixel
    LD R0, 1
    LDI R4, 5
    SUB R0, R4
    RET
