# Mandelbrot on an eight-bit processor

[The fixed 8 × 8 program](fixed/programs/mandelbrot.asm) visits all 64 points, including both sides of the real axis. Its eight output bytes light lamps on the RAM cells. [The 64 × 64 cartridge](fixed/panel/mandelbrot64.asm) streams columns to an attached shift display. Both use the same physical CPU and a memory-mapped square device. The [earlier procedural program](mandelbrot.asm) targets the separate local-memory backend.

## Run different programs on one board

The [fixed processor](fixed/mod.rs) has a separate 256-word program ROM and 256 bytes of physical storage. The square device occupies one read address by default. Its constructor takes no program. The assembler can change only the 4,352 glass or torch blocks that encode instructions. Every address has a physical row, including unused addresses. The decoder, registers, data paths, memory and clock keep the same layout.

Build once from the repository root. Start with Fibonacci, then run all four programs on one authored board. The example creates a fresh simulation for each cartridge, so registers, RAM and flags start clear. After settling, one lever transition starts the on-board oscillator. HALT stops the machine. Reload to reset.

```sh
cargo build --release -p nucleation-hdl --features mc-tick --example mandelbrot
target/release/examples/mandelbrot --fixed fibonacci
target/release/examples/mandelbrot --fixed all --period 252
```

| Program | ROM words | Instructions including HALT | Clocks | Game ticks | Display bytes in address order |
| --- | ---: | ---: | ---: | ---: | --- |
| [Fibonacci](fixed/programs/fibonacci.asm) | 19 | 135 | 153 | 38,556 | `15 22 37 59 90 e9 79 62` |
| [Signed sort](fixed/programs/sort.asm) | 45 | 394 | 419 | 105,588 | `80 ce fc 00 01 25 25 7f` |
| [Matrix product](fixed/programs/matrix.asm) | 74 | 741 | 832 | 209,664 | `25 f1 60 d4 62 6d 0d 3f` |
| [Mandelbrot](fixed/programs/mandelbrot.asm) | 57 | 6,844 | 6,924 | 1,744,848 | `04 0e 2e fe 2e 0e 04 00` |

### Memory-mapped peripherals

```sh
target/release/examples/mandelbrot --fixed stairs
target/release/examples/mandelbrot --fixed pascal
target/release/examples/mandelbrot --fixed mandelbrot64 --frame panel.raw
target/release/examples/mandelbrot --fixed --plain-ram fibonacci
```

The first three commands attach the 64 × 64 panel automatically. Pass `--panel` when loading a file. `all` runs the four programs in the table. Use `--plain-ram` to remove the square device and read all 256 bytes unchanged.

| Address | On store | On load |
| --- | --- | --- |
| `0xc1` with the [square device](fixed/peripheral.rs) | Latch one signed Q3.4 byte | Return the rounded square, capped at 127 in raw units |
| `0xf0..0xf7` | Store a byte, light the eight lamps at that address, and update a staging byte if the panel is attached | Read the stored byte |
| `0xf8..0xff` | Store a byte and update the same eight staging positions on the panel | Read the stored byte at this address |
| Other addresses | Store a byte | Read the stored byte |

The square device receives the selected word from the first odd RAM row. Unselected rows present zero, and the table returns zero for zero. Its output therefore joins the load bus through diodes. The instruction decoder has no square control line. Both direct and indirect access use this physical path.

The panel stages eight bytes, most significant bit on top. Writing the final byte at `0xf7` or `0xff` also shifts the whole column into the left edge. Send the rightmost column first. The two windows share the staging latches and have independent RAM addresses. The [diagonal example](#write-a-cartridge) shows how to write one column.

At HALT the example prints the picture on the attached panel. The hex value on the status line is the separate eight-byte F0–F7 readout. Mandelbrot writes blank columns for the left margin, so those bytes finish at zero while the panel retains the picture.

Use `--frame FILE` with one program to save the final lamp values as packed rows, top to bottom, with the leftmost pixel in bit 7. The attached panel produces 512 bytes. Without the panel the command saves the eight F0–F7 bytes in address order.

The 64 × 64 [steps](fixed/panel/stairs.asm) and [Pascal](fixed/panel/pattern.asm) cartridges ran through HALT and a hold cycle in the Rust tick engine. They took 110 and 754 clocks respectively. The monitor checked each of the 16,384 lamps at every clock. Each pixel has four lamps.

The [91-word Mandelbrot cartridge](fixed/panel/mandelbrot64.asm) computes a finite approximation using nine orbit tests, signed fixed-point arithmetic and reflection across the two centre rows. The 576,853-block board ran from reset to HALT in the Rust tick engine. It retired 87,983 instructions in 89,360 clocks, or 22,518,720 game ticks at the default period. The first 16 columns are blank. Shift 17 lit the first four pixels at clock 10,997.

All 64 column snapshots matched an independent fixed-point calculation. The last shift was visible at clock 89,355. The final 572 lit pixels occupied 2,288 lamps and held through the quiet period after HALT. One optimized run with verification took about 64 minutes. Java Edition timing remains unverified.

Run the full physical test explicitly with the following command.

```sh
cargo test --release -p nucleation-hdl --features mc-tick --example mandelbrot fixed::panel::tests::mandelbrot_frame -- --ignored
```

### Clock, program counter and pipeline

The [oscillator](fixed/clock.rs) produces its first rising edge four game ticks after start. At the default period of 252 game ticks it stays high for 126 and low for 126. Register and RAM writes have separate clock branches. Two repeaters set to delay two on the pipeline clock keep the destination address stable through the register write pulse. A locked repeater defers HALT feedback until the falling edge, so even the last pulse has full width. The table counts full periods from the first rising edge. Use `--period` in multiples of four. For timing probes, `--external-clock` omits the on-board oscillator and lets the verifier toggle the clock lever.

The [eight-bit PC](fixed/program.rs) drives the ROM and a four-plane parallel incrementer at the same time. The first stage fetches and decodes the next instruction while the second executes the previous instruction. The [decoder](fixed/decode.rs) forwards flags from the current result. The pipeline register holds the next PC, alternate PC, flags and execution controls.

JMP and CALL go straight to the target. CALL writes PC + 1 to R15. JNZ and JNC predict the target, while JZ, JC, JN and JV predict fallthrough. On a wrong prediction the decoder selects the alternate PC and suppresses writes for one cycle. RET takes one extra cycle to read R15. The PC and link wrap at 256. Mandelbrot loses 72 clocks to branch misses and eight to returns, retiring 0.988 instructions per clock.

### Data and control layout

The [upper data loop](fixed/datapath.rs) connects both operand buses and the write input on the ALU side of the file. Use `Memory::register_file().word_width(8).depth(16).folded().build()?` for this physical layout. Each register occupies three columns. The common data rail runs from R15 toward R0. The write clock travels in the opposite direction. For this size, allow 14 game ticks of setup and 30 of hold on the data input, and 8 and 22 respectively on address and enable.

Arithmetic and immediate values enter from the south, crossing A. Loads enter from the north, crossing B. Each crossing separates even and odd bits into two stacks at four-block pitch. The return wire steps up two blocks over its matching operand and descends on solid treads. Both stacks then resume the two-block pitch with bit zero at the bottom. Repeaters on the two approaches prevent backflow. Sign and nonzero sample the ALU and literal line before the MMIO and RAM junctions.

The ALU return travels 11 blocks east, 14 south through its gate, 41 or 43 west to the appropriate crossing, 17 north and 7 or 5 west to the file. Both paths take 90 moves, or 91 blocks including both contacts. The former 160-block route went past the register file and doubled back to the opposite face. Across all eight bits of A, B and the ALU return, the direct loop shrank from 1,496 to 1,096 signal blocks. The board as a whole gained 414 blocks, including the longer MMIO return, flag and control connections.

A branches to the RAM write inputs. B supplies indirect addresses and the [return link](fixed/program.rs). The [RAM wiring](fixed/memory.rs) selects B ahead of the address columns. The two ends of the read bus drive inward to four pairs of ramps. Bits 0–3 cross the store bus at height 16, and bits 4–7 at height 20. They converge on the load gate facing the register input.

| Physical path per bit | Blocks including contacts | Repeaters after source | Game ticks |
| --- | ---: | ---: | ---: |
| Register A to ALU | 17 or 23 | 2 | 4 |
| Register B to ALU | 26 | 2 | 4 |
| ALU to register input | 91 | 8 | 18 |
| B to address multiplexer output | 95–129 | 11–13 | 24–28 |
| Far RAM bank output diode to register input | 267 or 269 | 21 | 44 |
| Square output to register input | 127 or 131 | 11 | 22 |

The ALU return, address multiplexer and RAM path each include one comparator. The far-bank measurement starts at the output of the isolating repeater at Z = −136. Measuring from the RAM tile itself adds two ticks. Both operands travel simultaneously. The [timing test](fixed/tests.rs) alternates all eight bits of A with B held at zero. Each of five consecutive ADD transitions took 38 game ticks from register output to register input, including 16 inside the ALU. A carry chain can take longer. The clock also has to accommodate memory accesses and feedback into the decoder.

The [decoder](fixed/program.rs) sits under the datapath. Its 116 terms occupy two planes and drive a 66-bit pipeline register. The upper ports use the same four-block pitch as the pipeline register. This layout is available to other circuits through [ControlRom::folded_below](../../src/hardware/control_rom.rs).

```rust
let decoder = ControlRom::patterns(INPUTS, design)?
    .folded_below(2, &columns(), fixed, 32)?
    .tile()?;
```

The first argument sets the plane count. The columns assign address inputs, and `fixed` preserves the order of the first few terms to keep late inputs close. The final argument puts the lowest plane 32 blocks below the output contacts. The address spirals descend on solid treads. The control outputs rise in the same columns on glass. The 32-block return climbs eight steps from the plane, then twelve steps on each of two glass towers. A transverse repeater restores signal strength between them.

For independent bundles, [VerticalBus](../../src/hardware/vertical_bus.rs) places adjacent bits two blocks apart. Neighbouring downward spirals wind in opposite directions with a one-block vertical offset to prevent dust connections. The eight-bit examples below each take four game ticks between contacts, excluding external repeaters.

```rust
let up = VerticalBus::rising(8, 32)?.tile()?;
let down = VerticalBus::falling(8, 32)?.tile()?;
```

### Write a cartridge

Save this as `diagonal.asm`. Each iteration stores one byte through a pointer and doubles the mask until the high bit rolls into carry.

```asm
    LDI R0, 1
    LDI R1, 0xf0
    LDI R2, 1
next:
    STR R0, R1
    ADD R1, R2
    ADD R0, R0
    JNC next
    HALT
```

```sh
target/release/examples/mandelbrot --fixed --asm diagonal.asm --emit-rom diagonal.rom --assemble-only
target/release/examples/mandelbrot --fixed --rom diagonal.rom --period 252
target/release/examples/mandelbrot --fixed --panel --rom diagonal.rom
```

Expect `01 02 04 08 10 20 40 80` after 37 clocks. On the small lamp array this draws a diagonal. On the large panel the same eight stores send one column with pixels lit at rows 7, 14, 21, 28, 35, 42, 49 and 56. Use `--fixed --asm FILE` to assemble and run in one step. Use `--max-edges N` for a bounded run. The default limit is 100,000 and includes one quiet period after HALT to verify that the state holds. A run that reaches the limit without that check fails.

### Fixed instruction format

A cartridge is exactly 768 bytes. Each little-endian three-byte word stores a five-bit opcode in bits 0–4, register A in 5–8 and operand B in 9–16. B holds a byte, an instruction address or a register index. The [codec](fixed/isa.rs) rejects unknown opcodes, nonzero unused bits and malformed operands. The assembler pads remaining words with HALT. The file encoding stays stable. When installing a cartridge, `fetch_words` remaps only the opcode so bit 4 of the physical ROM selects the predicted path. Use that conversion before applying a ROM patch.

| Opcode | Instruction | Operands |
| --- | --- | --- |
| 0 | `HALT` | None |
| 1, 2 | `LDI`, `MOV` | Register and byte, or two registers |
| 3 | Reserved | Older fixed cartridges using `SQR` need reassembly |
| 4–7 | `ADD`, `SUB`, `CMP`, `XOR` | Two registers |
| 8, 9 | `LD`, `ST` | Register and absolute byte address |
| 10, 11 | `LDR`, `STR` | Register and address register |
| 12, 13, 14 | `JMP`, `CALL`, `RET` | Absolute target for jump and call, no operand for return |
| 16–21 | `JZ`, `JNZ`, `JC`, `JNC`, `JN`, `JV` | Absolute target |

- The register file has 16 eight-bit registers and two independent read ports. ADD, SUB and CMP set zero, carry, negative and signed overflow. Subtraction sets carry on no borrow. CMP leaves both operands intact. XOR sets zero and negative and clears carry and overflow. Other instructions preserve all flags.
- The matrix program uses R14 as a software stack pointer, pushes R15 to RAM before nesting calls and restores it on return. A shift-and-add routine multiplies arbitrary unsigned bytes and returns both product bytes. The four dot products accumulate modulo 65,536. This configuration keeps the square lookup and uses software for general multiplication.
- [Eight 32-byte banks](fixed/memory.rs) share the address and data buses. Each uses `Memory::ram().word_width(8).depth(32).interleaved()`. Alternating words use opposite sides of a central rail for an effective two-block pitch. Bits are stacked vertically, least significant at the bottom.

To migrate a fixed cartridge, replace `SQR R4` with `ST R4, 0xc1` and `LD R4, 0xc1`, then reassemble so branch labels track the longer program. Loads and stores preserve flags. If the following branch needs the former square flags, use `XOR R4, R3` with zero in R3. Raw opcode 3 is rejected by this fixed decoder. The other backends retain their original instruction sets.

### Physical verification

The [verifier](fixed/run.rs) compares the fetched word, decoder inputs and outputs, pipeline state, both copies of the 16 registers, the address multiplexer, the store input of each bank, all 2,048 RAM latches, flags, writeback and 65 lamps on every clock. With the panel attached it also compares all four lamps of each displayed pixel to the expected shift history. The instruction model supplies expected results. The verifier also checks both edges of each oscillator pulse, the PC increment and hold, the predicted address, the cause of each flush and quiescence after HALT. The Rust timer includes the verification through HALT and excludes loading, settling and the final hold test.

The [bank-switch regression](fixed/tests.rs) stores 255 at address 255, stores zero at address zero and immediately reads address 255. On the seventh edge, the returned byte reaches the register input at tick 234. The test checks the last 18 ticks of the 252-tick period and confirms that the load leaves both flag taps quiet throughout. A second test walks one set bit across both approaches and checks the result at the lamp addresses. The indirect square read reached writeback at tick 236.

A mispredicted branch at address 212 exposed a late immediate at 213. The [six-instruction regression](fixed/tests.rs) fails at 248 ticks and passes at 252. On the longer bank test that exposed it, the last decoder bit reached the issue input 250 ticks after the oscillator edge. The local issue clock rises 24 ticks after the next oscillator edge, giving that bit 26 ticks of setup. In the timing probes the shortest write-address hold was 24 ticks against a requirement of 22. Check each new cartridge at its intended period. Java Edition timing remains unverified.

```sh
cargo test --release -p nucleation-hdl --features mc-tick --example mandelbrot fixed::
cargo test --release -p nucleation-hdl --features mc-tick --example mandelbrot fixed::tests::all_fetch_addresses_without_bubbles -- --ignored
cargo test --release -p nucleation-hdl --features mc-tick --example mandelbrot fixed::tests::walk_banked_ram -- --ignored
cargo test --release -p nucleation-hdl --features mc-tick --example mandelbrot fixed::tests::complementary_bank_edges -- --ignored
cargo test --release -p nucleation-hdl --features mc-tick --example mandelbrot fixed::tests::cartridges -- --ignored
```

The fixed CPU with its square device occupies 380 × 100 × 244 positions with 419,355 non-air blocks. The attached display brings the total to 576,853 blocks in 452 × 203 × 271 positions. Its saved schematic spans 24,865,876 cells. Use the native loader with a sufficient volume limit. To adapt the same ROM to another machine, use [ControlRom::image and ControlRom::image_patch](../../src/hardware/control_rom/image.rs). Transform the patch points along with the tile and apply them to the authored state before settling.

## Run the benchmark

From the repository root, compare local RAM, delayed RAM and delayed RAM with a cache in the Rust logic simulator.

```sh
cargo run --release -p nucleation-hdl --example mandelbrot
```

Place and route the smaller design, then drive it in the block simulator. These runs can take many minutes. Each one checks the clocked state and all lamps against the generated circuit and an independent instruction model. The clock goes high and low once per edge. The program counter reaching HALT lights the status lamp without another edge. Reload to reset.

```sh
cargo run --release -p nucleation-hdl --features mc-tick --example mandelbrot -- --physical
cargo run --release -p nucleation-hdl --features mc-tick --example mandelbrot -- --physical --cache
```

For the 32 × 32 and 64 × 64 images, the HDL simulator executes the CPU with a cache, RAM and the full display. With `mc-tick`, the example also replays the observed row writes on a separate redstone panel and checks every lamp after every row. Add `--physical-display` to route the byte controller as well. It receives the CPU’s accepted display stores, and its measured row outputs must match the HDL before they drive the panel. The CPU, controller and panel run in separate stages for these sizes.

```sh
cargo run --release -p nucleation-hdl --features mc-tick --example mandelbrot -- --large
cargo run --release -p nucleation-hdl --features mc-tick --example mandelbrot -- --size 64 --physical-display
```

For the other backends, use another assembly source with `--asm`. These modes regenerate the circuit for each program. Use `--fixed --asm` to keep the layout unchanged. `--blif FILE` saves the selected processor before routing. The RAM walk fills each address with an XOR pattern, checks both cold and repeated loads, then writes a diagonal through indirect screen addresses. A failure sets the first row to all ones.

```sh
cargo run --release -p nucleation-hdl --example mandelbrot -- --asm crates/nucleation-hdl/examples/mandelbrot/ramtest.asm --cache --blif walk.blif
cargo test --release -p nucleation-hdl --features mc-tick --example mandelbrot
```

## Continuous lamp display

Use `--shift-display` to draw a frame on a continuous wall of lamps. This selects a 64 × 64 program with a signed multiplier. Add `--size 32` for a smaller screen. The first command runs both the CPU and display in HDL. The second also tests the routed byte controller and physical screen in the Rust tick engine.

```sh
cargo run --release -p nucleation-hdl --example mandelbrot -- --shift-display --pipeline --emit-asm columns.asm --frame image.raw
cargo run --release -p nucleation-hdl --features mc-tick --example mandelbrot -- --shift-display --pipeline --physical-display
```

The [program](zoom.rs) computes columns from right to left and each column from top to bottom. At 64 × 64 it writes eight bytes per column, alternating between `0xf0..=0xf7` and `0xf8..=0xff`. The controller puts the first byte’s high bit at the top of the display and passes the last byte straight through on the strobe. At 32 × 32 each group takes four bytes. The display shifts on every completed group, irrespective of its address. A custom program may send a partial frame or keep scrolling. The 16-byte readback window still exposes the staging registers. `--frame` saves the visible image in standard row order, most significant bit first.

The [ShiftDisplay](../../src/hardware/display.rs) component supports independent widths and heights from 1 to 64. Each row uses locked repeaters to store its bits. The unlock pulse travels towards the incoming data so that a cell samples its neighbour before that neighbour changes. Alternating the split between two depths keeps adjacent pixels independent. Four lamps per bit make a continuous 128 × 128 face on the 64 × 64 design. The full panel occupies 134 × 129 × 13 blocks and contains 131,816 placed blocks.

```rust
use nucleation_hdl::ShiftDisplay;
let screen = ShiftDisplay::new(64, 64);
let hardware = screen.build()?;
let tile = hardware.tile()?;
let clock = tile.inputs["clk"][0];
let top = tile.inputs["data"][0];
let lamps = screen.pixel(0, 0).unwrap();
```

Each rising edge inserts a column on the left. The top pixel is bit 0 of `data`. Output `dark0` gives the inverted leftmost column at its dust contacts. The panel holds without refresh. Shift 64 zeros to clear a full-width screen. At the local levers, 40 game ticks high and 40 low passed two consecutive frames. Set the data at least two ticks before the rising edge, hold it through tick 60 and sample the lamps at tick 72 or later.

Run the full two-frame clock test and both pipelined image sizes with these release tests.

```sh
cargo test --release -p nucleation-hdl --features mc-tick --lib hardware::display -- --include-ignored
cargo test --release -p nucleation-hdl --features mc-tick --example mandelbrot pipelined_columns -- --ignored
```

The 138-word program retired 819,737 instructions including HALT in 849,871 pipelined edges. The HDL CPU still includes addressable frame storage. Its display transactions feed the [shift display simulation](screen/shift.rs) separately. With `--physical-display`, the routed controller converted 512 byte writes into 64 measured column transfers in 66,414 game ticks. Waiting for the panel to settle after each data and clock change took another 4,442 game ticks. A fixed 80-tick clock instead takes 5,120 ticks for 64 shifts. These are separate simulations. They exclude physical interconnect between the boards. The [fixed CPU](#memory-mapped-peripherals) can drive both its 8 × 8 readout and the attached 64 × 64 panel in one simulation. Java Edition timing remains unverified.

## Two-stage processor and register bank

Add `--pipeline` to overlap ROM fetch and decode with execution and writeback. The first edge fills the instruction register. Direct jumps and calls predict their destination. Conditional branches predict taken for backward targets and fall through otherwise. A misprediction or return invalidates the prefetched control word for one cycle. Invalid instructions cannot change flags, registers, RAM or devices. Memory waits hold both stages. The instruction checker compares every committed operation with the same assembly model used by the single-stage processor.

For the stock 8 × 8 program with local RAM, `--physical --pipeline` builds the [procedural processor](procedural/mod.rs). The general placer and router never run on this path. The example defines the physical positions and wire bends in Rust. The [control generator](procedural/program.rs) translates the assembled instructions and flag conditions into masked rows of a [control array](../../src/hardware/control_rom.rs). Changing the program regenerates that array. This is a processor template with a programmable instruction store. Inferring a template from arbitrary HDL is still open.

The two register reads and writeback stay at a two-block bit pitch. The ninth slice of the ALU supplies carry or borrow. A [lookup table](../../src/hardware/lookup.rs) squares signed bytes in Q3.4 format. A [parallel memory](../../src/hardware/parallel.rs) holds the scratch and display words. Each display byte drives a vertical column of lamps, most significant bit at the top. A [register strip](../../src/hardware/strip.rs) holds the 82-line control word, including the next fetch address. Two gaps in the word carry clock signals.

The [folded control store](../../src/hardware/control_rom/fold.rs) stacks up to five planes. The stock program uses 79 terms in groups of up to 16. Eight inputs to the wide instruction rows enter to the left. Twenty more inputs run under the outputs. Each of their conditions drives a single tap, which can accept a mismatch signal from either side. Glass stairs carry inputs upward and separate spirals bring the enabled outputs down. The generator keeps the late flag and return conditions near the bottom and reorders the remaining rows to reduce wire length.

To use the same layout in another design, call `ControlRom::patterns(bits, rows)?.folded(layers, &columns, fixed_rows)?.tile()?`. An input assigned to column N has X coordinate 4N. Pass an empty slice for the standard negative columns. Multi-output terms require every tested input to the left of the first programmed output. `fixed_rows` keeps a prefix of nonzero terms in place.

Only the clock lever is driven. Each sample checks the two physical copies of all 16 registers, both operand buses, enabled execution results, scratch and display memory, control feedback and 65 lamps. The original HDL and the instruction model supply independent checks. `--blif` exports the structural HDL before physical substitution.

| Physical pipeline option | Effect |
| --- | --- |
| `--physical --pipeline` | Use the procedural layout for the built-in 8 × 8 local RAM program. With `--asm`, `--cache` or `--mmio`, default to the banked layout. |
| `--procedural` | Require the procedural layout, including for a custom `--asm FILE`. Reject unsupported programs or devices. |
| `--banked` | Connect the two-read register file and word buses with [Banked::compile](../../src/hardware/banked.rs). Fan out to six-block pitch at the contacts. Route the rest of the logic and RAM with the general planner. |
| `--lanes` | Use the banked layout and group internal operations on operand rows. A missing group or failed route is an error. |
| `--period N` | Set a full cycle in game ticks. The folded benchmark defaults to 244. Custom procedural programs default to 328. The banked default adds 156 ticks to the logic estimate as an allowance for the register loop. |
| `--flat` | Compare against synthesized registers with general routing throughout. This mode uses its own clock estimate. |

The procedural store accepts 1 to 64 instructions and up to 256 control terms. Supported operations are `LDI MOV ADD SUB XOR CMP SQR JMP JZ JNZ JC JNC CALL RET HALT`, direct `LD` and `ST` at addresses 0 and 1, and `ST` to display ports `0xf0..=0xf7`. Returns use the low six bits of R15. Keep all transfer targets in the program. Only Z and C are implemented. Use the other layouts for cache, the multiplier, indirect memory or the full instruction set described below.

The stock processor occupies 359 × 75 × 187 blocks and fits the standard schematic loader. It ran to HALT in 5,972 cycles at 244 game ticks per cycle. Hold the clock high for 122 ticks and low for 122. The zero flag input was incorrect at cycle 142 in a 224-tick trial. The full timing limit is unknown. Changes to the program can alter placement and timing. Check each build at the intended period.

```sh
cargo run --release -p nucleation-hdl --features mc-tick --example mandelbrot -- --physical --pipeline
cargo run --release -p nucleation-hdl --features mc-tick --example mandelbrot -- --physical --pipeline --procedural --asm crates/nucleation-hdl/examples/mandelbrot/mandelbrot.asm --period 244
cargo run --release -p nucleation-hdl --features mc-tick --example mandelbrot -- --physical --pipeline --banked --period 416
cargo run --release -p nucleation-hdl --features mc-tick --example mandelbrot -- --physical --pipeline --flat
cargo run --release -p nucleation-hdl --features mc-tick --example mandelbrot -- --physical --pipeline --cache --mmio --lanes --period 440
cargo test --release -p nucleation-hdl --features mc-tick --example mandelbrot procedural::tests::physical_frame -- --ignored
cargo test --release -p nucleation-hdl --features mc-tick --example mandelbrot banked:: -- --ignored
cargo run --release -p nucleation-hdl --features mc-tick --example mandelbrot -- --size 64 --pipeline --physical-display
```

The pipelined 64 × 64 MMIO program executes 821,249 instructions including HALT in 849,871 edges. There are 28,622 discarded instructions and no RAM waits. The output matches the single-stage frame byte for byte. The display replay checks the two devices separately.

## Signed multiplication and higher resolution

`--size 64` enables the multiplier by default. `--size 32` (also `--large`) defaults to software multiplication. Both sizes accept three modes. Compare them with the same viewport, iteration limit, cache and three wait cycles per backing RAM transaction.

| Mode | 64 × 64 ROM words | 64 × 64 clock edges | 64 × 64 RAM wait edges | 32 × 32 clock edges |
| --- | ---: | ---: | ---: | ---: |
| `--software` | 220 | 3,399,532 | 50,481 | 859,807 |
| `--swap-only` | 175 | 1,763,393 | 50,481 | 443,972 |
| `--mmio` | 138 | 821,248 | 0 | 207,952 |

`--swap-only` replaces just the multiplication subroutine. The optimized `--mmio` loop keeps the coordinates in registers, reuses a latched operand between y² and xy, and skips unnecessary product reads. Its 79,777 operand stores, 90,418 product loads and 512 display stores all bypass the cache. The 64 × 64 programs produce identical 512-byte images. The cycle counts measure logical clock edges. A physical speed comparison also needs a routed clock period for each design.

At 8 × 8, `--mmio` runs [multiply.asm](multiply.asm), a four-product test ROM. The routed, cached build reaches HALT in 33 edges, including three RAM wait edges. The four displayed products are `4000 c080 3f01 ffeb` in hexadecimal. Use `--emit-asm` to save a selected program and `--frame` to save packed pixels in row order, most significant bit first.

```sh
cargo run --release -p nucleation-hdl --features mc-tick --example mandelbrot -- --mmio --cache --physical
cargo run --release -p nucleation-hdl --example mandelbrot -- --size 64 --emit-asm image.asm --frame image.raw
cargo test --release -p nucleation-hdl --features mc-tick --example mandelbrot large_frame -- --ignored
```

The [multiplier](../../src/hardware/multiplier.rs) is a reusable combinational component. The operands have equal widths from 1 to 256 bits and the product is twice as wide. The processor instantiates it with `Multiplier::new().word_width(8).signed(true).build()?`. The address decoder and operand registers belong to the processor example.

## Machine

In the general HDL model the instruction store is a fixed, predecoded ROM of up to 256 words. Each instruction supplies an opcode, a four-bit register field and an eight-bit operand. An eight-bit program counter selects the active word. Unused instruction addresses halt. Arithmetic wraps modulo 256. The two source buses feed one ALU and one writeback port. All state starts at zero.

| Assembly | Effect |
| --- | --- |
| `LDI R0, -3`, `MOV R0, R1` | Load a byte literal or copy a register |
| `ADD`, `SUB`, `AND`, `OR`, `XOR` | Update the first register using the second |
| `NOT`, `SHL`, `SHR` | Complement or shift one register logically by one bit |
| `SQR R0` | Square a signed Q3.4 number, round and saturate at 127 in raw units |
| `CMP R0, R1` | Set flags from R0 minus R1 and preserve both operands |
| `LD R0, 42`, `ST R0, 42` | Read or write an absolute address |
| `LDR R0, R2`, `STR R0, R2` | Read or write the byte addressed by R2 |
| `JMP label`, `JZ`, `JNZ`, `JC`, `JNC`, `JN`, `JV` | Jump unconditionally or test zero, carry, negative or overflow |
| `CALL label`, `RET` | Save PC + 1 in R15 and jump, or jump to R15 |
| `HALT` | Hold the PC and light the status lamp |

Arithmetic, bitwise operations, shifts, SQR and CMP update Z, C, N and V. Subtraction sets C when no borrow is required. Shifts put the outgoing bit in C. V records signed overflow for addition and subtraction. Other C and V results clear. All other instructions preserve the flags. Save R15 before a nested call.

### RAM and display

- RAM spans `0x00..=0xef` by default. Enabling the multiplier reserves its last four bytes, leaving 236 bytes at `0x00..=0xeb`. The full configuration uses [Memory](../../src/hardware/memory.rs) and keeps all 16 registers. Compact logic removes unused registers and memory words when the fixed ROM proves they are unreachable. The physical register bank keeps all 16 words. The 8 × 8 program needs nine registers and two bytes of working RAM. Either indirect instruction retains the entire address space.
- With the multiplier enabled, `0xec` and `0xed` are readable and writable signed operands. Read the 16-bit product at `0xee` (low byte) and `0xef` (high byte) immediately after either store. Writes to the product ports have no effect. For example, storing −3 and 7 yields `0xeb` and `0xff`.
- `0xf0..=0xff` addresses 16 readable display registers. The small display encodes one logical row per port for the first eight ports, with bit 7 on the left. The procedural hardware mounts these bytes vertically. The paged screens stage 16 bytes at a time. At 32 × 32 the last byte of each four-byte group commits a row. At 64 × 64 each row takes eight bytes, so stores to `0xf7` and `0xff` commit rows. The last byte goes directly into the new row. A store to `0xff` also advances the page after capturing that row, wrapping after eight pages at 32 × 32 or 32 pages at 64 × 64.
- [Cache](../../src/hardware/cache.rs) has four direct-mapped one-byte lines, each with a valid bit and a six-bit tag. Stores write through and allocate. A read miss refills on acknowledgment. Display and multiplier addresses bypass the cache. While waiting, the CPU holds the request, PC and register state. The RAM accepts a write exactly once.
- `--wait N` sets the number of extra clock edges for backing RAM transactions, from 0 through 255. The default is 3. These are configurable wait states for a memory experiment. They are independent of propagation time measured in game ticks. Direct local RAM in the compact build has no added waits.

| Program | RAM reads without cache | Read hits with cache | RAM writes | MMIO accesses | Edges without cache | Edges with cache |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| 8 × 8 Mandelbrot | 652 | 652 | 72 | 8 | 8,063 | 6,107 |
| RAM walk | 480 | 240 | 240 | 16 | 6,302 | 5,582 |

Both comparisons use three wait states. The Mandelbrot program writes its two temporary bytes before loading them. All loads therefore hit. The placed local-memory design finishes in 5,891 edges and uses less space. Cache benefits depend on working set, memory latency and the cost of the extra logic.

## Numerical checks

The 8 × 8 sample grid starts at (−32, 15) and advances by (6, −5) in units of 1/16. The escape test uses the unsigned sum of two rounded squares. The identity `(x + y)² − x² − y²` produces the cross term. The final row bytes are `04 0e 2e fe 2e 0e 04 00`.

For the 32 × 32 software mode, [zoom.rs](zoom.rs) generates a 226-word program using coordinates in units of 1/64. Its multiplication subroutine produces a 16-bit product with shifts and additions. It saves the outer return address in RAM and rounds after computing the wider real and imaginary terms. The default frame takes 847,157 instructions including HALT. Its selected viewport starts at (−125, 93) with steps of (6, −6).

Each program tests nine orbit values and lights a pixel if the orbit survives. This finite test approximates the Mandelbrot set. The 8 × 8 and 32 × 32 views agree with double precision at every pixel for that iteration limit. The 64 × 64 grid starts at (−126, 95) with steps of (3, −3) in units of 1/64. All 4,096 pixels match the widened fixed-point reference, with 956 lit. Compared with double precision, ten extra pixels light and eight stay dark. In a closer 16-iteration view, 29 of 1,024 classifications differ. The independent fixed-point check matches all these views exactly.

## Rust simulation and saved builds

The reusable [Component simulator](../../src/components/simulation.rs) evaluates changed gates in topological order and captures register inputs simultaneously. It models logical clock edges. The separate physical verifier checks the redstone at clock boundaries using `mc-tick`. Neither check establishes vanilla Java behavior or rules out transients between samples.

For saved versions of these large processors, the native loader can take an explicit volume budget. The default loader and language bindings keep the eight-million-cell limit. Bound the memory budget for the host. The extra states used by the HDL simulator include powered and unpowered lever and lamp states.

```rust
use nucleation::tick::{from_schematic_with_volume_limit, Pos, TickSettleMode};
let states = nucleation_hdl::verify::extra_states();
let extras: Vec<_> = states.iter().map(String::as_str).collect();
let mut sim = from_schematic_with_volume_limit(
    &schematic, TickSettleMode::InWorld, Pos::new(0, 0, 0), &extras, 16_000_000,
)?;
sim.discard_recording();
```
