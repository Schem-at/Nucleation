# CPU benchmark and reusable circuit tooling

The benchmark drives development of Nucleation's Rust planner. The library should accept a circuit, constraints, and designer-defined components. Programs, machine registers, instruction decoding, and display conventions belong in examples. A design only counts as a working CPU after its physical redstone executes a program with branches and observable results. An emulator alone cannot pass that test.

## Atlas-8 in MCP Studio

- [x] Reuse the folded eight-bit processor and the generic generators at `194b515b`. Verify Logical Redstone Archive designs OTHERARITH006 by WalvisChris, SQRT004 by Mixel, Uni and Hahahahah5, and NUMDISPLAY002 by mattbatwings in isolated mc-tick workspaces before composing them. Both the complete arithmetic path and the two-digit readout passed every byte value.
- [x] Put the signed magnitude and integer root in series on reads from C1. The raw byte remains in RAM. Isolate the E0 readout from the RAM lock rails. Review all six internal torch warning groups and check that there are no cross-module crosstalk pairs.
- [x] Run the 103-word cartridge on the 417,260-block board from one lever toggle. Transform 16 samples, insertion-sort the roots in RAM and compute CRC-8 with polynomial 07. The two hex digits showed BC. F0 through F7 held `01 12 33 45 67 78 9A BB`.
- [x] Check both register copies, all 256 backing bytes and all display bits at HALT and through another stopped clock period. Reproduce the result on a fresh MCP server. Replace only the cartridge and test JN and JV in both directions. Between them the two programs exercised all 20 instructions.

The first Studio run reached the HALT boundary after 1,798 instructions, 100 branch misses and four returns. The measured period was 360 game ticks. With three startup ticks the total was 684,723 ticks in 119.796 seconds including MCP probes. The native per-clock checker ran in 109.020 seconds. Java Edition remains unverified. Journal entry 31 and the separate Atlas-8 kit contain the program, generator sources, pin maps, traces, exports and reproduction steps.

## Full Mandelbrot on the attached display

- [x] Run the [91-word cartridge](crates/nucleation-hdl/examples/mandelbrot/fixed/panel/mandelbrot64.asm) from reset to HALT with the oscillator, RAM, square device and shift display connected. The folded board used 576,853 blocks. It retired 87,983 instructions, including HALT. Branch recovery used 1,375 clocks and returns used two. The total was 89,360 clocks at 252 game ticks each.
- [x] Check all 16,384 lamps on every clock and through one quiet period. Compare all 64 shifted frames with a separate fixed-point calculation. The first four pixels appeared at clock 10,997. The last shift was visible at clock 89,355. The final 572 lit pixels used 2,288 lamps. Check every one of the 4,352 program bits against the cartridge at HALT.
- [x] [Print the panel and export its packed rows](crates/nucleation-hdl/examples/mandelbrot/README.md#memory-mapped-peripherals) using `--frame`. Distinguish the stored picture from the eight staging bytes, which finish at zero. Verify the output orientation with the asymmetric steps program.

The Rust tick engine ran 22,518,720 game ticks in 3,825.016 seconds, or 5,887.2 TPS, in one optimized run. This includes the checks and snapshots during execution. Loading, settling, the extra hold period and final export brought the elapsed time to 3,826.449 seconds. Java Edition timing remains unverified.

## Fold the register file toward the ALU

The [fixed board](crates/nucleation-hdl/examples/mandelbrot/README.md#data-and-control-layout) now takes writeback on the same face as both reads. The old 160-block route passed the whole bank, turned twice and came back to a west-side input. The 91-block route enters from the east. Even and odd bits spread apart only where the two returns have to cross the outgoing buses. The arithmetic return crosses A and the RAM return crosses B. These are procedural routes in the example. The folded memory layout itself is reusable.

| Physical measurement | Previous | Folded |
| --- | ---: | ---: |
| Direct A, B and ALU return including supports | 2,992 | 2,192 |
| ALU to register input per bit, blocks | 160 | 91 |
| ALU to register input, game ticks | 30 | 18 |
| A through ADD with B at zero, game ticks | 50 | 38 |
| A or B to ALU, game ticks | 4 | 4 |
| Bank 7 output diode to register input, blocks | 348 | 267 or 269 |
| Same return, game ticks | 56 | 44 |
| Opposite-bank load after rising edge, game ticks | 244 | 234 |
| Square output to register input, game ticks | 18 | 22 |
| Clock period, game ticks | 256 | 252 |
| CPU including square | 418,941 | 419,355 |
| CPU with panel | 576,439 | 576,853 |

- [x] Add [folded memory](crates/nucleation-hdl/src/hardware/memory.rs) with a westbound data rail, two independent reads and the same three-block word pitch. Verify both register copies. For a 16-word tile the data input needs 14 ticks of setup and 30 of hold. Address and enable need 8 and 22. The shortest measured address hold on the board was 24 ticks.
- [x] Probe all 64 RAM paths over four transitions each. The shift east cuts the longest return by 12 ticks and adds four to banks 0 and 1. The CPU bounds stay at 380 × 100 × 244. The reduction of 800 blocks on the three direct buses is offset by 1,214 more elsewhere, including MMIO, flag feedback, operand taps and register controls.
- [x] Add [timing regressions](crates/nucleation-hdl/examples/mandelbrot/fixed/tests.rs) for individual bits, the complete ADD loop and the late immediate following a branch miss. The last case reduces a 262-clock bank test to seven clocks. At 248 ticks decoder output 65 was low on edge four. At 252 the full far-bank test delivered the final literal bit to the issue register at tick 250. The local issue clock rises 24 ticks after the oscillator, leaving 26 ticks of setup.
- [x] Exercise every fetch address, the 256-byte plain RAM walk, complementary bank edges and a full-height Mandelbrot column. Compare the authored board and ports with and without the panel and MMIO device. The six cartridges passed through HALT and a quiet period. At 6,924 clocks, the 8 × 8 Mandelbrot program took 1,744,848 game ticks and displayed `04 0e 2e fe 2e 0e 04 00`.

- [ ] Reduce the longer square and control routes. Score the full board alongside the selected paths. Preserve the two-tick write-address hold margin.
- [ ] Plan the decoder rows and literal columns together. The late immediate currently limits the tested clock. Compare critical transitions through both decoder planes and the issue input.
- [ ] Cross-check the folded board timing in Java Edition.

## Earlier 256-tick clock and shorter memory routes

The [fixed board](crates/nucleation-hdl/examples/mandelbrot/README.md#data-and-control-layout) shortened its clock by 56 game ticks. The old layout took B past all eight address columns and then ran it back to them. The RAM outputs went around the west edge of the array and the square device. Both distances came from explicit waypoints in the example. The general planner did not select those routes.

| Measurement | Previous | Current |
| --- | ---: | ---: |
| Clock period in game ticks | 312 | 256 |
| Register B to selected address, blocks per bit | 151–193 | 87–115 |
| Far bank output diode to register input, blocks per bit | 510 | 348 |
| Same return path in game ticks | 80 | 56 |
| Rising edge to register data, opposite-bank load | 288 | 244 |
| Register A through ADD with B at zero in game ticks | 50 | 50 |
| CPU with square device | 421,181 | 418,941 |
| CPU with square device and panel | 578,679 | 576,439 |
| CPU dimensions without panel | 380 × 100 × 247 | 380 × 100 × 244 |

- [x] Move the indirect select to the near end of B. Fold each bit down from its own height. Terminate the A and B branches on their final taps.
- [x] Collect both ends of the RAM rail above the store lines. The far-bank measurement uses the same repeater contact at Z = −136 on both boards. Reposition the square return repeaters to preserve the 30-tick ALU return.
- [x] Separate the sign and nonzero taps from the load junction. [Verify](crates/nucleation-hdl/examples/mandelbrot/fixed/run.rs) the ALU and literal sources and check every flag-writing cycle against register data. Sample the far load and both flag taps every game tick in the [bank-switch regression](crates/nucleation-hdl/examples/mandelbrot/fixed/tests.rs).
- [x] Reduce both delay settings on the instruction clock from four to two. The register address stayed stable 26 game ticks after the local clock edge against a 22-tick requirement. The closest measured destination change came four ticks after the register relocked. At delay one both margins vanished.
- [x] Run all 256 fetch addresses, all 256 plain RAM locations, complementary bank transitions and the full-height Mandelbrot column. The bank-switch sequence passed at 248 and failed at 244 on writeback. At 256 a high immediate bit arrived at the instruction register at tick 250 in a separate far-bank test.
- [x] Check all six physical captures through HALT and a full quiet period. At the same 6,924 clocks the 8 × 8 Mandelbrot program took 1,772,544 game ticks, down from 2,160,288, with the expected bytes `04 0e 2e fe 2e 0e 04 00`. The panel ran complete stairs and Pascal frames and a reduced Mandelbrot column.

- [ ] Reduce the longest ROM-to-literal paths by planning decoder rows and output columns together. Reversing just the eight literal columns cost 320 blocks and left the latest arrival at 250. The longest wire lost two repeater stages, but the decoder row moved from 32 to 44 and added two stages in depth. The folded layout above addresses the westward run.
- [ ] Check the new margins in Java Edition.

## Three columns between the register file and ALU

Moving the ALU 60 blocks west puts the [operand forks](crates/nucleation-hdl/examples/mandelbrot/fixed/datapath.rs) directly between the ports. The earlier layout carried both words through a common corridor to reach the RAM and feedback taps. Those longer branches now leave the forks on the outside. Four scalar control lines turn below the data loop. The fixed CPU still spans 380 × 100 × 247 blocks.

| Measurement | Previous loop | Adjacent units |
| --- | ---: | ---: |
| Columns between units | 63 | 3 |
| A / B path including contacts | 72 / 75 | 9 / 18 |
| ALU output to file input including contacts | 221 | 160 |
| Repeaters per bit across the three paths | 35 | 18 |
| Operand delay in game ticks | 14 | 4 |
| Return delay in game ticks | 44 | 30 |
| ADD with B held at zero in game ticks | 74 | 50 |
| CPU blocks including square device | 421,799 | 421,181 |
| CPU blocks with display | 579,297 | 578,679 |
| Clock period in game ticks | 312 | 312 |

- [x] Check each operand and writeback transition at game tick resolution in [data_loop_delay](crates/nucleation-hdl/examples/mandelbrot/fixed/tests.rs). Five ADD transitions spent four ticks reaching the ALU, 16 inside and 30 returning. This measures a specific operand pattern.
- [x] Compare both ALU inputs, all eight store branches and the address multiplexer with the register outputs and instruction controls on every edge. Run complementary words and single-bit addresses through the forks. Verify a complete 256-byte plain RAM walk, including the final quiet period.
- [x] Remove the redundant repeater before the B turn. The bank-switch sequence passes at 308 game ticks. At 304 the nonzero input is late on edge seven at the bottom of the decoder. Keep the operating period at 312.
- [x] Compare block states, pins and comparator outputs with and without the square socket and panel. Replay six programs through HALT and hold, including the 6,924-clock 8 × 8 Mandelbrot run. Verify the full 64 × 64 Pascal display and a full-height Mandelbrot column with both margins. The later folded board completed the full 64 × 64 run.
- [ ] Shorten the load and flag paths. Recheck every bank change and the feedback timing before changing the default clock. Verify timing in Java Edition.

## Compact register file and direct writeback

The [upper data loop](crates/nucleation-hdl/examples/mandelbrot/fixed/datapath.rs) carries A and B east and sends results west along the near side of the register bank. All three words use vertical bit order. The ALU moved 36 blocks west. ROM and RAM still set the outer bounds at 380 × 100 × 247.

| Measurement | Interleaved | Compact loop |
| --- | ---: | ---: |
| A / B route length including contacts | 91 / 94 | 72 / 75 |
| ALU result to register input | 305 | 221 |
| ALU result to register input in game ticks | 60 | 44 |
| Register file X × Y × Z | 69 × 31 × 42 | 53 × 31 × 42 |
| Worst register address change in game ticks | 32 | 22 |
| Placed blocks excluding large display | 431,963 | 421,799 |
| Dust excluding large display | 169,163 | 164,542 |
| Repeaters excluding large display | 27,354 | 26,517 |
| Clock period in game ticks | 320 | 312 |

- [x] Share the write rail across mirrored read planes using [compact register files](crates/nucleation-hdl/src/hardware/memory.rs). Exercise all 240 ordered changes between distinct read addresses. Check both copies on writes.
- [x] Route the ALU and literal directly onto writeback. Reuse the nonzero detector after the load junction. Sample both ends of both operands. Five additions with B held at zero fell from 94 to 74 game ticks from register output to register input.
- [x] Keep the B return clear of the indirect address gate. Rotate the upper glass stair away from the adjacent A wire. A previous contact powered B bit 0 from A bit 1. Cover opposite and alternating patterns, adjacent stores and all bank edges in [physical regressions](crates/nucleation-hdl/examples/mandelbrot/fixed/tests.rs).
- [x] Retime the sign path from 24 to 18 game ticks to the decoder input. On the opposite-bank load at 312 game ticks the signal reached the lower contact six ticks before the next edge. The sequence passed at 308. The nonzero bit was late at 304.
- [x] Use the last downward flight to enter the folded ROM. Add [VerticalBus](crates/nucleation-hdl/src/hardware/vertical_bus.rs) for parallel words. Test all byte values on 32-block glass rises and staggered spiral drops. Both directions took four game ticks at two-block pitch before external repeaters.
- [x] Verify every ROM fetch address, walk all 256 bytes of plain RAM, and compare a physical column and borders of the 64 × 64 Mandelbrot cartridge with the reference. The large panel adds 157,498 blocks for a total of 579,297.
- [x] Rebuild the six display captures at 312 game ticks per clock and compare the physical state through HALT and hold. The 8 × 8 Mandelbrot ROM ran for 6,924 clocks and produced `04 0e 2e fe 2e 0e 04 00`. The complete 64 × 64 frame was verified on the later folded board.
- [ ] Reduce the full-board footprint by shortening the bank readback and program memory paths. Track time to the nonzero and sign inputs across bank switches. Verify clock and display timing in Java Edition.

## Shorter buses, interleaved RAM and attached peripherals

The [fixed CPU](crates/nucleation-hdl/examples/mandelbrot/README.md#memory-mapped-peripherals) runs six verified cartridges on one board. The comparison below includes the square table in both designs and excludes the optional 64 × 64 display.

| Measurement | Stacked | Interleaved |
| --- | ---: | ---: |
| Dimensions X × Y × Z | 380 × 100 × 274 | 380 × 100 × 247 |
| Ground area | 104,120 | 93,860 |
| Placed blocks | 452,023 | 431,963 |
| Redstone dust | 172,243 | 169,163 |
| Repeaters | 33,586 | 27,354 |
| Clock period in game ticks | 320 | 320 |

- [x] Pair glass towers on the upward control path and shorten the solid descent. A 32-block loop through an identity decoder dropped from 32 to 26 game ticks including 14 in logic. Check the endpoints on the physical CPU.
- [x] Give the [lane planner](crates/nucleation-hdl/src/layout/lanes/axis.rs) a consistent bit axis across outbound and return words. Keep flat endpoints flat and prefer a connected vertical stack for a mixed pair. Test both directions and unrelated pins. The fixed board still uses procedural wiring.
- [x] Alternate words on opposite sides of a write rail with a two-block pitch. One 32 × 8 bank fell from 18,026 to 16,138 blocks. Walk all 256 bytes with plain RAM. The dual-read register file is unchanged.
- [x] Move the signed Q3.4 square lookup onto the memory bus at `0xc1`. Support direct and indirect transactions. The original Mandelbrot image still matches. Replacing each square with a store and load added 952 clocks, bringing the total to 6,924.
- [x] Attach the display and its write strobe. The complete board now uses 589,461 blocks in 452 × 203 × 271 positions. Check all 16,384 lamps every clock through HALT and hold for six programs, including full frames of steps and Pascal. Verify every captured state used in the viewer.
- [x] Compare all 4,096 pixels of the 91-word Mandelbrot cartridge with an independent calculation in the instruction model. Run one computed column and both margins physically in 2,376 clocks.
- [x] Run the complete 64 × 64 Mandelbrot cartridge in the Rust tick engine. The [folded board](#full-mandelbrot-on-the-attached-display) matched the 89,360-clock estimate.

## Earlier stacked data and control layout

- [x] Put the two decoder planes below the data bus, the clock and PC. Route 55 inputs down and 74 control lines up by 32 blocks. Keep the same assembly language and cartridge files. The [layout notes](crates/nucleation-hdl/examples/mandelbrot/README.md#data-and-control-layout) explain how to apply `ControlRom::folded_below` to another table.
- [x] Move all eight RAM banks 70 blocks closer. Stagger the low address branches at three-block spacing. Fold the B input to the address selector and shorten the result-sign feedback. Test an immediate read at address 255 following stores to 255 and zero.
- [x] Fit the incrementer into four planes, move ROM 19 blocks toward it and return R15 directly from the B bus. Keep the ALU and register bank fixed and check both ends of the vertical connections.
- [x] Reload each cartridge in both Placement and InWorld modes, compare 32 clocks and keep the reset schematics and ROM map together. Add an exploded 3D view of the physical wiring and replay one transfer on both vertical buses.
- [ ] Compare different plane counts and input positions in the planner. Account for both horizontal repeater delays and travel between planes. Keep the assembled board and program-bit positions invariant across ROM swaps.

| Physical layout | Previous | Stacked |
| --- | ---: | ---: |
| Dimensions X × Y × Z | 380 × 79 × 411 | 380 × 100 × 274 |
| Ground area | 156,180 | 104,120 |
| Bounding volume | 12,338,220 | 10,412,000 |
| Placed blocks | 444,549 | 452,023 |
| Redstone dust | 168,898 | 172,243 |
| Repeaters | 33,194 | 33,586 |
| Clock period in game ticks | 336 | 320 |

The area shrank by one third and volume fell 15.6%. The vertical connections increased total block count by 1.7%. In the Fibonacci build, generator-labelled dust fell from 3,027 to 1,204 on link and return, from 776 to 640 on the PC feed, from 1,581 to 1,275 on the instruction bus and from 2,112 to 1,584 on the RAM address branches. These route counts exclude the internal wiring of the folded table.

### Bus supports and inspection

The [wiring generator](crates/nucleation-hdl/examples/mandelbrot/procedural/wire.rs) puts glass under flat paths and ascending dust. A downward step uses light gray concrete. Glass supports dust without carrying power as a solid block would. In a two-column zigzag, it also leaves the lower wire free to connect upward. The stacked board uses 60,904 glass blocks, including 51,855 under dust and 4,644 under repeaters.

- [x] Check the difference in the Rust tick engine. Signal strength on a 14-step glass riser fell from 15 to 1. A solid replacement cut the signal at the first step. Replacing just the glass at generator coordinate `(194, 1, 2)` made the nonzero flag read low at decoder input 26 on the first clock.
- [x] Substitute concrete under 6,616 flat bus positions in a test build. A 16-clock probe stored a byte at address 255, wrapped the address to zero and back, and read the byte correctly. The display held its result after HALT. The distributed schematics still use glass.
- [ ] Test solid flat runs across all cartridges and check adjacent signals switching independently before changing the support rule.

The local 3D viewer now skips faces whose sprite has zero alpha in every frame. That removes 836,786 quads at full detail. Auto uses coarser geometry and an alpha cutoff for binary textures in the overview. Zooming in restores the original models and transparency. Picking always reads the captured blocks.

In two local WebKit runs at 1440 × 900, the previous full-board default took 6.6–7.1 seconds to load and averaged 11–13 frames per second during a 30-frame orbit. Auto took about two seconds and reached 30 frames per second, the same rate as the isolated clock in this harness. These figures describe the viewer and exclude network transfer.

### Bus timing

Both boards ran the same probe with a 360-game-tick oscillator. The program stored 255 at address 255 and zero at address zero, read 255 immediately, wrote the result to the display and called a subroutine containing RET. Times below use the last observed transition of the word or signal. The decoder measurements include the new descent.

| Path in game ticks | Previous | Stacked |
| --- | ---: | ---: |
| PC output to ROM address on clock 7 | 20 | 16 |
| ROM output to decoder input on clock 7 | 18 | 24 |
| Rising edge to writeback data on clock 7 | 302 | 294 |
| Rising edge to result sign at decoder on clock 7 | 332 | 318 |
| Rising edge to nonzero at decoder on clock 7 | 314 | 314 |
| B output to decoder during RET on clock 10 | 86 | 48 |

The bank switch passed at 320 game ticks and missed the sign at 316. A separate 228-instruction program switched addresses across all banks in 228 clocks. The 3,293-instruction stress run held `5a c4 c7 c6 c1 c0 19 46` after 3,552 clocks at 320. It took 410.279 s for 1,136,640 game ticks with verification (2,770 TPS).

### Execution at 320 game ticks per clock

| Cartridge | Instructions | Clocks | Game ticks | Rust time | TPS |
| --- | ---: | ---: | ---: | ---: | ---: |
| Fibonacci | 135 | 153 | 48,960 | 18.589 s | 2,634 |
| Signed sort | 394 | 419 | 134,080 | 53.877 s | 2,489 |
| Matrix product | 741 | 832 | 266,240 | 111.488 s | 2,388 |
| Mandelbrot | 5,892 | 5,972 | 1,911,040 | 636.520 s | 3,002 |

All programs retained the previous display bytes, instruction counts and clock counts. The shorter clock saved 4.8% of simulated game ticks. The Rust runs include verification through HALT. Loading, initial settling and the quiet period are excluded. Host times varied under concurrent workloads. The Mandelbrot capture took longer than the previous 574.217 s run.

The generated Fibonacci board matched all 452,023 authored blocks of the capture build. The release tests also walked all 256 PC values, wrote and read all 256 RAM bytes and checked both ends of the vertical wires. The physical board still drives its 8 × 8 output. The larger panel remains a separate circuit.

## Clocked fixed CPU with shorter buses

The following measurements describe the earlier side-by-side board. The [stacked layout](#stacked-data-and-control-layout) supersedes its timing and geometry.

- [x] Mount a [redstone oscillator](crates/nucleation-hdl/src/hardware/oscillator.rs) on the board. Start it with one lever change. Verify full pulses and a quiet period after the registered HALT signal inhibits the oscillator.
- [x] Place the [parallel incrementer](crates/nucleation-hdl/src/hardware/control_rom/increment.rs) over the PC bus. Check all 256 inputs both counting and holding. Exercise all 256 PC values in 256 clocks on the assembled board, plus a call from address 255.
- [x] Keep the two pipeline stages. Feed the ROM and incrementer in parallel, forward flags, predict direct transfers and common loop branches, and recover in one cycle. Preserve the 768-byte cartridge files. Verify every control on every clock, including suppressed writes during recovery.
- [x] Pack eight banks of 32 bytes at three blocks per word. Decode the high address bits once per bank for both read and write. Move the load merge, shorten the return to the nonzero detector and fit literals between ALU controls.
- [x] Verify all four cartridges through HALT. Check the first 32 clocks after reloading each image with both Placement and InWorld. Capture the first oscillator period and the first 16 clocks of PC activity for replay.
- [x] Shorten the register-to-decoder return route around the square lookup and measure the indirect load through the sign feedback tap.
- [ ] Compare retiming with an extra memory stage, including stalls on dependent instructions.
- [ ] Verify the clock, write hold and load timing in Java Edition. Connect a reusable peripheral interface to the separate 64 × 64 display.

### Physical results in the Rust tick engine

The [fixed CPU](crates/nucleation-hdl/examples/mandelbrot/README.md#clock-program-counter-and-pipeline) now occupies 380 × 79 × 411 cells, down from 452 × 84 × 470. Bounding volume fell 30.9% to 12,338,220 cells and placed blocks fell 13.5% to 444,549. The 74-column control strip includes two clock tracks. The decoder has 117 terms and the separate incrementer uses 44. Only the 4,352 ROM positions can differ between authored cartridges.

| Fibonacci layout | Earlier board | On-board clock |
| --- | ---: | ---: |
| All dust | 205,406 | 168,898 |
| All repeaters | 30,003 | 33,194 |
| PC, increment and hold wiring | 1,797 | 1,046 |
| Address and page wiring | 2,672 | 2,192 |
| Load wiring | 1,627 | 1,214 |
| Literal wiring | 840 | 512 |
| Link and return wiring | 2,245 | 3,027 |

The wiring rows count dust labelled by the generator on selected routes. They exclude unlabelled runs and components inside tiles. Extra diodes isolate the dense memory taps. The link and return route grew because the return bits now cross under the square lookup. A standalone 32 × 8 bank changed from 133 × 31 × 29 to 101 × 31 × 29. In a reverse scan of alternating 0x55 and 0xaa bytes, the median time to the last output change fell from 46 to 36 game ticks and the maximum from 48 to 38.

| Cartridge | Instructions | Old clocks | New clocks | Misses | RET | Game ticks at 336 | Rust time | TPS |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Fibonacci | 135 | 181 | 153 | 2 | 16 | 51,408 | 13.043 s | 3,942 |
| Signed sort | 394 | 456 | 419 | 25 | 0 | 140,784 | 41.183 s | 3,418 |
| Matrix product | 741 | 920 | 832 | 79 | 12 | 279,552 | 142.220 s | 1,966 |
| Mandelbrot | 5,892 | 6,272 | 5,972 | 72 | 8 | 2,006,592 | 574.217 s | 3,494 |

Clocks include HALT. Each conditional miss and each return consumes one extra clock. The runs include per-clock checks through HALT, excluding loading, settling and the final quiet period. Other jobs overlapped, so compare simulated ticks for circuit latency. Mandelbrot needed 42.9% fewer ticks than at the old default of 560 and 5.9% fewer than the previous successful 340-tick run. It held the same eight display bytes.

The 3,293-instruction memory stress program finished in 3,552 clocks, down from 3,804. It checked all addresses, then exercised mixed operations and held `5a c4 c7 c6 c1 c0 19 46`. The new 336-tick run took 400.481 s for 1,193,472 ticks (2,980 TPS). In the shorter indirect read test with the on-board clock, input 37 missed the result sign on clock 12 at periods from 308 through 324 in steps of four. The test passed at 328, 332 and 336. This version used 336 for the four programs.

## Continuous lamp display and column output

- [x] Study the 63 × 63 cellular automaton and the two-point passthrough display. Verify all 4,096 coordinate pairs on the latter. Both use four lamps per pixel. Design independent storage, clock distribution and lamp wiring for a streaming image.
- [x] Add [ShiftDisplay](crates/nucleation-hdl/src/hardware/display.rs) with independent width and height, named contacts, structural HDL and procedural redstone. Check corners, overwrites and the 64 × 64 design under an 80-game-tick clock.
- [x] Compute complete columns in the [Mandelbrot program](crates/nucleation-hdl/examples/mandelbrot/README.md#continuous-lamp-display). Check the 512 CPU byte stores through a routed controller and all 4,096 latches and 16,384 lamps after each shift. Reload the empty and completed schematics, hold, scroll and clear.
- [x] Render the four fixed CPU programs and the display in 3D. Replay the captured panel after each settled column, with views of storage, clock distribution and pixel wiring.
- [ ] Connect the peripheral bus, controller and panel in one physical simulation. Account for data skew and the clock return time. The fixed CPU currently has an 8 × 8 display and a different instruction set.
- [ ] Compare the thinner lamp driver with the current 13-block-deep panel under fixed-clock stress and verify the circuit in Java Edition.

The 64 × 64 program has 138 instructions in ROM and executes 819,737 instructions in 849,871 pipelined edges. Each completed column enters from the left. The 81,584-block byte controller took 66,414 game ticks. The 131,816-block display took 4,442 game ticks to load, including variable settling time after each transition. A release run took 2.875 s for panel replay and verification, about 1,545 simulated game ticks per second. All 4,096 pixels matched the fixed-point reference. The image lights 956 pixels, or 3,824 lamps. The CPU ran in HDL and the two redstone stages ran independently in the Rust tick engine.

## Fixed decoder and replaceable program ROM

These measurements describe the earlier board driven by an external clock. Subsequent results appear under [Clocked fixed CPU with shorter buses](#clocked-fixed-cpu-with-shorter-buses) and [Stacked data and control layout](#stacked-data-and-control-layout).

- [x] Build a [program-independent physical CPU](crates/nucleation-hdl/examples/mandelbrot/fixed/mod.rs) with a separate 8-bit PC, 17-bit instruction bus, hardwired decoder and two-stage pipeline. Reuse the tiled ALU, register file, clock tree and writeback bus.
- [x] Add [fixed-layout ROMs](crates/nucleation-hdl/src/hardware/control_rom/image.rs) to the component library. Test every address and a live patch. Use one authored board in the example and change only its 4,352 program cells between runs.
- [x] Expose all 256 data bytes through direct and indirect reads and writes. Connect 64 lamps to bytes 0xf0–0xf7. Test high memory addresses, PC wrap, signed overflow and a call at address 255.
- [x] Exercise unrelated assembly programs, including nested calls with a RAM stack and unsigned byte multiplication in software. Verify the multiply subroutine on every input pair in the instruction model.
- [x] Check clock-only physical execution against the ISA model. Reload all four settled schematics in both Placement and InWorld modes and compare 32 clocks for each. Validate a separate user-written ROM and assembler round trip.
- [x] Shorten the indirect read path and check the sign feedback timing across bank transitions on the new board.
- [x] Reduce the 452 × 84 × 470 bounding box, particularly the RAM buses. Preserve the independent ROM and invariant wiring.
- [ ] Evaluate a reusable peripheral bus and larger paged screen on this fixed core. The cache, hardware multiplier and 64 × 64 display experiments below use other configurations.

The [fixed CPU example](crates/nucleation-hdl/examples/mandelbrot/README.md#run-different-programs-on-one-board) takes assembly or 768-byte binary images. The decoder uses 174 terms, with 55 inputs and an 88-column control strip. Two columns carry clocks. The ROM and decoder each have six planes. Of 513,885 authored blocks, 509,533 lie outside the ROM patch positions. All of them matched across the four programs. After settling, powered states reflect the installed program.

| Cartridge | Word count | Changed cells vs Mandelbrot | Instructions | Clocks | Game ticks at 560 | Rust time | TPS |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Fibonacci | 19 | 276 | 135 | 181 | 101,360 | 15.845 s | 6,397 |
| Signed sort | 45 | 292 | 394 | 456 | 255,360 | 44.658 s | 5,718 |
| Matrix product | 74 | 421 | 741 | 920 | 515,200 | 88.978 s | 5,790 |
| Mandelbrot | 54 | 0 | 5,892 | 6,272 | 3,512,320 | 604.893 s | 5,807 |

The release harness recorded these times from the settled reset through the HALT sample. It included per-clock verification and trace collection. The runs overlapped with other jobs. TPS is simulated game ticks divided by elapsed seconds. One extra clock verified the hold state. Mandelbrot produced `04 0e 2e fe 2e 0e 04 00`. Each taken transfer discards one fetch, accounting for 380 cycles on the 54-word program.

The same programs passed at 340 game ticks per clock. Across 7,837 samples, including reset and hold, the recorded fields agreed at both periods after excluding the tick count. Mandelbrot then took 2,132,480 game ticks. This is a reduction in simulated ticks. A faster hardware clock does not guarantee a shorter host run when the same redstone events still have to execute.

A separate 236-word stress program wrote the address XOR 0x35 to every byte, loaded all 256 bytes in reverse order and checked the recovered addresses. After the sweep it ran a mix of register, arithmetic and memory operations. At 560 ticks it passed 3,293 instructions in 3,804 clocks and held `5a c4 c7 c6 c1 c0 19 46`. The run measured 332.848 s for 2,130,240 game ticks (6,400 TPS). At 340 ticks the first reverse load missed a timing check at clock 1,541.

The [far-bank regression](crates/nucleation-hdl/examples/mandelbrot/fixed/tests.rs) put the first reverse load at address 255. At edge 11 the result sign was high at the source and low at decoder input 37 at even periods from 340 through 346. Every even period from 348 through 360 passed this short test. Loads preserve flags, so this was a strict signal-timing discrepancy. This earlier layout used a 560-tick default. Java Edition timing remains open.

## Folded control store and parallel flag feedback

- [x] Stack five planes of the [control store](crates/nucleation-hdl/src/hardware/control_rom/fold.rs) in the existing height. Put 20 of the 28 inputs under the output columns. Keep the 13 late conditions in place and reorder the rest to share more wiring.
- [x] Take the nonzero test from both ends of writeback. Combine their signals above the bus while data travels to the file. Use the ninth arithmetic slice for carry and borrow.
- [x] Replace the memory clock torch columns with glass stairs. Guard the 32-tick write hold on all ten words. Check that crossed input and output columns remain independent at every address of a 64-word test table.
- [x] Compare physical execution with the instruction model and HDL from reset to HALT. Load the saved schematic with the standard loader and check 32 clocks in each of Placement and InWorld modes.
- [ ] Look for common control terms across instructions and shorten the return bus further. Compare with the wider ROM and banked RAM measurements above before extending the layout to a paged display.

| Same 54-word program | Single plane | Five planes |
| --- | ---: | ---: |
| Dimensions (X × Y × Z) | 439 × 75 × 370 | 359 × 75 × 187 |
| Ground area in blocks | 162,430 | 67,133 |
| Bounding volume in cells | 12,182,250 | 5,034,975 |
| Placed blocks | 139,437 | 118,211 |
| Control store blocks | 74,100 | 59,340 |
| Verified game ticks per cycle | 306 | 244 |
| Game ticks to HALT | 1,827,432 | 1,457,168 |

The [example](crates/nucleation-hdl/examples/mandelbrot/README.md#two-stage-processor-and-register-bank) uses the same assembly and executes 5,892 instructions including HALT in 5,972 cycles. All 5,973 samples agree on architectural state. All 82 control signals agree after accounting for the new bit positions and enable polarity. In 71 samples the idle writeback value changed because the new circuit disables both drivers during a flush. No write occurs in those samples. The shorter feedback path and earlier clock distribution allow a 20.3% reduction in game ticks. Footprint and volume both fell 58.7%. Row ordering alone saved 2,960 blocks on the folded array.

At 224 game ticks the zero flag input still had the wrong value at edge 142. Trials at 228 and 232 passed the first 245 cycles. The 244-tick default covers the stock program. Custom programs start at 328 and need independent verification. The glass stairs deliver the memory clock 14 ticks earlier than the intermediate torch version. The first write select can then change 32 ticks after the clock reaches the memory. That meets the documented hold time with no extra margin on the earliest select. Java timing remains unverified.

### Rust simulation measurements

For a short comparison, the release harness ran the first 300 cycles of each processor four times. The order was single, folded, folded, single, then the same sequence again. The median times were 12.132 s at 306 game ticks per cycle and 9.104 s at 244, including checks and trace collection. Each timer started after loading and settling. Host load varied during the trials.

The release `procedural::tests::physical_frame` run with other benchmark jobs stopped took 126.882 s for 1,457,168 game ticks (11,484 TPS), including per-edge checks. The same build took 216.071 s (6,744 TPS) through the example while replay and compilation jobs ran concurrently. Both produced the same eight display bytes. Use game ticks for hardware comparisons.

## Procedural logic and buses

- [x] Add reusable [masked control arrays](crates/nucleation-hdl/src/hardware/control_rom.rs), [byte lookup tables](crates/nucleation-hdl/src/hardware/lookup.rs), [parallel memory](crates/nucleation-hdl/src/hardware/parallel.rs) and [register strips](crates/nucleation-hdl/src/hardware/strip.rs).
- [x] Generate the complete local 8 × 8 pipeline without general routing. Keep two blocks between bit centers through reads, arithmetic, RAM, the square unit and writeback. Derive the control array from assembly and check a second program with a call, conditional branches and RAM.
- [x] Compare the 5,973 samples from reset through HALT, clock the stopped machine once more and replay the first 32 cycles after importing the saved schematic in both Placement and InWorld modes.
- [x] Measure the folded array and shorter flag return path against the single-plane baseline above.
- [ ] Generalize selection and placement of the tiles from HDL, then measure a wider control store and the connections to the cache, multiplier and paged display. Verify the clock and physical memory behavior in Java.

### Original single-plane 8 × 8 processor

The [example](crates/nucleation-hdl/examples/mandelbrot/README.md#two-stage-processor-and-register-bank) defines the relative positions and bus bends. The assembler produces 54 instructions, which compile into 79 masked rows with 28 inputs and 82 output columns. The controller takes zero, carry and return information from the physical datapath. The HDL and instruction model observe the run. The only external input is the clock. There are two scratch bytes and eight display bytes. The larger programs still use the existing HDL and separate display tests.

| Local pipeline | X × Y × Z | Blocks | Game ticks per cycle | Game ticks to HALT |
| --- | --- | ---: | ---: | ---: |
| General routing | 151 × 198 × 340 | 298,223 | 306 | 1,827,432 |
| Dense registers with routed logic | 272 × 188 × 304 | 238,584 | 416 | 2,484,352 |
| Single plane, original default clock | 439 × 75 × 370 | 139,437 | 328 | 1,958,816 |
| Same procedural build, faster clock | 439 × 75 × 370 | 139,437 | 306 | 1,827,432 |

Compared with the dense register build, the single plane uses 41.6% fewer blocks and 21.6% less bounding volume. At 306 ticks it saves 26.4% of the game ticks. The ground footprint grows from 82,688 to 162,430 square blocks. Bounding volume is still 19.8% above the flat build.

All recorded state fields matched between the 328 and 306 tick runs. At 296 ticks the zero flag input was wrong at edge 142. The original default was 328 for margin. The release Rust example took 224.115 s at 328 ticks per cycle (8,740 TPS) and 153.996 s at 306 (11,867 TPS) with per-edge checks. These timings include validation and depend on host load.

## Pipelined processor with a physical register file

- [x] Overlap ROM fetch and decode with execution and writeback. Check dependent instructions, flags, calls, returns, PC wrap, memory stalls and wrong-path device writes.
- [x] Connect a [procedural register file](crates/nucleation-hdl/src/hardware/banked.rs) to clocked logic with two operand buses and one return bus. Execute Mandelbrot to HALT with only the clock as input.
- [x] Check the dense and flat versions of the same 54-word program against each other at all 5,973 snapshots. Verify the first 32 clocks from the saved dense schematic in both Placement and InWorld modes.
- [x] Add optional internal lane constraints. Align arithmetic, move and load words on the operand rows. Try both orientations, check all 24 spans and fail if no legal route exists.
- [ ] Fold the logic toward the bank, shorten the writeback path and account for bank and bus delay in placement. Compare bounding volume, placed blocks and total game ticks at verified clock periods.
- [ ] Run the alternative lane-constrained Mandelbrot variant through HALT. Recheck setup and hold across the complete loop and verify in Java.

### Same program, different register layouts

The original pipelined build used general placement for the flattened circuit. That lost the two-block pitch of the register file and its parallel word buses. The [physical pipeline](crates/nucleation-hdl/examples/mandelbrot/README.md#two-stage-processor-and-register-bank) now keeps all 16 registers, including words the program never touches. Two read planes with 256 storage repeaters occupy 13,386 blocks including decode and local wiring. In the comparison build selected by `--banked`, the general planner routes the rest of the logic and both working RAM bytes.

| 8 × 8 pipelined build | X × Y × Z | Blocks | Game ticks per cycle | Cycles | Game ticks | Rust time | TPS |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Flat registers, local RAM | 151 × 198 × 340 | 298,223 | 306 | 5,972 | 1,827,432 | 798.06 s | 2,290 |
| Dense register file, local RAM | 272 × 188 × 304 | 238,584 | 416 | 5,972 | 2,484,352 | 727.67 s | 3,414 |
| Flat registers, cache and three waits | 178 × 218 × 319 | 359,695 | 320 | 6,188 | 1,980,160 | 942.44 s | 2,101 |

Each local run executes 5,892 instructions including HALT, spends one edge filling the pipeline and discards 80 prefetched instructions. HALT needs no further edge. The cached run adds 216 wait edges. All three draw `04 0e 2e fe 2e 0e 04 00`. Times include Rust simulation, checks and tracing on a shared host. The two harnesses sample different internal probes. Wall time and simulated ticks per second depend on host load.

The dense version saves 59,639 blocks. Its bounding volume grows by 53% and it uses 36% more game ticks at the passing test points. At 344 game ticks per cycle the writeback input to register 7 still had bit 5 high on edge 191. At 416 the expected value of 20 arrived and both copies stored it by edge 192. These measurements establish passing and failing periods for this program. The fastest passing period is open.

The optional aligned layout uses 253,510 blocks for the local program and passed the first 260 clocks at 440 game ticks. The four-product MMIO program reached HALT in 34 clocks with both the dense bank alone at 360 and the additional grouped load paths at 440. The 64 × 64 MMIO program ran in HDL for 849,871 edges, including 28,622 flushes. Its 512 bytes match the original output exactly. Separate routed controller and display replays passed. Timing for the combined 64 × 64 assembly is still open.

## Signed multiplier and 64 × 64 screen

- [x] Generate a reusable signed or unsigned [multiplier](crates/nucleation-hdl/src/hardware/multiplier.rs) with full-width products. Check every byte pair on both physical designs in the Rust block simulator.
- [x] Expose two latched operands and two product bytes through uncached memory accesses. Keep 240 bytes of RAM for existing software and expose 236 when the device is enabled.
- [x] Run the signed exercise from a saved, routed CPU. Compare every register and lamp with the expected value after each clock cycle.
- [x] Measure the effect of the multiplier alone and the optimized program at 32 × 32 and 64 × 64. Verify all six frames against a widened fixed-point calculation.
- [x] Route the display controller and panel separately. Replay actual CPU byte writes, check the row transfers, and compare every lamp after each one. Share the frame, assembly, netlists, schematics and interactive tests in the journal.
- [ ] Connect the CPU, controller and panel through physical buses with measured setup and hold margins. Start with the same four-product ROM writing the first and last rows, then run the 64 × 64 program from a saved world with only the clock as input.

### What the multiplier changes

The [example and commands](crates/nucleation-hdl/examples/mandelbrot/README.md) use the same instruction set for all three programs. The multiplier accepts signed bytes at `0xec` and `0xed`. The next instruction can read either product byte at `0xee` or `0xef`. The optimized program keeps both operands latched after y², so just one store changes the product to xy. It performs 79,777 operand stores, 90,418 product loads and 512 display stores without touching RAM. This explains why adding cache capacity would have no effect on this version.

| 64 × 64 program | ROM words | Instructions including HALT | Wait cycles | Clock edges | Checked Rust HDL time |
| --- | ---: | ---: | ---: | ---: | ---: |
| Software multiply | 220 | 3,349,052 | 50,481 | 3,399,532 | 12.013 s |
| Replace only the multiply routine | 175 | 1,712,913 | 50,481 | 1,763,393 | 9.076 s |
| Keep coordinates in registers and reuse operands | 138 | 821,249 | 0 | 821,248 | 4.692 s |

The median elapsed times cover three release runs per program in rotating order, including instruction, bus, register and result checks. They exclude compilation, circuit construction and physical display replay. The edge counts give factors of 1.93 and 4.14 against software at equal clock periods. Clock periods for the full 64 × 64 designs remain unmeasured. All three images have the same 956 lit pixels. Six fractional bits yield 18 differences from double precision after nine iterations.

### Redstone checks in Rust

| Test | Blocks | Work checked | Game ticks |
| --- | ---: | --- | ---: |
| Signed byte multiplier | 25,512 | 65,536 pairs × 16 lamps | 6,363,778 |
| Unsigned byte multiplier | 27,644 | 65,536 pairs × 16 lamps | 6,380,490 |
| Cached signed test CPU with 8 × 8 output | 222,736 | 33 edges × 376 game ticks, then HALT | 12,408 |
| 64 × 64 controller | 81,584 | 512 byte stores into 64 rows | 65,896 |
| 64 × 64 lamp RAM | 146,266 | 64 row stores × 4,096 lamps | 10,056 |

The two exhaustive sweeps changed one lever at a time in Gray code order. Maximum times to settle were 144 and 140 game ticks respectively. A separate 225-pair signed test changed multiple inputs at once and saw a final lamp change after 156 ticks. The planner estimate of 152 ticks for the signed design does not bound that transition. The complete exercise processor ran at 376 ticks per cycle with an initial sample and 33 further comparisons of 194 state bits and 65 lamps. The 64 × 64 program ran as an HDL circuit. Its display controller and panel ran as separate builds in the block simulator. Cross-device timing and Java behavior are still open.

## Mandelbrot and memory-mapped I/O

- [x] Add a fast cycle-level simulator for arbitrary hierarchical components and test simultaneous register updates.
- [x] Add a reusable, parameterized write-through data cache. Exercise cold fills, conflicts, stalls, write allocation and device bypass in both logic and routed redstone.
- [x] Assemble a byte processor with a 256-word PC range, calls, flags and branches. Execute Mandelbrot using scratch RAM and a packed, memory-mapped lamp display.
- [x] Compare the exact same instruction stream with and without a cache on a full RAM. Distinguish added wait states from measured redstone propagation.
- [x] Verify every register and lamp on the placed processor from a single clock. Measure area, height, period, ticks and elapsed simulation time.
- [x] Increase resolution, assess quantization error against floating point and publish simulator captures in the journal.

The [Mandelbrot example](crates/nucleation-hdl/examples/mandelbrot/) uses a new two-address instruction set. The small image comes from 54 assembly instructions and two scratch bytes. The fixed ROM supplies opcodes, immediates and branch targets. R15 holds the return address. Each store to 0xf0 through 0xf7 replaces one row of independent pixel registers. Every input except the clock is internal to the placed circuit.

### Completed 8 × 8 runs

The Rust block simulator measured the following clocked runs. Timing excludes planning and placement settling and includes per-edge verification and trace capture. Runs shared the host with other experiments and builds. Elapsed time and TPS describe these runs only. Game ticks and block counts are more useful for comparing layouts.

| Layout | X × Y × Z | Blocks | Period in game ticks | Clock edges | Game ticks | Wall time | TPS |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Original, local RAM | 139 × 272 × 301 | 235,237 | 486 | 5,891 | 2,863,026 | 694.17 s | 4,124.4 |
| Timing-driven, local RAM | 160 × 188 × 295 | 242,251 | 380 | 5,891 | 2,238,580 | 867.49 s | 2,580.5 |
| Timing-driven, cache + three waits | 175 × 214 × 337 | 306,503 | 380 | 6,107 | 2,320,660 | 1,125.38 s | 2,062.1 |

The runs processed 8.49, 6.79 and 5.24 program instructions per wall-clock second respectively. The cache cost an average 393.9 game ticks per instruction including stalls. After removing those 216 stalls, every common bit matched the local build across all 5,892 snapshots.

The first build used the earlier planner. Large clocked circuits now try a packed grid first, weight data paths by their depth and fanout, and reserve exits for routing. Across two rising and two falling transitions, all 164 clock contacts in the new local RAM build changed at 40 game ticks. All 226 contacts in the cached build changed at 42. The simulated period of 380 game ticks includes propagation margins. It is a passing test point, with the minimum still unknown.

Both versions reached HALT on the same image, `04 0e 2e fe 2e 0e 04 00`. The direct trace contains 5,892 samples of 164 state bits and 65 lamps. The cached trace has 6,108 samples of 226 state bits and the same lamps. Checks include the initial state and compare the PC, flags, register file, data RAM, screen, and any cache metadata and stall counter. The local and cache schematics also passed the first 32 edges from their reset saves in both Placement and InWorld modes. The new native Rust function `tick::from_schematic_with_volume_limit` accepted a 16-million-cell budget for those files. The existing loader and web bindings retain their eight-million-cell cap.

A separate search compared 26 arithmetic, ROM and cache-control variants in 432 placement attempts, including failed routes. A four-bit carry bypass brought the best cached estimate down to 374 game ticks at 313,839 blocks. This is six ticks faster on paper and adds 7,336 blocks. The example keeps the smaller fully tested design. Shorter Boolean paths and fewer lookup tables did not consistently shorten routed paths.

### When a cache helps

The structural benchmark includes 240 writable bytes, 16 display ports and 16 registers. With three modeled wait cycles per RAM transaction it takes 8,063 edges without caching. The four-line cache services all 652 loads locally, reducing the count to 6,107. Write-through still costs 216 wait edges for 72 stores. All eight screen writes bypass the cache. The small placed builds omit RAM words and registers unreachable through the fixed ROM. Direct local RAM has no extra wait cycles, so this version is both smaller and faster than the cached machine.

The [RAM walk](crates/nucleation-hdl/examples/mandelbrot/ramtest.asm) uses indirect loads and stores. The compiler retains the whole address space. A fill followed by two reads per address produces 240 misses and 240 hits, then 16 device accesses. At three extra RAM wait cycles the cache reduces 6,302 edges to 5,582 in the logic simulator. This is a controlled latency experiment. A future comparison should connect a full physical bank and measure its actual request latency.

### 32 × 32 program and screen

The second program fits in 226 ROM words and performs 11,835 software multiplications. It computes 16-bit products on the eight-bit ALU. One complete run took 847,157 instructions including HALT, 859,807 clock edges with the cache enabled, and 128 device writes. A hardware page counter and a 32 × 32 frame RAM retain the image. A separate physical replay of the 32 line transfers used 38,976 blocks and 2,920 game ticks. All 1,024 lamps were checked after every transfer. A repeater now separates the wide memory readout from the nearby vertical lock wiring.

The component simulator queues the consumers of changed signals and skips unselected mux inputs. One release run of the full checked circuit took 6.34 seconds on this host. The display replay ran separately. The nine-iteration images matched all 64 and 1,024 classifications from double precision at the chosen coordinates. A 16-iteration close-up differed at 29 of 1,024 points, with exact agreement against the widened fixed-point reference. These are finite escape tests.

The release suite passed 142 HDL tests with the tick engine, 33 example tests and 92 HDL tests without the tick engine. Separate release runs exercised the 256-word RAM, all byte pairs on the arithmetic tile, and the large frame. The two full processors ran in a trace harness using the identical netlists and planner output. Native loader and HDL integration tests passed, as did the featureless WebAssembly check.

- [ ] Join the large program, physical memory tiles and 32 × 32 screen into a single routed circuit. Check the complete program from a saved world.
- [ ] Compare a real banked memory with and without the cache at matched clock constraints. Include a working set larger than the cache.
- [ ] Verify clock margins, update order and the final display in vanilla Java.

## Four-register datapath

The [datapath example](crates/nucleation-hdl/examples/datapath/) is a separate CPU benchmark with its own instruction set. Its four registers and ALU are generated from structural BLIF. The example specifies a vertical panel and the three bus words. The planner infers the two regions and the direction of each bus from the indexed signal graph.

- [x] Add an 8-bit CPU benchmark with four writable registers, two independent operand selectors, a separate ALU and decoded writeback. Execute a loop that uses all four registers.
- [x] Preserve repeated logical words and align their physical cells from the external pin order. Place control logic separately. Keep all coordinates and gate placement out of the CPU definition.
- [x] Route two ordered operand bundles and one ordered return bundle through an unobstructed channel. Check lane continuity, spacing, signal direction and that every consumer actually uses its trunk.
- [x] Verify arithmetic, register preservation and branches against an independent model at every physical clock boundary. Report the size and speed cost of structure against the same flat netlist.
- [x] Inspect individual parts and the full loop in the real block viewer. Publish the measured results and remaining geometry work in the journal.

### Procedural hardware

- [x] Generate register, register file, RAM, ROM and ALU hardware from reusable Rust definitions. Give custom components access to the same physical interface.
- [x] Infer the programmable example's full register file from the HDL and use the inferred dimensions to drive a physical loop at two blocks per bit.
- [x] Give the full planner an enabled register cell with local feedback. Compare placement objectives under the same programs and control settings.
- [x] Drive a writable lamp panel from continuous memory outputs. Keep pixel placement in the example.
- [x] Connect the procedural register file to surrounding instruction logic and drive the write pulse and address buses from the logic.
- [ ] Generalize this connection to additional procedural regions. Respect the write pulse's setup and hold window, preserve D and Q probes, and repeat the full processor checks including Java.
- [ ] Partition large memories into banks. Report random access delay, space and control cost for matched capacities.

#### Reusing a circuit

The [hardware module](crates/nucleation-hdl/src/hardware/mod.rs) is available through `nucleation_hdl` or `nucleation::hdl` with the HDL feature. Each builder returns a `Hardware` pairing a structural `Component` with a generator for physical blocks. Use `Component::instance` for structural composition, `blif()` for export and `tile()` for the procedural layout. Structural instances flatten into logic for general placement. A tile keeps its internal layout when placed with `Tile::place`. The latter translates contacts, net labels and comparator state, checking for collisions before any changes. Use `Hardware::new` for an original generator or `map_tile` to decorate an existing one.

```rust
use nucleation_hdl::{Alu, HdlError, Memory};

fn build() -> Result<(), HdlError> {
    let ram = Memory::ram()
        .word_width(8)
        .depth(256)
        .read_ports(1)
        .write_ports(1)
        .build()?;
    let circuit = ram.tile()?;
    assert_eq!(circuit.inputs["write_addr"].len(), 8);

    let _register = Memory::register().word_width(16).build()?;
    let _rom = Memory::rom([4, 13, 17, 89, 216, 98, 163, 224]).build()?;
    let alu = Alu::new().word_width(8).build()?;
    let datapath = Memory::register_file().build_with(alu, &["a", "b"], "y")?;
    let layout = datapath.tile()?;
    assert_eq!(layout.outputs["op_y"].len(), 8);
    Ok(())
}
```

The [custom inverter test](crates/nucleation-hdl/tests/hardware.rs) defines an independent physical implementation and connects it to the write input of a register. Successive edges complement all three bits.

The [memory builder](crates/nucleation-hdl/src/hardware/memory.rs) uses little-endian signals. Depth one omits address inputs. Unused binary addresses read as zero and ignore writes. The structural definition supports multiple writers with highest-index priority. The physical array accepts one writer, or none for ROM, up to 256 words of up to 64 bits, and one or two read addresses or parallel outputs. A physical request outside those limits returns an error. ROM contents are fixed at generation time. Writable arrays start at zero.

[`Memory::infer`](crates/nucleation-hdl/src/hardware/infer.rs) checks truth tables for write decoding, feedback and binary reads. It returns the original signal bindings, word order and register bits. Tests rename the processor signals and permute LUT inputs. The matcher skips nonzero initial state, additional loads on internal storage and structures it cannot identify safely. It recognizes memories inside larger designs without replacing their other logic.

#### Local layouts and timing

| Procedural device | X × Y × Z | Volume | Non-air |
| --- | --- | ---: | ---: |
| 8-bit register | 7 × 31 × 9 | 1,953 | 316 |
| 8-word byte ROM | 37 × 25 × 13 | 12,025 | 1,640 |
| 256-word byte RAM | 1,029 × 31 × 41 | 1,307,859 | 175,690 |
| 4 × 8, two reads | 21 × 31 × 26 | 16,926 | 2,842 |
| 8-bit ALU | 25 × 18 × 14 | 6,300 | 1,578 |
| Connected 8-bit loop | 57 × 31 × 26 | 45,942 | 6,164 |
| 4 × 16, two reads | 30 × 47 × 26 | 36,660 | 6,250 |
| 16-bit ALU | 25 × 34 × 14 | 11,900 | 3,124 |
| Connected 16-bit loop | 66 × 47 × 26 | 80,652 | 13,150 |

The 8-bit file and ALU occupy 84.4% and 85.7% less volume than the earlier locally wired regions below. The standalone measurements include local control inputs. The earlier CPU regions also perform literal selection and expose additional probes. Each loop row measures the complete connected geometry including both read buses and the write return. Its instruction controls are external.

One write decoder unlocks both copies of a selected word for a finite pulse. Each read port gates its own copy onto a shared line. Apply new data, address and enable at least `4 + 2 × ceil(address_bits / 2)` game ticks before the rising edge and hold for `22 + 2 × ceil(max(0, width − 8) / 6)` afterwards. Allow at least 12 ticks per phase and meet both margins. These are Rust simulation margins. Moving inputs immediately at an edge can overwrite the wrong word. A 256-word test wrote distinct bytes to every address, cleared the input and read back in reverse. An 8 × 8 [lamp panel](crates/nucleation-hdl/examples/pixel_columns.rs) uses `parallel_outputs()` to remove read decoders altogether. Every column write was checked against all 64 lamps.

The [ALU](crates/nucleation-hdl/src/hardware/arithmetic.rs) masks A on copy and complements B on subtract. Subtraction seeds carry with one. A single parity strip feeds the result and the decision between generating, cancelling and passing carry. The two strength lines travel up glass steps and refresh after groups of five bits. Logic mode masks the carry on every result. All 131,072 byte pairs for addition and subtraction passed in the physical simulator. An additional 20,480 mixed-control cases covered widths 1 through 17, 31, 32 and 64.

The [word loop](crates/nucleation-hdl/examples/word_loop.rs) takes the bank identified in the switch CPU, attaches a new ALU and drives only control levers. The first ten transactions create one, form five and accumulate 5, 10, 15, 20. Another 164 transactions stress all eight control masks. The test checks both operands and the result on every transaction and reads back all words at the end. Sweeping even periods from 44 through 116 with the clock high for 28 game ticks gave continuous passing ranges starting at 88 and 94 ticks for 8 and 16 bits respectively. These are externally sequenced data paths. The complete processor still uses the general lane planner.

#### Complete programmable CPU

The planner recognizes a private `D = enable ? new : Q` selector and its inverted form. The combined cell retains edge-triggered master and slave locks, local feedback and both probes. Shared selectors and explicit bus cuts remain separate. On unconstrained panels the planner tries the combined cell first. Lane placement keeps the previous first-fit order and compares both implementations for scored objectives. This matters because a smaller cell can lengthen the critical route. Forcing local feedback in the 16-bit fixed prefix build moved it to six-block pitch and it failed the previous sweep through 241 ticks.

| 8-bit switches | Blocks | Volume | Local enables | Product | Prefix | Wrap | Period passing all three |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| First fit | 38,770 | 389,348 | 0 | 124 | 126 | 132 | 132 |
| Speed | 40,324 | 509,600 | 0 | 118 | 110 | 122 | 122 |
| Volume | 38,226 | 378,632 | 35 | 128 | 146 | 136 | 146 |

Columns for the three programs give the start of the observed final passing interval in game ticks. For speed and volume, each scan covered every integer period from 12 ticks before through 24 ticks after the latest observed signal change on a long trace. Each transition was rechecked from fresh placements. The [CPU benchmark](crates/nucleation-hdl/examples/datapath/README.md) accepts `--optimize first|speed|volume|blocks`. These are selectable layouts. The speed result uses the separate feedback path. It costs 30.9% more volume for a 7.6% shorter period than first fit. At 16 bits the programmable volume objective reduced the block count from 65,072 to 62,418 and the volume from 717,220 to 713,440. The planner's estimates include margin.

### Register bank and ALU density

- [x] Measure the two regions in the programmable multiplier at `45a27cd1`. Check the behavior of dual-read storage and carry-cancel ALUs in the [Logical Redstone Archive](https://github.com/mattbatwings/Logical-Redstone-Archive/tree/5114070d9463382dfa42349f63704caf83e13595) with the Rust tick simulator. Only the measurements and design principles carry over.
- [x] Infer enabled words and independent read ports from feedback and selector logic. Compare local gating onto shared lines with direct selection. Check simultaneous reads and same-address updates. Retain D and Q probes for the planner's enabled cells.
- [x] Try a repeated arithmetic slice that shares parity between result and carry decisions. Check signal strengths, isolation and timing across slice boundaries. Measure complete wired loops.
- [ ] Repeat the CPU program and clock comparison with identical instruction interfaces after bringing the local layouts into the full machine.

#### Measured space

Dimensions are the smallest enclosing X × Y × Z box in blocks. Volume counts every position inside it. The core includes the physical cells, their supports, clock trim and contacts. The local wiring rows add each unique wire, repeater and support on data nets driven within the region, excluding the three inter-region buses. Clock distribution, external control nets, program inputs and the display are outside this accounting. The two regions can overlap in space, so their volumes do not add. The archive boxes include the entire standalone device with controls and indicators. This favors the generated core in comparisons.

| Dual-read bank | Writable bits | Dimensions | Volume | Blocks counted | Volume per writable bit |
| --- | ---: | --- | ---: | ---: | ---: |
| Nucleation 4 × 8 core | 32 | 55 × 30 × 43 | 70,950 | 5,344 | 2,217.2 |
| With local data wiring | 32 | 55 × 38 × 52 | 108,680 | 11,036 | 3,396.3 |
| [mattbatwings REGISTERFILE001](https://github.com/mattbatwings/Logical-Redstone-Archive/tree/5114070d9463382dfa42349f63704caf83e13595/Archive/REGISTERFILE_register-files/REGISTERFILE001_16x_8_bit_Register_File_Dual-read) | 120 | 19 × 32 × 37 | 22,496 | 9,388 | 187.5 |

| ALU | Width | Dimensions | Volume | Blocks counted |
| --- | ---: | --- | ---: | ---: |
| Nucleation core | 8 | 55 × 30 × 19 | 31,350 | 1,926 |
| With local data wiring | 8 | 55 × 32 × 25 | 44,000 | 3,664 |
| [mattbatwings ALU001](https://github.com/mattbatwings/Logical-Redstone-Archive/tree/5114070d9463382dfa42349f63704caf83e13595/Archive/ALU_alus/ALU001_8_bit_ALU_CCA-based) | 8 | 33 × 21 × 22 | 15,246 | 2,252 |
| [Flyingdean ALU003](https://github.com/mattbatwings/Logical-Redstone-Archive/tree/5114070d9463382dfa42349f63704caf83e13595/Archive/ALU_alus/ALU003_small_4rt_alu) | 8 | 12 × 19 × 11 | 2,508 | 1,059 |
| Nucleation core | 16 | 55 × 62 × 19 | 64,790 | 4,032 |
| With local data wiring | 16 | 55 × 64 × 25 | 88,000 | 7,700 |
| [creeperdoesredstone ALU002](https://github.com/mattbatwings/Logical-Redstone-Archive/tree/5114070d9463382dfa42349f63704caf83e13595/Archive/ALU_alus/ALU002_16-Bit_Arithmetic_Logic_Unit) | 16 | 34 × 40 × 13 | 17,680 | 4,314 |

To reproduce the core measurement, build the product example with `--switches` and use `PlanReport::sites` groups 0 and 1. Take the union of the site boxes before counting positions. To count material, tag blocks by emitting cell and routed signal, include contacts at the timing arcs, probes and register inputs with the support below each, then deduplicate by position. Shared carry taps need that last step. The instrumented 8-bit builds matched the saved fixed and programmable layouts at every occupied coordinate and block type. The fixed version uses the same core counts in smaller boxes of 55 × 30 × 34 and 55 × 30 × 16. Placement alone makes a measurable difference.

#### Why the register bank spreads out

Our two side-locked repeaters per bit form a master and slave in series. The 32 flip-flops use 1,984 blocks. A further 1,344 blocks select between writeback and feedback. Two read trees use 2,016 blocks, three selectors per output bit per port. Together the 80 selectors consume 63% of the core. Of the 5,692 local wiring blocks, 3,432 carry Q, 1,460 feed D and 800 connect the read stages. Shortening the connections to storage has the greatest potential.

[LiBRoK’s REGISTER004](https://github.com/mattbatwings/Logical-Redstone-Archive/tree/5114070d9463382dfa42349f63704caf83e13595/Archive/REGISTER_registers/REGISTER004_8-bit_register_with_dual_read) writes two copies of each bit together. Each read enable gates one copy through subtract comparators. Walking a single one across the byte after clearing the input passed both individual ports and simultaneous reads. The addressed file also has paired storage. Its 16 addresses include a fixed zero. For all 120 writable bits the two held repeaters rose on the same game tick. We wrote distinct values to all fifteen words, attempted to overwrite zero, cleared the input and changed both read addresses together. All 256 ordered address pairs produced the expected outputs and left the stored state unchanged. These observations establish parallel storage and independent reads. A CPU replacement also has to preserve the old value through the sampling edge.

For comparison, [REGISTERFILE002](https://github.com/mattbatwings/Logical-Redstone-Archive/tree/5114070d9463382dfa42349f63704caf83e13595/Archive/REGISTERFILE_register-files/REGISTERFILE002_8x_8-bit_Register_File) has one read port, 64 stored bits and 64 held repeaters in 20 × 29 × 10 positions, or 90.6 positions per bit. In both banks, storage repeaters sit two blocks apart vertically and the nearest word centers are two blocks apart horizontally within each sub-bank. [REGISTER002](https://github.com/mattbatwings/Logical-Redstone-Archive/tree/5114070d9463382dfa42349f63704caf83e13595/Archive/REGISTER_registers/REGISTER002_Tristate_Register) demonstrates a trade-off with level-sensitive writes. Its output went low during a write even with all inputs high. We must check overlapping reads and writes before substituting a smaller storage cell.

Per writable bit the core uses 2.13× as many blocks and occupies 11.83× as much space as REGISTERFILE001. Shrinking the bit pitch from four to two with the same horizontal footprint would give 55 × 16 × 43, still 6.31× the volume per bit. Even the union of the 112 existing cell boxes covers 12,320 positions, or 385 per bit, 2.05× the complete file's figure. These are space budgets. Wires already run between the cells, and tighter arrangements need new routing.

A candidate transformation decodes each read address once and enables one word onto each bus. The write enable selects which word captures a new value. Against the generated BLIF, a one-bit model matched both reads and all four next-state bits for all 2,560 combinations of stored values, two addresses, write destination including hold, and input bit. This checks Boolean behavior only.

#### Why the ALUs differ

Our 58 cells include the operand gates for move and literal loads, sum parity, subtraction sense, generate, propagate, carry taps and result gates. The carry towers already share wiring in groups of three. The other functions still connect across separate sites. The union of these boxes covers 4,312 positions, 1.72× the entire compact ALU. Our core spreads 326 fewer blocks across 2.06× the volume of ALU001. The gap to ALU003 is 12.50×. The operation sets and control interfaces differ.

ALU001 accepts 11 operation choices. ALU003 exposes six controls directly and uses calibrated container signals. Emptying the references to one group of subtract comparators in memory broke 254 of 256 subtraction cases while addition, XOR and AND still passed. It uses 100 comparators and 276 dust, compared with 97 and 754 in ALU001. Every comparator in the two designs has a same-facing neighbor two blocks above or below. The compact unit spends much less wiring on a similar number of comparators.

Both ALUs passed all 65,536 addition pairs in the Rust simulator, including carry on ALU003. Separate checks passed 6,446 cases across the 11 ALU001 choices and 19,924 across 32 unshifted masks and two unary shifts on ALU003. With addition selected, toggling one input from zero to one against `2^k − 1` raised bit k after 18 and 8 game ticks respectively for every k from 0 to 7, in either operand order. Changing the controls took up to 28 and 14 game ticks for the byte to rise. These are observed output transitions. Safe clock periods and Java behavior remain unverified.

For our ALU, let P be the XOR of the operands after move and literal selection. For ADD, equal operands decide the next carry. For SUB, unequal operands decide the next borrow. In both cases the deciding value is B. This gives a way to use one parity signal twice.

```text
C[0] = 0
decide[i] = arithmetic AND (P[i] == subtract)
C[i+1] = if decide[i] then B[i] else C[i]
result[i] = P[i] XOR C[i]
```

The identity matched the 8-bit switch BLIF for all 4,194,304 combinations of eight opcodes, eight low instruction fields and two independent input bytes. That includes the writeback value on instructions with writes disabled. A physical implementation must measure the cost of distributing the mode signals and sharing parity.

### Register reads and instruction fetch

- [x] Shorten register selector control paths and programmable fetch. Recover the volume spent on the earlier clock reduction. Keep four registers, two read buses, one feedback bus and 64 independent switches.
- [x] Check every program switch, trace the read path by game tick, sweep every previously tested period and reload the same saved files at the shorter periods.
- [ ] Investigate the late writeback and D transitions on long borrows. Check local sampling margins and Java behavior before treating any measured period as a general operating limit.

The structured example now uses `plan_lanes_rear(text, name, layout, lanes, options)`. All non-clock primary inputs go on a second face at a depth inferred from the placement. Clock and lamps remain at the front. The original `plan_lanes` keeps the single panel. The two versions of the example compile the same BLIF as before. They supply no internal coordinates.

The earlier design routed all 64 program inputs past the bank to the control cluster. Moving the decoder to the front shortened those wires but lengthened the paths to the register reads. Putting the levers behind the control cluster keeps the address logic near its loads. For this arrangement the planner penalizes scalar gates extending beyond the YZ footprint of the pins and word slots. The router limits wires to the space between panels and gives preference to earlier branch points when distributing signals. The clock tree still balances the local taps.

A register read still has two selector stages. A solid block now drives a repeater and an inverse torch in parallel. The two inward-facing subtract comparators feed a short output strip. Select delay fell from six to four game ticks. Data delay stays at four. These figures exclude the connecting wires.

The planner also recognizes a four-way selector whose two child selectors share a control, take their data from primary inputs and have no other consumers. The children occupy two levels. The parent chooses between their results. Both intermediate probes remain readable. Requested buses, explicit groups, indexed children and shared outputs remain separate. This turns the switch program store's 56 selectors into sixteen four-way cells and eight final two-way cells. In the isolated four-way cell the data and low address settle within six game ticks and the high address within eight on single-input changes. Tests cover weak and strong inputs, all orientations, both levels and every single-input transition.

#### Measurements against `6a2249d4`

All times below are game ticks after the external rising clock edge. Fetch is the latest change on any instruction bit. Read is the latest change across both operand buses including their ends. Each is a maximum across the program at 600 ticks per cycle. Period is the start of the final passing interval in the clock sweep. The final column is the default planner estimate, which retains margin.

| Bits | ROM | Program | Fetch before → after | Read before → after | Period before → after | New default |
| ---: | --- | --- | ---: | ---: | ---: | ---: |
| 8 | fixed | product | 50 → 50 | 78 → 76 | 130 → 128 | 166 |
| 8 | fixed | prefix | 46 → 46 | 84 → 82 | 144 → 142 | 168 |
| 8 | switches | product | 64 → 52 | 100 → 80 | 136 → 124 | 160 |
| 8 | switches | prefix | 64 → 52 | 98 → 80 | 144 → 126 | 160 |
| 8 | switches | wrap | 62 → 50 | 104 → 82 | 150 → 132 | 160 |
| 16 | fixed | product | 54 → 54 | 94 → 92 | 142 → 140 | 202 |
| 16 | fixed | prefix | 56 → 56 | 92 → 90 | 170 → 168 | 202 |
| 16 | switches | product | 58 → 50 | 86 → 74 | 166 → 122 | 182 |
| 16 | switches | prefix | 56 → 50 | 84 → 72 | 162 → 154 | 182 |
| 16 | switches | wrap | 58 → 46 | 106 → 74 | 166 → 152 | 182 |

All ten programs and layouts improved. On the programmable builds all three programs passed at 132 ticks for 8 bits and 154 for 16 bits. The fixed prefix tasks took longer on their separately synthesized machines. The same 2,194 image-period combinations as the previous sweep were simulated from settled checkpoints. Every image had one continuous passing interval through the upper endpoint listed in [the earlier sweep](#period-sweeps). Fresh placements reproduced all 20 boundary outcomes. These tests sample external clock boundaries. In the measured bit-zero read trace the bus briefly pulses during the third instruction. Boundary checks alone cannot exclude those pulses.

| Product build | Dimensions before → after | Volume before → after | Blocks before → after | Rust planning ms before → after |
| --- | --- | ---: | ---: | ---: |
| 8 fixed | 106 × 44 × 76 → 106 × 44 × 76 | 354,464 → 354,464 | 32,393 → 32,037 | 63.00 → 61.34 |
| 8 switches | 109 × 52 × 106 → 109 × 38 × 94 | 600,808 → 389,348 | 48,692 → 38,770 | 184.46 → 36.38 |
| 16 fixed | 106 × 70 × 88 → 106 × 70 × 88 | 652,960 → 652,960 | 57,869 → 57,193 | 145.89 → 149.88 |
| 16 switches | 118 × 80 × 97 → 109 × 70 × 94 | 915,680 → 717,220 | 76,544 → 65,072 | 194.13 → 42.80 |

The programmable layouts shed 35.2% and 21.7% of enclosing volume. Non-air counts fell by 20.4% and 15.0%. Both are smaller than before the carry work. The Rust figures are the medians of seven interleaved release builds after one warm-up per case with `product --compile-only`, LTO off, excluding simulation and file I/O. The 16-bit fixed case took about four milliseconds longer. The programmable examples found routes in the first attempt.

At widths 8 through 16 all 45 program runs passed at the estimated periods and again at 600. Of 27 distinct layouts, 26 used four-block spacing. The 12-bit fixed multiplier used six. A rotating one-hot instruction checked each of the 64 program levers in the physical CPU. Ten saved images passed both load modes in each format at 600 and again at the measured periods above. These 80 reloads covered 567,648 ticks after startup. All measurements used the Rust simulator. Vanilla Java validation is still open.

### Clock period

- [x] Characterize the register, selector and carry paths independently. Compare the routed CPU with the previous four-block layout at `ff4ea9c8`.
- [x] Infer short parallel carry chains from truth tables. Keep the CPU example free of block coordinates. Use the same network for add and subtract.
- [x] Test every byte pair for ADD and SUB, the physical tower across all input masks, both vertical orders, complete programs, and reloads.
- [x] Shorten the decode and read paths, especially the programmable ROM. Compare carry grouping, register placement and bus length at the same clock budget. Recover the extra switch-build volume.
- [ ] Measure setup and hold around local clock taps, stress adjacent transactions and check representative physical circuits in Java.

#### What the adders and registers teach us

The [carry-cancel explanation](https://forum.openredstone.org/post-33045.html) suggests a useful formulation. Scan down from a bit toward the least significant end. The first equal operand pair decides its incoming carry. A pair of ones sets it, zeros clear it and unequal bits pass the decision through. If every pair is unequal, use the incoming seed. Two strength signals can encode which decision is closer. This lets comparators evaluate multiple carries concurrently.

We surveyed seven binary carry-cancel adders and four registers from the [Logical Redstone Archive](https://github.com/mattbatwings/Logical-Redstone-Archive/tree/5114070d9463382dfa42349f63704caf83e13595). Among adder comparators with a vertically aligned neighbor of the same type and facing, 413 of 414 had a nearest neighbor two layers away. The repeaters gave 144 of 144. In the registers, 295 of 300 repeaters were on minimum delay and 48 had a diode facing a locking side. These are geometry counts. They cannot establish what each device stores or how the archive circuits are clocked. The planner uses original geometry and imports no archive components.

The structured planner uses two repeater-lock D latches per bit. With CLK low, the master tracks D and the slave holds Q. On the rising edge the master locks before the slave opens. Disabled writes feed Q back through a selector. Moving the slave lock next to its inverse-clock torch and letting the slave power a solid output block removed a buffer. Q now changes six game ticks after the balanced local tap, down from eight. The two-comparator selector also drives solid blocks directly. Its data and select delays fell from six and ten game ticks to four and six. The separate PLA layout retains its original register.

#### Carry and borrow construction

For operand bit i let `X = A XOR SUB`, `G = arith AND X AND B`, `P = X XOR B`. Start with `C[0] = 0` and use `C[i+1] = G OR (P AND C[i])`. An arithmetic result bit is `A XOR B XOR C[i]`. With SUB set, A=0 and B=1 generate a borrow, A=1 and B=0 kill it and equal inputs propagate it. Only the carry logic complements A. For other operations G stays low, so all carries stay low. Bit zero needs only G. The high bit needs no outgoing carry. At eight bits this leaves six repeated stages, at sixteen it leaves fourteen.

The planner recognizes the three-input truth table in any permutation. On ascending four-block rows in one word, adjacent stages can share two one-way glass staircases. A required bus crossing, gap, reversal or change of word stops sharing. Every tap has its own comparator and full-strength output. Timing follows every relevant G, P and seed path into a tap. The planner reports each group in `PlanReport::carry_stacks`.

For local levels j = 0, 1, 2 the two rising lines and subtract comparator obey

```text
set[j]    = max(0, set[j-1] - 4, 14 * G[j])
cancel[j] = max(0, cancel[j-1] - 4, 13 * (1 - P[j]))
rear[j]   = max(set[j], seed * [11, 9, 5][j])
out[j]    = rear[j] > cancel[j]
```

Both lines start at zero. A new generate wins even when P is low. A local cancel beats an older generate. Otherwise the strongest older decision wins. The seed enters the first glass step from the side. It survives all three levels and loses a tie with an earlier cancel. An output repeater restores a true result to 15. Every three stages the planner starts fresh from a routed Boolean output. The 8-bit ALU uses groups of 3 and 3. The 16-bit ALU uses 3, 3, 3, 3 and 2.

A physical test checked rear, side and restored outputs at all three taps after six game ticks for all 128 input masks, complementary transitions, two drive strengths and eight orientations. Separate tests covered all 256 three-input truth tables and both panel orders. The generated switch BLIF also matched wrapping integer addition and subtraction on all 131,072 byte cases.

#### Period sweeps

Every value below is in game ticks per CPU cycle. Each row uses the same program and period range for both versions. We scanned every integer from two through the right endpoint, 2,194 combinations per version. The old and new columns give the start of the final uninterrupted passing interval in that scan. The default column is the new structured planner estimate. It includes margin and can be overridden with `--period`.

| Bits | ROM | Program | Old | New | Reduction | Tested through | Default |
| ---: | --- | --- | ---: | ---: | ---: | ---: | ---: |
| 8 | fixed | product | 168 | 130 | 22.6% | 173 | 172 |
| 8 | fixed | prefix | 174 | 144 | 17.2% | 179 | 174 |
| 8 | switches | product | 174 | 136 | 21.8% | 179 | 192 |
| 8 | switches | prefix | 178 | 144 | 19.1% | 183 | 192 |
| 8 | switches | wrap | 186 | 150 | 19.4% | 191 | 192 |
| 16 | fixed | product | 248 | 142 | 42.7% | 253 | 208 |
| 16 | fixed | prefix | 236 | 170 | 28.0% | 241 | 208 |
| 16 | switches | product | 256 | 166 | 35.2% | 261 | 210 |
| 16 | switches | prefix | 256 | 162 | 36.7% | 261 | 210 |
| 16 | switches | wrap | 278 | 166 | 40.3% | 283 | 210 |

Each Rust simulation restored a settled checkpoint, ran the program with the high phase rounded down to half the period and checked an extra cycle after HALT. We repeated both sides of each observed change from a fresh placement. The new 8-bit switch prefix passed at 136–137, failed at 138–143 and passed at 144–183. The previous 16-bit product had earlier passing windows at 232–235 and 240–243 for fixed ROM and 248–251 for switches. Short isolated passes can conceal timing problems.

The checks sample register D and Q, control, buses and lamps at external clock boundaries. A D mismatch can precede arrival of the local sampling edge. A successful run can miss an internal glitch. These are program-specific Rust results. Safe timing on arbitrary programs and Java behavior remain open.

On the fixed 16-bit product, the latest writeback transition moved from tick 230 to 130 and the last D transition from 248 to 142. On the new switch wraparound test at that width the clock reaches the local taps at tick 20, Q changes by 26, the read buses by 90 and 106, writeback by 154 and D by 166. These are maxima across edges. Both the logic and physical routing changed between versions.

| Product build | New X × Y × Z | Volume before → after | Non-air before → after |
| --- | --- | ---: | ---: |
| 8 fixed | 106 × 44 × 76 | 389,312 → 354,464 | 32,287 → 32,393 |
| 8 switches | 109 × 52 × 106 | 488,014 → 600,808 | 46,128 → 48,692 |
| 16 fixed | 106 × 70 × 88 | 666,400 → 652,960 | 60,823 → 57,869 |
| 16 switches | 118 × 80 × 97 | 885,856 → 915,680 | 78,444 → 76,544 |

At each width from 8 through 16 we ran both loops with fixed and programmable ROM and the wraparound program with switches. All 45 passed at the default periods and again at 600. Of the 27 distinct layouts, only the fixed 12-bit product used six-block spacing. The rest used four. Ten saved images at widths 8 and 16 passed 40 reload runs across both formats and both loading modes at 600 ticks per cycle, covering 460,800 game ticks after startup.

### Vertical density

- [x] Try shorter panel spacing in the general lane planner. Keep the original logical inputs, fanout order, horizontal bus gaps and interface words. Test both vertical orders, independent ramps, the tight three-bus channel and a gate that requires the original clearance.
- [x] Compare block counts, height, enclosing volume, planning time and clock samples against the previous packed layout. Reload all ten saved images.

The table compares the nine-block layout at `fb3202d3` with the four-block layout at `6ab26504` on the same multiplication netlists. Dimensions are X × Y × Z including air. The middle number is the full height.

| Width and storage | Dimensions before → after | Volume before → after | Reduction | Non-air blocks before → after | Planning time in ms before → after |
| --- | --- | --- | ---: | ---: | ---: |
| 8, fixed | 94 × 74 × 76 → 112 × 44 × 79 | 528,656 → 389,312 | 26.4% | 27,757 → 32,287 | 24.21 → 65.03 |
| 8, switches | 88 × 83 × 88 → 103 × 46 × 103 | 642,752 → 488,014 | 24.1% | 40,362 → 46,128 | 54.29 → 66.35 |
| 16, fixed | 94 × 146 × 76 → 112 × 70 × 85 | 1,043,024 → 666,400 | 36.1% | 49,085 → 60,823 | 59.98 → 130.80 |
| 16, switches | 103 × 152 × 94 → 124 × 76 × 94 | 1,471,664 → 885,856 | 39.8% | 65,248 → 78,444 | 99.93 → 269.38 |

The eight-bit bus stack alone occupies 30 layers including supports, down from 65. The sixteen-bit stack takes 62 layers, down from 137. The planner trades more horizontal routing room for height. Non-air block counts grew by 14–24%. Planning times are medians of seven interleaved Rust release runs per case after a warm-up, LTO disabled, using `product --compile-only`. The first feasible result took one, two, three and four attempts respectively.

`plan_lanes` tries four, six and nine blocks between adjacent panel rows. The first two pitches use a two-block rise over three horizontal steps. The shorter ramp has a flat step at the low end, and the search rejects ramps that would obstruct the diagonal link below. Glass isolates routed dust above a torch. The router disallows a descending step from that glass. A flatter three-input minterm settles in four game ticks, down from six. It passed all 65,536 combinations of input vectors, literal polarities, orientations and input strengths across three independently driven copies.

At 600 game ticks per cycle, the Rust simulator passed all 45 runs across widths 8 through 16. Each width used the fixed and switch versions of the multiplication and XOR loops, plus the switch wraparound test. The three switch programs share one layout. Of 27 distinct layouts, 21 used four-block spacing. The switch builds at widths 10, 12, 13, 14 and 15 and the fixed 15-bit multiplier needed six. A separate 12-input test checked all 4,096 bus combinations at four-block spacing.

The fastest passing multiplication samples remained 192 game ticks per cycle at 8 bits and 288 at 16 bits for both program stores. The next samples of 160 and 224 failed. These results use the same period sweep as the original four-register measurements below. Reloading ten images from both formats in both modes passed all 40 runs, including a clock pulse after HALT, for 460,800 game ticks after initialization. These checks sample cycle boundaries in Rust. They leave Java behavior, intermediate glitches and safe periods for other programs open.

### Packing the data loop

The original four-register layout at `62dd54e5` and the packed layout at `6c133a0e` use identical input BLIF and panel pins. Each pair below is **previous → packed**. Volume counts all positions in the bounding box, including air.

| Width and program storage | Blocks | Bounding volume | Rust planning, ms | Game ticks per cycle |
| --- | ---: | ---: | ---: | ---: |
| 8, fixed | 44,559 → 27,757 | 1,229,360 → 528,656 | 23.24 → 24.29 | 192 → 192 |
| 8, switches | 69,684 → 40,362 | 1,811,726 → 642,752 | 91.95 → 53.93 | 256 → 192 |
| 16, fixed | 80,591 → 49,085 | 2,124,740 → 1,043,024 | 50.55 → 59.43 | 288 → 288 |
| 16, switches | 110,138 → 65,248 | 2,814,014 → 1,471,664 | 118.66 → 97.44 | 352 → 288 |

The earlier packed 8-bit fixed CPU measured 94 × 74 × 76. At each bit the three bus wires were at X = 28, 30 and 32. The gap at the middle of the channel fell from 23 air blocks to one. The wires and their supports each leave one clear position across the entire seven-position straight run. The two outer wires bend by one block outside the span to join the routing lattice. The router counts those extra steps when placing repeaters. A separate 12-lever circuit verified all 4,096 read and return combinations, including every dust and repeater position in both directions. The general planner packs groups of at most three bus words. Gaps between groups can be larger.

Most of the block savings came from outside the crossing itself, which shed 1,152 of the 16,802 saved blocks. A new truth-table matcher maps a two-input selector to a single pair of complementary subtractors with isolated outputs. It works with all six input permutations. The CPU uses 80 selectors just in the 8-bit register bank and its two read ports. Rows accommodate the widest gate that can occupy them. The planner orders tracks by fanout and tries moving one routing track toward the control logic before it widens the gate grid. Increasing the first search budget avoided repeating some expensive routes with separate heading states.

Rust times are medians of seven interleaved release-mode samples per image and planner after one warm-up, with LTO off. They cover `product --compile-only`, excluding simulation and file I/O. Both fixed programs took longer to plan. Both programmable machines took less time. Clock results use the same descending sweep as the earlier comparison. At both widths the fixed and programmable machines passed the same fastest tested period. The 8-bit machines failed at 160 game ticks and the 16-bit machines failed at 224. The reference model checks cycle boundaries. A safe period for all programs and Java behavior remain unverified.

The first saved 8-bit fixed image diverged on cycle one. Six powered comparators lost their stored analog output on export. `verify::bake` now captures nonzero strengths in `Build::comparator_outputs` and `UniversalSchematic::from_hdl` emits them as block entity `OutputSignal` values. A regression checks partial strength immediately upon reload and clears stale output on a second bake. All 40 reimports passed after the fix across 10 images, two formats and two load modes at 600 game ticks per cycle. The borrow and carry program also passed in the block simulator at every width from 8 to 16.

### What the archive suggests

The one-block horizontal gap was the owner's suggestion. An independent geometry survey of the [Logical Redstone Archive](https://github.com/mattbatwings/Logical-Redstone-Archive/tree/5114070d9463382dfa42349f63704caf83e13595) examined 56 Java schematics from 53 posts across 12 wiring, memory and arithmetic channels. Entries marked broken were excluded. Only aggregate measurements were retained. All geometry and logic in the planner were designed independently.

For straight horizontal dust lines of at least four positions, we counted the nearest parallel line overlapping at least four positions directly above or below. The vertical center spacing was two blocks for 2,363 of 2,403 eligible lines, including 238 of 259 outside the six memory files. Two was the majority in 23 of 24 eligible files. In a separate same-height horizontal comparison, two-block spacing was the majority in only 6 of 15 files. Outside the memory group, full glass supported 52.7% of dust with a step neighbor and 1.6% of dust without one. These are physical correlations. Adjacent blocks do not establish electrical connectivity.

### First four-register measurements on the multiplication loop

For each row the flat and structured planners received identical BLIF and pins. The structured planner added the three bus constraints. Each pair below is **flat → structured**. Volume counts all positions in the bounding box, including air.

| Width and program storage | Non-air blocks | Bounding volume | Rust planning, ms | Game ticks per cycle |
| --- | ---: | ---: | ---: | ---: |
| 8, fixed | 50,187 → 44,559 | 2,031,632 → 1,229,360 | 309.9 → 23.7 | 224 → 192 |
| 8, switches | 71,514 → 69,684 | 3,397,328 → 1,811,726 | 833.2 → 91.8 | 256 → 256 |
| 16, fixed | 108,425 → 80,591 | 6,788,795 → 2,124,740 | 1,438.2 → 51.3 | 416 → 288 |
| 16, switches | 111,164 → 110,138 | 3,989,804 → 2,814,014 | 1,713.5 → 119.5 | 416 → 352 |

Rust time is the median of five release-mode `product --compile-only` runs after one warm-up per case, alternating planner order with LTO disabled. It covers BLIF parsing through routing. The final column measures the fastest sampled period that completed the 20-cycle product test including a hold after HALT. Starting at 600 game ticks, test 288, 256, 224, 192, 160 and 128 at 8 bits, or 544, 480, 416, 352, 288 and 224 at 16 bits. Stop at the first failure. These samples give no general minimum safe period.

The first 8-bit fixed build was 127 × 80 × 121. Eight yellow lanes carry A, eight orange lanes carry B and eight magenta lanes return the result. Each crosses a 30-block span. The geometry test checks both 8-bit layouts for aligned register columns, ALU separation and stray blocks in the channel interior. The router requires each consumer to pass through the reserved run before fanout. A separate regression reverses the panel order.

In the Rust block simulator, product emitted 5, 10, 15, 20. The XOR loop emitted 5, 1, 2, 0, 1. The borrow and carry program emitted the maximum word followed by zero at every width from 8 to 16. At each cycle boundary the tests compare register inputs and outputs, bus drivers and endpoints, decoded controls and panel outputs with an independent integer model. The lab also reloaded ten saved builds across two formats and two load modes. All 40 runs passed at 600 game ticks per cycle, covering 460,800 ticks including HALT holds. Java behavior and between-sample glitches remain unchecked.

### Next layout work

- [ ] Explore two-block vertical spacing for the straight bus runs independently of gate pitch. Characterize both directions on glass and solid steps, vertical fanout and independently powered neighbors in Rust and Java. Preserve a legal approach to every tap.

- [ ] Recover the added construction and search costs at four-block spacing. Track occupancy per layer and how many failed routing attempts precede the first complete candidate.
- [ ] Shorten and regularize the approaches from the read selectors and the writeback fanout. Measure off-channel wire length, turns and delay per bit. Preserve the open central span.
- [ ] Tile the control decoder and clock distribution. They still use free placement and routing in their own area. Compare alternate bit slice geometry and pin access before shrinking pitch.
- [ ] Generalize beyond two regions and one regular vertical anchor column. Evaluate automatic bus selection on unseen netlists. The current API requires the caller to name the interface words.
- [x] Add a larger program store, data RAM and a display interface in the new Mandelbrot processor. The original datapath example remains available for small routing tests.

## First CPU run

- [x] Record the starting point at `0ecd9835` on `hdl-routing`. The constrained 3D compiler accepts combinational BLIF. The older sequential path uses a separate PLA and flip-flop bank.
- [x] Assign independent experiments for placement, routing, and flip-flop geometry to the three Rex helpers. Use Astra subagents for component composition, characterization, and processor design.
- [x] Verify 8-bit fetch, decode, arithmetic, branch, output, and halt with the Rust block simulator. Check every edge against independently computed machine state.
- [x] Verify additional programs and 16-bit operation after the 8-bit result. Evaluate pipelining using completed instructions per game tick, including stalls and flushes.
- [x] Export settled schematics, load them back, and repeat the hardware checks. Document the clock, reset, program-loading workflow, resource costs, and limits.

## Planner priorities

- [x] Preserve the input graph, signal identity, and hierarchy through synthesis. Support user-defined parameterized components with checked ports, bus widths, and repeatable instance names. Exercise one generator at multiple sizes.
- [x] Expose measured input-to-output behavior for arbitrary combinational circuits. Keep propagation, quiescence, glitches, and unobserved arcs separate. Record rising and falling delays in game ticks.
- [x] Add branch-specific routed timing. Attribute the repeaters actually traversed to each destination. Separate estimates from observations and identify the path controlling a design.
- [x] Evaluate multiple deterministic placements, orientations, and routing orders for the same pin map. Give users speed and density objectives, a bounded search, and comparable candidate metrics. Preserve the old plan as a baseline.
- [x] Test graph ordering, clustering, and route congestion on circuits with different connectivity. Check fanout, obstacles, stairs, repeater strength, and electrical isolation. Record rejected experiments too.
- [x] Bring edge-triggered storage into the 3D planner. Cut feedback at state elements, reserve D, Q and clock access, balance clock arrival and guard hold time. Place registers from connectivity without specifying logic floors.
- [x] Validate a counter, an accumulator, and a CPU under a fixed clock. Reject unsupported clock domains or unroutable cases explicitly.
- [ ] Improve incremental placement, negotiated congestion, bus routing, branch sharing, and alternative transport forms. Reuse existing Design, routing and pnr-core functionality where applicable.
- [ ] Explore alternative technology mappings and arithmetic architectures under identical external constraints. Compare timing, volume, blocks, route success, and Rust planning cost.
- [ ] Integrate electrical checks and branch timing with typed physical contracts. Add setup, hold, pulse-width, and skew checks where the available data supports them.

## Reusable tooling beyond the first CPU

- [ ] Build a library of characterized components, including user-supplied schematics. Make register files, memory arrays, ROM and display tiles applications of parameterized composition.
- [ ] Compare instruction, RTL, gate and block execution with deterministic checkpoints, first-divergence reports and trace export. Use generic probes and waveforms in the library. Keep disassembly and ISA-specific debugging with the example.
- [x] Time clock drive and simulation separately from planning, loading and reference checks on countdown.
- [x] Profile simulation on long programs. Measure simulated TPS, game ticks per instruction, host instructions simulated per second, and time per frame.
- [ ] Extend activity-driven acceleration to long physical runs and compare against the reference engine.
- [x] Add a label-aware assembler and reproducible program images. Test different programs, reset by reload, and arithmetic overflow.
- [x] Add writable storage and measure memory traffic.
- [ ] Explore additional layouts. Build user-defined memory generators with different aspect ratios, read ports and write-enable schemes.
- [x] Exercise a persistent redstone screen through a documented peripheral interface. Begin with patterns and compare every physical pixel to a reference image.
- [x] Run Mandelbrot as software using signed fixed-point arithmetic with widened intermediate results. Compare rendered pixels to an independent implementation. Track size, precision, escape limit, cycles, and wall time.
- [ ] Validate representative circuits and runs in vanilla Java. Keep Rust and Java evidence separate.

## Layout research for larger designs

- [x] Study LRA wiring and logic at the level of principles only. The owner explicitly excludes reusing LRA components. Keep all cells, block patterns, schematics and generators original. Record observations and the independently designed experiments separately.
- [ ] Explore regular bit slices with reusable input, output and carry pin arrangements. Compare pitches, mirroring, vertical offsets and safe neighboring orientations. Let the solver choose tile replication from connectivity and I/O constraints. Preserve arbitrary 3D placement for irregular logic.
- [ ] Design memory experiments around a parameterized bit cell, row decoder, column reads, distributed clock or enable and amortized bus cost. Plot blocks and ticks per useful stored bit as dimensions grow.
- [ ] Compare free placement and tiled geometry on identical logical designs. Record useful density including access corridors, route success, repeater count, pulse integrity, clock skew and verified end-to-end cycles. Test repeated tiles across chunk boundaries.
- [ ] Add fixed-point division to the wider arithmetic workload. The new machine already runs software multiplication with a sixteen-bit product.

## Evidence

The initial vertical Kogge–Stone had 4,934 blocks and a 28 × 83 × 52 envelope. Carry-in at A = 255 and B = 0 settles in 46 game ticks. The ordinary 8-bit addition fixture uses 4,710 blocks and 76 ticks for that transition. These measurements cover individual transitions.

### 3D implementation

The planner derives gate and register positions from the graph and the user's pin coordinates. There are no bit-index placement rules or fixed logic floors. Three Rex experiments informed the implementation.

1. The placer weights pin edges, starts with cells connected to the greatest weight of fixed or committed neighbors, then legalizes and swaps adjacent cells. The port weighting is 3 to 2. Path length breaks ties. Cyclic components still participate through their connectivity.
2. The router protects port exits, grows repeater-aware branches and can evict blocking routes. It charges a penalty for repeatedly contended points. A failed search never emits a partial net. Each destination records its own repeater delay.
3. A compact 26-block register prototype passed small tests. The prototype's routed clock spread reached 12 game ticks on registered adders, exceeding the seven-tick direct-feedback margin. The integrated cell retains extra space for per-tap clock correction. A counter test observes identical rising and falling arrival at every tap and checks 32 increments at a fixed period.

Use `nucleation_hdl::plan_blif` to inspect candidate volume, block count, clock delay, timing arcs and the estimated critical path. The default stops on first success. The speed, block and volume objectives compare routed candidates from a bounded set of spacings and clearances. Hard budgets are optional. For the switch-ROM countdown both widths selected the same layouts under all three objectives. Six of nine attempts routed at 8 bits and five at 16 bits. This search cannot certify a global optimum.

`components::Component` lets user generators take ordinary Rust parameters and compose named instances with checked port widths. `examples/components.rs` builds an enabled delay line. The physical netlist is flattened and hierarchical signal names survive. `characterize` measures selected transitions on the built circuit. Its delay ranges, observed glitches and unexercised pin pairs are separate from planner estimates. The adaptive clock verifier now waits for pending redstone updates during the low phases. A two-register test exposed an unchanged D value that matched briefly before a pulse arrived.

With the root `hdl` feature, use `nucleation::hdl` and `UniversalSchematic::from_hdl(&compiled)` to retain the typed I/O and clock metadata. Simulate and bake first when settled device states are required. The contract's older level-based delay table is still an estimate. The new routed data lives in the plan report.

### Programmable CPU

The [example and ISA](crates/nucleation-hdl/examples/cpu8/README.md) have an 8- or 16-bit accumulator, three-bit PC, eight one-byte instructions, and optional physical ROM switches. A second stage can fetch the next instruction during execution. A taken branch discards the speculative fetch. The example emits structural BLIF and external pin constraints. Placement and routing are automatic. Rust sets program switches at reset, toggles the clock and checks the real D/Q signals and output ports against a separate instruction model. The loaded files also check the physical lamps. Reset requires reloading the initial build. There is no autonomous oscillator.

- Countdown branches until zero, computes 42, emits it, then holds HALT for another edge.
- Wrap emits the maximum unsigned result and 21. Walk emits the powers of two. Fill emits growing masks from zero to all ones. Both widths, both ROM modes and both pipeline settings passed all four programs in Rust.
- The legacy fixed countdown used 216,880 blocks at 8 bits and 637,434 at 16 bits. The new plans reduce these counts by 92.5% and 95.2%. In the 8-bit iteration the first clocked 3D route used 30,233 blocks. Congestion repair and mapping brought that to 18,155. Weighted placement brought it to 16,361.
- The structural vertical Kogge–Stone now uses 4,784 blocks and settled the carry-in transition in 44 ticks. The ordinary adder used 4,446 and 70. Three adder mappings passed 256 inputs each. Separate Rust checks passed 800 deterministic random circuits and all 270 nonconstant one- through three-input LUTs. The factorization unit test checks every accepted decomposition across all 256 three-input and 65,536 four-input functions.

### Rust measurements

Median of five release runs after a warmup per row, LTO disabled. The same countdown retired 16 instructions. Columns for game ticks and TPS include both clock lever actions and the fixed simulation steps through the HALT confirmation. Host times for planning, loading, input setup, assertions and printing are excluded from TPS. An idle clock can inflate TPS, so compare retired instructions per second too.

| Width and ROM | Blocks | Envelope X × Y × Z | Plan ms | Cycles × game ticks | Simulation ms | TPS | Instructions/s |
| --- | ---: | --- | ---: | ---: | ---: | ---: | ---: |
| 8 fixed | 16,361 | 55 × 101 × 88 | 69 | 16 × 320 | 131 | 39,090 | 122.16 |
| 8 switches | 30,442 | 61 × 119 × 106 | 152 | 16 × 320 | 197 | 25,967 | 81.15 |
| 8 switches, pipeline | 36,610 | 70 × 149 × 133 | 226 | 21 × 320 | 278 | 24,138 | 57.47 |
| 16 fixed | 30,753 | 58 × 161 × 121 | 154 | 16 × 512 | 246 | 33,317 | 65.07 |
| 16 switches | 45,362 | 70 × 176 × 133 | 327 | 16 × 512 | 310 | 26,461 | 51.68 |
| 16 switches, pipeline | 50,546 | 73 × 194 × 124 | 471 | 21 × 512 | 366 | 29,378 | 43.72 |

In a separate period sweep, all four programs passed on the 8-bit switch machines at 240 ticks per clock. Both failed countdown at 224. The 16-bit single-stage passed at 416 and failed at 384. The pipelined version passed at 384 and failed at 352. These are sampled periods. Under those fastest passing samples, countdown cost 240 versus 315 ticks per instruction at 8 bits and 416 versus 504 at 16 bits. One pipeline fill and four taken branches account for the five extra cycles. Single-stage remains the default.

### Physical display and file checks

The [display example](crates/nucleation-hdl/examples/display/) adds a persistent 8 × 8 screen. On OUT the old rows shift down one line and the accumulator loads into the top row. Each pixel has its own redstone register. The host never writes pixels. Walk drew a diagonal in 27 cycles with 62,089 blocks. Fill wrote nine rows in 54 cycles with 62,528 blocks. Both ran at 320 game ticks per cycle. Every completed clock was checked against an independent row model, including each lamp, connector and D/Q contact.

The switch-programmable 8 × 8 display uses 75,162 blocks in a 94 × 176 × 199 envelope. The same BLIF and panel handle both programs by changing the initial switch values. Fill was also checked at each supported height from one through eight rows in both ROM modes.

The private playback kit includes the six countdown builds, both fixed wrap builds, two fixed displays and two preset images of the same programmable display. Each exported schematic was read back in both `.schem` and `.litematic` format and replayed using both Placement and InWorld loading in Rust. The player reads changes captured on the reloaded hardware. The offline viewer takes a local resource pack. These runs leave vanilla Java parity unverified.

### Reproduce from the workspace root

```sh
cargo test --release -p nucleation-hdl --features mc-tick
cargo test --release -p nucleation-hdl --features mc-tick --example cpu8
cargo test --release -p nucleation-hdl --features mc-tick --example display
cargo test -p nucleation --no-default-features --features hdl,mc-tick --test hdl_plan
cargo run --release -p nucleation-hdl --features mc-tick --example cpu8 -- 8 countdown --switches --period 320
cargo run --release -p nucleation-hdl --features mc-tick --example cpu8 -- 16 wrap --switches --pipeline --period 512
cargo run --release -p nucleation-hdl --features mc-tick --example cpu8 -- 8 walk --goal speed
cargo run --release -p nucleation-hdl --features mc-tick --example display -- fill --switches --period 320
```

### Verification record

The final HDL runs passed 83 tests with the tick engine, eight CPU example tests, three display example tests and 54 tests without default features. The featureless WebAssembly check and HDL formatting check passed. Clippy completed with existing warnings in unmodified files. The root HDL conversion integration test and doctest passed. Playback validation checked 102,604 recorded frames across 12 exports. WebKit and Chromium exercised the screen viewer and journal, including a phone-sized viewport.

The engineering journal and sample kit are separate local artifacts. The kit contains the traces, both schematic formats, material tables, BLIF, the exporter, assembler sources, sample programs, offline viewer and a copy of this roadmap. Keep the generated files and resource pack out of version control.
