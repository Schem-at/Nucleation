# Teapot-1 firmware

Assembler, reference emulator, flasher and programs for the computer described in [`../README.md`](../README.md). Everything needs only Python 3.10 or later, with no packages.

```sh
python3 rvemu.py programs/teapot.S --frames 24 --gif teapot.gif   # assemble, run, render
python3 rvasm.py programs/teapot.S -o roms --list                 # ROM files and a listing
python3 flash_program.py write ../synth/riscv_teapot_v1.schem roms/teapot.bin teapot.schem
python3 build.py                                                  # regenerate roms/ and gallery/
python3 run_tests.py
```

## ROM files

| | |
|---|---|
| `NAME.bin` | The whole program: IMEM padded to 16 KiB, then DMEM. The flasher ignores the padding. |
| `NAME.imem.bin`, `NAME.dmem.bin` | Each memory on its own, not padded |
| `NAME.imem.hex`, `NAME.dmem.hex` | One word per line, for Verilog's `$readmemh` |
| `NAME.json` | Sizes, checksums, and every instruction the program uses |

`flash_program.py` accepts a `.S`, `.json` or `NAME.bin`.

## Emulator

`rvkit/platform.py` holds the constants of [`SPEC.md`](../SPEC.md) and `programs/platform.inc` repeats them for assembly. The emulator is stricter than the hardware: misaligned or unmapped accesses, stores to IMEM, illegal instructions, unused register bits and drawing while busy stop the program with an error.

By default the graphics unit is never busy, like the RTL model. `--line-cycles` makes it slower, which shows whether a program waits for it. Cycle counts are a simple model and not a prediction for any build.

`teapot.S`, `life.S` and `bouncing_cube.S` access memory only with `LW` and `SW`.

## Self-test

`selftest.S` is the program to run first on new hardware. It draws a check mark, or a cross with the number of the failing test in binary, and then halts. `rvasm.py --list` shows which test has which number.

## Teapot mesh

`tools/gen_teapot.py` samples Newell's Bézier control points into `programs/teapot_data.inc`. Points are stored as radius, angle and height, so turning the pot is an addition. The comments in `teapot.S` explain the painting order.

## 3D render

`gallery/teapot_3d_screen.gif` shows each frame on the screen of the real schematic. `build.py` does not make it, because it needs Nucleation, ffmpeg and a few minutes:

```sh
cargo build --release -p nucleation-cli        # in the repository root
python3 tools/render_3d.py --nucleation ../../../target/release/nucleation --pack client.jar
```

`--pack` is a resource pack or Minecraft client jar for the block textures. The bulbs that are lit come from the emulator, and the glow around them is added to the finished render.

## Flash maps

A flash map tells `flash_program.py` where the memory cells are. The default is [`maps/teapot-1.map.json`](maps/teapot-1.map.json); `--map` selects another. [`tests/comparator.map.json`](tests/comparator.map.json) is an example with cells of two blocks and block entities.

Each bank gives the position of word 0, bit 0 as `origin`, and axes that lead from there to every word and bit. An axis is a `count` and a `step`, or a list of explicit `offsets`; the first axis varies fastest. `cell` lists the blocks that make up one bit, each with its `zero` and `one` state.

- Block properties not named in the map, such as `facing`, are ignored when reading and kept when writing.
- `zero_entity` and `one_entity` set block entity fields, for example a comparator's `OutputSignal`.
- `coordinates` is `local` (the schematic's corner is 0, 0, 0) or `world` (the schematic's `Offset` is applied).
- `fill` is the value of unused words, 0 if absent. The optional `size` rejects a schematic with other dimensions.

Before changing anything the tool decodes the whole bank. If any cell is neither 0 nor 1, the map does not fit and the tool stops. It supports Sponge schematic versions 2 and 3.
