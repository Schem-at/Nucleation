# RV32I-G firmware

Assembler, reference emulator, flasher, test ladder and demos for the redstone
computer. Everything needs only Python 3.10 or later, with no packages.
[`../DATALOOP_TEST_PLAN.md`](../DATALOOP_TEST_PLAN.md) explains how to test
hardware with it, and what the hardware has to provide.

```sh
python3 rvemu.py programs/teapot_fast.S --frames 32 --gif teapot.gif   # assemble, run, render
python3 rvasm.py programs/teapot_fast.S -o roms --list                 # ROM files and a listing
python3 flash_program.py write --map cpu.map.json cpu.schem roms/teapot_fast.bin out.schem
python3 build.py                                                       # regenerate roms/, golden/, gallery/
python3 run_tests.py
```

## Programs

| | |
|---|---|
| `dl01` to `dl05` | The ladder: small programs that prove one stage of the data loop each |
| `selftest.S` | 91 single checks; draws a check mark, or a cross with the number of the failed one |
| `teapot_live.S` | **Rotating teapot for real redstone**: under 1,000 instructions and 1,000 line pixels per frame, 453 words of IMEM and 196 of DMEM |
| `teapot_fast.S` | More detailed teapot, hidden lines removed, at most 2,786 instructions per frame |
| `teapot.S` | The same with every visibility computed, 37,000 instructions per frame |
| `life.S` | Game of Life, 64×64 cells, 3,600 instructions per generation |
| `bouncing_cube.S` | Solid cube in perspective, 1,000 instructions per frame |

The counts are for a graphics unit that is never busy. The demos access memory
only with `LW` and `SW`.

Life and the teapot come from `riscv-teapot/firmware` and draw exactly the same
frames as there, in 30 % and 84 % of the instructions.

## ROM files

| | |
|---|---|
| `NAME.bin` | The whole program: IMEM padded to 8 KiB, then DMEM. The flasher ignores the padding. |
| `NAME.imem.bin`, `NAME.dmem.bin` | Each memory on its own, not padded |
| `NAME.imem.hex`, `NAME.dmem.hex` | One word per line, for Verilog's `$readmemh` |
| `NAME.lst` | Address, machine word and source of every instruction |
| `NAME.json` | Sizes, checksums, and every instruction the program uses |

`flash_program.py` accepts a `.S`, `.json` or `NAME.bin`.

## Emulator

`rvkit/platform.py` holds the address map and `programs/platform.inc` repeats it
for assembly. The emulator is stricter than the hardware: misaligned or unmapped
accesses, stores to IMEM, illegal instructions, unused register bits and drawing
while busy stop the program with an error. So does everything the graphics unit in
`../components/gpu` cannot do: a clear to lit, a coordinate over 127, a factor or
product beyond 16 signed bits, or a product read before `MUL_B` was written.

In `rvemu.py` the graphics unit needs one cycle per line pixel; `--line-cycles`
changes that. The golden references and the counts above use a unit that is never
busy. Every program polls, so its frames are the same at any speed.

## Pictures of the real machine

`tools/render_real_cpu.py` finds the 128×128 wall of copper bulbs in any Sponge
schematic, reads or fills it, and renders it from the front and at an angle:

```sh
python3 tools/render_real_cpu.py cpu.schem -o out                                       # the screen as saved
python3 tools/render_real_cpu.py cpu.schem --frames captured --golden teapot_live -o out  # every captured frame, and GIFs
```

`captured` holds `frame_00.pbm`, `frame_01.pbm` and so on, row 0 at the top and seen
from in front, or `.schem` snapshots taken at each swap. A `.pbm` is only stamped into the
wall, so just the `.schem` snapshots prove what the bulbs show. `--golden` counts wrong
pixels, recognizes a picture that is upside down or mirrored, and sets the exit status.

It needs the `nucleation` program (`--nucleation` or `$NUCLEATION`) and, for GIFs of
the 3D views, `ffmpeg`; `--no-3d` needs neither. The renderer's built-in textures have no
copper bulbs, so redstone lamps stand in for them unless `--pack` names a resource pack.
Blocks the camera cannot see are left out, and in very large machines one block
stands for several; the front view always shows every pixel.

## Tests

`run_tests.py` covers the assembler (against LLVM's encodings), the emulator, the
flasher, every program, and `golden/` against the Rust model
`riscv-teapot/rtl/sim_rtl.rs`, which needs `rustc`. `tests/test_unicorn.py` also
compares everything with QEMU's RISC-V core if the Python package `unicorn` is
installed; otherwise it is skipped.

## Teapot meshes

`tools/gen_teapot.py` samples Newell's Bézier control points for `teapot.S`;
`tools/gen_teapot_fast.py` uses the same shape and also computes the visibility
tables of `teapot_fast.S`. `tools/gen_teapot_live.py` picks the few lines of
`teapot_live.S` and what is visible of them in each of its 16 frames. The comments in the programs explain the drawing order.

## Flash maps

A flash map tells `flash_program.py` where the memory cells are. Without `--map`
it is the file next to the schematic: `cpu.map.json` for `cpu.schem`.
[`tests/fixtures/teapot-1.map.json`](tests/fixtures/teapot-1.map.json) is the map
of the previous build, and [`tests/comparator.map.json`](tests/comparator.map.json)
an example with cells of two blocks and block entities.

Each bank gives the position of word 0, bit 0 as `origin`, and axes that lead from there to every word and bit. An axis is a `count` and a `step`, or a list of explicit `offsets`; the first axis varies fastest. `cell` lists the blocks that make up one bit, each with its `zero` and `one` state.

- Block properties not named in the map, such as `facing`, are ignored when reading and kept when writing.
- `zero_entity` and `one_entity` set block entity fields, for example a comparator's `OutputSignal`.
- `coordinates` is `local` (the schematic's corner is 0, 0, 0) or `world` (the schematic's `Offset` is applied).
- `fill` is the value of unused words, 0 if absent. The optional `size` rejects a schematic with other dimensions.

Before changing anything the tool decodes the whole bank. If any cell is neither 0 nor 1, the map does not fit and the tool stops. It supports Sponge schematic versions 2 and 3.
