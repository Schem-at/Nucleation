; 64 x 64, signed Q3.4. Send the rightmost column first. The view is
; x = -40/16 .. 23/16. Sample y = 0 on both centre rows and use complex
; conjugation to reflect the upper half. Both halves use one rounded
; orbit, so the finite-precision errors are reflected too.
;
; At x < -2 the first iterate escapes. At x >= 17/16 or |y| >= 1.5,
; |c(c+1)| >= 2.19 or 2.5 respectively. Even with rounded squares
; the second iterate escapes. Shift the margins as blank columns.
; F0 and F7 stay dark. R0, R8 hold c. R1 and R2 hold constants.
    LDI R0, 16
    LDI R1, 1
    LDI R2, 65
    LDI R13, -33
    LDI R14, 24
    LDI R6, 7
    CALL margin
column:
    LDI R8, 0
    LDI R11, 0xf3
    LDI R12, 0xf4
pair:
    LDI R9, 1
    LDI R10, 0
pixel:
    ADD R3, R3       ; previous byte drops out after eight shifts
    MOV R4, R0
    MOV R5, R8
    LDI R6, 3

; Three iterations cycle the roles of R4, R5 and R7 back to their
; starting positions. Form x+y before reading back the MMIO square of x.
iterate:
    ST R4, 0xc1
    ADD R4, R5
    LD R7, 0xc1
    ST R5, 0xc1
    LD R5, 0xc1
    ADD R7, R5
    CMP R7, R2
    JC next
    ST R4, 0xc1
    LD R4, 0xc1
    SUB R4, R7       ; (x+y)^2 - norm
    ADD R4, R8
    ADD R5, R5
    SUB R7, R5       ; norm - 2*y^2
    ADD R7, R0

    ST R7, 0xc1
    ADD R7, R4
    LD R5, 0xc1
    ST R4, 0xc1
    LD R4, 0xc1
    ADD R5, R4
    CMP R5, R2
    JC next
    ST R7, 0xc1
    LD R7, 0xc1
    SUB R7, R5       ; (x+y)^2 - norm
    ADD R7, R8
    ADD R4, R4
    SUB R5, R4       ; norm - 2*y^2
    ADD R5, R0

    ST R5, 0xc1
    ADD R5, R7
    LD R4, 0xc1
    ST R7, 0xc1
    LD R7, 0xc1
    ADD R4, R7
    CMP R4, R2
    JC next
    ST R5, 0xc1
    LD R5, 0xc1
    SUB R5, R4       ; (x+y)^2 - norm
    ADD R5, R8
    ADD R7, R7
    SUB R4, R7       ; norm - 2*y^2
    ADD R4, R0

    SUB R6, R1
    JNZ iterate
    ADD R3, R1       ; append to lower byte, high bit first
    ADD R10, R9      ; upper byte runs in the opposite direction
next:
    ADD R8, R1
    ADD R9, R9
    JNZ pixel
    STR R10, R11
    STR R3, R12
    SUB R11, R1
    ADD R12, R1
    CMP R8, R14
    JNZ pair
    ST R9, 0xf7      ; R9 just wrapped to zero. Commit one column.
    SUB R0, R1
    CMP R0, R13
    JNZ column
    ST R9, 0xf1
    ST R9, 0xf2
    ST R9, 0xf3
    ST R9, 0xf4
    ST R9, 0xf5
    ST R9, 0xf6
    LDI R6, 8
    CALL margin
    HALT

margin:
    ST R9, 0xf7
    SUB R6, R1
    JNZ margin
    RET
