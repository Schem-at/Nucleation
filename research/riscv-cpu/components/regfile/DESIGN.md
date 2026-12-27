# ASTRA RV32I storage

| Sponge v3 export | Size X × Y × Z | Non-air blocks | `latency_gt` |
|---|---|---:|---:|
| [regfile32x32.schem](regfile32x32.schem) | 55 × 78 × 36 | 74,914 | 34 from address |
| [pc_unit32.schem](pc_unit32.schem) | 17 × 66 × 18 | 5,094 | 34 from clock |

The register file occupies 154,440 cubic blocks, down from 416,560 (2.70× smaller). The 78-block height and 34 gt read exceed the 72-block and 32 gt goals. The PC occupies 20,196 cubic blocks, down from 66,528.

Coordinates are local to the minimum corner (0,0,0). All buses run up Y with bit 0 lowest. Pins are active high. Inputs are floor levers. Output coordinates identify the final repeaters, which drive 0 or 15 in the indicated direction. Minecraft's diode `facing` property points toward its input.

## Clock contract

Both tiles use a **level-sensitive repeater latch**. Apply synchronous reset with a normal clock pulse. Reset wins over write enable and clears the entire selected tile. Keep the clock low between pulses. Holding it high can recirculate the PC increment.

| Timing in game ticks | Register file | PC |
|---|---:|---:|
| Data and control setup before rising edge | 6 | 12 |
| Clock high | 8 | 8 |
| Hold data and controls after rising edge | 42 | 22 |
| Rising edge to updated outputs | 42 on either selected port | 16 for PC, 34 for PC+4 |
| Tested rising-edge period | 48 | 34 |

For a common rising edge, present PC controls at least 12 gt ahead and register-file inputs at least 6 gt ahead. Allow 48 gt between rising edges. If all inputs change together, allow 54 gt for 12 gt setup and 42 gt hold.

- **Register file** — Drive inputs at t=0, raise clk at 6 and lower it at 14. The addressed words arrive at 34. Updated data on a matching port arrives at 48, ready for the next write. With the clock low, either read address can change independently.
- **PC** — Relative to a rising edge at t=0, lower clk at 8 and sample PC at 16. Present the next inputs at 22. The current PC+4 arrives at 34, coincident with the next rising edge. This overlaps setup with the adder. A controller that waits for the sum before presenting inputs needs 46 gt per cycle.

## Register file pins

| Pin | Bits | (X, Y, Z) | Signal direction |
|---|---:|---|---|
| rs1_addr | 0–4 | (1, 1+2b, 11) | +X in |
| rs2_addr | 0–4 | (1, 1+2b, 27) | +X in |
| rd_addr | 0–4 | (0, 1+2b, 0) | +Z in |
| rd_we | 0 | (54, 1, 19) | −X in |
| reset | 0 | (0, 11, 0) | +Z in |
| clk | 0 | (0, 13, 0) | +Z in |
| rd_data | 0–31 | (0, 15+2b, 0) | +Z in |
| rs1_data | 0–31 | (51, 15+2b, 11) | +X out |
| rs2_data | 0–31 | (51, 15+2b, 27) | +X out |

Two double-sided banks each span 16 addresses. Each port has a physical copy of each writable word. Register r starts at X = 3 + 3 × (r mod 16). Address bit 4 distinguishes the two rows sharing an X. Both x0 slots omit storage and read drivers.

| Z | Function |
|---:|---|
| 3 | Outer write rail for x1–x15, port 1 |
| 11 | Port 1 OR bus above its address rail |
| 19 | Central write rail for x16–x31, both ports |
| 27 | Port 2 OR bus above its address rail |
| 35 | Outer write rail for x1–x15, port 2 |

The X=0 spine splits data, address, reset and clock into three branches with equal diode delay. Inverted write enable fans out from the opposite edge. Five mismatch literals climb each decoder staircase. A wall torch on a target or a direct repeater produces the required polarity in one redstone tick. The write decoder also ORs in inverted WE. Reset subtracts the inhibit and masks D at the spine. Inverted clock keeps all latches locked outside the strobe.

Each row uses three X columns for the cell, side diodes and rising dust. Torch pairs restore write control at bits 4, 11, 18 and 25 and read control at 5, 12, 19 and 26. Concrete blocks the direct dust climb at each read booster. The read tower renews on an odd Y offset so its adjacent tap carries at most 14. The next row's subtractor sees Q at 15 or 0 and a local mismatch at 15. Even with the adjacent tower high, a selected 1 leaves at least 1. The output repeater restores 15 and isolates the OR bus. A separate repeater isolates Q from the booster beside it.

In redstone ticks, let P = max(3, 2 × floor((b+3)/7)). The side diode subtracts the elapsed booster delay from 1+P. Address and return rails together cross three fixed repeaters at X=17, 32 and 47. The final two positions add 9−P ticks. Literal, decoder entry, side path, subtractor, bus driver and rails therefore sum to 1+1+(1+P)+1+1+3+(9−P) = 17 redstone ticks or 34 gt. Clock distribution and inversion replace the first two ticks with four, then capture and Q isolation add two more, giving 42 gt.

## PC pins

| Pin | Bits | (X, Y, Z) | Signal direction |
|---|---:|---|---|
| next_pc | 0–31 | (3, 3+2b, 5) | +X in |
| pc_src | 0 | (1, 1, 3) | ±Z in |
| reset | 0 | (4, 1, 6) | ±Z, +X in |
| pc_we | 0 | (7, 1, 6) | −X in |
| clk | 0 | (8, 1, 0) | −X in |
| pc | 0–31 | (16, 3+2b, 5) | +X out |
| pc_plus4 | 0–31 | (10, 3+2b, 17) | +Z out |

Two subtract gates select increment feedback for pc_src = 0 or next_pc for pc_src = 1. Reset inhibits both and overrides WE. The lock opens 12 gt after the rising edge and closes at 20 gt. Q changes at 14 gt and drives the PC pin through one repeater. The sum reaches the internal return bus at 32 gt, after the latch closes. Feedback through the return repeater and selector reaches D at 36 gt, ahead of the next opening at 46 gt.

Bits 0 and 1 pass through unchanged. Bit 2 always toggles. Above it, inverse carry is the prefix OR of inverted PC bits starting at bit 2. Glass steps propagate this signal only upward. Local injections compensate for preceding boosters. The aligned inverse carry and inverse Q feed a digital XOR implemented as two subtractors with a common OR rear input and separate side inputs. The comparator outputs merge directly on dust. The return track runs one block farther south to isolate the side inputs. The sum wraps modulo 2³² and returns over the physical feedback bus.

## Wiring and verification

Glass supports separate adjacent slices. The PC and register reset towers renew before bits 6, 13, 20 and 27. Three dust positions on the return and twelve on the next six steps fit the 15-block limit. Balanced taps add 5−floor((b+1)/7) redstone ticks. Horizontal register rails renew every 15 blocks.

The design follows [ORE's dual-read register and loadable PC definitions](https://discourse.openredstone.org/t/terminology/3839) and the vertical lock-bank technique described in [MCHPRS Redpiler](https://github.com/MCHPR/MCHPRS/blob/master/docs/Redpiler.md). The side lock and tap timing draw on [Nucleation HDL's sequential cells](../../../../crates/nucleation-hdl/src/seq.rs). A repeater directly captures D. A [copper bulb](https://www.minecraft.net/en-us/article/minecraft-java-edition-1-20-3) toggles on a pulse and would require comparing D with existing state.

Run `cargo run --bin export` here to regenerate both files. `cargo test` checks the saved palettes and coordinates, supports and pitch. It drives identical lever events into `mc_tick::Simulation` with internal compilation suppressed during stimulus and a full Cranelift `mc_tick_jit::NativeTickGraph`. Tests cover all 1,024 register address pairs, both values in every storage cell, 64 consecutive cross-bank transactions, ten consecutive x5 feedback writes, reset, hold, PC stepping, jump targets and carry propagation. Every intermediate tick is checked on all output bits in both engines. Validation is simulator-based.
