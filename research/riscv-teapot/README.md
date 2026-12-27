# RV32I-G Teapot-1

A 32-bit RISC-V computer laid out in Minecraft blocks, with a 128×128 screen and a small graphics unit, and the software that draws a rotating Utah teapot on it.

![The rotating teapot on the copper-bulb screen of the schematic, with the memories behind it](firmware/gallery/teapot_3d_screen.gif)

This is a render of `riscv_teapot_v1.schem`, block by block: 128 × 128 × 47, with the screen in front, the processor behind it and the program memory at the back. The picture on the screen comes from the emulator and was placed there frame by frame, and the glow was added to the render. **The redstone does not compute it yet**; see [what works today](#what-works-today).

The same CPU runs any RV32I program. Changing the program only switches copper bulbs on or off inside the finished schematic; the machine is never rebuilt.

| `teapot.S` | `life.S` | `bouncing_cube.S` |
|---|---|---|
| ![Teapot](firmware/gallery/teapot.gif) | ![Game of Life](firmware/gallery/life.gif) | ![Bouncing cube](firmware/gallery/bouncing_cube.gif) |
| Newell's teapot, 24 frames per turn | A glider gun on a 64×64 torus | A cube in true perspective |

## What works today

| | |
|---|---|
| Programs | **Yes, in the emulator.** Every frame is checked against independent models. |
| Reprogramming | **Yes.** Programs are written into `riscv_teapot_v1.schem` and read back bit for bit, all 1,024 words of IMEM and of DMEM. |
| Golden RTL model | **Yes, when it has the registers below.** All four programs, read back from the schematic, then match the emulator in every frame and in instruction count. For the older layout of `SPEC.md` v1.1 the comparison is skipped; `run_tests.py` shows it as `skipped`. |
| Redstone parts | **One by one.** Memory cell, 32×32 display patch, ALU slice and branch unit are simulated in `mc-tick` (`synth/tests`). |
| **Whole computer in redstone** | **Not yet.** The schematic stores programs but cannot execute them in Minecraft. |

`riscv_teapot_v1.schem` is a dense floor plan, not a wired computer. Every one of the 65,536 memory bits now has a comparator to read it, but:

- **Memory cells disturb each other.** The comparator that reads a bit points at the same bit of the next word, and a copper bulb toggles when it is powered. Stored bits are safe only until a block update reaches them: in `mc-tick`, a row holding `1000` turns into `1111`.
- **The CPU is not connected to the screen.** Planes z = 35 and z = 37 contain no blocks at all.
- **Half of the screen cannot be updated.** Only every second row has gates between the hidden and the visible buffer.
- **`teapot.S` needs more DMEM than there is**: 1,095 words, of 1,024. The other programs fit, provided that DMEM repeats every 4 KiB, because the stack starts at the top of the 16 KiB address range.

## Architecture

```
 IMEM ─────────► decoder, PC ──► registers ──► ALU, shifter, branch unit
 (program)                          ▲                  │
                                    │                  ▼
                                    └──── load/store ──┬──► DMEM
                                                       │
                                                       └──► graphics unit at 0x4000_0000
                                                            sine table, multiplier, line drawer
                                                                 │
                                                                 ▼
                                                            back buffer ──swap──► 128×128 screen
```

- **CPU**: all of RV32I, one instruction per cycle. `EBREAK` and `ECALL` halt.
- **Graphics unit**: one store draws a whole line; other registers give sine, cosine and a 32×32-bit multiplication, which RV32I itself lacks.
- **Screen**: two buffers of copper bulbs. Drawing goes to the hidden one; a swap shows it.
- **Schematic**: 128 × 128 × 47 blocks. 362,935 of them, or 47.1%, are not air.

| Address | Range | Region |
|---|---|---|
| `0x0000_0000` | 16 KiB | IMEM: code and constants, read-only to programs. Execution starts here. This build has the first 4 KiB. |
| `0x1000_0000` | 16 KiB | DMEM: data and stack. Flashed together with the code. This build has 4 KiB. |
| `0x4000_0000` | 80 bytes | Graphics unit, word access only |

## Graphics registers

Offsets from `0x4000_0000`. [`SPEC.md`](SPEC.md) §4 is the full definition.

| Offset | Name | | Meaning |
|---|---|---|---|
| `0x00` | `FB_CMD` | W | Bits, carried out in this order: 1 clear, 2 swap, 4 plot, 8 draw line |
| `0x04` | `FB_STATUS` | R | Bit 0 busy, bit 1 visible buffer, bits 15:8 width, 23:16 height, 31:24 revision |
| `0x08`–`0x14` | `FB_X0` `FB_Y0` `FB_X1` `FB_Y1` | RW | Signed end points for plot and draw line; off-screen pixels are skipped |
| `0x18` | `FB_COLOR` | RW | 1 lit, 0 dark. Used by clear, plot and draw line. |
| `0x1C` | `FB_PLOT_PACKED` | W | Plot at once: x[6:0], y[14:8], color[16] |
| `0x20` | `TRIG_ANGLE` | RW | Angle, 256 steps per turn; higher bits are ignored |
| `0x24` `0x28` | `TRIG_SIN` `TRIG_COS` | R | Sine and cosine × 256, signed |
| `0x2C` | `TRIG_SINCOS` | R | Both: cosine[31:16], sine[15:0] |
| `0x30` `0x34` | `MUL_A` `MUL_B` | RW | Signed factors |
| `0x38` | `MUL_LO` | R | Low 32 bits of the product |
| `0x3C` | `MUL_Q8` | R | The 64-bit product shifted right by 8 |
| `0x40` | `CYCLE_LO` | R | Instructions executed |
| `0x44` | `FRAME_COUNT` | R | Swaps so far |
| `0x48` | `FB_LINE_PACKED` | W | Draw line at once: x0[6:0], y0[14:8], x1[22:16], y1[30:24] |

(0, 0) is the top left. Two things are easy to miss:

- A clear fills with `FB_COLOR`, which is **1** after reset. Set it to 0 first, or the screen turns fully lit.
- Wait for `FB_STATUS` bit 0 to be 0 before touching the drawing registers. The RTL model is never busy, but the contract allows hardware that is.

The macros `FRAME_BEGIN`, `GPU_WAIT` and `FRAME_END` in [`platform.inc`](firmware/programs/platform.inc) handle both.

## Reprogramming

Python 3.10 or later is all that is needed. From `research/riscv-teapot/firmware`:

```sh
python3 flash_program.py write  ../synth/riscv_teapot_v1.schem roms/teapot.bin teapot.schem
python3 flash_program.py write  teapot.schem roms/life.bin life.schem     # same machine, new program
python3 flash_program.py check  life.schem roms/life.bin
python3 flash_program.py read   life.schem imem                           # also dmem, registers, front, back
python3 flash_program.py screen life.schem screen.png
```

`write` changes only memory bulbs, clears whatever a longer previous program left behind, then re-reads the saved file and compares every word. The screen of the build is dark. `synth/riscv_teapot_flashed_teapot.schem` comes with a teapot on it; `--clear-screen` removes such a picture.

To write your own program:

```sh
python3 rvemu.py my.S --frames 24 --gif my.gif            # assemble, run, look at it
python3 flash_program.py write ../synth/riscv_teapot_v1.schem my.S my.schem
```

A raw `.bin` from another toolchain also works: up to 16 KiB is code for IMEM, anything after that goes to DMEM. A program that does not fit in the 1,024 words of either memory is rejected.

Where the bits are, for word `w` from 0 to 1023 and bit `b` ([`SPEC.md`](SPEC.md) §5, [`maps/teapot-1.map.json`](firmware/maps/teapot-1.map.json)):

| Contents | x | y | z |
|---|---|---|---|
| IMEM | 2 (w mod 64) | 2b | ⌊w / 64⌋ |
| DMEM | 2 (w mod 64) | 64 + 2b | ⌊w / 64⌋ |
| Register `w` | 2w | 2b | 18 |
| Screen, column `b` of row `w` | b | 127 − w | 45 (hidden buffer: 41) |

Each is a `minecraft:waxed_copper_bulb`, `lit=true` for 1.

## Programs

| | Code | Data | Instructions per frame | Shows |
|---|---|---|---|---|
| [`teapot.S`](firmware/programs/teapot.S) | 275 words | 570 words | 43,400 | Hidden-line removal |
| [`life.S`](firmware/programs/life.S) | 145 words | 132 words | 12,000 | 32 cells at a time with bitwise adders |
| [`bouncing_cube.S`](firmware/programs/bouncing_cube.S) | 218 words | 18 words | 1,000 | Perspective, dividing by Newton's method |
| [`selftest.S`](firmware/programs/selftest.S) | 683 words | 9 words | once | Every instruction and graphics register |

The teapot is painted from back to front. Each piece first blanks the area it covers and then draws its edges, so lines behind it disappear, including body lines behind the spout and handle.

![All 24 frames of the turn](firmware/gallery/teapot_frames.png)

## Tests

```sh
cd research/riscv-teapot/firmware && python3 run_tests.py
```

| What | Checked against |
|---|---|
| Instruction encodings | 891 encodings from LLVM |
| Emulator | The definition of each instruction, and QEMU if `unicorn` is installed |
| Register map | The tables in `SPEC.md`; skipped for the older v1.1 layout |
| Flash map | The formulas in `SPEC.md` §5 and the map written by the generator |
| Self-test program | Must fail when any instruction is swapped for another of its format |
| Teapot, all 24 frames | A floating-point z-buffer: no hidden line shows, no visible line is missing |
| Life and cube | Independent models of both |
| Flashing one program over another | Every block of the real schematic |
| All four programs, as read back from the flashed schematic | The golden RTL model (needs `rustc`); skipped for the older v1.1 layout |

The hardware has its own tests in `synth/tests`.

## Files

| | |
|---|---|
| [`SPEC.md`](SPEC.md) | The contract between hardware and software |
| [`firmware/`](firmware) | Programs, assembler, emulator, flasher; [details](firmware/README.md) |
| [`rtl/`](rtl) | Verilog core and the golden model |
| [`synth/`](synth) | Schematic generator, the built schematic, hardware tests |
