; 64 x 64 Sierpinski triangle. The first column is on the right.
; R1 holds one eight-pixel slice of Pascal's triangle modulo two.
; The next slice is R1 XOR (R1 << 1). After eight steps R1 is 1 again.
; Each eight-column group repeats the same recurrence in the rows of
; tiles selected by the high three bits of the column. Clear an old
; slice once when it stops being needed. Writing F7 shifts the column.
    LDI R1, 1
    LDI R3, 1
    LDI R4, 0
    LDI R2, 8
tile0:
    ST R1, 0xf7
    CALL advance
    JNZ tile0

    LDI R2, 8
tile1:
    ST R1, 0xf6
    ST R1, 0xf7
    CALL advance
    JNZ tile1

    LDI R2, 8
    ST R4, 0xf6
tile2:
    ST R1, 0xf5
    ST R1, 0xf7
    CALL advance
    JNZ tile2

    LDI R2, 8
tile3:
    ST R1, 0xf4
    ST R1, 0xf5
    ST R1, 0xf6
    ST R1, 0xf7
    CALL advance
    JNZ tile3

    LDI R2, 8
    ST R4, 0xf4
    ST R4, 0xf5
    ST R4, 0xf6
tile4:
    ST R1, 0xf3
    ST R1, 0xf7
    CALL advance
    JNZ tile4

    LDI R2, 8
tile5:
    ST R1, 0xf2
    ST R1, 0xf3
    ST R1, 0xf6
    ST R1, 0xf7
    CALL advance
    JNZ tile5

    LDI R2, 8
    ST R4, 0xf2
    ST R4, 0xf6
tile6:
    ST R1, 0xf1
    ST R1, 0xf3
    ST R1, 0xf5
    ST R1, 0xf7
    CALL advance
    JNZ tile6

    LDI R2, 8
tile7:
    ST R1, 0xf0
    ST R1, 0xf1
    ST R1, 0xf2
    ST R1, 0xf3
    ST R1, 0xf4
    ST R1, 0xf5
    ST R1, 0xf6
    ST R1, 0xf7
    CALL advance
    JNZ tile7
    HALT

advance:
    MOV R0, R1
    ADD R1, R1
    XOR R1, R0
    SUB R2, R3
    RET
