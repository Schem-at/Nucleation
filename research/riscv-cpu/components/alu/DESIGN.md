# Astra RV32I ALU

`build_alu_32()` emits **145,308 blocks** in **148 × 97 × 182** (X, Y, Z).
The inclusive bounds are (0, 0, 0) through (147, 96, 181). Drive all
inputs together at tick 0 and hold them stable. All 34 output pins hold
the previous value through tick 113 and present the new value at **114
game ticks** (57 redstone ticks). Sample then, before applying the next
inputs. The tile needs no clock or reset.

The folded layout trades 42 extra blocks of width and 32 of height for
342 fewer blocks of depth. Latency fell from 256 to 114 gt. The pin names
and two-block pitch are unchanged, but the coordinates have moved.

## Pins

Coordinates are local to `alu32.schem`. Index `i` starts at the LSB and
increases upward. Drive the north face at Z = 0. Floor levers are the test
sources. For integration replace them with equivalent full-strength sources
driving south. Output repeaters drive south (+Z) at 0 or 15. Their Java
block-state facing is north, toward the input.

| Bus | Index | (X, Y, Z) | Meaning |
|---|---|---|---|
| a | 0–31 | (52, 1 + 2i, 0) | Left operand |
| b | 0–31 | (72, 1 + 2i, 0) | Right operand, low five bits select shift |
| op | 0–3 | (96, 1 + 2i, 0) | 0 ADD, 1 SUB, 2 SLL, 3 SLT, 4 SLTU, 5 XOR, 6 SRL, 7 SRA, 8 OR, 9 AND |
| br_op | 0–2 | (0, 59 + 2i, 0) | 0 BEQ, 1 BNE, 4 BLT, 5 BGE, 6 BLTU, 7 BGEU |
| y | 0–31 | (92, 1 + 2i, 181) | Result modulo 2³² |
| br_taken | 0 | (8, 63, 181) | Comparison independent of op |
| zero | 0 | (88, 63, 181) | All result bits clear |

## Circuit

* Two independent [ORE carry-cancel](https://forum.openredstone.org/post-33102.html)
  arrays use paired rising glass dust lines and subtract comparators.
  Addition generates at 11 and cancels at 00. Borrow generates at 01 and
  cancels at 10, in (a, b) order. The most recent event has the greatest
  strength. A repeater restores each comparator output. Sections cover
  bits 0–7, 8–14, 15–21, 22–28 and 29–31. Each later section accepts the
  previous final carry as a seed. One vertical step loses one strength,
  so the longest 14-step rise still delivers 1. The output shifts up one
  bit and XORs with a XOR b. Bit 0 has no incoming carry.
* **Carry propagation is 16 gt between buffered taps**. Four section
  boundaries each cost 2 gt for comparison and 2 gt for restoration.
  From bit 0 generate dust to the last restored output takes 20 gt including
  the first comparison and restoration. For all ones plus one, (60, 1, 47)
  rises at 36 gt and (60, 63, 59) at 52 gt. For zero minus one the borrow
  taps (40, 1, 42) and (40, 63, 54) rise at 36 and 52 gt.
* Final borrow gives unsigned less-than. XOR with the sign difference gives
  signed less-than. Reducing operand XOR gives inequality. Branch bits 2
  and 1 select the comparison, and bit 0 selects its polarity. SLT and
  SLTU route the comparisons down to result bit 0.
* The [modular barrel](https://www.planetminecraft.com/project/barrel-shifter/)
  has mirrored left and right paths at X = 132 and 108. Each stage
  broadcasts one bit of b to select the straight or shifted arm using
  complementary side inputs on subtract comparators. Shifts by 1 and 2
  run along Z. Shifts by 4, 8 and 16 fold into 2, 4 and 6 alternating
  runs along X, with repeaters between runs. Sixteen extra lanes above
  the right barrel carry `op[0] AND a[31]` through all five stages for
  sign extension on SRA and zero fill on SRL.
* Local opcode decoders inhibit unselected words at the comparators.
  The first collector combines ADD, SUB, XOR, AND and OR, with its buffer
  at Z = 117 at 86 gt. Only that word continues to the second collector
  alongside SLT, SLTU and the two barrels. The result dust at Z = 164
  feeds both the y buffers and the zero detector at 100 gt. A segmented
  OR ladder and inversion give zero. Matched delays bring y and br_taken
  to the same 114 gt edge.
* X crossings place a repeater on the block strongly powered by the
  crossing Z repeater. Dust after adjacent launch blocks isolates the
  source from weak power at a merge. Z routes reserve room for four
  incoming dust cells at a tap, then allow up to 15 dust cells between
  repeaters. Stacked slopes use glass below the lower step and concrete
  below the upper step. Repeater delays of 1–4 redstone ticks balance
  arrivals, including the travel time through each collector.

The local references are [HDL carry placement](../../../../crates/nucleation-hdl/src/layout/place/carry.rs),
[mc-lab signal tracing](../../../../crates/mc-lab/src/simd_batch.rs),
[bus crossings](../../../redstone-eda/crosswire_tiles.md) and
[vertical transport](../../../redstone-eda/notes-vertical-transport.md).
The tile uses vanilla signal rules without [MCHPRS](https://github.com/MCHPR/MCHPRS)
server extensions.

## Reproduction

From this directory, run `cargo run --profile test --example export` to
regenerate the settled Sponge v3 schematic (Java 1.21.1, DataVersion 3955)
using nucleation. The palette contains 66,322 light blue concrete, 7,167
glass, 58,324 dust, 11,594 repeaters, 799 wall torches, 1,031 comparators
and 71 levers.

`cargo test` checks supports and pin positions, reloads the schematic,
compares every occupied cell to a fresh build, and drives the levers in
`mc_tick::Simulation` and Cranelift `mc_tick_jit::NativeTickGraph`.
The 1,308 vectors include all 60 opcode and branch pairs, 600 seeded
random operand pairs, walking bits, carry and borrow boundaries and all
32 shift amounts for each of SLL, SRL and SRA. Both engines check all
34 pins every game tick and must be quiescent at 114 gt. The first pass
checks for late changes through 130 gt. The reverse pass applies a new
vector every 114 gt with no idle ticks.
