# Walk a single set bit through every position. The last jump skips a decoy.
      LDI 1
loop: OUT
      SHL
      JNZ loop
      JMP end
      LDI 31
      OUT
end:  HALT
