# Data-loop test plan

How to find out whether the redstone computer computes, one stage of the data
loop at a time, before it runs the teapot. Every program below is in
[`firmware/programs/`](firmware/programs/), assembled in `firmware/roms/`, and
has a golden reference in `firmware/golden/` that says what a correct computer
holds and shows.

**What is verified so far:** the references come from the Python emulator. A
separately written Rust model (`riscv-teapot/rtl/sim_rtl.rs`) reproduces every
traced instruction, frame, register dump and DMEM image. QEMU's RISC-V core gives
the same final state for every ROM. None of it has run in redstone yet; that is what
this plan is for.

## 1. Order

Run the steps in this order. Each one relies only on what the steps before it
have proven, so the first failure names the broken part.

| Step | ROM | Newly proven | Look here first if it fails |
|---|---|---|---|
| 1 | `dl01_alu_loop` | fetch, immediates, register file → ALU → write back, all 32 registers, x0 | first differing line of the trace; bit skew, carry chain, write-back timing |
| 2 | `dl02_branch_fib` | comparator → PC, link register, word store and load, clear, plot | `s1`: one bit per branch |
| 3 | `dl03_mem_bytes` | byte and halfword lanes, sign extension, the first 6 word address lines | the register that differs, see the comments in the source |
| 4 | `dl04_gpu_lines` | MMIO reads, sine table, multiplier, line drawing in all octants | which of the eight rays is missing; `s2` to `s5` |
| 5 | `dl05_prog_a`, then `dl05_prog_b` | another program by changing only IMEM bulbs | `a0`: which program ran |
| 6 | `selftest` | 91 single checks, among them all 11 address lines of DMEM and the limits of the multiplier | the test number in DMEM word 0 and `gp` |
| 7 | `teapot_live`, then `bouncing_cube`, `teapot_fast`, `life`, `teapot` | everything together, the quickest first | first differing frame |

`dl01` to `dl03` together notice any computational, memory or control instruction
that behaves like another one of its kind (`tests/test_dataloop.py` tries all
pairs). `dl03` notices any of its address lines stuck at 0 or 1, `selftest` any at all.

**A CPU with 64 words of IMEM and 64 of DMEM is enough for steps 1, 2, 3 and 5.**
`tests/test_dataloop.py` runs them on one. None of the ladder has data to load, so DMEM can
start with anything in it. `dl02` and `dl05` draw, but they also run to their end without
a graphics unit if loads from its addresses return 0. The screen is all that is missing
then; registers and DMEM must still match. `dl04` is about the graphics unit and
takes 71 words of IMEM.

## 2. What the hardware has to provide

This is [`ARCHITECTURE.md`](ARCHITECTURE.md), section 8, settled in favor of the
graphics unit as built: the firmware now asks for nothing that
[`components/gpu`](components/gpu/DESIGN.md) cannot do. The emulator stops with an
error wherever a program would leave this contract, so a ROM that runs there is safe.

| Address | Size | |
|---|---|---|
| `0x0000_0000` | 8 KiB, 2,048 words | IMEM, also readable with `LW` |
| `0x1000_0000` | 8 KiB, 2,048 words | DMEM; `sp` starts at `0x1000_2000` |
| `0x4000_0000` | 80 bytes | graphics and math registers, word access only |

Smaller memories do for most ROMs; section 4 has the numbers.

### Registers

These eleven are all that any ROM uses, demos and `selftest` included. The
other registers of `ARCHITECTURE.md`, section 2, may be left out.

| Offset | Register | | The bridge sends to the graphics unit, or returns |
|---|---|---|---|
| `0x00` | `FB_CMD` | W | bit 0: command 2, clear to dark. Bit 1: swap, see below. Never both |
| `0x04` | `FB_STATUS` | R | bit 0: busy. The other bits must not change between two swaps |
| `0x18` | `FB_COLOR` | W | bit 0, kept for the lines that follow |
| `0x1C` | `FB_PLOT_PACKED` | W | command 0 with x 6–0, y 14–8, color 16 |
| `0x48` | `FB_LINE_PACKED` | W | command 1 with x0 6–0, y0 14–8, x1 22–16, y1 30–24 and `FB_COLOR` |
| `0x20` | `TRIG_ANGLE` | W | command 4 with bits 7–0; the upper bits may be anything |
| `0x24`, `0x28` | `TRIG_SIN`, `TRIG_COS` | R | the lower and the upper half of word 4, each sign-extended to 32 bits |
| `0x30` | `MUL_A` | W | kept, bits 15–0 |
| `0x34` | `MUL_B` | W | command 3 with `MUL_A` and bits 15–0 |
| `0x3C` | `MUL_Q8` | R | word 3, sign-extended from bit 15 to 32 bits |

- **Clears are dark.** Programs still store 0 to `FB_COLOR` before a clear, for models that
  fill with it. The hardware can ignore that.
- **Products are 16 × 16 bits.** `MUL_Q8` is bits 23 to 8 of the signed product, rounded
  down. Both operands and the result always fit in −32,768 to 32,767, so nothing is ever
  cut off, and hardware, emulator and the 32-bit model of `riscv-teapot` agree in every bit.
- **`MUL_B` starts the multiplier.** Programs store `MUL_A` first and `MUL_B` last, for every
  product. One product per pair of stores is enough. `MUL_A` keeps its value.
- **`MUL_LO` would be bits 15 to 0** of the product, sign-extended. The graphics unit does not
  output bits 7 to 0, so no ROM reads it. For an exact small product they shift one
  operand left by 8 and read `MUL_Q8`.
- **Row 0 is the top row.** On the wall of `components/gpu`, y = 0 is the bottom one, at
  the lowest Y. The bridge has to invert all seven bits of every y, or the picture is upside
  down. This does not change the shape of any line. Columns need nothing in the complete graphics
  unit, whose wall faces south. The display schematic on its own faces north, so there x
  has to be inverted too.
- **Lines match.** The line unit draws exactly the pixels of `SPEC.md`, section 4.1.
  `tests/test_emu.py` compares its method with the emulator's for every line there is.

### Timing

- **BUSY has to be true early enough.** Programs read `FB_STATUS` before every
  store to a drawing register. If a line is still being drawn when the next
  instruction reads `FB_STATUS`, bit 0 must already be 1. Stalling the CPU until the
  line is finished is just as good: then bit 0 is always 0.
- **The math registers have no busy bit.** The instruction after a store to `MUL_B` or
  `TRIG_ANGLE` may read the result, and a line may still be in progress when they are
  written. The bridge has to stall the CPU as long as that takes.

### One visible screen instead of two

The graphics unit has no back buffer. That is no obstacle: every program clears the
screen, draws all of a frame and then stores 2 to `FB_CMD`. So a swap may do nothing, and
**the frame is the screen at the moment of that store**. Capture it there, before the
next clear. `golden/` applies unchanged. `FRAME_COUNT` is not needed.

### Reset

- A reset has to set the PC to 0. The ladder needs nothing else: registers a program
  never writes are the only ones that may differ from the dumps below.
- `EBREAK` stops the CPU with the PC still at the `EBREAK`.

## 3. Comparing a run

For each ROM, flash `roms/NAME.imem.hex` and `roms/NAME.dmem.hex`, reset, and run
until the computer halts or, for the demos, until the given swap. Then compare
with `golden/NAME.json`:

| Field | Meaning |
|---|---|
| `stop` | `ebreak`, or `frame N`: the state is the one right after swap number N |
| `instructions` | retired until then, including the `EBREAK` or the store that swaps |
| `pc`, `registers` | at that point; `registers` is x0 to x31 |
| `dmem_changed` | every word that differs from the flashed image |
| `dmem_after_sha256` | of all 8,192 bytes |
| `mmio` | registers of the graphics unit |
| `graphics` | clears, swaps, plots, lines, and pixels drawn by lines, clipped ones included |
| `screen` | hashes of the visible screen, all dark if nothing was shown |
| `frames` | per swap: instructions so far, lit pixels, hashes, registers |

**Screens.** `golden/NAME/frame_00.pbm` is the first frame, and so on: an 11-byte
header `P4\n128 128\n`, then 16 bytes per row from the top. The leftmost pixel is
bit 7 of the first byte, and 1 is lit. The hashes are over these 2,048 bytes
without the header. FNV-1a (64 bit) is there because it takes three lines to write.

**Traces.** `golden/NAME.trace` has one line for each of the first 4,000
instructions, in hexadecimal, with `-` for what does not apply:

```text
# pc insn rd value op address data
000001cc 0152a023 - - sw 10000000 76e40c58
```

`value` is what `rd` holds afterwards; `op` and `address` belong to loads and
stores, and `data` is what a store writes, cut to its size.

**Polling.** The references describe a graphics unit that is never busy. On real
hardware a program polls `FB_STATUS` until it is idle and executes more
instructions. To compare a trace, drop those polls: when a load of `0x40000004`
returns a value with bit 0 set, drop it and everything after it until the PC is
back at that load. What remains must match line by line, and its length is
`instructions`. `rvkit/golden.py` does this in `Recorder.step`, and the tests
check it for several speeds.

**Cycles.** The CPU completes one instruction per clock cycle, so with an idle
graphics unit the instruction counts below are the cycle counts. Waiting for
the graphics unit comes on top and depends mostly on the number of line pixels.

## 4. Overview

<!-- summary -->
| ROM | IMEM words | DMEM words loaded | DMEM words used | Stops at | Instructions | Lines | Line pixels | PC | Lit pixels | Screen FNV-1a 64 |
|---|---|---|---|---|---|---|---|---|---|---|
| `dl01_alu_loop` | 52 | 0 | 0 | ebreak | 52 | 0 | 0 | `000000cc` | 0 | `28c31cf8df2ec325` |
| `dl02_branch_fib` | 64 | 0 | 16 | ebreak | 280 | 0 | 0 | `000000b0` | 12 | `331136604d798cb8` |
| `dl03_mem_bytes` | 63 | 0 | 64 | ebreak | 113 | 0 | 0 | `000000f8` | 0 | `28c31cf8df2ec325` |
| `dl04_gpu_lines` | 71 | 0 | 0 | ebreak | 71 | 8 | 488 | `00000118` | 478 | `c5091fbce88d09d6` |
| `dl05_prog_a` | 23 | 0 | 0 | ebreak | 23 | 2 | 256 | `00000058` | 256 | `7b3d5423590a8c25` |
| `dl05_prog_b` | 33 | 0 | 0 | ebreak | 45 | 4 | 256 | `00000080` | 252 | `3e78fd72ec17a0d5` |
| `selftest` | 716 | 9 | 2048 | ebreak | 2,634 | 2 | 82 | `000000d8` | 81 | `9b30dc84bc4836fb` |
| `bouncing_cube` | 215 | 18 | 42 | frame 64 | 66,481 | 570 | 23,602 | `00000350` | 342 | `ff0010c241626953` |
| `teapot_fast` | 484 | 1516 | 1516 | frame 32 | 82,268 | 6,686 | 82,115 | `000000fc` | 1153 | `773d2063dd70ce73` |
| `teapot_live` | 453 | 196 | 196 | frame 16 | 14,264 | 1,121 | 12,817 | `00000588` | 766 | `29f4116e6e4d0fff` |
| `life` | 417 | 146 | 146 | frame 30 | 107,336 | 3,356 | 6,712 | `00000054` | 220 | `e3751388f443ef1d` |
| `teapot` | 311 | 898 | 2048 | frame 24 | 877,948 | 13,949 | 218,218 | `000000d8` | 1142 | `0cf39f31d811c3ff` |
<!-- end -->

"Loaded" is what has to be flashed, "used" is up to the highest word a program loads or
stores. For the demos the screen is that of the last frame.

![The screens of dl02, dl04, dl05 A, dl05 B and selftest](firmware/gallery/ladder_frames.png)

## 5. The ladder

### dl01: register file, ALU, write back

52 instructions in a straight line, nothing but `OP` and `OP-IMM`. Almost every
instruction reads the result of the one before it. Part 1 uses each ALU
operation, part 2 keeps one register in a tight loop, part 3 folds x1 to x15 into
x16 to x31. A wrong result of any instruction changes the register dump. The
comment behind each instruction in the source is the value it writes.

The screen stays dark and DMEM unchanged: any difference there is a write that
should not have happened.

<!-- dl01_alu_loop -->
Halts after **52** instructions at PC `000000cc`. Registers:

| x+0 | x+1 | x+2 | x+3 |
|---|---|---|---|
| `zero` 00000000 | `ra` 00000555 | `sp` 00555000 | `gp` 00555555 |
| `tp` 55555555 | `t0` aaaaaaaa | `t1` 000007ff | `t2` ffffffff |
| `s0` aaaaaaab | `s1` 00000001 | `a0` 00000001 | `a1` 80000000 |
| `a2` 000007d0 | `a3` 00000fd5 | `a4` fd555555 | `a5` aaaaaaa8 |
| `a6` aaaaaffd | `a7` aafffffd | `s2` aaaaaaa8 | `s3` fffffffd |
| `s4` aaaaaaa7 | `s5` aaaaa2a8 | `s6` 55555d57 | `s7` 00000802 |
| `s8` 00000801 | `s9` 00001002 | `s10` 80001002 | `s11` 800017d2 |
| `t3` 80001807 | `t4` 82aac2b2 | `t5` 2d556d5a | `t6` 87ffc2a7 |

DMEM does not change.

SHA-256 of all 8 KiB of DMEM: `9f1dcbc35c350d6027f98be0f5c8b43b42ca52b7604459c0c42be3aa88913d47`

Screen: SHA-256 `e5a00aa9991ac8a5ee3109844d84a55583bd20572ad3ffcd42792f3c36b183ad`, FNV-1a `28c31cf8df2ec325`
<!-- end -->

### dl02: branches, calls, first pixels

`s1` and DMEM `+0x04` have one bit per branch, 1 if it was not taken, and must be
`000296A6`:

| `s1` | Operands | `beq` | `bne` | `blt` | `bge` | `bltu` | `bgeu` |
|---|---|---|---|---|---|---|---|
| bits 17–12 | 5, −5 | 1 | 0 | 1 | 0 | 0 | 1 |
| bits 11–6 | −5, −5 | 0 | 1 | 1 | 0 | 1 | 0 |
| bits 5–0 | −5, 5 | 1 | 0 | 0 | 1 | 1 | 0 |

DMEM `+0x10` to `+0x3C` holds fib(0) to fib(11), and `+0x00` a checksum of them,
`c = c * 33 ^ fib(n)`. On the screen, row 16 + 7n has a dot at column 16 + fib(n).

<!-- dl02_branch_fib -->
Halts after **280** instructions at PC `000000b0`. Registers:

| x+0 | x+1 | x+2 | x+3 |
|---|---|---|---|
| `zero` 00000000 | `ra` 00000024 | `sp` 00000000 | `gp` 00000000 |
| `tp` 00000000 | `t0` 00000002 | `t1` 00000090 | `t2` 000000e9 |
| `s0` 40000000 | `s1` 000296a6 | `a0` 00000059 | `a1` 00000005 |
| `a2` 00000000 | `a3` 00000000 | `a4` 00000000 | `a5` 00000000 |
| `a6` 00000000 | `a7` 00000000 | `s2` 00000000 | `s3` 10000030 |
| `s4` 000000b4 | `s5` 76e40c58 | `s6` 00016410 | `s7` 00000000 |
| `s8` 00000000 | `s9` 00000000 | `s10` 00000000 | `s11` 00000000 |
| `t3` 00000000 | `t4` 00000000 | `t5` 00000000 | `t6` 00000000 |

DMEM words that change: `10000000` = `76e40c58`, `10000004` = `000296a6`, `10000014` = `00000001`, `10000018` = `00000001`, `1000001c` = `00000002`, `10000020` = `00000003`, `10000024` = `00000005`, `10000028` = `00000008`, `1000002c` = `0000000d`, `10000030` = `00000015`, `10000034` = `00000022`, `10000038` = `00000037`, `1000003c` = `00000059`.

SHA-256 of all 8 KiB of DMEM: `7fc568378f5b8f0ca7c411b831f4dc22112f146b6ede6b445295aaf546213003`

Screen: SHA-256 `98a64fdb54c97802897dd5da8210a3da04b7194e118f4cf4c7d7bbdbaed31183`, FNV-1a `331136604d798cb8`
<!-- end -->

### dl03: bytes, halfwords, address lines

`t0`-`t2`, `a0`-`a6` and `s2`-`s4` hold one word read back in every size and
position, `s5`-`s11` the words after each partial store. `a7` and DMEM `+0x1C` are 1 if the first word, the
last of the 64 words and the word at each power of two all kept their own value.

<!-- dl03_mem_bytes -->
Halts after **113** instructions at PC `000000f8`. Registers:

| x+0 | x+1 | x+2 | x+3 |
|---|---|---|---|
| `zero` 00000000 | `ra` 00000000 | `sp` 00000000 | `gp` 00000000 |
| `tp` 00000000 | `t0` 80ff7f01 | `t1` 00000001 | `t2` 0000007f |
| `s0` 10000000 | `s1` 10000014 | `a0` ffffffff | `a1` ffffff80 |
| `a2` 000000ff | `a3` 00000080 | `a4` 00007f01 | `a5` ffff80ff |
| `a6` 000080ff | `a7` 00000001 | `s2` 00007f01 | `s3` 00000001 |
| `s4` 0000007f | `s5` ffffff01 | `s6` ffff8001 | `s7` ff7f8001 |
| `s8` 007f8001 | `s9` ffff7f01 | `s10` 80ff7f01 | `s11` 80ff0000 |
| `t3` 00000000 | `t4` 00000100 | `t5` 10000080 | `t6` 000000fc |

DMEM words that change: `10000000` = `80ff7f01`, `10000004` = `10000004`, `10000008` = `007f8001`, `10000010` = `80ff0000`, `1000001c` = `00000001`, `10000020` = `10000020`, `10000040` = `10000040`, `10000080` = `10000080`, `100000fc` = `100000fc`.

SHA-256 of all 8 KiB of DMEM: `1c582af985bf0ac9ac0aa5f7f91cd679c9688ebf97f907181bb4d5bb10411906`

Screen: SHA-256 `e5a00aa9991ac8a5ee3109844d84a55583bd20572ad3ffcd42792f3c36b183ad`, FNV-1a `28c31cf8df2ec325`
<!-- end -->

### dl04: lines, sine, multiplier

71 instructions. Eight rays from (64, 64), one per octant, and a dot at (12, 33)
whose position comes from the sine table and the multiplier: `s2` = sin and
`s3` = cos of 150/256 turn, `s4` and `s5` those times 60 / 256, rounded down.

<!-- dl04_gpu_lines -->
Halts after **71** instructions at PC `00000118`. Registers:

| x+0 | x+1 | x+2 | x+3 |
|---|---|---|---|
| `zero` 00000000 | `ra` 00000000 | `sp` 00000000 | `gp` 00000000 |
| `tp` 00000000 | `t0` 00000002 | `t1` 0001210c | `t2` 00014040 |
| `s0` 40000000 | `s1` 01808000 | `a0` 00000000 | `a1` 00000000 |
| `a2` 00000000 | `a3` 00000000 | `a4` 00000000 | `a5` 00000000 |
| `a6` 00000000 | `a7` 00000000 | `s2` ffffff7c | `s3` ffffff24 |
| `s4` ffffffe1 | `s5` ffffffcc | `s6` 00000000 | `s7` 00000000 |
| `s8` 00000000 | `s9` 00000000 | `s10` 00000000 | `s11` 00000000 |
| `t3` 00000000 | `t4` 00000000 | `t5` 00000000 | `t6` 00000000 |

DMEM does not change.

SHA-256 of all 8 KiB of DMEM: `9f1dcbc35c350d6027f98be0f5c8b43b42ca52b7604459c0c42be3aa88913d47`

Screen: SHA-256 `f0b6022ba4e0f1f4b50bd6f42e6402d7d99d36c6b057fb5828dec15f45f7e157`, FNV-1a `c5091fbce88d09d6`
<!-- end -->

### dl05: two programs, one schematic

Flash A, run it, flash B into the same schematic, reset, run it. Neither program
has data, so only IMEM bulbs differ (`tests/test_flash.py` checks this block by
block on the previous 128×128×47 build). Both give the same result on whatever the
other one left behind. A draws a cross, B a square. Run A once more after B.

**A**

<!-- dl05_prog_a -->
Halts after **23** instructions at PC `00000058`. Registers:

| x+0 | x+1 | x+2 | x+3 |
|---|---|---|---|
| `zero` 00000000 | `ra` 00000000 | `sp` 00000000 | `gp` 00000000 |
| `tp` 00000000 | `t0` 00000002 | `t1` 00000000 | `t2` 7f00007f |
| `s0` 40000000 | `s1` 00000000 | `a0` 0000000a | `a1` 00000000 |
| `a2` 00000000 | `a3` 00000000 | `a4` 00000000 | `a5` 00000000 |
| `a6` 00000000 | `a7` 00000000 | `s2` 00000000 | `s3` 00000000 |
| `s4` 00000000 | `s5` 00000000 | `s6` 00000000 | `s7` 00000000 |
| `s8` 00000000 | `s9` 00000000 | `s10` 00000000 | `s11` 00000000 |
| `t3` 00000000 | `t4` 00000000 | `t5` 00000000 | `t6` 00000000 |

DMEM does not change.

SHA-256 of all 8 KiB of DMEM: `9f1dcbc35c350d6027f98be0f5c8b43b42ca52b7604459c0c42be3aa88913d47`

Screen: SHA-256 `03a2363c848aa9541b7b87029ce285bb6394de586310dc7afb8918818ba7c765`, FNV-1a `7b3d5423590a8c25`
<!-- end -->

**B**

<!-- dl05_prog_b -->
Halts after **45** instructions at PC `00000080`. Registers:

| x+0 | x+1 | x+2 | x+3 |
|---|---|---|---|
| `zero` 00000000 | `ra` 00000000 | `sp` 00000000 | `gp` 00000000 |
| `tp` 00000000 | `t0` 00000002 | `t1` 00000000 | `t2` 9e5f9e20 |
| `s0` 40000000 | `s1` 00000000 | `a0` 0000000b | `a1` 00000000 |
| `a2` 00000000 | `a3` 00000000 | `a4` 00000000 | `a5` 00000000 |
| `a6` 00000000 | `a7` 00000000 | `s2` 00000000 | `s3` 00000000 |
| `s4` 00000000 | `s5` 00000000 | `s6` 00000000 | `s7` 00000000 |
| `s8` 00000000 | `s9` 00000000 | `s10` 00000000 | `s11` 00000000 |
| `t3` 5f9e209e | `t4` 3f003f00 | `t5` 003f003f | `t6` 00000000 |

DMEM does not change.

SHA-256 of all 8 KiB of DMEM: `9f1dcbc35c350d6027f98be0f5c8b43b42ca52b7604459c0c42be3aa88913d47`

Screen: SHA-256 `ce85f02965e45899adbb3e8e0ab6f24407599585a2613ac66cd52945fe6ccaf0`, FNV-1a `3e78fd72ec17a0d5`
<!-- end -->

### selftest

Draws a check mark, or a cross with the number of the failed test as binary dots
below it. DMEM word 0 is 0, or that number. `roms/selftest.lst` shows which test
has which number.

<!-- selftest -->
Halts after **2634** instructions at PC `000000d8`. Registers:

| x+0 | x+1 | x+2 | x+3 |
|---|---|---|---|
| `zero` 00000000 | `ra` 000008ec | `sp` 10002000 | `gp` 00000000 |
| `tp` 00000000 | `t0` 00000002 | `t1` 00016e5c | `t2` 00000000 |
| `s0` 40000000 | `s1` 10000008 | `a0` 10001aa8 | `a1` 00002000 |
| `a2` 00000000 | `a3` 00000000 | `a4` 00000000 | `a5` 00000000 |
| `a6` 00000000 | `a7` 00000000 | `s2` 1000001c | `s3` 00000000 |
| `s4` 00000000 | `s5` 00000000 | `s6` 00000000 | `s7` 00000000 |
| `s8` 00000000 | `s9` 00000000 | `s10` 00000000 | `s11` 00000000 |
| `t3` 00000000 | `t4` 00000000 | `t5` 00000000 | `t6` 00000000 |

DMEM words that change: `10000000` = `00000000`, `1000000c` = `78ffffff`, `100002a8` = `100002a8`, `100008a8` = `100008a8`, `10000a28` = `10000a28`, `10000a88` = `10000a88`, `10000aa0` = `10000aa0`, `10000aa8` = `10000aa8`, `10000aac` = `10000aac`, `10000ab8` = `10000ab8`, `10000ae8` = `10000ae8`, `10000ba8` = `10000ba8`, `10000ea8` = `10000ea8`, `10001aa8` = `10001aa8`, `10001f94` = `00000b0c`, `10001f98` = `00000003`, `10001f9c` = `10000008`, `10001fa0` = `00000b0c`, `10001fa4` = `00000003`, `10001fa8` = `00000022`, `10001fac` = `00000b0c`, `10001fb0` = `00000003`, `10001fb4` = `0000000d`, `10001fb8` = `00000b0c`, `10001fbc` = `00000003`, `10001fc0` = `00000005`, `10001fc4` = `00000b18`, `10001fc8` = `00000004`, `10001fcc` = `00000002`, `10001fd0` = `00000b18`, `10001fd4` = `00000006`, `10001fd8` = `00000005`, `10001fdc` = `00000b18`, `10001fe0` = `00000008`, `10001fe4` = `0000000d`, `10001fe8` = `00000b18`, `10001fec` = `0000000a`, `10001ff0` = `00000022`, `10001ff4` = `000008ec`, `10001ffc` = `10000008`.

SHA-256 of all 8 KiB of DMEM: `f5e4e81f68c3f2f38147fc906ab7929f461059e43c2816b572fa9f6a445de840`

Screen: SHA-256 `cc16b73fdb341ff091c07e00a5489da82699c36e6d2610883e40b01bcf2c7857`, FNV-1a `9b30dc84bc4836fb`
<!-- end -->

## 6. The demos

"Instructions" is from one swap to the next; frame 0 includes the start of the
program. All five run forever.

What a frame costs on the present hardware, on average and by its data sheets: 2,834 game
ticks per instruction (`ARCHITECTURE.md`, section 7) and 12,000 per step of the graphics
unit (`components/gpu/DESIGN.md`). A pixel of a line is one step, a product 25.

<!-- cost -->
| ROM | Instructions | Lines | Line pixels | Products | Graphics steps | Game ticks, CPU | Game ticks, graphics |
|---|---|---|---|---|---|---|---|
| `bouncing_cube` | 1,039 | 9 | 369 | 65 | 2,007 | 2.9 million | 24.1 million |
| `teapot_fast` | 2,571 | 209 | 2,566 | 175 | 7,155 | 7.3 million | 85.9 million |
| `teapot_live` | 892 | 70 | 801 | 0 | 877 | 2.5 million | 10.5 million |
| `life` | 3,578 | 112 | 224 | 0 | 338 | 10.1 million | 4.1 million |
| `teapot` | 36,581 | 581 | 9,092 | 966 | 34,297 | 103.7 million | 411.6 million |
<!-- end -->

### teapot_live

**The teapot to run in real redstone.** Under 1,000 instructions, under 1,000 line pixels and
59 to 77 lines per frame, no products, and it fits in 512 words of IMEM and 512 of DMEM. A
full turn is 16 frames; then it loops. Ribs, spout and handle are turned for every frame
with the sine table and additions. Hidden lines are never drawn, so nothing is erased either.
It never writes to DMEM.

![](firmware/gallery/teapot_live_frames.png)

<!-- teapot_live -->
| Frame | Instructions | In total | Lit pixels | Screen FNV-1a 64 |
|---|---|---|---|---|
| 0 | 879 | 879 | 749 | `9d863a6fcefe49d3` |
| 1 | 967 | 1,846 | 763 | `93b2cac0c917e4c6` |
| 2 | 878 | 2,724 | 647 | `752dd0e61dc38539` |
| 3 | 846 | 3,570 | 589 | `ab7bd60df32ce66b` |
| 4 | 750 | 4,320 | 649 | `311e8aa3f81f6396` |
| 5 | 846 | 5,166 | 590 | `d5fd86bd29d9dec2` |
| 6 | 951 | 6,117 | 697 | `3502cd44fa58d992` |
| 7 | 970 | 7,087 | 765 | `f4e60053ab35838c` |
| 8 | 876 | 7,963 | 746 | `65ae774fea0f1554` |
| 9 | 970 | 8,933 | 767 | `a1e370cc5330482e` |
| 10 | 870 | 9,803 | 647 | `afc9a0c09c5162a7` |
| 11 | 879 | 10,682 | 623 | `8902edc1a8dc6e9e` |
| 12 | 788 | 11,470 | 642 | `63d17896698e45e3` |
| 13 | 876 | 12,346 | 615 | `3766ed533cbfbfc3` |
| 14 | 952 | 13,298 | 701 | `5ac4d41b300e8f16` |
| 15 | 966 | 14,264 | 766 | `29f4116e6e4d0fff` |
<!-- end -->

To see it on the machine itself, capture the screen at every swap and run
`firmware/tools/render_real_cpu.py`; `firmware/README.md` shows how.

### bouncing_cube

Loops after 64 frames.

![](firmware/gallery/bouncing_cube_frames.png)

<!-- bouncing_cube -->
| Frame | Instructions | In total | Lit pixels | Screen FNV-1a 64 |
|---|---|---|---|---|
| 0 | 995 | 995 | 306 | `f226ab3d5f0d605e` |
| 1 | 996 | 1,991 | 342 | `684b9e5e206a7bb3` |
| 2 | 1,039 | 3,030 | 371 | `68e3dcef217577c5` |
| 3 | 1,068 | 4,098 | 395 | `a9604e0ba681f900` |
| 4 | 1,068 | 5,166 | 398 | `277c610389d213a9` |
| 5 | 1,068 | 6,234 | 395 | `88710d1c1d4f82f8` |
| 6 | 1,068 | 7,302 | 396 | `160b3d1150298dce` |
| 7 | 1,039 | 8,341 | 351 | `30c547d4b88562f2` |
| 8 | 1,039 | 9,380 | 358 | `fdc6842040808c48` |
| 9 | 1,039 | 10,419 | 352 | `79f92846bf0c4ae9` |
| 10 | 1,039 | 11,458 | 342 | `0e518cb451006c53` |
| 11 | 1,068 | 12,526 | 350 | `053bc02168256974` |
| 12 | 1,068 | 13,594 | 337 | `e6454c0d4088f74d` |
| 13 | 996 | 14,590 | 301 | `e48e7362f61aad2f` |
| 14 | 996 | 15,586 | 325 | `8231da01ee04fb81` |
| 15 | 996 | 16,582 | 341 | `35ea34b37f583062` |
| 16 | 996 | 17,578 | 306 | `a891114033adf85d` |
| 17 | 996 | 18,574 | 341 | `342a878bd02f67e4` |
| 18 | 996 | 19,570 | 325 | `d8ad2e07567d8d92` |
| 19 | 1,039 | 20,609 | 308 | `7f50609b28887ab2` |
| 20 | 1,068 | 21,677 | 337 | `2dfbca52b6bab358` |
| 21 | 1,068 | 22,745 | 350 | `95f60e7f5efd8ebe` |
| 22 | 1,039 | 23,784 | 342 | `8d77d05705ef8f16` |
| 23 | 1,039 | 24,823 | 353 | `41bc0945aab40cd9` |
| 24 | 1,039 | 25,862 | 358 | `0bb4579ff2f0cec1` |
| 25 | 1,039 | 26,901 | 352 | `188d261f39fc03fa` |
| 26 | 1,068 | 27,969 | 397 | `d13fc488856ef95d` |
| 27 | 1,068 | 29,037 | 395 | `b69b8bc288d27cf4` |
| 28 | 1,068 | 30,105 | 398 | `f5653aa88ac8fc82` |
| 29 | 1,068 | 31,173 | 396 | `2b8c839e5bff72e5` |
| 30 | 1,039 | 32,212 | 371 | `3cf37810b13cf34c` |
| 31 | 996 | 33,208 | 342 | `6bb786c422dfe7ab` |
| 32 | 998 | 34,206 | 306 | `b5977b575e98da00` |
| 33 | 998 | 35,204 | 342 | `44052f3bafe0bbb7` |
| 34 | 1,041 | 36,245 | 371 | `e73c8bcaa7d3cfdd` |
| 35 | 1,070 | 37,315 | 397 | `d59eb82853d13656` |
| 36 | 1,070 | 38,385 | 398 | `b92105f532c9743b` |
| 37 | 1,070 | 39,455 | 395 | `722fb052f4c6d634` |
| 38 | 1,070 | 40,525 | 397 | `9ec134e7b8e07fd3` |
| 39 | 1,041 | 41,566 | 351 | `a67bae7d0ed72e17` |
| 40 | 1,041 | 42,607 | 358 | `0bb4579ff2f0cec1` |
| 41 | 1,041 | 43,648 | 352 | `6c2d2d7f171ad7e7` |
| 42 | 1,041 | 44,689 | 342 | `4e02f061b5825746` |
| 43 | 1,070 | 45,759 | 357 | `4d3fffa2cf7c5452` |
| 44 | 1,070 | 46,829 | 337 | `89373d658a7ca128` |
| 45 | 1,041 | 47,870 | 308 | `c991245923abc9da` |
| 46 | 998 | 48,868 | 325 | `b5bfd29ffd4256a6` |
| 47 | 998 | 49,866 | 341 | `9fbf2acf133d3aa8` |
| 48 | 998 | 50,864 | 306 | `a891114033adf85d` |
| 49 | 998 | 51,862 | 341 | `6e0bdfa265920b5e` |
| 50 | 998 | 52,860 | 325 | `ad1fece0c16bdbd1` |
| 51 | 998 | 53,858 | 300 | `c3e05e704adfc0fd` |
| 52 | 1,070 | 54,928 | 337 | `311b471303a37035` |
| 53 | 1,070 | 55,998 | 353 | `f9768068bd04b518` |
| 54 | 1,041 | 57,039 | 342 | `0fefc6ee6bb7398a` |
| 55 | 1,041 | 58,080 | 352 | `3a1cadebc7c1a890` |
| 56 | 1,041 | 59,121 | 358 | `fdc6842040808c48` |
| 57 | 1,041 | 60,162 | 351 | `225ae661f9144e32` |
| 58 | 1,070 | 61,232 | 396 | `5aa130ff0f6470d2` |
| 59 | 1,070 | 62,302 | 395 | `baa8b4ead231b85c` |
| 60 | 1,070 | 63,372 | 398 | `9a7371477a727f05` |
| 61 | 1,070 | 64,442 | 395 | `b8f5fa42dcd8820f` |
| 62 | 1,041 | 65,483 | 371 | `c013dc7326988caf` |
| 63 | 998 | 66,481 | 342 | `ff0010c241626953` |
<!-- end -->

### teapot_fast

A more detailed teapot, with up to 2,800 instructions per frame, 14 times fewer than
`teapot`. It turns and projects its vertices itself, but
takes from tables which edges are visible and which area to blank. It never writes
to DMEM. Loops after 32 frames.

![](firmware/gallery/teapot_fast_frames.png)

<!-- teapot_fast -->
| Frame | Instructions | In total | Lit pixels | Screen FNV-1a 64 |
|---|---|---|---|---|
| 0 | 2,751 | 2,751 | 1151 | `6d61379dddc5b323` |
| 1 | 2,751 | 5,502 | 1151 | `2ebaee55e2f4943c` |
| 2 | 2,778 | 8,280 | 1161 | `1f48bac1958468a3` |
| 3 | 2,742 | 11,022 | 1109 | `b3c48ba26c9328ea` |
| 4 | 2,709 | 13,731 | 1069 | `caac95da0dda3b6f` |
| 5 | 2,483 | 16,214 | 1022 | `47712f0b7e66e0e6` |
| 6 | 2,290 | 18,504 | 1012 | `571d4849b3dbb77d` |
| 7 | 2,262 | 20,766 | 977 | `eacb2419b1d3b4c4` |
| 8 | 1,983 | 22,749 | 980 | `dea3a8a3a0a6bb53` |
| 9 | 2,262 | 25,011 | 975 | `ccdc6bb355fede06` |
| 10 | 2,290 | 27,301 | 1007 | `e85f2d049c5371a9` |
| 11 | 2,487 | 29,788 | 1018 | `b92ad653a0488084` |
| 12 | 2,709 | 32,497 | 1065 | `532b5718e6f90be0` |
| 13 | 2,742 | 35,239 | 1108 | `074b45ea99589ec4` |
| 14 | 2,786 | 38,025 | 1156 | `3cb05680d712dd8a` |
| 15 | 2,755 | 40,780 | 1145 | `9438a6b020364e02` |
| 16 | 2,668 | 43,448 | 1153 | `36f62b46d9a5dcf8` |
| 17 | 2,641 | 46,089 | 1158 | `c6efa363c81ae96c` |
| 18 | 2,715 | 48,804 | 1152 | `e93c82cfb5e339bd` |
| 19 | 2,684 | 51,488 | 1120 | `b958b681fc233af6` |
| 20 | 2,697 | 54,185 | 1070 | `5f6c8ae76c2d971f` |
| 21 | 2,480 | 56,665 | 1053 | `b156def1d14cffd4` |
| 22 | 2,499 | 59,164 | 1038 | `acf90606eb6643e9` |
| 23 | 2,503 | 61,667 | 990 | `cfb4284c3d2bd841` |
| 24 | 2,381 | 64,048 | 941 | `72da68cf10178115` |
| 25 | 2,503 | 66,551 | 992 | `acbe4351f1ed5780` |
| 26 | 2,492 | 69,043 | 1038 | `6280d042ef509005` |
| 27 | 2,484 | 71,527 | 1054 | `e28a77550f40b488` |
| 28 | 2,701 | 74,228 | 1068 | `cb999fcfbbd87a0c` |
| 29 | 2,684 | 76,912 | 1122 | `1a94846afd5a3aa3` |
| 30 | 2,715 | 79,627 | 1155 | `12c3ad3debb783bb` |
| 31 | 2,641 | 82,268 | 1153 | `773d2063dd70ce73` |
<!-- end -->

### life

A Gosper glider gun firing at an eater, one generation per frame. The start-up
leaves no debris, and the pattern settles into a loop of 30 generations later on.

![](firmware/gallery/life_frames.png)

<!-- life -->
| Frame | Instructions | In total | Lit pixels | Screen FNV-1a 64 |
|---|---|---|---|---|
| 0 | 1,475 | 1,475 | 172 | `7508226202ff8d01` |
| 1 | 3,389 | 4,864 | 184 | `45d25a429009c715` |
| 2 | 3,473 | 8,337 | 200 | `a35bb2da887a183d` |
| 3 | 3,580 | 11,917 | 220 | `17bd1db87b82c285` |
| 4 | 3,640 | 15,557 | 232 | `59a86b9003dda2ad` |
| 5 | 3,493 | 19,050 | 204 | `94251bbec6e37d21` |
| 6 | 3,651 | 22,701 | 232 | `207e60fac76ca495` |
| 7 | 3,598 | 26,299 | 220 | `249bb6ef2dffc97d` |
| 8 | 3,856 | 30,155 | 272 | `c9688b1cd726e83d` |
| 9 | 3,470 | 33,625 | 196 | `e9451befca26ca99` |
| 10 | 3,586 | 37,211 | 220 | `1af013ff1701b93d` |
| 11 | 3,646 | 40,857 | 228 | `e89b0e0768a7b19d` |
| 12 | 3,728 | 44,585 | 244 | `cb59c46b0b04aa4d` |
| 13 | 3,738 | 48,323 | 248 | `c6903e63a917b94d` |
| 14 | 3,752 | 52,075 | 252 | `9ec05ae4e9f524c9` |
| 15 | 3,463 | 55,538 | 196 | `f7792b8ad2e00375` |
| 16 | 3,500 | 59,038 | 204 | `59557727610c3c55` |
| 17 | 3,555 | 62,593 | 216 | `b7544f796d8d4f25` |
| 18 | 3,683 | 66,276 | 240 | `3f4e4c640357797d` |
| 19 | 3,696 | 69,972 | 244 | `1813e8e1a1b24f39` |
| 20 | 3,704 | 73,676 | 244 | `dddeef4fd2b7fd09` |
| 21 | 3,775 | 77,451 | 244 | `835cf3eaf4ab75b5` |
| 22 | 3,672 | 81,123 | 224 | `87cade5a107b83e5` |
| 23 | 3,896 | 85,019 | 268 | `bda6947959427b35` |
| 24 | 3,567 | 88,586 | 200 | `54954f8f32651c31` |
| 25 | 3,762 | 92,348 | 228 | `8e2f10b9c12e3311` |
| 26 | 3,703 | 96,051 | 216 | `e81b97483fde0951` |
| 27 | 3,700 | 99,751 | 216 | `ee560bd169301f01` |
| 28 | 3,783 | 103,534 | 228 | `4be24b9c300c6da5` |
| 29 | 3,802 | 107,336 | 220 | `e3751388f443ef1d` |
<!-- end -->

### teapot

The full painter's algorithm: every visibility is computed. Loops after 24 frames.

![](firmware/gallery/teapot_frames.png)

<!-- teapot -->
| Frame | Instructions | In total | Lit pixels | Screen FNV-1a 64 |
|---|---|---|---|---|
| 0 | 39,375 | 39,375 | 1166 | `aa32e1411351158d` |
| 1 | 36,521 | 75,896 | 1157 | `4b57b6e2db8acbe9` |
| 2 | 37,399 | 113,295 | 1124 | `6d18e0e5020d9676` |
| 3 | 36,912 | 150,207 | 1049 | `d458eee319074190` |
| 4 | 36,984 | 187,191 | 1006 | `a76c6a19a51ca5d7` |
| 5 | 37,183 | 224,374 | 971 | `8e762dc7d53ff5b5` |
| 6 | 35,762 | 260,136 | 946 | `f355e2f61be1a058` |
| 7 | 36,948 | 297,084 | 972 | `56d61e0d62995393` |
| 8 | 37,023 | 334,107 | 1000 | `53936807a5dbefb5` |
| 9 | 36,628 | 370,735 | 1049 | `14b4423ab176fafa` |
| 10 | 36,901 | 407,636 | 1123 | `8405c601cb4c2e71` |
| 11 | 36,747 | 444,383 | 1151 | `0b6d39b6c429d26d` |
| 12 | 36,932 | 481,315 | 1159 | `774508c9243a78cf` |
| 13 | 36,172 | 517,487 | 1144 | `8c5a39cd3b3681c6` |
| 14 | 36,890 | 554,377 | 1123 | `8efc41cc184a6eec` |
| 15 | 36,442 | 590,819 | 1057 | `8f0047e74d226afa` |
| 16 | 36,423 | 627,242 | 1033 | `fdb2d2a3c8589ace` |
| 17 | 36,176 | 663,418 | 994 | `508d9584987ccabe` |
| 18 | 33,559 | 696,977 | 895 | `e5e5d49d7ee46374` |
| 19 | 35,907 | 732,884 | 989 | `f06b43c500c220ff` |
| 20 | 36,376 | 769,260 | 1034 | `db21777426e09598` |
| 21 | 36,106 | 805,366 | 1060 | `37c1ef04829c02cc` |
| 22 | 36,231 | 841,597 | 1121 | `2da819085de167f9` |
| 23 | 36,351 | 877,948 | 1142 | `0cf39f31d811c3ff` |
<!-- end -->
