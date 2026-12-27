# ASTRA RV32I decode

Both combinational tiles accept a raw instruction at the same instant. Hold it stable
for **44 game ticks**. Every output keeps the previous word through tick 43 and
presents the new word on tick 44. Outputs drive 0 or 15. No reset or clock is needed.

| Schematic | Inclusive local bounds (X, Y, Z) | Dimensions | Non-air blocks | Latency |
|---|---|---|---:|---:|
| [rv32i_decoder.schem](rv32i_decoder.schem) | (0,0,0)–(119,7,135) | 120 × 8 × 136 | 24,903 | 44 gt |
| [imm_gen.schem](imm_gen.schem) | (0,0,0)–(101,7,151) | 102 × 8 × 152 | 21,423 | 44 gt |

## Pins

Coordinates identify repeaters. Both `instr[b]` inputs are at **(0,7,2b)**,
b = 0…31. Drive from the west at (−1,7,2b). Outputs face south electrically
(Minecraft state `facing=north`). Take power one block farther along +Z.
All buses are active high and LSB first. Output bit b is at **(X₀ + 2b,1,Z)**.

| Output | Width | X₀ | Z |
|---|---:|---:|---:|
| is_jal | 1 | 25 | 135 |
| is_lui | 1 | 27 | 135 |
| br_op | 3 | 33 | 135 |
| mem_unsigned | 1 | 39 | 135 |
| alu_src_a | 1 | 41 | 135 |
| is_branch | 1 | 43 | 135 |
| is_jalr | 1 | 45 | 135 |
| mem_read | 1 | 47 | 135 |
| mem_size | 2 | 49 | 135 |
| mem_write | 1 | 53 | 135 |
| wb_sel | 2 | 55 | 135 |
| alu_op | 4 | 59 | 135 |
| alu_src_b | 1 | 67 | 135 |
| rf_we | 1 | 69 | 135 |
| rd_addr | 5 | 71 | 135 |
| rs1_addr | 5 | 89 | 135 |
| rs2_addr | 5 | 109 | 135 |
| is_halt | 1 | 119 | 135 |
| imm (imm_gen only) | 32 | 39 | 151 |

## Control truth table

The raw fields always pass through. rs1 = instr[19:15], rs2 = [24:20],
rd = [11:7], br_op = funct3 = [14:12]. Opcodes and funct7 are hexadecimal.
A/B are alu_src_a and alu_src_b. A selects rs1/PC and B selects rs2/imm for
0/1 respectively. W means rf_we = (rd ≠ 0). WB selects ALU, MEM, PC+4, IMM
for 0, 1, 2, 3. Only the named flags are asserted. Unlisted controls are zero.

| Instructions | Opcode | funct3 in order | A/B | alu_op | W | WB | Flags |
|---|---|---|---|---|---|---:|---|
| LUI | 37 | any | 0/1 | 0 | yes | 3 | is_lui |
| AUIPC | 17 | any | 1/1 | 0 | yes | 0 | — |
| JAL | 6f | any | 1/1 | 0 | yes | 2 | is_jal |
| JALR | 67 | 0 | 0/1 | 0 | yes | 2 | is_jalr |
| BEQ BNE BLT BGE BLTU BGEU | 63 | 0 1 4 5 6 7 | 1/1 | 0 | no | 0 | is_branch |
| LB LH LW LBU LHU | 03 | 0 1 2 4 5 | 0/1 | 0 | yes | 1 | mem_read |
| SB SH SW | 23 | 0 1 2 | 0/1 | 0 | no | 0 | mem_write |
| ADDI SLTI SLTIU XORI ORI ANDI | 13 | 0 2 3 4 6 7 | 0/1 | 0 3 4 5 8 9 | yes | 0 | — |
| SLLI SRLI SRAI | 13 | 1 5 5 | 0/1 | 2 6 7 | yes | 0 | — |
| ADD SUB SLL SLT SLTU XOR SRL SRA OR AND | 33 | 0 0 1 2 3 4 5 5 6 7 | 0/0 | 0 1 2 3 4 5 6 7 8 9 | yes | 0 | — |
| FENCE | 0f | 0 | 0/0 | 0 | no | 0 | — |
| ECALL EBREAK | 73 | 0 | 0/0 | 0 | no | 0 | is_halt |
| All other words | — | — | 0/0 | 0 | no | 0 | — |

For register ALU and immediate shift operations only, funct7 must be 20 for
SUB, SRA and SRAI, 00 otherwise. Only 0x00000073 and 0x00100073 halt.
FENCE is inert. Loads and stores set mem_size to funct3[1:0] (byte, half,
word = 0, 1, 2). Only LBU and LHU set mem_unsigned.

## Immediate truth table

The separate mux decodes just the primary opcode. Concatenations run MSB first.
All other opcodes produce zero. Shifts retain the full I field and use imm[4:0]
for the shift count.

| Format | Opcodes | Result |
|---|---|---|
| I | 03 13 67 | sign-extend [31:20] |
| S | 23 | sign-extend [31:25] [11:7] |
| B | 63 | sign-extend [31] [7] [30:25] [11:8] 0 |
| U | 17 37 | [31:12] followed by 12 zeros |
| J | 6f | sign-extend [31] [19:12] [20] [30:21] 0 |

The [RV32I specification](https://docs.riscv.org/reference/isa/v20260120/unpriv/rv32.html)
and [opcode definitions](https://github.com/riscv/riscv-opcodes/blob/master/extensions/rv_i)
give the field encodings. The control codes and halt convention belong to ASTRA.

## Circuit and timing

The design adapts the dual-rail PLA in [nucleation-hdl](../../../../crates/nucleation-hdl/src/pla.rs).
It places the torch on the side of a dust support, feeding the next plane directly
below the torch. Flat tracks two blocks apart have no dust stairs or shared edges.
The four planes alternate direction.

* Y7 runs east. Input repeaters drive blocks and wall torches, creating inverted
  instruction rails. A second torch or a one-tick repeater into concrete supplies
  the true or complemented literal at equal delay.
* Y5 runs south. Five torch taps share one rail to form rd ≠ 0. Other rails carry
  individual literals. At a selected crossing the torch on the east side of a
  support turns on for a failed literal.
* Y3 runs east. Each row ORs the failed literals of one masked match. Its south
  torch therefore fires exactly when the entire pattern matches.
* Y1 runs south. Each lane ORs its matching products and ends in a buffered
  repeater. Identical products share rows, including the sign-bit fanout.

[Repeaters](https://minecraft.wiki/w/Repeater) refresh after at most 15 dust
cells. X groups span 16 blocks from X=4. Z boundaries are 14, 28, 42, 56, 70,
then every 16 blocks. The shorter initial groups leave room for a source on a
boundary. Input delay replaces skipped Z groups and output delay replaces
remaining X groups. In redstone ticks, the fixed cost is 3 for input conditioning,
1 for literal generation, 2 for the two NAND planes and 1 for the output.
The decoder crosses 7 X and 8 Z boundaries, the mux 6 X and 9 Z. Both paths
take (7 + 15) × 2 = 44 gt.

## Reproduction

Run `cargo run` here to regenerate both zero-input schematics using nucleation.
`cargo test` compares the saved states, supports, wire lengths and pin pitches.
It drives 32 external floor levers through 1,070 words per tile, including all
37 data/control instructions plus FENCE, ECALL and EBREAK. In this checkout
the engines are `mc_tick::Simulation` and `mc_tick_jit::NativeTickGraph`.
The tests require every graph node to compile, sample both engines every
game tick and check quiescence at tick 44.
