# ASTRA GPU

All coordinates below are builder coordinates in X, Y, Z order. Inputs are
floor levers. Replace them with equivalent buffered drivers for integration.
Outputs are repeaters driving east at strength 0 or 15. A bus starts at bit
zero and advances by two blocks per bit in the direction shown. The placement
compiler uses additional clearance between internal NAND nets and register cells.

| Builder | Dimensions | Non-air blocks | `latency_gt` reference |
|---|---|---:|---|
| `build_display_128x128` | 296 × 267 × 121 | 790,528 | 512 gt per interface phase |
| `build_bresenham_unit` | 3309 × 12 × 2103 | 2,729,845 | 600 gt after falling clk |
| `build_rom` | 1137 × 8 × 827 | 322,734 | 238 gt after falling clk |
| `build_math_mmio` | 3173 × 12 × 2309 | 2,695,673 | 572 gt after falling clk |
| `build_gpu_mmio_128x128` | 676 × 272 × 3373 | 9,539,887 | 1270 gt after rising re |

## MMIO

| Input | Bit zero | Width / direction |
|---|---|---|
| addr | (-38,0,560) | 7 +Z |
| wdata | (-138,0,592) | 32 +Z |
| we | (-14,0,724) | 1 |
| re | (-6,0,-10) | 1 |
| clk | (-19,-3,-6) | 1 |

| Output | Bit zero | Width / direction |
|---|---|---|
| rdata | (226,224,-60) | 32 −Z |
| busy | (216,224,-56) | 1 |

Addresses are word indices chosen for this component. All seven bits
participate in decode. The host must serialize commands and keep clocking
until busy falls. Idle cycles use we = re = 0.

| addr | Write on rising clk with we | Read with re |
|---:|---|---|
| 0 | Pixel, x = bits 6…0, y = 13…7, color = bit 28 | 0 |
| 1 | Line, same x0/y0/color, x1 = 20…14, y1 = 27…21 | 0 |
| 2 | Clear entire screen | 0 |
| 3 | Start product, signed A = 15…0 and B = 31…16 | Product in low 16, upper half zero |
| 4 | Load angle from 7…0 | Signed sin in low 16, signed cos in high 16 |
| 5…127 | No command | 0 |

Use 6,000 gt setup with clk low and 6,000 gt per half-cycle for the
integrated controller. Hold we for the command rising edge only, releasing
it by the falling edge. Panel address and color arrive together 2,434 gt
after rising clk. Plot or clear arrives 2,064 gt after falling clk. The
wall bulb at (280 + 2x, 7 + 2y, −547) changes another
`pixel_latency_gt(x,y)` later on a write that changes the stored bit.
A line of N = 1 + max(|Δx|,|Δy|) points writes on N successive low phases,
starting in the command cycle. The following cycle retires the command.
Clear uses one write phase and one retirement cycle. A multiply needs one
load edge and 24 subsequent rising edges. The angle register needs one
load edge. For reads, settle the address and result with re low, raise re
for at least 1,270 gt, then lower it and allow another 1,270 gt for blanking.
The phase lengths include settling margin and are not minimum clock periods.

## Standalone interface

| Tile | Input bit zero | Output bit zero |
|---|---|---|
| Display | px (−10,−3,−96) −X, py (−38,0,−13) +X, color (−6,4,−13), plot_strobe (−24,0,−13), clear_strobe (−14,−3,−22) | Bulb (2x,7+2y,−3) |
| Line | x0, y0, x1, y1 at (−38,0,z) +Z with z = 212,244,276,308 respectively, start (−14,0,340) | px (3270,0,−12) −Z, py (3270,0,−28) −Z, plot_strobe (3270,0,−48), busy (3260,0,−44) |
| ROM | angle (−42,0,0) +Z | sin (1094,0,−12) −Z, cos (1094,0,−46) −Z |
| Math | mul_a (−74,0,288) +Z, mul_b (−74,0,356) +Z, angle (−42,0,432) +Z, start (−14,0,424) | product, sin, cos at (3098,0,z) −Z with z = −12,−46,−80 respectively |

Clocked standalone units use clk (−19,−3,−6). Coordinates are 7 bits,
angles 8 bits and math words 16 bits. Use 4,000 gt setup and half-cycles.
Pulse start across one rising edge. High clk blanks the parallel readout.
Sample after falling clk at the delay in the first table. The line strobe
qualifies the coordinates, while busy also spans the high phases. For ROM
lookups change the angle during blanking and let it settle before reading.
The multiplier gives bits 23…8 after the 24th shift-add following load.

Use the display with three phases of 512 gt each. Set coordinates and color
with both strobes low, assert one strobe, then release it before changing
the inputs. The visible plot delay from the active edge is
2(17 + 12k + y + R) gt, where k = x mod 3 and R counts integers congruent
to 2k modulo 12 from −9 through 2x+2 inclusive. This ranges from 36 to
380 gt. Clear overrides color. All bulbs are dark by the end of the clear
phase. Exported schematic indices have an offset of (+38,+4,+96).

## Physical implementation

* Each row has three banks at depths 0, 10 and 20. A paired-rail X decoder
  drives column inhibit towers. Per-row taps on the Y and plot towers
  correct the alternating polarity of the torches. Either inhibit locks
  the back register. A second repeater isolates its data from lock changes.
  An upward observer watches this repeater, and a chain beneath the
  nearer banks pulses the front bulb once per data transition. The back
  register and front bulb start in agreement. Manual edits of either can
  desynchronize them. Clear bypasses both decoders. Subtract comparators
  force data low before the row locks open and hold it low until they close.
* The logic compiler places NAND collectors above insulated input rails.
  Dust spurs drive blocks carrying torches, so any low operand powers the
  collector. Output steps use stone for downward conduction. Oppositely
  locked repeaters store each register bit, with D feedback seven blocks
  below the forward rails. The controller folds at 372-block boundaries
  onto 17 levels with separate return ramps. Readout repeaters compensate
  for unequal enable paths. Internal combinational nets can change during
  setup. Only the qualified bus edges are synchronous.
* The line registers load the current point, endpoint, absolute major and
  minor deltas, axis, directions and floor(major/2). Add minor to the
  remainder and step diagonally when the sum reaches major, subtracting
  major on that step. The endpoint comparison stops further movement.
* Six low angle bits select one of 64 physical rows containing the four
  signed quadrant values. The high two bits select the quadrant and its
  successor for cosine. The generator rounds at construction time only.
  The multiplier sign-extends both operands to 24 bits, selects the
  multiplicand with multiplier bit zero, adds modulo 2²⁴, and shifts the
  two operand registers in opposite directions. Bits above 23 cannot
  affect the requested wrapped Q8.8 result.

## Evidence and reproduction

The [copper bulb display demonstration](https://www.reddit.com/r/redstone/comments/17hlh5b/)
describes latch-to-observer transfer. [Newomaster's line renderer](https://www.planetminecraft.com/project/redstone-line-rendering-using-bresenhams-line-algorithm/)
demonstrates hardware Bresenham, and the [ORE multiplier tutorial](https://www.youtube.com/watch?v=MVY2q66HkeM)
discusses timing. The [redstone CORDIC example](https://www.minecraftforum.net/forums/minecraft-java-edition/redstone-discussion-and/redstone-creations/2681871-calculating-sine-and-cosine-using-cordic)
uses sequential trigonometry. This design uses a decoded ROM. The physical
layouts here are original. Local references include nucleation-hdl's
`pla.rs`, `seq.rs`, and `verify.rs` and mc-lab's simulation runner.

Run `cargo run --example export` in this crate to settle and bake the
standalone wall, write Sponge v3 and check its dimensions on reimport.
`cargo run --example stats` lists the geometry and pins. The integration
tests use this checkout's `mc_tick::Simulation` and
`mc_tick_jit::NativeTickGraph` with physical lever events. The latter uses
Cranelift with 1,024 initial nodes and lazy promotion. The sweep visits
every row and column and scans every bulb after each operation. It does
not individually write all 16,384 coordinates. These are simulator tests.
A live Java world needs all active chunks loaded and sufficient update
capacity for the large fanouts.
