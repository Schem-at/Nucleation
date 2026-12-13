# An 8- or 16-bit redstone CPU

This example is a small, programmable accumulator machine for comparing physical planners. The Rust generator in `isa.rs` writes a BLIF circuit with a program ROM, instruction decoder, ALU, rising-edge state registers and program counter. The independently written `reference.rs` checks its behavior. Only the ROM levers and the clock are driven by the host. The circuit fetches and executes each instruction.

From the workspace root, build and execute the countdown program with the 3D planner.

```sh
cargo run --release -p nucleation-hdl --features mc-tick --example cpu8 -- 8 countdown --switches
```

Run the same hardware with another program, then try the wider pipelined variant.

```sh
cargo run --release -p nucleation-hdl --features mc-tick --example cpu8 -- 8 wrap --switches
cargo run --release -p nucleation-hdl --features mc-tick --example cpu8 -- 16 walk --pipeline
```

The panel planner defaults to its estimated clock period with a minimum of 600 game ticks. Use `--period` to select a fixed number of game ticks per clock cycle. The high phase gets half the period rounded down, and the low phase gets the remainder. The examples use a generous period for correctness checks. A faster period must be measured on the particular placed circuit and workload. The harness fails on a wrong data or state bit, a wrong output, or a missing halt within the cycle limit. A passing timing sample gives evidence for that program only.

The default plan stops at the first routable layout. Add `--goal speed`, `--goal blocks` or `--goal volume` to search multiple placements. These rank candidates by estimated longest data path, non-air block count and bounding box volume respectively. The report lists the selected plan's estimates. To compare two plans, use the same program, width, clock period and switches, then compare measured execution and check that both reach the expected halt.

The Rust throughput line times the two clock lever actions and fixed simulation steps of each cycle. It excludes compilation, loading, ROM setup, reference evaluation and reporting. The last cycle confirms HALT hold. The final PASS duration also includes the setup and checks. Simulated TPS depends on signal activity and idle time. Compare completed instructions per second as well as TPS.

## Programs

The three address bits select one of eight one-byte instructions. Bits 7 through 5 hold the opcode. The low five bits encode the operand. All arithmetic wraps at the selected accumulator width. Execution starts at address 0 with a zero accumulator. The PC wraps from address 7 to 0.

| Opcode | Mnemonic | Behavior |
| --- | --- | --- |
| 000 | LDI | Load the unsigned operand, from 0 to 31 |
| 001 | ADD | Add the signed five-bit operand, from −16 to 15 |
| 010 | XOR | XOR with the zero-extended operand |
| 011 | SHL | Shift left once, discarding overflow |
| 100 | JNZ | Jump to the low three address bits when the accumulator is nonzero |
| 101 | JMP | Jump to the low three address bits |
| 110 | OUT | Assert `emit` for this instruction with the result on `acc` |
| 111 | HALT | Assert `halted` and hold all state across further clocks |

After the optional width (8 by default), supply a program name, exactly 16 hexadecimal digits in address order, or `--asm FILE`. Running without arguments selects the 8-bit countdown. For example, `053f810f602cc0e0` is the countdown program.

| Address | Byte | Instruction |
| --- | --- | --- |
| 0 | 05 | LDI 5 |
| 1 | 3F | ADD −1 |
| 2 | 81 | JNZ 1 |
| 3 | 0F | LDI 15 |
| 4 | 60 | SHL |
| 5 | 2C | ADD 12 |
| 6 | C0 | OUT |
| 7 | E0 | HALT |

- `countdown` loops from five to zero, then computes and emits 42.
- `wrap` subtracts one from zero, emits the all-ones value, adds one, and then emits 21.
- `walk` emits successive powers of two until the high bit shifts out. Its final jump skips another load and output.
- `fill` doubles a power of two, subtracts one to light a growing run of low bits, then restores the value. Overflow produces the final all-ones mask. The same eight words emit nine masks on the 8-bit CPU and seventeen on the 16-bit CPU.

This compact ISA exercises fetch, arithmetic, conditional control flow and output. It has no data RAM, peripheral bus or writable register beyond the accumulator. Larger application programs require additional storage and instructions.

## Assemble your own program

Edit a copy of a [sample program](programs) or write a new text file. This example counts down and emits 3, 2 and 1.

```asm
      LDI 3
loop: OUT
      ADD -1
      JNZ loop
      HALT
```

Write an instruction on each line. Mnemonics are case insensitive. Use decimal integers, hexadecimal with `0x`, or binary with `0b`. Jump operands accept addresses 0 through 7 and case-sensitive forward or backward labels. Define labels with a colon, either on their own line or before an instruction. Use ASCII letters, digits and underscores, with a letter or underscore first. The assembler ignores comments starting with `#` and pads unused words with HALT. Out-of-range operands, duplicate or unknown labels and programs over eight words give source-line diagnostics.

Run a file on the physical simulator or print its bytes for copying to the ROM switches.

```sh
cargo run --release -p nucleation-hdl --features mc-tick --example cpu8 -- 16 --asm crates/nucleation-hdl/examples/cpu8/programs/fill.asm --switches
cargo run -p nucleation-hdl --example cpu8 -- --asm crates/nucleation-hdl/examples/cpu8/programs/countdown.asm --hex
```

The second command prints `053f810f602cc0e0`. Both `--hex` and `--blif` work without the simulation feature. Use `--help` for the full list of options.

## Designs and measurements

- `--switches` builds a common circuit for all programs of a given width and pipeline configuration. The 64 input levers hold the program and the PC controls a multiplexer tree. Lever `rom[8 * address + bit]` stores bit 0 through 7 in little-endian order. The harness starts from the reset state for each program and sets the levers before the first rising edge. To change a program manually, reload the initial state, set the levers with the clock low and allow the circuit to settle.
- Without `--switches`, each of the eight instruction bit columns is a Boolean function of the PC. The compiler can simplify this fixed ROM and its consumers. Changing the program requires recompilation.
- The default 3D planner (`--panel`) constrains the clock, optional ROM levers and outputs. The planner places the internal state and logic and routes the feedback. Select `--legacy` to use the original sequential PLA compiler and its period estimate.
- `--pipeline` adds an eight-bit instruction register and a `valid` flip-flop between fetch and execute. Fetch reads only the ROM. Execute reads the current accumulator, so consecutive dependent arithmetic instructions need no forwarding. The first cycle fills the pipeline. Each taken branch discards the fall-through word by clearing `valid` for one cycle, disabling all effects of that word. The PC pins show the fetch address. During a valid execute cycle the instruction's address is the preceding address modulo eight. HALT freezes both stages.
- `--blif` writes the generated netlist to standard output and exits before placement. `--compile-only` reports the geometry and skips simulation. `--limit N` sets the cycle limit, which defaults to 256.
- The harness checks the accumulator, fetch address, status outputs and individual register contacts before each edge. It pulses the clock through HALT once to check that state is held. Its throughput count includes that instruction, initial fill and all flushes. A shorter cycle only improves throughput if it also offsets those extra cycles.

Run the tests with the following command.

```sh
cargo test --release -p nucleation-hdl --features mc-tick --example cpu8
```

The tests check assembler diagnostics, compare the generated logic with the instruction model across every byte at arithmetic boundaries, exercise pipeline bubbles and HALT, and execute two ROM images on the same compiled 8-bit circuit in Rust mc-tick. They also drive a 16-bit pipelined program from assembly.
