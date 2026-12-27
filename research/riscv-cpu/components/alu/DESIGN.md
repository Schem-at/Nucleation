# Astra RV32I ALU

`build_alu_32()` emits **269,584 blocks** in **106 × 65 × 524** (X, Y, Z).
The inclusive bounds are (0, 0, 0) through (105, 64, 523). With the inputs
changed together at tick 0 and held stable, **all 34 output pins update at
256 game ticks**. The tile is combinational. Allow one full latency before
sampling and changing inputs. No clock or reset is required.

## Pins

Coordinates are local to `alu32.schem`. Index `i` starts at the LSB and
increases upward. Drive the north face at Z = 0. Floor levers are the test
sources. For integration replace them with equivalent full-strength sources
driving south. Output repeaters drive south (+Z) at 0 or 15. Their Java
block-state facing is north, toward the input.

| Bus | Index | (X, Y, Z) | Meaning |
|---|---|---|---|
| a | 0–31 | (56, 1 + 2i, 0) | Left operand |
| b | 0–31 | (60, 1 + 2i, 0) | Right operand, low five bits select shift |
| op | 0–3 | (28, 1 + 2i, 0) | 0 ADD, 1 SUB, 2 SLL, 3 SLT, 4 SLTU, 5 XOR, 6 SRL, 7 SRA, 8 OR, 9 AND |
| br_op | 0–2 | (0, 59 + 2i, 0) | 0 BEQ, 1 BNE, 4 BLT, 5 BGE, 6 BLTU, 7 BGEU |
| y | 0–31 | (36, 1 + 2i, 523) | Result modulo 2³² |
| br_taken | 0 | (8, 63, 523) | Comparison independent of op |
| zero | 0 | (40, 63, 523) | All result bits clear |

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
  the first comparison and restoration. For all ones plus one, (64,1,134)
  rises at 70 gt and (64,63,146) at 86 gt. For zero minus one the borrow
  taps (44,1,61) and (44,63,73) rise at 46 and 62 gt. These are internal
  signals before sum formation, selection and output matching.
* Final borrow gives unsigned less-than. XOR with the sign difference gives
  signed less-than. Reducing operand XOR gives inequality. A separate
  decoder selects the branch condition or its complement. SLT and SLTU
  route down to bit 0. Another reduction detects zero after result selection.
* The [modular barrel](https://www.planetminecraft.com/project/barrel-shifter/)
  uses parallel left and right mux paths at distances 1, 2, 4, 8 and 16.
  Each stage broadcasts one b bit. The right path doubles the replicated
  fill width at each stage. Op bit 0 enables a[31] as fill for SRA. The
  shared right-shift decoder matches op bits 3 through 1.
* Buses run along Z. X crossings place a repeater on the block driven by
  the crossing Z repeater. Dust after the launch block isolates the source
  from weak power at a merge. X boosters span at most 12 blocks and Z
  repeaters at most 11. Stacked slopes use glass below the lower step and
  concrete below the upper step. They refresh every six steps (12 dust).
  Single-bit staircases and glass ladders use at most 15 dust. Repeater
  delays of 1–4 redstone ticks balance arrivals before every merge.

The local references are [HDL carry placement](../../../../crates/nucleation-hdl/src/layout/place/carry.rs),
[mc-lab signal tracing](../../../../crates/mc-lab/src/simd_batch.rs),
[bus crossings](../../../redstone-eda/crosswire_tiles.md) and
[vertical transport](../../../redstone-eda/notes-vertical-transport.md).
The tile uses vanilla signal rules without [MCHPRS](https://github.com/MCHPR/MCHPRS)
server extensions.

## Reproduction

From this directory, run `cargo run --profile test --example export` to
regenerate the settled Sponge v3 schematic (Java 1.21.1, DataVersion 3955) using nucleation. The palette
contains 126,450 light blue concrete, 10,050 glass, 107,450 dust, 22,889
repeaters, 2,610 wall torches, 64 comparators and 71 levers.

`cargo test` checks supports and pin positions, reloads the schematic,
compares every occupied cell to a fresh build, and drives the levers in
`mc_tick::Simulation` and Cranelift `mc_tick_jit::NativeTickGraph`.
The 1,308 vectors include all 60 opcode and branch pairs, 600 seeded
random operand pairs, walking bits, carry and borrow boundaries and all
32 shift amounts in each direction and fill mode. Every game tick is
checked for the previous value before 256 gt and the new value from 256
through 272 gt, with quiescence required at 256 gt.
