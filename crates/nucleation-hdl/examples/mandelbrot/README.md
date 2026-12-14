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

For the larger picture, execute the processor, RAM, cache and complete 1,024-bit display as a Boolean circuit. With the tick feature, replay its observed bus transfers on a separate redstone screen. This tests all 1,024 lamps after each of the 32 writes. A fully routed 32 × 32 processor run remains future work.

```sh
cargo run --release -p nucleation-hdl --features mc-tick --example mandelbrot -- --large
```

Use another assembly source with `--asm`. The example assembles a new instruction ROM and regenerates the circuit for each program. `--blif FILE` saves the selected processor before routing. The RAM walk fills each address with an XOR pattern, checks both cold and repeated loads, then writes a diagonal through indirect screen addresses. A failure sets the first row to all ones.

```sh
cargo run --release -p nucleation-hdl --example mandelbrot -- --asm crates/nucleation-hdl/examples/mandelbrot/ramtest.asm --cache --blif walk.blif
cargo test --release -p nucleation-hdl --features mc-tick --example mandelbrot
```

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

- `0x00..0xef` addresses 240 writable bytes. The full configuration uses [Memory](../../src/hardware/memory.rs) and keeps all 16 registers. A smaller build removes unused registers and memory words when the fixed ROM proves they are unreachable. The 8 × 8 program needs nine registers and two bytes of working RAM. Either indirect instruction retains the entire address space.
- `0xf0..0xff` addresses readable display registers. In the small design the first eight ports each control one row, with bit 7 on the left. The larger design stages four bytes per row. A write to the fourth byte also captures the entire row in a 32-word, 32-bit frame RAM. The store to `0xff` advances the three-bit page counter after capturing that page’s fourth row.
- [Cache](../../src/hardware/cache.rs) has four direct-mapped one-byte lines, each with a valid bit and a six-bit tag. Stores write through and allocate. A read miss refills on acknowledgment. Screen addresses bypass the cache. While waiting, the CPU holds the request, PC and register state. The RAM accepts a write exactly once.
- `--wait N` sets the number of extra clock edges for backing RAM transactions, from 0 through 255. The default is 3. These are configurable wait states for a memory experiment. They are independent of propagation time measured in game ticks. Direct local RAM in the compact build has no added waits.

| Program | RAM reads without cache | Read hits with cache | RAM writes | MMIO accesses | Edges without cache | Edges with cache |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| 8 × 8 Mandelbrot | 652 | 652 | 72 | 8 | 8,063 | 6,107 |
| RAM walk | 480 | 240 | 240 | 16 | 6,302 | 5,582 |

Both comparisons use three wait states. The Mandelbrot program writes its two temporary bytes before loading them. All loads therefore hit. The placed local-memory design finishes in 5,891 edges and uses less space. Cache benefits depend on working set, memory latency and the cost of the extra logic.

## Numerical checks

The 8 × 8 sample grid starts at (−32, 15) and advances by (6, −5) in units of 1/16. The escape test uses the unsigned sum of two rounded squares. The identity `(x + y)² − x² − y²` produces the cross term. The final row bytes are `04 0e 2e fe 2e 0e 04 00`.

[zoom.rs](zoom.rs) generates a 226-word program using coordinates in units of 1/64. Its multiplication subroutine produces a 16-bit product with shifts and additions. It saves the outer return address in RAM and rounds after computing the wider real and imaginary terms. The default frame takes 847,157 instructions including HALT. Its selected viewport starts at (−125, 93) with steps of (6, −6).

Each program tests nine orbit values and lights a pixel if the orbit survives. This finite test approximates the Mandelbrot set. The chosen views agree with double precision at every pixel for that iteration limit. In a closer 16-iteration view, 29 of 1,024 classifications differ. The independent fixed-point check matches both views exactly.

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
