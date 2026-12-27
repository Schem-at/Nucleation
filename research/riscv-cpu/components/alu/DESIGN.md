# Astra RV32I ALU

`build_alu_32()` emits **59,792 blocks in 71 × 70 × 76** (X, Y, Z).
The inclusive bounds are (0, 0, 0) through (70, 69, 75). Drive the inputs
together at tick 0 and hold them stable. All 34 output pins hold the old
value through tick 71 and present the new value at **72 game ticks**
(36 redstone ticks). Sample then, before applying the next inputs.
The tile needs no clock or reset.

| Measure | At `25136106` | Dense ALU |
|---|---:|---:|
| Dimensions | 148 × 97 × 182 | 71 × 70 × 76 |
| Bounding volume | 2,612,792 | 377,720 |
| Occupied blocks | 145,308 | 59,792 |
| Fill | 5.56% | 15.83% |
| Latency | 114 gt | 72 gt |

## Pins

Coordinates are local to `alu32.schem`. The pin names and two-block pitch
are unchanged. **The coordinates have moved.** Index `i` starts at the LSB
and increases upward. Floor levers on the north face drive repeaters at
Z = 1. For integration, replace the levers with equivalent sources driving
south. All output repeaters drive south (+Z) at 0 or 15, active high.
Their Java block-state facing is north, toward the input.

| Bus | Index | (X, Y, Z) | Meaning |
|---|---|---|---|
| a | 0–31 | (47, 5 + 2i, 0) | Left operand |
| b | 0–31 | (53, 5 + 2i, 0) | Right operand, low five bits select shift |
| op | 0–3 | (32, 1 + 2i, 0) | 0 ADD, 1 SUB, 2 SLL, 3 SLT, 4 SLTU, 5 XOR, 6 SRL, 7 SRA, 8 OR, 9 AND |
| br_op | 0–2 | (0, 63 + 2i, 0) | 0 BEQ, 1 BNE, 4 BLT, 5 BGE, 6 BLTU, 7 BGEU |
| y | 0–31 | (45, 5 + 2i, 75) | Result modulo 2³² |
| br_taken | 0 | (3, 69, 75) | Comparison independent of op |
| zero | 0 | (36, 36, 75) | All result bits clear |

## Carry, borrow and logic

Each two-block slice computes the four products 11, 00, 10 and 01 of
(a, b). Two mirrored [ORE carry-cancel arrays](https://forum.openredstone.org/post-33045.html)
at X = 4 and 20 use them in parallel. Addition generates at 11 and
cancels at 00. Borrow generates at 01 and cancels at 10. Combining
[the two unequal products](https://forum.openredstone.org/thread-12327-post-59688.html)
supplies XOR for both sums, the bitwise output and the mismatch ladder.

In each array a subtract comparator compares the strengths of two rising
glass dust lines. The nearest generate or cancel event has the greatest
strength. Sections span bits 0–7, 8–14, 15–21, 22–28 and 29–31. A rise of
14 steps still delivers strength 1. At each boundary the final restored
carry seeds the next section. Every restored tap except the last also
rises one bit to meet operand XOR. Bit 0 has no incoming carry.

Four section boundaries each cost 2 gt for comparison and 2 gt for
restoration. Both engines measure **16 gt between buffered taps**.

| Input | First buffer | Edge | Last buffer | Edge |
|---|---|---:|---|---:|
| 0xffffffff + 1 | (4, 5, 17) | 26 gt | (4, 67, 29) | 42 gt |
| 0 − 1 | (20, 5, 17) | 24 gt | (20, 67, 29) | 40 gt |

The final borrow is unsigned less-than. XOR with the sign difference
gives signed less-than. Two folded staircases take these predicates down
to result bit 0 for SLTU and SLT. On the roof, branch bit 2 selects
between mismatch and a greater-than-or-equal predicate. Bit 1 chooses
signed or unsigned comparison. XNOR with bit 0 gives `br_taken`.

## Five-stage shifter

The [modular barrel](https://www.planetminecraft.com/project/barrel-shifter/)
uses mirrored paths at X = 47 (right) and 59 (left). The low five bits
of b descend between them. At each stage the lowest remaining bit
drives complementary inhibits on the straight and shifted comparators.
Both arms reach the first gate after 9 redstone ticks.

| Distance | Gate Z | Shifted path | Stage delay in redstone ticks |
|---:|---:|---|---:|
| 1 | 16 | Stacked slopes along Z | 2 |
| 2 | 23 | Stacked slopes along Z | 2 |
| 4 | 34 | Two flights of 4 vertical steps | 3 |
| 8 | 43 | Two flights of 8 vertical steps | 5 |
| 16 | 52 | Four flights of 8 vertical steps | 7 |

For the three longer shifts, even and odd bits use adjacent Z rows.
Each row has four blocks of vertical pitch, enough for a concrete
staircase that moves one level per dust cell. Repeaters turn the
staircases back across X. The paths rejoin at two-block pitch at the
next stage. A single extra lane at Y = 69 carries `op[0] AND a[31]`
through the right barrel. Each descending flight fans that bit into
the lanes it vacates, providing sign fill on SRA and zero fill on SRL.

## Selection and timing

* The floor decoder uses nine rows. OR enables both AND and XOR.
  SRL and SRA share a row. The broadcast towers fold five glass
  sections into three columns, with matched five-redstone-tick taps.
* At crossings a strongly powered block supports a perpendicular
  repeater. Concrete also replaces dust and its support immediately
  after a driver where the next connection can read the powered block.
  Glass isolates roof dust from the top slice's torches.
* The arithmetic and bitwise paths merge at Z = 50. At Z = 72 the
  central result line receives this word, both comparisons and both
  barrels at 62 gt. Only the selected operation contributes.
* The low 18 result bits rise on glass and the high 14 descend in
  three flights. The two reductions meet at bit 17 before inversion
  and buffering. Matched delays bring `y`, `zero` and `br_taken` to
  the same 72 gt edge.

## Reproduction and verification

Run these commands in this directory.

```sh
cargo run --profile test --example export
cargo test -- --nocapture
cargo clippy --all-targets -- -D warnings
cargo fmt --check
```

The export is a settled Sponge v3 schematic for Java 1.21.1, DataVersion
3955. It contains 28,594 light blue concrete, 3,263 glass, 19,178 dust,
7,194 repeaters, 516 wall torches, 976 comparators and 71 levers.
It uses no pistons or server extensions. The verification engines are
`mc_tick::Simulation` and Cranelift `mc_tick_jit::NativeTickGraph`.
[MCHPRS Redpiler](https://github.com/MCHPR/MCHPRS/blob/master/docs/Redpiler.md)
is background on compiled redstone simulation.

The tests check supports, permitted blocks, pin positions, receivers and
output directions. They reload the checked-in schematic, compare every
occupied cell against a fresh build, and require all graph nodes to be
JIT compiled. The first four vectors also exercise the ordinary mc-tick
scheduler before enabling its compiled tick path.

The 12,572 vectors include all 60 opcode and branch pairs, signed and
unsigned edge cases, walking bits, carry and borrow boundaries, 600
seeded random operand pairs, 8,192 additional random transitions and
3,072 one-hot shifts covering every source bit, distance and shift op.
Both engines check all 34 pins every game tick and must be quiescent at
72 gt. The forward pass continues through 88 gt to catch late updates.
The reverse pass applies inputs every 72 gt without idle ticks, for
25,144 input applications in total.
