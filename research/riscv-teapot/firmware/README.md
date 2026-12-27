# Firmware for the redstone RV32I computer

Software for an RV32I CPU with a 128×128 one-bit screen: an assembler, a reference emulator, a tool that writes programs into a built schematic, and three programs.

| Teapot | Game of Life |
|---|---|
| ![Rotating teapot](gallery/teapot.gif) | ![Glider gun](gallery/life.gif) |

Both run on the same CPU; only the memory contents differ. All images here are output of the reference emulator. **No hardware build exists yet**, so nothing has run in redstone, and `flash_program.py` has been tested on synthetic memory layouts and on existing Nucleation schematics, not on a CPU.

Everything needs only Python 3.9 or later, with no packages.

```sh
python3 rvemu.py programs/teapot.S --frames 32 --gif teapot.gif   # assemble, run, render
python3 rvasm.py programs/teapot.S -o roms --list                 # ROM files and a listing
python3 flash_program.py write --map cpu.map.json cpu.schem roms/teapot.json teapot.schem
python3 build.py                                                  # regenerate roms/ and gallery/
python3 run_tests.py
```

## Programs

| | Code (IMEM) | Data (DMEM) | Instructions per frame |
|---|---|---|---|
| `teapot.S` | 201 words | 225 words | about 19,000 |
| `life.S` | 134 words | 132 words | about 12,000 |
| `selftest.S` | 600 words | 9 words | 2,500 once |

DMEM figures exclude the stack, which is a single word in the two demos.

- **`selftest.S`** is the program to run first on new hardware. It checks every RV32I instruction and the sine tables, then draws a check mark, or a cross with the number of the failing test in binary.
- **`teapot.S`** draws Newell's teapot, 32 frames per turn, forever. The mesh is sampled from the original Bézier control points by `tools/gen_teapot.py`. Hidden faces are removed, and the spout and handle disappear behind the body. Body lines do show through the spout and handle when those are in front.
- **`life.S`** runs a 64×64 wrap-around world with a glider gun aimed at an eater, which repeats forever.

`teapot.S` and `life.S` access memory only with `LW` and `SW`. The `instructions_used` list in each `roms/*.json` says exactly which instructions the hardware needs.

## Hardware contract

`rvkit/platform.py` defines it; `programs/platform.inc` is the same for assembly.

| Address | Contents |
|---|---|
| `0x0000_0000` | IMEM, instruction fetch only. Execution starts here. |
| `0x0001_0000` | DMEM, loads and stores only. Initialised by flashing. |
| `0x4000_0000` | Graphics registers, word access only. |

Default capacities are 4 KB and 2 KB. The two demos fit in 1 KB of IMEM. The stack starts at the top of 2 KB of DMEM; a smaller DMEM needs `DMEM_SIZE` changed in `platform.inc`.

| Offset | Register | | Meaning |
|---|---|---|---|
| `0x00` | `FB_CLEAR` | W | Clear the back buffer. The value is ignored. |
| `0x04` | `FB_SWAP` | W | Show the back buffer. The value is ignored. Its contents are undefined until the next clear. |
| `0x08` | `PLOT` | W | Light a pixel: `x[6:0]`, `y[14:8]`. |
| `0x0C` | `DRAW_LINE` | W | Draw a line: `x0[6:0]`, `y0[14:8]`, `x1[22:16]`, `y1[30:24]`. |
| `0x10` | `GPU_STATUS` | R | Bit 0 is 1 while a command is running. |
| `0x1000` | `SIN_LUT` | R | 256 words: `round(256 · sin(2πi/256))`, sign-extended. |
| `0x1400` | `COS_LUT` | R | The same for cosine. |

- `(0, 0)` is the top left; y grows downward. All unused bits in `PLOT` and `DRAW_LINE` are written as 0.
- Programs poll `GPU_STATUS` before every command, so the drawing unit can take any amount of time. Hardware that stalls the CPU instead can return 0.
- `DRAW_LINE` includes both endpoints. `line_points` in `rvkit/platform.py` is the exact pixel sequence (Bresenham).

These offsets and the packing were chosen here. If the hardware settles on something else, change `platform.py`, `platform.inc` and the few places that build packed words.

The emulator is strict. Misaligned or unmapped accesses, illegal instructions, commands sent while busy, reserved bits, and drawing before a clear all stop the program with an error. Its cycle counts are a simple model (`--cpi`, `--line-cycles`), not a prediction for any build.

## Flash maps

`flash_program.py` finds memory cells through a JSON map that the hardware build must supply. [`maps/example.map.json`](maps/example.map.json) is a complete example.

Each bank (`imem`, `dmem`) gives the position of word 0, bit 0 as `origin`, and axes that lead from there to every word and bit. An axis is a `count` and a `step`, or a list of explicit `offsets`; the first axis varies fastest. `cell` lists the blocks that make up one bit, each with its `zero` and `one` state.

- Block properties not named in the map, such as `facing`, are ignored when reading and kept when writing.
- `zero_entity` and `one_entity` set block entity fields, for example a comparator's `OutputSignal`.
- `coordinates` is `local` (the schematic's corner is 0, 0, 0) or `world` (the schematic's `Offset` is applied).
- `fill` is the value of unused words, and the optional `size` rejects a schematic with other dimensions.

Before changing anything the tool decodes the whole bank. If any cell is neither 0 nor 1, the map does not fit and the tool stops. After writing it reads the saved file back and compares every word. It supports Sponge schematic versions 2 and 3.

## How it is checked

- **Assembler and decoder**: 891 encodings, covering every instruction, compared with LLVM's (`tests/llvm_vectors.txt`).
- **Emulator**: each instruction against its definition on edge cases and random values. If the `unicorn` package is installed, random programs and every frame of the three programs are also compared with QEMU's RISC-V core.
- **Self-test**: every instruction is replaced by each other one of its format, and the self-test must notice every time.
- **Teapot**: every line in all 32 frames must lie within 2 pixels of a floating-point projection of the same mesh, and every clearly visible edge must be drawn.
- **Life**: 31 generations against a cell-by-cell model, plus wrap-around and the 30-generation cycle.
- **Flasher**: blocks outside the memory cells are unchanged, in synthetic schematics and in files from `benchmarks/schematics`.
