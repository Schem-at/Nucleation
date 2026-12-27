# ASTRA GPU

The screen has 16,384 individually addressable waxed copper bulbs on a
single **128 × 128** face at Z = 76. Look toward −Z from the south. Every
other block lies strictly behind that plane. The half-cycle is **200 gt**.

**Stage 3.5 is partial.** The experimental wall in `tests/parity/mod.rs`
has a 128 × 129 × 35 bounding box and 472,640 blocks including supports
and 16,384 local levers. Both tick engines verified the entire wall.
The levers are buried inside it. There is no shared XY decoder or
idempotent write mechanism on this prototype.

The production display and schematic retain the 2×2 latch grid and
2,113,536 front observers. A smaller turn in the integrated rasterizer
saved 6,910 blocks from the 3,283,113 at `2937f4e2`. Integrated volume
remains 29,454,372 cells. This misses both 165 × 155 × 165 and 900k.
The integrated build exceeds the standalone display by 610,557 blocks.
Adding that difference to the experimental wall gives 1,083,197 blocks
before allowing for the missing decoder and any rerouting. The standalone
folds fit individually inside a 140 × 140 footprint. The ROM still uses
binary taps.

Coordinates are X,Y,Z in builder space before Sponge origin translation.
The integrated bounds are (−90,−4,−240) through (257,262,76).
Bus bit zero is at the listed pin. Subsequent bits advance by two blocks
along +Y unless indicated. Inputs are levers. Outputs are buffered repeaters,
strength 0 or 15.

| Builder | X × Y × Z | Blocks | Meaning of `latency_gt` |
|---|---:|---:|---|
| `build_gpu_mmio_128x128` | 348 × 267 × 317 | 3,276,203 | 376 gt from rising re with stable selection and data |
| `build_display_128x128` | 296 × 267 × 173 | 2,665,646 | 512 gt per standalone phase |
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
* Seven paired X rails drive 128 column inhibit towers. Each row decodes
  seven Y tower taps and the plot gate. Even and odd column banks approach
  one shared row line from opposite sides. Only the addressed repeater
  unlocks. An observer detects a changed stored value and toggles its
  copper bulb, so repeated writes are idempotent. Fill bypasses both
  inhibits. The buffer isolates the observer from changes of lock state.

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

### Testing parity decks

`parity_tunnels` drives an 8 × 8 array with one lever per chain at
Z = −4, −14, −24 or −34 according to `x%2 + 2*(y%2)`. It checks every
bulb on every tick of both transitions. Adjacent straight chains work.

The problem appears when adding the nearest bank's selector. With the
(0,0) bank nearest the face, the other three positions in **every**
2 × 2 cell must carry through paths for the entire thickness of that
bank. Its remaining positions are isolated along both X and Y. At
(2i,2j,z) the existing latch uses (2i+1,2j,z) for a side lock. That is
the (1,0) tunnel. Its tap at (2i,2j−1,z+1) occupies a (0,1) tunnel,
and every odd X on the row bus conflicts as well. `nearest_deck_conflicts`
checks those placements on a 4 × 4 bank. Changing the order of the four
parities just translates the conflict. A straight observer can support
a repeater above it, but cannot also occupy the repeater's position.
Stone between two observers has no power-dependent state for the next
observer to watch. This rules out directly replicating the existing
selector on these four decks. Other selectors remain possible.

### Experimental paired outputs

`analog_panel` in the parity tests uses two row depths instead. Even
rows drive the front directly. Odd rows traverse 18 observers that
also support the even rows. Each group of four columns uses two mirrored
pairs. Both outputs of a pair idle high. The selected output drops and
returns high once per local 4 gt pulse.

| Pulse | Shared strength | Reflected pair after subtracting 7 | Output that drops |
|---|---:|---:|---|
| Idle | 8 | 1 | Neither |
| Side input to subtractor | 0 | 0 | Dust feeding repeater |
| Strong power through stone | 15 | 8 | Comparator with side input from dust |

The comparator thresholds are 8 and 2. The reflected pair must stay at
or below 8 to avoid suppressing the neighboring pair's comparator.
A level-8 composter, comparator and two dust positions provide the
7 used for subtraction. The two dust outputs are staggered by three
blocks in Z. The simulator's initial placement pulses are compensated
in the bulb states.

For reproduction, run `cargo test --test gpu_mc_tick parity -- --nocapture`.
In the test layout, the front is Z = 0. For a four-column group starting
at X = 4k, let Z₀ = −18 × (Y mod 2). All four levers sit at pixel height.

| Pixel X | Lever X | Lever Z |
|---|---|---|
| 4k | 4k+2 | Z₀−11 |
| 4k+1 | 4k+2 | Z₀−12 |
| 4k+2 | 4k+1 | Z₀−15 |
| 4k+3 | 4k+1 | Z₀−14 |

The two levers of a pair occupy consecutive Z positions. Their side
repeaters point along X into the encoder, and the opposite pair needs
the adjacent X lane. Replacing each lever with an independent straight
rear feed would run the front feed through the rear input of that pair.

`analog_rows` writes and erases each pixel of an 8 × 8 wall with
tick-by-tick checks. `analog_parallel_pulses` exercises even and odd
columns in separate phases. `analog_full` tests all 16,384 local inputs
individually at 128 × 128, including the tick before the toggle, the
toggle tick and a full frame check after each row. The four column
delays are 26, 28, 34 and 32 gt. Odd rows add 32 gt. These inputs toggle
pixels unconditionally. To use this layout with MMIO, a circuit must
still route each requested change to the internal side inputs, suppress
same-color writes and select changes during fill. The tests use direct
lever interactions and do not implement any of those functions in software.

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
Subtracting these observers from the integrated count leaves 1,162,667
blocks, already above the 900k target. The tests account for the exact
front count, the backing electronics (under 1.163M), and the complete
geometry separately. This is the cost of this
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

| Tile | Inputs, bit zero | Outputs, bit zero, facing south unless marked |
|---|---|---|
| Display | px[7] (−10,−3,−96) −X, py[7] (−38,0,−13) +X, color (−6,4,−13), plot_strobe (−24,0,−13), clear_strobe (−14,−3,−22) | 128 × 128 bulb wall |
| Line | x0,x1,y0,y1 [7] at (x,0,0) for x = 8,12,128,132 respectively, clk (68,0,0), start (72,0,0) | px[7] (4,0,97), py[7] (124,0,77), plot_strobe (16,0,96), busy (20,0,77) |
| ROM | angle[8] (8,0,0), clk (44,36,95) | sin[16] (16,36,−3) north, cos[16] (28,36,−6) north |
| Math | mul_a[16] (0,0,0), mul_b[16] (48,0,0), angle[8] (80,0,0), clk (28,0,0), start (24,0,0) | product[16] (56,16,55), sin[16] (88,36,−3) north, cos[16] (100,36,−3) north |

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
