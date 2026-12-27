# Redstone RV32I-G: architecture and backplane

One instruction at a time walks a closed loop of real redstone, driven by four strobes. This
file describes the machine that `cpu::build_cpu` puts together from the component tiles, and the
contract those tiles have to keep.

**What works:** the assembled computer, with and without the GPU, runs the firmware's data-loop
programs in `mc-tick-jit` and ends with the registers, memory and screen of the emulator. With the
GPU it runs `teapot_live`: a complete rotation of the Utah teapot, 16 frames, each bit for bit the
emulator's. Nothing is touched but the RUN and RESET levers. Section 8 lists its limits.

### From a flat machine to a cube

Volumes in millions of blocks. *Filled* is blocks per volume, air not counted; Stage 2B did not record it.

| Machine (IMEM / DMEM words) | Stage 2B, flat | Stage 3A, three-dimensional | Stage 3B, dense bricks | 3A → 3B | 2B → 3B |
|---|---:|---:|---:|---:|---:|
| 64 / 64, `riscv_cpu_core.schem` | 53.25 M | 378 × 145 × 311, 17.05 M | **221 × 132 × 245, 7.15 M** | 2.39 × | 7.5 × |
| 64 / 2,048 | 56.02 M | 355 × 145 × 481, 24.76 M | **352 × 132 × 335, 15.57 M** | 1.59 × | 3.6 × |
| 2,048 / 2,048 | 70.44 M | 483 × 150 × 439, 31.81 M | **398 × 132 × 347, 18.23 M** | 1.74 × | 3.9 × |
| 512 / 256 with GPU, `riscv_cpu_full_gpu.schem` | 225.70 M | 431 × 267 × 464, 53.40 M | **219 × 250 × 726, 39.75 M** | 1.34 × | 5.7 × |
| 2,048 / 2,048 with GPU | 231.73 M | 495 × 267 × 491, 64.89 M | **418 × 250 × 559, 58.42 M** | 1.11 × | 4.0 × |

| Machine | Filled 3A | Filled 3B | Blocks 3A | Blocks 3B | gt/instr 2B | gt/instr 3A | gt/instr 3B |
|---|---:|---:|---:|---:|---:|---:|---:|
| 64 / 64 | 4.49 % | 6.71 % | 768,859 | 482,899 | 1,728 | 1,328 | **856** |
| 64 / 2,048 | 12.49 % | 16.03 % | 3,094,896 | 2,498,897 | 1,728 | 1,328 | **944** |
| 2,048 / 2,048 | 10.88 % | 15.55 % | 3,559,712 | 2,933,811 | 1,728 | 1,328 | **962** |
| 512 / 256, GPU | 4.45 % | 8.23 % | 2,399,090 | 3,295,728 | 2,088 | 1,668 | **1,204** |
| 2,048 / 2,048, GPU | 7.29 % | 9.20 % | 4,827,925 | 5,472,795 | 2,088 | 1,668 | **1,236** |

A pixel of a line took 590 gt in Stage 3A; it takes **520 gt** now (522 in the large machine). Stage 2B did
not record it. The wall itself shrank from one bulb every two blocks to bulb beside bulb.

The two machines with 2,048 words of IMEM pass the design rules, the crosstalk check and the timing
budgets, but no program has been run on them.

*Blocks* counts the instruction memory with every bit set, *Filled* with none; a set bit is one or two blocks.

`riscv_cpu_full_gpu.schem` holds `teapot_live`, stopped behind its first frame: the picture is on the
wall, the token is parked, and RUN goes on with the second frame. **The wall is the north face of the
machine**, 128 × 128 copper bulbs without a gap, and no block of the machine stands out further than
they do. The computer is behind it. Counted from the lowest corner of the file, the top left bulb is at
(131, 164, 0) and the bottom right one at (4, 37, 0).

**Paste the machine with GPU without block updates**, as WorldEdit and Litematica can. A bulb turns over with
each pulse, and a paste that updates every block sends pulses through the whole wall, after which the bulbs
no longer agree with the memory behind them; clearing the screen does not repair that. The file holds
every block at rest, with the strength each comparator puts out (`OutputSignal`), which the wall depends on. The core takes
any paste. Neither file has been tried in a running game.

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
| `elevator` up 31 | 14 × 33 × 63 (was 18) | 2,688 | 8 gt |
| `twist`, flat to stacked to flat | 48 × 64 × 63 (mirrored 125; was 65 long) | 10,528 | 36 gt (was 100) |
| `mux2` | 11 × 9 × 67 | 1,546 | data 4, select 20 gt |
| `mux4` | 19 × 17 × 67 | 4,064 | data 6, select 22 gt |
| `latch` | 13 × 9 × 67 | 1,248 | data 4, enable 22 gt |
| `gate` | 10 × 6 × 67 | 794 | data 4 gt |
| `fanout` | 3 × 2 × 66 | 260 | 12 gt |

The multiplexers, latch, gate and fan-out were already as narrow as two blocks per bit allow; they
are as they were. Inside the machine words are chosen by walls with towers (`select.rs`), which need
no loops at all: four sources and a latch take 15 × 65 × 15.

Single control wires are placed by `route::connect`, which keeps every wire clear of all others
and can match delays within a group.

## 4. Sequencer

`clock::sequencer(&ClockConfig)`. It fits into 42 × 16 × 42 for every configuration that is tested;
before Stage 3A it was 101 × 8 × 129. The delay line is a coil of rows two blocks apart. It lies
above the array of the strobes and its latches, the launch array above its own latches beside them.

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
  GPU is built in the state it has at rest (`machine::settle`).

The period is `fetch + exec + mem + wb + tail + 112` gt. The way from the end of the line back to its
start varies by a few ticks with the length of the coil; the last segment makes up for it. The slots are free from 40/40/80/40/40 gt
upwards in steps of 2, the strobe width from 8 to 24 gt.

## 5. Component contract

`plan::COMPONENTS` holds port names, widths, the greatest latency and the greatest size.
`plan::accept(component, &tile)` checks a tile against it. The assembly takes every pin position
from the tile's own `inputs` and `outputs`, so a component may shrink or move its pins.

| Component | Inputs | Outputs | At most |
|---|---|---|---:|
| `imem` | `addr[11]` | `rdata[32]` | 122 gt |
| `dmem` | `addr[11]` `wdata[32]` `we` `we_mask[4]` `clk` | `rdata[32]` | 152 gt |
| `decoder` | `instr[32]` | `rs1_addr[5]` `rs2_addr[5]` `rd_addr[5]` `rf_we` `alu_op[4]` `alu_src_a` `alu_src_b` `br_op[3]` `is_branch` `is_jal` `is_jalr` `is_lui` `mem_read` `mem_write` `mem_size[2]` `mem_unsigned` `wb_sel[2]` `is_halt` | 30 gt |
| `imm_gen` | `instr[32]` | `imm[32]` | 28 gt |
| `regfile` | `rs1_addr[5]` `rs2_addr[5]` `rd_addr[5]` `rd_data[32]` `rd_we` `reset` `clk` | `rs1_data[32]` `rs2_data[32]` | 34 gt |
| `pc_unit` | `next_pc[32]` `pc_src` `pc_we` `reset` `clk` | `pc[32]` `pc_plus4[32]` | 34 gt |
| `alu` | `a[32]` `b[32]` `op[4]` `br_op[3]` | `y[32]` `br_taken` `zero` | 72 gt |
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
* The GPU offers `drawing` and `multiplying`, and also `busy`, the meeting of both on a strip that blocks
  the way out for bits 0 and 1 of `rdata`. `parts::gpu` takes the strip off and uses the other two.
* The GPU counts rows from the bottom, the firmware from the top.
* From a new address to valid data the GPU takes 396 gt, from `re` 376. From the clock to `busy` it takes
  388 gt for a line or a multiplication and **420 for a plot** (`tests/gpu_link.rs`). Either phase of its
  clock needs 200 gt.
* The last bulb changes up to 320 gt after `drawing` falls. A picture is read when the command that shows it
  arrives, which is more than one instruction later.
* The wall uses composters as constant sources of strength 8 and 2, so the design rules allow them now.
* The read address pins of the register file lie behind its write lines. `kit::regfile` leads the address
  under the tile and up through the wells beside the rails, in 6 gt.
* `pc_src` and `reset` of the PC sit in the middle of dust strips. `kit::pc_unit` enters one from the west and
  the other from below, through two torches, so that nothing comes back out.
* Five pieces of dust, four in the register file and one in the ALU, are further than 15 blocks from a source on
  the same net that they do not depend on. `parts` names them (`BuiltTile::faint`), and the check accepts
  these pairs and no others. All 1,024 pairs of registers were read with either value of the write enable
  that leaks there (`tests/registers.rs`).

## 6. Layout

There is no floorplan drawn by hand any more. Three searches follow each other, each with a hard
check behind it, and every pin is looked up in `tile.inputs` and `tile.outputs`:

1. **Netlist** (`kit.rs`): the parts and which pins belong together, 16 buses and 80 single wires,
   with GPU 19 and 92. Flat ports are folded into stacked ones as part of their tile.
2. **Places** (`floor.rs`): simulated annealing over position and all eight orientations of every
   part at once, for a small box, short buses and little climbing. Parts are packed by the cells
   they really fill, not by their boxes, so small ones go into the recesses of large ones, above and
   below included. The GPU stays where it is, with its wall to the north, and no other part may stand
   out further, not even the way into a pin. The others start behind it, where its pins are. The levers
   lie on an outer side.
3. **Buses** (`spine.rs`): a stack of 32 bits is routed as one object in three dimensions. It turns,
   climbs and passes through other stacks. A word that several parts need is one tree: `y` runs
   through the machine once and is tapped on its way, which makes it the spine of the machine. Buses
   that are in each other's way negotiate.
4. **Wires** (`route.rs`): single signals, by the same method.

The seeds are fixed, so the result is always the same. `src/floorplans.txt` keeps the places that
were found, by a fingerprint of all sizes and pins, and the clocks that the wires of each machine allow.
`build_cpu` takes them from there and wires the machine again. If a part has changed, the fingerprint does
not match and it searches, which takes minutes:

```text
cargo run --release -- floorplan 512 256 gpu FIRST_SEED SEEDS STEPS CLEARANCE   # e.g. 1 24 400000 2
cargo run --release -- refit 512 256 gpu
```

The first wires every plan with a slow clock, prints what became of each, and stores the one with the
smallest product of volume and time per instruction. The second wires that one again with the fastest clock its paths allow, 4 gt to
spare. Of the last seeds tried about half worked for the cores and 7 of 32 for the
small machine with GPU; the others fail in the wiring. If no seed works after a change, try more of them or a clearance of 3.

* **Load and store aligners** (`lsu.rs`, 34 × 73 × 85 and 23 × 73 × 80; in Stage 3A 35 × 73 × 173 and
  23 × 73 × 151). A store repeats its byte or half in every lane and writes the lanes of the mask. A
  load shifts the addressed lanes down and extends them. Their length is that of the ramps. Bits stacked
  two levels apart can climb only one level every two blocks; with the even and the odd ones in a row of
  their own there are four levels between them, and a ramp is half as long. A load used to take 158 gt, since the
  sign was picked after both shifts. Now it is picked from the shifted half while the byte is on its way:
  70 gt. A store takes 72 instead of 108. The logic lies under the walls.
* **GPU link** (`gpu_link.rs`, 44 × 67 × 37; before 91 × 79 × 86). The GPU has all the registers
  itself. Address and data reach it as the CPU computes them. A store raises `stall` 34 gt after `MEM`
  and then clocks the GPU until neither `drawing` nor `multiplying` is on: 258 gt high, 262 gt low, so
  **520 gt per pixel of a line** and per step of a multiplication. The CPU stands still meanwhile and
  never sees the GPU busy. Loads need no clock.
* **Rows.** The link inverts the row numbers in what is stored to `FB_Y0`, `FB_Y1`, `FB_PLOT_PACKED`
  and `FB_LINE_PACKED`, and those of `FB_Y0` and `FB_Y1` again when they are read. The three fields
  are inverted at the same place, one above the other.
* **GPU.** It is turned, not reflected. Column 0 is on the left of whoever looks at the wall.

The build fails if two parts want the same cell, if a signal passes from one part to another
anywhere but at a declared pin, if a tile input has no driver, or if any design rule is broken.

**What is left.** The box of the GPU tile alone, 219 × 250 × 482, is 26.4 M, 66 % of the machine with GPU, and
sets its width and height. In the core the folds of the ImmGen and the decoder, which turn a flat word into a stacked one, are
filled to 3 and 6 %, and the empty corners of the wiring decide the box.

## 7. Timing

Redstone delays are exact, so `plan::budgets` adds up the delays of the wires as they were routed
and the stated latencies of the tiles. `build_cpu` refuses a machine in which any path is late.
`cargo run -- plan [IMEM DMEM [gpu]]` prints the paths piece by piece.

Each machine has a clock of its own, stored with its places. `tail` is 40 gt and a strobe 8 gt everywhere.

| Machine | fetch | exec | mem | wb | one instruction | Stage 3A |
|---|---:|---:|---:|---:|---:|---:|
| 64 / 64 | 40 | 316 | 228 | 120 | **856 gt** | 1,328 gt (−36 %) |
| 64 / 2,048 | 40 | 278 | 294 | 180 | **944 gt** | 1,328 gt (−29 %) |
| 2,048 / 2,048 | 62 | 258 | 318 | 172 | **962 gt** | 1,328 gt (−28 %) |
| 512 / 256, GPU | 40 | 318 | 574 | 120 | **1,204 gt** | 1,668 gt (−28 %) |
| 2,048 / 2,048, GPU | 62 | 282 | 578 | 162 | **1,236 gt** | 1,668 gt (−26 %) |

`mem` is longer with the GPU because a load of its registers takes that long. Spare game ticks:

| Path | 64 / 64 | 64 / 2,048 | 2,048 / 2,048 | 512 / 256, GPU | 2,048 / 2,048, GPU |
|---|---:|---:|---:|---:|---:|
| `WB` → `FETCH`: PC, IMEM, instruction latch | 26 | 10 | 4 | 8 | 4 |
| `FETCH` → `EXEC`: `halt_req` | 196 | 106 | 140 | 160 | 146 |
| `FETCH` → `EXEC`: comparison at the branch latch | 4 | 4 | 4 | 4 | 4 |
| `FETCH` → `MEM`: load data at the result latch | 4 | 4 | 4 | 342 | 234 |
| `FETCH` → `MEM`: address, data, write enables at the DMEM | 138 | 224 | 240 | 466 | 484 |
| `EXEC` → `WB`: branch target at the PC | 122 | 254 | 306 | 506 | 566 |
| `MEM` → `WB`: result at the register file | 58 | 130 | 126 | 76 | 118 |
| `WB` → `FETCH`: register hold | 118 | 118 | 142 | 108 | 138 |
| `MEM` → `WB`: store hold | 4 | 4 | 4 | 4 | 4 |
| `FETCH` → `MEM`: load data of the GPU at the result latch |  |  |  | 4 | 4 |
| `FETCH` → `MEM`: write enable at the GPU link |  |  |  | 524 | 538 |
| `FETCH` → GPU clock: address, data, write enable |  |  |  | 316 | 336 |
| GPU clock → link: `busy` |  |  |  | 6 | 6 |
| GPU clock: shorter phase |  |  |  | 58 | 60 |
| `MEM` → launch: `stall` at the sequencer |  |  |  | 74 | 92 |

The delays of buses are those of the way to each sink, exact to the tick; the ALU counts with 72 gt.
At 20 ticks per second an instruction takes 43 s, with GPU 60 s, so the machine is meant for
`mc-tick-jit`. It needs the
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
* A multiplication by a negative number takes 42 clocks of the GPU, 21,840 gt.
* Of the larger programs only `teapot_live` has been run on the blocks, not `selftest`, `life`,
  `bouncing_cube`, `teapot` and `teapot_fast`.

## 9. Evidence

`cargo test` drives real levers and steps both engines together. After every tick in which
anything switched, every gate of the native graph is compared with its block in `mc-tick`.

| Test | Shows |
|---|---|
| `contract` | the design-rule check refuses floating parts, long wires, undriven dust, wrong shapes, foreign blocks, shorted pins; a saved machine keeps the strengths of its comparators, in a `.schem` too |
| `bus`, `select` | all 32 bits arrive in the same tick through runs, corners, lifts, twists, multiplexers and latches |
| `logic` | every input combination of the decoders; exact delay lines; no crosstalk between twelve crossed wires |
| `clock` | strobes exact to the tick for eleven configurations, those of the five machines among them; `stall` heard up to its setup time; `run`, `stall` and `reset` flipped at every tick of a cycle without a broken cycle; halt and restart |
| `dataloop` | a 32-bit loop of 35,505 blocks makes 65 correct steps, freezes on halt, clears on reset, restarts |
| `wall`, `lsu` | towers, crossings; every load and store size at every address |
| `registers` | every pair of registers through both read ports; the PC steps, jumps and resets |
| `stacked` | selectors, latches and folds of stacked buses; a tile works in all eight orientations |
| `spine` | two 32-bit buses, one of them forked, find their way through each other with the delays that are promised; places keep their rules and a seed repeats itself |
| `gpu_link` | the link against a stand-in that insists on the GPU's setup and phase times; the times the link relies on, measured on the GPU itself |
| `assembly` | shorts, overlaps and open pins are refused |
| `plan` | the real tiles keep the contract; the routed core has time to spare on every path; a clock that is too fast is refused |
| `cpu_dataloop` | `dl01`, `dl02`, `dl03` and the shipped file on the core: PC, x1–x31, all of DMEM and the HALT lamp as in `firmware/golden`. `dl05` runs program A, changes only IMEM taps of that schematic, and runs B |
| `cpu_gpu` | `dl04`: the same, and all 16,384 pixels. `teapot_live`: see below. The wall is 128 × 128 bulbs side by side, and not one block stands before it. The shipped file with GPU shows frame 0, and RUN draws frame 1 |

**The teapot.** `teapot_live` runs from reset on 3,295,728 blocks, about 1.2 million gates in `mc-tick-jit`. At
every `FB_CMD` ← 2 the test reads the 16,384 bulbs `waxed_copper_bulb[lit=…]` off the wall. All 16
frames equal `firmware/golden/teapot_live/frame_XX.pbm` in every bit, and so do x0–x31 at each of them.
All 1,241 stores to the GPU are logged at its pins; the first 356 are compared with the emulator's trace,
which ends there, and lines and angles are counted to the end. The frames as captured are in
`captures/teapot_live/`.

| | Game ticks | Stage 3A | Stage 2B | Instructions |
|---|---:|---:|---:|---:|
| `dl01` / `dl02` / `dl03`, core | 44,298 / 239,466 / 106,436 | 68,724 / 371,508 / 149,732 | 89,424 / 483,408 / 194,832 | 52 / 280 / 113 |
| `dl04`, 488 line pixels | 396,116 | 468,708 | 470,322 | 71 |
| `teapot_live`, 16 frames, 12,817 line pixels | 25.0 million | 32.6 million | 38.0 million | 14,264 |
| per frame | 1.37 to 1.71 million | 1.78 to 2.23 million | 2.05 to 2.60 million | 750 to 970 |

That is 1,752 gt per instruction with drawing (2,285 in Stage 3A), 1,204 without, and 14 days for a rotation
at 20 ticks per second; in `mc-tick-jit` it takes half a minute. Wiring the machine with GPU takes about a
minute, the core 10 s. These times are from an Apple computer with ten cores and 16 GB of memory.

The assembled machine runs in `mc-tick-jit` alone. For `dl01` the whole run is repeated in
`mc-tick` afterwards, and all 62,034 gates agree.

`cargo run -- check` rebuilds and checks every tile; `cargo run -- export DIR` saves them as `.schem`.
`cargo run -- core firmware/roms/dl01_alu_loop.imem.hex riscv_cpu_core.schem` and
`cargo run -- full teapot_live riscv_cpu_full_gpu.schem` write the two shipped files.
