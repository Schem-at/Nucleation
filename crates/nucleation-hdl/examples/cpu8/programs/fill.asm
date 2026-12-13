# Light one more output bit per pass, from zero to all ones.
# Each power of two minus one is a run of low set bits.
      LDI 1
mask: ADD -1
      OUT
      ADD 1
      JNZ grow
      HALT
grow: SHL
      JMP mask
