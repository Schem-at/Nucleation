# ASTRA RV32I storage

| Sponge v3 export | Size X × Y × Z | Non-air blocks | `latency_gt` |
|---|---|---:|---:|
| [regfile32x32.schem](regfile32x32.schem) | 127 × 80 × 41 | 128,974 | 40 from address |
| [pc_unit32.schem](pc_unit32.schem) | 36 × 66 × 28 | 9,784 | 44 from clock |

Coordinates are local to the minimum corner (0,0,0). All buses run up Y with bit 0 lowest. Pins are active high. Inputs are floor levers. Output coordinates identify the final repeaters, which drive 0 or 15 in the indicated direction. Minecraft's diode `facing` property points toward its input.

## Clock contract

Both tiles use a **level-sensitive repeater latch**. Apply synchronous reset with a normal clock pulse. Reset wins over write enable and clears the entire selected tile. Keep the clock low between pulses. Holding it high can recirculate the PC increment.

| Timing in game ticks | Register file | PC |
|---|---:|---:|
| Data and control setup before rising edge | 12 | 12 |
| Clock high | 8 | 8 |
| Hold data and controls after rising edge | 48 | 32 |
| Rising edge to updated outputs | 48 on either selected port | 20 for PC, 44 for PC+4 |
| Tested rising-edge period | 60 | 44 |

For a shared clock use the longer period. These are tested interface timings. Both tiles allow the clock to remain low between operations.

- **Register file** — Drive the addresses, write controls and data at t=0, raise clk at 12 and lower it at 20. The two addressed words arrive at 40. Updated data on a matching port arrives at 60, ready to feed the next write. With the clock low, either read address can change independently.
- **PC** — Relative to a rising edge at t=0, lower clk at 8 and sample PC at 20. Present the next inputs at 32. The current PC+4 arrives at 44, coincident with the next rising edge. This overlaps setup with the adder. A controller that waits for the sum before presenting its next inputs needs 56 gt per cycle.

## Register file pins

| Pin | Bits | (X, Y, Z) | Signal direction |
|---|---:|---|---|
| rs1_addr | 0–4 | (11, 1+2b, 10) | +X in |
| rs2_addr | 0–4 | (11, 1+2b, 30) | +X in |
| rd_addr | 0–4 | (0, 1+2b, 20) | +X in |
| rd_we | 0 | (0, 11, 20) | +X in |
| reset | 0 | (0, 13, 20) | +X in |
| clk | 0 | (0, 15, 20) | +X in |
| rd_data | 0–31 | (0, 17+2b, 20) | +X in |
| rs1_data | 0–31 | (124, 17+2b, 10) | +X out |
| rs2_data | 0–31 | (124, 17+2b, 30) | +X out |

Two 16-word banks face the same read buses. Each has a copy per port. For register r, X = 16 + 7 × (r mod 16). Address bit 4 distinguishes the two rows at the same X. The two x0 slots have no storage or OR drivers.

| Z | Function |
|---:|---|
| 0 | Outer write rail for x1–x15, port 1 |
| 10 | Port 1 OR bus above its address rail |
| 20 | Central write rail for x16–x31, both ports |
| 30 | Port 2 OR bus above its address rail |
| 40 | Outer write rail for x1–x15, port 2 |

The spine at X = 7 distributes write data, address, enable, clock and reset to all three rails. Each branch crosses the same number of repeaters. The read-address levers sit inside the fold. The last two X columns beyond the output pins leave room for the top of the read towers.

Each decoder ORs five mismatch literals up a glass staircase. A repeater or wall torch after a powered block gives either polarity at equal delay. The write decoder also ORs in inverted WE. Reset suppresses that inhibit with a subtract comparator and masks write data at the source. Inverted clock locks each row outside the strobe. On reads, a full-strength mismatch cancels Q in a subtract comparator. A dedicated repeater drives each result onto the shared dust bus and prevents backfeed.

Two adjacent X positions share each 14-block repeater interval. Pair k (0–7) has k address repeaters and 8−k output repeaters. In redstone ticks, the read path adds 2 for literal generation, 1 for tower entry, 7 for vertical distribution, 1 for subtraction and 1 for isolation. That gives 20 redstone ticks or 40 gt. Three additional distribution repeaters on the clock path and the latch add 8 gt for write-through.

## PC pins

| Pin | Bits | (X, Y, Z) | Signal direction |
|---|---:|---|---|
| next_pc | 0–31 | (0, 3+2b, 8) | +X in |
| pc_src | 0 | (2, 1, 0) | +Z in |
| reset | 0 | (11, 1, 1) | +Z in |
| pc_we | 0 | (14, 1, 1) | +Z in |
| clk | 0 | (18, 1, 1) | +Z in |
| pc | 0–31 | (35, 3+2b, 8) | +X out |
| pc_plus4 | 0–31 | (30, 3+2b, 27) | +Z out |

Two subtract gates select the increment feedback for pc_src = 0 or the complete next_pc word for pc_src = 1. WE low keeps the clock inhibited. The lock opens 16 gt after the rising edge and closes at 24 gt. Q changes at 18 gt and drives the PC pin through one repeater. The new sum reaches the internal return bus at 42 gt, after the latch closes. The feedback path through the mux and reset gate reaches D at 54 gt, ahead of the next opening at 60 gt.

Bits 0 and 1 pass through unchanged. Bit 2 always toggles. Above it, inverse carry is the prefix OR of inverted PC bits starting at bit 2. Glass steps propagate this signal only upward. Local injections compensate for preceding boosters. The aligned inverse carry and inverse Q feed a digital XOR implemented as two subtractors with a common OR rear input and separate side inputs. The comparator outputs merge directly on dust. The return track runs one block farther south to isolate the side inputs. The sum wraps modulo 2³² and returns over the physical feedback bus.

## Wiring and verification

Glass supports separate adjacent slices. Every sixth bit a repeater renews the rising dust. The return path uses five dust positions and the next five steps use ten. A pair of tap repeaters adds 7−floor(b/6) redstone ticks to compensate for the boosters. Horizontal register buses restore strength every 14 blocks.

The design follows [ORE's dual-read register and loadable PC definitions](https://discourse.openredstone.org/t/terminology/3839) and the vertical lock-bank technique described in [MCHPRS Redpiler](https://github.com/MCHPR/MCHPRS/blob/master/docs/Redpiler.md). The side lock and tap timing draw on [Nucleation HDL's sequential cells](../../../../crates/nucleation-hdl/src/seq.rs). A repeater directly captures D. A [copper bulb](https://www.minecraft.net/en-us/article/minecraft-java-edition-1-20-3) toggles on a pulse and would require comparing D with existing state.

Run `cargo run --bin export` here to regenerate both files. `cargo test` checks the saved palettes and coordinates, supports and pitch. It drives identical lever events into `mc_tick::Simulation` with internal compilation suppressed during stimulus and a full Cranelift `mc_tick_jit::NativeTickGraph`. Tests cover all 1,024 register address pairs, both values in every storage cell, 64 consecutive cross-bank transactions, ten consecutive x5 feedback writes, reset, hold, PC stepping, jump targets and carry propagation. Every intermediate tick is checked on all output bits in both engines. Validation is simulator-based.
