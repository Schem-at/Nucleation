# Count down to zero. Use the same adder to produce 2 × 15 + 12.
      LDI 5
loop: ADD -1
      JNZ loop
      LDI 15
      SHL
      ADD 12
      OUT
      HALT
