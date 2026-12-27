# Redstone RV32I-G: architecture and backplane

One instruction at a time walks a closed loop of real redstone, driven by four strobes. This
file describes the machine that `cpu::build_cpu` puts together from the component tiles, and the
contract those tiles have to keep.

**What works:** the assembled computer, with and without the GPU, runs the firmware's data-loop
programs in `mc-tick-jit` and ends with the registers, memory and screen of the emulator. With the
GPU it runs `teapot_live`: a complete rotation of the Utah teapot, 16 frames, each bit for bit the
emulator's. Nothing is touched but the RUN and RESET levers. Section 8 lists its limits.

| Machine (IMEM / DMEM words) | X × Y × Z | Blocks | Before Stage 2B |
|---|---|---:|---:|
| 64 / 64, shipped as `riscv_cpu_core.schem` with `dl01` in memory | 480 × 161 × 689 | 982,796 | 1,506,941 |
| 64 / 2,048 | 505 × 161 × 689 | 3,280,416 | about 6.1 million |
| 2,048 / 2,048 | 635 × 161 × 689 | 3,789,634 | 8,339,509 |
| 128 / 64 with GPU | 935 × 321 × 752 | 2,279,628 | 11,369,965 |
| 512 / 256 with GPU, shipped as `riscv_cpu_full_gpu.schem` | 935 × 321 × 752 | 2,599,926 | |
| 2,048 / 2,048 with GPU | 960 × 321 × 752 | 5,077,114 | |

The instruction memory is counted empty; every set bit adds a tap of one or two blocks.

`riscv_cpu_full_gpu.schem` holds `teapot_live`, stopped behind its first frame: the picture is on the
wall, the token is parked, and RUN goes on with the second frame. The wall looks north. Counted
from the lowest corner of the file, its top left bulb is at (257, 319, 237) and its bottom right one at
(3, 65, 237), two blocks apart each. The GPU's electronics begin 18 blocks in front of it, so a view of
the picture has to be taken from that gap or with them cut away.

```rust
let mut cpu = build_cpu(CpuConfig::default())?; // or CpuConfig::with_gpu(512, 256)
cpu.flash_imem(&words);
let mut m = Machine::load(&cpu)?;
m.tap_reset(&cpu)?;
m.set_run(&cpu, true)?;
m.run_until_halt(&cpu, budget)?;
m.state(&cpu); // pc and x0..x31, read from the blocks that hold them
```

`flash_dmem` sets the storage repeaters of the finished schematic, `flash_imem` sets or removes the
taps of the ROM and the arms of the dust beside them. `m.run_until_swap(&cpu, budget)` runs to the end
of a frame, `m.screen(&cpu)` reads the wall. `cpu.probes` has the positions of PC, registers, levers, the HALT lamp and the pixels.

## 1. Data loop

```text
      ┌────────────────────────── next_pc = ALU y, bit 0 cleared ─────────────────────┐
      ▼                                                                               │
 ┌─────────┐ pc   ┌──────┐ addr ┌──────┐ rdata ┌────┐ ┌───────────┐ ┌─────────┐ ┌─────┴─┐
 │ PC   WB ├─────►│ mux2 ├─────►│ IMEM ├──┬───►│ IR ├►│ decoder   ├►│ regfile ├►│ a/b   │
 └────┬────┘      │ DATA │      └──────┘  │    │FTCH│ │ + imm_gen │ │ read    │ │ mux2  │
      │ pc+4      └──▲───┘                │    └────┘ └───────────┘ └────▲────┘ │ → ALU │
      │              │ y                  │                              │      └───┬───┘
      │              ├───────►┌──────┐    ▼                              │          │ y
      │              │ y, rs2 │ DMEM ├─►┌──────┐  ┌──────┐  ┌──────┐  ┌──┴──┐       │
      │              ├───────►├──────┤  │ mux4 ├─►│ load ├─►│ mux4 ├─►│ WBR │       │
      │              │        │ MMIO ├─►│region│  │ align│  │wb_sel│  │ MEM │       │
      │              │        └──────┘  └──────┘  └──────┘  └▲─▲─▲─┘  └─────┘       │
      └──────────────┼───────────────────────────────────────┘ │ └── imm            │
                     └─────────────────────────────────────────┴────────────────────┘
```

The machine is multi-cycle, not pipelined: a new instruction starts only after the last one has
written back, so there are no hazards to forward or flush. Three latches cut the loop:

| Latch | Opens on | Holds | Why it is needed |
|---|---|---|---|
| `IR` | `FETCH` | instruction | IMEM can serve a load from `EXEC` on |
| `WBR` | `MEM` | value for `rd` | PC+4 changes while the register file still needs it held |
| PC and register file | `WB` | state | both on the same strobe, both fed from stable inputs |

There is no latch behind the ALU. Its inputs come from `IR`, PC and registers, and those stay
still from `FETCH` to `WB`.

**A branch uses the ALU twice.** Until `EXEC` it compares `rs1` with `rs2`. `EXEC` latches
`br_taken` and sets `again`, which switches the operands to PC and immediate, so that `y` is the
target at `WB`. `FETCH` clears `again`. All other instructions keep their operands throughout.

**Strobes.** A strobe is 8 gt long, as the PC and register file demand.

| Strobe | Effect |
|---|---|
| `FETCH` | `IR` takes the instruction. `DATA` rises: the IMEM address switches from PC to ALU |
| `EXEC` | samples `is_halt`. If set, `HALT` suppresses the next two strobes. Latches `br_taken` |
| `MEM` | `WBR` takes the result; stores clock DMEM or start the GPU link |
| `WB` | clocks the register file and PC. `DATA` falls |

**Control equations** (`logic.rs`, each tested for every input):

* `pc_src = is_jal | is_jalr | is_branch & br_taken`
* `dmem_we = mem_write & addr[31:28] == 1`, `mmio_we = mem_write & addr[31:28] == 4`. Stores
  elsewhere do nothing.
* Reads: `sel_imem`, `sel_dmem`, `sel_mmio` each open one bus onto the wall to the load aligner.
* Writeback: `wb_sel` 0–3 opens ALU, memory, PC+4 or immediate onto the wall to `WBR`.
* `next_pc[0]` is tied to 0, which is all `JALR` needs.
* `write_mask`: bytes selected by `addr[1:0]` and `mem_size`. Misaligned accesses are undefined.

## 2. Memory map

| Address | Contents |
|---|---|
| `0x0000_0000`–`0x0000_1FFF` | IMEM, 2,048 × 32, patchable by placing taps, readable by loads |
| `0x1000_0000`–`0x1000_1FFF` | DMEM, 2,048 × 32, byte, half and word access |
| `0x4000_0000`–`0x4000_17FF` | Graphics and math registers, word access only |

Only address bits 31–28 are decoded, so each region repeats within its 256 MiB. The memories
take the word address `addr[12:2]`.

| Offset | Register | | Offset | Register | |
|---|---|---|---|---|---|
| `0x00` | `FB_CMD` | W | `0x28` | `TRIG_COS` | R |
| `0x04` | `FB_STATUS` | R | `0x2C` | `TRIG_SINCOS` | R |
| `0x08`–`0x14` | `FB_X0`, `FB_Y0`, `FB_X1`, `FB_Y1` | RW | `0x30`, `0x34` | `MUL_A`, `MUL_B` | RW |
| `0x18` | `FB_COLOR` | RW | `0x38`, `0x3C` | `MUL_LO`, `MUL_Q8` | R |
| `0x1C` | `FB_PLOT_PACKED` | W | `0x40` | `CYCLE_LO` | R |
| `0x20` | `TRIG_ANGLE` | RW | `0x44` | `FRAME_COUNT` | R |
| `0x24` | `TRIG_SIN` | R | `0x48` | `FB_LINE_PACKED` | W |

The GPU holds all of them. Bit layouts are those of `research/riscv-teapot/SPEC.md`, section 4, which the firmware uses.

## 3. Bus rules

* Two blocks per bit, power 0 or 15 at every output, repeater-buffered.
* At most 14 dust between repeaters. Vanilla allows 15.
* All bits of a bus arrive in the same tick.
* **Flat** buses lie side by side. Looking along the flow, bit 0 is the leftmost lane; corners
  keep it there. The decoder outputs and the memory `addr` pins are mirrored: bit 0 rightmost.
* **Walls** (`wall.rs`) are stacked 32-bit buses with everything built in that acts on a bus:
  joins, branches, gates, latches, ramps and crossings. Those along z run on even levels, those
  along x one higher, and cross through each other with a repeater before and after a solid block.
* **Stacked** buses run upwards from bit 0, as on the register file, PC and ALU. Both flat
  orders fold into the same stack, so a flat-to-stacked turn also cures mirroring.
* Buses cross if their dust is two levels apart.

| Tile (32 bits) | X × Y × Z | Blocks | Delay |
|---|---|---:|---|
| `straight`, 60 long | 60 × 2 × 63 | 3,840 | 10 gt |
| `corner`, either way | 69 × 2 × 69 | 4,800 | 20 gt |
| `elevator` up 12 / down 12 | 9 × 14 × 63 / 7 × 14 × 63 | 1,216 / 992 | 6 / 14 gt |
| `twist`, flat to stacked to flat | 65 × 64 × 63 (mirrored 125) | 11,282 | 100 gt |
| `mux2` | 11 × 9 × 67 | 1,546 | data 4, select 20 gt |
| `mux4` | 19 × 17 × 67 | 4,064 | data 6, select 22 gt |
| `latch` | 13 × 9 × 67 | 1,248 | data 4, enable 22 gt |
| `gate` | 10 × 6 × 67 | 794 | data 4 gt |
| `fanout` | 3 × 2 × 66 | 260 | 12 gt |

Single control wires are placed by `route::connect`, which keeps every wire clear of all others
and can match delays within a group.

## 4. Sequencer

`clock::sequencer(&ClockConfig)`. For the core it measures 101 × 8 × 106 with 5,715 blocks,
with GPU 101 × 8 × 129 with 5,807.

| Input | | Output | |
|---|---|---|---|
| `run` | lever; low stops after the current instruction | `fetch` `exec` `mem` `wb` | strobes |
| `reset` | lever; a tap is enough and is remembered | `rst` | high around the reset cycle's `wb` |
| `halt_req` | `is_halt` from the decoder | `halted` | `HALT` latch |
| `stall` | high keeps the next instruction from starting, if it comes 20 gt before the last slot ends | `parked` | no instruction running |
| | | `data` | high from `fetch` to `wb` |

One token circulates. It is either in the delay line or parked in a latch, so no lever can create
a second one or cut a strobe short.

* **Halt** acts within the instruction: `EXEC` sets it, `MEM` and `WB` do not fire. The PC stays on
  the `EBREAK` and nothing in the circuit is scheduled any more. Only a reset clears it.
* **Reset** runs one cycle with `rst` high, without `EXEC` and `MEM`. Its `WB` clocks zeros into the
  PC and registers, which reset synchronously. It works on a stopped machine as well.
* **After pasting**, with all levers off, wait one period and tap `reset`. Placement sends a glitch
  through the line and the latches keep whatever they catch. The GPU has no reset, so the machine with
  GPU is built in the state it has at rest (`machine::settle`) and pastes without a glitch.

The period is `fetch + exec + mem + wb + tail + 138` gt. The slots are free from 100/40/80/40/40 gt
upwards in steps of 2, the strobe width from 8 to 24 gt.

## 5. Component contract

`plan::COMPONENTS` holds port names, widths, the greatest latency and the greatest size.
`plan::accept(component, &tile)` checks a tile against it. The assembly takes every pin position
from the tile's own `inputs` and `outputs`, so a component may shrink or move its pins.

| Component | Inputs | Outputs | At most |
|---|---|---|---:|
| `imem` | `addr[11]` | `rdata[32]` | 122 gt |
| `dmem` | `addr[11]` `wdata[32]` `we` `we_mask[4]` `clk` | `rdata[32]` | 158 gt |
| `decoder` | `instr[32]` | `rs1_addr[5]` `rs2_addr[5]` `rd_addr[5]` `rf_we` `alu_op[4]` `alu_src_a` `alu_src_b` `br_op[3]` `is_branch` `is_jal` `is_jalr` `is_lui` `mem_read` `mem_write` `mem_size[2]` `mem_unsigned` `wb_sel[2]` `is_halt` | 44 gt |
| `imm_gen` | `instr[32]` | `imm[32]` | 44 gt |
| `regfile` | `rs1_addr[5]` `rs2_addr[5]` `rd_addr[5]` `rd_data[32]` `rd_we` `reset` `clk` | `rs1_data[32]` `rs2_data[32]` | 40 gt |
| `pc_unit` | `next_pc[32]` `pc_src` `pc_we` `reset` `clk` | `pc[32]` `pc_plus4[32]` | 44 gt |
| `alu` | `a[32]` `b[32]` `op[4]` `br_op[3]` | `y[32]` `br_taken` `zero` | 114 gt |
| `gpu` | `addr[5]` `wdata[32]` `we` `re` `clk` | `rdata[32]` `drawing` `multiplying` | 376 gt |

All signals are active high. `alu_src_a`: 0 rs1, 1 PC. `alu_src_b`: 0 rs2, 1 immediate.
`mem_size`: 0 byte, 1 half, 2 word. `br_op` is `funct3`. `alu_op`: 0 ADD, 1 SUB, 2 SLL, 3 SLT,
4 SLTU, 5 XOR, 6 SRL, 7 SRA, 8 OR, 9 AND. `pc_we` is tied high: suppressing `WB` is what stops
the PC. Levers on input pins are test drivers and are replaced by the last repeater of the bus.

Findings about the tiles, all handled here without touching them:

* `pc_unit32` has a lane for "no carry into bit 2" that nothing can power, because there always is
  one, and some lanes of the GPU's results are constant. They are 0 by design; the check lists them
  under `always_zero`.
* A read line of the IMEM without a single 1 has no driver. The design rules are therefore checked
  with every bit set.
* IMEM, DMEM and GPU carry unsettled wire shapes. `BuiltTile::finish` corrects them after placing.
* The GPU's `busy` is the meeting of two wires, from the line drawer and the multiplier, on a strip
  that blocks the way out for bits 0 and 1 of `rdata`. `parts::gpu` takes the strip off and offers the
  two wires instead.
* The GPU counts rows from the bottom, the firmware from the top.
* From a new address to valid data the GPU takes 450 gt, and 388 gt from the clock to `busy`
  (`tests/gpu_link.rs`). The 376 gt it states are those from `re`.

## 6. Layout

X points east, Z south. The positions follow from the sizes and pins of the tiles.

```text
  ┌─────┐                    ┌────────────── imm ────────────┐
  │     │  ┌──────┐          │   ┌─────────┐ rs1 ──────► A ──┤
  │ GPU │◄─┤ link │   WBR ───┼──►│ regfile │ rs2 ──┬───► B ──┤
  │     ├─►│      │    ▲     │   └─────────┘       │         │
  │     │  └──────┘  ┌─┴────┐│ decoder    imm_gen  │     ┌───▼───┐
  │     ├───────────►│ load ││ sequencer           │     │  ALU  │
  └─────┘  results   │ align││               ┌─────▼───┐ │       │
                     └─▲──▲─┘│               │  store  │ │       │
                  IMEM ┘  └──┼── DMEM ◄──────┤  align  │ │       │
                    ▲        │    ▲          └─────────┘ └───┬───┘
                    └── pc ──┴────┴────────── y ─────────────┤
                         └──────────────────────────── PC ◄──┘
```

* **Load and store aligners** (`lsu.rs`). A store repeats its byte or half in every lane and writes
  the lanes of the mask. A load shifts the addressed lanes down and extends them.
* **GPU link** (`gpu_link.rs`, 91 × 79 × 86, 11,395 blocks). The GPU has all the registers itself, so
  the bridge of Stage 2 is gone. Address and data reach the GPU as the CPU computes them. A store
  raises `stall` 42 gt after `MEM` and then clocks the GPU until neither `drawing` nor `multiplying`
  is on: 250 gt high, 290 gt low, so **540 gt per pixel of a line** and per step of a multiplication.
  The CPU stands still meanwhile and never sees the GPU busy. Loads need no clock.
* **Rows.** The link inverts the row numbers in what is stored to `FB_Y0`, `FB_Y1`, `FB_PLOT_PACKED`
  and `FB_LINE_PACKED`, and those of `FB_Y0` and `FB_Y1` again when they are read.
* **GPU** (`graphics.rs`). It is reflected, so that column 0 is on the left of whoever looks at the
  wall. The results come down 160 levels on ramps, `busy` 171 levels on staircases.

The build fails if two parts want the same cell, if a signal passes from one part to another
anywhere but at a declared pin, if a tile input has no driver, or if any design rule is broken.

## 7. Timing

Redstone delays are exact, so `plan::budgets` adds up the delays of the wires as they were routed
and the stated latencies of the tiles. `build_cpu` refuses a machine in which any path is late.
`cargo run -- plan [IMEM DMEM [gpu]]` prints the paths piece by piece.

| `ClockConfig` | fetch | exec | mem | wb | tail | one instruction | before Stage 2B |
|---|---:|---:|---:|---:|---:|---:|---:|
| `CORE` | 270 | 500 | 620 | 130 | 70 | **1,728 gt** | 2,838 gt |
| `WITH_GPU` | 240 | 500 | 980 | 130 | 100 | **2,088 gt** | 2,838 gt |

Both fit every memory size up to 2,048 words. `mem` is longer with the GPU because a load of its
registers takes that long, `tail` because the link has to stop the sequencer in time. Spare game ticks:

| Path | 64 / 64 | 2,048 / 2,048 | 512 / 256, GPU | 2,048 / 2,048, GPU |
|---|---:|---:|---:|---:|
| `WB` → `FETCH`: PC, IMEM, instruction latch | 74 | 28 | 68 | 30 |
| `FETCH` → `EXEC`: `halt_req` | 208 | 208 | 208 | 208 |
| `FETCH` → `EXEC`: comparison at the branch latch | 22 | 18 | 20 | 16 |
| `FETCH` → `MEM`: load data at the result latch | 68 | 14 | 428 | 374 |
| `FETCH` → `MEM`: address, data, write enables at the DMEM | 292 | 286 | 652 | 646 |
| `EXEC` → `WB`: branch target at the PC | 326 | 318 | 684 | 676 |
| `MEM` → `WB`: result at the register file | 78 | 78 | 76 | 76 |
| `WB` → `FETCH`: register hold | 346 | 346 | 350 | 350 |
| `MEM` → `WB`: store hold | 42 | 20 | 40 | 18 |
| `FETCH` → `MEM`: load data of the GPU at the result latch | | | 30 | 20 |
| `FETCH` → `MEM`: write enable at the GPU link | | | 770 | 758 |
| `FETCH` → GPU clock: address, data, write enable | | | 510 | 500 |
| GPU clock → link: `busy` | | | 18 | 18 |
| `MEM` → launch: `stall` at the sequencer | | | 22 | 22 |

These are lower bounds: a wall counts with its full length and the ALU with 114 gt. At 20 ticks per
second an instruction takes 86 s, with GPU 104 s, so the machine is meant for `mc-tick-jit`. It needs the
`live-wire-plans` feature of `mc-tick`.

## 8. Limits

What differs from the emulator:

| Register | Here |
|---|---|
| `FB_X0`–`FB_Y1` | 7 bits; higher bits are lost and there is no clipping |
| `TRIG_ANGLE` | 8 bits are kept |
| `FB_CMD` swap | counts frames and toggles bit 1 of `FB_STATUS`; there is one visible buffer |
| several bits in one `FB_CMD` | undefined; use one at a time |
| `CYCLE_LO` | counts clocks of the GPU, not instructions |

* `dl03` writes word 2,047 of DMEM, so it does not fit 64 / 64. The test builds a machine for it.
* Reset clears PC and registers. It leaves DMEM, the GPU's registers and the screen alone, and must
  not be used while the GPU draws.
* A multiplication by a negative number takes 42 clocks of the GPU, 22,680 gt.
* Of the larger programs only `teapot_live` has been run on the blocks, not `selftest`, `life`,
  `bouncing_cube`, `teapot` and `teapot_fast`.

## 9. Evidence

`cargo test` drives real levers and steps both engines together. After every tick in which
anything switched, every gate of the native graph is compared with its block in `mc-tick`.

| Test | Shows |
|---|---|
| `contract` | the design-rule check refuses floating parts, long wires, undriven dust, wrong shapes, foreign blocks, shorted pins |
| `bus`, `select` | all 32 bits arrive in the same tick through runs, corners, lifts, twists, multiplexers and latches |
| `logic` | every input combination of the decoders; exact delay lines; no crosstalk between twelve crossed wires |
| `clock` | strobes exact to the tick for six configurations; `stall` heard up to its setup time; `run`, `stall` and `reset` flipped at every tick of a cycle without a broken cycle; halt and restart |
| `dataloop` | a 32-bit loop of 37,401 blocks makes 65 correct steps, freezes on halt, clears on reset, restarts |
| `wall`, `lsu` | towers, crossings; every load and store size at every address |
| `gpu_link` | the link against a stand-in that insists on the GPU's setup and phase times; the times the link relies on, measured on the GPU itself |
| `assembly` | shorts, overlaps and open pins are refused |
| `plan` | the real tiles keep the contract; the routed core has time to spare on every path; a clock that is too fast is refused |
| `cpu_dataloop` | `dl01`, `dl02`, `dl03` and the shipped file on the core: PC, x1–x31, all of DMEM and the HALT lamp as in `firmware/golden`. `dl05` runs program A, changes only IMEM taps of that schematic, and runs B |
| `cpu_gpu` | `dl04`: the same, and all 16,384 pixels. `teapot_live`: see below. The shipped file with GPU shows frame 0, and RUN draws frame 1 |

**The teapot.** `teapot_live` runs from reset on 2,599,926 blocks, 467,732 gates in `mc-tick-jit`. At
every `FB_CMD` ← 2 the test reads the 16,384 bulbs `waxed_copper_bulb[lit=…]` off the wall. All 16
frames equal `firmware/golden/teapot_live/frame_XX.pbm` in every bit, and so do x0–x31 at each of them.
All 1,241 stores to the GPU are logged at its pins; the first 356 are compared with the emulator's trace,
which ends there, and lines and angles are counted to the end. The frames as captured are in
`captures/teapot_live/`.

| | Game ticks | Instructions | Wall clock |
|---|---:|---:|---:|
| `dl01` / `dl02` / `dl03`, core | 89,424 / 483,408 / 194,832 | 52 / 280 / 113 | |
| `dl04`, 488 line pixels | 470,322 | 71 | |
| `teapot_live`, 16 frames, 12,817 line pixels | 37,960,678 | 14,264 | 29 s |
| per frame | 2.05 to 2.60 million | 750 to 970 | about 1.8 s |

That is 2,661 gt per instruction with drawing, 2,088 without, and 22 days for a rotation at 20 ticks
per second. Loading takes 5 s. These times are from an Apple computer with ten cores and 16 GB of
memory; one machine with GPU takes about 3 GB.

The assembled machine runs in `mc-tick-jit` alone. For `dl01` the whole run is repeated in
`mc-tick` afterwards, and all 80,617 gates agree.

`cargo run -- check` rebuilds and checks every tile; `cargo run -- export DIR` saves them as `.schem`.
`cargo run -- core firmware/roms/dl01_alu_loop.imem.hex riscv_cpu_core.schem` and
`cargo run -- full teapot_live riscv_cpu_full_gpu.schem` write the two shipped files.
