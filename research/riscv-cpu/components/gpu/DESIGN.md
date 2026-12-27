# ASTRA GPU

The integrated tile occupies **348 × 267 × 253**, from (−90,−4,−240) through
(257,262,12). It contains **1,197,148 non-air blocks**. Its clock has two
248 gt phases. All coordinates are X,Y,Z in builder space, before Sponge
origin translation. Bus bit zero is at the listed pin. Subsequent bits
advance by two blocks along +Y unless indicated. Inputs are levers. Outputs
are buffered repeaters, strength 0 or 15.

| Builder | X × Y × Z | Blocks | Meaning of `latency_gt` |
|---|---|---:|---|
| `build_gpu_mmio_128x128` | 348 × 267 × 253 | 1,197,148 | 376 gt from rising re with stable selection and data |
| `build_display_128x128` | 296 × 267 × 109 | 552,110 | 512 gt per standalone phase |
| `build_bresenham_unit` | 153 × 38 × 307 | 155,433 | 126 gt from falling clk |
| `build_math_mmio` | 114 × 50 × 233 | 96,496 | 86 gt from falling clk |
| `build_rom` | 45 × 33 × 233 | 34,297 | 76 gt from falling clk |

## MMIO

| Pin | Width | Bit zero | Direction |
|---|---:|---|---|
| addr | 5 | (−37,8,−132) | input |
| wdata | 32 | (−37,8,−140) | input |
| we | 1 | (−37,8,−128) | input |
| re | 1 | (−37,8,−120) | input |
| clk | 1 | (−37,8,−124) | input |
| rdata | 32 | (−77,168,−88) | output west |
| busy | 1 | (−80,168,−240) | output west |

Use the word index `addr = byte_offset >> 2`. The register definitions follow
`firmware/programs/platform.inc` and `firmware/rvkit/emu.py` on
`riscv-real/fw-dataloop-verify`.

| Word | Bytes | Register | Operation |
|---:|---:|---|---|
| 0 | 00 | FB_CMD | Write 1 to fill with FB_COLOR, 2 to swap, 4 to plot, 8 for line |
| 1 | 04 | FB_STATUS | Read 0x01808000 OR (front_buf << 1) OR drawing_busy |
| 2–5 | 08–14 | FB_X0, FB_Y0, FB_X1, FB_Y1 | Read/write low seven bits |
| 6 | 18 | FB_COLOR | Read/write bit 0, initially one |
| 7 | 1C | FB_PLOT_PACKED | Write X0 in 6…0, Y0 in 14…8, color in 16 and plot |
| 8 | 20 | TRIG_ANGLE | Read/write bits 7…0 |
| 9–10 | 24–28 | TRIG_SIN, TRIG_COS | Read signed Q8.8 sign-extended to 32 bits |
| 11 | 2C | TRIG_SINCOS | Read COS in 31…16 and SIN in 15…0 |
| 12–13 | 30–34 | MUL_A, MUL_B | Read/write signed 32-bit operands. Either write restarts the product |
| 14–15 | 38–3C | MUL_LO, MUL_Q8 | Read bits 31…0 or 39…8 of A × B |
| 16 | 40 | CYCLE_LO | GPU rising-edge counter, sampled before the current transfer |
| 17 | 44 | FRAME_COUNT | Count of swap commands, initially zero |
| 18 | 48 | FB_LINE_PACKED | Write X0,Y0,X1,Y1 in the low seven bits of successive bytes and draw in FB_COLOR |

### Clock and wait protocol

Set address, data and either we or re as clk goes low. After 248 gt raise
clk, then sample at the falling edge 248 gt later. Use one rising edge per
store. A held re permits successive reads. The 376 gt delay measures the
qualified re edge separately with a settled source. Allow a full 496 gt
transfer for an address change. The high phase does not blank MMIO reads.

* Poll FB_STATUS immediately after a drawing write. Bit 0 is high on that
  first read. For N = 1 + max(|Δx|, |Δy|), N+1 consecutive polls are busy
  and poll N+2 is idle. Plot uses N = 1. Fill has one busy poll. Keep
  clocking and leave the drawing registers alone until idle. Angle and
  multiplier transactions can overlap drawing.
* The **external busy pin** also covers multiplication. Hold the first
  product load and keep clocking until busy samples low. A CPU with fixed
  single-cycle loads must stall here. With no drawing in flight the first
  valid sample after the last operand store is load cycle 2 + bit_length(B)
  for nonnegative B (zero has length zero), or cycle 42 for negative B.
  Pending product bits are intermediate sums. The wait signal comes from
  the physical load pulse and OR reduction of the remaining multiplier.
* The wall writes through. SWAP increments FRAME_COUNT and toggles
  front_buf via its low bit. There is **no hidden frame store or atomic
  visual swap**. Use individual command bits. Simultaneous commands do not
  have a serialization queue. CYCLE_LO has no CPU retirement input. It
  counts GPU clocks including wait cycles. Coordinate writes truncate to
  seven bits, with no signed line clipping.

## Electrical layout

`slice.rs` lays out vertical words on four-block track centers with a
two-block bit pitch. The track assignments are explicit in each datapath.
A longitudinal repeater powers a solid block. A cross-track repeater on
top isolates the transverse signal, including where a live slice is
immediately above it. Subtract comparators implement side inhibits.
Side-locked repeaters retain registers. The carry-cancel adder uses paired
glass staircases for generate and cancel. The nearest event wins at the
subtractor and each seven-step group regenerates carry. This follows the
vertical crossing and carry techniques in ASTRA's ALU.

* The lower deck holds the decoder and write registers. Torch towers
  deliver words to the middle and upper decks at even inversion counts.
  The middle deck holds the folded line loop and multiplier. The upper
  deck holds the ROM, counters and read selection. Repeater padding
  compensates for group delays at the qualified output pins.
* The rasterizer compares both signed directions, selects each magnitude
  by borrow and seeds an eight-bit remainder with floor(major/2).
  Each step adds minor, subtracts major and takes the diagonal on no
  borrow, including equality. Two prefix increment/decrement circuits
  update the coordinates. The endpoint is included.
* Two banks of 32 hardwired rows share six address rails. The taps encode
  rounded positive sine and cosine magnitudes. Angle bits 6 and 7 select
  exchange and conditional two's complement. The multiplier shifts two
  sign-extended operands in opposite directions and adds the selected
  multiplicand modulo 2⁴⁰. The standalone 16-bit unit uses 24 product bits.
* Seven paired X rails drive 128 column inhibit towers. Each row decodes
  seven Y tower taps and the plot gate. Even and odd column banks approach
  one shared row line from opposite sides. Only the addressed repeater
  unlocks. An observer detects a changed stored value and toggles its
  copper bulb, so repeated writes are idempotent. Fill bypasses both
  inhibits. Every bulb is at (2x,7+2y,−3).

## Standalone pins

| Tile | Inputs, bit zero | Outputs, bit zero, facing south |
|---|---|---|
| Display | px[7] (−10,−3,−96) −X, py[7] (−38,0,−13) +X, color (−6,4,−13), plot_strobe (−24,0,−13), clear_strobe (−14,−3,−22) | 128 × 128 bulb wall |
| Line | x0,x1,y0,y1 [7] at (x,0,0) for x = 8,12,128,132 respectively, clk (68,0,0), start (72,0,0) | px[7] (4,0,285), py[7] (136,0,288), plot_strobe (152,0,291), busy (0,0,73) |
| ROM | angle[8] (8,0,0), clk (44,0,0) | sin[16] (16,0,229), cos[16] (28,0,232) |
| Math | mul_a[16] (0,0,0), mul_b[16] (48,0,0), angle[8] (80,0,0), clk (28,0,0), start (24,0,0) | product[16] (56,16,232), sin[16] (88,0,229), cos[16] (100,0,229) |

For standalone line and math, allow 496 gt input setup. Hold endpoints
through the line. Pulse start across one rising edge, releasing line start
24 gt after that edge. Use 248 gt half-cycles. High clk blanks the
standalone parallel outputs except busy. Read at the falling-edge offsets
above. Math needs 24 shift-add clocks after loading. The ROM accepts a
new angle at the rising edge.

For the standalone panel use 512 gt setup, 512 gt strobe and 512 gt
release. Standalone clear always writes zero. A changed pixel toggles
`pixel_latency_gt(x,y)` gt after plot rises. The formula is
`2 × (17 + 8 × (x mod 2) + y + 1 + floor((2x+1)/12))`.

## Reproduction and references

Run `cargo run --example stats` to inspect placement. The export example
settles the wall, bakes the states, writes `gpu_display_128x128.schem` with
nucleation and checks the dimensions after reimport. The schematic is
the standalone wall. The integrated build is available through Rust.

`tests/gpu_mc_tick.rs` drives lever changes through `mc_tick::Simulation`
and `mc_tick_jit::NativeTickGraph`. The standalone sweep covers all rows
and columns and reads every bulb after each operation. The MMIO tests
cover both fills, packed and unpacked writes, eight octants, a triangle,
trig and signed products. They also reproduce the first three packed edges
from `firmware/golden/teapot_fast.trace` through PC 0x534 using hardware
trig and MUL_LO results. The DL04 test replays the firmware’s bus
operations using physical read results for the final dot. These tests do
not execute CPU instructions or certify behavior in a live Java world.

The [copper bulb demonstration](https://www.reddit.com/r/redstone/comments/17hlh5b/)
shows latch-to-observer transfer. [Newomaster's renderer](https://www.planetminecraft.com/project/redstone-line-rendering-using-bresenhams-line-algorithm/)
demonstrates Bresenham in redstone. The [ORE multiplier tutorial](https://www.youtube.com/watch?v=MVY2q66HkeM)
discusses timing. Local references include nucleation-hdl's `pla.rs`,
`seq.rs` and `verify.rs` and mc-lab's simulation runner.
