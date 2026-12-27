# ASTRA RV32I storage

| Sponge v3 export | Size X × Y × Z | Non-air blocks | `latency_gt` |
|---|---|---:|---:|
| [regfile32x32.schem](regfile32x32.schem) | 379 × 80 × 25 | 161,566 | 88 from address |
| [pc_unit32.schem](pc_unit32.schem) | 36 × 66 × 29 | 9,846 | 52 from clock |

Coordinates are local to the minimum corner (0,0,0). All buses run up Y with bit 0 lowest. Pins are active high. Inputs are floor levers. Output coordinates identify the final repeaters, which drive 0 or 15 in the indicated direction. Minecraft's diode `facing` property points toward its input.

## Clock contract

Both tiles use a **level-sensitive repeater latch**. Apply synchronous reset with a normal clock pulse. Reset wins over write enable and clears the entire selected tile. Keep the clock low between pulses. Holding it high can recirculate the PC increment.

| Timing in game ticks | Register file | PC |
|---|---:|---:|
| Data and control setup before rising edge | 32 | 32 |
| Clock high | 8 | 8 |
| Hold data and control from rising edge through sample | 90 | 52 |
| Rising edge to updated outputs | 90 on either selected port | 24 for PC, 52 for PC+4 |
| Tested period with next inputs applied at sample | 122 | 84 |

These are tested integration timings, including conservative setup and hold. With a shared clock use the longer period. Keep read addresses stable during a write for write-through timing. With the clock low, either address can change independently. Both buses present the selected words exactly 88 gt later. The timing tests check the old word on every intervening tick and the new word on the specified tick.

## Register file pins

| Pin | Bits | (X, Y, Z) | Signal direction |
|---|---:|---|---|
| rs1_addr | 0–4 | (0, 1+2b, 0) | +X in |
| rs2_addr | 0–4 | (0, 1+2b, 24) | +X in |
| rd_addr | 0–4 | (0, 1+2b, 12) | +X in |
| rd_we | 0 | (0, 11, 12) | +X in |
| reset | 0 | (0, 13, 12) | +X in |
| clk | 0 | (0, 15, 12) | +X in |
| rd_data | 0–31 | (0, 17+2b, 12) | +X in |
| rs1_data | 0–31 | (378, 17+2b, 3) | +X out |
| rs2_data | 0–31 | (378, 17+2b, 21) | +X out |

Each side of the write bus stores 31 × 32 bits. Replication gives both ports independent read paths, including simultaneous reads of the same word. Row r sits at X = 12r. The all-zero decoder case has no storage or OR driver. Writing x0 opens no latch.

Each decoder ORs five mismatch literals up a glass staircase. A repeater or wall torch after a powered block gives either polarity at equal delay. The write decoder also ORs in inverted WE. Reset suppresses that inhibit with a subtract comparator and masks write data at the source. Inverted clock locks each row outside the strobe. On reads, a full-strength mismatch cancels Q in a subtract comparator. A dedicated repeater drives each result onto the shared dust bus and prevents backfeed.

The input reaches row r through r repeaters. Its OR output crosses 32−r more. In redstone ticks the read path adds 2 for literal generation, 1 for tower entry, 7 for vertical distribution, 1 for subtraction and 1 for isolation. The resulting 44 redstone ticks equal 88 gt. A write adds the 2 gt latch transition.

## PC pins

| Pin | Bits | (X, Y, Z) | Signal direction |
|---|---:|---|---|
| next_pc | 0–31 | (0, 3+2b, 8) | +X in |
| pc_src | 0 | (2, 1, 0) | +Z in |
| reset | 0 | (11, 1, 1) | +Z in |
| pc_we | 0 | (14, 1, 1) | +Z in |
| clk | 0 | (18, 1, 1) | +Z in |
| pc | 0–31 | (35, 3+2b, 8) | +X out |
| pc_plus4 | 0–31 | (30, 3+2b, 28) | +Z out |

Two subtract gates select the increment feedback for pc_src = 0 or the complete next_pc word for pc_src = 1. WE low keeps the clock inhibited. The lock opens 18 gt after the rising edge and closes at 26 gt. Q changes at 20 gt and reaches the output through two repeaters. The earliest new sum arrives after the latch has closed.

Bits 0 and 1 pass through unchanged. Bit 2 always toggles. Above it, inverse carry is the prefix OR of inverted PC bits starting at bit 2. Glass steps propagate this signal only upward. Local injections compensate for preceding boosters. The aligned inverse carry and inverse Q feed a digital XOR implemented as two subtractors with a common OR rear input and separate side inputs. Isolating repeaters merge the terms. The sum wraps modulo 2³² and returns over the physical feedback bus.

## Wiring and verification

Glass supports separate adjacent slices. Every sixth bit a repeater renews the rising dust. The return path uses five dust positions and the next five steps use ten. A pair of tap repeaters adds 7−floor(b/6) redstone ticks to compensate for the boosters. Horizontal register buses restore strength every 12 blocks.

The design follows [ORE's dual-read register and loadable PC definitions](https://discourse.openredstone.org/t/terminology/3839) and the vertical lock-bank technique described in [MCHPRS Redpiler](https://github.com/MCHPR/MCHPRS/blob/master/docs/Redpiler.md). The side lock and tap timing draw on [Nucleation HDL's sequential cells](../../../../crates/nucleation-hdl/src/seq.rs). A repeater directly captures D. A [copper bulb](https://www.minecraft.net/en-us/article/minecraft-java-edition-1-20-3) toggles on a pulse and would require comparing D with existing state.

Run `cargo run --bin export` here to regenerate both files. `cargo test` checks the saved palettes and coordinates, supports and pitch. It drives identical lever events into `mc_tick::Simulation` with internal compilation suppressed during stimulus and a full Cranelift `mc_tick_jit::NativeTickGraph`. Tests cover all 1,024 register address pairs, both values in every storage cell, ten consecutive x5 feedback writes, reset, hold, PC stepping, jump targets and carry propagation. Validation is simulator-based.
