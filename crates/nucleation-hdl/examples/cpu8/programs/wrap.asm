# Emit the maximum unsigned value, then prove that it wraps to zero.
start: ADD -1
       OUT
       ADD 1
       JNZ start
       XOR 0x15
       JMP show
show:  OUT
       HALT
