# ASTRA GPU

The screen has 16,384 individually addressable waxed copper bulbs on a
single **128 × 128** face at Z = 76. Look toward −Z from the south. Every
other block lies strictly behind that plane. The half-cycle is **200 gt**.

**Density remains an open problem.** The 1×1 face uses a separate observer
path per pixel to reach a 2×2 latch grid. The front section alone (observers
at Z > 10) costs 2,113,536 blocks. The complete GPU grew from 23,507,748
to 29,454,372 bounding cells and from 1,197,148 to 3,283,113 non-air blocks.
This design misses the 160 × 145 × 120 and 550k goals. The standalone
arithmetic tiles are smaller but still exceed their individual budgets.
The ROM still uses binary taps. No 4-bit signal-strength ROM is implemented.

Coordinates are X,Y,Z in builder space before Sponge origin translation.
The integrated bounds are (−90,−4,−240) through (257,262,76).
Bus bit zero is at the listed pin. Subsequent bits advance by two blocks
along +Y unless indicated. Inputs are levers. Outputs are buffered repeaters,
strength 0 or 15.

| Builder | X × Y × Z | Blocks | Meaning of `latency_gt` |
|---|---:|---:|---|
| `build_gpu_mmio_128x128` | 348 × 267 × 317 | 3,283,113 | 376 gt from rising re with stable selection and data |
| `build_display_128x128` | 296 × 267 × 173 | 2,665,646 | 512 gt per standalone phase |
| `build_bresenham_unit` | 153 × 38 × 285 | 131,114 | 126 gt from falling clk |
| `build_math_mmio` | 114 × 50 × 207 | 84,571 | 86 gt from falling clk |
| `build_rom` | 45 × 33 × 210 | 27,307 | 72 gt from falling clk |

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
| drawing | 1 | (−78,168,−240) | output west |
| multiplying | 1 | (−78,168,−24) | output west |

The two individual signals are repeater taps immediately before the busy
OR. Sample at the bus boundary. A product load can use `multiplying`
alone while a line is in flight. The parent CPU's `src/parts.rs` currently
reassigns these names to the opposite coordinates in `gpu_with_levers`.
That adapter is outside this crate. Use this builder's output map directly
for the tested assignment.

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

Set address, data and either we or re as clk goes low. After 200 gt raise
clk, then sample at the falling edge 200 gt later. Use one rising edge per
store. A held re permits successive reads. The 376 gt delay measures the
qualified re edge separately with a settled source. Allow a full 400 gt
transfer for an address change. The high phase does not blank MMIO reads.

* Poll FB_STATUS immediately after a drawing write. Bit 0 is high on that
  first read. For N = 1 + max(|Δx|, |Δy|), N+1 consecutive polls are busy
  and poll N+2 is idle. Plot uses N = 1. Fill has one busy poll. Keep
  clocking and leave the drawing registers alone until idle. Angle and
  multiplier transactions can overlap drawing. Idle means the next
  command can be accepted. The final bulb can still be changing. For
  image capture, allow `DISPLAY_DRAIN_GT` (320 gt tested) after the idle
  sample. There is no need to pause the bus to let the observers run.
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
  On the address and four endpoint buses, four 19-block glass staircases
  with three repeaters each replace 76 gt of tower delay with 24 gt.
  The middle deck holds the folded line loop and multiplier. The upper
  deck holds the ROM, counters and read selection. Repeater padding
  compensates for group delays at the qualified output pins.
* The rasterizer compares both signed directions, selects each magnitude
  by borrow and seeds an eight-bit remainder with floor(major/2).
  The steepness comparison ends at the borrow. Direction, steepness,
  run and start each cross the fold as a single wire. The second deck
  distributes them to the slices and derives the half-major seed.
  Each step adds minor, subtracts major and takes the diagonal on no
  borrow, including equality. Two prefix increment/decrement circuits
  update the coordinates. The endpoint is included.
* Two banks of 32 hardwired rows share six address rails. The taps encode
  rounded positive sine and cosine magnitudes. Each pair of mutually
  exclusive bank outputs joins before the nine-bit descent. Sign controls
  stay on single wires until the local negation circuits. Angle bits 6 and 7 select
  exchange and conditional two's complement. The multiplier shifts two
  sign-extended operands in opposite directions and adds the selected
  multiplicand modulo 2⁴⁰. The standalone 16-bit unit uses 24 product bits.
  Its clock splits before the ROM so the product port sits next to
  the accumulator instead of routing the full bus past the ROM.
* Seven paired X rails drive 128 column inhibit towers. Each row decodes
  seven Y tower taps and the plot gate. Even and odd column banks approach
  one shared row line from opposite sides. Only the addressed repeater
  unlocks. An observer detects a changed stored value and toggles its
  copper bulb, so repeated writes are idempotent. Fill bypasses both
  inhibits. The buffer isolates the observer from changes of lock state.

### Wiring the face

Both `bulb(x,y)` and `gpu_bulb(x,y)` return **(63+x,70+y,76)**. Firmware
still counts upward. For a top-down image read `gpu_bulb(x,127-row)`.
The same origin applies to small test panels.

Start at the bulb and follow the observer at Z = 75 north. Each axis
expands at depth `10 + abs(index − 63)`. At that layer a path moves from
63 + index to 2 × index, with an additional fixed +7 on Y. Outer indices
have already moved beyond the interval that the current index needs.
Inner indices remain inside it. At equal radii the path moves along X
first and Y second. The final upward observer watches the buffer at
(2x,8+2y,9−8(x mod 2)). Every observer has a single watched neighbor.
Two paths sharing any observer would end at the same buffer. The topology
test follows every path and checks its distinct endpoint.

For each of 16,384 paths there are 65 straight positions above Z = 10.
The average absolute displacement from 63 is 32 on each axis. That gives
16,384 × (65 + 32 + 32) observers before counting the bank connections.
Subtracting these observers from the integrated count leaves 1,169,577
blocks, already above the 550k target. The previous 1.2M block and
260-deep integration assertions fail for the new geometry. The tests
now account for the exact front count, the backing electronics (under
1.17M), and the complete geometry separately. This is the cost of this
routing scheme. It gives no lower bound for other circuits.

For this specific latch there are two independent spacing constraints.
The data repeater occupies (x,y,z) and its side lock occupies (x+1,y,z).
Moving an identical cell one block sideways would place its data repeater
on the previous lock. The upward observer below the output buffer occupies
(x,y−1,z+1). Moving a row up one block would place its observer on the
previous buffer. Staggering alternate columns in depth avoids some
conflicts, but the continuous color and inhibit towers also need paths
through all rows. The observer fan resolves this at the cost measured
above.

**Loading matters.** The raw builder accounts for the ordered placement
updates in `nucleation_hdl::verify::simulate`. Every observer pulses
during initialization. In the increasing X and Y directions an even
positive run changes the initial parity, and matching positive runs
join at the corner. The initial bulb flags compensate for these pulses.
Let the raw circuit settle before driving it. The exported schematic
instead contains the settled, dark wall for quiet loading. A paste that
replays placement updates, changes their order or mirrors the circuit can
desynchronize the bulbs from their latches. A normal clear cannot repair
that situation. Live-world paste behavior has not been verified.

## Standalone pins

| Tile | Inputs, bit zero | Outputs, bit zero, facing south |
|---|---|---|
| Display | px[7] (−10,−3,−96) −X, py[7] (−38,0,−13) +X, color (−6,4,−13), plot_strobe (−24,0,−13), clear_strobe (−14,−3,−22) | 128 × 128 bulb wall |
| Line | x0,x1,y0,y1 [7] at (x,0,0) for x = 8,12,128,132 respectively, clk (68,0,0), start (72,0,0) | px[7] (4,0,256), py[7] (136,0,259), plot_strobe (152,0,262), busy (0,0,73) |
| ROM | angle[8] (8,0,0), clk (44,0,0) | sin[16] (16,0,206), cos[16] (28,0,209) |
| Math | mul_a[16] (0,0,0), mul_b[16] (48,0,0), angle[8] (80,0,0), clk (28,0,0), start (24,0,0) | product[16] (56,16,55), sin[16] (88,0,206), cos[16] (100,0,206) |

For standalone line and math, allow 400 gt input setup. Hold endpoints
through the line. Pulse start across one rising edge, releasing line start
24 gt after that edge. Use 200 gt half-cycles. High clk blanks the
standalone parallel outputs except busy. Read at the falling-edge offsets
above. Math needs 24 shift-add clocks after loading. The ROM accepts a
new angle at the rising edge.

For the standalone panel use 512 gt setup, 512 gt strobe and 512 gt
release. Standalone clear always writes zero. A changed pixel toggles
`pixel_latency_gt(x,y)` gt after plot rises. The formula is
`2 × (82 + 8 × (x mod 2) + y + 1 + floor((2x+1)/12) + |x−63| + |y−63|)`.
For the longest routes this extends into the 512 gt release phase.

## Reproduction and references

From this crate run `cargo test` and `cargo clippy -- -D warnings`.
Run `cargo run --example stats` to inspect placement. Run
`cargo run --example export` to regenerate the schematic. The export example
settles the wall, bakes the states, writes `gpu_display_128x128.schem` with
nucleation and checks the dimensions and every dark bulb after reimport. The schematic is
the standalone wall. The integrated build is available through Rust.

`tests/gpu_mc_tick.rs` drives lever changes through `mc_tick::Simulation`
and `mc_tick_jit::NativeTickGraph`. An 8×8 panel is written and erased
pixel by pixel with every bulb sampled on every game tick. The full panel
uses 128 plot addresses with one visit per row and column, plus corner,
clear and repeated-write probes. Every bulb is read after each operation.
The separate `all_addresses` test writes all 16,384 addresses using
200 gt setup and 200 gt strobe, with the rows in Gray code order. It
checks each bulb just before and at its expected toggle and the whole
frame after each column. It runs separately because of its runtime.
Use `cargo test --test gpu_mc_tick all_addresses -- --ignored --nocapture`.

The MMIO tests cover both fills, packed and unpacked writes, eight octants, a triangle,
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
