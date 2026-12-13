# An 8×8 redstone display driven by CPU8

Each `OUT` instruction writes one byte to a row of eight physical lamps.
The newest row appears at the top. Older rows shift down, and the bottom
row drops off. Other instructions, including `HALT`, leave the picture
intact. Bit 7 appears on the left when facing east toward the panel.

Run these commands from the repository root.

```sh
cargo build --release --locked -p nucleation-hdl --example display --features mc-tick
target/release/examples/display walk
target/release/examples/display fill --switches
target/release/examples/display --switches --asm crates/nucleation-hdl/examples/cpu8/programs/walk.asm
```

The printed picture comes from reading the simulated lamp states.
A `1` means the lamp is lit.

```text
walk        fill
10000000    11111111
01000000    01111111
00100000    00111111
00010000    00011111
00001000    00001111
00000100    00000111
00000010    00000011
00000001    00000001
```

`walk` sends eight one-hot bytes, from 1 through 128. `fill` first sends a
blank row, then lights one additional bit on every write. Its ninth write
scrolls the blank row off the panel. The runs take 27 and 54 clock cycles
respectively, including one edge with `HALT` asserted.

## Programs and layout

- The default program is `walk`. Other choices are `fill`, `wrap`,
  `countdown` and `--asm FILE`. The [CPU8 assembler](../cpu8/README.md)
  accepts up to eight instructions. Use `OUT` to write the accumulator.
- By default the assembler's bytes become fixed ROM logic. With
  `--switches`, the circuit is independent of the program. The simulator
  sets the ROM levers before the first clock pulse. Each run starts from
  the same powered-down placement with cleared registers.
- `--rows 1` through `--rows 8` select the visible history depth.
  The default is eight. Columns 0–7 contain the display. Columns 8–10
  hold the accumulator, program counter, clock lever, halt and emit status.
  In switch mode, columns 11–18 each hold one instruction word, first
  address to last from left to right, with bit 0 at the bottom.
- `--blif` prints the combined CPU and display netlist and exits.
  For example, `target/release/examples/display --switches --blif > display.blif`.
  The panel coordinates are in `layout` in [main.rs](main.rs).
- `--period TICKS` sets the full clock period in game ticks. The default
  is the larger of 600 and the planner's estimate. A cycle drives the
  clock high for half the period and low for the remainder. The checker
  requires a confirmed halt within 256 cycles.

## What runs in redstone

The [CPU8 netlist](../cpu8/isa.rs) supplies `clk`, `emit` and `acc[0..7]`.
Each pixel is a rising-edge flip-flop with a multiplexer on its D input.
When `emit` is low, it feeds back its own value. When `emit` is high,
it samples the same column in the row above, or the accumulator in the
top row. All 64 flip-flops share the CPU's clock. Output
`pixel[8 * row + bit]` uses row zero for the top and bit zero for the right.

The host only operates the ROM levers and clock. After initialization
and after every complete cycle, the checker compares the CPU and display
against a separate instruction model. It reads both D and Q contacts of
all 75 registers, every available output dust connector and all 77 lamps.
Constant CPU status lamps can be driven directly. Every pixel must have
a connector. The final cycle checks that the halted CPU and image hold.

```sh
cargo test --release --locked -p nucleation-hdl --example display --features mc-tick
```

The tests check the shift logic at every supported height, run both
patterns on one compiled switch design and verify detection of a missing lamp.
