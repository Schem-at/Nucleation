# ASTRA folded RV32I decode

Drive the 32 input bits together. Hold the instruction stable for **30 game
ticks** when driving both tiles. The decoder keeps the previous controls
through tick 29 and changes all affected bits on tick 30. The immediate
generator keeps the old immediate through tick 27 and switches on tick 28.
Outputs drive 0 or 15. Neither tile needs a clock or reset.

| Schematic | Inclusive local bounds (X, Y, Z) | Dimensions | Non-air blocks | Latency |
|---|---|---|---:|---:|
| [rv32i_decoder.schem](rv32i_decoder.schem) | (0,0,0)–(65,17,51) | 66 × 18 × 52 | 9,041 | 30 gt |
| [imm_gen.schem](imm_gen.schem) | (0,0,0)–(63,13,43) | 64 × 14 × 44 | 8,346 | 28 gt |

Together the two tiles use 17,387 blocks, down from 46,326. Their combined
XZ footprint falls from 31,824 to 6,248 square blocks, excluding routing.

## Pins

All pins are active-high repeaters carrying signals south (+Z, block state
`facing=north`). Buses are LSB first. Drive `instr[b]` from one block north
at Z = −1. The input repeaters are at **(2b,17,0)** on the decoder and
**(2b,13,0)** on the immediate generator, for b = 0…31.

Take output bit b one block south of **(X₀ + 2b,Y,Z)**.

| Output | Width | X₀ | Y | Z |
|---|---:|---:|---:|---:|
| rd_addr | 5 | 14 | 17 | 51 |
| br_op | 3 | 24 | 17 | 51 |
| rs1_addr | 5 | 30 | 17 | 51 |
| rs2_addr | 5 | 40 | 17 | 51 |
| is_jal | 1 | 13 | 5 | 51 |
| is_lui | 1 | 15 | 5 | 51 |
| is_branch | 1 | 17 | 5 | 51 |
| alu_src_a | 1 | 19 | 5 | 51 |
| wb_sel | 2 | 21 | 5 | 51 |
| is_jalr | 1 | 25 | 5 | 51 |
| alu_src_b | 1 | 27 | 5 | 51 |
| mem_read | 1 | 29 | 5 | 51 |
| mem_size | 2 | 33 | 5 | 51 |
| mem_write | 1 | 37 | 5 | 51 |
| alu_op | 4 | 41 | 5 | 51 |
| is_halt | 1 | 49 | 5 | 51 |
| mem_unsigned | 1 | 51 | 5 | 51 |
| rf_we | 1 | 31 | 1 | 51 |
| imm (imm_gen only) | 32 | 1 | 1 | 43 |

### IMEM and IR integration

[IMEM rdata](../memory/DESIGN.md) travels east with bit b at Y = 25 + 2b.
The [IR wall](../../src/cpu.rs) also stacks bits at two-block Y pitch.
The pitch matches, but the axis differs. That vertical row spans 63 blocks
from the bottom pin to the top pin inclusive, before adding a support.
Both tiles therefore use a horizontal X row.

The parent CPU at `25136106` still routes `flat_instr` east into the old
west edge and budgets eight blocks of height. It needs a placement and
routing update before using these tiles. With its Z flip retained, drive
the new input row **north** at the appropriate Y for each tile. A stacked
bus traveling north with [`unstack(false)`](../../src/bus.rs) spreads the
bits toward +X in the required order. Allow for the unstack and height
change in the route budget. To align both tiles at a common destination
with otherwise equal wiring delays, add one redstone tick on the immediate
path. All pin names and bus widths are unchanged.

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

The only parts are concrete, redstone dust, repeaters and wall torches.
A torch on the side of a dust support feeds the complement into the wire
two levels below the original wire. Multiple taps on a destination line
OR the inverted inputs, forming a NAND. Each pair of planes implements
a product and its sum. Product planes are four blocks apart vertically.
Disjoint segments reuse a row, and short paths can enter a row from
either end. There are at most 15 consecutive dust cells.

| Direction | Decoder Y | Immediate Y | Function |
|---|---:|---:|---|
| Z | 17 | 13 | Instruction, inline inversions, buffered raw fields on decoder |
| X | 15 | 11 | Literal fanout and partial field tests |
| Z | 13 | 9 | True and complemented literals, data distribution |
| X | 11 | 7 | Opcode and funct3 products, immediate field permutation |
| Z | 9 | 5 | Shared instruction groups or format selects |
| X | 7 | 3 | Control or selected data products |
| Z | 5 | 1 | Sum of products and output buffers |
| X | 3 | — | Write eligibility AND nonzero rd, inverted |
| Z | 1 | — | Active-high rf_we buffer |

The [decoder plan](src/decoder.rs) shares the ordinary register ALU
match with OP-IMM for non-shifts. Shift and subtraction rows check the
high field separately. The SYSTEM match ignores only instruction bit 20
above the opcode. The [immediate plan](src/immediate.rs) folds LOAD and
OP-IMM into one match and LUI and AUIPC into another. Three products
of bit 31 with format selects supply the sign for bit 11, bits 12–19
and bits 20–31 respectively.

Each `rail` entry specifies a name, lane, sources from the previous plane
and a list of (coordinate, signed repeater delay) pairs. The lane is X for
a Z track and Z for an X track. The coordinate runs along the track.
Positive delays drive toward increasing coordinates. The
[layout generator](src/layout.rs) applies the one-block offsets for the
east, south, west and north torch attachments in turn. It derives track
lengths from crossings and pins. It sums the repeater settings and one
redstone tick per torch from every driver to each tap, rejecting reversed
repeaters and unequal arrival times. The common output delay determines
the reported latency, 15 or 14 redstone ticks.

## Reproduction

Run these commands in this directory.

```sh
cargo run
cargo test -- --nocapture
cargo clippy -- -D warnings
```

The exporter settles zero inputs before writing both schematics. The
geometry test compares every saved block state, checks the size and latency
budgets, supports, dust runs and pin pitches, and runs the
[backplane DRC](../../src/contract.rs) with no exempt wires.

The simulation tests drive 32 external levers through 1,966 words per tile,
including all 37 data/control instructions, FENCE, ECALL, EBREAK, signed
immediate extremes and sweeps of all primary opcodes and funct7 values.
They require Cranelift to compile every node of `mc_tick_jit::NativeTickGraph`.
Both that graph and `mc_tick::Simulation` must match the independent reference
on every pin every game tick and be quiescent at the specified latency.
