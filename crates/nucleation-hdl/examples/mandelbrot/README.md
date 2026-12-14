# Mandelbrot on an eight-bit processor

[mandelbrot.asm](mandelbrot.asm) computes an 8 × 8 image. It visits all 64 points, including both sides of the real axis. The completed physical build needs only a clock. Every lamp is driven by a stored bit.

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

Use another assembly source with `--asm`. The example assembles a new instruction ROM and regenerates the circuit for each program. `--blif FILE` saves the selected processor before routing. The RAM walk fills each address with an XOR pattern, checks both cold and repeated loads, then writes a diagonal through indirect screen addresses. A failure sets the first row to all ones.

```sh
cargo run --release -p nucleation-hdl --example mandelbrot -- --asm crates/nucleation-hdl/examples/mandelbrot/ramtest.asm --cache --blif walk.blif
cargo test --release -p nucleation-hdl --features mc-tick --example mandelbrot
```

## Two-stage processor and register bank

Add `--pipeline` to overlap ROM fetch and decode with execution and writeback. The first edge fills the instruction register. Direct jumps and calls predict their destination. Conditional branches predict taken for backward targets and fall through otherwise. A misprediction or return invalidates the prefetched control word for one cycle. Invalid instructions cannot change flags, registers, RAM or devices. Memory waits hold both stages. The instruction checker compares every committed operation with the same assembly model used by the single-stage processor.

For the 8 × 8 physical pipeline, [Banked::compile](../../src/hardware/banked.rs) attaches a full 16 × 8 register file to the generated logic. Two decoded planes of locked repeaters share the write pulse and data. The two operand buses and the return bus have a two-block bit pitch at the array and spread to six blocks at the logic contacts. Only the clock lever is driven. At each edge the verifier samples both copies of every register bit, the two operand words, the returning data, the logic state and all 65 lamps. The logic simulator supplies the expected values. `--blif` exports the complete structural circuit before physical substitution.

| Physical pipeline option | Effect |
| --- | --- |
| `--physical --pipeline` | Connect the procedural register bank and the three word buses. Route the rest of the logic, including data RAM, with the general planner. |
| `--lanes` | Additionally group internal operations on operand rows. The Mandelbrot build reserves aligned ALU, move and load paths into writeback. The cached product demo groups RAM, device and cache inputs. A missing group or failed route is an error. |
| `--period N` | Clock the banked build every N game ticks. The default adds 156 ticks to the logic estimate as a provisional allowance for the register loop. Verify each design at its selected period. |
| `--flat` | Compare against synthesized registers with general routing throughout. This mode uses its own clock estimate. |

The lane constraints come from generated signal identities. The planner tries both orientations of the channel and chooses the lower estimated logic period, breaking ties by placed block count. The estimate excludes the register bank and connecting buses. A passing period covers the tested program and input sequence.

```sh
cargo run --release -p nucleation-hdl --features mc-tick --example mandelbrot -- --physical --pipeline --period 416
cargo run --release -p nucleation-hdl --features mc-tick --example mandelbrot -- --physical --pipeline --flat
cargo run --release -p nucleation-hdl --features mc-tick --example mandelbrot -- --physical --pipeline --cache --mmio --lanes --period 440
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

The instruction store is a fixed, predecoded ROM of up to 256 words. Each instruction supplies an opcode, a four-bit register field and an eight-bit operand. An eight-bit program counter selects the active word. Unused instruction addresses halt. Arithmetic wraps modulo 256. The two source buses feed one ALU and one writeback port. All state starts at zero.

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
- `0xf0..=0xff` addresses 16 readable display registers. On the small display, the first eight ports each control one row, with bit 7 on the left. The paged screens stage 16 bytes at a time. At 32 × 32 the last byte of each four-byte group commits a row. At 64 × 64 each row takes eight bytes, so stores to `0xf7` and `0xff` commit rows. The last byte goes directly into the new row. A store to `0xff` also advances the page after capturing that row, wrapping after eight pages at 32 × 32 or 32 pages at 64 × 64.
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
