# Four-register CPU with two read buses and one writeback bus

This example turns a structural BLIF netlist into a clocked redstone CPU.
Its four registers, ALU and three parallel word buses are parameterized by
data width, from 8 through 16 bits. A 3-bit program counter addresses
eight one-byte instructions. The two built-in programs use all four
registers and loop until a register reaches zero.

## Run the circuit

From the repository root, build once and run the generated binary.

```sh
cargo build --release --locked -p nucleation-hdl --example datapath --features mc-tick
target/release/examples/datapath product
target/release/examples/datapath prefix --switches
target/release/examples/datapath product --switches --optimize speed --period 122
target/release/examples/datapath product --switches --optimize volume --period 146
target/release/examples/datapath --rom 0168315ad858d8e0 --width 16
```

| Program | Work per loop | Output words | Clock cycles |
| --- | --- | --- | ---: |
| `product` | Add 5 to R3 four times | 5, 10, 15, 20 | 20 |
| `prefix` | XOR R3 with each integer from 5 down to 1 | 5, 1, 2, 0, 1 | 24 |
| `--rom 0168315ad858d8e0` | Subtract 1 from zero, copy across registers, add 1 | 255, 0 at 8 bits or 65535, 0 at 16 bits | 8 |

Each run includes one clock pulse with `HALT` asserted to check that the
state holds. The default is `product` at 8 bits. Use `--period TICKS` to
change the clock period in game ticks and `--limit CYCLES` to change the
256-cycle limit. The structured build uses the planner's estimated
period by default. The `--flat` comparison keeps a floor of 600 game
ticks. The clock stays high for half the period, rounded down, then low
for the remainder. For a conservative comparison across layouts use
`--period 600`. See the [clock measurements](../../../../cpu_todo.md#register-reads-and-instruction-fetch)
for program-specific sweeps and the limits of these estimates.

The normal build uses fixed ROM logic. `--switches` gives the same
hardware for any program, with a bank of 64 levers and a multiplexer tree
for each instruction bit. `--rom HEX` automatically enables switches and
sets them from 16 hex digits. The simulator starts each run from the
unprogrammed placement, sets the selected levers and waits for the circuit
to settle. All registers start at zero. During execution the host toggles
only the clock.

## Instruction encoding

In each byte, bits 7–5 select the operation. Bits 4–3 select register A
and the write destination. Bits 1–0 independently select register B.
For literals and branch targets the low three bits form an unsigned number
from 0 through 7. The PC advances modulo 8 unless a taken branch or
`HALT` overrides it. Arithmetic wraps at the selected data width.

| Bits 7–5 | Instruction | Effect |
| --- | --- | --- |
| 000 | LDI A, n | A gets the zero-extended literal n |
| 001 | MOV A, B | A gets B |
| 010 | ADD A, B | A gets A + B |
| 011 | SUB A, B | A gets A − B |
| 100 | XOR A, B | A gets A XOR B |
| 101 | JNZ A, n | Jump to n if A is nonzero |
| 110 | OUT A | Assert `emit` with A on the output lamps |
| 111 | HALT | Assert `halted` and hold all registers and PC |

For example, the product program encodes as `040d1159d862a3e0`.
The two read selectors address R3 and R1 at instruction 3. The decoded
write enable updates just R3 from the shared ALU result.

| Address | Byte | Instruction |
| ---: | --- | --- |
| 0 | 04 | LDI R0, 4 |
| 1 | 0d | LDI R1, 5 |
| 2 | 11 | LDI R2, 1 |
| 3 | 59 | ADD R3, R1 |
| 4 | d8 | OUT R3 |
| 5 | 62 | SUB R0, R2 |
| 6 | a3 | JNZ R0, 3 |
| 7 | e0 | HALT |

The prefix program encodes as `0509309ad871b3e0`. The instruction format
here is specific to this benchmark. The separate `cpu8` example has a
different accumulator instruction set.

## Placement and checks

[isa.rs](isa.rs) builds the netlist. [layout.rs](layout.rs) describes
the relative pin order and names three logical buses for `plan_lanes_rear`.
The planner infers two regions by walking the indexed words connected to
those buses. Output lamps anchor the bit order vertically, bit zero at the
bottom. Two independent multiplexers read the register bank
onto `read_a` and `read_b`. The ALU returns `wb` to all four write
multiplexers. The highest bit omits the unused carry-out. Fetch, decode,
the PC and the zero test are scalar control logic. The planner places and
routes the gates. The structured example uses a rear input panel for
program switches. The `--flat` comparison keeps the original single
panel and runs the same netlist without the bus constraints.

In the structured build, follow the yellow and orange concrete from the
register bank to the ALU. The magenta return lanes carry the result back.
The three wires of each bit occupy a five-block strip across the channel.
One air block separates neighboring wires and their concrete supports.
The protected straight span is six blocks long, with seven signal positions
including both ends. Bends outside the span join the routing grid.

The panel sets bit order. The lane planner tries four, six and nine blocks
between adjacent rows. At the two tighter pitches a ramp climbs two blocks
over three horizontal steps. The default 8- and 16-bit builds both use
four blocks between wires. Some intermediate widths need six. The 8-bit
channel occupies 30 layers including supports. The complete processor
extends above and below it. Read the actual pitch in blocks from
`report.candidates[report.selected].row_pitch`. The program supplies no
gate coordinates.

The default `--optimize first` takes the first feasible layout. With
`--optimize volume`, `--optimize speed` or `--optimize blocks`, the planner
compares pitches and two register implementations. A selector whose
only load is its own register can share a cell and feedback path with
that register. The command reports how many of these cells it chose.
The speed score estimates data delay. The two explicit periods above
are measured examples for the 8-bit programmable processor. Omit
`--period` to try the planner's estimate on other builds. A shorter stack
can require a wider footprint and more wiring. See the
[vertical density measurements](../../../../cpu_todo.md#vertical-density)
for the tradeoffs.

The planner puts the highest fanout bus near the center and sizes the gate
rows around the register bank. It recognizes two-input selectors from their
truth tables and implements each with two subtracting comparators. A
repeater and a torch receive the same control through a solid block.
The two paths take four game ticks each including the comparator.

In the programmable build the planner combines pairs of single-use
selectors and their parent into a four-way selector on two levels.
Both child selectors must read primary inputs and share a select signal.
Their intermediate results remain available as probes. The 64 switches
feed sixteen such cells and eight final two-way selectors. Register
reads keep two separate stages of two-way selectors.

Each register bit uses two repeater-lock D latches on opposite clock
phases. The master follows D while the clock is low. On the rising edge
the master locks before the slave transfers its value to Q. A disabled
write selects the old Q at D.

ADD and SUB use the same generate and propagate logic. For subtraction
the carry network inverts A to generate a borrow, while the data XOR
still uses the original A. The least significant bit generates the
first carry or borrow. Each later stage computes `G | (P & incoming)`.
The planner recognizes this truth table and can share two rising dust
lines across up to three consecutive stages. Each comparator reads both
lines in parallel. Inspect `report.carry_stacks` for the chains selected
on a given layout. In the netlist, `carry[0]` is the output of operand
bit 1, since `gen[0]` already covers bit 0.

When exporting a settled design, use `hdl::verify::bake` before
`UniversalSchematic::from_hdl` to preserve comparator signal strengths.

The rightmost panel column shows `read_a` continuously. Read it as a
program output only while `emit` is lit. The status lamps and clock sit
to its left. Stand behind the structured machine facing west to set the
64 program levers. Address zero is the rightmost column, address seven
the leftmost, and bit zero is at the bottom. The clock stays at the
front. For other lane designs, `plan_lanes` keeps the single panel and
`plan_lanes_rear` moves every non-clock primary input to the opposite
face. Both use the same column and row coordinates viewed facing east.

At initialization and after every full cycle, [verify.rs](verify.rs)
compares physical probes to the independent integer model in
[reference.rs](reference.rs). Checks cover the fetched byte, write
enables, jump decision, each register's D and Q contacts, the three bus
drivers, both ends of every declared bus run and the output connectors
and lamps. The emitted words come from reading the lamps. These samples
check settled values at clock boundaries. They do not rule out transients
within a cycle.

Use `--blif` to print the netlist or `--compile-only` to report the routed
build without simulation. Both modes work without `mc-tick`.

```sh
cargo test --release --locked -p nucleation-hdl --example datapath --features mc-tick
```

## Procedural components

[`word_loop`](../word_loop.rs) uses `Memory::infer` to identify the two-read,
one-write register file in this example's programmable BLIF. It uses the
matched dimensions to generate a local implementation with a two-block
bit pitch, attaches an ALU and feeds its result back into the write port.
The testbench controls the operation and the addresses each cycle. Use
`datapath` above for a complete processor that fetches its own instructions.

```sh
cargo run --release -p nucleation-hdl --features mc-tick --example word_loop -- 8 88
cargo run --release -p nucleation-hdl --features mc-tick --example word_loop -- 16 94
cargo test --release -p nucleation-hdl --features mc-tick --example pixel_columns
```

[`pixel_columns`](../pixel_columns.rs) uses the same memory generator with
continuous parallel outputs. Its custom tile attaches a lamp to each bit.
See the [hardware module](../../src/hardware/mod.rs) for the general API
and [measurements](../../../../cpu_todo.md#procedural-hardware) for limits.
