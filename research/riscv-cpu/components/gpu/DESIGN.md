# ASTRA GPU

The production screen has 16,384 individually addressable waxed copper
bulbs at unit pitch on one unobstructed plane. Plot writes a color, and
repeating it has no visible effect. The shared decoder takes seven X bits,
seven Y bits, data, plot and clear. These are the only 17 levers on the
standalone panel. MMIO drives the same circuit through physical cables.
The half-cycle is **200 gt**.

## Stage 3.6 measurements

| Assembly | Previous blocks | Current blocks | Previous volume | Current volume |
|---|---:|---:|---:|---:|
| Standalone display | 2,665,646 | 1,844,102 | 13,672,536 | 3,457,440 |
| Integrated GPU | 3,276,203 | 2,471,543 | 29,454,372 | 26,389,500 |

The 256 × 256 backing grid and 2,113,536-observer funnel are gone.
Display volume fell 74.7% and block count fell 30.8%. The integrated
savings are 10.4% and 24.6% respectively. **Both size targets remain
open.** The display meets the 160 × 148 width and height limits, but
exceeds 90 blocks of depth and 800k blocks total. The GPU meets the
240-block depth limit but exceeds 175 × 160 and 1.3M blocks.

The integrated register, raster, multiplication and read decks alone
occupy 334 × 240 × 219. They retain the shared datapaths in `integrated()`.
The three smaller standalone builders have different interfaces. In
particular, standalone math takes two 16-bit operands and returns 16
product bits. The MMIO multiplier takes two 32-bit operands and routes
40 product bits to the low and Q8 reads. The ROM shares its output
selection with other registers, and the rasterizer shares command,
endpoint and busy wiring. Using the standalone folds in that assembly
still requires redesigning these connections and their clock paths.

### Orientation

Builder coordinates precede Sponge origin translation. Y increases
upward and row zero is at the bottom in both builders.

* Standalone `bulb(x,y)` is (x,y,0). View from the south toward −Z.
  Bounds are (−32,−19,−146) through (127,127,0).
* Integrated `gpu_bulb(x,y)` is (401,34+y,−109−x). View from the east
  toward −X. The quarter turn puts the entire arithmetic assembly
  behind the face and keeps the west-facing CPU pins in place. Cables
  descend on the west side, cross below the registers and rise to the
  panel. Bounds are (−80,−3,−240) through (401,246,−22). This trade
  increases the X span from 348 to 482 and reduces Z from 317 to 219.

Bus bit zero is at the listed pin. Subsequent bits advance by two blocks
along +Y unless indicated. Inputs are levers. Outputs are buffered repeaters,
strength 0 or 15.

| Builder | X × Y × Z | Blocks | Meaning of `latency_gt` |
|---|---:|---:|---|
| `build_gpu_mmio_128x128` | 482 × 250 × 219 | 2,471,543 | 376 gt from rising re with stable selection and data |
| `build_display_128x128` | 160 × 147 × 147 | 1,844,102 | 512 gt per standalone phase |
| `build_bresenham_unit` | 138 × 97 × 140 | 127,577 | 108 gt from falling clk |
| `build_math_mmio` | 115 × 69 × 126 | 83,611 | 126 gt from falling clk |
| `build_rom` | 45 × 69 × 119 | 26,341 | 54 gt from falling clk |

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

### Standalone folds

The standalone line unit turns four times at a deck spacing of 20.
The two legs of a turn climb ten blocks each, separated by two in X.
Feedback descends the same geometry. The first turn combines endpoint
reduction with the vertical climb. A direct clock branch feeds the error
register on the third deck so the feedback loop can settle within 400 gt.
The outputs terminate on the input deck. Two sets of seven torch towers
send the starting coordinates directly to the last deck. Compared with
the previous 153 × 38 × 285 tile this saves 3,537 blocks and 56% of the
XZ footprint. The greater height increases bounding volume by 13%. The
integrated loop uses one of the new turns and retains its original
register placement.

In both standalone lookup circuits the magnitude buses rise from Y = 14
to Y = 36, then return over the rows toward −Z for quadrant selection.
The tap corrects the odd number of inversions on the 22-block climb.
The control wires rise 36 blocks with even parity. The math clock takes
that longer path too, increasing its blanking delay by 40 gt. The MMIO
read deck still uses the in-line table and original read timing.

### Production display

Depth below is measured along −Z in standalone coordinates. Every
4 × 2 group has eight bits of shadow memory and shares a pulse path.
The three parts of that path account for most of the block cost.

| Region inside the 128 × 128 footprint | Depth | Blocks |
|---|---:|---:|
| Bulbs, output pairs and short observer runs | 0–25 | 358,400 |
| Analog paths, selection gates and pulse bus | 26–74 | 702,080 |
| Memory banks and collectors | 75–146 | 689,920 |
| All wiring and supports outside the footprint | All | 93,702 |

These counts include supports. The entire panel uses 395,264 observers.
The gate and memory layers alone exceed the display block budget.

#### Color memory and addressing

X[6:2] selects one group of four columns. Each of its five address
bits has true and inverted rails. A tap for each group combines
mismatches on a longitudinal wire below the wall. X[1:0] and row parity
choose the bank. Each bank decodes seven Y bits at the side of the
panel, with alternating tap polarities to compensate for the torch
towers. A row inhibit and a column inhibit feed the side lock of
each memory repeater. Only an addressed bit can capture the color.

Two buffer repeaters separate the lock from an upward observer. The
observer sees a transition only when the stored bit changes. Its pulse
joins the collector for that 4 × 2 group. A write of the current color
therefore has no pulse to deliver. Clear overrides both address inhibits.
The standalone clear line also subtracts the color input to force zero.
MMIO fill retains the current FB_COLOR, including one.

#### Selecting the right bulb

A subtract comparator and delayed side input form a 16 gt pulse on
a rising strobe. One branch starts the row write. A second starts a
delay line for the selected four-column group, or all groups on fill.
Each bank feeds the collector at a different distance. One phase tap
unlocks the corresponding side repeater as that bank's pulse arrives.
The gate closes after the side repeater returns low. The row and clock
paths use the same tower pitch and horizontal regeneration interval,
so they stay aligned across the panel.

| Bank | X mod 4 | Y mod 2 | Memory depth | Gate tower depth | Gap from previous tap (gt) | Base latency (gt) |
|---:|---:|---:|---:|---:|---:|---:|
| 0 | 3 | 1 | 86 | 70 | 28 | 208 |
| 1 | 2 | 1 | 94 | 65 | 24 | 226 |
| 2 | 2 | 0 | 102 | 59 | 28 | 248 |
| 3 | 3 | 0 | 110 | 54 | 24 | 266 |
| 4 | 0 | 1 | 118 | 46 | 34 | 286 |
| 5 | 1 | 1 | 126 | 41 | 24 | 304 |
| 6 | 1 | 0 | 134 | 35 | 32 | 330 |
| 7 | 0 | 0 | 142 | 30 | 24 | 348 |

The first gap starts at the clock distribution rail. The shared pulse
runs on the two inner lanes and crosses at depth 47. Staggering the
comparators on the two outer lanes lets stone carry analog power on
one row while supporting the next. Odd rows reach the front through
10, 11, 18 or 19 observers, depending on the column. Even rows drive
the bulbs through repeaters.

Two outputs share each analog path. Both idle high. One output drops
and rises once to toggle its bulb. The reflected even pair subtracts
seven to keep it from suppressing its neighbor.

| Pulse | Shared strength | After subtracting seven | Output that drops |
|---|---:|---:|---|
| Idle | 8 | 1 | Neither |
| Side input to subtractor | 0 | 0 | Dust feeding repeater |
| Strong power through stone | 15 | 8 | Comparator with dust on its side |

The isolated lever fixtures in `tests/parity/mod.rs` remain electrical
regression tests for the original pair and tunnel designs. The production
builder and exported schematic have no per-pixel controls.

**Loading matters.** The raw builder compensates for placement pulses
during `nucleation_hdl::verify::simulate`. Let it settle before use.
The export bakes the settled dark wall. A paste that replays updates,
changes placement order or mirrors the circuit can desynchronize bulbs
from their shadow bits. Clear cannot repair a bulb that disagrees with
its memory. Live-world paste behavior has not been verified.

## Standalone pins

| Tile | Inputs, bit zero | Outputs, bit zero, facing south unless marked |
|---|---|---|
| Display | px[7] (−9,−18,−2) −X, py[7] (−32,−3,−53) +X, color (−7,−3,−74), plot_strobe (−32,4,−49), clear_strobe (−28,4,−42) | 128 × 128 bulb wall |
| Line | x0,x1,y0,y1 [7] at (x,0,0) for x = 8,12,128,132 respectively, clk (68,0,0), start (72,0,0) | px[7] (4,0,97), py[7] (124,0,77), plot_strobe (16,0,96), busy (20,0,77) |
| ROM | angle[8] (8,0,0), clk (44,36,95) | sin[16] (16,36,−3) north, cos[16] (28,36,−6) north |
| Math | mul_a[16] (0,0,0), mul_b[16] (48,0,0), angle[8] (80,0,0), clk (28,0,0), start (24,0,0) | product[16] (56,16,55), sin[16] (88,36,−3) north, cos[16] (100,36,−3) north |

For standalone line and math, allow 400 gt input setup. Hold endpoints
through the line. Pulse start across one rising edge, releasing line start
24 gt after that edge. Use 200 gt half-cycles. High clk blanks the
standalone parallel outputs except busy. Read at the falling-edge offsets
above. Math needs 24 shift-add clocks after loading. The ROM accepts a
new angle at the rising edge.

The standalone panel retains a conservative 512 gt phase allowance.
The full sweep uses 200 gt of setup followed by a 200 gt plot pulse.
The next address can be set when the pulse falls. A changed pixel
toggles `pixel_latency_gt(x,y)` gt after the rising edge, equal to
`base + 2 × (floor(y/2) + floor((x+8)/12))` using the bank table above.
The longest latency is 496 gt. The next request can be in progress
when this happens.

## Reproduction and references

From this crate run `cargo test` and `cargo clippy -- -D warnings`.
Run `cargo run --example stats` to inspect placement. Run
`cargo run --example export` to regenerate the schematic. The export example
settles the wall, bakes the states, writes `gpu_display_128x128.schem` with
nucleation and checks the dimensions and every dark bulb after reimport. The schematic is
the standalone wall. The integrated build is available through Rust.

`tests/gpu_mc_tick.rs` drives lever changes through `mc_tick::Simulation`
and `mc_tick_jit::NativeTickGraph`. An 8×8 panel is written and erased
pixel by pixel with every bulb sampled on every game tick. A 16 × 16
test repeats writes and tests clear with both data levels. Rectangular
tests check the padding at the edge of incomplete 4 × 2 groups.
The full panel
uses 128 plot addresses with one visit per row and column, plus corner,
clear and repeated-write probes. Every bulb is read after each operation.
The separate `all_addresses` test writes all 16,384 addresses using
200 gt setup and 200 gt strobe, with the rows in Gray code order. It
runs four independent 32-column sweeps on complete panels. Each worker
checks the addressed bulb one tick before and at its expected toggle,
then checks the entire frame after each column. The sweep runs separately
because of its runtime and memory use.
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
