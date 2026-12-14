; Draw eight steps above a border of eight hollow squares. Adjacent
; writes to F7 and FF each shift once, even when data is unchanged.
    LDI R0, 0x81
    LDI R1, 0xff
    LDI R2, 0xf7
    LDI R3, 0xff
    LDI R4, 0xfd

; These near misses, the squashed store and both loads must not shift.
    ST R1, 0x77
    ST R1, 0xb7
    ST R1, 0xd7
    ST R1, 0xef
    CMP R0, R0
    JZ ready
    ST R1, 0xf7
ready:
    LD R5, 0xff
    LDR R5, R2

    CALL step
    ST R1, 0xf6
    CALL step
    STR R1, R4
    CALL step
    ST R1, 0xf4
    CALL step
    ST R1, 0xfb
    CALL step
    ST R1, 0xf2
    CALL step
    ST R1, 0xf9
    CALL step
    ST R1, 0xf0
    CALL step
    HALT

step:
    ST R1, 0xf7
    ST R0, 0xf7
    ST R0, 0xff
    STR R0, R2
    STR R0, R3
    ST R0, 0xff
    ST R0, 0xf7
    ST R1, 0xff
    RET
