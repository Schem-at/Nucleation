# Self-testing benchmark schematics

Real redstone circuits that say what they are. Each `.schem` holds a chest at
its corner with a few written books. The books declare typed input and output
ports, unit tests for function and timing, and a benchmark profile, all in
[Insign](../../crates/nucleation/src/insign.rs). There are no sidecar files: copy
a schematic anywhere and it can still be tested, measured and called.

```sh
cargo schem-bench test    benchmarks/schematics
cargo schem-bench bench   benchmarks/schematics
cargo schem-bench inspect benchmarks/schematics/sequential/counter4.schem
cargo schem-bench exec    benchmarks/schematics/combinational/alu8.schem \
    --inputs '{"a": 200, "b": 55, "op": 1}'
cargo schem-bench codegen benchmarks/schematics/sequential/toy_cpu4.schem \
    --lang python --out toy_cpu4.py
```

`cargo schem-bench` is an alias for `cargo run --release -q -p nucleation
--features schem-bench --bin schem-bench --`. Add `--json` for machine-readable
output. `test` exits with 1 if any test fails.

Circuits run on `mc-tick`, the vanilla-accurate engine. **All times are game
ticks** (gt): 20 per second, two per redstone tick.

Every circuit here is original to this repository and covered by its
[MIT licence](../../LICENSE). Each file names its source in `doc.source`: a
generator, or a script in `research/redstone-eda`. Circuits by other people are
[imported on request](#third-party-circuits), never stored.

## Corpus

*Settle* is the slowest step of the benchmark load, in game ticks. *ticks/s* and
*calls/s* are the median speed of `mc-tick` over 11 samples, and *IQR* is the
spread of its middle half; see [Measuring speed](#measuring-speed). A port
written `a`:8 is eight bits wide.

Measured on 2026-12-27 on an Apple M4 in everyday use, built without
link-time optimization. Twelve circuits whose first IQR was above 10% were
measured once more, and the second result stands. Compare speeds within this
table, not with other machines. `hex_priority_encoder` has no speed: levers act
on dust at once, so its load takes no ticks.

<!-- corpus:begin -->
121 circuits, 165 tests, 12,257 checked steps.

### Combinational

| circuit | what it does | ports | tests / steps | settle | ticks/s | IQR | calls/s |
|---|---|---|--:|--:|--:|--:|--:|
| [add_sub_flags8](combinational/add_sub_flags8.schem) | Signed 8-bit adder and subtractor with overflow and zero flags. | `a`:8 `b`:8 `sub` → `overflow` `y`:8 `zero` | 1 / 128 | 104 | 35.2k | 7.1% | 583 |
| [alu8](combinational/alu8.schem) | 8-bit ALU. op is one-hot: 1 add, 2 subtract, 4 and, 8 xor. | `a`:8 `b`:8 `cin` `op`:4 → `cout` `y`:8 | 2 / 69 | 154 | 9.97k | 9.4% | 79 |
| [arithmetic_shifter8](combinational/arithmetic_shifter8.schem) | Shifts a byte left, right, or right keeping its sign, by 0 to 7 places. | `arith` `by`:3 `d`:8 `right` → `y`:8 | 1 / 96 | 50 | 41.6k | 2.9% | 1.26k |
| [barrel_shifter8](combinational/barrel_shifter8.schem) | Shifts or rotates a byte left by 0 to 7 places. | `by`:3 `d`:8 `rotate` → `y`:8 | 1 / 80 | 28 | 56.6k | 0.8% | 2.08k |
| [bcd_adder](combinational/bcd_adder.schem) | Adds two decimal digits and a carry; tested on all 200 valid inputs. | `a`:4 `b`:4 `cin` → `cout` `sum`:4 | 1 / 200 | 58 | 86.0k | 2.8% | 1.75k |
| [bcd_to_7seg](combinational/bcd_to_7seg.schem) | Decimal digit to seven segments: bit 0 is segment a, bit 6 is g. Codes over 9 are blank. | `bcd`:4 → `seg`:7 | 2 / 26 | 38 | 33.3k | 7.8% | 996 |
| [bcd_to_binary](combinational/bcd_to_binary.schem) | Two decimal digits to a binary number from 0 to 99. | `ones`:4 `tens`:4 → `bin`:7 | 1 / 100 | 40 | 84.1k | 3.0% | 2.43k |
| [binary_to_bcd8](combinational/binary_to_bcd8.schem) | Byte to three decimal digits by double dabble. | `bin`:8 → `hundreds`:2 `ones`:4 `tens`:4 | 2 / 264 | 196 | 5.47k | 12.3% | 30 |
| [carry_lookahead_adder16](combinational/carry_lookahead_adder16.schem) | 16-bit adder with two levels of carry lookahead, over bits and over nibbles. | `a`:16 `b`:16 `cin` → `cout` `sum`:16 | 2 / 65 | 86 | 15.0k | 2.2% | 286 |
| [carry_lookahead_adder8](combinational/carry_lookahead_adder8.schem) | 8-bit adder; two 4-bit groups compute all their carries at once. | `a`:8 `b`:8 `cin` → `cout` `sum`:8 | 2 / 101 | 80 | 36.9k | 1.2% | 805 |
| [carry_select_adder8](combinational/carry_select_adder8.schem) | 8-bit adder that computes its upper half for both carries, then picks one. | `a`:8 `b`:8 `cin` → `cout` `sum`:8 | 2 / 97 | 46 | 40.7k | 2.4% | 1.15k |
| [comparator8](combinational/comparator8.schem) | Unsigned magnitude comparator: lt, eq and gt of two bytes. | `a`:8 `b`:8 → `eq` `gt` `lt` | 1 / 64 | 38 | 76.2k | 5.1% | 3.11k |
| [crc8_byte](combinational/crc8_byte.schem) | CRC-8 of one more byte in a single step, polynomial 0x07. | `crc`:8 `d`:8 → `next`:8 | 2 / 73 | 28 | 96.0k | 1.3% | 3.08k |
| [decoder3to8](combinational/decoder3to8.schem) | 3-to-8 line decoder with enable. | `en` `sel`:3 → `y`:8 | 2 / 19 | 26 | 93.3k | 1.4% | 4.50k |
| [divider4](combinational/divider4.schem) | 4-bit restoring divider: q = n / d, r = n mod d. d = 0 gives q = 15, r = n. | `d`:4 `n`:4 → `q`:4 `r`:4 | 1 / 256 | 168 | 27.0k | 2.2% | 337 |
| [full_adder](combinational/full_adder.schem) | One-bit full adder from subtracting comparators. | `a` `b` `cin` → `cout` `sum` | 2 / 9 | 18 | 656k | 8.8% | 39.2k |
| [gray_decoder4](combinational/gray_decoder4.schem) | Gray code to binary; consecutive codes differ in one bit. | `gray`:4 → `bin`:4 | 2 / 32 | 28 | 210k | 4.5% | 8.24k |
| [hamming74_decoder](combinational/hamming74_decoder.schem) | Corrects any single wrong bit of a Hamming(7,4) word; error is its position, or 0. | `code`:7 → `d`:4 `error`:3 | 1 / 128 | 40 | 106k | 1.1% | 2.81k |
| [hamming74_encoder](combinational/hamming74_encoder.schem) | Adds three parity bits to four data bits so that any one wrong bit can be found. | `d`:4 → `code`:7 | 1 / 32 | 18 | 238k | 1.1% | 12.3k |
| [kogge_stone_adder32](combinational/kogge_stone_adder32.schem) | 32-bit Kogge-Stone parallel-prefix adder, over 150,000 blocks. | `a`:32 `b`:32 `cin` → `cout` `sum`:32 | 2 / 21 | 258 | 2.16k | 4.7% | 12 |
| [life_rule](combinational/life_rule.schem) | Conway's Game of Life for one cell and its eight neighbours; tested exhaustively. | `alive` `near`:8 → `next` | 1 / 512 | 54 | 99.9k | 1.5% | 2.37k |
| [multiplier4x4](combinational/multiplier4x4.schem) | 4x4-bit array multiplier in four stacked planes; tested exhaustively. | `a`:4 `b`:4 → `p`:8 | 2 / 260 | 274 | 9.52k | 5.7% | 48 |
| [multiplier8x8](combinational/multiplier8x8.schem) | 8x8-bit multiplier: a carry-save tree over 64 partial products. | `a`:8 `b`:8 → `p`:16 | 1 / 64 | 170 | 3.57k | 1.9% | 27 |
| [mux8to1](combinational/mux8to1.schem) | 8-to-1 multiplexer: three levels of 2-to-1. | `d`:8 `sel`:3 → `y` | 1 / 64 | 22 | 288k | 2.9% | 14.6k |
| [parity8](combinational/parity8.schem) | Parity of a byte: odd is 1 when an odd number of bits are set. | `d`:8 → `odd` | 1 / 256 | 24 | 307k | 7.5% | 12.7k |
| [popcount8](combinational/popcount8.schem) | Counts the ones in a byte. | `d`:8 → `n`:4 | 1 / 256 | 54 | 49.2k | 3.5% | 1.11k |
| [priority_encoder8](combinational/priority_encoder8.schem) | Index of the highest set bit of a byte; valid is 0 when there is none. | `d`:8 → `index`:3 `valid` | 1 / 256 | 38 | 60.5k | 1.7% | 2.35k |
| [ripple_carry_adder16](combinational/ripple_carry_adder16.schem) | Sixteen full adder cells joined by abutment; the carry crosses all of them. | `a`:16 `b`:16 `cin` → `cout` `sum`:16 | 2 / 65 | 352 | 52.7k | 2.3% | 475 |
| [ripple_carry_adder4](combinational/ripple_carry_adder4.schem) | Four full adder cells joined by abutment; tested exhaustively. | `a`:4 `b`:4 `cin` → `cout` `sum`:4 | 3 / 545 | 88 | 205k | 3.3% | 3.81k |
| [ripple_carry_adder8](combinational/ripple_carry_adder8.schem) | Eight full adder cells joined by abutment. | `a`:8 `b`:8 `cin` → `cout` `sum`:8 | 2 / 65 | 176 | 165k | 2.3% | 2.14k |
| [saturating_adder8](combinational/saturating_adder8.schem) | Signed 8-bit adder that stops at -128 and 127 instead of wrapping. | `a`:8 `b`:8 → `y`:8 | 1 / 96 | 108 | 37.4k | 5.3% | 747 |
| [signed_multiplier4](combinational/signed_multiplier4.schem) | Two's complement 4x4-bit multiplier (Baugh-Wooley); tested exhaustively. | `a`:4 `b`:4 → `p`:8 | 1 / 256 | 90 | 38.8k | 2.0% | 553 |
| [sorting_network4x4](combinational/sorting_network4x4.schem) | Sorts four 4-bit numbers with five compare-and-swap units; y0 is the smallest. | `a`:4 `b`:4 `c`:4 `d`:4 → `y0`:4 `y1`:4 `y2`:4 `y3`:4 | 1 / 56 | 106 | 17.7k | 1.5% | 236 |
| [square_root8](combinational/square_root8.schem) | Integer square root of a byte: n = root * root + rem; tested exhaustively. | `n`:8 → `rem`:5 `root`:4 | 1 / 256 | 134 | 34.4k | 1.1% | 348 |

### Sequential

| circuit | what it does | ports | tests / steps | settle | ticks/s | IQR | calls/s |
|---|---|---|--:|--:|--:|--:|--:|
| [accumulator4](sequential/accumulator4.schem) | Clocked accumulator: q becomes q + b modulo 16 on every rising edge. | `b`:4 `clk` → `q`:4 | 1 / 32 | 22 | 9.54M | 3.2% | 76.3k |
| [bcd_counter2](sequential/bcd_counter2.schem) | Two decimal digits counting from 00 to 99. | `clk` `en` `rst` → `ones`:4 `tens`:4 | 1 / 210 | 22 | 8.64M | 1.9% | 166k |
| [bulb_counter8](sequential/bulb_counter8.schem) | 8-bit ripple counter from eight copper bulbs; every count is tested. | `clk` → `q`:8 | 1 / 516 | 30 | 6.38M | 2.1% | 426k |
| [clock_divider16](sequential/clock_divider16.schem) | Four copper bulbs in a ripple chain divide the clock by 2, 4, 8 and 16. | `clk` → `q`:4 | 1 / 17 | 8 | 5.99M | 0.1% | 250k |
| [combination_lock](sequential/combination_lock.schem) | Opens after the digits 7 2 9 4 and stays open until reset; right counts the good ones. | `clk` `digit`:4 `enter` `rst` → `open` `right`:3 | 1 / 38 | 22 | 5.15M | 1.4% | 103k |
| [counter4](sequential/counter4.schem) | Synchronous 4-bit counter: a register feeding an incrementer. Period 140 gt. | `clk` → `q`:4 | 2 / 19 | 22 | 2.40M | 1.4% | 17.2k |
| [crc8_serial](sequential/crc8_serial.schem) | CRC-8 of a serial message, polynomial 0x07, highest bit first. | `bit` `clk` `rst` → `crc`:8 | 1 / 146 | 22 | 6.90M | 2.9% | 197k |
| [d_flip_flop](sequential/d_flip_flop.schem) | Rising-edge flip-flop: two repeater latches on opposite clock phases. | `clk` `d` → `q` | 2 / 30 | 10 | 8.30M | 1.2% | 830k |
| [d_latch](sequential/d_latch.schem) | Transparent latch: a repeater frozen by a powered repeater at its side. | `d` `hold` → `q` | 2 / 11 | 4 | 5.91M | 3.0% | 543k |
| [debouncer](sequential/debouncer.schem) | Follows its input only after four equal samples in a row. | `clk` `noisy` `rst` → `clean` | 1 / 70 | 16 | 9.75M | 6.8% | 263k |
| [fibonacci8](sequential/fibonacci8.schem) | Fibonacci numbers modulo 256, one per clock. | `clk` `rst` → `f`:8 | 1 / 62 | 26 | 2.27M | 2.2% | 46.3k |
| [fifo4x4](sequential/fifo4x4.schem) | First-in first-out queue of four 4-bit words. Ignores a push when full, a pop when empty. | `clk` `d`:4 `pop` `push` `rst` → `count`:3 `empty` `q`:4 | 1 / 114 | 46 | 2.08M | 2.5% | 33.1k |
| [gcd4](sequential/gcd4.schem) | Greatest common divisor of two numbers from 1 to 15 by repeated subtraction. | `a`:4 `b`:4 `clk` `load` `rst` → `done` `g`:4 | 1 / 64 | 80 | 3.10M | 3.7% | 44.3k |
| [gray_counter4](sequential/gray_counter4.schem) | 4-bit counter in Gray code: one output bit changes per clock. | `clk` `en` `rst` → `gray`:4 | 1 / 46 | 24 | 5.73M | 0.6% | 159k |
| [johnson_counter4](sequential/johnson_counter4.schem) | Twisted ring counter: eight states, one bit changing per clock. | `clk` `rst` → `q`:4 | 1 / 38 | 18 | 4.22M | 0.6% | 222k |
| [lfsr16](sequential/lfsr16.schem) | 16-bit linear feedback shift register, taps 16 15 13 4: period 65,535. | `clk` `rst` → `q`:16 | 1 / 130 | 34 | 3.73M | 1.4% | 88.9k |
| [lfsr8](sequential/lfsr8.schem) | Pseudo-random bytes from a linear feedback shift register, taps 8 6 5 4: period 255. | `clk` `rst` → `q`:8 | 2 / 580 | 22 | 4.00M | 2.6% | 143k |
| [mac4](sequential/mac4.schem) | Multiply-accumulate: acc += a * b modulo 256 on every enabled clock. | `a`:4 `b`:4 `clk` `en` `rst` → `acc`:8 | 1 / 74 | 22 | 3.55M | 0.5% | 25.5k |
| [pwm4](sequential/pwm4.schem) | Pulse-width modulator: out is high for duty of every 16 clocks. | `clk` `duty`:4 `rst` → `out` `phase`:4 | 1 / 98 | 60 | 9.65M | 5.3% | 179k |
| [ram8x4](sequential/ram8x4.schem) | Eight words of four bits with a shared read and write address. | `addr`:3 `clk` `d`:4 `rst` `we` → `q`:4 | 1 / 98 | 68 | 1.61M | 2.1% | 25.6k |
| [register8](sequential/register8.schem) | 8-bit edge-triggered register; the clock runs down a repeated column. | `clk` `d`:8 → `q`:8 | 2 / 24 | 24 | 5.64M | 5.6% | 161k |
| [register_file4x4](sequential/register_file4x4.schem) | Four 4-bit registers: one write port, two independent read ports. | `clk` `d`:4 `ra`:2 `rb`:2 `rd`:2 `rst` `we` → `a`:4 `b`:4 | 1 / 98 | 60 | 2.24M | 1.2% | 42.2k |
| [ring_oscillator](sequential/ring_oscillator.schem) | Torch and two four-step repeaters in a loop: a clock of period 36 while enabled. | `enable` → `clk` | 2 / 5 | – | 96.8M | 1.0% | – |
| [rs_nor_latch](sequential/rs_nor_latch.schem) | Set-reset latch from two cross-coupled torches. | `reset` `set` → `nq` `q` | 2 / 16 | 4 | 11.5M | 2.1% | 612k |
| [sequence_detector](sequential/sequence_detector.schem) | Raises hit when the last four bits were 1011; matches may overlap. | `bit` `clk` `rst` → `hit` | 1 / 82 | 28 | 6.54M | 1.1% | 297k |
| [sequential_multiplier4](sequential/sequential_multiplier4.schem) | Shift-and-add multiplier: 4 x 4 bits in four clocks after start, with one adder. | `a`:4 `b`:4 `clk` `rst` `start` → `busy` `p`:8 | 1 / 62 | 32 | 2.24M | 1.8% | 39.9k |
| [serial_adder](sequential/serial_adder.schem) | Adds two numbers of any length, one bit of each per clock, lowest first. | `a` `b` `clk` `rst` → `carry` `sum` | 1 / 70 | 18 | 9.47M | 1.8% | 338k |
| [shift_register8](sequential/shift_register8.schem) | Serial-in parallel-out shift register. q bit k is stage k, newest bit first. | `clk` `d` → `q`:8 | 1 / 48 | 24 | 7.68M | 1.7% | 265k |
| [stack4x4](sequential/stack4x4.schem) | Last-in first-out stack of four 4-bit words. Ignores a push when full, a pop when empty. | `clk` `d`:4 `pop` `push` `rst` → `count`:3 `q`:4 | 1 / 98 | 52 | 2.51M | 1.6% | 45.6k |
| [t_flip_flop](sequential/t_flip_flop.schem) | Copper bulb toggle: every rising edge flips the bulb, read by a comparator. | `t` → `q` | 2 / 12 | 2 | 5.08M | 2.1% | 317k |
| [toy_computer](sequential/toy_computer.schem) | The 4-bit CPU with four words of memory; its program is eight bytes on 64 levers. | `clk` `prog`:64 `rst` → `acc`:4 `carry` `halted` `out`:4 `pc`:3 | 3 / 124 | 64 | 742k | 5.6% | 4.76k |
| [toy_cpu4](sequential/toy_cpu4.schem) | 4-bit accumulator CPU; the caller plays instruction and data memory. acc is the write data. | `clk` `instr`:8 `mem_in`:4 `rst` → `acc`:4 `carry` `halted` `mem_addr`:4 `mem_we` `out`:4 `pc`:4 | 3 / 156 | 36 | 2.11M | 1.0% | 16.7k |
| [traffic_light](sequential/traffic_light.schem) | Crossing controller; the main road stays green until a car waits. 1 red, 2 yellow, 4 green. | `car` `clk` `rst` → `main`:3 `side`:3 | 1 / 34 | 32 | 3.87M | 7.4% | 129k |
| [uart_loopback8](sequential/uart_loopback8.schem) | Serial transmitter and receiver on one line: a byte in, ten bits across, a byte out. | `clk` `d`:8 `rst` `start` → `busy` `line` `q`:8 `valid` | 1 / 90 | 44 | 1.82M | 2.5% | 29.3k |
| [uart_rx8](sequential/uart_rx8.schem) | Serial receiver, one bit per clock: valid for one clock per byte, error if no stop bit. | `clk` `rst` `rx` → `d`:8 `error` `valid` | 1 / 94 | 28 | 4.07M | 0.4% | 63.6k |
| [uart_tx8](sequential/uart_tx8.schem) | Serial transmitter: one start bit, eight data bits, one stop bit, one bit per clock. | `clk` `d`:8 `rst` `start` → `busy` `tx` | 1 / 70 | 28 | 2.85M | 2.6% | 64.7k |
| [universal_shift_register8](sequential/universal_shift_register8.schem) | Register that holds, shifts up, shifts down or loads: mode 0, 1, 2, 3. | `bit` `clk` `d`:8 `mode`:2 `rst` → `q`:8 | 1 / 98 | 24 | 3.57M | 3.5% | 83.1k |
| [up_down_counter4](sequential/up_down_counter4.schem) | 4-bit counter with enable, direction and synchronous reset. | `clk` `en` `rst` `up` → `q`:4 | 2 / 102 | 22 | 8.87M | 8.2% | 177k |

### Analog

| circuit | what it does | ports | tests / steps | settle | ticks/s | IQR | calls/s |
|---|---|---|--:|--:|--:|--:|--:|
| [hex_abs_diff](analog/hex_abs_diff.schem) | Distance of two signal strengths: y = \|a - b\|. | `a`:4 `b`:4 → `y`:4 | 1 / 256 | 14 | 712k | 0.8% | 51.2k |
| [hex_adder](analog/hex_adder.schem) | Adds two hex digits as signal strengths: sum modulo 16, and a carry. | `a`:4 `b`:4 → `carry` `sum`:4 | 1 / 256 | 18 | 657k | 0.6% | 44.6k |
| [hex_codec](analog/hex_codec.schem) | Four bits encoded onto one wire as signal strength, carried, and decoded again. | `d`:4 → `q`:4 `wire`:4 | 1 / 48 | 86 | 416k | 0.6% | 5.48k |
| [hex_compare](analog/hex_compare.schem) | Magnitude comparator for two signal strengths: lt, eq and gt. | `a`:4 `b`:4 → `eq` `gt` `lt` | 1 / 256 | 16 | 640k | 1.5% | 49.5k |
| [hex_equal](analog/hex_equal.schem) | Equality of two signal strengths: y = 1 when a = b. | `a`:4 `b`:4 → `y` | 1 / 256 | 16 | 690k | 2.4% | 46.6k |
| [hex_fader](analog/hex_fader.schem) | Pulse stretcher: after release the strength falls by 2 every 4 ticks, 15 to 0. | `on` → `level`:4 | 1 / 6 | 30 | 3.97M | 3.0% | 132k |
| [hex_inverter](analog/hex_inverter.schem) | Complement of a signal strength: y = 15 - a. | `a`:4 → `y`:4 | 2 / 50 | 4 | 1.13M | 0.9% | 288k |
| [hex_latch](analog/hex_latch.schem) | Memory cell for one signal strength: a loop of four comparators. | `d`:4 `load` → `q`:4 | 1 / 60 | 20 | 7.28M | 0.5% | 156k |
| [hex_max](analog/hex_max.schem) | Maximum: dust between two comparators keeps the stronger signal. | `a`:4 `b`:4 → `y`:4 | 1 / 256 | 2 | 508k | 4.6% | 255k |
| [hex_min](analog/hex_min.schem) | Minimum from two subtractions: y = a - max(a - b, 0). | `a`:4 `b`:4 → `y`:4 | 1 / 256 | 8 | 463k | 4.5% | 87.8k |
| [hex_mux](analog/hex_mux.schem) | Analog multiplexer: y = sel ? b : a, losslessly for every strength. | `a`:4 `b`:4 `sel` → `y`:4 | 1 / 96 | 6 | 448k | 1.5% | 98.2k |
| [hex_priority_encoder](analog/hex_priority_encoder.schem) | Fifteen levers on one wire: y is the number of the highest one set, from 1. | `d`:15 → `y`:4 | 1 / 64 | 0 | – | – | – |
| [hex_register16](analog/hex_register16.schem) | 16-bit register on four wires: one analog cell and one load line per hex digit. | `d`:16 `load`:4 → `q`:16 | 1 / 60 | 20 | 3.14M | 4.0% | 67.2k |
| [hex_register_bank4](analog/hex_register_bank4.schem) | Four analog memory cells on shared buses; read and write are one line per word. | `d`:4 `read`:4 `write`:4 → `q`:4 | 1 / 64 | 52 | 13.9M | 0.7% | 157k |
| [hex_saturating_adder](analog/hex_saturating_adder.schem) | Analog adder that stops at 15: y = 15 - (15 - a - b). | `a`:4 `b`:4 → `y`:4 | 1 / 256 | 10 | 553k | 0.5% | 82.1k |
| [hex_side_isolation](analog/hex_side_isolation.schem) | A powered block beside a comparator is not a side input: y = a whatever power does. | `a`:4 `power` → `y`:4 | 2 / 35 | 2 | 730k | 0.9% | 377k |
| [hex_sorter](analog/hex_sorter.schem) | Puts two signal strengths in order: low is the weaker, high the stronger. | `a`:4 `b`:4 → `high`:4 `low`:4 | 1 / 256 | 8 | 458k | 4.0% | 72.6k |
| [hex_subtractor](analog/hex_subtractor.schem) | Subtracting comparator: y = max(a - b, 0). Inputs are barrel fill levels. | `a`:4 `b`:4 → `y`:4 | 2 / 258 | 4 | 580k | 1.1% | 250k |
| [hex_threshold](analog/hex_threshold.schem) | Comparing comparator: y = a while a >= b, otherwise 0. | `a`:4 `b`:4 → `y`:4 | 1 / 256 | 4 | 561k | 1.5% | 247k |
| [hex_to_unary](analog/hex_to_unary.schem) | Dust loses one strength per block, so strength a lights the first a of 15 wires. | `a`:4 → `y`:15 | 1 / 48 | 2 | 423k | 6.1% | 216k |

### Mechanical

| circuit | what it does | ports | tests / steps | settle | ticks/s | IQR | calls/s |
|---|---|---|--:|--:|--:|--:|--:|
| [dropper_counter](mechanical/dropper_counter.schem) | Each pulse drops one item into a container; after n of 9 it reads floor(14 n / 27) + 1. | `step` → `level`:4 | 1 / 11 | 6 | 6.13M | 2.6% | 307k |
| [hopper_clock](mechanical/hopper_clock.schem) | One item passed between two hoppers, 7 ticks each way: a clock of period 14. | `hold` → `clk` | 2 / 6 | – | 9.25M | 0.4% | – |
| [hopper_timer](mechanical/hopper_timer.schem) | Hopper timer: busy for 20 items at one item per 8 ticks after release. | `hold` → `busy` | 3 / 7 | 3 | 6.90M | 1.9% | 87.3k |
| [item_counter](mechanical/item_counter.schem) | Hopper feeding a dropper; the comparator level is floor(14 n / 9) + 1 after n items. | `hold` → `level`:4 | 1 / 7 | 6 | 7.26M | 1.2% | 323k |
| [item_sorter](mechanical/item_sorter.schem) | Hopper filter: takes redstone out of a mixed stream and lets everything else pass. | `hold` → `other` `stored` `wanted` | 2 / 6 | 106 | 4.64M | 2.7% | 34.8k |
| [observer_chain16](mechanical/observer_chain16.schem) | Sixteen observers pass one pulse along, two ticks each. | `in` → `out`:4 | 1 / 2 | 34 | 9.50M | 2.1% | 237k |
| [observer_clock](mechanical/observer_clock.schem) | Two observers face to face: a clock of period 4, started by a piston. | `run` → `clk` | 2 / 6 | – | 5.09M | 1.3% | – |
| [observer_pulse_multiplier](mechanical/observer_pulse_multiplier.schem) | Every change of the input becomes four pulses, 4 ticks apart. | `in` → `out` | 1 / 4 | 16 | 6.08M | 1.0% | 253k |
| [piston_door2x2](mechanical/piston_door2x2.schem) | 2x2 sticky piston door; the lower pistons close by quasi-connectivity. | `close` → `door`:4 | 2 / 10 | 3 | 1.89M | 0.9% | 189k |
| [piston_push_limit](mechanical/piston_push_limit.schem) | A piston pushes twelve blocks and refuses thirteen. | `push`:2 → `moved`:2 | 2 / 3 | 3 | 2.61M | 1.5% | 261k |
| [piston_switch](mechanical/piston_switch.schem) | Changeover switch: a piston moves a redstone block from wire a to wire b. | `sel` → `a` `b` | 2 / 10 | 3 | 3.88M | 2.7% | 388k |
| [piston_t_flip_flop](mechanical/piston_t_flip_flop.schem) | A sticky piston drops its block on one short pulse and takes it back on the next. | `t` → `q` | 2 / 10 | 4 | 5.76M | 1.5% | 288k |
| [piston_wire_cutter](mechanical/piston_wire_cutter.schem) | A piston cuts a climbing wire by moving a block above it: out = in and not cut. | `cut` `in` → `out` | 2 / 11 | 3 | 3.70M | 3.3% | 370k |
| [slime_honey_split](mechanical/slime_honey_split.schem) | A lifted slime block carries the iron beside it and leaves the honey, which does not stick. | `lift` → `honey`:2 `iron`:2 | 1 / 8 | 3 | 3.83M | 1.6% | 383k |
| [slime_lift](mechanical/slime_lift.schem) | A piston lifts a slime block, which carries four iron blocks with it. | `lift` → `high`:4 `low`:4 | 1 / 8 | 3 | 3.59M | 0.6% | 359k |

### Stress

| circuit | what it does | ports | tests / steps | settle | ticks/s | IQR | calls/s |
|---|---|---|--:|--:|--:|--:|--:|
| [bulb_bank64](stress/bulb_bank64.schem) | Eight ripple counters of eight copper bulbs each, counting down on their own clocks. | `clk`:8 → `q_hi`:32 `q_lo`:32 | 1 / 96 | 16 | 1.67M | 2.0% | 111k |
| [clock_array64](stress/clock_array64.schem) | Sixty-four ring oscillators of period 36: constant activity, no input. | `enable_hi`:32 `enable_lo`:32 → `clk_hi`:32 `clk_lo`:32 | 2 / 3 | – | 3.24M | 0.5% | – |
| [comparator_pipeline32x16](stress/comparator_pipeline32x16.schem) | Sixteen lanes of 32 comparators in a row, with no wire between them. | `in`:16 → `out`:16 | 1 / 32 | 64 | 450k | 1.4% | 7.03k |
| [dust_bus16](stress/dust_bus16.schem) | Sixteen 120-block wires, refreshed every 14 blocks: power propagation. | `in`:16 → `out`:16 | 1 / 32 | 16 | 165k | 3.6% | 10.3k |
| [dust_sheets8](stress/dust_sheets8.schem) | Eight solid sheets of 8x8 dust: every wire has up to four neighbours to ask. | `in`:8 → `far`:8 `near`:8 | 1 / 64 | 2 | 292k | 0.6% | 146k |
| [hex_trunk32x8](stress/hex_trunk32x8.schem) | A 32-bit word as eight signal strengths, each through 32 comparators unharmed. | `in`:32 → `out`:32 | 1 / 40 | 64 | 437k | 3.9% | 6.82k |
| [hopper_clock_array32](stress/hopper_clock_array32.schem) | Thirty-two pairs of hoppers, each passing one item back and forth: period 14. | `hold`:32 → `clk`:32 | 2 / 7 | – | 369k | 2.7% | – |
| [life_torus4x4](stress/life_torus4x4.schem) | Conway's Game of Life on 16 cells without edges, one generation per clock. | `clk` `d`:16 `load` → `q`:16 | 1 / 62 | 56 | 523k | 5.0% | 6.22k |
| [mixed_pipeline96x64](stress/mixed_pipeline96x64.schem) | 64 lanes of 96 components, repeater, comparator and torch in turn: 6,144 in all. | `in_hi`:32 `in_lo`:32 → `out_hi`:32 `out_lo`:32 | 1 / 16 | 192 | 33.6k | 1.9% | 175 |
| [observer_pipeline32x16](stress/observer_pipeline32x16.schem) | Sixteen lanes of 32 observers: pulses travelling by block updates alone. | `in`:16 → `out`:16 | 1 / 72 | 2 | 3.35M | 3.3% | 152k |
| [piston_bank96](stress/piston_bank96.schem) | Ninety-six sticky pistons lifting blocks in four banks: block movement. | `lift`:4 → `raised`:4 | 1 / 8 | 3 | 130k | 0.8% | 13.0k |
| [register_bank64](stress/register_bank64.schem) | Eight byte registers with a clock each: 64 edge-triggered flip-flops. | `clk`:8 `d_hi`:32 `d_lo`:32 → `q_hi`:32 `q_lo`:32 | 1 / 16 | 24 | 877k | 0.6% | 25.0k |
| [repeater_pipeline32x16](stress/repeater_pipeline32x16.schem) | Sixteen lanes of 32 repeaters: scheduled ticks with almost no wire. | `in`:16 → `out`:16 | 1 / 32 | 64 | 247k | 0.2% | 3.86k |
| [torch_pipeline32x16](stress/torch_pipeline32x16.schem) | Sixteen lanes of 32 torch inverters in a row; half of the torches are always lit. | `in`:16 → `out`:16 | 1 / 32 | 64 | 184k | 1.6% | 2.88k |
<!-- corpus:end -->

## What the books say

**Ports.** One box per wire, bit 0 first, relative to the chest:

```text
@io.a=rc([2,1,3],[2,1,3])
@io.a=rc([2,1,16],[2,1,16])
#io.a:type="input"
#io.a:data_type="unsigned:2"
#io.a:sort="preserve"
```

Repeating a region adds a box to it. (`rc(...)+rc(...)` does not: Insign unions
take region names, and it ignores the rest of the line.)

| key | values |
|---|---|
| `type` | `input`, `output` |
| `data_type` | `bool`, `nibble`, `unsigned:N`, `signed:N`, `float32` |
| `sort` | which wire is bit 0: `preserve` (box order), `distance` (from the sign or chest, the default), `x`, `y`, `z`, `y_desc`, ... |
| `bus.encoding` | `hex_analog`: four bits per wire, as signal strength |
| `bus.width`, `bus.bit_order`, `bus.face` | checked width, `msb_first`, cell face |
| `observe` | outputs only: `power` (default), `solid` or `air` for doors and pistons |

An input must be hardware a player could use. A lever is set to its level. A
button is pressed by 1 and releases itself. A container is filled until a
comparator reads the requested strength.

**Tests.** `#$global:test.<name>=` takes one step, a list of steps, or a table:

```text
#$global:test.vectors={"in":["a","b"],"out":["sum"],"settle":[2,20],
 "rows":[[1,2,3],[5,9,14]]}

#$global:test.toggle=[{"pulse":{"t":6},"wait":16,"out":{"q":1}},
 {"pulse":{"t":6},"wait":16,"out":{"q":0}}]
```

A table with a `clock` is a sequence of clock cycles, one row each:

```text
#$global:test.counts={"clock":"clk","reset":"rst","low":34,"high":34,
 "in":["en","up"],"out":["q"],
 "rows":[[1,1,1],[1,1,2],[0,1,2],[1,0,1],[null,null,0]]}
```

In each cycle the inputs change while the clock is low, `low` ticks pass, the
clock rises, `high` ticks pass, and the outputs are compared. With `reset`, one
extra cycle runs first with that input high. `null` keeps an input as it was, or
leaves an output unchecked. Without `low` or `high`, that phase lasts until
nothing is scheduled. A failure names its cycle: `cycle 3 (step 9): q: expected
1, got 2`. Other step keys, such as `settle`, apply to every rising edge.

| step key | meaning |
|---|---|
| `in` | levels to drive; other ports keep theirs |
| `pulse` | hold a boolean input high for this many ticks |
| `wait` | run exactly this long; without it, run until nothing is scheduled |
| `within` | fail if that takes longer (default 2000) |
| `out` | expected outputs at the end of the step |
| `settle` | ticks from the stimulus to the last output change: `12` or `[4,20]` |
| `edges`, `period` | rising edges seen on an output, and the exact gap between them |
| `wave` | the output tick by tick, one hex digit each |
| `note` | a name for the step in failure reports |

Every test starts from the saved state of the build. Its steps run in order on
the same world. A test that asserts nothing is rejected.

**Benchmark.** `bench.workload`, `bench.horizon` (ticks per sample), and either
`bench.stimulus` (a test to replay as typed calls) or `bench.drive` (levels that
start a free-running circuit). `bench.settle` records the expected worst case.

## Measuring speed

`bench` times each load `--samples` times (default 11, at least `--min-ms` each)
and reports the median. *IQR* is the distance between the first and third
quartile, relative to the median. It describes the middle half of the samples,
so one disturbed sample does not move it. Circuits with an IQR above 10% are
listed below the table: do not read small differences between them. `--json` has
`q1`, `median` and `q3`.

A free-running circuit must have something scheduled when a sample ends, or it
counts as stopped. Hoppers wait without scheduling anything, so `hopper_clock`
can fail this check while it runs; `hopper_clock_array32` avoids it with a
repeater behind each clock.

## Typed clients

`codegen` writes a client for any schematic with Insign ports:

| `--lang` | output |
|---|---|
| `python` | a class with keyword arguments per input and a dataclass of outputs; standard library only |
| `typescript` | a class with typed input and output interfaces, for Node or Deno |
| `json-schema` | a 2020-12 schema with `Inputs` and `Outputs` definitions |

```python
from toy_cpu4 import ToyCpu4

with ToyCpu4("toy_cpu4.schem") as cpu:       # runs `schem-bench serve`
    cpu.step(rst=True, clk=False)
    cpu.step(clk=True)
    cpu.step(rst=False, instr=0x17, clk=False)   # LDI 7
    print(cpu.step(clk=True).acc)                # 7
```

Clients check ranges before sending. An input left out keeps its level, so
circuits with state work: one client is one running world. Inputs wider than 53
bits are `bigint` in TypeScript; outputs that wide are refused.

Any other language can talk to `schem-bench serve <file>` directly. It reads one
test step per line of stdin, answers with one JSON line, and takes
`{"reset": true}` to start over.

## The toy CPU

`toy_cpu4` is a processor alone: the caller supplies the instruction at `pc` and
the word at `mem_addr`, and stores `acc` there when `mem_we` is high.
`toy_computer` adds four words of memory and takes a program of eight
instructions as one 64-bit number, instruction 0 in the low byte. The high nibble
of an instruction is the operation, the low one is `n`:

| op | | op | |
|---|---|---|---|
| 1 `LDI` | acc = n | 8 `XOR` | acc ^= mem[n] |
| 2 `LDA` | acc = mem[n] | 9 `JMP` | go to n |
| 3 `STA` | mem[n] = acc | A `JZ` | go to n if acc is 0 |
| 4 `ADD` | acc += mem[n], sets carry | B `JC` | go to n if carry is set |
| 5 `SUB` | acc -= mem[n], carry = no borrow | C `OUT` | out = acc |
| 6 `ADDI` | acc += n, sets carry | F `HLT` | stop until reset |
| 7 `AND` | acc &= mem[n] | other | nothing |

## Where the expected values come from

- **Outputs** are computed by plain arithmetic in the generators. They are never
  read back from the simulator. Both CRC-8 circuits end on the published check
  value of `123456789`, 0xF4.
- **Settle windows of tables** are measured on `mc-tick` when the corpus is
  generated, then pinned. They catch a change in timing; they are not
  independent evidence that the timing matches vanilla.
- **Clocked tables** use phases as long as the slowest cycle needed to come to
  rest, measured the same way.
- **Times inside steps, and the pipeline circuits**, follow from component
  delays: a repeater or comparator takes 2 gt per step, an observer 2, a torch 2,
  a dropper 4, a hopper moves an item every 8. The flip-flop cell's 10 gt clock-to-output and
  20 gt minimum period come from its characterization in
  [`seq_cells.py`](../../research/redstone-eda/seq_cells.py).
- **A second engine** checks twelve logic circuits and five clocked ones,
  including both CPUs: the integration test runs the same vectors through MCHPRS,
  which shares no simulation code with `mc-tick`.

## Rebuilding

Two generators share one block builder, logic compiler front end and book
writer:

```sh
cargo gen-schems                # the first 70 circuits
cargo run --release --manifest-path benchmarks/generator/Cargo.toml   # the rest
```

Both take `--only hex` for the entries whose name contains "hex", and
`--out DIR`; write `--` before them for the second. They live in
[`gen_benchmark_schematics`](../../crates/nucleation/examples/gen_benchmark_schematics)
and [`benchmarks/generator`](../generator/src/main.rs), and write a file only
after those exact bytes pass every test inside them. To add a circuit, add an
entry to one of the category modules, then refresh the tables above:

```sh
python3 benchmarks/generator/readme_tables.py target/release/schem-bench
```

`hopper_clock` is the exception for now: `cargo gen-schems` rebuilds the other 69
files byte for byte but refuses this one, because the item gets lost while the
build is placed. The committed file still passes.

`cargo test -p nucleation --features schem-bench --test benchmark_schematics`
checks the committed files, including that each suite fails when an expectation
is wrong.

## Third-party circuits

The [Logical Redstone Archive](https://github.com/mattbatwings/Logical-Redstone-Archive)
has excellent builds by many authors, but no licence that allows copying them.
[`import_lra.py`](import_lra.py) fetches eight of them for your own use:

```sh
python3 benchmarks/schematics/import_lra.py
```

It downloads each file from a pinned commit, checks its SHA-256, adds ports and
tests with `schem-bench annotate`, and runs them. The results land in
`external/`, which git ignores.

### Why three of them failed before

`research/computational-schematics/enhanced/REPORT.md` (August 2026) lists the
8-bit multiplier `MULTIPY003` as wrong, the divider `DIVIDE009` as wrong for some
divisors, and the register file `REGISTERFILE001` as unverified. All three
circuits are correct. All eight imported circuits pass.

**Multiplier and divider: an engine bug, since fixed.** `mc-tick` let a
comparator's *side* input read the power inside a solid block. In Minecraft only
blocks that emit power themselves count there, such as dust and repeaters
(`SignalGetter.getControlInputSignal`). Both circuits place powered blocks beside
comparators, so values that should have passed were reduced.

| engine | 1 x 1 | 255 / 16 | 99 / 2 |
|---|--:|--:|--:|
| August (`bb301d31`) | 83 | 15 r 0 | 33 r 0 |
| August, with only the side input changed | 1 | 15 r 15 | 49 r 1 |
| release 0.12.2 (`836690d1`) and later | 1 | 15 r 15 | 49 r 1 |

The first row repeats the report's numbers. The second row shows that this one
rule accounts for both failures. The report suspected item stack sizes and settle
order; neither was the cause. `analog/hex_side_isolation` now tests the rule in
four components.

**Register file: the ports were misread.** The address bank called `addr_b` in
the report is the write address; `addr_a` and `addr_c` select what ports A and B
show. Register 0 always reads 0, so a value written at address 0 seems lost.
With that known, all 16 registers store and read back on both ports.

## Limits

- `.schem` files do not store scheduled ticks, so clocks are saved stopped and
  have an input that starts them.
