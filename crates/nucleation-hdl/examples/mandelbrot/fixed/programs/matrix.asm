; Multiply two 2x2 matrices of unsigned bytes, accumulating modulo 65536.
; RAM[0..3] and RAM[4..7] are row-major. The eight display bytes hold
; the four outputs in row-major order, high byte followed by low byte.
    LDI R0, 255
    ST R0, 0
    LDI R0, 127
    ST R0, 1
    LDI R0, 128
    ST R0, 2
    LDI R0, 3
    ST R0, 3
    LDI R0, 192
    ST R0, 4
    LDI R0, 23
    ST R0, 5
    LDI R0, 207
    ST R0, 6
    LDI R0, 149
    ST R0, 7

matrix:
    LDI R14, 64     ; stack grows down, first push writes RAM[63]
    LDI R13, 1
    LDI R12, 0xf0
    LDI R8, 0
row:
    LDI R9, 4
column:
    CALL dot
    STR R7, R12
    ADD R12, R13
    STR R6, R12
    ADD R12, R13
    ADD R9, R13
    LDI R5, 6
    CMP R9, R5
    JNZ column
    ADD R8, R13
    ADD R8, R13
    LDI R5, 4
    CMP R8, R5
    JNZ row
    HALT

; R8 and R9 point at a row of A and a column of B. Save the caller's
; return address on the stack before the two nested calls to mul.
dot:
    SUB R14, R13
    STR R15, R14
    LDR R0, R8
    LDR R1, R9
    CALL mul
    MOV R6, R2
    MOV R7, R3
    MOV R10, R8
    ADD R10, R13
    MOV R11, R9
    ADD R11, R13
    ADD R11, R13
    LDR R0, R10
    LDR R1, R11
    CALL mul
    ADD R7, R3
    ADD R6, R2
    JNC pop
    ADD R7, R13
pop:
    LDR R15, R14
    ADD R14, R13
    RET

; General unsigned R0 * R1 -> R3:R2. Clobbers R1, R4, R5 and flags.
; For each multiplier bit from high to low, double the 16-bit result,
; then add R0 when that bit is set. Both operations propagate carry.
mul:
    LDI R2, 0
    LDI R3, 0
    LDI R4, 8
    LDI R5, 1
bit:
    ADD R3, R3
    ADD R2, R2
    JNC shift
    ADD R3, R5
shift:
    ADD R1, R1
    JNC next
    ADD R2, R0
    JNC next
    ADD R3, R5
next:
    SUB R4, R5
    JNZ bit
    RET
